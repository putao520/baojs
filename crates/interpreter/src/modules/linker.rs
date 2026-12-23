//! @trace REQ-BAOJS-008 Module linker: InnerModuleLinking DFS, SCC closure,
//! CreateImportBinding (BindingCell sharing) and ResolveExport across modules.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::error::JsError;
use crate::modules::host::HostModuleSource;
use crate::modules::record::{ModuleStatus, ResolvedBinding, SourceTextModuleRecord};
use crate::parser::parse_module;
use crate::value::BindingCellRef;

pub type ModuleId = usize;

/// One module in the graph.
pub struct ModuleSlot {
    pub key: String,
    pub record: SourceTextModuleRecord,
    pub status: ModuleStatus,
    pub environment: HashMap<String, BindingCellRef>,
    pub dfs_index: Option<usize>,
    pub dfs_ancestor_index: Option<usize>,
    pub evaluation_error: Option<JsError>,
    pub has_tla: bool,
    pub program_key: Option<String>,
}

/// A resolved module graph: records + linking/evaluation state.
pub struct ModuleGraph {
    pub modules: Vec<Option<ModuleSlot>>,
    pub loader: Box<dyn crate::modules::host::ModuleLoader>,
    pub counter: usize,
}

impl ModuleGraph {
    pub fn detached() -> Self {
        Self {
            modules: Vec::new(),
            loader: Box::new(crate::modules::host::NoLoader),
            counter: 0,
        }
    }

    /// Resolve a module by referrer key (string) instead of id — used by
    /// dynamic import, where the caller only knows the referring module's key.
    /// `None` is the script-context `import()` (no referrer); `Some(key)` names
    /// a module frame, so a key with no registered module is an engine
    /// invariant violation and fails loudly.
    pub fn resolve_imported_module_by_key(
        &mut self,
        referrer_key: Option<&str>,
        specifier: &str,
    ) -> Result<ModuleId, JsError> {
        let referrer_id = match referrer_key {
            None => None,
            Some(key) => Some(
                self.modules
                    .iter()
                    .enumerate()
                    .find_map(|(idx, slot)| slot.as_ref().filter(|s| s.key == key).map(|_| idx))
                    .ok_or_else(|| JsError::internal("referrer module key is not registered"))?,
            ),
        };
        self.resolve_imported_module(referrer_id, specifier)
    }

    pub fn new(loader: Box<dyn crate::modules::host::ModuleLoader>) -> Self {
        Self {
            modules: Vec::new(),
            loader,
            counter: 0,
        }
    }

    /// HostResolveImportedModule + ParseModule: returns a ModuleId.
    pub fn resolve_imported_module(
        &mut self,
        referrer: Option<ModuleId>,
        specifier: &str,
    ) -> Result<ModuleId, JsError> {
        // Cache: if a module with the same key already exists, reuse it.
        let referrer_key =
            referrer.and_then(|id| self.modules.get(id)?.as_ref().map(|s| s.key.as_str()));
        let source: HostModuleSource = self
            .loader
            .load(referrer_key, specifier)
            .map_err(|e| JsError::type_error(e.to_string()))?;
        // Find existing module by key.
        for (idx, slot) in self.modules.iter().enumerate() {
            if let Some(s) = slot
                && s.key == source.key
            {
                return Ok(idx);
            }
        }
        // Parse + digest.
        let parsed = parse_module(&source.source).map_err(|e| JsError::syntax(e.to_string()))?;
        let record = SourceTextModuleRecord::new(parsed);
        let id = self.modules.len();
        self.modules.push(Some(ModuleSlot {
            key: source.key,
            record,
            status: ModuleStatus::Unlinked,
            environment: HashMap::new(),
            dfs_index: None,
            dfs_ancestor_index: None,
            evaluation_error: None,
            has_tla: false,
            program_key: None,
        }));
        // Fix has_tla from record.
        if let Some(slot) = self.modules[id].as_mut() {
            slot.has_tla = slot.record.has_tla;
        }
        self.counter += 1;
        Ok(id)
    }

