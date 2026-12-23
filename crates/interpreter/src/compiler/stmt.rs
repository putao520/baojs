use super::*;

impl Compiler {
    pub(super) fn compile_item(&mut self, item: &StmtListItem) -> Result<(), CompileError> {
        match item {
            StmtListItem::Statement(statement) => self.compile_statement(statement),
            StmtListItem::Declaration(declaration) => match &**declaration {
                Decl::Function(function) => {
                    let name = self.identifier_name(&function.name);
                    if self.state_ref()?.hoisted_functions.contains(&name) {
                        Ok(())
                    } else {
                        Err(CompileError::unsupported(
                            "block-level function declaration",
                        ))
                    }
                }
                Decl::Lexical(lexical) => self.compile_lexical(lexical),
                // @trace REQ-BAOJS-005 a class declaration is a lexical
                // declaration whose initializer is the class expression. The
                // binding is predeclared by the enclosing scope's
                // declaration pre-pass (see `names.rs`).
                Decl::Class(class) => self.compile_class_declaration(class),
                Decl::Unsupported(message) => Err(CompileError::unsupported(message.clone())),
            },
        }
    }

    pub(super) fn compile_lexical(&mut self, lexical: &LexicalDecl) -> Result<(), CompileError> {
        match lexical {
            LexicalDecl::Let(variables) | LexicalDecl::Const(variables) => {
                for variable in variables {
                    let value = match &variable.init {
                        Some(initializer) => self.compile_expr(initializer)?,
                        None => {
                            let value = self.alloc_reg()?;
                            let undefined = self.state_ref()?.well_known.undefined;
                            self.emit(
                                0,
                                Instruction::Const {
                                    dst: value,
                                    constant: undefined,
                                },
                            )?;
                            value
                        }
                    };
                    if let (Some(initializer), Binding::Identifier(identifier)) =
                        (&variable.init, &variable.binding)
                    {
                        self.emit_function_name_inference(initializer, value, &identifier.name)?;
                    }
                    self.bind_binding(&variable.binding, value, BindMode::Initialize)?;
                }
                Ok(())
            }
            LexicalDecl::Using(_) | LexicalDecl::AwaitUsing(_) => {
                Err(CompileError::unsupported("using declaration"))
            }
        }
    }

