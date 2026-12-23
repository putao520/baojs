//! @trace REQ-BAOJS-008 Source Text Module Record data structures.
//!
//! Implemented strictly as a data digest: `ParseModule` (§16.2.1.6.1) derives
//! `[[RequestedModules]]`, `[[ImportEntries]]`, `[[LocalExportEntries]]`,
//! `[[IndirectExportEntries]]` and `[[StarExportEntries]]` from the parsed
//! `Module` AST. No host callback, no evaluation.

use crate::parser::{
    Binding, Decl, DefaultExport, ExportDeclaration, ExportFromClause, ImportDeclaration, Module,
    ModuleItem, Pattern, PatternElement, PatternProperty, Stmt, StmtListItem,
};

/// @trace REQ-BAOJS-008 Table 58 `[[ModuleRequest]]` — the SV of a
/// `ModuleSpecifier` string literal. Requests are de-duplicated in source
/// order by `digest_module`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleRequest(pub String);

impl ModuleRequest {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// @trace REQ-BAOJS-008 Table 58 ImportEntry Record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntry {
    pub module_request: ModuleRequest,
    pub import_name: String,
    pub local_name: String,
}

impl ImportEntry {
    pub const DEFAULT_IMPORT_NAME: &'static str = "default";
    pub const NAMESPACE_IMPORT_NAME: &'static str = "*";

    pub fn namespace(module_request: ModuleRequest, local_name: String) -> Self {
        Self {
            module_request,
            import_name: Self::NAMESPACE_IMPORT_NAME.to_owned(),
            local_name,
        }
    }

    pub fn is_namespace(&self) -> bool {
        self.import_name == Self::NAMESPACE_IMPORT_NAME
    }
}

/// @trace REQ-BAOJS-008 Table 60 ExportEntry Record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportEntry {
    pub export_name: Option<String>,
    pub module_request: Option<ModuleRequest>,
    pub import_name: Option<String>,
    pub local_name: Option<String>,
}

impl ExportEntry {
    pub const DEFAULT_EXPORT_NAME: &'static str = "default";
    pub const STAR_IMPORT_NAME: &'static str = "*";
    pub const NAMESPACE_BINDING_NAME: &'static str = "*namespace*";
    /// §16.2.3.5: the synthetic local name of an anonymous default export.
    pub const SYNTHETIC_DEFAULT_LOCAL_NAME: &'static str = "*default*";

    pub fn is_star_export(&self) -> bool {
        self.import_name.as_deref() == Some(Self::STAR_IMPORT_NAME) && self.export_name.is_none()
    }
}

/// @trace REQ-BAOJS-008 the `[[StarExportEntries]]` list carries only the
/// `export * from` shape; `export * as ns from` lives in
/// `[[IndirectExportEntries]]` (Table 57).
pub type StarExportEntry = ExportEntry;

/// @trace REQ-BAOJS-008 Table 46 `[[Status]]` (ES2022 lifecycle words).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleStatus {
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    EvaluatingAsync,
    Evaluated,
}

/// @trace REQ-BAOJS-008 ParseModule digest result (§16.2.1.6.1 steps 3–11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleDigest {
    pub requested_modules: Vec<ModuleRequest>,
    pub import_entries: Vec<ImportEntry>,
    pub local_export_entries: Vec<ExportEntry>,
    pub indirect_export_entries: Vec<ExportEntry>,
    pub star_export_entries: Vec<StarExportEntry>,
    /// §16.2.1.6.1 step 11: `body Contains await`.
    pub has_top_level_await: bool,
}

/// @trace REQ-BAOJS-008 §16.2.1.6.3 ResolveExport result states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedBinding {
    /// `ResolvedBinding Record { [[Module]]: module, [[BindingName]]: name }`
    /// — the module is identified by its `ModuleRequest`-independent index in
    /// the host's module map, so this structure only carries the binding name.
    Binding(String),
    /// `BindingName` is `"*namespace*"`.
    Namespace,
    /// The request was found to be ambiguous.
    Ambiguous,
    /// No definition was found (including circular requests).
    NotFound,
}