    /// Link entry: §16.2.1.16.1 Module.Link.
    pub fn link(&mut self, module_id: ModuleId) -> Result<(), JsError> {
        // InnerModuleLinking DFS.
        let mut stack: Vec<ModuleId> = Vec::new();
        self.inner_module_linking(module_id, &mut stack, 0)?;
        // Two-phase binding creation (cell identities are stable before any
        // import resolves through them, so cycles and SCC ordering cannot
        // alias two cells for one binding):
        //   phase 1 — create the own-binding cells of every linked module;
        //   phase 2 — resolve every import entry to the exported cell.
        for id in 0..self.modules.len() {
            let linked = self.modules[id].as_ref().is_some_and(|slot| {
                matches!(slot.status, ModuleStatus::Linked | ModuleStatus::Evaluated)
            });
            if linked {
                self.create_own_bindings(id)?;
            }
        }
        for id in 0..self.modules.len() {
            let linked = self.modules[id].as_ref().is_some_and(|slot| {
                matches!(slot.status, ModuleStatus::Linked | ModuleStatus::Evaluated)
            });
            if linked {
                self.create_import_bindings(id)?;
            }
        }
        Ok(())
    }

    fn inner_module_linking(
        &mut self,
        module_id: ModuleId,
        stack: &mut Vec<ModuleId>,
        mut index_counter: usize,
    ) -> Result<usize, JsError> {
        let slot = self
            .modules
            .get(module_id)
            .and_then(|s| s.as_ref())
            .ok_or_else(|| JsError::internal("module not found"))?;
        if slot.status == ModuleStatus::Linked || slot.status == ModuleStatus::Evaluated {
            return Ok(index_counter);
        }
        if slot.status == ModuleStatus::Linking {
            // Already on stack; do nothing.
            return Ok(index_counter);
        }
        // Set linking.
        if let Some(slot) = self.modules[module_id].as_mut() {
            slot.status = ModuleStatus::Linking;
            slot.dfs_index = Some(index_counter);
            slot.dfs_ancestor_index = Some(index_counter);
        }
        index_counter += 1;
        stack.push(module_id);

        // Resolve requested modules.
        let requested: Vec<String> = self.modules[module_id]
            .as_ref()
            .map(|s| {
                s.record
                    .requested_modules
                    .iter()
                    .map(|r| r.as_str().to_string())
                    .collect()
            })
            .unwrap_or_default();

        let mut imported_ids: Vec<ModuleId> = Vec::new();
        for spec in &requested {
            let dep_id = self.resolve_imported_module(Some(module_id), spec)?;
            imported_ids.push(dep_id);
            // Recurse.
            index_counter = self.inner_module_linking(dep_id, stack, index_counter)?;
            // Update ancestor index.
            let dep_anc = self.modules[dep_id]
                .as_ref()
                .and_then(|s| s.dfs_ancestor_index)
                .unwrap_or(0);
            if let Some(slot) = self.modules[module_id].as_mut() {
                let cur = slot.dfs_ancestor_index.unwrap_or(0);
                if dep_anc < cur {
                    slot.dfs_ancestor_index = Some(dep_anc);
                }
            }
        }

        // SCC close check.
        let slot = self.modules[module_id].as_ref().unwrap();
        if slot.dfs_ancestor_index == slot.dfs_index {
            // Close SCC: pop until module_id. Binding cells are created in
            // `link`'s two-phase pass after the whole DFS completes.
            while let Some(popped) = stack.pop() {
                if let Some(s) = self.modules[popped].as_mut() {
                    s.status = ModuleStatus::Linked;
                }
                if popped == module_id {
                    break;
                }
            }
        }
        Ok(index_counter)
    }

    /// CreateImportBinding: each import entry shares the target module's binding cell.
    fn create_own_bindings(&mut self, module_id: ModuleId) -> Result<(), JsError> {
        let (immutable, own_names) = {
            let slot = self.modules[module_id]
                .as_ref()
                .ok_or_else(|| JsError::internal("module"))?;
            (
                immutable_export_names(&slot.record),
                slot.record.local_exported_names(),
            )
        };
        for name in own_names {
            let mutable = !immutable.contains(&name);
            let cell: BindingCellRef = Rc::new(RefCell::new(crate::value::BindingCell {
                value: crate::value::Value::Undefined,
                initialized: false,
                mutable,
                lenient_immutable: false,
            }));
            crate::gc::register_cell(&cell);
            if let Some(slot) = self.modules[module_id].as_mut() {
                slot.environment.entry(name).or_insert(cell);
            }
        }
        Ok(())
    }

