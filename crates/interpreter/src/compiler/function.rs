use super::capture::{collect_nested_capture_names, contains_eval_or_arguments};
use super::names::{binding_names, direct_lexical_names};
use super::*;

impl Compiler {
    /// @trace REQ-BAOJS-008 compiles a Module body as chunk 0 with module-scope
    /// semantics: all top-level declarations are frame-local bindings (not globals),
    /// exported names are forced to cells for live-binding sharing, and imported
    /// names are declared as locals that will be injected by the linker.
    pub(super) fn compile_module_body(
        &mut self,
        module: &crate::parser::Module,
    ) -> Result<(HashMap<String, Register>, bool), CompileError> {
        self.functions.push(None);
        let has_tla = crate::modules::digest_module(module).has_top_level_await;
        // @trace REQ-BAOJS-008 `export <declaration>` compiles its declaration
        // body exactly like a normal declaration (the `export` keyword is only
        // a syntax marker). `export default function/class <name>` becomes the
        // named declaration; anonymous defaults bind the synthetic `*default*`.
        let mut owned_items: Vec<StmtListItem> = Vec::new();
        for item in &module.body {
            match item {
                crate::parser::ModuleItem::Statement(stmt) => owned_items.push(stmt.clone()),
                crate::parser::ModuleItem::Export(export) => {
                    use crate::parser::ExportDeclaration;
                    match export {
                        ExportDeclaration::Declaration { item, .. } => {
                            owned_items.push(item.clone());
                        }
                        ExportDeclaration::Default {
                            value: crate::parser::DefaultExport::Function(f),
                            ..
                        } if f.name.is_some() => {
                            owned_items.push(StmtListItem::Declaration(Box::new(Decl::Function(
                                FunctionDecl {
                                    name: f.name.clone().unwrap(),
                                    params: f.params.clone(),
                                    body: f.body.clone(),
                                    is_generator: f.is_generator,
                                    is_async: f.is_async,
                                },
                            ))));
                        }
                        ExportDeclaration::Default {
                            value: crate::parser::DefaultExport::Class(c),
                            ..
                        } if c.name.is_some() => {
                            owned_items
                                .push(StmtListItem::Declaration(Box::new(Decl::Class(c.clone()))));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        let names = self.collect_lexical_names(&owned_items)?;
        let mut globals: HashSet<String> =
            self.collect_var_names(&owned_items)?.into_iter().collect();
        for name in self.direct_function_names(&owned_items)? {
            globals.insert(name);
        }
        let mut nested_references = HashSet::new();
        collect_nested_capture_names(&owned_items, &mut nested_references);
        let mut captured_names: HashSet<String> =
            names.intersection(&nested_references).cloned().collect();

        // @trace REQ-BAOJS-008 Live Binding + TDZ: All exported and imported
        // names must be backed by cells so that cross-module reads observe
        // writes through the shared BindingCellRef. We force these names into
        // `captured_names` so `declare_local` emits `cell: true`.
        let mut needs_default = false;
        for item in &module.body {
            match item {
                crate::parser::ModuleItem::Export(export) => {
                    use crate::parser::ExportDeclaration;
                    match export {
                        ExportDeclaration::Named { named, .. } => {
                            for spec in &named.specifiers {
                                captured_names.insert(spec.local.value());
                            }
                        }
                        ExportDeclaration::Declaration { item, .. } => {
                            if let StmtListItem::Declaration(d) = item {
                                match d.as_ref() {
                                    Decl::Lexical(l) => {
                                        for variable in l.variables() {
                                            let mut collected = Vec::new();
                                            binding_names(&variable.binding, &mut collected);
                                            for n in collected {
                                                captured_names.insert(n);
                                            }
                                        }
                                    }
                                    Decl::Function(f) => {
                                        captured_names.insert(self.identifier_name(&f.name));
                                    }
                                    Decl::Class(c) => {
                                        if let Some(name) = &c.name {
                                            captured_names.insert(self.identifier_name(name));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        ExportDeclaration::Default { .. } => {
                            needs_default = true;
                            captured_names.insert("*default*".to_owned());
                        }
                        ExportDeclaration::From { .. } => {}
                    }
                }
                crate::parser::ModuleItem::Import(import) => {
                    use crate::parser::ImportDeclaration;
                    if let ImportDeclaration::Clause { clause, .. } = import {
                        if let Some(default) = &clause.default_binding {
                            captured_names.insert(self.identifier_name(default));
                        }
                        if let Some(ns) = &clause.namespace_binding {
                            captured_names.insert(self.identifier_name(ns));
                        }
                        if let Some(named) = &clause.named_imports {
                            for spec in &named.specifiers {
                                captured_names.insert(self.identifier_name(&spec.local));
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let mut state = FnState::new(module.strict);
        state.all_names = names;
        // Module scope: no globals — all top-level bindings are frame-local.
        state.global_names = HashSet::new();
        state.captured_names = captured_names;
        state.is_async = has_tla;
        self.states.push(state);
        // @trace REQ-BAOJS-008 TLA modules lower through the async
        // state-machine: the entry jumps over the dispatch chain appended last.
        if has_tla {
            let jump = self.emit(0, Instruction::Jump { target: 0 })?;
            self.state()?.generator_entry_jump = Some(jump);
        }
        self.predeclare_lexicals(&owned_items)?;
        // In module scope, var/function declarations become frame locals, not globals.
        let var_names = self.collect_var_names(&owned_items)?;
        for name in &var_names {
            self.declare_in_top(name.clone(), true, true)?;
        }
        // Hoist function declarations as frame locals.
        let mut function_decls = Vec::new();
        for item in &owned_items {
            let StmtListItem::Declaration(declaration) = item else {
                continue;
            };
            let Decl::Function(function) = &**declaration else {
                continue;
            };
            let name = self.identifier_name(&function.name);
            self.state()?.hoisted_functions.insert(name.clone());
            let (slot, fresh) = self.declare_in_top(name.clone(), true, false)?;
            function_decls.push((function, slot, fresh));
        }
        for (function, slot, fresh) in function_decls {
            let function_name = function.name.name.clone();
            let index = self.compile_function_declaration(function)?;
            let value = self.alloc_reg()?;
            if function.is_generator {
                self.emit(
                    0,
                    Instruction::GeneratorCreate {
                        dst: value,
                        function: index,
                    },
                )?;
            } else {
                self.emit(
                    0,
                    Instruction::MakeFunction {
                        dst: value,
                        function: index,
                    },
                )?;
            }
            self.emit_function_metadata_for_params(&function.params, value, &function_name)?;
            if fresh {
                self.emit(0, Instruction::InitReg { slot, src: value })?;
            } else {
                self.emit(0, Instruction::StoreReg { slot, src: value })?;
            }
        }
        if needs_default {
            self.declare_in_top("*default*".to_owned(), false, false)?;
        }
        for item in &module.body {
            if let crate::parser::ModuleItem::Import(import) = item {
                use crate::parser::ImportDeclaration;
                if let ImportDeclaration::Clause { clause, .. } = import {
                    if let Some(default) = &clause.default_binding {
                        self.declare_in_top(self.identifier_name(default), false, false)?;
                    }
                    if let Some(ns) = &clause.namespace_binding {
                        self.declare_in_top(self.identifier_name(ns), false, false)?;
                    }
                    if let Some(named) = &clause.named_imports {
                        for spec in &named.specifiers {
                            self.declare_in_top(self.identifier_name(&spec.local), false, false)?;
                        }
                    }
                }
            }
        }
        if has_tla {
            let slot = self.alloc_reg()?;
            self.state()?.generator_state_slot = Some(slot);
        }
        let locals_slots: Vec<Register> = self.state_ref()?.locals.iter().map(|l| l.slot).collect();
        for slot in &locals_slots {
            let _ = self.mark_local_cell(0, *slot);
        }
        for item in &module.body {
            match item {
                crate::parser::ModuleItem::Statement(stmt) => {
                    self.compile_item(stmt)?;
                }
                crate::parser::ModuleItem::Export(export) => {
                    use crate::parser::ExportDeclaration;
                    match export {
                        ExportDeclaration::Declaration { item, .. } => {
                            self.compile_item(item)?;
                        }
                        ExportDeclaration::Default { value, .. } => {
                            use crate::parser::DefaultExport;
                            match value {
                                DefaultExport::Expression(expr) => {
                                    let slot = self
                                        .state_ref()?
                                        .blocks
                                        .first()
                                        .and_then(|b| b.get("*default*"))
                                        .and_then(|s| match s {
                                            crate::compiler::BindingSlot::Local {
                                                slot, ..
                                            } => Some(*slot),
                                            _ => None,
                                        })
                                        .ok_or_else(|| {
                                            CompileError::internal("missing *default* slot")
                                        })?;
                                    let value = self.compile_expr(expr)?;
                                    self.emit(0, Instruction::InitReg { slot, src: value })?;
                                }
                                DefaultExport::Function(f) if f.name.is_none() => {
                                    let slot = self
                                        .state_ref()?
                                        .blocks
                                        .first()
                                        .and_then(|b| b.get("*default*"))
                                        .and_then(|s| match s {
                                            crate::compiler::BindingSlot::Local {
                                                slot, ..
                                            } => Some(*slot),
                                            _ => None,
                                        })
                                        .ok_or_else(|| {
                                            CompileError::internal("missing *default* slot")
                                        })?;
                                    let index = self.compile_function(
                                        &f.params,
                                        &f.body,
                                        None,
                                        f.is_generator,
                                        f.is_async,
                                    )?;
                                    let value = self.alloc_reg()?;
                                    if f.is_generator {
                                        self.emit(
                                            0,
                                            Instruction::GeneratorCreate {
                                                dst: value,
                                                function: index,
                                            },
                                        )?;
                                    } else {
                                        self.emit(
                                            0,
                                            Instruction::MakeFunction {
                                                dst: value,
                                                function: index,
                                            },
                                        )?;
                                    }
                                    self.emit_function_metadata_for_params(
                                        &f.params, value, "default",
                                    )?;
                                    self.emit(0, Instruction::InitReg { slot, src: value })?;
                                }
                                DefaultExport::Class(c) if c.name.is_none() => {
                                    let slot = self
                                        .state_ref()?
                                        .blocks
                                        .first()
                                        .and_then(|b| b.get("*default*"))
                                        .and_then(|s| match s {
                                            crate::compiler::BindingSlot::Local {
                                                slot, ..
                                            } => Some(*slot),
                                            _ => None,
                                        })
                                        .ok_or_else(|| {
                                            CompileError::internal("missing *default* slot")
                                        })?;
                                    let value = self.alloc_reg()?;
                                    self.compile_class_expression(c, value)?;
                                    self.emit_function_name(value, "default")?;
                                    self.emit(0, Instruction::InitReg { slot, src: value })?;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        self.emit(0, Instruction::ReturnUndefined)?;
        if has_tla {
            self.emit_generator_dispatch()?;
        }
        let mut top_level_slots = HashMap::new();
        if let Some(state) = self.states.last()
            && let Some(block) = state.blocks.first()
        {
            for (name, binding) in block {
                if let crate::compiler::BindingSlot::Local { slot, .. } = binding {
                    top_level_slots.insert(name.clone(), *slot);
                }
            }
        }
        self.finish_state(0)?;
        Ok((top_level_slots, has_tla))
    }

    pub(super) fn compile_script(&mut self, script: &Script) -> Result<(), CompileError> {
        self.functions.push(None);
        let items = &script.body;
        let names = self.collect_lexical_names(items)?;
        let mut globals: HashSet<String> = self.collect_var_names(items)?.into_iter().collect();
        for name in self.direct_function_names(items)? {
            globals.insert(name);
        }
        // @trace REQ-PURE-015 top-level lexicals captured by nested functions
        // live in cells of the script frame.
        let mut nested_references = HashSet::new();
        collect_nested_capture_names(items, &mut nested_references);
        let captured_names: HashSet<String> =
            names.intersection(&nested_references).cloned().collect();
        let mut state = FnState::new(script.strict);
        state.all_names = names;
        state.global_names = globals;
        state.captured_names = captured_names;
        self.states.push(state);
        self.predeclare_lexicals(items)?;
        self.emit_top_prologue(items, true)?;
        // @trace REQ-PURE-015 a script's completion value is the value of its
        // last `ExpressionStatement`.
        let completion_register = self.alloc_reg()?;
        self.state()?.completion_register = Some(completion_register);
        for item in items {
            self.compile_item(item)?;
        }
        self.emit(
            0,
            Instruction::Return {
                src: completion_register,
            },
        )?;
        self.finish_state(0)
    }

    /// @trace REQ-PURE-015 AC11 `is_generator` selects the state-machine
    /// lowering: the chunk records a state register, the function entry is a
    /// jump over the dispatch chain appended at the end of the body, and
    /// `yield` compiles to `state = N; Yield { dst, value, next_state: N }`.
    pub(super) fn compile_function(
        &mut self,
        parameters: &crate::parser::FormalParameterList,
        body: &FunctionBody,
        self_name: Option<String>,
        is_generator: bool,
        is_async: bool,
    ) -> Result<u32, CompileError> {
        self.compile_function_with_kind(parameters, body, self_name, is_generator, is_async, false)
    }

    /// @trace REQ-BAOJS-038 the shared chunk builder. `is_arrow` chunks have
    /// no own `arguments` binding (the enclosing function's binding is
    /// captured as an upvalue) and carry `Chunk::is_arrow` so the VM inherits
    /// `this`/`new.target`/`self` lexically and refuses `[[Construct]]`.
    pub(super) fn compile_function_with_kind(
        &mut self,
        parameters: &crate::parser::FormalParameterList,
        body: &FunctionBody,
        self_name: Option<String>,
        is_generator: bool,
        is_async: bool,
        is_arrow: bool,
    ) -> Result<u32, CompileError> {
        let parameter_names = self.parameter_binding_names(parameters);
        let index = u32::try_from(self.functions.len())
            .map_err(|_| CompileError::internal("function index overflow"))?;
        self.functions.push(None);
        let inherited_strict = self.state_ref()?.strict;
        let strict = inherited_strict || body.strict;
        let items = &body.body;
        // @trace REQ-PURE-015 capture analysis runs before any binding is
        // declared: a local referenced from inside a nested function becomes
        // a shared cell.
        let var_names: HashSet<String> = self.collect_var_names(items)?.into_iter().collect();
        let function_names = self.direct_function_names(items)?;
        let lexical_names = self.collect_lexical_names(items)?;
        let top_lexicals = direct_lexical_names(items);
        let mut own_names: HashSet<String> = parameter_names.iter().cloned().collect();
        if let Some(name) = &self_name {
            own_names.insert(name.clone());
        }
        own_names.extend(lexical_names);
        own_names.extend(var_names.iter().cloned());
        own_names.extend(function_names.iter().cloned());
        // @trace REQ-PURE-015 a function-scope binding named `arguments`
        // (parameter, var, top-level function declaration or top-level lexical)
        // suppresses the arguments object; a lexical inside a nested block
        // only shadows that block, so the object is still created.
        let shadows_arguments = parameter_names.iter().any(|name| name == "arguments")
            || var_names.contains("arguments")
            || function_names.iter().any(|name| name == "arguments")
            || top_lexicals.contains("arguments");
        let mut nested_references = HashSet::new();
        collect_nested_capture_names(items, &mut nested_references);
        let captured_names: HashSet<String> = own_names
            .intersection(&nested_references)
            .cloned()
            .collect();
        let simple_parameters = parameters.params.iter().all(|parameter| {
            parameter.is_identifier() && !parameter.is_rest && parameter.init.is_none()
        });
        // @trace REQ-PURE-015 every bound identifier of the parameter list,
        // including patterns and rest elements, participates in closure capture
        // analysis and shadowing checks.
        // @trace REQ-PURE-015 the arguments object exists unless a binding of
        // the function's own scope shadows the name. Non-strict frames map
        // parameters through shared cells (Annex B); a non-simple parameter
        // list has no mapping.
        let parameter_shadows_arguments = parameter_names.iter().any(|name| name == "arguments");
        let uses_arguments = parameter_shadows_arguments
            || parameters.has_arguments()
            || contains_eval_or_arguments(items);
        let needs_arguments = uses_arguments && !shadows_arguments && !is_arrow;
        let mapped_parameters = needs_arguments && !strict && simple_parameters;
        let mut state = FnState::new(strict);
        state.all_names = own_names.clone();
        state.self_name = self_name;
        state.uses_arguments = uses_arguments;
        state.captured_names = captured_names;
        state.mapped_parameters = mapped_parameters;
        state.generator = is_generator;
        state.is_async = is_async;
        state.is_arrow = is_arrow;
        self.states.push(state);
        // @trace REQ-BAOJS-038 every arrow chunk reserves the three lexical
        // captures first (indices 0..=2 of its upvalue list): the creating
        // frame's `this` cell, a cell holding its `new.target`, and its self
        // cell. The VM installs them on the arrow frame, so a stored arrow
        // invoked from an unrelated call site still sees the creation site's
        // `this`/`new.target`/`self` bindings.
        if is_arrow {
            let this_index = self.push_arrow_lexical_upvalue(UpvalueSource::This)?;
            let new_target_index = self.push_arrow_lexical_upvalue(UpvalueSource::NewTarget)?;
            let self_index = self.push_arrow_lexical_upvalue(UpvalueSource::SelfValue)?;
            let state = self.state()?;
            state.arrow_this_upvalue = Some(this_index);
            state.arrow_new_target_upvalue = Some(new_target_index);
            state.arrow_self_upvalue = Some(self_index);
        }
        // @trace REQ-PURE-015 AC11 generator entry: `pc == 0` jumps over the
        // dispatch chain (appended after the body so its size is only known
        // once every yield is compiled); the state register starts at `0`
        // (initialised by the VM for generator chunks), so the first entry
        // falls through to the body. A resume sets `pc = 0` with the state
        // register holding the suspension's `next_state`.
        //
        // The `Jump` emits no instruction-local register, but the state slot
        // must be allocated AFTER the parameter list: `make_frame` binds the
        // actual arguments to registers `0..parameters`, so anything allocated
        // before the parameters would shift them off their slots.
        if is_generator || is_async {
            let jump = self.emit(0, Instruction::Jump { target: 0 })?;
            self.state()?.generator_entry_jump = Some(jump);
        }
        if simple_parameters {
            let mut parameter_slots = Vec::with_capacity(parameter_names.len());
            for name in &parameter_names {
                parameter_slots.push(self.declare_param(name.clone())?);
            }
            {
                let state = self.state()?;
                state.parameters = u32::try_from(parameter_names.len())
                    .map_err(|_| CompileError::internal("parameter count overflow"))?;
                if mapped_parameters {
                    state.parameter_map = parameter_slots.iter().copied().map(Some).collect();
                }
            }
        } else {
            // @trace REQ-PURE-015 non-simple parameter lists: parameters are
            // bound by a prologue (defaults, rest, destructuring) rather than
            // by frame entry. The arguments object is still built at entry.
            for name in &parameter_names {
                self.declare_parameter(name.clone(), false)?;
            }
            {
                let state = self.state()?;
                state.parameters = 0;
            }
        }
        if needs_arguments {
            self.declare_implicit_arguments()?;
        }
        // @trace REQ-PURE-015 AC11 the generator state register is allocated
        // after the parameter prologue so parameter slots stay at their
        // frame-entry positions (see the entry-jump comment above).
        // @trace REQ-BAOJS-001 D2 an async body carries the same state slot:
        // every `await` suspension records a resume state into it.
        if is_generator || is_async {
            let slot = self.alloc_reg()?;
            self.state()?.generator_state_slot = Some(slot);
        }
        // @trace REQ-PURE-015 the non-simple parameter prologue runs before
        // the body's var/function prologue so defaults observe the parameter
        // scope (body functions are not yet initialised).
        if !simple_parameters {
            self.emit_parameter_prologue(parameters)?;
        }
        self.collect_function_local_names(items)?;
        self.predeclare_lexicals(items)?;
        self.emit_top_prologue(items, false)?;
        for item in items {
            self.compile_item(item)?;
        }
        self.emit(0, Instruction::ReturnUndefined)?;
        if is_generator || is_async {
            self.emit_generator_dispatch()?;
        }
        self.finish_state(index)?;
        Ok(index)
    }

    /// @trace REQ-BAOJS-038 lowers an ES2015 arrow function. The parameter
    /// list is compiled exactly like an ordinary function's; an expression
    /// body becomes `return <expr>;`, and a block body keeps its own directive
    /// prologue (the parser stores only the statement list, so strictness is
    /// recovered here). The creating frame is marked `self_capture` so its
    /// self cell exists for the arrow's lexical `self` capture.
    pub(super) fn compile_arrow_function(
        &mut self,
        params: &[crate::parser::FormalParameter],
        body: &ArrowBody,
        is_async: bool,
    ) -> Result<u32, CompileError> {
        let parameters = crate::parser::FormalParameterList {
            params: params.to_vec(),
            span: crate::parser::Span::default(),
        };
        let body = match body {
            ArrowBody::Expression(expression) => FunctionBody {
                // The expression body is a synthetic `return` statement; a
                // strict directive can only come from the enclosing code, which
                // `compile_function_with_kind` inherits from `inherited_strict`.
                strict: false,
                body: vec![StmtListItem::Statement(Box::new(Stmt::Return {
                    value: Some((**expression).clone()),
                }))],
            },
            ArrowBody::Block(items) => FunctionBody {
                strict: items_have_use_strict_directive(items),
                body: items.clone(),
            },
        };
        self.state()?.self_capture = true;
        self.compile_function_with_kind(&parameters, &body, None, false, is_async, true)
    }

    pub(super) fn parameter_binding_names(
        &self,
        parameters: &crate::parser::FormalParameterList,
    ) -> Vec<String> {
        let mut names = Vec::new();
        for parameter in &parameters.params {
            binding_names(&parameter.binding, &mut names);
        }
        names
    }

    pub(super) fn emit_parameter_prologue(
        &mut self,
        parameters: &crate::parser::FormalParameterList,
    ) -> Result<(), CompileError> {
        let mut position = 0u32;
        for parameter in &parameters.params {
            let raw = self.alloc_reg()?;
            if parameter.is_rest {
                self.emit(
                    0,
                    Instruction::RestArgs {
                        dst: raw,
                        start: position,
                    },
                )?;
            } else {
                self.emit(
                    0,
                    Instruction::LoadArg {
                        dst: raw,
                        index: position,
                    },
                )?;
                if let Some(init) = &parameter.init {
                    let skip = self.emit(
                        0,
                        Instruction::JumpIfUndefined {
                            condition: raw,
                            target: 0,
                        },
                    )?;
                    let done = self.emit(0, Instruction::Jump { target: 0 })?;
                    let default_start = self.here()?;
                    self.patch(skip, default_start)?;
                    let value = self.compile_expr(init)?;
                    if let Binding::Identifier(identifier) = &parameter.binding {
                        // @trace REQ-PURE-015 NamedEvaluation for parameter
                        // defaults: `function f(a = function(){})` gives the
                        // anonymous function the name `a`.
                        self.emit_function_name_inference(init, value, &identifier.name)?;
                    }
                    self.emit(
                        0,
                        Instruction::Move {
                            dst: raw,
                            src: value,
                        },
                    )?;
                    let after = self.here()?;
                    self.patch(done, after)?;
                }
            }
            self.bind_binding(&parameter.binding, raw, BindMode::Initialize)?;
            position += 1;
        }
        Ok(())
    }

    /// @trace REQ-BAOJS-030 whether the expression is an anonymous function
    /// definition (FunctionExpression/ClassExpression without a name, possibly
    /// parenthesized), i.e. a NamedEvaluation target per
    /// `IsAnonymousFunctionDefinition`.
    pub(super) fn is_anonymous_function_definition(expression: &Expr) -> bool {
        match &expression.kind {
            ExprKind::Function(function) => function.name.is_none(),
            ExprKind::Class(class) => class.name.is_none(),
            // @trace REQ-BAOJS-038 an arrow function is always anonymous.
            ExprKind::Arrow(_) => true,
            ExprKind::Parenthesized(inner) => Self::is_anonymous_function_definition(inner),
            _ => false,
        }
    }

    /// @trace REQ-BAOJS-030 SetFunctionName for a NamedEvaluation position
    /// (`x = …`, `let x = …`, `[x = …]`, `function f(x = …)`, object property
    /// values): redefines the configurable `name` own property with the spec
    /// descriptor attributes. The function's `length` was already installed
    /// when the function value was created.
    pub(super) fn emit_function_name_inference(
        &mut self,
        initializer: &Expr,
        value: Register,
        name: &str,
    ) -> Result<(), CompileError> {
        if !Self::is_anonymous_function_definition(initializer) {
            return Ok(());
        }
        let name_value = self.emit_function_name_register(name)?;
        self.emit_function_metadata(value, name_value, None, None)
    }

    /// @trace REQ-BAOJS-030 SetFunctionName when the inferred name is a
    /// runtime property key (computed object-literal property value).
    pub(super) fn emit_function_name_inference_with_key(
        &mut self,
        initializer: &Expr,
        value: Register,
        name_key: Register,
    ) -> Result<(), CompileError> {
        if !Self::is_anonymous_function_definition(initializer) {
            return Ok(());
        }
        self.emit_function_metadata(value, name_key, None, None)
    }

    /// @trace REQ-BAOJS-030 `Function.length` is the ExpectedArgumentCount:
    /// the number of parameters to the left of the first initializer or rest
    /// parameter (§14.1.6 / §15.2.3 / §10.3.3).
    pub(super) fn function_expected_length(
        params: &crate::parser::FormalParameterList,
    ) -> Result<u32, CompileError> {
        u32::try_from(
            params
                .params
                .iter()
                .take_while(|parameter| !parameter.is_rest && parameter.init.is_none())
                .count(),
        )
        .map_err(|_| CompileError::internal("function length overflow"))
    }

    fn emit_function_name_register(&mut self, name: &str) -> Result<Register, CompileError> {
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

    /// @trace REQ-BAOJS-030 emits the compiler-internal function metadata
    /// helper call: SetFunctionName (§10.2.9) and optional SetFunctionLength
    /// (§10.3.3/§10.3.4) with the spec `{ writable: false, enumerable: false,
    /// configurable: true }` descriptor attributes. A supplied `prefix`
    /// ("get"/"set") is applied to the name per SetFunctionName.
    pub(super) fn emit_function_metadata(
        &mut self,
        function: Register,
        name_value: Register,
        length: Option<u32>,
        prefix: Option<&str>,
    ) -> Result<(), CompileError> {
        let mut arguments = vec![function, name_value];
        if let Some(length) = length {
            let length_register = self.alloc_reg()?;
            let constant = self.number_constant(f64::from(length))?;
            self.emit(
                0,
                Instruction::Const {
                    dst: length_register,
                    constant,
                },
            )?;
            arguments.push(length_register);
            if let Some(prefix) = prefix {
                let prefix_register = self.alloc_reg()?;
                let constant = self.string_constant(prefix.encode_utf16().collect())?;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: prefix_register,
                        constant,
                    },
                )?;
                arguments.push(prefix_register);
            }
        } else if prefix.is_some() {
            return Err(CompileError::internal(
                "function name prefix requires a length value",
            ));
        }
        let helper = self.alloc_reg()?;
        let marker = self.name_constant(crate::builtins::FUNCTION_METADATA_INTERNAL)?;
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
                args: arguments,
            },
        )?;
        Ok(())
    }

    /// @trace REQ-BAOJS-030 defines the `name` and ExpectedArgumentCount
    /// `length` own properties of a newly built function (declaration, named
    /// expression, method, accessor, class constructor).
    pub(super) fn emit_function_metadata_named(
        &mut self,
        function: Register,
        name: &str,
        length: u32,
        prefix: Option<&str>,
    ) -> Result<(), CompileError> {
        let name_register = self.emit_function_name_register(name)?;
        self.emit_function_metadata(function, name_register, Some(length), prefix)
    }

    /// @trace REQ-BAOJS-030 method/accessor metadata where the property key is
    /// computed at runtime (String or Symbol primitive already produced by
    /// ToPropertyKey).
    pub(super) fn emit_function_metadata_with_key(
        &mut self,
        function: Register,
        name_key: Register,
        length: u32,
        prefix: Option<&str>,
    ) -> Result<(), CompileError> {
        self.emit_function_metadata(function, name_key, Some(length), prefix)
    }

    /// @trace REQ-BAOJS-030 applies SetFunctionName alone (the function's own
    /// ExpectedArgumentCount was already installed when it was created).
    pub(super) fn emit_function_name(
        &mut self,
        function: Register,
        name: &str,
    ) -> Result<(), CompileError> {
        let name_register = self.emit_function_name_register(name)?;
        self.emit_function_metadata(function, name_register, None, None)
    }

    /// @trace REQ-BAOJS-030 helper for a function whose parameter list is in
    /// hand: computes ExpectedArgumentCount and emits both name and length.
    pub(super) fn emit_function_metadata_for_params(
        &mut self,
        params: &crate::parser::FormalParameterList,
        function: Register,
        name: &str,
    ) -> Result<(), CompileError> {
        let length = Self::function_expected_length(params)?;
        self.emit_function_metadata_named(function, name, length, None)
    }

    pub(super) fn emit_top_prologue(
        &mut self,
        items: &[StmtListItem],
        script: bool,
    ) -> Result<(), CompileError> {
        let var_names = self.collect_var_names(items)?;
        if script {
            for name in &var_names {
                let constant = self.name_constant(name)?;
                let value = self.alloc_reg()?;
                let undefined = self.state_ref()?.well_known.undefined;
                self.emit(
                    0,
                    Instruction::Const {
                        dst: value,
                        constant: undefined,
                    },
                )?;
                self.emit(
                    0,
                    Instruction::InitGlobal {
                        name: constant,
                        src: value,
                    },
                )?;
            }
            for item in items {
                let StmtListItem::Declaration(declaration) = item else {
                    continue;
                };
                let Decl::Function(function) = &**declaration else {
                    continue;
                };
                let name = self.identifier_name(&function.name);
                self.state()?.hoisted_functions.insert(name.clone());
                let index = self.compile_function_declaration(function)?;
                let value = self.alloc_reg()?;
                // @trace REQ-PURE-015 AC11 script-level generator declarations
                // produce a generator object rather than an ordinary closure.
                if function.is_generator {
                    self.emit(
                        0,
                        Instruction::GeneratorCreate {
                            dst: value,
                            function: index,
                        },
                    )?;
                } else {
                    self.emit(
                        0,
                        Instruction::MakeFunction {
                            dst: value,
                            function: index,
                        },
                    )?;
                }
                self.emit_function_metadata_for_params(&function.params, value, &name)?;
                let constant = self.name_constant(&name)?;
                self.emit(
                    0,
                    Instruction::DefineGlobal {
                        name: constant,
                        src: value,
                    },
                )?;
            }
        } else {
            for name in &var_names {
                self.declare_in_top(name.clone(), true, true)?;
            }
            // @trace REQ-PURE-015 hoisted function declarations are visible to
            // each other even when declared later in source order. Pre-declare
            // all function names first, then compile their bodies so a function
            // can reference a sibling declared later.
            let mut function_decls = Vec::new();
            for item in items {
                let StmtListItem::Declaration(declaration) = item else {
                    continue;
                };
                let Decl::Function(function) = &**declaration else {
                    continue;
                };
                let name = self.identifier_name(&function.name);
                self.state()?.hoisted_functions.insert(name.clone());
                let (slot, fresh) = self.declare_in_top(name.clone(), true, false)?;
                function_decls.push((function, slot, fresh));
            }
            for (function, slot, fresh) in function_decls {
                let function_name = function.name.name.clone();
                let index = self.compile_function_declaration(function)?;
                let value = self.alloc_reg()?;
                // @trace REQ-PURE-015 AC11 a generator declaration's function
                // object is built by `GeneratorCreate`, which links its fresh
                // `prototype` object to %GeneratorPrototype%.
                if function.is_generator {
                    self.emit(
                        0,
                        Instruction::GeneratorCreate {
                            dst: value,
                            function: index,
                        },
                    )?;
                } else {
                    self.emit(
                        0,
                        Instruction::MakeFunction {
                            dst: value,
                            function: index,
                        },
                    )?;
                }
                self.emit_function_metadata_for_params(&function.params, value, &function_name)?;
                if fresh {
                    self.emit(0, Instruction::InitReg { slot, src: value })?;
                } else {
                    self.emit(0, Instruction::StoreReg { slot, src: value })?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn compile_function_declaration(
        &mut self,
        declaration: &FunctionDecl,
    ) -> Result<u32, CompileError> {
        // @trace REQ-BAOJS-001 D2 async function bodies lower through the same
        // state-machine machinery as generators; async *generators* are not
        // supported yet (for-await-of / async iteration is a later slice).
        if declaration.is_generator && declaration.is_async {
            return Err(CompileError::unsupported(
                "async generator function (for-await-of / async iteration not supported)",
            ));
        }
        self.compile_function(
            &declaration.params,
            &declaration.body,
            None,
            declaration.is_generator,
            declaration.is_async,
        )
    }
}

/// @trace REQ-BAOJS-038 recovers the "use strict" directive of an arrow block
/// body. The parser discards `FunctionBody::strict` when it builds
/// `ArrowBody::Block`, so the directive prologue is re-read here: a leading run
/// of string-literal expression statements is strict at the first unescaped
/// literal whose code units are exactly `use strict`.
fn items_have_use_strict_directive(items: &[StmtListItem]) -> bool {
    // "use strict" as UTF-16 code units (u s e SPACE s t r i c t).
    const USE_STRICT_UNITS: [u16; 10] = [117, 115, 101, 32, 115, 116, 114, 105, 99, 116];
    for item in items {
        let StmtListItem::Statement(statement) = item else {
            return false;
        };
        let Stmt::Expression(expression) = &**statement else {
            return false;
        };
        let ExprKind::Literal(Literal {
            kind:
                LiteralKind::String {
                    units,
                    has_escape,
                    legacy: _,
                },
            ..
        }) = &expression.kind
        else {
            return false;
        };
        if !has_escape && units.as_slice() == USE_STRICT_UNITS {
            return true;
        }
    }
    false
}