/// @trace REQ-BAOJS-008 Source Text Module Record (Table 46 + Table 57),
/// restricted to the fields that are pure data at digest time.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceTextModuleRecord {
    pub import_entries: Vec<ImportEntry>,
    pub local_export_entries: Vec<ExportEntry>,
    pub indirect_export_entries: Vec<ExportEntry>,
    pub star_export_entries: Vec<StarExportEntry>,
    pub requested_modules: Vec<ModuleRequest>,
    pub has_tla: bool,
    pub status: ModuleStatus,
    /// The parsed `Module` AST (`[[ECMAScriptCode]]`, §16.2.1.6 Table 57).
    pub code: Module,
}

impl SourceTextModuleRecord {
    /// @trace REQ-BAOJS-008 §16.2.1.6.1 ParseModule, data-digest half: build
    /// the record from a parsed `Module` plus the requested-module list
    /// derived from the body.
    pub fn new(code: Module) -> Self {
        let digest = digest_module(&code);
        Self {
            import_entries: digest.import_entries,
            local_export_entries: digest.local_export_entries,
            indirect_export_entries: digest.indirect_export_entries,
            star_export_entries: digest.star_export_entries,
            requested_modules: digest.requested_modules,
            has_tla: digest.has_top_level_await,
            status: ModuleStatus::Unlinked,
            code,
        }
    }

    /// @trace REQ-BAOJS-008 §16.2.1.6.2 GetExportedNames, local half: the
    /// names this module itself declares. Star re-exports are the host's
    /// concern through `HostResolveImportedModule` and are not walked here.
    pub fn local_exported_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for entry in &self.local_export_entries {
            if let Some(name) = &entry.export_name
                && !names.contains(name)
            {
                names.push(name.clone());
            }
        }
        for entry in &self.indirect_export_entries {
            if let Some(name) = &entry.export_name
                && !names.contains(name)
            {
                names.push(name.clone());
            }
        }
        names
    }
}

/// @trace REQ-BAOJS-008 §16.2.1.6.3 ResolveExport, single-module half: look
/// up `export_name` in this record's local and indirect entries. Star
/// re-exports need `HostResolveImportedModule` and are reported as
/// `NotFound` here.
pub fn resolve_export_local(record: &SourceTextModuleRecord, export_name: &str) -> ResolvedBinding {
    for entry in &record.local_export_entries {
        if entry.export_name.as_deref() == Some(export_name)
            && let Some(local) = &entry.local_name
        {
            return ResolvedBinding::Binding(local.clone());
        }
    }
    for entry in &record.indirect_export_entries {
        if entry.export_name.as_deref() == Some(export_name) {
            if entry.import_name.as_deref() == Some(ExportEntry::STAR_IMPORT_NAME) {
                return ResolvedBinding::Namespace;
            }
            if let Some(import_name) = &entry.import_name {
                return ResolvedBinding::Binding(import_name.clone());
            }
        }
    }
    ResolvedBinding::NotFound
}

// ---------------------------------------------------------------------------
// ParseModule digest
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-008 §16.2.1.6.1 ParseModule steps 3–11.
pub fn digest_module(code: &Module) -> ModuleDigest {
    let mut requests: Vec<ModuleRequest> = Vec::new();
    let mut import_entries: Vec<ImportEntry> = Vec::new();
    let mut export_entries: Vec<ExportEntry> = Vec::new();
    for item in &code.body {
        match item {
            ModuleItem::Import(declaration) => {
                collect_import_entries(declaration, &mut requests, &mut import_entries);
            }
            ModuleItem::Export(declaration) => {
                collect_export_entries(declaration, &mut requests, &mut export_entries);
            }
            ModuleItem::Statement(_) => {}
        }
    }
    // §16.2.1.6.1 step 10: classify each ExportEntry into local, indirect or
    // star. `importedBoundNames` comes from the ImportEntry digests above.
    let imported_bound_names: Vec<&str> = import_entries
        .iter()
        .map(|entry| entry.local_name.as_str())
        .collect();
    let mut local_export_entries: Vec<ExportEntry> = Vec::new();
    let mut indirect_export_entries: Vec<ExportEntry> = Vec::new();
    let mut star_export_entries: Vec<StarExportEntry> = Vec::new();
    for entry in export_entries {
        match &entry.module_request {
            None => {
                let local_name = entry.local_name.clone().unwrap_or_default();
                if !imported_bound_names.contains(&local_name.as_str()) {
                    local_export_entries.push(entry);
                } else if let Some(import_entry) = import_entries
                    .iter()
                    .find(|import| import.local_name == local_name)
                {
                    if import_entry.is_namespace() {
                        local_export_entries.push(entry);
                    } else {
                        indirect_export_entries.push(ExportEntry {
                            export_name: entry.export_name,
                            module_request: Some(import_entry.module_request.clone()),
                            import_name: Some(import_entry.import_name.clone()),
                            local_name: None,
                        });
                    }
                }
            }
            Some(_) if entry.is_star_export() => star_export_entries.push(entry),
            Some(_) => indirect_export_entries.push(entry),
        }
    }
    ModuleDigest {
        requested_modules: requests,
        import_entries,
        local_export_entries,
        indirect_export_entries,
        star_export_entries,
        has_top_level_await: module_contains_await(code),
    }
}

