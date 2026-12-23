use super::*;

impl Compiler {
    pub(super) fn push_block(&mut self) -> Result<(), CompileError> {
        self.state()?.blocks.push(HashMap::new());
        Ok(())
    }

    pub(super) fn pop_block(&mut self) -> Result<(), CompileError> {
        let state = self.state()?;
        if state.blocks.len() <= 1 {
            return Err(CompileError::internal("popping the function top block"));
        }
        state.blocks.pop();
        Ok(())
    }

    pub(super) fn declare_local(
        &mut self,
        block_index: usize,
        name: String,
        mutable: bool,
        initialized: bool,
    ) -> Result<(Register, bool), CompileError> {
        let existing = {
            let state = self.state()?;
            let block = state
                .blocks
                .get(block_index)
                .ok_or_else(|| CompileError::internal("block index out of range"))?;
            match block.get(&name) {
                Some(BindingSlot::Local { slot, .. }) => Some(*slot),
                Some(_) => {
                    return Err(CompileError::unsupported(format!(
                        "duplicate binding `{name}`"
                    )));
                }
                None => None,
            }
        };
        if let Some(slot) = existing {
            return Ok((slot, false));
        }
        let slot = self.alloc_reg()?;
        // @trace REQ-PURE-015 a binding referenced by a nested function lives
        // in a shared cell so the closure observes every later write.
        let cell = self
            .states
            .last()
            .ok_or_else(|| CompileError::internal("no active function"))?
            .captured_names
            .contains(&name);
        let state = self.state()?;
        state.locals.push(Local {
            slot,
            mutable,
            initially_initialized: initialized,
            cell,
        });
        state
            .blocks
            .get_mut(block_index)
            .ok_or_else(|| CompileError::internal("block index out of range"))?
            .insert(name, BindingSlot::Local { slot, mutable });
        Ok((slot, true))
    }

    pub(super) fn declare_lexical(
        &mut self,
        name: String,
        mutable: bool,
    ) -> Result<(), CompileError> {
        let block_index = self
            .state_ref()?
            .blocks
            .len()
            .checked_sub(1)
            .ok_or_else(|| CompileError::internal("missing block"))?;
        self.declare_local(block_index, name, mutable, false)?;
        Ok(())
    }

    pub(super) fn declare_in_top(
        &mut self,
        name: String,
        mutable: bool,
        initialized: bool,
    ) -> Result<(Register, bool), CompileError> {
        self.declare_local(0, name, mutable, initialized)
    }

    pub(super) fn declare_param(&mut self, name: String) -> Result<Register, CompileError> {
        self.declare_parameter(name, true)
    }

    /// @trace REQ-PURE-015 declares a parameter binding. `initialized` is false
    /// for a non-simple parameter list: the value is produced by the parameter
    /// prologue, so a default initialiser referencing a later parameter sees
    /// the temporal dead zone, as ECMA-262 10.2.11 requires.
    pub(super) fn declare_parameter(
        &mut self,
        name: String,
        initialized: bool,
    ) -> Result<Register, CompileError> {
        let slot = self.alloc_reg()?;
        let state = self.state()?;
        // @trace REQ-PURE-015 mapped parameters and captured parameters both
        // live in cells; ordinary parameters stay register-resident.
        let cell = state.captured_names.contains(&name) || state.mapped_parameters;
        state.locals.push(Local {
            slot,
            mutable: true,
            initially_initialized: initialized,
            cell,
        });
        state
            .blocks
            .first_mut()
            .ok_or_else(|| CompileError::internal("missing top block"))?
            .insert(
                name,
                BindingSlot::Local {
                    slot,
                    mutable: true,
                },
            );
        Ok(slot)
    }

