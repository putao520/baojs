use super::names::binding_names;
use super::*;

/// @trace REQ-BAOJS-002 abrupt completions that must propagate through any
/// enclosing `finally` regions and close exited `for-of` iterators in
/// innermost-to-outermost lexical order (§7.4.6 / §14.15.3).
#[derive(Clone, Copy)]
enum AbruptExit {
    Return { value: Register },
    Break { scope_index: usize },
    Continue { scope_index: usize },
}

/// One construct exited by an abrupt completion, ordered by its `try_stack`
/// context index (`Finally` = context index, `LoopClose` = the for-of loop's
/// catch-only handler index).
#[derive(Clone, Copy)]
enum ExitConstruct {
    Finally {
        index: usize,
    },
    LoopClose {
        handler_index: usize,
        close: IteratorCloseScope,
    },
}

#[derive(Clone, Copy)]
enum ExitDispatchBranch {
    Throw,
    Return,
    Break(usize),
    Continue(usize),
}

const BREAK_STATE_BASE: u32 = 3;
const CONTINUE_STATE_BASE: u32 = 4;

fn break_completion_code(scope_index: usize) -> Result<u32, CompileError> {
    let index = u32::try_from(scope_index)
        .map_err(|_| CompileError::internal("break scope index overflow"))?;
    index
        .checked_mul(2)
        .and_then(|value| value.checked_add(BREAK_STATE_BASE))
        .ok_or_else(|| CompileError::internal("break completion state code overflow"))
}

fn continue_completion_code(scope_index: usize) -> Result<u32, CompileError> {
    let index = u32::try_from(scope_index)
        .map_err(|_| CompileError::internal("continue scope index overflow"))?;
    index
        .checked_mul(2)
        .and_then(|value| value.checked_add(CONTINUE_STATE_BASE))
        .ok_or_else(|| CompileError::internal("continue completion state code overflow"))
}

impl Compiler {
    /// @trace REQ-PURE-015/REQ-BAOJS-002 `break` routes its completion through
    /// every enclosing `finally` region in lexical nesting order and closes
    /// every exited `for-of` iterator (target loop included) exactly once.
    pub(super) fn compile_break(&mut self, label: &Option<Identifier>) -> Result<(), CompileError> {
        let target_label = label.as_ref().map(|identifier| identifier.name.clone());
        let scope_index = {
            let state = self.state_ref()?;
            if let Some(name) = &target_label {
                state
                    .break_stack
                    .iter()
                    .rposition(|scope| scope.labels.contains(name))
                    .ok_or_else(|| {
                        CompileError::unsupported(
                            "labelled break does not target a breakable statement",
                        )
                    })?
            } else {
                let len = state.break_stack.len();
                if len == 0 {
                    return Err(CompileError::unsupported(
                        "break outside breakable statement",
                    ));
                }
                len - 1
            }
        };
        let scope_try = {
            let state = self.state_ref()?;
            state
                .break_stack
                .get(scope_index)
                .ok_or_else(|| CompileError::internal("break target scope vanished"))?
                .try_depth
        };
        let try_depth = self.state_ref()?.try_stack.len();
        if try_depth < scope_try {
            return Err(CompileError::internal(
                "break target scope records more try regions than are active",
            ));
        }
        self.emit_abrupt_exit(AbruptExit::Break { scope_index })
    }

    /// @trace REQ-PURE-015/REQ-BAOJS-002 `continue` keeps its target loop
    /// running; only constructs strictly inside the target loop are exited,
    /// still ordered through enclosing `finally` regions correctly.
    pub(super) fn compile_continue(
        &mut self,
        label: &Option<Identifier>,
    ) -> Result<(), CompileError> {
        let target_label = label.as_ref().map(|identifier| identifier.name.clone());
        let scope_index = {
            let state = self.state_ref()?;
            if let Some(name) = &target_label {
                state
                    .continue_stack
                    .iter()
                    .rposition(|scope| scope.labels.contains(name))
                    .ok_or_else(|| {
                        CompileError::unsupported("labelled continue does not target a loop")
                    })?
            } else {
                let len = state.continue_stack.len();
                if len == 0 {
                    return Err(CompileError::unsupported("continue outside loop"));
                }
                len - 1
            }
        };
        let scope_try = {
            let state = self.state_ref()?;
            state
                .continue_stack
                .get(scope_index)
                .ok_or_else(|| CompileError::internal("continue target scope vanished"))?
                .try_depth
        };
        let try_depth = self.state_ref()?.try_stack.len();
        if try_depth < scope_try {
            return Err(CompileError::internal(
                "continue target scope records more try regions than are active",
            ));
        }
        self.emit_abrupt_exit(AbruptExit::Continue { scope_index })
    }