fn push_request(requests: &mut Vec<ModuleRequest>, request: &str) {
    let request = ModuleRequest(request.to_owned());
    if !requests.contains(&request) {
        requests.push(request);
    }
}

fn collect_import_entries(
    declaration: &ImportDeclaration,
    requests: &mut Vec<ModuleRequest>,
    entries: &mut Vec<ImportEntry>,
) {
    let ImportDeclaration::Clause {
        clause,
        module_request,
        ..
    } = declaration
    else {
        // @trace REQ-BAOJS-008 Table 58 Note: a side-effect-only import
        // creates no ImportEntry, but it still requests the module.
        if let ImportDeclaration::SideEffect { module_request } = declaration {
            push_request(requests, &module_request.value);
        }
        return;
    };
    push_request(requests, &module_request.value);
    let request = ModuleRequest(module_request.value.clone());
    if let Some(binding) = &clause.default_binding {
        entries.push(ImportEntry {
            module_request: request.clone(),
            import_name: ImportEntry::DEFAULT_IMPORT_NAME.to_owned(),
            local_name: binding.name.clone(),
        });
    }
    if let Some(binding) = &clause.namespace_binding {
        entries.push(ImportEntry::namespace(
            request.clone(),
            binding.name.clone(),
        ));
    }
    if let Some(named) = &clause.named_imports {
        for specifier in &named.specifiers {
            entries.push(ImportEntry {
                module_request: request.clone(),
                import_name: specifier.imported.value(),
                local_name: specifier.local.name.clone(),
            });
        }
    }
}

fn collect_export_entries(
    declaration: &ExportDeclaration,
    requests: &mut Vec<ModuleRequest>,
    entries: &mut Vec<ExportEntry>,
) {
    match declaration {
        ExportDeclaration::From {
            export_from,
            module_request,
            ..
        } => {
            push_request(requests, &module_request.value);
            let request = ModuleRequest(module_request.value.clone());
            match export_from {
                ExportFromClause::All => entries.push(ExportEntry {
                    export_name: None,
                    module_request: Some(request),
                    import_name: Some(ExportEntry::STAR_IMPORT_NAME.to_owned()),
                    local_name: None,
                }),
                ExportFromClause::Namespace { name } => entries.push(ExportEntry {
                    export_name: Some(name.value()),
                    module_request: Some(request),
                    import_name: Some(ExportEntry::STAR_IMPORT_NAME.to_owned()),
                    local_name: None,
                }),
                ExportFromClause::Named(named) => {
                    for specifier in &named.specifiers {
                        entries.push(ExportEntry {
                            export_name: Some(specifier.export_name()),
                            module_request: Some(request.clone()),
                            import_name: Some(specifier.local.value()),
                            local_name: None,
                        });
                    }
                }
            }
        }
        ExportDeclaration::Named { named, .. } => {
            for specifier in &named.specifiers {
                entries.push(ExportEntry {
                    export_name: Some(specifier.export_name()),
                    module_request: None,
                    import_name: None,
                    local_name: Some(specifier.local.value()),
                });
            }
        }
        ExportDeclaration::Declaration { item, .. } => {
            let mut names = Vec::new();
            match item {
                StmtListItem::Declaration(declaration) => match declaration.as_ref() {
                    Decl::Lexical(lexical) => {
                        for variable in lexical.variables() {
                            collect_binding_names(&variable.binding, &mut names);
                        }
                    }
                    Decl::Class(class) => {
                        if let Some(name) = &class.name {
                            names.push(name.name.clone());
                        }
                    }
                    Decl::Function(function) => {
                        names.push(function.name.name.clone());
                    }
                    Decl::Unsupported(_) => {}
                },
                StmtListItem::Statement(statement) => {
                    if let Stmt::Var(declaration) = &**statement {
                        for variable in declaration.variables() {
                            collect_binding_names(&variable.binding, &mut names);
                        }
                    }
                }
            }
            for name in names {
                entries.push(ExportEntry {
                    export_name: Some(name.clone()),
                    module_request: None,
                    import_name: None,
                    local_name: Some(name),
                });
            }
        }
        ExportDeclaration::Default { value, .. } => {
            let local_name = match value {
                DefaultExport::Function(function) => function
                    .name
                    .as_ref()
                    .map(|identifier| identifier.name.clone())
                    .unwrap_or_else(|| ExportEntry::SYNTHETIC_DEFAULT_LOCAL_NAME.to_owned()),
                DefaultExport::Class(class) => class
                    .name
                    .as_ref()
                    .map(|identifier| identifier.name.clone())
                    .unwrap_or_else(|| ExportEntry::SYNTHETIC_DEFAULT_LOCAL_NAME.to_owned()),
                DefaultExport::Expression(_) => {
                    ExportEntry::SYNTHETIC_DEFAULT_LOCAL_NAME.to_owned()
                }
            };
            entries.push(ExportEntry {
                export_name: Some(ExportEntry::DEFAULT_EXPORT_NAME.to_owned()),
                module_request: None,
                import_name: None,
                local_name: Some(local_name),
            });
        }
    }
}