    /// @trace REQ-PURE-015 lexical resolution across function boundaries.
    /// Own bindings resolve directly; an enclosing function's binding becomes
    /// an upvalue slot of the current function (and of every intermediate
    /// function between owner and reader). Script `var`/function declarations
    /// stay global, never captured.
    pub(super) fn lookup(&mut self, name: &str) -> Result<BindingSlot, CompileError> {
        let current_index = self
            .states
            .len()
            .checked_sub(1)
            .ok_or_else(|| CompileError::internal("no active function"))?;
        {
            let current = self
                .states
                .get(current_index)
                .ok_or_else(|| CompileError::internal("no active function"))?;
            for block in current.blocks.iter().rev() {
                if let Some(binding) = block.get(name) {
                    return Ok(*binding);
                }
            }
            // The implicit `arguments` binding is declared in the function's
            // top block before its body is compiled, so a body reference finds
            // it there. A named function expression binding shadows an outer
            // binding of the same name.
            if current.self_name.as_deref() == Some(name) {
                return Ok(BindingSlot::SelfValue);
            }
            if current.global_names.contains(name) {
                return Ok(BindingSlot::Global);
            }
        }
        // Lexical resolution walks outward from the nearest enclosing function.
        // An outer local shadows a script-global name; never skip that capture
        // merely because a global has the same name.
        for outer_index in (0..current_index).rev() {
            let (has_binding, is_self, is_global) = {
                let outer = self
                    .states
                    .get(outer_index)
                    .ok_or_else(|| CompileError::internal("capture walk lost its state"))?;
                (
                    outer.blocks.iter().any(|block| block.contains_key(name)),
                    outer.self_name.as_deref() == Some(name),
                    outer.global_names.contains(name),
                )
            };
            if has_binding || is_self {
                let index = self.ensure_upvalue(current_index, name)?;
                return Ok(BindingSlot::Upvalue { index });
            }
            if is_global {
                return Ok(BindingSlot::Global);
            }
        }
        Ok(BindingSlot::Global)
    }

    /// @trace REQ-PURE-015 marks an enclosing function's local slot as
    /// cell-backed after a nested function captured it.
    pub(super) fn mark_local_cell(
        &mut self,
        state_index: usize,
        slot: Register,
    ) -> Result<(), CompileError> {
        let state = self
            .states
            .get_mut(state_index)
            .ok_or_else(|| CompileError::internal("capture source state missing"))?;
        let local = state
            .locals
            .iter_mut()
            .find(|local| local.slot == slot)
            .ok_or_else(|| CompileError::internal("captured slot has no local entry"))?;
        local.cell = true;
        Ok(())
    }

    /// @trace REQ-PURE-015 creates (or reuses) the upvalue chain that lets
    /// `state_index` read a binding owned by an enclosing function. Every
    /// intermediate function between the owner and the reader re-exports the
    /// same cell as its own upvalue slot.
    pub(super) fn ensure_upvalue(
        &mut self,
        state_index: usize,
        name: &str,
    ) -> Result<u32, CompileError> {
        if let Some(index) = self
            .states
            .get(state_index)
            .and_then(|state| state.upvalue_names.get(name))
        {
            return Ok(*index);
        }
        if state_index == 0 {
            return Err(CompileError::internal(format!(
                "cannot capture `{name}` from the script frame"
            )));
        }
        let parent_index = state_index - 1;
        let parent_binding = self
            .states
            .get(parent_index)
            .ok_or_else(|| CompileError::internal("capture walk lost its state"))?
            .blocks
            .iter()
            .rev()
            .find_map(|block| block.get(name).copied());
        let source = if let Some(BindingSlot::Local { slot, .. }) = parent_binding {
            self.mark_local_cell(parent_index, slot)?;
            UpvalueSource::Local(slot)
        } else if self
            .states
            .get(parent_index)
            .and_then(|state| state.self_name.as_deref())
            == Some(name)
        {
            if let Some(state) = self.states.get_mut(parent_index) {
                state.self_capture = true;
            }
            UpvalueSource::SelfValue
        } else if parent_binding.is_some() {
            return Err(CompileError::internal(
                "unexpected parent binding kind in capture resolution",
            ));
        } else {
            let parent_upvalue = self.ensure_upvalue(parent_index, name)?;
            UpvalueSource::Upvalue(parent_upvalue)
        };
        let index = u32::try_from(
            self.states
                .get(state_index)
                .ok_or_else(|| CompileError::internal("capture walk lost its state"))?
                .upvalue_sources
                .len(),
        )
        .map_err(|_| CompileError::internal("upvalue index overflow"))?;
        let state = self
            .states
            .get_mut(state_index)
            .ok_or_else(|| CompileError::internal("capture walk lost its state"))?;
        state.upvalue_names.insert(name.to_owned(), index);
        state.upvalue_sources.push(source);
        Ok(index)
    }

    /// @trace REQ-PURE-015 declares the implicit `arguments` binding of a
    /// function whose body needs the arguments object.
    pub(super) fn declare_implicit_arguments(&mut self) -> Result<(), CompileError> {
        let (slot, fresh) = self.declare_in_top("arguments".to_owned(), true, true)?;
        if !fresh {
            return Err(CompileError::internal(
                "implicit `arguments` binding collides with a declaration",
            ));
        }
        let state = self.state()?;
        state.arguments_slot = Some(slot);
        state.all_names.insert("arguments".to_owned());
        Ok(())
    }
}
