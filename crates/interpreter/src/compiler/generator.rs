use super::*;

impl Compiler {
    /// @trace REQ-PURE-015 AC11 appends the generator entry dispatch chain
    /// after the body. The chain compares the frame's state register against
    /// each resume state (1..=N) and jumps to the recorded resume arm; a
    /// non-matching state (the initial `0`) falls through to the body start,
    /// which sits immediately after the entry `Jump` at `pc == 0`.
    pub(super) fn emit_generator_dispatch(&mut self) -> Result<(), CompileError> {
        let jump = self
            .state_ref()?
            .generator_entry_jump
            .ok_or_else(|| CompileError::internal("generator entry jump is missing"))?;
        let state_slot = self
            .state_ref()?
            .generator_state_slot
            .ok_or_else(|| CompileError::internal("generator state slot is missing"))?;
        let count = self.state_ref()?.generator_state_next;
        let dispatch = self.here()?;
        self.patch(jump, dispatch)?;
        // The `Jump` is one instruction and the state-slot allocation emits
        // none, so the body begins immediately after it.
        let body_start = jump + 1;
        if count > 0 {
            let temp = self.alloc_reg()?;
            let condition = self.alloc_reg()?;
            for number in 1..=count {
                let arm = self
                    .state_ref()?
                    .generator_arms
                    .get((number - 1) as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| {
                        CompileError::internal(format!(
                            "generator state {number} has no resume arm"
                        ))
                    })?;
                let arm = u32::try_from(arm)
                    .map_err(|_| CompileError::internal("generator arm overflow"))?;
                let constant = self.number_constant(f64::from(number))?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: temp,
                        constant,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::Binary {
                        dst: condition,
                        op: BcBinaryOp::StrictEq,
                        lhs: state_slot,
                        rhs: temp,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::JumpIfTrue {
                        condition,
                        target: arm,
                    },
                )?;
            }
        }
        let fallthrough = self.emit(0, Instruction::Jump { target: 0 })?;
        self.patch(fallthrough, body_start)?;
        Ok(())
    }

    /// @trace REQ-PURE-015 AC11 lowers `yield expression` into a suspension
    /// point: evaluates the operand, stores the next-state id into the frame's
    /// state register, emits `Yield { dst, value, next_state }`, and records
    /// the resume arm location so the entry dispatch chain can jump back to
    /// the continuation.
    pub(super) fn compile_yield(
        &mut self,
        argument: Option<&Expr>,
        delegate: bool,
        destination: Register,
        line: u32,
    ) -> Result<(), CompileError> {
        {
            let state = self.state_ref()?;
            if !state.generator {
                return Err(CompileError::unsupported(
                    "yield outside a generator function",
                ));
            }
            if state.generator_state_slot.is_none() {
                return Err(CompileError::internal("generator state slot is missing"));
            }
        }
        if delegate {
            self.compile_yield_delegate(argument, destination, line)
        } else {
            let value = match argument {
                Some(expression) => self.compile_expr(expression)?,
                None => {
                    let slot = self.alloc_reg()?;
                    let undefined = self.state_ref()?.well_known.undefined;
                    self.emit(
                        line,
                        Instruction::Const {
                            dst: slot,
                            constant: undefined,
                        },
                    )?;
                    slot
                }
            };
            let number = self.next_generator_state()?;
            let state_slot = self
                .state_ref()?
                .generator_state_slot
                .ok_or_else(|| CompileError::internal("generator state slot is missing"))?;
            let state_value = self.number_constant(f64::from(number))?;
            self.emit(
                line,
                Instruction::Const {
                    dst: state_slot,
                    constant: state_value,
                },
            )?;
            self.emit(
                line,
                Instruction::Yield {
                    dst: destination,
                    value,
                    next_state: number,
                },
            )?;
            let arm = self.here()?;
            self.set_generator_arm(number, arm)?;
            Ok(())
        }
    }