/// @trace REQ-BAOJS-008 §16.2.1.6.1 step 11: `body Contains await`. `await`
/// expressions may only appear at the module top level here; nested scopes
/// are walked so an `await` inside a nested block also counts (it is still a
/// TLA-bearing module).
fn module_contains_await(code: &Module) -> bool {
    let mut contains = false;
    for item in &code.body {
        match item {
            ModuleItem::Import(_) => {}
            ModuleItem::Export(declaration) => {
                if export_declaration_contains_await(declaration) {
                    contains = true;
                }
            }
            ModuleItem::Statement(item) => {
                if stmt_list_item_contains_await(item) {
                    contains = true;
                }
            }
        }
        if contains {
            break;
        }
    }
    contains
}

fn export_declaration_contains_await(declaration: &ExportDeclaration) -> bool {
    match declaration {
        ExportDeclaration::Default { value, .. } => match value {
            // @trace REQ-BAOJS-008 ClassTail Contains only walks ClassHeritage.
            DefaultExport::Class(class) => class_heritage_contains_await(class),
            DefaultExport::Function(_) => false,
            DefaultExport::Expression(expression) => expression_contains_await(expression),
        },
        ExportDeclaration::Declaration { item, .. } => stmt_list_item_contains_await(item),
        ExportDeclaration::From { .. } | ExportDeclaration::Named { .. } => false,
    }
}

fn stmt_list_item_contains_await(item: &StmtListItem) -> bool {
    match item {
        StmtListItem::Declaration(declaration) => match declaration.as_ref() {
            Decl::Class(class) => class_heritage_contains_await(class),
            _ => false,
        },
        StmtListItem::Statement(statement) => stmt_contains_await(statement),
    }
}

/// @trace REQ-BAOJS-008 `Contains` for a ClassTail looks only through
/// ClassHeritage and computed property names; method bodies, field
/// initializers and static blocks are not traversed.
fn class_heritage_contains_await(class: &crate::parser::ClassExpression) -> bool {
    class
        .heritage
        .as_ref()
        .is_some_and(|heritage| expression_contains_await(heritage))
}