    pub(super) fn compile_statement(&mut self, statement: &Stmt) -> Result<(), CompileError> {
        match statement {
            Stmt::Block(block) => self.compile_block(block),
            Stmt::Var(declaration) => self.compile_var(declaration),
            Stmt::Empty | Stmt::Debugger => Ok(()),
            Stmt::Expression(expression) => {
                let value = self.compile_expr(expression)?;
                // @trace REQ-PURE-015 a script's completion value: move the
                // expression-statement value into the script's completion
                // register instead of discarding it with `Pop`. Functions and
                // modules keep `Pop` + `ReturnUndefined` (completion_register
                // is `None` there).
                match self.state_ref()?.completion_register {
                    Some(register) => self.emit_expr(
                        expression,
                        Instruction::Move {
                            dst: register,
                            src: value,
                        },
                    )?,
                    None => self.emit_expr(expression, Instruction::Pop { src: value })?,
                };
                Ok(())
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => self.compile_if(cond, then_branch, else_branch),
            Stmt::While { cond, body } => self.compile_while(cond, body),
            Stmt::DoWhile { body, cond } => self.compile_do_while(body, cond),
            Stmt::For {
                init,
                cond,
                step,
                body,
            } => self.compile_for(init, cond, step, body),
            Stmt::Switch { value, cases } => self.compile_switch(value, cases),
            Stmt::Continue { label } => self.compile_continue(label),
            Stmt::Break { label } => self.compile_break(label),
            Stmt::Return { value } => self.compile_return(value),
            // @trace REQ-PURE-015 P2 semantics: iteration and labelled
            // statements are real lowering, not an engine boundary any more.
            Stmt::ForIn { left, right, body } => {
                self.compile_for_in_of(left, right, body, false, false)
            }
            Stmt::ForOf {
                left,
                right,
                body,
                r#await,
            } => self.compile_for_in_of(left, right, body, true, *r#await),
            Stmt::Labelled { label, body } => self.compile_labelled(label, body),
            // @trace REQ-PURE-015 throw / try-catch-finally lowering.
            Stmt::Throw(expression) => {
                let value = self.compile_expr(expression)?;
                self.emit_expr(expression, Instruction::Throw { src: value })?;
                Ok(())
            }
            Stmt::Try {
                try_block,
                catch_parameter,
                catch_block,
                finally_block,
            } => self.compile_try(try_block, catch_parameter, catch_block, finally_block),
            Stmt::With { .. } => Err(CompileError::unsupported("with statement")),
            Stmt::Unsupported(message) => Err(CompileError::unsupported(message.clone())),
        }
    }

    pub(super) fn compile_block(&mut self, block: &Block) -> Result<(), CompileError> {
        let items = &block.statements;
        let has_block_functions = items.iter().any(|item| {
            matches!(item, StmtListItem::Declaration(d) if matches!(&**d, Decl::Function(_)))
        });
        if has_block_functions {
            self.push_block()?;
            // Hoist: declare each block-level function as a lexical binding and
            // emit its closure at block entry, before any statements run.
            let mut function_names = Vec::new();
            for item in items {
                if let StmtListItem::Declaration(declaration) = item
                    && let Decl::Function(function) = &**declaration
                {
                    function_names.push(self.identifier_name(&function.name));
                }
            }
            for name in &function_names {
                self.declare_lexical(name.clone(), true)?;
            }
            self.predeclare_lexicals(items)?;
            self.reset_current_lexicals()?;
            for item in items {
                if let StmtListItem::Declaration(declaration) = item
                    && let Decl::Function(function) = &**declaration
                {
                    let name = self.identifier_name(&function.name);
                    self.state()?.hoisted_functions.insert(name.clone());
                    let function_index = self.compile_function_declaration(function)?;
                    let value = self.alloc_reg()?;
                    if function.is_generator {
                        self.emit(
                            0,
                            Instruction::GeneratorCreate {
                                dst: value,
                                function: function_index,
                            },
                        )?;
                    } else {
                        self.emit(
                            0,
                            Instruction::MakeFunction {
                                dst: value,
                                function: function_index,
                            },
                        )?;
                    }
                    self.emit_function_metadata_for_params(&function.params, value, &name)?;
                    match self.lookup(&name)? {
                        BindingSlot::Local { slot, .. } => {
                            self.emit(0, Instruction::InitReg { slot, src: value })?;
                        }
                        _ => {}
                    }
                }
            }
            for item in items {
                self.compile_item(item)?;
            }
            return self.pop_block();
        }
        self.push_block()?;
        self.predeclare_lexicals(items)?;
        self.reset_current_lexicals()?;
        for item in items {
            self.compile_item(item)?;
        }
        self.pop_block()
    }

    pub(super) fn compile_var(&mut self, declaration: &VarDeclaration) -> Result<(), CompileError> {
        match declaration {
            VarDeclaration::Var(variables) => {
                for variable in variables {
                    if let Some(initializer) = &variable.init {
                        let value = self.compile_expr(initializer)?;
                        if let Binding::Identifier(identifier) = &variable.binding {
                            self.emit_function_name_inference(
                                initializer,
                                value,
                                &identifier.name,
                            )?;
                        }
                        self.bind_binding(&variable.binding, value, BindMode::Store)?;
                    }
                }
                Ok(())
            }
        }
    }

    pub(super) fn compile_if(
        &mut self,
        cond: &Expr,
        then_branch: &Stmt,
        else_branch: &Option<Box<Stmt>>,
    ) -> Result<(), CompileError> {
        let condition = self.compile_expr(cond)?;
        let false_jump = self.emit_expr(
            cond,
            Instruction::JumpIfFalse {
                condition,
                target: 0,
            },
        )?;
        self.compile_statement(then_branch)?;
        if let Some(else_node) = else_branch {
            let end_jump = self.emit(0, Instruction::Jump { target: 0 })?;
            let else_start = self.here()?;
            self.patch(false_jump, else_start)?;
            self.compile_statement(else_node)?;
            let end = self.here()?;
            self.patch(end_jump, end)?;
        } else {
            let end = self.here()?;
            self.patch(false_jump, end)?;
        }
        Ok(())
    }

    pub(super) fn compile_while(&mut self, cond: &Expr, body: &Stmt) -> Result<(), CompileError> {
        let start = self.here()?;
        let condition = self.compile_expr(cond)?;
        let exit = self.emit_expr(
            cond,
            Instruction::JumpIfFalse {
                condition,
                target: 0,
            },
        )?;
        self.push_loop_scopes()?;
        self.compile_statement(body)?;
        let continues = self
            .state()?
            .continue_stack
            .pop()
            .ok_or_else(|| CompileError::internal("continue stack underflow"))?;
        for patch in continues.jumps {
            self.patch(patch, start)?;
        }
        let breaks = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        self.emit(
            0,
            Instruction::Jump {
                target: u32::try_from(start)
                    .map_err(|_| CompileError::internal("jump overflow"))?,
            },
        )?;
        let end = self.here()?;
        self.patch(exit, end)?;
        for patch in breaks.jumps {
            self.patch(patch, end)?;
        }
        Ok(())
    }

    pub(super) fn compile_do_while(
        &mut self,
        body: &Stmt,
        cond: &Expr,
    ) -> Result<(), CompileError> {
        let start = self.here()?;
        self.push_loop_scopes()?;
        self.compile_statement(body)?;
        let continue_target = self.here()?;
        let continues = self
            .state()?
            .continue_stack
            .pop()
            .ok_or_else(|| CompileError::internal("continue stack underflow"))?;
        for patch in continues.jumps {
            self.patch(patch, continue_target)?;
        }
        let breaks = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        let condition = self.compile_expr(cond)?;
        self.emit_expr(
            cond,
            Instruction::JumpIfTrue {
                condition,
                target: u32::try_from(start)
                    .map_err(|_| CompileError::internal("jump overflow"))?,
            },
        )?;
        let end = self.here()?;
        for patch in breaks.jumps {
            self.patch(patch, end)?;
        }
        Ok(())
    }

    pub(super) fn compile_for(
        &mut self,
        init: &Option<ForLoopInitializer>,
        cond: &Option<Expr>,
        step: &Option<Expr>,
        body: &Stmt,
    ) -> Result<(), CompileError> {
        let lexical = matches!(init, Some(ForLoopInitializer::Lexical(_)));
        if lexical {
            self.push_block()?;
            if let Some(ForLoopInitializer::Lexical(init)) = init {
                self.predeclare_lexical_declaration(init)?;
            }
            // A `for (let ...)` statement can itself be executed more than once
            // (for example, when it sits inside another loop). Each execution
            // creates the loop's initial lexical environment again, so the
            // header bindings must re-enter the TDZ before their initializers
            // run. The loop's back-edge targets the condition, so this reset
            // executes once per `for` statement execution, not per iteration.
            self.reset_current_lexicals()?;
        }
        match init {
            Some(ForLoopInitializer::Expression(expression)) => {
                let value = self.compile_expr(expression)?;
                self.emit_expr(expression, Instruction::Pop { src: value })?;
            }
            // @trace REQ-BAOJS-014 a pattern head only exists for for-in/of
            // (compile_for_in_of); a plain `for` initializer can never hold one.
            Some(ForLoopInitializer::Pattern(_)) => {
                return Err(CompileError::internal(
                    "a destructuring pattern cannot be a plain for initializer",
                ));
            }
            Some(ForLoopInitializer::Var(declaration)) => self.compile_var(declaration)?,
            Some(ForLoopInitializer::Lexical(init)) => self.compile_lexical(init)?,
            None => {}
        }
        // @trace REQ-PURE-015 §14.7.4.8 ForBodyEvaluation step 2: a lexical header
        // creates a per-iteration environment (a fresh copy of the captured header
        // bindings) before the first test, so closures created in the initializer
        // keep the header cell while the test/body/increment run on the copy.
        if lexical {
            self.emit_fresh_header_cells()?;
        }
        let condition_start = self.here()?;
        let exit = if let Some(condition_expression) = cond {
            let condition = self.compile_expr(condition_expression)?;
            Some(self.emit_expr(
                condition_expression,
                Instruction::JumpIfFalse {
                    condition,
                    target: 0,
                },
            )?)
        } else {
            None
        };
        self.push_loop_scopes()?;
        self.compile_statement(body)?;
        let continue_target = self.here()?;
        let continues = self
            .state()?
            .continue_stack
            .pop()
            .ok_or_else(|| CompileError::internal("continue stack underflow"))?;
        for patch in continues.jumps {
            self.patch(patch, continue_target)?;
        }
        let breaks = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        // @trace REQ-PURE-015 §14.7.4.8 ForBodyEvaluation step e: after each
        // completed body the header bindings are copied into the next
        // iteration's environment, so this iteration's closures keep the cell
        // they captured and the increment runs on the copy.
        if lexical {
            self.emit_fresh_header_cells()?;
        }
        if let Some(final_expression) = step {
            let result = self.compile_expr(final_expression)?;
            self.emit_expr(final_expression, Instruction::Pop { src: result })?;
        }
        self.emit(
            0,
            Instruction::Jump {
                target: u32::try_from(condition_start)
                    .map_err(|_| CompileError::internal("jump overflow"))?,
            },
        )?;
        let end = self.here()?;
        if let Some(exit) = exit {
            self.patch(exit, end)?;
        }
        for patch in breaks.jumps {
            self.patch(patch, end)?;
        }
        if lexical {
            self.pop_block()?;
        }
        Ok(())
    }

    /// @trace REQ-BAOJS-002/REQ-PURE-015 `for-in`/`for-of`/`for-await-of`.
    ///
    /// `for-of` drives the real iterator protocol: `GetIterator` produces the
    /// iterator, each loop iteration calls `IteratorNext` and reads
    /// `.done`/`.value`, and a `try`/`finally` around the body runs
    /// `IteratorClose` on `break`/`throw`/early `return` (§13.7.5.13
    /// ForIn/OfBodyEvaluation with the `iteratorRecord` close steps).
    ///
    /// `for-in` enumerates own string keys through `OwnKeys` (property
    /// enumeration is not the iteration protocol; §13.7.5.9 ForIn/OfHeadEvaluation
    /// step 6 uses `EnumerateObjectProperties`, which is exactly this
    /// snapshot of keys — an object with a `Symbol.iterator` is still
    /// enumerated by key).
    ///
    /// `for-await-of` uses `GetAsyncIterator` and awaits each `next()` result:
    /// the loop body evaluates `Await(nextResult)` before reading
    /// `.done`/`.value`, matching §27.6.3.8 AsyncIteratorStep.
    pub(super) fn compile_for_in_of(
        &mut self,
        left: &ForLoopInitializer,
        right: &Expr,
        body: &Stmt,
        is_of: bool,
        is_await: bool,
    ) -> Result<(), CompileError> {
        // @trace REQ-BAOJS-002 a `for await` outside an async function (or an
        // async generator) has no async frame to suspend; the parser admits the
        // syntax in any context, so the compiler rejects it here.
        if is_await && !self.state_ref()?.is_async {
            return Err(CompileError::unsupported(
                "for-await-of outside an async function",
            ));
        }
        let lexical = matches!(left, ForLoopInitializer::Lexical(_));
        if lexical {
            self.push_block()?;
            if let ForLoopInitializer::Lexical(declaration) = left {
                self.predeclare_lexical_declaration(declaration)?;
                // @trace REQ-PURE-015 the head bindings enter the loop's
                // temporal dead zone before the right-hand side is evaluated
                // (`for (const x of x)` is a ReferenceError).
                self.reset_current_lexicals()?;
            }
        }
        // @trace REQ-PURE-015 legacy for-in initialisers (`var x = 1 in obj`)
        // are evaluated once before iteration.
        if let ForLoopInitializer::Var(VarDeclaration::Var(variables)) = left {
            for variable in variables {
                if let Some(init) = &variable.init {
                    let value = self.compile_expr(init)?;
                    self.bind_binding(&variable.binding, value, BindMode::Store)?;
                }
            }
        }
        if !is_of {
            return self.compile_for_in_loop(left, right, body, lexical);
        }
        self.compile_for_of_loop(left, right, body, lexical, is_await)
    }

    /// @trace REQ-PURE-015 `for-in`: the enumerated key snapshot is produced
    /// once by `OwnKeys`; the loop walks it by index. `null`/`undefined` yield
    /// an empty key list (spec: no keys), so no iteration runs.
    fn compile_for_in_loop(
        &mut self,
        left: &ForLoopInitializer,
        right: &Expr,
        body: &Stmt,
        lexical: bool,
    ) -> Result<(), CompileError> {
        let source = self.compile_expr(right)?;
        let values = self.alloc_reg()?;
        self.emit_expr(
            right,
            Instruction::OwnKeys {
                dst: values,
                source,
            },
        )?;
        let cursor = self.alloc_reg()?;
        let zero = self.number_constant(0.0)?;
        self.emit(
            0,
            Instruction::Const {
                dst: cursor,
                constant: zero,
            },
        )?;
        let length = self.alloc_reg()?;
        let length_name = self.name_constant("length")?;
        self.emit(
            0,
            Instruction::GetProp {
                dst: length,
                object: values,
                name: length_name,
            },
        )?;
        self.push_loop_scopes()?;
        let loop_start = self.here()?;
        let condition = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Binary {
                dst: condition,
                op: BcBinaryOp::Less,
                lhs: cursor,
                rhs: length,
            },
        )?;
        let exit = self.emit(
            0,
            Instruction::JumpIfFalse {
                condition,
                target: 0,
            },
        )?;
        let value = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::GetElem {
                dst: value,
                object: values,
                key: cursor,
            },
        )?;
        if lexical {
            self.reset_current_lexicals()?;
        }
        self.bind_for_head(left, value)?;
        self.compile_statement(body)?;
        let continue_target = self.here()?;
        let one = self.number_constant(1.0)?;
        let one_value = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Const {
                dst: one_value,
                constant: one,
            },
        )?;
        self.emit(
            0,
            Instruction::Binary {
                dst: cursor,
                op: BcBinaryOp::Add,
                lhs: cursor,
                rhs: one_value,
            },
        )?;
        self.emit(
            0,
            Instruction::Jump {
                target: u32::try_from(loop_start)
                    .map_err(|_| CompileError::internal("jump overflow"))?,
            },
        )?;
        let end = self.here()?;
        self.patch(exit, end)?;
        let breaks = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        let continues = self
            .state()?
            .continue_stack
            .pop()
            .ok_or_else(|| CompileError::internal("continue stack underflow"))?;
        for jump in breaks.jumps {
            self.patch(jump, end)?;
        }
        for jump in continues.jumps {
            self.patch(jump, continue_target)?;
        }
        if lexical {
            self.pop_block()?;
        }
        Ok(())
    }

    /// @trace REQ-BAOJS-002 `for-of` and `for-await-of`: the real iterator
    /// protocol (GetIterator + IteratorNext + IteratorClose), never an eager
    /// snapshot. `for-await-of` additionally awaits each step
    /// (`GetAsyncIterator` + `Await` on the `next()` promise).
    ///
    /// IteratorClose-on-abrupt-completion lowering:
    /// - `throw` — the loop body sits in a catch-only `try` whose pad runs
    ///   `AsyncIteratorClose`/`IteratorClose` with `throw_mode: true` (the
    ///   original throw completion outranks close errors) and re-throws the
    ///   original value. A `for-await-of` close awaits its own `return()`
    ///   result through the VM's AsyncSuspension state machine before that
    ///   re-throw; the instruction itself owns the await and resume.
    /// - `break` / labelled `continue` / `return` — `compile_break` /
    ///   `compile_continue` / `compile_return` route the completion through
    ///   enclosing `finally` pads and for-of closes in innermost-to-outermost
    ///   lexical order (`emit_abrupt_exit`), through
    ///   `BreakScope::iterator_close`, so a close error propagates and each
    ///   exited iterator closes exactly once.
    /// - normal completion (`done: true`) needs no close (§13.7.5.13 only
    ///   closes on abrupt completion).
    fn compile_for_of_loop(
        &mut self,
        left: &ForLoopInitializer,
        right: &Expr,
        body: &Stmt,
        lexical: bool,
        is_await: bool,
    ) -> Result<(), CompileError> {
        let source = self.compile_expr(right)?;
        let iterator = self.alloc_reg()?;
        let iterator_instruction = if is_await {
            Instruction::GetAsyncIterator {
                dst: iterator,
                source,
            }
        } else {
            Instruction::GetIterator {
                dst: iterator,
                source,
            }
        };
        self.emit_expr(right, iterator_instruction)?;
        // ---- catch-only try: close the iterator when the body throws ----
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
            has_finally: false,
            handler_live: true,
            state: state_register,
            retval: retval_register,
            finally_handler: None,
            pending_jumps: Vec::new(),
        });
        self.push_loop_scopes_with(Some(IteratorCloseScope { iterator, is_await }))?;
        let loop_start = self.here()?;
        let result = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::IteratorNext {
                dst: result,
                iterator,
            },
        )?;
        // @trace REQ-BAOJS-002 §27.6.3.8 for-await-of awaits each next() step.
        let awaited = self.alloc_reg()?;
        if is_await {
            let number = self.next_generator_state()?;
            let state_slot = self
                .state_ref()?
                .generator_state_slot
                .ok_or_else(|| CompileError::internal("async state slot is missing"))?;
            let state_value = self.number_constant(f64::from(number))?;
            self.emit(
                0,
                Instruction::Const {
                    dst: state_slot,
                    constant: state_value,
                },
            )?;
            self.emit(
                0,
                Instruction::Await {
                    dst: awaited,
                    value: result,
                    next_state: number,
                },
            )?;
            let arm = self.here()?;
            self.set_generator_arm(number, arm)?;
        } else {
            self.emit(
                0,
                Instruction::Move {
                    dst: awaited,
                    src: result,
                },
            )?;
        }
        let done_key = self.name_constant("done")?;
        let done = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::GetProp {
                dst: done,
                object: awaited,
                name: done_key,
            },
        )?;
        // `done: true` leaves the guarded region: pop the handler and jump to
        // the loop exit (the iterator is exhausted, no close needed).
        let exit = self.emit(
            0,
            Instruction::JumpIfTrue {
                condition: done,
                target: 0,
            },
        )?;
        let value_key = self.name_constant("value")?;
        let value = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::GetProp {
                dst: value,
                object: awaited,
                name: value_key,
            },
        )?;
        if lexical {
            self.reset_current_lexicals()?;
        }
        self.bind_for_head(left, value)?;
        self.compile_statement(body)?;
        let continue_target = self.here()?;
        self.emit(
            0,
            Instruction::Jump {
                target: u32::try_from(loop_start)
                    .map_err(|_| CompileError::internal("jump overflow"))?,
            },
        )?;
        // `done: true` leaves the guarded region: pop the handler (the loop
        // completed normally, so no IteratorClose runs) and fall through past
        // the catch pad. The `TryPop` must run on the done path only, so the
        // exit jump targets it, then the after-catch jump skips the pad.
        let exit_here = self.here()?;
        self.patch(exit, exit_here)?;
        self.emit(0, Instruction::TryPop)?;
        let jump_after_catch = self.emit(0, Instruction::Jump { target: 0 })?;
        // ---- catch pad: close the iterator, then re-throw ----
        let context = self
            .state()?
            .try_stack
            .pop()
            .ok_or_else(|| CompileError::internal("for-of try context vanished"))?;
        if context.handler_index != handler_index {
            return Err(CompileError::internal("for-of try context mismatch"));
        }
        let catch_pad = self.here()?;
        self.set_handler_catch(handler_index, catch_pad)?;
        self.emit_iterator_close_for(IteratorCloseScope { iterator, is_await }, true)?;
        self.emit(
            0,
            Instruction::Throw {
                src: payload_register,
            },
        )?;
        let end = self.here()?;
        self.patch(jump_after_catch, end)?;
        let breaks = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        let continues = self
            .state()?
            .continue_stack
            .pop()
            .ok_or_else(|| CompileError::internal("continue stack underflow"))?;
        for jump in breaks.jumps {
            self.patch(jump, end)?;
        }
        for jump in continues.jumps {
            self.patch(jump, continue_target)?;
        }
        if lexical {
            self.pop_block()?;
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 binds the `for-in`/`for-of` head to `value`:
    /// a lexical/`var` declaration initialises or stores its (destructuring)
    /// binding, while an assignment target receives the value.
    fn bind_for_head(
        &mut self,
        left: &ForLoopInitializer,
        value: Register,
    ) -> Result<(), CompileError> {
        match left {
            ForLoopInitializer::Lexical(declaration) => {
                if let LexicalDecl::Let(variables) | LexicalDecl::Const(variables) = declaration {
                    for variable in variables {
                        self.bind_binding(&variable.binding, value, BindMode::Initialize)?;
                    }
                }
            }
            ForLoopInitializer::Var(VarDeclaration::Var(variables)) => {
                for variable in variables {
                    self.bind_binding(&variable.binding, value, BindMode::Store)?;
                }
            }
            ForLoopInitializer::Expression(expression) => {
                self.compile_assign_target_expr(expression, value)?;
            }
            // @trace REQ-BAOJS-014 DestructuringAssignmentEvaluation of the
            // for-in/of assignment head: the pattern writes every element into
            // its target with Store mode (the head is an assignment target,
            // not a declaration, so an unresolvable identifier in sloppy mode
            // creates the global binding through SetGlobal).
            ForLoopInitializer::Pattern(pattern) => {
                self.bind_pattern(pattern, value, BindMode::Store)?;
            }
        }
        Ok(())
    }

    pub(super) fn compile_labelled(
        &mut self,
        label: &Identifier,
        body: &Stmt,
    ) -> Result<(), CompileError> {
        let mut labels = vec![label.name.clone()];
        let mut inner: &Stmt = body;
        while let Stmt::Labelled {
            label: next_label,
            body: next_body,
        } = inner
        {
            labels.push(next_label.name.clone());
            inner = next_body;
        }
        let finally_depth = self.finally_depth()?;
        let try_depth = self.state_ref()?.try_stack.len();
        self.state()?.break_stack.push(BreakScope {
            jumps: Vec::new(),
            finally_depth,
            try_depth,
            labels: labels.clone(),
            iterator_close: None,
        });
        let loop_like = matches!(
            inner,
            Stmt::While { .. }
                | Stmt::DoWhile { .. }
                | Stmt::For { .. }
                | Stmt::ForIn { .. }
                | Stmt::ForOf { .. }
        );
        let saved = std::mem::take(&mut self.state()?.pending_labels);
        if loop_like {
            self.state()?.pending_labels = labels;
        }
        let result = self.compile_statement(inner);
        self.state()?.pending_labels = saved;
        let scope = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        let end = self.here()?;
        for jump in scope.jumps {
            self.patch(jump, end)?;
        }
        result
    }

    pub(super) fn compile_assign_target_expr(
        &mut self,
        expression: &Expr,
        value: Register,
    ) -> Result<(), CompileError> {
        match &expression.kind {
            ExprKind::Identifier(identifier) => {
                let name = self.identifier_name(identifier);
                match self.lookup(&name)? {
                    BindingSlot::Local { slot, .. } => {
                        self.emit(0, Instruction::StoreReg { slot, src: value })?;
                    }
                    BindingSlot::Upvalue { index } => {
                        self.emit(0, Instruction::SetUpvalue { index, src: value })?;
                    }
                    BindingSlot::Global => {
                        let constant = self.name_constant(&name)?;
                        self.emit(
                            0,
                            Instruction::SetGlobal {
                                name: constant,
                                src: value,
                            },
                        )?;
                    }
                    BindingSlot::SelfValue => {
                        self.emit(0, Instruction::SetSelf { src: value })?;
                    }
                }
                Ok(())
            }
            ExprKind::PropertyAccess(access) => self.emit_member_store(access, value),
            ExprKind::Parenthesized(inner) => self.compile_assign_target_expr(inner, value),
            // The parser turns every DestructuringAssignmentTarget head into
            // `ForLoopInitializer::Pattern` (`target_to_for_head`); any other
            // expression reaching here is an engine invariant break, not a
            // user-level surface gap.
            _ => Err(CompileError::internal(
                "for-in/of assignment head is not an identifier, property reference or pattern",
            )),
        }
    }

    pub(super) fn compile_switch(
        &mut self,
        value: &Expr,
        cases: &[Case],
    ) -> Result<(), CompileError> {
        // The discriminant is evaluated in the enclosing scope; the CaseBlock
        // lexical environment is created and instantiated only afterwards
        // (ECMA-262 14.12.4: GetValue(expr) precedes BlockDeclarationInstantiation).
        let discriminant = self.compile_expr(value)?;
        self.push_block()?;
        self.predeclare_lexicals_from_cases(cases)?;
        // @trace REQ-PURE-015 function declarations in a CaseBlock are
        // instantiated when the CaseBlock environment is created, so every case
        // body sees them before matching.
        let mut case_functions = Vec::new();
        for case in cases {
            for item in &case.body {
                if let StmtListItem::Declaration(declaration) = item
                    && let Decl::Function(function) = &**declaration
                {
                    case_functions.push(function);
                }
            }
        }
        for function in &case_functions {
            let name = self.identifier_name(&function.name);
            self.declare_lexical(name, true)?;
        }
        // Every evaluation of the switch creates the CaseBlock environment
        // again, so its lexical bindings start in the TDZ on each entry. The
        // case expressions are evaluated inside this environment.
        self.reset_current_lexicals()?;
        for function in case_functions {
            let name = self.identifier_name(&function.name);
            self.state()?.hoisted_functions.insert(name.clone());
            let function_index = self.compile_function_declaration(function)?;
            let value = self.alloc_reg()?;
            if function.is_generator {
                self.emit(
                    0,
                    Instruction::GeneratorCreate {
                        dst: value,
                        function: function_index,
                    },
                )?;
            } else {
                self.emit(
                    0,
                    Instruction::MakeFunction {
                        dst: value,
                        function: function_index,
                    },
                )?;
            }
            self.emit_function_metadata_for_params(&function.params, value, &name)?;
            match self.lookup(&name)? {
                BindingSlot::Local { slot, .. } => {
                    self.emit(0, Instruction::InitReg { slot, src: value })?;
                }
                _ => {}
            }
        }
        let mut case_jumps: Vec<(usize, usize)> = Vec::new();
        let mut default_case = None;
        for (case_index, case) in cases.iter().enumerate() {
            if let Some(condition) = &case.condition {
                let case_value = self.compile_expr(condition)?;
                let equal = self.alloc_reg()?;
                self.emit(
                    condition.span.start.line,
                    Instruction::Binary {
                        dst: equal,
                        op: BcBinaryOp::StrictEq,
                        lhs: discriminant,
                        rhs: case_value,
                    },
                )?;
                let jump = self.emit(
                    0,
                    Instruction::JumpIfTrue {
                        condition: equal,
                        target: 0,
                    },
                )?;
                case_jumps.push((case_index, jump));
            } else {
                default_case = Some(case_index);
            }
        }
        let no_match = self.emit(0, Instruction::Jump { target: 0 })?;
        self.push_break_scope()?;
        let mut body_starts = Vec::new();
        for (case_index, case) in cases.iter().enumerate() {
            let body_start = self.here()?;
            body_starts.push(body_start);
            for (target_case, jump) in &case_jumps {
                if *target_case == case_index {
                    self.patch(*jump, body_start)?;
                }
            }
            for item in &case.body {
                self.compile_item(item)?;
            }
        }
        let end = self.here()?;
        let default_target = default_case
            .and_then(|index| body_starts.get(index).copied())
            .unwrap_or(end);
        self.patch(no_match, default_target)?;
        let breaks = self
            .state()?
            .break_stack
            .pop()
            .ok_or_else(|| CompileError::internal("break stack underflow"))?;
        for patch in breaks.jumps {
            self.patch(patch, end)?;
        }
        self.pop_block()?;
        Ok(())
    }

    pub(super) fn predeclare_lexicals_from_cases(
        &mut self,
        cases: &[Case],
    ) -> Result<(), CompileError> {
        for case in cases {
            self.predeclare_lexicals(&case.body)?;
        }
        Ok(())
    }
}