    /// @trace REQ-BAOJS-002 §14.4.14 `yield* expression`: lazy delegation.
    /// The operand is turned into an iterator through `GetIterator`, then each
    /// loop iteration calls `IteratorNext` and yields the produced value; a
    /// `done: true` step forwards the iterator's completion value to
    /// `destination`. The whole loop sits inside a `try` whose `finally` pad
    /// calls `IteratorClose(iterator)`, so an abrupt completion of the
    /// delegated `yield*` (a throw injected at the suspension point, or a
    /// generator `return()` routed through it) closes the inner iterator —
    /// this is what makes `for…of`/`yield*` over a generator run the inner
    /// generator's `finally` blocks exactly once (§14.4.14 step 3.c.vi.2,
    /// §7.4.6 IteratorClose).
    ///
    /// Emitted shape:
    /// ```text
    ///   GetIterator { iter, source }
    ///   TryPush { H }
    /// loop:
    ///   IteratorNext { result, iter }       ; result = { value, done }
    ///   GetProp done <- result.done
    ///   JumpIfTrue done -> finish
    ///   GetProp value <- result.value
    ///   Const state = N ; Yield { destination, value, N }
    /// N: ; resumed continuation
    ///   Jump -> loop
    /// finish:
    ///   TryPop
    ///   GetProp completion <- result.value   ; done value (§14.4.14 step 3.c.vi.2.2)
    ///   Move destination <- completion
    ///   Jump after
    /// finally_pad:                          ; entered with state ∈ {throw, return}
    ///   if state == THROW: IteratorClose { throw_mode: true } ; original throw wins
    ///   if state == RETURN: IteratorClose { throw_mode: false }; close errors win
    ///   dispatch: throw -> Throw(payload); return -> re-issue return
    /// after:
    /// ```
    pub(super) fn compile_yield_delegate(
        &mut self,
        argument: Option<&Expr>,
        destination: Register,
        line: u32,
    ) -> Result<(), CompileError> {
        let Some(expression) = argument else {
            return Err(CompileError::unsupported("yield* requires an operand"));
        };
        let source = self.compile_expr(expression)?;
        let iterator = self.alloc_reg()?;
        self.emit(
            line,
            Instruction::GetIterator {
                dst: iterator,
                source,
            },
        )?;
        // ---- try region: handler H with state/payload/retval registers ----
        let state_register = self.alloc_reg()?;
        let payload_register = self.alloc_reg()?;
        let retval_register = self.alloc_reg()?;
        let handler_index =
            self.push_handler_builder(state_register, payload_register, retval_register)?;
        let handler_u32 = u32::try_from(handler_index)
            .map_err(|_| CompileError::internal("handler index overflow"))?;
        self.emit(
            line,
            Instruction::TryPush {
                handler: handler_u32,
            },
        )?;
        self.state()?.try_stack.push(TryContext {
            handler_index,
            has_finally: true,
            handler_live: true,
            state: state_register,
            retval: retval_register,
            finally_handler: Some(handler_index),
            pending_jumps: Vec::new(),
        });
        let loop_start = self.here()?;
        let result = self.alloc_reg()?;
        self.emit(
            line,
            Instruction::IteratorNext {
                dst: result,
                iterator,
            },
        )?;
        let done_key = self.name_constant("done")?;
        let done = self.alloc_reg()?;
        self.emit(
            line,
            Instruction::GetProp {
                dst: done,
                object: result,
                name: done_key,
            },
        )?;
        let finish = self.emit(
            line,
            Instruction::JumpIfTrue {
                condition: done,
                target: 0,
            },
        )?;
        let value_key = self.name_constant("value")?;
        let value = self.alloc_reg()?;
        self.emit(
            line,
            Instruction::GetProp {
                dst: value,
                object: result,
                name: value_key,
            },
        )?;
        let number = self.next_generator_state()?;
        let state_slot = self
            .state_ref()?
            .generator_state_slot
            .ok_or_else(|| CompileError::internal("generator state slot is missing"))?;
        let state_value = self.number_constant(f64::from(number))?;
        self.emit(
            line,
            Instruction::Const {
                dst: state_slot,
                constant: state_value,
            },
        )?;
        self.emit(
            line,
            Instruction::Yield {
                dst: destination,
                value,
                next_state: number,
            },
        )?;
        let arm = self.here()?;
        self.set_generator_arm(number, arm)?;
        let jump_back = self.emit(line, Instruction::Jump { target: 0 })?;
        self.patch(jump_back, loop_start)?;
        let finish_here = self.here()?;
        self.patch(finish, finish_here)?;
        self.emit(0, Instruction::TryPop)?;
        let normal = self.number_constant(0.0)?;
        self.emit(
            0,
            Instruction::Const {
                dst: state_register,
                constant: normal,
            },
        )?;
        // Done: `yield*` evaluates to `result.value` (§14.4.14 step 3.c.vi.2.2).
        let value_key_done = self.name_constant("value")?;
        let completion = self.alloc_reg()?;
        self.emit(
            line,
            Instruction::GetProp {
                dst: completion,
                object: result,
                name: value_key_done,
            },
        )?;
        self.emit(
            line,
            Instruction::Move {
                dst: destination,
                src: completion,
            },
        )?;
        let skip_finally = self.emit(0, Instruction::Jump { target: 0 })?;
        // ---- finally pad: close the inner iterator, then re-dispatch ----
        let context = self
            .state()?
            .try_stack
            .pop()
            .ok_or_else(|| CompileError::internal("yield* try context vanished"))?;
        let finally_entry = self.here()?;
        for jump in &context.pending_jumps {
            self.patch(*jump, finally_entry)?;
        }
        self.set_handler_finally(handler_index, finally_entry)?;
        // Completion dispatch: re-throw, resume the pending return, or fall
        // through (normal completion already jumped past this pad). The close
        // itself runs after the state check: state THROW uses throw_mode=true
        // (the original throw outranks close/Await errors), state RETURN uses
        // throw_mode=false (§7.4.6 step 6: a return completion is not a throw,
        // so close errors propagate and replace the return).
        let throw_code = self.number_constant(1.0)?;
        let throw_const = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Const {
                dst: throw_const,
                constant: throw_code,
            },
        )?;
        let state_value_reg = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::LoadReg {
                dst: state_value_reg,
                slot: state_register,
            },
        )?;
        let is_throw = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Binary {
                dst: is_throw,
                op: BcBinaryOp::StrictEq,
                lhs: state_value_reg,
                rhs: throw_const,
            },
        )?;
        let jump_throw = self.emit(
            0,
            Instruction::JumpIfTrue {
                condition: is_throw,
                target: 0,
            },
        )?;
        let return_code = self.number_constant(2.0)?;
        let return_const = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Const {
                dst: return_const,
                constant: return_code,
            },
        )?;
        let is_return = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Binary {
                dst: is_return,
                op: BcBinaryOp::StrictEq,
                lhs: state_value_reg,
                rhs: return_const,
            },
        )?;
        let jump_return = self.emit(
            0,
            Instruction::JumpIfTrue {
                condition: is_return,
                target: 0,
            },
        )?;
        // Normal completion (state NORMAL) already jumped past this pad; it
        // falls through only defensively and needs no close.
        let jump_end = self.emit(0, Instruction::Jump { target: 0 })?;
        let throw_close = self.alloc_reg()?;
        let throw_close_pc = self.here()?;
        self.patch(jump_throw, throw_close_pc)?;
        self.emit(
            0,
            Instruction::IteratorClose {
                dst: throw_close,
                iterator,
                throw_mode: true,
            },
        )?;
        self.emit(
            0,
            Instruction::Throw {
                src: payload_register,
            },
        )?;
        let return_close = self.alloc_reg()?;
        let return_close_pc = self.here()?;
        self.patch(jump_return, return_close_pc)?;
        self.emit(
            0,
            Instruction::IteratorClose {
                dst: return_close,
                iterator,
                throw_mode: false,
            },
        )?;
        self.emit_return_through_finally(retval_register)?;
        let end = self.here()?;
        self.patch(jump_end, end)?;
        self.patch(skip_finally, end)?;
        Ok(())
    }

    /// @trace REQ-BAOJS-001 D2 lowers `await expression` into an await
    /// suspension point: evaluates the operand (the VM wraps it through
    /// `PromiseResolve` at suspension time), stores the next-state id into
    /// the frame's state register and emits `Await { dst, value, next_state }`;
    /// the resume arm location is recorded so the entry dispatch chain jumps
    /// back to the continuation. On resume the VM writes the settled value
    /// (or re-raises the rejection) into `dst`.
    pub(super) fn compile_await(
        &mut self,
        argument: &Expr,
        destination: Register,
    ) -> Result<(), CompileError> {
        {
            let state = self.state_ref()?;
            if !state.is_async {
                return Err(CompileError::unsupported("await outside an async function"));
            }
            if state.generator_state_slot.is_none() {
                return Err(CompileError::internal("async state slot is missing"));
            }
        }
        let value = self.compile_expr(argument)?;
        let line = argument.span.start.line;
        let number = self.next_generator_state()?;
        let state_slot = self
            .state_ref()?
            .generator_state_slot
            .ok_or_else(|| CompileError::internal("async state slot is missing"))?;
        let state_value = self.number_constant(f64::from(number))?;
        self.emit(
            line,
            Instruction::Const {
                dst: state_slot,
                constant: state_value,
            },
        )?;
        self.emit(
            line,
            Instruction::Await {
                dst: destination,
                value,
                next_state: number,
            },
        )?;
        let arm = self.here()?;
        self.set_generator_arm(number, arm)?;
        Ok(())
    }

    pub(super) fn next_generator_state(&mut self) -> Result<u32, CompileError> {
        let state = self.state()?;
        let next = state
            .generator_state_next
            .checked_add(1)
            .ok_or_else(|| CompileError::internal("generator state counter overflow"))?;
        state.generator_state_next = next;
        state.generator_arms.push(None);
        Ok(next)
    }

    pub(super) fn set_generator_arm(
        &mut self,
        number: u32,
        target: usize,
    ) -> Result<(), CompileError> {
        let state = self.state()?;
        let slot = (number as usize)
            .checked_sub(1)
            .ok_or_else(|| CompileError::internal("invalid generator state number"))?;
        if slot >= state.generator_arms.len() {
            return Err(CompileError::internal("generator arm slot out of range"));
        }
        state.generator_arms[slot] = Some(target);
        Ok(())
    }
}
