use super::*;

impl Compiler {
    /// @trace REQ-PURE-015 writes `value` into a binding. Identifiers resolve
    /// through the lexical scope; patterns are destructured recursively;
    /// member targets (assignment patterns only) receive a property write.
    pub(super) fn bind_binding(
        &mut self,
        binding: &Binding,
        value: Register,
        mode: BindMode,
    ) -> Result<(), CompileError> {
        match binding {
            Binding::Identifier(identifier) => {
                let name = self.identifier_name(identifier);
                self.bind_identifier(&name, value, mode)
            }
            Binding::Pattern(pattern) => self.bind_pattern(pattern, value, mode),
            Binding::Member(access) => {
                if mode == BindMode::Initialize {
                    return Err(CompileError::internal(
                        "a declaration binding cannot be a member expression",
                    ));
                }
                self.emit_member_store(access, value)
            }
        }
    }

    pub(super) fn bind_identifier(
        &mut self,
        name: &str,
        value: Register,
        mode: BindMode,
    ) -> Result<(), CompileError> {
        match self.lookup(name)? {
            BindingSlot::Local { slot, .. } => match mode {
                BindMode::Initialize => {
                    self.emit(0, Instruction::InitReg { slot, src: value })?;
                }
                BindMode::Store => {
                    self.emit(0, Instruction::StoreReg { slot, src: value })?;
                }
            },
            BindingSlot::Upvalue { index } => match mode {
                BindMode::Initialize => {
                    return Err(CompileError::internal(
                        "cannot initialise an enclosing binding through an upvalue",
                    ));
                }
                BindMode::Store => {
                    self.emit(0, Instruction::SetUpvalue { index, src: value })?;
                }
            },
            BindingSlot::Global => {
                let constant = self.name_constant(name)?;
                match mode {
                    BindMode::Initialize => {
                        self.emit(
                            0,
                            Instruction::InitGlobal {
                                name: constant,
                                src: value,
                            },
                        )?;
                    }
                    BindMode::Store => {
                        self.emit(
                            0,
                            Instruction::SetGlobal {
                                name: constant,
                                src: value,
                            },
                        )?;
                    }
                }
            }
            BindingSlot::SelfValue => {
                if mode == BindMode::Initialize {
                    return Err(CompileError::internal(
                        "cannot initialise the function self binding",
                    ));
                }
                self.emit(0, Instruction::SetSelf { src: value })?;
            }
        }
        Ok(())
    }