    fn create_import_bindings(&mut self, module_id: ModuleId) -> Result<(), JsError> {
        let slot = self.modules[module_id]
            .as_ref()
            .ok_or_else(|| JsError::internal("module"))?;
        let imports: Vec<(String, String, String)> = slot
            .record
            .import_entries
            .iter()
            .map(|e| {
                (
                    e.module_request.as_str().to_string(),
                    e.import_name.clone(),
                    e.local_name.clone(),
                )
            })
            .collect();
        let mut env: HashMap<String, BindingCellRef> = HashMap::new();
        for (req, import_name, local_name) in imports {
            if import_name == "*" {
                // Namespace imports are materialised by the VM; reserve a
                // placeholder cell that the VM fills with the namespace object.
                if !env.contains_key(&local_name) {
                    let cell: BindingCellRef = Rc::new(RefCell::new(crate::value::BindingCell {
                        value: crate::value::Value::Undefined,
                        initialized: false,
                        mutable: false,
                        lenient_immutable: false,
                    }));
                    crate::gc::register_cell(&cell);
                    env.insert(local_name, cell);
                }
                continue;
            }
            let dep_id = self.resolve_imported_module(Some(module_id), &req)?;
            let cell = self.resolve_export_cell(dep_id, &import_name)?;
            env.insert(local_name, cell);
        }
        if let Some(slot) = self.modules[module_id].as_mut() {
            // Merge with the own-binding cells created in phase 1.
            for (name, cell) in env {
                slot.environment.entry(name).or_insert(cell);
            }
        }
        Ok(())
    }

    /// ResolveExport across modules: returns the shared BindingCellRef for the export.
    pub fn resolve_export_cell(
        &mut self,
        module_id: ModuleId,
        export_name: &str,
    ) -> Result<BindingCellRef, JsError> {
        self.resolve_export_cell_inner(module_id, export_name, &mut Vec::new())
    }

    fn resolve_export_cell_inner(
        &mut self,
        module_id: ModuleId,
        export_name: &str,
        visited: &mut Vec<ModuleId>,
    ) -> Result<BindingCellRef, JsError> {
        if visited.contains(&module_id) {
            return Err(JsError::reference(format!(
                "export `{export_name}` not found"
            )));
        }
        visited.push(module_id);

        // Local export: map export_name -> local binding name -> env cell.
        let local_name_opt = {
            let slot = self.modules[module_id]
                .as_ref()
                .ok_or_else(|| JsError::internal("module"))?;
            crate::modules::record::resolve_export_local(&slot.record, export_name)
        };
        match local_name_opt {
            crate::modules::record::ResolvedBinding::Binding(local) => {
                if let Some(slot) = self.modules[module_id].as_ref()
                    && let Some(cell) = slot.environment.get(&local)
                {
                    return Ok(cell.clone());
                }
            }
            crate::modules::record::ResolvedBinding::Namespace => {
                return Err(JsError::unsupported(
                    "namespace export (import.meta-style) not implemented",
                ));
            }
            _ => {}
        }
        // Indirect export: export { x } from "mod" — resolve through the dep.
        let indirect = {
            let slot = self.modules[module_id]
                .as_ref()
                .ok_or_else(|| JsError::internal("module"))?;
            slot.record
                .indirect_export_entries
                .iter()
                .find(|e| e.export_name.as_deref() == Some(export_name))
                .and_then(|e| match (&e.module_request, &e.import_name) {
                    (Some(req), Some(import_name)) if import_name != "*" => {
                        Some((req.as_str().to_owned(), import_name.clone()))
                    }
                    _ => None,
                })
        };
        if let Some((req, import_name)) = indirect {
            let dep_id = self.resolve_imported_module(Some(module_id), &req)?;
            return self.resolve_export_cell_inner(dep_id, &import_name, visited);
        }
        // Star exports: walk the star dependencies once.
        let slot = self.modules[module_id]
            .as_ref()
            .ok_or_else(|| JsError::internal("module"))?;
        let star_specs: Vec<String> = slot
            .record
            .star_export_entries
            .iter()
            .filter_map(|e| e.module_request.as_ref().map(|r| r.as_str().to_string()))
            .collect();
        for spec in star_specs {
            if let Ok(dep_id) = self.resolve_imported_module(Some(module_id), &spec) {
                if let Ok(cell) = self.resolve_export_cell_inner(dep_id, export_name, visited) {
                    return Ok(cell);
                }
            }
        }
        Err(JsError::reference(format!(
            "export `{export_name}` not found"
        )))
    }

    /// Evaluate a module (synchronous, non-TLA path).
    pub fn evaluate(&mut self, module_id: ModuleId) -> Result<(), JsError> {
        // InnerModuleEvaluation DFS.
        self.inner_module_evaluation(module_id)?;
        Ok(())
    }

