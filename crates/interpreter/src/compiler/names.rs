use super::*;

impl Compiler {
    pub(super) fn direct_function_names(
        &self,
        items: &[StmtListItem],
    ) -> Result<Vec<String>, CompileError> {
        let mut names = Vec::new();
        for item in items {
            if let StmtListItem::Declaration(declaration) = item
                && let Decl::Function(function) = &**declaration
            {
                names.push(self.identifier_name(&function.name));
            }
        }
        Ok(names)
    }

    pub(super) fn predeclare_lexicals(
        &mut self,
        items: &[StmtListItem],
    ) -> Result<(), CompileError> {
        for item in items {
            if let StmtListItem::Declaration(declaration) = item
                && let Decl::Lexical(lexical) = &**declaration
            {
                self.predeclare_lexical_declaration(lexical)?;
            }
            // @trace REQ-BAOJS-005 a class declaration is a lexical binding
            // (§14.6.1), immutable in the sense that the binding itself is
            // produced once per scope entry.
            if let StmtListItem::Declaration(declaration) = item
                && let Decl::Class(class) = &**declaration
                && let Some(name) = &class.name
            {
                let name = self.identifier_name(name);
                self.declare_lexical(name, false)?;
            }
        }
        Ok(())
    }

    /// Emit a reset for only the lexical slots predeclared in the current
    /// block. The emitted instruction is reached whenever control enters this
    /// source-level scope, including a loop re-entry. Function-scoped `var`
    /// and parameters live in block zero and are never reset here.
    pub(super) fn reset_current_lexicals(&mut self) -> Result<(), CompileError> {
        let state = self.state_ref()?;
        let block = state
            .blocks
            .last()
            .ok_or_else(|| CompileError::internal("missing lexical block"))?;
        let mut slots = Vec::with_capacity(block.len());
        for binding in block.values() {
            match binding {
                BindingSlot::Local { slot, .. } => slots.push(*slot),
                _ => return Err(CompileError::internal("non-local lexical binding")),
            }
        }
        if !slots.is_empty() {
            // Stable ordering keeps the bytecode deterministic even though the
            // compiler's symbol map is a HashMap.
            slots.sort_unstable();
            self.emit(0, Instruction::ResetLexical { slots })?;
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 `for (let …)` per-iteration environment: before the
    /// increment the captured header bindings are copied into fresh cells so
    /// the body's closures keep the cell they captured while the increment
    /// runs on the next iteration's cell.
    pub(super) fn emit_fresh_header_cells(&mut self) -> Result<(), CompileError> {
        let mut slots = {
            let state = self.state_ref()?;
            let block = state
                .blocks
                .last()
                .ok_or_else(|| CompileError::internal("missing lexical block"))?;
            let mut slots = Vec::new();
            for binding in block.values() {
                if let BindingSlot::Local { slot, .. } = binding
                    && state
                        .locals
                        .iter()
                        .any(|local| local.slot == *slot && local.cell)
                {
                    slots.push(*slot);
                }
            }
            slots
        };
        if !slots.is_empty() {
            slots.sort_unstable();
            self.emit(0, Instruction::FreshCell { slots })?;
        }
        Ok(())
    }

    pub(super) fn predeclare_lexical_declaration(
        &mut self,
        lexical: &LexicalDecl,
    ) -> Result<(), CompileError> {
        match lexical {
            LexicalDecl::Let(variables) | LexicalDecl::Const(variables) => {
                let mutable = matches!(lexical, LexicalDecl::Let(_));
                for variable in variables {
                    let mut names = Vec::new();
                    binding_names(&variable.binding, &mut names);
                    for name in names {
                        self.declare_lexical(name, mutable)?;
                    }
                }
                Ok(())
            }
            LexicalDecl::Using(_) | LexicalDecl::AwaitUsing(_) => {
                Err(CompileError::unsupported("using declaration"))
            }
        }
    }

    pub(super) fn collect_var_names(
        &self,
        items: &[StmtListItem],
    ) -> Result<Vec<String>, CompileError> {
        let mut names = Vec::new();
        for item in items {
            self.walk_var_names(item, &mut names)?;
        }
        Ok(names)
    }

    pub(super) fn walk_var_names(
        &self,
        item: &StmtListItem,
        names: &mut Vec<String>,
    ) -> Result<(), CompileError> {
        match item {
            StmtListItem::Statement(statement) => self.walk_var_statement(statement, names),
            StmtListItem::Declaration(declaration) => {
                if let Decl::Lexical(lexical) = &**declaration {
                    self.walk_lexical_names(lexical, names, false)?;
                }
                Ok(())
            }
        }
    }

    pub(super) fn walk_lexical_names(
        &self,
        lexical: &LexicalDecl,
        names: &mut Vec<String>,
        collect: bool,
    ) -> Result<(), CompileError> {
        if !collect {
            return Ok(());
        }
        for variable in lexical.variables() {
            let mut bound = Vec::new();
            binding_names(&variable.binding, &mut bound);
            names.extend(bound);
        }
        Ok(())
    }

    pub(super) fn walk_var_statement(
        &self,
        statement: &Stmt,
        names: &mut Vec<String>,
    ) -> Result<(), CompileError> {
        match statement {
            Stmt::Block(block) => {
                for item in &block.statements {
                    self.walk_var_names(item, names)?;
                }
            }
            Stmt::Var(declaration) => {
                let VarDeclaration::Var(variables) = declaration;
                for variable in variables {
                    let mut bound = Vec::new();
                    binding_names(&variable.binding, &mut bound);
                    names.extend(bound);
                }
            }
            Stmt::ForIn { left, body, .. } => {
                if let ForLoopInitializer::Var(VarDeclaration::Var(variables)) = left {
                    for variable in variables {
                        let mut bound = Vec::new();
                        binding_names(&variable.binding, &mut bound);
                        names.extend(bound);
                    }
                }
                self.walk_var_statement(body, names)?;
            }
            Stmt::ForOf { left, body, .. } => {
                if let ForLoopInitializer::Var(VarDeclaration::Var(variables)) = left {
                    for variable in variables {
                        let mut bound = Vec::new();
                        binding_names(&variable.binding, &mut bound);
                        names.extend(bound);
                    }
                }
                self.walk_var_statement(body, names)?;
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.walk_var_statement(then_branch, names)?;
                if let Some(else_branch) = else_branch {
                    self.walk_var_statement(else_branch, names)?;
                }
            }
            Stmt::While { body, .. } => self.walk_var_statement(body, names)?,
            Stmt::DoWhile { body, .. } => self.walk_var_statement(body, names)?,
            Stmt::For { init, body, .. } => {
                if let Some(ForLoopInitializer::Var(VarDeclaration::Var(variables))) = init {
                    for variable in variables {
                        // @trace REQ-PURE-015 `for (var [x, y] = …; …)` hoists
                        // every pattern-bound name; the previous identifier-only
                        // arm left destructured `var` bindings undeclared and
                        // resolved them as globals (ReferenceError on reads).
                        let mut bound = Vec::new();
                        binding_names(&variable.binding, &mut bound);
                        names.extend(bound);
                    }
                }
                self.walk_var_statement(body, names)?;
            }
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    for item in &case.body {
                        self.walk_var_names(item, names)?;
                    }
                }
            }
            Stmt::Labelled { body, .. } => {
                self.walk_var_statement(body, names)?;
            }
            // @trace REQ-PURE-015 `var` declarations inside try/catch/finally
            // are function-scoped like any other block.
            Stmt::Try {
                try_block,
                catch_block,
                finally_block,
                ..
            } => {
                for item in &try_block.statements {
                    self.walk_var_names(item, names)?;
                }
                if let Some(catch_block) = catch_block {
                    for item in &catch_block.statements {
                        self.walk_var_names(item, names)?;
                    }
                }
                if let Some(finally_block) = finally_block {
                    for item in &finally_block.statements {
                        self.walk_var_names(item, names)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn collect_lexical_names(
        &self,
        items: &[StmtListItem],
    ) -> Result<HashSet<String>, CompileError> {
        let mut names = HashSet::new();
        self.walk_lexical_all(items, &mut names)?;
        Ok(names)
    }

    pub(super) fn collect_function_local_names(
        &mut self,
        items: &[StmtListItem],
    ) -> Result<(), CompileError> {
        let mut names = self.collect_lexical_names(items)?;
        for name in self.collect_var_names(items)? {
            names.insert(name);
        }
        for name in self.direct_function_names(items)? {
            names.insert(name);
        }
        let state = self.state()?;
        for name in names {
            state.all_names.insert(name);
        }
        Ok(())
    }

    pub(super) fn walk_lexical_all(
        &self,
        items: &[StmtListItem],
        names: &mut HashSet<String>,
    ) -> Result<(), CompileError> {
        for item in items {
            match item {
                StmtListItem::Statement(statement) => {
                    self.walk_lexical_statement(statement, names)?
                }
                StmtListItem::Declaration(declaration) => {
                    if let Decl::Lexical(lexical) = &**declaration {
                        let mut collected = Vec::new();
                        self.walk_lexical_names(lexical, &mut collected, true)?;
                        names.extend(collected);
                    }
                    if let Decl::Function(function) = &**declaration {
                        names.insert(self.identifier_name(&function.name));
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn walk_lexical_statement(
        &self,
        statement: &Stmt,
        names: &mut HashSet<String>,
    ) -> Result<(), CompileError> {
        match statement {
            Stmt::Block(block) => self.walk_lexical_all(&block.statements, names)?,
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.walk_lexical_statement(then_branch, names)?;
                if let Some(else_branch) = else_branch {
                    self.walk_lexical_statement(else_branch, names)?;
                }
            }
            Stmt::While { body, .. } => self.walk_lexical_statement(body, names)?,
            Stmt::DoWhile { body, .. } => self.walk_lexical_statement(body, names)?,
            Stmt::For { init, body, .. } => {
                if let Some(ForLoopInitializer::Lexical(lexical)) = init {
                    let mut collected = Vec::new();
                    self.walk_lexical_names(lexical, &mut collected, true)?;
                    names.extend(collected);
                }
                self.walk_lexical_statement(body, names)?;
            }
            Stmt::ForIn { left, body, .. } | Stmt::ForOf { left, body, .. } => {
                if let ForLoopInitializer::Lexical(lexical) = left {
                    let mut collected = Vec::new();
                    self.walk_lexical_names(lexical, &mut collected, true)?;
                    names.extend(collected);
                }
                self.walk_lexical_statement(body, names)?;
            }
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    self.walk_lexical_all(&case.body, names)?;
                }
            }
            Stmt::Labelled { body, .. } => {
                self.walk_lexical_statement(body, names)?;
            }
            // @trace REQ-PURE-015 lexical declarations inside try/catch/
            // finally take part in closure-capture detection.
            Stmt::Try {
                try_block,
                catch_block,
                finally_block,
                ..
            } => {
                self.walk_lexical_all(&try_block.statements, names)?;
                if let Some(catch_block) = catch_block {
                    self.walk_lexical_all(&catch_block.statements, names)?;
                }
                if let Some(finally_block) = finally_block {
                    self.walk_lexical_all(&finally_block.statements, names)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Names declared by lexical declarations directly at the given statement
/// list's top level (not inside a nested block).
pub(super) fn direct_lexical_names(items: &[StmtListItem]) -> HashSet<String> {
    let mut names = HashSet::new();
    for item in items {
        let StmtListItem::Declaration(declaration) = item else {
            continue;
        };
        if let Decl::Lexical(lexical) = &**declaration {
            for variable in lexical.variables() {
                let mut bound = Vec::new();
                binding_names(&variable.binding, &mut bound);
                names.extend(bound);
            }
        }
        if let Decl::Class(class) = &**declaration
            && let Some(name) = &class.name
        {
            // @trace REQ-BAOJS-005 class declarations are lexicals.
            names.insert(name.name.clone());
        }
    }
    names
}

pub(super) fn binding_names(binding: &Binding, names: &mut Vec<String>) {
    match binding {
        Binding::Identifier(identifier) => names.push(identifier.name.clone()),
        Binding::Pattern(pattern) => pattern_binding_names(pattern, names),
        Binding::Member(_) => {}
    }
}

pub(super) fn pattern_binding_names(pattern: &Pattern, names: &mut Vec<String>) {
    match pattern {
        Pattern::Identifier(identifier) => names.push(identifier.name.clone()),
        Pattern::Array(elements) => {
            for element in elements.iter().flatten() {
                match element {
                    PatternElement::Single { binding, .. } => binding_names(binding, names),
                    PatternElement::Rest(binding) => binding_names(binding, names),
                    PatternElement::Elision => {}
                }
            }
        }
        Pattern::Object(properties) => {
            for property in properties {
                match property {
                    PatternProperty::Property { value, .. } => match value {
                        PatternElement::Single { binding, .. } => binding_names(binding, names),
                        PatternElement::Rest(binding) => binding_names(binding, names),
                        PatternElement::Elision => {}
                    },
                    PatternProperty::Rest(binding) => binding_names(binding, names),
                }
            }
        }
    }
}
