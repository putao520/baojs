use super::constants::{cook_tagged_quasi, cook_template_literal, template_raw_value};
use super::*;

impl Compiler {
    pub(super) fn emit_member_store(
        &mut self,
        access: &PropertyAccess,
        value: Register,
    ) -> Result<(), CompileError> {
        match &access.field {
            PropertyAccessField::Const(name) => {
                let object = self.compile_expr(&access.target)?;
                let constant = self.name_constant(name)?;
                self.emit(
                    0,
                    Instruction::SetProp {
                        object,
                        name: constant,
                        src: value,
                    },
                )?;
            }
            PropertyAccessField::Computed(expression) => {
                let object = self.compile_expr(&access.target)?;
                let key = self.compile_expr(expression)?;
                self.emit(
                    0,
                    Instruction::SetElem {
                        object,
                        key,
                        src: value,
                    },
                )?;
            }
            PropertyAccessField::OptionalConst(_)
            | PropertyAccessField::OptionalComputed(_)
            | PropertyAccessField::Private(_)
            | PropertyAccessField::OptionalPrivate(_) => {
                return Err(CompileError::unsupported(
                    "optional/private access cannot be an assignment target",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn compile_expr(&mut self, expression: &Expr) -> Result<Register, CompileError> {
        let destination = self.alloc_reg()?;
        self.compile_expr_into(expression, destination)?;
        Ok(destination)
    }

    pub(super) fn compile_expr_into(
        &mut self,
        expression: &Expr,
        destination: Register,
    ) -> Result<(), CompileError> {
        match &expression.kind {
            ExprKind::Identifier(identifier) => {
                let name = self.identifier_name(&identifier);
                match self.lookup(&name)? {
                    BindingSlot::Local { slot, .. } => {
                        self.emit_expr(
                            expression,
                            Instruction::LoadReg {
                                dst: destination,
                                slot,
                            },
                        )?;
                    }
                    BindingSlot::Upvalue { index } => {
                        // @trace REQ-PURE-015 captured outer binding.
                        self.emit_expr(
                            expression,
                            Instruction::GetUpvalue {
                                dst: destination,
                                index,
                            },
                        )?;
                    }
                    BindingSlot::SelfValue => {
                        self.emit_expr(expression, Instruction::LoadSelf { dst: destination })?;
                    }
                    BindingSlot::Global => {
                        let constant = self.name_constant(&name)?;
                        self.emit_expr(
                            expression,
                            Instruction::GetGlobal {
                                dst: destination,
                                name: constant,
                            },
                        )?;
                    }
                }
                Ok(())
            }
            ExprKind::Literal(literal) => self.compile_literal(literal, destination),
            ExprKind::Array(array) => self.compile_array(array, destination),
            ExprKind::Object(object) => self.compile_object(object, destination),
            ExprKind::Function(function) => {
                // @trace REQ-PURE-015 AC11 generator function expressions
                // compile through the state-machine lowering; @trace
                // REQ-BAOJS-001 D2 async function expressions use the same
                // machinery. Async generators remain outside this slice.
                if function.is_generator && function.is_async {
                    return Err(CompileError::unsupported(
                        "async generator function (for-await-of / async iteration not supported)",
                    ));
                }
                let self_name = function
                    .name
                    .as_ref()
                    .map(|name| self.identifier_name(name));
                let display_name = self_name.clone().unwrap_or_default();
                let index = self.compile_function(
                    &function.params,
                    &function.body,
                    self_name,
                    function.is_generator,
                    function.is_async,
                )?;
                if function.is_generator {
                    self.emit_expr(
                        expression,
                        Instruction::GeneratorCreate {
                            dst: destination,
                            function: index,
                        },
                    )?;
                } else {
                    self.emit_expr(
                        expression,
                        Instruction::MakeFunction {
                            dst: destination,
                            function: index,
                        },
                    )?;
                }
                // @trace REQ-BAOJS-030 §10.2.9/§10.3.3/§10.3.4: a named
                // function expression carries its own name; an anonymous one
                // starts with the empty name and NamedEvaluation redefines it
                // in name-providing contexts. `length` is always materialised.
                self.emit_function_metadata_for_params(
                    &function.params,
                    destination,
                    &display_name,
                )?;
                Ok(())
            }
            ExprKind::PropertyAccess(access) => {
                if Self::chain_has_optional(expression) {
                    self.compile_optional_chain(expression, destination)
                } else {
                    self.compile_property_get(access, destination)
                }
            }
            // @trace REQ-BAOJS-005 §12.3.7.3 super property access.
            ExprKind::SuperProperty(field) => match field {
                PropertyAccessField::Const(name) => {
                    let constant = self.name_constant(name)?;
                    self.emit_expr(
                        expression,
                        Instruction::SuperProp {
                            dst: destination,
                            name: constant,
                        },
                    )?;
                    Ok(())
                }
                PropertyAccessField::Computed(key) => {
                    let key = self.compile_expr(key)?;
                    self.emit_expr(
                        expression,
                        Instruction::SuperElem {
                            dst: destination,
                            key,
                        },
                    )?;
                    Ok(())
                }
                PropertyAccessField::OptionalConst(_)
                | PropertyAccessField::OptionalComputed(_)
                | PropertyAccessField::Private(_)
                | PropertyAccessField::OptionalPrivate(_) => {
                    Err(CompileError::unsupported("optional/private super property"))
                }
            },
            ExprKind::Call(call) => {
                if Self::chain_has_optional(expression) {
                    self.compile_optional_chain(expression, destination)
                } else {
                    self.compile_call(call, destination)
                }
            }
            ExprKind::Template(template) => self.compile_template(template, destination),
            ExprKind::Assign(assign) => self.compile_assign(assign, destination),
            ExprKind::Unary(unary) => self.compile_unary(unary, destination),
            ExprKind::Update(update) => self.compile_update(update, destination),
            ExprKind::Binary(binary) => self.compile_binary(binary, destination),
            ExprKind::Conditional(conditional) => {
                self.compile_conditional(conditional, destination)
            }
            ExprKind::Parenthesized(parenthesized) => {
                self.compile_expr_into(parenthesized, destination)
            }
            // @trace REQ-PURE-015 object-model surface.
            ExprKind::This => {
                self.emit_expr(expression, Instruction::LoadThis { dst: destination })?;
                Ok(())
            }
            ExprKind::New(new_expression) => {
                let callee = self.compile_expr(&new_expression.callee)?;
                let arguments = new_expression.args.as_deref().unwrap_or(&[]);
                // @trace REQ-BAOJS-038 `new C(...xs)` evaluates the callee
                // first, then builds the argument list through the iteration
                // protocol when any argument is a spread.
                if Self::arguments_contain_spread(arguments) {
                    let array = self.compile_spread_arguments(arguments)?;
                    self.emit(
                        0,
                        Instruction::ConstructSpread {
                            dst: destination,
                            callee,
                            args: array,
                        },
                    )?;
                } else {
                    let registers = self.compile_call_arguments(arguments)?;
                    self.emit(
                        0,
                        Instruction::Construct {
                            dst: destination,
                            callee,
                            args: registers,
                        },
                    )?;
                }
                Ok(())
            }
            // @trace REQ-BAOJS-004 a regexp literal compiles to an internal
            // callee call with the static pattern and flags; each evaluation
            // allocates a fresh instance (§12.2.6.1).
            ExprKind::RegExp(pattern, flags) => {
                let pattern_register = self.alloc_reg()?;
                let constant = self.string_constant(pattern.encode_utf16().collect())?;
                self.emit_expr(
                    expression,
                    Instruction::Const {
                        dst: pattern_register,
                        constant,
                    },
                )?;
                let flags_register = self.alloc_reg()?;
                let constant = self.string_constant(flags.encode_utf16().collect())?;
                self.emit_expr(
                    expression,
                    Instruction::Const {
                        dst: flags_register,
                        constant,
                    },
                )?;
                let helper = self.alloc_reg()?;
                let marker = self.name_constant(crate::builtins::REGEXP_LITERAL_INTERNAL)?;
                self.emit(
                    0,
                    Instruction::GetGlobal {
                        dst: helper,
                        name: marker,
                    },
                )?;
                self.emit_expr(
                    expression,
                    Instruction::Call {
                        dst: destination,
                        function: helper,
                        args: vec![pattern_register, flags_register],
                    },
                )?;
                Ok(())
            }
            ExprKind::TaggedTemplate(tag, template) => {
                self.compile_tagged_template(tag, template, destination)
            }
            ExprKind::Spread(_) => Err(CompileError::unsupported("spread element")),
            // @trace REQ-BAOJS-038 arrow function expression: compiles as a
            // closure chunk whose `this`/`new.target`/`self` are captured from
            // the creating frame as synthetic upvalues; the result is an
            // anonymous function value (NamedEvaluation redefines `name` in
            // name-providing contexts).
            ExprKind::Arrow(arrow) => {
                let index =
                    self.compile_arrow_function(&arrow.params, &arrow.body, arrow.is_async)?;
                self.emit_expr(
                    expression,
                    Instruction::MakeFunction {
                        dst: destination,
                        function: index,
                    },
                )?;
                let params = crate::parser::FormalParameterList {
                    params: arrow.params.clone(),
                    span: crate::parser::Span::default(),
                };
                // §15.2.3 / §10.3.4: the arrow's own `name` starts as the
                // empty string (an anonymous function); a name-providing
                // context (`let f = () => {}`, object property value, parameter
                // default) redefines it with NamedEvaluation through
                // `emit_function_name_inference`, which recognises Arrow as an
                // anonymous function definition.
                self.emit_function_metadata_for_params(&params, destination, "")?;
                Ok(())
            }
            // @trace REQ-BAOJS-005 class expressions lower through
            // ClassDefinitionEvaluation.
            ExprKind::Class(class) => {
                self.compile_class_expression(class, destination)?;
                Ok(())
            }
            ExprKind::Optional(inner) => self.compile_expr_into(inner, destination),
            // @trace REQ-BAOJS-005 §13.3.1 new.target.
            ExprKind::NewTarget => {
                self.emit_expr(expression, Instruction::LoadNewTarget { dst: destination })?;
                Ok(())
            }
            ExprKind::ImportMeta => {
                let helper = self.alloc_reg()?;
                let marker = self.name_constant(crate::builtins::IMPORT_META_INTERNAL)?;
                self.emit(
                    0,
                    Instruction::GetGlobal {
                        dst: helper,
                        name: marker,
                    },
                )?;
                self.emit_expr(
                    expression,
                    Instruction::Call {
                        dst: destination,
                        function: helper,
                        args: Vec::new(),
                    },
                )?;
                Ok(())
            }
            ExprKind::ImportCall(specifier, options) => {
                // @trace REQ-BAOJS-008 dynamic import(specifier) compiles to a
                // compiler-internal call site. The VM creates a Promise via
                // HostResolveImportedModule; options evaluate for effects
                // (import attributes remain a future proposal).
                let helper = self.alloc_reg()?;
                let marker = self.name_constant(crate::builtins::DYNAMIC_IMPORT_INTERNAL)?;
                self.emit(
                    0,
                    Instruction::GetGlobal {
                        dst: helper,
                        name: marker,
                    },
                )?;
                let mut args = vec![self.compile_expr(specifier)?];
                if let Some(options) = options {
                    args.push(self.compile_expr(options)?);
                }
                self.emit_expr(
                    expression,
                    Instruction::Call {
                        dst: destination,
                        function: helper,
                        args,
                    },
                )?;
                Ok(())
            }
            ExprKind::BinaryInPrivate(_, _) => {
                Err(CompileError::unsupported("private name (ES2022)"))
            }
            // @trace REQ-BAOJS-005 §12.3.7.1 super(): constructs the superclass
            // with the active [[NewTarget]] and binds `this`.
            ExprKind::SuperCall(arguments) => {
                // @trace REQ-BAOJS-038 `super(...xs)` builds the argument list
                // with the same ArgumentListEvaluation rules as a call; the
                // spread form reuses `SuperCallRest`, whose `rest` register is
                // any array whose elements are the arguments (the engine's
                // call surface has no fixed spread limit).
                if Self::arguments_contain_spread(arguments) {
                    let array = self.compile_spread_arguments(arguments)?;
                    self.emit_expr(
                        expression,
                        Instruction::SuperCallRest {
                            dst: destination,
                            rest: array,
                        },
                    )?;
                } else {
                    let registers = self.compile_call_arguments(arguments)?;
                    self.emit_expr(
                        expression,
                        Instruction::SuperCall {
                            dst: destination,
                            args: registers,
                        },
                    )?;
                }
                Ok(())
            }
            // @trace REQ-BAOJS-001 D2 `await expr` (§27.6.3): evaluates the
            // operand (the VM runs it through PromiseResolve at suspension
            // time), records the continuation state and emits the `Await`
            // suspension instruction. The continuation arm is registered the
            // same way a generator yield registers its resume arm.
            ExprKind::Await(argument) => self.compile_await(argument, destination),
            // @trace REQ-PURE-015 AC11 generator slice: `yield`/`yield*`
            // lower into a state-machine suspension point. The compiler
            // records a new resume state and emits `Yield { dst, value,
            // next_state }`; the VM parks the frame and resumes through the
            // entry dispatch chain.
            ExprKind::Yield(argument, delegate) => self.compile_yield(
                argument.as_deref(),
                *delegate,
                destination,
                expression.span.start.line,
            ),
            ExprKind::Unsupported(message) => Err(CompileError::unsupported(message.clone())),
        }
    }

    pub(super) fn compile_literal(
        &mut self,
        literal: &Literal,
        destination: Register,
    ) -> Result<(), CompileError> {
        let constant = match &literal.kind {
            LiteralKind::String { units, .. } => self.string_constant(units.clone())?,
            LiteralKind::Num(value) => self.number_constant(*value)?,
            LiteralKind::BigInt(raw) => self.bigint_constant(raw)?,
            LiteralKind::Bool(value) => {
                let state = self.state_ref()?;
                if *value {
                    state.well_known.true_value
                } else {
                    state.well_known.false_value
                }
            }
            LiteralKind::Null => self.state_ref()?.well_known.null,
            LiteralKind::Undefined => self.state_ref()?.well_known.undefined,
            // @trace REQ-BAOJS-004 a regexp literal never reaches the constant
            // pool: it is lowered by `compile_expr_into`'s RegExp arm, which
            // evaluates a fresh instance per evaluation.
            LiteralKind::RegExp { .. } => {
                return Err(CompileError::internal(
                    "regexp literal reached the constant path",
                ));
            }
        };
        self.emit(
            literal.span.start.line,
            Instruction::Const {
                dst: destination,
                constant,
            },
        )?;
        Ok(())
    }

    /// @trace REQ-PURE-015 template literals are lowered to a sequence of
    /// string concatenations: each literal chunk is cooked into a string
    /// constant and joined with the (stringified) substitution expressions
    /// via `BinaryOp::Add`. Substitution expressions are evaluated in source
    /// order. Tagged templates remain unsupported.
    pub(super) fn compile_template(
        &mut self,
        template: &crate::parser::TemplateLiteral,
        destination: Register,
    ) -> Result<(), CompileError> {
        let line = template.span.start.line;
        let Some(first_quasi) = template.quasis.first() else {
            return Err(CompileError::internal(
                "template literal without literal chunks",
            ));
        };
        let cooked = cook_template_literal(first_quasi.as_str()).map_err(CompileError::internal)?;
        let constant = self.string_constant(cooked)?;
        self.emit(
            line,
            Instruction::Const {
                dst: destination,
                constant,
            },
        )?;
        for (index, substitution) in template.substitutions.iter().enumerate() {
            let value = self.compile_expr(substitution)?;
            self.emit(
                0,
                Instruction::Binary {
                    dst: destination,
                    op: BcBinaryOp::Add,
                    lhs: destination,
                    rhs: value,
                },
            )?;
            let Some(quasi) = template.quasis.get(index + 1) else {
                return Err(CompileError::internal(
                    "template literal chunk count mismatch",
                ));
            };
            let cooked = cook_template_literal(quasi.as_str()).map_err(CompileError::internal)?;
            if !cooked.is_empty() {
                let next = self.alloc_reg()?;
                let constant = self.string_constant(cooked)?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: next,
                        constant,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::Binary {
                        dst: destination,
                        op: BcBinaryOp::Add,
                        lhs: destination,
                        rhs: next,
                    },
                )?;
            }
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 tagged templates (`tag\`…\``): the tag expression is
    /// evaluated first, then the template object is materialised from the static
    /// chunk text — the `strings` array holds the cooked chunks (a
    /// NotEscapeSequence chunk cooks to `undefined`) and its `raw` property
    /// holds the source chunks — then the tag is called with the template object
    /// followed by the substitution values. A `obj.tag\`…\`` tag keeps its
    /// receiver (`CallMethod`). The template object is looked up in the
    /// realm's [[TemplateMap]] by site id, so the same site returns one
    /// object across evaluations; it is installed non-writable /
    /// non-configurable (full `SetIntegrityLevel` semantics are a registered
    /// residual).
    pub(super) fn compile_tagged_template(
        &mut self,
        tag: &Expr,
        template: &crate::parser::TemplateLiteral,
        destination: Register,
    ) -> Result<(), CompileError> {
        let (function, receiver) = match &tag.kind {
            ExprKind::PropertyAccess(access)
                if matches!(
                    &access.field,
                    PropertyAccessField::Const(_) | PropertyAccessField::Computed(_)
                ) =>
            {
                let receiver = self.compile_expr(&access.target)?;
                let function = self.alloc_reg()?;
                match &access.field {
                    PropertyAccessField::Const(name) => {
                        let constant = self.name_constant(name)?;
                        self.emit(
                            0,
                            Instruction::GetProp {
                                dst: function,
                                object: receiver,
                                name: constant,
                            },
                        )?;
                    }
                    PropertyAccessField::Computed(key) => {
                        let key = self.compile_expr(key)?;
                        self.emit(
                            0,
                            Instruction::GetElem {
                                dst: function,
                                object: receiver,
                                key,
                            },
                        )?;
                    }
                    _ => {
                        return Err(CompileError::internal(
                            "tagged template receiver matched a non-const/computed field",
                        ));
                    }
                }
                (function, Some(receiver))
            }
            _ => (self.compile_expr(tag)?, None),
        };
        // @trace REQ-PURE-015 GetTemplateObject (§13.2.8.4): the site id and
        // the static chunk text are the only compile-time data; the runtime
        // builds (once) and caches the frozen array pair in the realm's
        // [[TemplateMap]], then returns the same object for later evaluations
        // of this site.
        let site = self.template_sites;
        self.template_sites = self
            .template_sites
            .checked_add(1)
            .ok_or_else(|| CompileError::internal("template site id overflow"))?;
        let site_value = self.alloc_reg()?;
        let constant = self.number_constant(f64::from(site))?;
        self.emit(
            0,
            Instruction::Const {
                dst: site_value,
                constant,
            },
        )?;
        let mut chunk_values = Vec::with_capacity(template.quasis.len() * 2);
        for quasi in &template.quasis {
            let cooked = self.alloc_reg()?;
            match cook_tagged_quasi(quasi) {
                Some(units) => {
                    let constant = self.string_constant(units)?;
                    self.emit(
                        0,
                        Instruction::Const {
                            dst: cooked,
                            constant,
                        },
                    )?;
                }
                None => {
                    let undefined = self.state_ref()?.well_known.undefined;
                    self.emit(
                        0,
                        Instruction::Const {
                            dst: cooked,
                            constant: undefined,
                        },
                    )?;
                }
            }
            chunk_values.push(cooked);
        }
        for quasi in &template.quasis {
            let raw_value = self.alloc_reg()?;
            let constant = self.string_constant(template_raw_value(quasi))?;
            self.emit(
                0,
                Instruction::Const {
                    dst: raw_value,
                    constant,
                },
            )?;
            chunk_values.push(raw_value);
        }
        let helper = self.alloc_reg()?;
        let marker = self.name_constant(crate::builtins::TEMPLATE_OBJECT_INTERNAL)?;
        self.emit(
            0,
            Instruction::GetGlobal {
                dst: helper,
                name: marker,
            },
        )?;
        let strings = self.alloc_reg()?;
        let mut template_arguments = Vec::with_capacity(chunk_values.len() + 1);
        template_arguments.push(site_value);
        template_arguments.extend(chunk_values);
        self.emit(
            0,
            Instruction::Call {
                dst: strings,
                function: helper,
                args: template_arguments,
            },
        )?;
        let mut arguments = Vec::with_capacity(template.substitutions.len() + 1);
        arguments.push(strings);
        for substitution in &template.substitutions {
            arguments.push(self.compile_expr(substitution)?);
        }
        match receiver {
            Some(this) => {
                self.emit(
                    0,
                    Instruction::CallMethod {
                        dst: destination,
                        function,
                        this,
                        args: arguments,
                    },
                )?;
            }
            None => {
                self.emit(
                    0,
                    Instruction::Call {
                        dst: destination,
                        function,
                        args: arguments,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn chain_has_optional(expression: &Expr) -> bool {
        let mut current = expression;
        loop {
            match &current.kind {
                ExprKind::PropertyAccess(access) => {
                    if matches!(
                        access.field,
                        PropertyAccessField::OptionalConst(_)
                            | PropertyAccessField::OptionalComputed(_)
                            | PropertyAccessField::OptionalPrivate(_)
                    ) {
                        return true;
                    }
                    current = &access.target;
                }
                ExprKind::Call(call) => {
                    if call.optional {
                        return true;
                    }
                    current = &call.callee;
                }
                _ => return false,
            }
        }
    }

    pub(super) fn compile_optional_chain(
        &mut self,
        expression: &Expr,
        destination: Register,
    ) -> Result<(), CompileError> {
        let mut links = Vec::new();
        let mut base = expression;
        loop {
            match &base.kind {
                ExprKind::PropertyAccess(access) => {
                    links.push(ChainLink::Property(access));
                    base = &access.target;
                }
                ExprKind::Call(call) => {
                    links.push(ChainLink::Call(call));
                    base = &call.callee;
                }
                _ => break,
            }
        }
        links.reverse();
        let mut end_jumps = Vec::new();
        let mut current = self.compile_expr(base)?;
        let mut last_receiver: Option<Register> = None;
        for link in links {
            match link {
                ChainLink::Property(access) => match &access.field {
                    PropertyAccessField::Const(name) => {
                        let next = self.alloc_reg()?;
                        let constant = self.name_constant(name)?;
                        self.emit(
                            0,
                            Instruction::GetProp {
                                dst: next,
                                object: current,
                                name: constant,
                            },
                        )?;
                        last_receiver = Some(current);
                        current = next;
                    }
                    PropertyAccessField::Computed(key) => {
                        let key_register = self.compile_expr(key)?;
                        let next = self.alloc_reg()?;
                        self.emit(
                            0,
                            Instruction::GetElem {
                                dst: next,
                                object: current,
                                key: key_register,
                            },
                        )?;
                        last_receiver = Some(current);
                        current = next;
                    }
                    PropertyAccessField::OptionalConst(name) => {
                        let jump = self.emit(
                            0,
                            Instruction::JumpIfNullish {
                                condition: current,
                                target: 0,
                            },
                        )?;
                        end_jumps.push(jump);
                        let next = self.alloc_reg()?;
                        let constant = self.name_constant(name)?;
                        self.emit(
                            0,
                            Instruction::GetProp {
                                dst: next,
                                object: current,
                                name: constant,
                            },
                        )?;
                        last_receiver = Some(current);
                        current = next;
                    }
                    PropertyAccessField::OptionalComputed(key) => {
                        let jump = self.emit(
                            0,
                            Instruction::JumpIfNullish {
                                condition: current,
                                target: 0,
                            },
                        )?;
                        end_jumps.push(jump);
                        let key_register = self.compile_expr(key)?;
                        let next = self.alloc_reg()?;
                        self.emit(
                            0,
                            Instruction::GetElem {
                                dst: next,
                                object: current,
                                key: key_register,
                            },
                        )?;
                        last_receiver = Some(current);
                        current = next;
                    }
                    PropertyAccessField::Private(_) | PropertyAccessField::OptionalPrivate(_) => {
                        return Err(CompileError::unsupported(
                            "optional/private property access",
                        ));
                    }
                },
                ChainLink::Call(call) => {
                    let function = current;
                    let receiver = last_receiver.take();
                    if call.optional {
                        let jump = self.emit(
                            0,
                            Instruction::JumpIfNullish {
                                condition: function,
                                target: 0,
                            },
                        )?;
                        end_jumps.push(jump);
                    }
                    let result = self.alloc_reg()?;
                    // @trace REQ-BAOJS-038 an optional-chain call with spread
                    // arguments evaluates the argument list dynamically after
                    // the nullish short-circuit check.
                    if Self::arguments_contain_spread(&call.args) {
                        let array = self.compile_spread_arguments(&call.args)?;
                        match receiver {
                            Some(this) => {
                                self.emit(
                                    0,
                                    Instruction::CallMethodSpread {
                                        dst: result,
                                        function,
                                        this,
                                        args: array,
                                    },
                                )?;
                            }
                            None => {
                                self.emit(
                                    0,
                                    Instruction::CallSpread {
                                        dst: result,
                                        function,
                                        args: array,
                                    },
                                )?;
                            }
                        }
                    } else {
                        let mut args = Vec::with_capacity(call.args.len());
                        for argument in &call.args {
                            args.push(self.compile_expr(argument)?);
                        }
                        match receiver {
                            Some(this) => {
                                self.emit(
                                    0,
                                    Instruction::CallMethod {
                                        dst: result,
                                        function,
                                        this,
                                        args,
                                    },
                                )?;
                            }
                            None => {
                                self.emit(
                                    0,
                                    Instruction::Call {
                                        dst: result,
                                        function,
                                        args,
                                    },
                                )?;
                            }
                        }
                    }
                    current = result;
                    last_receiver = None;
                }
            }
        }
        self.emit(
            0,
            Instruction::Move {
                dst: destination,
                src: current,
            },
        )?;
        if end_jumps.is_empty() {
            return Ok(());
        }
        let skip = self.emit(0, Instruction::Jump { target: 0 })?;
        let landing = self.here()?;
        for jump in end_jumps {
            self.patch(jump, landing)?;
        }
        let undefined = self.state_ref()?.well_known.undefined;
        self.emit(
            0,
            Instruction::Const {
                dst: destination,
                constant: undefined,
            },
        )?;
        let end = self.here()?;
        self.patch(skip, end)?;
        Ok(())
    }

    pub(super) fn compile_array(
        &mut self,
        array: &ArrayLiteral,
        destination: Register,
    ) -> Result<(), CompileError> {
        // @trace REQ-BAOJS-038 an array literal containing a spread element
        // is built dynamically: elements are appended in source order through
        // the iteration protocol (holes stay holes), with a runtime cursor
        // register so no fixed spread cap exists. A plain array literal keeps
        // the dense pre-sized `NewArray` fast path.
        let has_spread = array
            .elements
            .iter()
            .flatten()
            .any(|element| matches!(element.kind, ExprKind::Spread(_)));
        if has_spread {
            return self.compile_array_with_spread(array, destination);
        }
        let length = u32::try_from(array.elements.len())
            .map_err(|_| CompileError::unsupported("array too long"))?;
        self.emit(
            0,
            Instruction::NewArray {
                dst: destination,
                length,
            },
        )?;
        for (index, element) in array.elements.iter().enumerate() {
            let Some(element) = element else { continue };
            let key = self.alloc_reg()?;
            let key_constant = self.number_constant(f64::from(index as u32))?;
            self.emit(
                0,
                Instruction::Const {
                    dst: key,
                    constant: key_constant,
                },
            )?;
            let value = self.compile_expr(element)?;
            // @trace REQ-BAOJS-038 §13.2.5.2 ArrayAccumulation: an array
            // literal element is installed with CreateDataPropertyOrThrow,
            // i.e. an own ordinary data property and never `[[Set]]` (no
            // Array.prototype/ Object.prototype setter runs).
            self.emit(
                0,
                Instruction::DefineElem {
                    object: destination,
                    key,
                    src: value,
                },
            )?;
        }
        Ok(())
    }

    /// @trace REQ-BAOJS-038 dynamic array-literal evaluation with spread
    /// elements (§13.2.5.2 ArrayAccumulation): a fresh empty array, a cursor
    /// register tracking the next index, each spread iterable appended at the
    /// cursor via `AppendIterable`, the cursor advanced by the appended count,
    /// and a final `length` write so trailing holes keep the right length.
    fn compile_array_with_spread(
        &mut self,
        array: &ArrayLiteral,
        destination: Register,
    ) -> Result<(), CompileError> {
        self.emit(
            0,
            Instruction::NewArray {
                dst: destination,
                length: 0,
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
        for element in &array.elements {
            let Some(element) = element else {
                // An elision advances the cursor without creating an element.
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
                continue;
            };
            match &element.kind {
                ExprKind::Spread(inner) => {
                    let iterable = self.compile_expr(inner)?;
                    // §13.2.5.2: a spread element is appended at the current
                    // array length. Elisions before it only advanced `cursor`,
                    // so publish `length = cursor` first to materialise the
                    // holes; `AppendIterable` then appends exactly there.
                    let length_name = self.name_constant("length")?;
                    self.emit(
                        0,
                        Instruction::SetProp {
                            object: destination,
                            name: length_name,
                            src: cursor,
                        },
                    )?;
                    let next_cursor = self.alloc_reg()?;
                    self.emit_expr(
                        element,
                        Instruction::AppendIterable {
                            dst: next_cursor,
                            array: destination,
                            iterable,
                        },
                    )?;
                    self.emit(
                        0,
                        Instruction::Move {
                            dst: cursor,
                            src: next_cursor,
                        },
                    )?;
                }
                _ => {
                    let value = self.compile_expr(element)?;
                    // @trace REQ-BAOJS-038 §13.2.5.2: CreateDataPropertyOrThrow.
                    self.emit(
                        0,
                        Instruction::DefineElem {
                            object: destination,
                            key: cursor,
                            src: value,
                        },
                    )?;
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
                }
            }
        }
        // Setting `length` last materialises elisions before a trailing
        // spread (e.g. `[1, , ...x]` keeps index 1 as a hole).
        let length_name = self.name_constant("length")?;
        self.emit(
            0,
            Instruction::SetProp {
                object: destination,
                name: length_name,
                src: cursor,
            },
        )?;
        Ok(())
    }

    pub(super) fn compile_object(
        &mut self,
        object: &ObjectLiteral,
        destination: Register,
    ) -> Result<(), CompileError> {
        self.emit(0, Instruction::NewObject { dst: destination })?;
        for property in &object.properties {
            match property {
                PropertyDefinition::IdentifierReference(identifier) => {
                    let name = self.identifier_name(identifier);
                    let value = self.compile_expr(&Expr {
                        kind: ExprKind::Identifier(identifier.clone()),
                        span: identifier.span,
                    })?;
                    let constant = self.name_constant(&name)?;
                    // @trace REQ-BAOJS-038 §13.2.5.5 PropertyDefinitionEvaluation:
                    // CreateDataPropertyOrThrow (no prototype setter runs).
                    self.emit(
                        0,
                        Instruction::DefineProp {
                            object: destination,
                            name: constant,
                            src: value,
                        },
                    )?;
                }
                PropertyDefinition::Property(name, initializer) => match name {
                    PropertyName::Literal(literal_name) => {
                        let property = literal_name.clone();
                        if property == "__proto__" {
                            return Err(CompileError::unsupported(
                                "__proto__ object literal needs P2 prototype semantics",
                            ));
                        }
                        let value = self.compile_expr(initializer)?;
                        self.emit_function_name_inference(initializer, value, &property)?;
                        let constant = self.name_constant(&property)?;
                        self.emit(
                            0,
                            Instruction::DefineProp {
                                object: destination,
                                name: constant,
                                src: value,
                            },
                        )?;
                    }
                    PropertyName::Computed(key) => {
                        // @trace REQ-PURE-015 §13.2.5.4: the ComputedPropertyName
                        // evaluates to ToPropertyKey before the value expression
                        // runs, so a key hook that mutates state the value reads
                        // is observed in specification order.
                        let raw = self.compile_expr(key)?;
                        let key = self.alloc_reg()?;
                        self.emit(0, Instruction::ToPropertyKey { dst: key, src: raw })?;
                        let value = self.compile_expr(initializer)?;
                        self.emit_function_name_inference_with_key(initializer, value, key)?;
                        self.emit(
                            0,
                            Instruction::DefineElem {
                                object: destination,
                                key,
                                src: value,
                            },
                        )?;
                    }
                },
                PropertyDefinition::Method {
                    name,
                    params,
                    body,
                    is_async,
                    is_generator,
                } => {
                    // @trace REQ-BAOJS-001 D2 async object methods use the
                    // state-machine lowering; async generators stay outside.
                    if *is_async && *is_generator {
                        return Err(CompileError::unsupported(
                            "async generator object method (async iteration not supported)",
                        ));
                    }
                    let computed_key = match name {
                        PropertyName::Literal(_) => None,
                        PropertyName::Computed(key_expression) => {
                            // §13.2.5.4: the computed property name is evaluated
                            // and converted with ToPropertyKey before the method
                            // value is created.
                            let raw = self.compile_expr(key_expression)?;
                            let key = self.alloc_reg()?;
                            self.emit(0, Instruction::ToPropertyKey { dst: key, src: raw })?;
                            Some(key)
                        }
                    };
                    let index =
                        self.compile_function(params, body, None, *is_generator, *is_async)?;
                    let value = self.alloc_reg()?;
                    if *is_generator {
                        // Generator methods keep the generator-function
                        // construction path (no method home object slice yet).
                        self.emit(
                            0,
                            Instruction::GeneratorCreate {
                                dst: value,
                                function: index,
                            },
                        )?;
                    } else {
                        // §14.3.7 DefineMethod: concise methods are not
                        // constructible, carry no `prototype`, and record the
                        // object literal as their [[HomeObject]].
                        self.emit(
                            0,
                            Instruction::MakeMethod {
                                dst: value,
                                function: index,
                                home: destination,
                            },
                        )?;
                    }
                    let length = Self::function_expected_length(params)?;
                    match name {
                        PropertyName::Literal(literal_name) => {
                            self.emit_function_metadata_named(value, literal_name, length, None)?;
                            let constant = self.name_constant(literal_name)?;
                            // @trace REQ-BAOJS-038 §13.2.5.5: a concise method is
                            // installed with CreateDataPropertyOrThrow.
                            self.emit(
                                0,
                                Instruction::DefineProp {
                                    object: destination,
                                    name: constant,
                                    src: value,
                                },
                            )?;
                        }
                        PropertyName::Computed(_) => {
                            let key = computed_key.expect("computed method key was compiled");
                            self.emit_function_metadata_with_key(value, key, length, None)?;
                            self.emit(
                                0,
                                Instruction::DefineElem {
                                    object: destination,
                                    key,
                                    src: value,
                                },
                            )?;
                        }
                    }
                }
                PropertyDefinition::Getter {
                    name, params, body, ..
                } => self.compile_object_accessor(
                    destination,
                    name,
                    params,
                    body,
                    crate::builtins::DEFINE_GETTER_INTERNAL,
                    "get",
                )?,
                PropertyDefinition::Setter {
                    name, params, body, ..
                } => self.compile_object_accessor(
                    destination,
                    name,
                    params,
                    body,
                    crate::builtins::DEFINE_SETTER_INTERNAL,
                    "set",
                )?,
                // @trace REQ-BAOJS-038 ES2018 object spread (§13.2.5.6
                // CopyDataProperties): evaluates the source at its source
                // position and copies its own enumerable properties (string
                // and Symbol keys) onto the object under construction.
                PropertyDefinition::Spread(expression) => {
                    let source = self.compile_expr(expression)?;
                    self.emit_expr(
                        expression,
                        Instruction::CopyDataProperties {
                            dst: destination,
                            source,
                        },
                    )?;
                }
                PropertyDefinition::CoverInitializedName(_, _) => {
                    return Err(CompileError::unsupported("cover initialized name"));
                }
            }
        }
        Ok(())
    }

    /// @trace REQ-BAOJS-014 ObjectLiteral PropertyDefinitionEvaluation for an
    /// accessor (§12.2.6.9): evaluate the property name (computed key plus
    /// ToPropertyKey) first, then create the getter/setter closure, then
    /// define the accessor property through the VM's internal helper (the
    /// closure construction and property installation need VM-level accessor
    /// storage). A getter defines only the `get` slot and a setter only the
    /// `set` slot; an existing accessor on the same key keeps its other slot.
    pub(super) fn compile_object_accessor(
        &mut self,
        destination: Register,
        name: &PropertyName,
        params: &crate::parser::FormalParameterList,
        body: &crate::parser::FunctionBody,
        sentinel: &str,
        prefix: &str,
    ) -> Result<(), CompileError> {
        let (key, literal_name) = match name {
            PropertyName::Literal(literal) => {
                let register = self.alloc_reg()?;
                let constant = self.string_constant(literal.encode_utf16().collect())?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: register,
                        constant,
                    },
                )?;
                (register, Some(literal.clone()))
            }
            PropertyName::Computed(expression) => {
                let raw = self.compile_expr(expression)?;
                let key = self.alloc_reg()?;
                self.emit(0, Instruction::ToPropertyKey { dst: key, src: raw })?;
                (key, None)
            }
        };
        let index = self.compile_function(params, body, None, false, false)?;
        let closure = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::MakeMethod {
                dst: closure,
                function: index,
                home: destination,
            },
        )?;
        let length = Self::function_expected_length(params)?;
        match literal_name {
            Some(literal) => {
                self.emit_function_metadata_named(closure, &literal, length, Some(prefix))?;
            }
            None => {
                self.emit_function_metadata_with_key(closure, key, length, Some(prefix))?;
            }
        }
        let helper = self.alloc_reg()?;
        let marker = self.name_constant(sentinel)?;
        self.emit(
            0,
            Instruction::GetGlobal {
                dst: helper,
                name: marker,
            },
        )?;
        let scratch = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Call {
                dst: scratch,
                function: helper,
                args: vec![destination, key, closure],
            },
        )?;
        Ok(())
    }

    pub(super) fn compile_property_get(
        &mut self,
        access: &PropertyAccess,
        destination: Register,
    ) -> Result<(), CompileError> {
        let object = self.compile_expr(&access.target)?;
        match &access.field {
            PropertyAccessField::Const(name) => {
                let constant = self.name_constant(name)?;
                self.emit(
                    0,
                    Instruction::GetProp {
                        dst: destination,
                        object,
                        name: constant,
                    },
                )?;
            }
            PropertyAccessField::Computed(expression) => {
                let key = self.compile_expr(expression)?;
                self.emit(
                    0,
                    Instruction::GetElem {
                        dst: destination,
                        object,
                        key,
                    },
                )?;
            }
            PropertyAccessField::OptionalConst(_)
            | PropertyAccessField::OptionalComputed(_)
            | PropertyAccessField::Private(_)
            | PropertyAccessField::OptionalPrivate(_) => {
                return Err(CompileError::unsupported("optional chaining/import meta"));
            }
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 method calls (`obj.m(...)`, `obj[k](...)`) bind the
    /// receiver as `this` via `CallMethod`; other callees use a bare `Call`
    /// (sloppy `this` = global object, strict `this` = undefined).
    pub(super) fn compile_call(
        &mut self,
        call: &CallExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        if call.optional {
            return Err(CompileError::unsupported("optional chaining/import meta"));
        }
        // @trace REQ-BAOJS-038 `super.m(...args)` / `super[k](...args)` is a
        // method call: the super property lookup yields the function and the
        // active `this` binding is the receiver, so a spread or plain method
        // call on the super base binds `this` correctly (including from an
        // arrow function, whose `this` binding is the lexical one).
        if let ExprKind::SuperProperty(field) = &call.callee.kind {
            let function = self.alloc_reg()?;
            match field {
                PropertyAccessField::Const(name) => {
                    let constant = self.name_constant(name)?;
                    self.emit_expr(
                        &call.callee,
                        Instruction::SuperProp {
                            dst: function,
                            name: constant,
                        },
                    )?;
                }
                PropertyAccessField::Computed(key) => {
                    let key_register = self.compile_expr(key)?;
                    self.emit_expr(
                        &call.callee,
                        Instruction::SuperElem {
                            dst: function,
                            key: key_register,
                        },
                    )?;
                }
                PropertyAccessField::OptionalConst(_)
                | PropertyAccessField::OptionalComputed(_)
                | PropertyAccessField::Private(_)
                | PropertyAccessField::OptionalPrivate(_) => {
                    return Err(CompileError::unsupported("optional/private super property"));
                }
            }
            let receiver = self.alloc_reg()?;
            self.emit_expr(&call.callee, Instruction::LoadThis { dst: receiver })?;
            if Self::arguments_contain_spread(&call.args) {
                let array = self.compile_spread_arguments(&call.args)?;
                self.emit(
                    0,
                    Instruction::CallMethodSpread {
                        dst: destination,
                        function,
                        this: receiver,
                        args: array,
                    },
                )?;
            } else {
                let registers = self.compile_call_arguments(&call.args)?;
                self.emit(
                    0,
                    Instruction::CallMethod {
                        dst: destination,
                        function,
                        this: receiver,
                        args: registers,
                    },
                )?;
            }
            return Ok(());
        }
        if let ExprKind::PropertyAccess(access) = &call.callee.kind {
            match &access.field {
                PropertyAccessField::Const(name) => {
                    let receiver = self.compile_expr(&access.target)?;
                    let constant = self.name_constant(name)?;
                    let function = self.alloc_reg()?;
                    self.emit(
                        0,
                        Instruction::GetProp {
                            dst: function,
                            object: receiver,
                            name: constant,
                        },
                    )?;
                    if Self::arguments_contain_spread(&call.args) {
                        let array = self.compile_spread_arguments(&call.args)?;
                        self.emit(
                            0,
                            Instruction::CallMethodSpread {
                                dst: destination,
                                function,
                                this: receiver,
                                args: array,
                            },
                        )?;
                    } else {
                        let registers = self.compile_call_arguments(&call.args)?;
                        self.emit(
                            0,
                            Instruction::CallMethod {
                                dst: destination,
                                function,
                                this: receiver,
                                args: registers,
                            },
                        )?;
                    }
                    return Ok(());
                }
                PropertyAccessField::Computed(key_expression) => {
                    let receiver = self.compile_expr(&access.target)?;
                    let key = self.compile_expr(key_expression)?;
                    let function = self.alloc_reg()?;
                    self.emit(
                        0,
                        Instruction::GetElem {
                            dst: function,
                            object: receiver,
                            key,
                        },
                    )?;
                    if Self::arguments_contain_spread(&call.args) {
                        let array = self.compile_spread_arguments(&call.args)?;
                        self.emit(
                            0,
                            Instruction::CallMethodSpread {
                                dst: destination,
                                function,
                                this: receiver,
                                args: array,
                            },
                        )?;
                    } else {
                        let registers = self.compile_call_arguments(&call.args)?;
                        self.emit(
                            0,
                            Instruction::CallMethod {
                                dst: destination,
                                function,
                                this: receiver,
                                args: registers,
                            },
                        )?;
                    }
                    return Ok(());
                }
                PropertyAccessField::OptionalConst(_)
                | PropertyAccessField::OptionalComputed(_)
                | PropertyAccessField::Private(_)
                | PropertyAccessField::OptionalPrivate(_) => {
                    return Err(CompileError::unsupported("optional chaining/private name"));
                }
            }
        }
        let callee = self.compile_expr(&call.callee)?;
        if Self::arguments_contain_spread(&call.args) {
            let array = self.compile_spread_arguments(&call.args)?;
            self.emit(
                0,
                Instruction::CallSpread {
                    dst: destination,
                    function: callee,
                    args: array,
                },
            )?;
            return Ok(());
        }
        let registers = self.compile_call_arguments(&call.args)?;
        self.emit(
            0,
            Instruction::Call {
                dst: destination,
                function: callee,
                args: registers,
            },
        )?;
        Ok(())
    }

    /// @trace REQ-BAOJS-038 whether an argument list contains a spread
    /// argument, selecting the dynamic ArgumentListEvaluation path.
    pub(super) fn arguments_contain_spread(arguments: &[Expr]) -> bool {
        arguments
            .iter()
            .any(|argument| matches!(argument.kind, ExprKind::Spread(_)))
    }

    /// @trace REQ-BAOJS-038 §13.3.6.1 ArgumentListEvaluation: builds a runtime
    /// argument array from an argument list that contains spread elements.
    /// Ordinary arguments are appended one at a time; each spread argument is
    /// expanded through the iteration protocol (`AppendIterable`). The
    /// resulting array is consumed by
    /// `CallSpread`/`CallMethodSpread`/`ConstructSpread`/`SuperCallRest`. No
    /// fixed spread cap: the array grows as the iterables produce values.
    pub(super) fn compile_spread_arguments(
        &mut self,
        arguments: &[Expr],
    ) -> Result<Register, CompileError> {
        let array = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::NewArray {
                dst: array,
                length: 0,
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
        for argument in arguments {
            if let ExprKind::Spread(inner) = &argument.kind {
                let iterable = self.compile_expr(inner)?;
                let next_cursor = self.alloc_reg()?;
                self.emit_expr(
                    argument,
                    Instruction::AppendIterable {
                        dst: next_cursor,
                        array,
                        iterable,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::Move {
                        dst: cursor,
                        src: next_cursor,
                    },
                )?;
            } else {
                let value = self.compile_expr(argument)?;
                // @trace REQ-BAOJS-038 §13.3.6.1 ArgumentListEvaluation: the
                // compiler-owned staging array is filled with CreateDataPropertyOrThrow
                // so a tainted Array.prototype[N] setter cannot run.
                self.emit(
                    0,
                    Instruction::DefineElem {
                        object: array,
                        key: cursor,
                        src: value,
                    },
                )?;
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
            }
        }
        Ok(array)
    }

    /// @trace REQ-PURE-015 lowers an argument list into a contiguous
    /// register block (all-non-spread arguments; spread lists go through
    /// `compile_spread_arguments`).
    pub(super) fn compile_call_arguments(
        &mut self,
        arguments: &[Expr],
    ) -> Result<Vec<Register>, CompileError> {
        let first = self.alloc_regs(arguments.len())?;
        for (index, argument) in arguments.iter().enumerate() {
            let register = Register::try_from(first as usize + index)
                .map_err(|_| CompileError::internal("argument register overflow"))?;
            self.compile_expr_into(argument, register)?;
        }
        (0..arguments.len())
            .map(|index| {
                Register::try_from(first as usize + index)
                    .map_err(|_| CompileError::internal("argument register overflow"))
            })
            .collect()
    }

    pub(super) fn compile_assign(
        &mut self,
        assign: &AssignExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        if matches!(
            assign.op,
            AssignOp::LogicalAndAssign | AssignOp::LogicalOrAssign | AssignOp::CoalesceAssign
        ) {
            return self.compile_logical_assign(assign, destination);
        }
        let compound = match assign.op {
            AssignOp::Assign => None,
            AssignOp::AddAssign => Some(BcBinaryOp::Add),
            AssignOp::SubAssign => Some(BcBinaryOp::Sub),
            AssignOp::MulAssign => Some(BcBinaryOp::Mul),
            AssignOp::DivAssign => Some(BcBinaryOp::Div),
            AssignOp::RemAssign => Some(BcBinaryOp::Rem),
            AssignOp::PowAssign => Some(BcBinaryOp::Pow),
            AssignOp::BitAndAssign => Some(BcBinaryOp::BitAnd),
            AssignOp::BitOrAssign => Some(BcBinaryOp::BitOr),
            AssignOp::BitXorAssign => Some(BcBinaryOp::BitXor),
            AssignOp::ShlAssign => Some(BcBinaryOp::Shl),
            AssignOp::ShrAssign => Some(BcBinaryOp::Shr),
            AssignOp::UShrAssign => Some(BcBinaryOp::UShr),
            AssignOp::LogicalAndAssign | AssignOp::LogicalOrAssign | AssignOp::CoalesceAssign => {
                unreachable!("handled by compile_logical_assign")
            }
        };
        match &assign.lhs {
            AssignTarget::Identifier(identifier) => {
                let name = self.identifier_name(identifier);
                match self.lookup(&name)? {
                    BindingSlot::SelfValue => {
                        if let Some(op) = compound {
                            let left = self.alloc_reg()?;
                            self.emit(0, Instruction::LoadSelf { dst: left })?;
                            let right = self.compile_expr(&assign.rhs)?;
                            self.emit(
                                0,
                                Instruction::Binary {
                                    dst: destination,
                                    op,
                                    lhs: left,
                                    rhs: right,
                                },
                            )?;
                        } else {
                            self.compile_expr_into(&assign.rhs, destination)?;
                            // @trace REQ-PURE-015 NamedEvaluation for plain assignment
                            // targets (spec: `x = function(){}` names the function).
                            if let AssignTarget::Identifier(identifier) = &assign.lhs {
                                self.emit_function_name_inference(
                                    &assign.rhs,
                                    destination,
                                    &identifier.name,
                                )?;
                            }
                        }
                        self.emit(0, Instruction::SetSelf { src: destination })?;
                        Ok(())
                    }
                    BindingSlot::Local { slot, .. } => {
                        if let Some(op) = compound {
                            // Compound assignment reads the current binding
                            // before evaluating the right-hand side.
                            let left = self.alloc_reg()?;
                            self.emit(0, Instruction::LoadReg { dst: left, slot })?;
                            let right = self.compile_expr(&assign.rhs)?;
                            self.emit(
                                0,
                                Instruction::Binary {
                                    dst: destination,
                                    op,
                                    lhs: left,
                                    rhs: right,
                                },
                            )?;
                        } else {
                            self.compile_expr_into(&assign.rhs, destination)?;
                            // @trace REQ-PURE-015 NamedEvaluation for plain assignment
                            // targets (spec: `x = function(){}` names the function).
                            if let AssignTarget::Identifier(identifier) = &assign.lhs {
                                self.emit_function_name_inference(
                                    &assign.rhs,
                                    destination,
                                    &identifier.name,
                                )?;
                            }
                        }
                        self.emit(
                            0,
                            Instruction::StoreReg {
                                slot,
                                src: destination,
                            },
                        )?;
                        Ok(())
                    }
                    BindingSlot::Upvalue { index } => {
                        if let Some(op) = compound {
                            let left = self.alloc_reg()?;
                            self.emit(0, Instruction::GetUpvalue { dst: left, index })?;
                            let right = self.compile_expr(&assign.rhs)?;
                            self.emit(
                                0,
                                Instruction::Binary {
                                    dst: destination,
                                    op,
                                    lhs: left,
                                    rhs: right,
                                },
                            )?;
                        } else {
                            self.compile_expr_into(&assign.rhs, destination)?;
                            // @trace REQ-PURE-015 NamedEvaluation for plain assignment
                            // targets (spec: `x = function(){}` names the function).
                            if let AssignTarget::Identifier(identifier) = &assign.lhs {
                                self.emit_function_name_inference(
                                    &assign.rhs,
                                    destination,
                                    &identifier.name,
                                )?;
                            }
                        }
                        self.emit(
                            0,
                            Instruction::SetUpvalue {
                                index,
                                src: destination,
                            },
                        )?;
                        Ok(())
                    }
                    BindingSlot::Global => {
                        let constant = self.name_constant(&name)?;
                        if let Some(op) = compound {
                            let left = self.alloc_reg()?;
                            self.emit(
                                0,
                                Instruction::GetGlobal {
                                    dst: left,
                                    name: constant,
                                },
                            )?;
                            let right = self.compile_expr(&assign.rhs)?;
                            self.emit(
                                0,
                                Instruction::Binary {
                                    dst: destination,
                                    op,
                                    lhs: left,
                                    rhs: right,
                                },
                            )?;
                        } else {
                            self.compile_expr_into(&assign.rhs, destination)?;
                            // @trace REQ-PURE-015 NamedEvaluation for plain assignment
                            // targets (spec: `x = function(){}` names the function).
                            if let AssignTarget::Identifier(identifier) = &assign.lhs {
                                self.emit_function_name_inference(
                                    &assign.rhs,
                                    destination,
                                    &identifier.name,
                                )?;
                            }
                        }
                        self.emit(
                            0,
                            Instruction::SetGlobal {
                                name: constant,
                                src: destination,
                            },
                        )?;
                        Ok(())
                    }
                }
            }
            AssignTarget::Access(access) => {
                self.compile_assign_access(&access, &assign.rhs, compound, destination)
            }
            AssignTarget::Pattern(pattern) => {
                let value = self.compile_expr(&assign.rhs)?;
                self.bind_pattern(pattern, value, BindMode::Store)?;
                self.emit(
                    0,
                    Instruction::Move {
                        dst: destination,
                        src: value,
                    },
                )?;
                Ok(())
            }
        }
    }

    /// @trace REQ-PURE-015 `&&=`, `||=` and `??=`: the right-hand side and the
    /// store happen only when the short-circuit condition selects them; the
    /// expression value is the (possibly unchanged) left-hand value.
    #[allow(unreachable_code)]
    pub(super) fn compile_logical_assign(
        &mut self,
        assign: &AssignExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        let mut logical_member: Option<(Register, LogicalKey)> = None;
        let lhs = match &assign.lhs {
            AssignTarget::Identifier(identifier) => {
                let name = self.identifier_name(identifier);
                let register = self.alloc_reg()?;
                match self.lookup(&name)? {
                    BindingSlot::Local { slot, .. } => {
                        self.emit(
                            0,
                            Instruction::LoadReg {
                                dst: register,
                                slot,
                            },
                        )?;
                    }
                    BindingSlot::Upvalue { index } => {
                        self.emit(
                            0,
                            Instruction::GetUpvalue {
                                dst: register,
                                index,
                            },
                        )?;
                    }
                    BindingSlot::Global => {
                        let constant = self.name_constant(&name)?;
                        self.emit(
                            0,
                            Instruction::GetGlobal {
                                dst: register,
                                name: constant,
                            },
                        )?;
                    }
                    BindingSlot::SelfValue => {
                        self.emit(0, Instruction::LoadSelf { dst: register })?;
                    }
                }
                register
            }
            AssignTarget::Access(access) => {
                if matches!(
                    access.field,
                    PropertyAccessField::OptionalConst(_)
                        | PropertyAccessField::OptionalComputed(_)
                        | PropertyAccessField::Private(_)
                        | PropertyAccessField::OptionalPrivate(_)
                ) {
                    return Err(CompileError::unsupported("private/super assignment"));
                }
                let object = self.compile_expr(&access.target)?;
                let register = self.alloc_reg()?;
                let key = match &access.field {
                    PropertyAccessField::Const(name) => {
                        let constant = self.name_constant(name)?;
                        self.emit(
                            0,
                            Instruction::GetProp {
                                dst: register,
                                object,
                                name: constant,
                            },
                        )?;
                        LogicalKey::Named(constant)
                    }
                    PropertyAccessField::Computed(key) => {
                        // @trace REQ-PURE-015 §13.2.5.4 ToPropertyKey runs once,
                        // right after the computed key expression evaluates; the
                        // GetElem/SetElem pair below reconverts the primitive
                        // key, which is idempotent and therefore unobservable.
                        let raw = self.compile_expr(key)?;
                        let key_register = self.alloc_reg()?;
                        self.emit(
                            0,
                            Instruction::ToPropertyKey {
                                dst: key_register,
                                src: raw,
                            },
                        )?;
                        self.emit(
                            0,
                            Instruction::GetElem {
                                dst: register,
                                object,
                                key: key_register,
                            },
                        )?;
                        LogicalKey::Computed(key_register)
                    }
                    _ => unreachable!(),
                };
                logical_member = Some((object, key));
                register
            }
            AssignTarget::Pattern(_) => {
                return Err(CompileError::unsupported(
                    "logical assignment to a destructuring pattern",
                ));
            }
        };
        match assign.op {
            AssignOp::LogicalAndAssign | AssignOp::LogicalOrAssign => {
                let keep = self.emit(
                    0,
                    match assign.op {
                        AssignOp::LogicalAndAssign => Instruction::JumpIfFalse {
                            condition: lhs,
                            target: 0,
                        },
                        _ => Instruction::JumpIfTrue {
                            condition: lhs,
                            target: 0,
                        },
                    },
                )?;
                // The store path continues here when the condition selects it.
                match &assign.lhs {
                    AssignTarget::Identifier(identifier) => {
                        let name = self.identifier_name(identifier);
                        let value = self.compile_expr(&assign.rhs)?;
                        self.emit(
                            0,
                            Instruction::Move {
                                dst: destination,
                                src: value,
                            },
                        )?;
                        self.emit_function_name_inference(&assign.rhs, destination, &name)?;
                        self.bind_identifier(&name, destination, BindMode::Store)?;
                    }
                    AssignTarget::Access(_) => {
                        let value = self.compile_expr(&assign.rhs)?;
                        self.emit(
                            0,
                            Instruction::Move {
                                dst: destination,
                                src: value,
                            },
                        )?;
                        let (object, key) = logical_member.as_ref().unwrap();
                        match key {
                            LogicalKey::Named(constant) => {
                                self.emit(
                                    0,
                                    Instruction::SetProp {
                                        object: *object,
                                        name: *constant,
                                        src: destination,
                                    },
                                )?;
                            }
                            LogicalKey::Computed(key_register) => {
                                self.emit(
                                    0,
                                    Instruction::SetElem {
                                        object: *object,
                                        key: *key_register,
                                        src: destination,
                                    },
                                )?;
                            }
                        }
                    }
                    AssignTarget::Pattern(_) => unreachable!(),
                }
                let done = self.emit(0, Instruction::Jump { target: 0 })?;
                let keep_start = self.here()?;
                self.patch(keep, keep_start)?;
                self.emit(
                    0,
                    Instruction::Move {
                        dst: destination,
                        src: lhs,
                    },
                )?;
                let end = self.here()?;
                self.patch(done, end)?;
                return Ok(());
            }
            AssignOp::CoalesceAssign => {
                let nullish = self.emit(
                    0,
                    Instruction::JumpIfNullish {
                        condition: lhs,
                        target: 0,
                    },
                )?;
                let keep_jump = self.emit(0, Instruction::Jump { target: 0 })?;
                let store_start = self.here()?;
                self.patch(nullish, store_start)?;
                match &assign.lhs {
                    AssignTarget::Identifier(identifier) => {
                        let name = self.identifier_name(identifier);
                        let value = self.compile_expr(&assign.rhs)?;
                        self.emit(
                            0,
                            Instruction::Move {
                                dst: destination,
                                src: value,
                            },
                        )?;
                        self.emit_function_name_inference(&assign.rhs, destination, &name)?;
                        self.bind_identifier(&name, destination, BindMode::Store)?;
                    }
                    AssignTarget::Access(_) => {
                        let value = self.compile_expr(&assign.rhs)?;
                        self.emit(
                            0,
                            Instruction::Move {
                                dst: destination,
                                src: value,
                            },
                        )?;
                        let (object, key) = logical_member.as_ref().unwrap();
                        match key {
                            LogicalKey::Named(constant) => {
                                self.emit(
                                    0,
                                    Instruction::SetProp {
                                        object: *object,
                                        name: *constant,
                                        src: destination,
                                    },
                                )?;
                            }
                            LogicalKey::Computed(key_register) => {
                                self.emit(
                                    0,
                                    Instruction::SetElem {
                                        object: *object,
                                        key: *key_register,
                                        src: destination,
                                    },
                                )?;
                            }
                        }
                    }
                    AssignTarget::Pattern(_) => unreachable!(),
                }
                let done = self.emit(0, Instruction::Jump { target: 0 })?;
                let keep_start = self.here()?;
                self.patch(keep_jump, keep_start)?;
                self.emit(
                    0,
                    Instruction::Move {
                        dst: destination,
                        src: lhs,
                    },
                )?;
                let end = self.here()?;
                self.patch(done, end)?;
                return Ok(());
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn compile_assign_access(
        &mut self,
        access: &PropertyAccess,
        rhs: &Expr,
        compound: Option<BcBinaryOp>,
        destination: Register,
    ) -> Result<(), CompileError> {
        if matches!(
            access.field,
            PropertyAccessField::OptionalConst(_)
                | PropertyAccessField::OptionalComputed(_)
                | PropertyAccessField::Private(_)
                | PropertyAccessField::OptionalPrivate(_)
        ) {
            return Err(CompileError::unsupported("private/super assignment"));
        }
        let object = self.compile_expr(&access.target)?;
        #[derive(Clone, Copy)]
        enum Key {
            Named(u32),
            Computed(Register),
        }
        let key = match &access.field {
            PropertyAccessField::Const(name) => Key::Named(self.name_constant(name)?),
            PropertyAccessField::Computed(expression) => {
                // @trace REQ-PURE-015 §13.2.5.4: ToPropertyKey runs once, right
                // after the computed key expression evaluates. The GetElem and
                // SetElem below convert the resulting primitive again, which is
                // idempotent.
                let raw = self.compile_expr(expression)?;
                let key = self.alloc_reg()?;
                self.emit(0, Instruction::ToPropertyKey { dst: key, src: raw })?;
                Key::Computed(key)
            }
            PropertyAccessField::OptionalConst(_)
            | PropertyAccessField::OptionalComputed(_)
            | PropertyAccessField::Private(_)
            | PropertyAccessField::OptionalPrivate(_) => unreachable!(),
        };
        if let Some(op) = compound {
            // LHS reference and its GetValue happen before the RHS expression.
            let left = self.alloc_reg()?;
            match key {
                Key::Named(name) => self.emit(
                    0,
                    Instruction::GetProp {
                        dst: left,
                        object,
                        name,
                    },
                )?,
                Key::Computed(key) => self.emit(
                    0,
                    Instruction::GetElem {
                        dst: left,
                        object,
                        key,
                    },
                )?,
            };
            let right = self.compile_expr(rhs)?;
            self.emit(
                0,
                Instruction::Binary {
                    dst: destination,
                    op,
                    lhs: left,
                    rhs: right,
                },
            )?;
        } else {
            self.compile_expr_into(rhs, destination)?;
            // @trace REQ-PURE-015 NamedEvaluation for a property assignment
            // target (`obj.x = function(){}` names the function after `x`).
            if let PropertyAccessField::Const(name) = &access.field {
                self.emit_function_name_inference(rhs, destination, name)?;
            }
        }
        match key {
            Key::Named(name) => self.emit(
                0,
                Instruction::SetProp {
                    object,
                    name,
                    src: destination,
                },
            )?,
            Key::Computed(key) => self.emit(
                0,
                Instruction::SetElem {
                    object,
                    key,
                    src: destination,
                },
            )?,
        };
        Ok(())
    }

    /// @trace REQ-BAOJS-006 §13.5.1 `delete`: a member target lowers to
    /// `DeleteProp`/`DeleteElem`; any other target (a reference that is not a
    /// property reference) evaluates the operand and yields `true`, exactly
    /// like §13.5.1.2 step 4 on a non-Reference.
    fn compile_delete(&mut self, target: &Expr, destination: Register) -> Result<(), CompileError> {
        let strict = self.state_ref()?.strict;
        match &target.kind {
            ExprKind::PropertyAccess(access) => match &access.field {
                PropertyAccessField::Const(name) => {
                    let object = self.compile_expr(&access.target)?;
                    let constant = self.name_constant(name)?;
                    self.emit(
                        target.span.start.line,
                        Instruction::DeleteProp {
                            dst: destination,
                            object,
                            name: constant,
                            strict,
                        },
                    )?;
                    Ok(())
                }
                PropertyAccessField::Computed(key) => {
                    let object = self.compile_expr(&access.target)?;
                    let key = self.compile_expr(key)?;
                    self.emit(
                        target.span.start.line,
                        Instruction::DeleteElem {
                            dst: destination,
                            object,
                            key,
                            strict,
                        },
                    )?;
                    Ok(())
                }
                PropertyAccessField::OptionalConst(_)
                | PropertyAccessField::OptionalComputed(_)
                | PropertyAccessField::Private(_)
                | PropertyAccessField::OptionalPrivate(_) => {
                    Err(CompileError::unsupported("optional/private delete target"))
                }
            },
            ExprKind::Parenthesized(inner) => self.compile_delete(inner, destination),
            // §13.5.1 step 2: a non-property-reference operand evaluates for
            // its side effects and the result is `true`.
            _ => {
                let _ = self.compile_expr(target)?;
                let constant = self.state_ref()?.well_known.true_value;
                self.emit(
                    target.span.start.line,
                    Instruction::Const {
                        dst: destination,
                        constant,
                    },
                )?;
                Ok(())
            }
        }
    }

    pub(super) fn compile_unary(
        &mut self,
        unary: &UnaryExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        if matches!(unary.op, UnaryOp::Delete) {
            return self.compile_delete(&unary.target, destination);
        }
        let op = match unary.op {
            UnaryOp::Plus => BcUnaryOp::Plus,
            UnaryOp::Minus => BcUnaryOp::Minus,
            UnaryOp::Not => BcUnaryOp::Not,
            UnaryOp::BitNot => BcUnaryOp::BitNot,
            UnaryOp::TypeOf => BcUnaryOp::TypeOf,
            UnaryOp::Void => BcUnaryOp::Void,
            UnaryOp::Delete => unreachable!("delete is lowered by compile_delete"),
        };
        if matches!(unary.op, UnaryOp::TypeOf)
            && let ExprKind::Identifier(identifier) = &unary.target.kind
        {
            let name = self.identifier_name(identifier);
            match self.lookup(&name)? {
                BindingSlot::Local { slot, .. } => {
                    let value = self.alloc_reg()?;
                    self.emit(0, Instruction::LoadReg { dst: value, slot })?;
                    self.emit(
                        0,
                        Instruction::Unary {
                            dst: destination,
                            op,
                            src: value,
                        },
                    )?;
                }
                BindingSlot::Upvalue { index } => {
                    // @trace REQ-PURE-015 `typeof` of a captured binding; an
                    // uninitialized cell still raises ReferenceError, as the
                    // specification requires for TDZ bindings.
                    let value = self.alloc_reg()?;
                    self.emit(0, Instruction::GetUpvalue { dst: value, index })?;
                    self.emit(
                        0,
                        Instruction::Unary {
                            dst: destination,
                            op,
                            src: value,
                        },
                    )?;
                }
                BindingSlot::SelfValue => {
                    let value = self.alloc_reg()?;
                    self.emit(0, Instruction::LoadSelf { dst: value })?;
                    self.emit(
                        0,
                        Instruction::Unary {
                            dst: destination,
                            op,
                            src: value,
                        },
                    )?;
                }
                BindingSlot::Global => {
                    let constant = self.name_constant(&name)?;
                    self.emit(
                        0,
                        Instruction::TypeOfGlobal {
                            dst: destination,
                            name: constant,
                        },
                    )?;
                }
            }
            return Ok(());
        }
        let value = self.compile_expr(&unary.target)?;
        self.emit(
            0,
            Instruction::Unary {
                dst: destination,
                op,
                src: value,
            },
        )?;
        Ok(())
    }

    pub(super) fn compile_update(
        &mut self,
        update: &UpdateExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        // @trace REQ-PURE-015 UpdateExpression uses `ToNumeric` (preserving a
        // BigInt) rather than `ToNumber` (Unary Plus, which rejects BigInt).
        // The unit is `1n` for a BigInt and `1` otherwise; the type is chosen
        // at runtime from the value produced by the single `ToNumeric` coercion.
        let op = if matches!(update.op, UpdateOp::Increment) {
            BcBinaryOp::Add
        } else {
            BcBinaryOp::Sub
        };
        // inverse op for the negating trick: BigInt `old + 1` is computed as
        // `-(old_neg - 1)` where `old_neg = -ToNumeric(old)` (so ToNumeric runs
        // exactly once and object valueOf hooks fire at most once).
        let inverse = if matches!(update.op, UpdateOp::Increment) {
            BcBinaryOp::Sub
        } else {
            BcBinaryOp::Add
        };

        match &update.target {
            UpdateTarget::Identifier(identifier) => {
                let name = self.identifier_name(identifier);
                let old = self.alloc_reg()?;
                let store = match self.lookup(&name)? {
                    BindingSlot::SelfValue => {
                        self.emit(0, Instruction::LoadSelf { dst: old })?;
                        UpdateStore::SelfValue
                    }
                    BindingSlot::Local { slot, .. } => {
                        self.emit(0, Instruction::LoadReg { dst: old, slot })?;
                        UpdateStore::Local { slot }
                    }
                    BindingSlot::Upvalue { index } => {
                        self.emit(0, Instruction::GetUpvalue { dst: old, index })?;
                        UpdateStore::Upvalue { index }
                    }
                    BindingSlot::Global => {
                        let constant = self.name_constant(&name)?;
                        self.emit(
                            0,
                            Instruction::GetGlobal {
                                dst: old,
                                name: constant,
                            },
                        )?;
                        UpdateStore::Global { name: constant }
                    }
                };
                self.emit_update_value(old, op, inverse, update.prefix, destination, store)?;
                Ok(())
            }
            UpdateTarget::Access(access) => {
                if matches!(
                    access.field,
                    PropertyAccessField::OptionalConst(_)
                        | PropertyAccessField::OptionalComputed(_)
                        | PropertyAccessField::Private(_)
                        | PropertyAccessField::OptionalPrivate(_)
                ) {
                    return Err(CompileError::unsupported("private/super update"));
                }
                let object = self.compile_expr(&access.target)?;
                #[derive(Clone, Copy)]
                enum Key {
                    Named(u32),
                    Computed(Register),
                }
                let key = match &access.field {
                    PropertyAccessField::Const(name) => Key::Named(self.name_constant(name)?),
                    PropertyAccessField::Computed(expression) => {
                        // @trace REQ-PURE-015 §7.1.19 ToPropertyKey runs once,
                        // right after the computed key expression evaluates, so
                        // the GetElem/SetElem pair below reconverts the
                        // primitive key without re-running observable hooks.
                        let raw = self.compile_expr(expression)?;
                        let converted = self.alloc_reg()?;
                        self.emit(
                            0,
                            Instruction::ToPropertyKey {
                                dst: converted,
                                src: raw,
                            },
                        )?;
                        Key::Computed(converted)
                    }
                    PropertyAccessField::OptionalConst(_)
                    | PropertyAccessField::OptionalComputed(_)
                    | PropertyAccessField::Private(_)
                    | PropertyAccessField::OptionalPrivate(_) => unreachable!(),
                };
                let old = self.alloc_reg()?;
                match key {
                    Key::Named(name) => self.emit(
                        0,
                        Instruction::GetProp {
                            dst: old,
                            object,
                            name,
                        },
                    )?,
                    Key::Computed(key) => self.emit(
                        0,
                        Instruction::GetElem {
                            dst: old,
                            object,
                            key,
                        },
                    )?,
                };
                let store = match key {
                    Key::Named(name) => UpdateStore::Member {
                        object,
                        key: UpdateKey::Named(name),
                    },
                    Key::Computed(key) => UpdateStore::Member {
                        object,
                        key: UpdateKey::Computed(key),
                    },
                };
                self.emit_update_value(old, op, inverse, update.prefix, destination, store)?;
                Ok(())
            }
        }
    }

    /// @trace REQ-PURE-015 UpdateExpression lowering that preserves BigInt
    /// (ToNumeric) using only the existing instruction set: a single
    /// `Unary::Minus` runs the coercion exactly once, then the BigInt vs Number
    /// branch is selected from its `typeof`.
    pub(super) fn emit_update_value(
        &mut self,
        old: Register,
        op: BcBinaryOp,
        inverse: BcBinaryOp,
        prefix: bool,
        destination: Register,
        store: UpdateStore,
    ) -> Result<(), CompileError> {
        let negated = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Unary {
                dst: negated,
                op: BcUnaryOp::Minus,
                src: old,
            },
        )?;
        let typeof_neg = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Unary {
                dst: typeof_neg,
                op: BcUnaryOp::TypeOf,
                src: negated,
            },
        )?;
        let bigint_name = self.string_constant("bigint".encode_utf16().collect())?;
        let bigint_text = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Const {
                dst: bigint_text,
                constant: bigint_name,
            },
        )?;
        let is_bigint = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Binary {
                dst: is_bigint,
                op: BcBinaryOp::StrictEq,
                lhs: typeof_neg,
                rhs: bigint_text,
            },
        )?;
        let number_jump = self.emit(
            0,
            Instruction::JumpIfFalse {
                condition: is_bigint,
                target: 0,
            },
        )?;

        // BigInt branch: ToNumeric(old) is `-negated`; unit is `1n`.
        let bigint_unit = self.bigint_constant("1")?;
        let unit = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Const {
                dst: unit,
                constant: bigint_unit,
            },
        )?;
        let new_value = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Binary {
                dst: new_value,
                op: inverse,
                lhs: negated,
                rhs: unit,
            },
        )?;
        self.emit(
            0,
            Instruction::Unary {
                dst: new_value,
                op: BcUnaryOp::Minus,
                src: new_value,
            },
        )?;
        self.emit_store_update(store, new_value)?;
        if !prefix {
            let value_reg = self.alloc_reg()?;
            self.emit(
                0,
                Instruction::Unary {
                    dst: value_reg,
                    op: BcUnaryOp::Minus,
                    src: negated,
                },
            )?;
            self.emit(
                0,
                Instruction::Move {
                    dst: destination,
                    src: value_reg,
                },
            )?;
        } else {
            self.emit(
                0,
                Instruction::Move {
                    dst: destination,
                    src: new_value,
                },
            )?;
        }
        let done_jump = self.emit(0, Instruction::Jump { target: 0 })?;

        // Number branch: ToNumeric(old) = -negated (a number).
        let number_start = self.here()?;
        self.patch(number_jump, number_start)?;
        let numeric = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Unary {
                dst: numeric,
                op: BcUnaryOp::Minus,
                src: negated,
            },
        )?;
        let number_unit = self.number_constant(1.0)?;
        let unit2 = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Const {
                dst: unit2,
                constant: number_unit,
            },
        )?;
        let new_number = self.alloc_reg()?;
        self.emit(
            0,
            Instruction::Binary {
                dst: new_number,
                op,
                lhs: numeric,
                rhs: unit2,
            },
        )?;
        self.emit_store_update(store, new_number)?;
        if !prefix {
            self.emit(
                0,
                Instruction::Move {
                    dst: destination,
                    src: numeric,
                },
            )?;
        } else {
            self.emit(
                0,
                Instruction::Move {
                    dst: destination,
                    src: new_number,
                },
            )?;
        }
        let end = self.here()?;
        self.patch(done_jump, end)?;
        Ok(())
    }

    /// @trace REQ-PURE-015 store the update result through the appropriate
    /// binding/property access.
    pub(super) fn emit_store_update(
        &mut self,
        store: UpdateStore,
        src: Register,
    ) -> Result<(), CompileError> {
        match store {
            UpdateStore::SelfValue => {
                self.emit(0, Instruction::SetSelf { src })?;
            }
            UpdateStore::Local { slot } => {
                self.emit(0, Instruction::StoreReg { slot, src })?;
            }
            UpdateStore::Upvalue { index } => {
                self.emit(0, Instruction::SetUpvalue { index, src })?;
            }
            UpdateStore::Global { name } => {
                self.emit(0, Instruction::SetGlobal { name, src })?;
            }
            UpdateStore::Member {
                object,
                key: UpdateKey::Named(name),
            } => {
                self.emit(0, Instruction::SetProp { object, name, src })?;
            }
            UpdateStore::Member {
                object,
                key: UpdateKey::Computed(key),
            } => {
                self.emit(0, Instruction::SetElem { object, key, src })?;
            }
        }
        Ok(())
    }

    pub(super) fn compile_binary(
        &mut self,
        binary: &BinaryExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        match binary.op {
            BinaryOp::LogicalAnd => {
                self.compile_expr_into(&binary.lhs, destination)?;
                let exit = self.emit(
                    0,
                    Instruction::JumpIfFalse {
                        condition: destination,
                        target: 0,
                    },
                )?;
                self.compile_expr_into(&binary.rhs, destination)?;
                let end = self.here()?;
                self.patch(exit, end)?;
                Ok(())
            }
            BinaryOp::LogicalOr => {
                self.compile_expr_into(&binary.lhs, destination)?;
                let exit = self.emit(
                    0,
                    Instruction::JumpIfTrue {
                        condition: destination,
                        target: 0,
                    },
                )?;
                self.compile_expr_into(&binary.rhs, destination)?;
                let end = self.here()?;
                self.patch(exit, end)?;
                Ok(())
            }
            BinaryOp::Coalesce => {
                self.compile_expr_into(&binary.lhs, destination)?;
                let null = self.state_ref()?.well_known.null;
                let null_value = self.alloc_reg()?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: null_value,
                        constant: null,
                    },
                )?;
                let is_null = self.alloc_reg()?;
                self.emit(
                    0,
                    Instruction::Binary {
                        dst: is_null,
                        op: BcBinaryOp::StrictEq,
                        lhs: destination,
                        rhs: null_value,
                    },
                )?;
                let rhs_jump = self.emit(
                    0,
                    Instruction::JumpIfTrue {
                        condition: is_null,
                        target: 0,
                    },
                )?;
                let undefined = self.state_ref()?.well_known.undefined;
                let undefined_value = self.alloc_reg()?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: undefined_value,
                        constant: undefined,
                    },
                )?;
                let is_undefined = self.alloc_reg()?;
                self.emit(
                    0,
                    Instruction::Binary {
                        dst: is_undefined,
                        op: BcBinaryOp::StrictEq,
                        lhs: destination,
                        rhs: undefined_value,
                    },
                )?;
                let exit = self.emit(
                    0,
                    Instruction::JumpIfFalse {
                        condition: is_undefined,
                        target: 0,
                    },
                )?;
                let rhs_start = self.here()?;
                self.patch(rhs_jump, rhs_start)?;
                self.compile_expr_into(&binary.rhs, destination)?;
                let end = self.here()?;
                self.patch(exit, end)?;
                Ok(())
            }
            BinaryOp::Comma => {
                let left = self.compile_expr(&binary.lhs)?;
                self.emit(0, Instruction::Pop { src: left })?;
                self.compile_expr_into(&binary.rhs, destination)
            }
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::Pow
            | BinaryOp::Shl
            | BinaryOp::Shr
            | BinaryOp::UShr
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Less
            | BinaryOp::LessEq
            | BinaryOp::Greater
            | BinaryOp::GreaterEq
            | BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::StrictEqual
            | BinaryOp::StrictNotEqual => {
                let op = match binary.op {
                    BinaryOp::Add => BcBinaryOp::Add,
                    BinaryOp::Sub => BcBinaryOp::Sub,
                    BinaryOp::Mul => BcBinaryOp::Mul,
                    BinaryOp::Div => BcBinaryOp::Div,
                    BinaryOp::Rem => BcBinaryOp::Rem,
                    BinaryOp::Pow => BcBinaryOp::Pow,
                    BinaryOp::Shl => BcBinaryOp::Shl,
                    BinaryOp::Shr => BcBinaryOp::Shr,
                    BinaryOp::UShr => BcBinaryOp::UShr,
                    BinaryOp::BitAnd => BcBinaryOp::BitAnd,
                    BinaryOp::BitOr => BcBinaryOp::BitOr,
                    BinaryOp::BitXor => BcBinaryOp::BitXor,
                    BinaryOp::Less => BcBinaryOp::Less,
                    BinaryOp::LessEq => BcBinaryOp::LessEq,
                    BinaryOp::Greater => BcBinaryOp::Greater,
                    BinaryOp::GreaterEq => BcBinaryOp::GreaterEq,
                    BinaryOp::Equal => BcBinaryOp::Equal,
                    BinaryOp::NotEqual => BcBinaryOp::NotEqual,
                    BinaryOp::StrictEqual => BcBinaryOp::StrictEq,
                    BinaryOp::StrictNotEqual => BcBinaryOp::StrictNe,
                    _ => unreachable!(),
                };
                self.compile_binary_operands(binary, op, destination)
            }
            // @trace REQ-PURE-015 `instanceof` over the [[Prototype]] chain.
            BinaryOp::InstanceOf => {
                let value = self.compile_expr(&binary.lhs)?;
                let ctor = self.compile_expr(&binary.rhs)?;
                self.emit(
                    0,
                    Instruction::InstanceOf {
                        dst: destination,
                        value,
                        ctor,
                    },
                )?;
                Ok(())
            }
            // @trace REQ-PURE-015 `in`: the wire `BinaryOp` enum has no `in`
            // slot, so the compiler drives the HasProperty walk through the
            // VM's internal callee handle (§13.10.1 steps 1-4 evaluation order
            // is leftValue then rightValue; the step-5 type gate on the right
            // operand runs inside the helper before the step-6
            // ToPropertyKey(leftValue)).
            BinaryOp::In => {
                let key = self.compile_expr(&binary.lhs)?;
                let target = self.compile_expr(&binary.rhs)?;
                let helper = self.alloc_reg()?;
                let marker = self.name_constant(crate::builtins::IN_OPERATOR_INTERNAL)?;
                self.emit(
                    0,
                    Instruction::GetGlobal {
                        dst: helper,
                        name: marker,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::Call {
                        dst: destination,
                        function: helper,
                        args: vec![key, target],
                    },
                )?;
                Ok(())
            }
        }
    }

    pub(super) fn compile_binary_operands(
        &mut self,
        binary: &BinaryExpression,
        op: BcBinaryOp,
        destination: Register,
    ) -> Result<(), CompileError> {
        let left = self.compile_expr(&binary.lhs)?;
        let right = self.compile_expr(&binary.rhs)?;
        self.emit(
            0,
            Instruction::Binary {
                dst: destination,
                op,
                lhs: left,
                rhs: right,
            },
        )?;
        Ok(())
    }

    pub(super) fn compile_conditional(
        &mut self,
        conditional: &crate::parser::ConditionalExpression,
        destination: Register,
    ) -> Result<(), CompileError> {
        let condition = self.compile_expr(&conditional.condition)?;
        let false_jump = self.emit_expr(
            &conditional.condition,
            Instruction::JumpIfFalse {
                condition,
                target: 0,
            },
        )?;
        self.compile_expr_into(&conditional.if_true, destination)?;
        let end_jump = self.emit(0, Instruction::Jump { target: 0 })?;
        let false_start = self.here()?;
        self.patch(false_jump, false_start)?;
        self.compile_expr_into(&conditional.if_false, destination)?;
        let end = self.here()?;
        self.patch(end_jump, end)?;
        Ok(())
    }
}