    fn inner_module_evaluation(&mut self, module_id: ModuleId) -> Result<(), JsError> {
        let slot = self.modules[module_id]
            .as_ref()
            .ok_or_else(|| JsError::internal("module"))?;
        if slot.status == ModuleStatus::Evaluated {
            return Ok(());
        }
        if slot.status == ModuleStatus::Evaluating {
            // Cycle: accessing an uninitialized binding throws ReferenceError (TDZ).
            return Ok(());
        }
        if let Some(slot) = self.modules[module_id].as_mut() {
            slot.status = ModuleStatus::Evaluating;
        }
        // Evaluate requested modules first.
        let requested: Vec<String> = self.modules[module_id]
            .as_ref()
            .map(|s| {
                s.record
                    .requested_modules
                    .iter()
                    .map(|r| r.as_str().to_string())
                    .collect()
            })
            .unwrap_or_default();
        for spec in &requested {
            if let Ok(dep_id) = self.resolve_imported_module(Some(module_id), spec) {
                self.inner_module_evaluation(dep_id)?;
            }
        }
        // Mark evaluated.
        if let Some(slot) = self.modules[module_id].as_mut() {
            slot.status = ModuleStatus::Evaluated;
        }
        Ok(())
    }

    pub fn link_error(msg: &str) -> ModuleLinkError {
        ModuleLinkError(msg.to_string())
    }
}

/// @trace REQ-BAOJS-008 exported bindings that are immutable per source
/// shape: `export const`, `export class`, and the synthetic `*default*`
/// binding of an anonymous default. `let`/`var`/function exports stay mutable.
fn immutable_export_names(record: &SourceTextModuleRecord) -> HashSet<String> {
    use crate::parser::{Decl, ExportDeclaration, LexicalDecl, ModuleItem, StmtListItem};
    let mut names = HashSet::new();
    for item in &record.code.body {
        let ModuleItem::Export(export) = item else {
            continue;
        };
        match export {
            ExportDeclaration::Declaration { item, .. } => {
                if let StmtListItem::Declaration(d) = item {
                    match d.as_ref() {
                        Decl::Lexical(LexicalDecl::Const(variables)) => {
                            for variable in variables {
                                collect_pattern_names_linker(&variable.binding, &mut names);
                            }
                        }
                        Decl::Class(c) => {
                            if let Some(name) = &c.name {
                                names.insert(name.name.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            ExportDeclaration::Default { value, .. } => {
                use crate::parser::DefaultExport;
                match value {
                    DefaultExport::Expression(_) => {
                        names.insert("*default*".to_owned());
                    }
                    DefaultExport::Class(c) => {
                        if c.name.is_none() {
                            names.insert("*default*".to_owned());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    names
}

fn collect_pattern_names_linker(binding: &crate::parser::Binding, out: &mut HashSet<String>) {
    match binding {
        crate::parser::Binding::Identifier(id) => {
            out.insert(id.name.clone());
        }
        crate::parser::Binding::Pattern(pattern) => collect_pattern_names_pattern(pattern, out),
        crate::parser::Binding::Member(_) => {}
    }
}
fn collect_pattern_names_pattern(pattern: &crate::parser::Pattern, out: &mut HashSet<String>) {
    match pattern {
        crate::parser::Pattern::Identifier(id) => {
            out.insert(id.name.clone());
        }
        crate::parser::Pattern::Array(elements) => {
            for element in elements.iter().flatten() {
                match element {
                    crate::parser::PatternElement::Single { binding, .. } => {
                        collect_pattern_names_linker(binding, out);
                    }
                    crate::parser::PatternElement::Rest(binding) => {
                        collect_pattern_names_linker(binding, out);
                    }
                    crate::parser::PatternElement::Elision => {}
                }
            }
        }
        crate::parser::Pattern::Object(properties) => {
            for property in properties {
                match property {
                    crate::parser::PatternProperty::Property { value, .. } => match value {
                        crate::parser::PatternElement::Single { binding, .. } => {
                            collect_pattern_names_linker(binding, out);
                        }
                        crate::parser::PatternElement::Rest(binding) => {
                            collect_pattern_names_linker(binding, out);
                        }
                        crate::parser::PatternElement::Elision => {}
                    },
                    crate::parser::PatternProperty::Rest(binding) => {
                        collect_pattern_names_linker(binding, out);
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub struct ModuleLinkError(pub String);

impl std::fmt::Display for ModuleLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Convenience: link then evaluate.
pub fn link(graph: &mut ModuleGraph, module_id: ModuleId) -> Result<(), JsError> {
    graph.link(module_id)
}

pub fn evaluate_module(graph: &mut ModuleGraph, module_id: ModuleId) -> Result<(), JsError> {
    graph.evaluate(module_id)
}