fn stmt_contains_await(statement: &Stmt) -> bool {
    match statement {
        Stmt::Block(block) => block.statements.iter().any(stmt_list_item_contains_await),
        Stmt::Expression(expression) => expression_contains_await(expression),
        Stmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expression_contains_await(cond)
                || stmt_contains_await(then_branch)
                || else_branch
                    .as_ref()
                    .is_some_and(|branch| stmt_contains_await(branch))
        }
        Stmt::While { cond, body } => expression_contains_await(cond) || stmt_contains_await(body),
        Stmt::DoWhile { body, cond } => {
            stmt_contains_await(body) || expression_contains_await(cond)
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
        } => {
            let init_await = match init {
                Some(crate::parser::ForLoopInitializer::Expression(expression)) => {
                    expression_contains_await(expression)
                }
                // @trace REQ-BAOJS-014 a pattern head only exists for
                // for-in/of; ForIn/ForOf `Contains` never looks at the left
                // target (matching the existing arms).
                Some(crate::parser::ForLoopInitializer::Pattern(_)) => false,
                Some(crate::parser::ForLoopInitializer::Lexical(lexical)) => {
                    lexical.variables().iter().any(|variable| {
                        variable
                            .init
                            .as_ref()
                            .is_some_and(expression_contains_await)
                    })
                }
                Some(crate::parser::ForLoopInitializer::Var(declaration)) => {
                    let crate::parser::VarDeclaration::Var(variables) = declaration;
                    variables.iter().any(|variable| {
                        variable
                            .init
                            .as_ref()
                            .is_some_and(expression_contains_await)
                    })
                }
                None => false,
            };
            init_await
                || cond.as_ref().is_some_and(expression_contains_await)
                || step.as_ref().is_some_and(expression_contains_await)
                || stmt_contains_await(body)
        }
        Stmt::ForIn { right, body, .. } | Stmt::ForOf { right, body, .. } => {
            expression_contains_await(right) || stmt_contains_await(body)
        }
        Stmt::Switch { value, cases } => {
            expression_contains_await(value)
                || cases.iter().any(|case| {
                    case.condition
                        .as_ref()
                        .is_some_and(expression_contains_await)
                        || case.body.iter().any(stmt_list_item_contains_await)
                })
        }
        Stmt::Labelled { body, .. } => stmt_contains_await(body),
        Stmt::Throw(expression) => expression_contains_await(expression),
        Stmt::Try {
            try_block,
            catch_block,
            finally_block,
            ..
        } => {
            try_block
                .statements
                .iter()
                .any(stmt_list_item_contains_await)
                || catch_block
                    .as_ref()
                    .is_some_and(|block| block.statements.iter().any(stmt_list_item_contains_await))
                || finally_block
                    .as_ref()
                    .is_some_and(|block| block.statements.iter().any(stmt_list_item_contains_await))
        }
        Stmt::With { object, body } => {
            expression_contains_await(object) || stmt_contains_await(body)
        }
        Stmt::Return { value } => value.as_ref().is_some_and(expression_contains_await),
        Stmt::Var(declaration) => {
            let crate::parser::VarDeclaration::Var(variables) = declaration;
            variables.iter().any(|variable| {
                variable
                    .init
                    .as_ref()
                    .is_some_and(expression_contains_await)
            })
        }
        Stmt::Empty | Stmt::Debugger | Stmt::Continue { .. } | Stmt::Break { .. } => false,
        Stmt::Unsupported(_) => false,
    }
}