    pub(super) fn bind_pattern(
        &mut self,
        pattern: &Pattern,
        source: Register,
        mode: BindMode,
    ) -> Result<(), CompileError> {
        match pattern {
            Pattern::Identifier(identifier) => {
                let name = self.identifier_name(identifier);
                self.bind_identifier(&name, source, mode)
            }
            Pattern::Array(elements) => {
                for (index, element) in elements.iter().enumerate() {
                    match element {
                        None | Some(PatternElement::Elision) => {}
                        Some(PatternElement::Single {
                            binding,
                            default_init,
                        }) => {
                            let target = self.alloc_reg()?;
                            self.emit(
                                0,
                                Instruction::DestructureElem {
                                    dst: target,
                                    source,
                                    index: index as u32,
                                },
                            )?;
                            self.emit_pattern_default(
                                target,
                                default_init,
                                pattern_default_name(binding).as_deref(),
                            )?;
                            self.bind_binding(binding, target, mode)?;
                        }
                        Some(PatternElement::Rest(binding)) => {
                            let target = self.alloc_reg()?;
                            self.emit(
                                0,
                                Instruction::ArrayRest {
                                    dst: target,
                                    source,
                                    start: index as u32,
                                },
                            )?;
                            self.bind_binding(binding, target, mode)?;
                        }
                    }
                }
                Ok(())
            }
            Pattern::Object(properties) => {
                let mut excluded = Vec::new();
                for property in properties {
                    match property {
                        PatternProperty::Property { key, value } => {
                            let key_register = self.compile_pattern_key(key)?;
                            let target = self.alloc_reg()?;
                            self.emit(
                                0,
                                Instruction::GetElem {
                                    dst: target,
                                    object: source,
                                    key: key_register,
                                },
                            )?;
                            excluded.push(key_register);
                            match value {
                                PatternElement::Single {
                                    binding,
                                    default_init,
                                } => {
                                    self.emit_pattern_default(
                                        target,
                                        default_init,
                                        pattern_default_name(binding).as_deref(),
                                    )?;
                                    self.bind_binding(binding, target, mode)?;
                                }
                                PatternElement::Rest(binding) => {
                                    self.bind_binding(binding, target, mode)?;
                                }
                                PatternElement::Elision => {}
                            }
                        }
                        PatternProperty::Rest(binding) => {
                            let array = self.alloc_reg()?;
                            let length = u32::try_from(excluded.len()).map_err(|_| {
                                CompileError::internal("object rest exclusion overflow")
                            })?;
                            self.emit(0, Instruction::NewArray { dst: array, length })?;
                            for (index, key_register) in excluded.iter().enumerate() {
                                let key = self.alloc_reg()?;
                                let constant = self.number_constant(index as f64)?;
                                self.emit(0, Instruction::Const { dst: key, constant })?;
                                self.emit(
                                    0,
                                    Instruction::SetElem {
                                        object: array,
                                        key,
                                        src: *key_register,
                                    },
                                )?;
                            }
                            let target = self.alloc_reg()?;
                            self.emit(
                                0,
                                Instruction::ObjectRest {
                                    dst: target,
                                    source,
                                    excluded: array,
                                },
                            )?;
                            self.bind_binding(binding, target, mode)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    pub(super) fn compile_pattern_key(
        &mut self,
        key: &PropertyName,
    ) -> Result<Register, CompileError> {
        match key {
            PropertyName::Literal(name) => {
                let register = self.alloc_reg()?;
                let constant = self.string_constant(name.encode_utf16().collect())?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: register,
                        constant,
                    },
                )?;
                Ok(register)
            }
            PropertyName::Computed(expression) => {
                // @trace REQ-PURE-015 §13.3.3.5 ToPropertyKey of a computed
                // destructuring key runs exactly once, at this evaluation
                // point; GetElem and the object-rest exclusion list below
                // consume the already-converted primitive key.
                let raw = self.compile_expr(expression)?;
                let key = self.alloc_reg()?;
                self.emit(0, Instruction::ToPropertyKey { dst: key, src: raw })?;
                Ok(key)
            }
        }
    }

    pub(super) fn emit_pattern_default(
        &mut self,
        target: Register,
        default_init: &Option<Expr>,
        inferred_name: Option<&str>,
    ) -> Result<(), CompileError> {
        let Some(init) = default_init else {
            return Ok(());
        };
        let skip = self.emit(
            0,
            Instruction::JumpIfUndefined {
                condition: target,
                target: 0,
            },
        )?;
        let done = self.emit(0, Instruction::Jump { target: 0 })?;
        let default_start = self.here()?;
        self.patch(skip, default_start)?;
        let value = self.compile_expr(init)?;
        if let Some(name) = inferred_name {
            // @trace REQ-PURE-015 NamedEvaluation: `[fn = function () {}]`
            // names the anonymous function after its binding identifier.
            self.emit_function_name_inference(init, value, name)?;
        }
        self.emit(
            0,
            Instruction::Move {
                dst: target,
                src: value,
            },
        )?;
        let after = self.here()?;
        self.patch(done, after)?;
        Ok(())
    }
}

/// @trace REQ-PURE-015 every identifier bound by a binding, including nested
/// destructuring patterns (the declared names, not the default-initialiser
/// references).
/// @trace REQ-PURE-015 the name an anonymous function default initializer is
/// given by a SingleNameBinding (only a plain identifier binding provides one).
pub(super) fn pattern_default_name(binding: &Binding) -> Option<String> {
    match binding {
        Binding::Identifier(identifier) => Some(identifier.name.clone()),
        _ => None,
    }
}