    /// @trace REQ-PURE-015/REQ-BAOJS-002 `return` exits every enclosing
    /// construct: loops close their iterators and `finally` pads run in
    /// innermost-to-outermost lexical order, with any finally override
    /// replacing the pending completion.
    pub(super) fn compile_return(&mut self, value: &Option<Expr>) -> Result<(), CompileError> {
        let result = match value {
            Some(expression) => self.compile_expr(expression)?,
            None => {
                let slot = self.alloc_reg()?;
                let undefined = self.state_ref()?.well_known.undefined;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: slot,
                        constant: undefined,
                    },
                )?;
                slot
            }
        };
        self.emit_abrupt_exit(AbruptExit::Return { value: result })
    }

    /// Gathers the constructs exited by `exit` and emits their handlers/closes
    /// in innermost-to-outermost lexical order. When a `finally` region is
    /// reached, the pending completion code is stored in its context state
    /// register and control transfers to the pad; the pad's trailing dispatch
    /// resumes this same continuation after the finally body completes. If
    /// the finally body itself returns or throws, runtime handler dispatch
    /// runs the remaining outer constructs under the new completion and the
    /// old continuation is not revisited.
    fn emit_abrupt_exit(&mut self, exit: AbruptExit) -> Result<(), CompileError> {
        let (constructs, mut boundary) = self.collect_exit_constructs(exit)?;
        for (key, construct) in constructs {
            match construct {
                ExitConstruct::Finally { index } => {
                    if index < boundary {
                        self.pop_live_handlers_from_range(index, boundary)?;
                        boundary = index;
                    }
                    let _ = boundary;
                    return self.emit_route_to_finally(index, exit);
                }
                ExitConstruct::LoopClose {
                    handler_index,
                    close,
                } => {
                    if handler_index < boundary {
                        self.pop_live_handlers_from_range(handler_index, boundary)?;
                        boundary = handler_index;
                    }
                    self.emit_iterator_close_for(close, false)?;
                }
            }
        }
        match exit {
            AbruptExit::Return { value } => {
                self.emit(0, Instruction::Return { src: value })?;
            }
            AbruptExit::Break { scope_index } => {
                let floor = {
                    let state = self.state_ref()?;
                    let target = state
                        .break_stack
                        .get(scope_index)
                        .ok_or_else(|| CompileError::internal("break target scope vanished"))?;
                    if target.iterator_close.is_some() {
                        target.try_depth.saturating_sub(1)
                    } else {
                        target.try_depth
                    }
                };
                if floor < boundary {
                    self.pop_live_handlers_from_range(floor, boundary)?;
                }
                let jump = self.emit(0, Instruction::Jump { target: 0 })?;
                self.state()?.break_stack[scope_index].jumps.push(jump);
            }
            AbruptExit::Continue { scope_index } => {
                let floor = {
                    let state = self.state_ref()?;
                    state
                        .continue_stack
                        .get(scope_index)
                        .ok_or_else(|| CompileError::internal("continue target scope vanished"))?
                        .try_depth
                };
                if floor < boundary {
                    self.pop_live_handlers_from_range(floor, boundary)?;
                }
                let jump = self.emit(0, Instruction::Jump { target: 0 })?;
                self.state()?.continue_stack[scope_index].jumps.push(jump);
            }
        }
        Ok(())
    }

    fn collect_exit_constructs(
        &self,
        exit: AbruptExit,
    ) -> Result<(Vec<(usize, ExitConstruct)>, usize), CompileError> {
        let state = self.state_ref()?;
        let stack_depth = state.try_stack.len();
        let mut constructs: Vec<(usize, ExitConstruct)> = Vec::new();
        match exit {
            AbruptExit::Return { .. } => {
                for (index, context) in state.try_stack.iter().enumerate() {
                    if context.has_finally {
                        constructs.push((index, ExitConstruct::Finally { index }));
                    }
                }
                for scope in &state.break_stack {
                    if let Some(close) = scope.iterator_close {
                        let handler_index = scope.try_depth.saturating_sub(1);
                        constructs.push((
                            handler_index,
                            ExitConstruct::LoopClose {
                                handler_index,
                                close,
                            },
                        ));
                    }
                }
            }
            AbruptExit::Break { scope_index } => {
                let target = state
                    .break_stack
                    .get(scope_index)
                    .ok_or_else(|| CompileError::internal("break target scope vanished"))?;
                let threshold = target.try_depth;
                for (index, context) in state.try_stack.iter().enumerate() {
                    if context.has_finally && index >= threshold {
                        constructs.push((index, ExitConstruct::Finally { index }));
                    }
                }
                for scope in state.break_stack.iter().skip(scope_index) {
                    if let Some(close) = scope.iterator_close {
                        let handler_index = scope.try_depth.saturating_sub(1);
                        constructs.push((
                            handler_index,
                            ExitConstruct::LoopClose {
                                handler_index,
                                close,
                            },
                        ));
                    }
                }
            }
            AbruptExit::Continue { scope_index } => {
                let target = state
                    .continue_stack
                    .get(scope_index)
                    .ok_or_else(|| CompileError::internal("continue target scope vanished"))?;
                let threshold = target.try_depth;
                for (index, context) in state.try_stack.iter().enumerate() {
                    if context.has_finally && index >= threshold {
                        constructs.push((index, ExitConstruct::Finally { index }));
                    }
                }
                for scope in state.continue_stack.iter().skip(scope_index + 1) {
                    if let Some(close) = scope.iterator_close {
                        let handler_index = scope.try_depth.saturating_sub(1);
                        constructs.push((
                            handler_index,
                            ExitConstruct::LoopClose {
                                handler_index,
                                close,
                            },
                        ));
                    }
                }
            }
        }
        constructs.sort_by(|left, right| right.0.cmp(&left.0));
        Ok((constructs, stack_depth))
    }

    fn emit_route_to_finally(
        &mut self,
        index: usize,
        exit: AbruptExit,
    ) -> Result<(), CompileError> {
        let (state_register, retval_register) = {
            let state = self.state_ref()?;
            let context = state
                .try_stack
                .get(index)
                .ok_or_else(|| CompileError::internal("finally region vanished"))?;
            (context.state, context.retval)
        };
        match exit {
            AbruptExit::Return { value } => {
                let code = self.number_constant(2.0)?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: state_register,
                        constant: code,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::Move {
                        dst: retval_register,
                        src: value,
                    },
                )?;
            }
            AbruptExit::Break { scope_index } => {
                let code = f64::from(break_completion_code(scope_index)?);
                let constant = self.number_constant(code)?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: state_register,
                        constant,
                    },
                )?;
            }
            AbruptExit::Continue { scope_index } => {
                let code = f64::from(continue_completion_code(scope_index)?);
                let constant = self.number_constant(code)?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: state_register,
                        constant,
                    },
                )?;
            }
        }
        let jump = self.emit(0, Instruction::Jump { target: 0 })?;
        let state = self.state()?;
        let context = state
            .try_stack
            .get_mut(index)
            .ok_or_else(|| CompileError::internal("finally region vanished"))?;
        context.pending_jumps.push(jump);
        Ok(())
    }

    /// @trace REQ-PURE-015/REQ-BAOJS-002 resumes a pending `return`
    /// completion through all enclosing loops/finally regions (used by the
    /// yield* generator return path too).
    pub(super) fn emit_return_through_finally(
        &mut self,
        value_register: Register,
    ) -> Result<(), CompileError> {
        self.emit_abrupt_exit(AbruptExit::Return {
            value: value_register,
        })
    }

    /// @trace REQ-PURE-015 pops the runtime handlers of every live guarded
    /// region with index `>= first`. Kept for non-abrupt-exit callers; abrupt
    /// exits use `pop_live_handlers_from_range` interleaved with closes.
    pub(super) fn pop_live_handlers_from_range(
        &mut self,
        first: usize,
        end: usize,
    ) -> Result<(), CompileError> {
        let count = {
            let state = self.state_ref()?;
            state
                .try_stack
                .get(first..end)
                .ok_or_else(|| CompileError::internal("try range out of bounds"))?
                .iter()
                .filter(|context| context.handler_live)
                .count()
        };
        for _ in 0..count {
            self.emit(0, Instruction::TryPop)?;
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 number of enclosing `finally` regions currently
    /// active at the current instruction position.
    pub(super) fn finally_depth(&self) -> Result<usize, CompileError> {
        Ok(self
            .state_ref()?
            .try_stack
            .iter()
            .filter(|context| context.has_finally)
            .count())
    }

    /// @trace REQ-PURE-015 a loop records both `break` and `continue` scopes.
    pub(super) fn push_loop_scopes(&mut self) -> Result<(), CompileError> {
        self.push_loop_scopes_with(None)
    }

    /// @trace REQ-BAOJS-002 a `for-of`/`for-await-of` loop pushes its scopes
    /// with the iterator register, so `break`/`continue`/`return` emitted while
    /// the body compiles close the iterator (§13.7.5.13).
    pub(super) fn push_loop_scopes_with(
        &mut self,
        iterator_close: Option<IteratorCloseScope>,
    ) -> Result<(), CompileError> {
        let finally_depth = self.finally_depth()?;
        let try_depth = self.state_ref()?.try_stack.len();
        let labels = std::mem::take(&mut self.state()?.pending_labels);
        let state = self.state()?;
        state.break_stack.push(BreakScope {
            jumps: Vec::new(),
            finally_depth,
            try_depth,
            labels: labels.clone(),
            iterator_close,
        });
        state.continue_stack.push(BreakScope {
            jumps: Vec::new(),
            finally_depth,
            try_depth,
            labels,
            iterator_close,
        });
        Ok(())
    }

    /// @trace REQ-PURE-015 a switch records a `break`-only scope.
    pub(super) fn push_break_scope(&mut self) -> Result<(), CompileError> {
        let finally_depth = self.finally_depth()?;
        let try_depth = self.state_ref()?.try_stack.len();
        let labels = std::mem::take(&mut self.state()?.pending_labels);
        self.state()?.break_stack.push(BreakScope {
            jumps: Vec::new(),
            finally_depth,
            try_depth,
            labels,
            iterator_close: None,
        });
        Ok(())
    }

    /// @trace REQ-BAOJS-002 emits the `IteratorClose`/`AsyncIteratorClose` for
    /// one exited `for-of` loop (§13.7.5.13 step 6.d "If iterationKind is
    /// enumerate… else Return ? IteratorClose(iteratorRecord, result)").
    /// `throw_mode` is true only for the loop body's catch pad (an original
    /// throw completion outranks close errors); break/continue/return pass
    /// `false` so close errors propagate. An async close reserves a state
    /// machine arm and stamps its continuation state before the instruction:
    /// the VM suspends the async frame through the real `AsyncSuspension`
    /// machinery after a successful `return()` call and resumes at the
    /// recorded arm.
    pub(super) fn emit_iterator_close_for(
        &mut self,
        scope: IteratorCloseScope,
        throw_mode: bool,
    ) -> Result<(), CompileError> {
        let dst = self.alloc_reg()?;
        if scope.is_await {
            let state = self.state_ref()?;
            if !state.is_async || state.generator_state_slot.is_none() {
                return Err(CompileError::internal(
                    "async iterator close outside an async function",
                ));
            }
            let next_state = self.next_generator_state()?;
            let state_slot = self
                .state_ref()?
                .generator_state_slot
                .ok_or_else(|| CompileError::internal("async state slot is missing"))?;
            let state_value = self.number_constant(f64::from(next_state))?;
            self.emit(
                0,
                Instruction::Const {
                    dst: state_slot,
                    constant: state_value,
                },
            )?;
            self.emit(
                0,
                Instruction::AsyncIteratorClose {
                    dst,
                    iterator: scope.iterator,
                    throw_mode,
                },
            )?;
            let arm = self.here()?;
            self.set_generator_arm(next_state, arm)?;
        } else {
            self.emit(
                0,
                Instruction::IteratorClose {
                    dst,
                    iterator: scope.iterator,
                    throw_mode,
                },
            )?;
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 the try-statement lowering.
    ///
    /// ```text
    ///   TryPush { handler }             ; handler = H (state/payload registers)
    ///   <try body>
    ///   TryPop
    ///   [Const state = NORMAL(0)]       ; only when a finally exists
    ///   Jump after_catch
    /// catch_pad:                          ; VM: state=THROW(1), payload=value
    ///   [TryPush { H2 }]                ; only when a finally exists
    ///   [StoreReg e <- payload]
    ///   <catch body>
    ///   [TryPop; Const state = NORMAL(0)] ; only when a finally exists
    /// finally_pad:                        ; entered with state in {0,1,2,...}
    ///   <finally body>
    ///   if state == 1 -> Throw payload
    ///   if state == 2 -> <return routing>  ; pops outer handlers, arms next pad
    ///   if state == break/continue code -> <abrupt exit continuation>
    ///   fall through                       ; state == 0 (normal completion)
    /// ```
    pub(super) fn compile_try(
        &mut self,
        try_block: &Block,
        catch_parameter: &Option<Box<Binding>>,
        catch_block: &Option<Block>,
        finally_block: &Option<Block>,
    ) -> Result<(), CompileError> {
        let has_catch = catch_block.is_some();
        let has_finally = finally_block.is_some();
        if !has_catch && !has_finally {
            return Err(CompileError::internal(
                "try statement without catch or finally",
            ));
        }
        let state_register = self.alloc_reg()?;
        let payload_register = self.alloc_reg()?;
        let retval_register = self.alloc_reg()?;
        let handler_index =
            self.push_handler_builder(state_register, payload_register, retval_register)?;
        let handler_u32 = u32::try_from(handler_index)
            .map_err(|_| CompileError::internal("handler index overflow"))?;
        self.emit(
            0,
            Instruction::TryPush {
                handler: handler_u32,
            },
        )?;
        self.state()?.try_stack.push(TryContext {
            handler_index,
            has_finally,
            handler_live: true,
            state: state_register,
            retval: retval_register,
            finally_handler: if has_finally {
                Some(handler_index)
            } else {
                None
            },
            pending_jumps: Vec::new(),
        });
        let context_index = self
            .state_ref()?
            .try_stack
            .len()
            .checked_sub(1)
            .ok_or_else(|| CompileError::internal("try context vanished"))?;

        self.compile_block(try_block)?;
        self.emit(0, Instruction::TryPop)?;
        if has_finally {
            let normal = self.number_constant(0.0)?;
            self.emit(
                0,
                Instruction::Const {
                    dst: state_register,
                    constant: normal,
                },
            )?;
        }
        let skip_catch = if has_catch {
            Some(self.emit(0, Instruction::Jump { target: 0 })?)
        } else {
            None
        };

        if let Some(catch_body) = catch_block {
            let catch_entry = self.here()?;
            self.set_handler_catch(handler_index, catch_entry)?;
            // Inside a `finally`-less catch body the VM has already popped the
            // region's handler, so nested break/return must not pop it again.
            if !has_finally {
                self.state()?.try_stack[context_index].handler_live = false;
            }
            if has_finally {
                let handler =
                    self.push_handler_builder(state_register, payload_register, retval_register)?;
                let handler_u32 = u32::try_from(handler)
                    .map_err(|_| CompileError::internal("handler index overflow"))?;
                self.emit(
                    0,
                    Instruction::TryPush {
                        handler: handler_u32,
                    },
                )?;
                self.state()?.try_stack[context_index].finally_handler = Some(handler);
            }
            self.push_block()?;
            if let Some(parameter) = catch_parameter {
                // @trace REQ-PURE-015 catch bindings are block-scoped; a
                // destructuring parameter declares every bound name up front
                // (mutable, already initialised) and then extracts.
                let mut names = Vec::new();
                binding_names(parameter, &mut names);
                let block_index = self
                    .state_ref()?
                    .blocks
                    .len()
                    .checked_sub(1)
                    .ok_or_else(|| CompileError::internal("missing catch block"))?;
                for name in &names {
                    self.declare_local(block_index, name.clone(), true, true)?;
                }
                self.bind_binding(parameter, payload_register, BindMode::Store)?;
            }
            self.compile_block(catch_body)?;
            self.pop_block()?;
            if has_finally {
                self.emit(0, Instruction::TryPop)?;
                let normal = self.number_constant(0.0)?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: state_register,
                        constant: normal,
                    },
                )?;
            }
        }
        let after_catch = self.here()?;
        if let Some(skip_catch) = skip_catch {
            self.patch(skip_catch, after_catch)?;
        }

        if let Some(finally_body) = finally_block {
            // The context is popped before the finally body is compiled so a
            // `return` inside it targets the enclosing pads only (a return in
            // a finally overrides the pending completion).
            let context = self
                .state()?
                .try_stack
                .pop()
                .ok_or_else(|| CompileError::internal("try context vanished"))?;
            if context.handler_index != handler_index {
                return Err(CompileError::internal("try context mismatch"));
            }
            let finally_entry = self.here()?;
            for jump in &context.pending_jumps {
                self.patch(*jump, finally_entry)?;
            }
            self.set_handler_finally(handler_index, finally_entry)?;
            if let Some(outer) = context.finally_handler {
                if outer != handler_index {
                    self.set_handler_finally(outer, finally_entry)?;
                }
            }
            self.compile_block(finally_body)?;
            // Completion dispatch: re-throw, resume a pending return, or
            // resume a pending break/continue completion through the
            // remaining enclosing constructs. State 0 (normal) falls through
            // the jump_end to the code after the finally pad.
            let mut branches: Vec<(u32, ExitDispatchBranch)> = Vec::new();
            branches.push((1, ExitDispatchBranch::Throw));
            branches.push((2, ExitDispatchBranch::Return));
            {
                let state = self.state_ref()?;
                for index in 0..state.break_stack.len() {
                    branches.push((
                        break_completion_code(index)?,
                        ExitDispatchBranch::Break(index),
                    ));
                }
                for index in 0..state.continue_stack.len() {
                    branches.push((
                        continue_completion_code(index)?,
                        ExitDispatchBranch::Continue(index),
                    ));
                }
            }
            let state_value = self.alloc_reg()?;
            self.emit(
                0,
                Instruction::LoadReg {
                    dst: state_value,
                    slot: state_register,
                },
            )?;
            let mut dispatch_jumps: Vec<(usize, ExitDispatchBranch)> =
                Vec::with_capacity(branches.len());
            for (code, branch) in branches {
                let code_constant = self.number_constant(f64::from(code))?;
                let code_register = self.alloc_reg()?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: code_register,
                        constant: code_constant,
                    },
                )?;
                let condition = self.alloc_reg()?;
                self.emit(
                    0,
                    Instruction::Binary {
                        dst: condition,
                        op: BcBinaryOp::StrictEq,
                        lhs: state_value,
                        rhs: code_register,
                    },
                )?;
                let jump = self.emit(
                    0,
                    Instruction::JumpIfTrue {
                        condition,
                        target: 0,
                    },
                )?;
                dispatch_jumps.push((jump, branch));
            }
            let jump_end = self.emit(0, Instruction::Jump { target: 0 })?;
            for (jump, branch) in dispatch_jumps {
                let stub = self.here()?;
                self.patch(jump, stub)?;
                match branch {
                    ExitDispatchBranch::Throw => {
                        self.emit(
                            0,
                            Instruction::Throw {
                                src: payload_register,
                            },
                        )?;
                    }
                    ExitDispatchBranch::Return => {
                        self.emit_return_through_finally(retval_register)?;
                    }
                    ExitDispatchBranch::Break(index) => {
                        self.emit_abrupt_exit(AbruptExit::Break { scope_index: index })?;
                    }
                    ExitDispatchBranch::Continue(index) => {
                        self.emit_abrupt_exit(AbruptExit::Continue { scope_index: index })?;
                    }
                }
            }
            let end = self.here()?;
            self.patch(jump_end, end)?;
        } else {
            let context = self
                .state()?
                .try_stack
                .pop()
                .ok_or_else(|| CompileError::internal("try context vanished"))?;
            if context.handler_index != handler_index {
                return Err(CompileError::internal("try context mismatch"));
            }
            if !context.pending_jumps.is_empty() {
                return Err(CompileError::internal(
                    "a finally-less try region recorded pending finally jumps",
                ));
            }
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 reserves a handler-table entry; its targets are
    /// patched when the catch/finally sections are laid out.
    pub(super) fn push_handler_builder(
        &mut self,
        state: Register,
        payload: Register,
        retval: Register,
    ) -> Result<usize, CompileError> {
        let state_owner = self.state()?;
        let index = state_owner.handlers.len();
        state_owner.handlers.push(HandlerBuilder {
            catch_target: None,
            finally_target: None,
            state,
            payload,
            retval,
        });
        Ok(index)
    }

    pub(super) fn set_handler_catch(
        &mut self,
        index: usize,
        target: usize,
    ) -> Result<(), CompileError> {
        let handler = self
            .state()?
            .handlers
            .get_mut(index)
            .ok_or_else(|| CompileError::internal("handler index out of range"))?;
        if handler.catch_target.is_some() {
            return Err(CompileError::internal("catch pad emitted twice"));
        }
        handler.catch_target = Some(target);
        Ok(())
    }

    pub(super) fn set_handler_finally(
        &mut self,
        index: usize,
        target: usize,
    ) -> Result<(), CompileError> {
        let handler = self
            .state()?
            .handlers
            .get_mut(index)
            .ok_or_else(|| CompileError::internal("handler index out of range"))?;
        if handler.finally_target.is_some() {
            return Err(CompileError::internal("finally pad emitted twice"));
        }
        handler.finally_target = Some(target);
        Ok(())
    }
}