fn expression_contains_await(expression: &crate::parser::Expr) -> bool {
    use crate::parser::ExprKind;
    match &expression.kind {
        ExprKind::Await(_) => true,
        ExprKind::ImportCall(_, _)
        | ExprKind::ImportMeta
        | ExprKind::Identifier(_)
        | ExprKind::Literal(_)
        | ExprKind::This
        | ExprKind::NewTarget
        | ExprKind::RegExp(_, _)
        | ExprKind::SuperCall(_)
        | ExprKind::Function(_)
        | ExprKind::Unsupported(_) => false,
        // @trace REQ-BAOJS-008 ClassTail Contains only walks ClassHeritage.
        ExprKind::Class(class) => class_heritage_contains_await(class),
        ExprKind::Array(array) => array
            .elements
            .iter()
            .flatten()
            .any(expression_contains_await),
        ExprKind::Object(object) => object.properties.iter().any(|property| {
            use crate::parser::PropertyDefinition;
            match property {
                PropertyDefinition::IdentifierReference(_) => false,
                PropertyDefinition::Property(key, value) => {
                    property_name_contains_await(key) || expression_contains_await(value)
                }
                PropertyDefinition::Method { name, .. }
                | PropertyDefinition::Getter { name, .. }
                | PropertyDefinition::Setter { name, .. } => property_name_contains_await(name),
                PropertyDefinition::Spread(inner) => expression_contains_await(inner),
                PropertyDefinition::CoverInitializedName(_, value) => {
                    expression_contains_await(value)
                }
            }
        }),
        ExprKind::PropertyAccess(access) => {
            expression_contains_await(&access.target)
                || matches!(
                    &access.field,
                    crate::parser::PropertyAccessField::Computed(key)
                        | crate::parser::PropertyAccessField::OptionalComputed(key)
                        if expression_contains_await(key)
                )
        }
        ExprKind::Call(call) => {
            expression_contains_await(&call.callee)
                || call.args.iter().any(expression_contains_await)
        }
        ExprKind::Assign(assign) => expression_contains_await(&assign.rhs),
        ExprKind::Unary(unary) => expression_contains_await(&unary.target),
        ExprKind::Update(update) => match &update.target {
            crate::parser::UpdateTarget::Identifier(_) => false,
            crate::parser::UpdateTarget::Access(access) => {
                expression_contains_await(&access.target)
            }
        },
        ExprKind::Binary(binary) => {
            expression_contains_await(&binary.lhs) || expression_contains_await(&binary.rhs)
        }
        ExprKind::Conditional(conditional) => {
            expression_contains_await(&conditional.condition)
                || expression_contains_await(&conditional.if_true)
                || expression_contains_await(&conditional.if_false)
        }
        ExprKind::Parenthesized(inner) => expression_contains_await(inner),
        ExprKind::New(new) => {
            expression_contains_await(&new.callee)
                || new
                    .args
                    .as_ref()
                    .is_some_and(|args| args.iter().any(expression_contains_await))
        }
        ExprKind::Template(template) => {
            template.substitutions.iter().any(expression_contains_await)
        }
        ExprKind::TaggedTemplate(tag, template) => {
            expression_contains_await(tag)
                || template.substitutions.iter().any(expression_contains_await)
        }
        ExprKind::Spread(inner) | ExprKind::Optional(inner) => expression_contains_await(inner),
        ExprKind::Arrow(arrow) => match &arrow.body {
            crate::parser::ArrowBody::Expression(body) => expression_contains_await(body),
            crate::parser::ArrowBody::Block(_) => false,
        },
        ExprKind::SuperProperty(field) => match field {
            crate::parser::PropertyAccessField::Computed(key)
            | crate::parser::PropertyAccessField::OptionalComputed(key) => {
                expression_contains_await(key)
            }
            _ => false,
        },
        ExprKind::Yield(value, _) => value
            .as_ref()
            .is_some_and(|inner| expression_contains_await(inner)),
        ExprKind::BinaryInPrivate(_, right) => expression_contains_await(right),
    }
}

fn property_name_contains_await(name: &crate::parser::PropertyName) -> bool {
    match name {
        crate::parser::PropertyName::Literal(_) => false,
        crate::parser::PropertyName::Computed(expression) => expression_contains_await(expression),
    }
}

/// @trace REQ-BAOJS-008 local copy of BoundNames for binding patterns; the
/// parser's helper is private to that module.
fn collect_binding_names(binding: &Binding, out: &mut Vec<String>) {
    match binding {
        Binding::Identifier(identifier) => out.push(identifier.name.clone()),
        Binding::Pattern(pattern) => collect_pattern_names(pattern, out),
        Binding::Member(_) => {}
    }
}

fn collect_pattern_names(pattern: &Pattern, out: &mut Vec<String>) {
    match pattern {
        Pattern::Array(elements) => {
            for element in elements.iter().flatten() {
                match element {
                    PatternElement::Single { binding, .. } | PatternElement::Rest(binding) => {
                        collect_binding_names(binding, out)
                    }
                    PatternElement::Elision => {}
                }
            }
        }
        Pattern::Object(properties) => {
            for property in properties {
                match property {
                    PatternProperty::Property { value, .. } => match value {
                        PatternElement::Single { binding, .. } | PatternElement::Rest(binding) => {
                            collect_binding_names(binding, out)
                        }
                        PatternElement::Elision => {}
                    },
                    PatternProperty::Rest(binding) => collect_binding_names(binding, out),
                }
            }
        }
        Pattern::Identifier(identifier) => out.push(identifier.name.clone()),
    }
}
