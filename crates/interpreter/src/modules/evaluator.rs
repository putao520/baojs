//! @trace REQ-BAOJS-008 InnerModuleEvaluation (ES2022 16.2.1.5.3) and
//! top-level await scheduling.
//!
//! The evaluator walks the module graph, evaluating dependencies first and
//! establishing the per-module environment. Synchronous modules complete
//! their bodies inline; a module whose `[[HasTLA]]` is set parks the async
//! evaluation as a promise that the VM settles through the module job queue.

use crate::error::JsError;
use crate::modules::linker::{ModuleGraph, ModuleId};

/// Result of a graph-level (non-executing) walk: whether any reachable module
/// has top-level await. The VM's `evaluate_module_graph` is the only execution
/// entry; this helper only reports the TLA flag.
pub struct EvalResult {
    pub has_tla: bool,
}

impl EvalResult {
    pub fn sync() -> Self {
        Self { has_tla: false }
    }
    pub fn async_() -> Self {
        Self { has_tla: true }
    }
}

/// Returns the dependency-first evaluation order of modules reachable from
/// `entry` that have not yet been evaluated, without executing their bodies.
pub fn evaluation_order(
    graph: &mut ModuleGraph,
    entry: ModuleId,
) -> Result<Vec<ModuleId>, JsError> {
    use std::collections::HashSet;
    let mut order = Vec::new();
    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    fn dfs(
        graph: &mut ModuleGraph,
        id: ModuleId,
        visiting: &mut HashSet<ModuleId>,
        visited: &mut HashSet<ModuleId>,
        order: &mut Vec<ModuleId>,
    ) -> Result<(), JsError> {
        if visited.contains(&id) {
            return Ok(());
        }
        if visiting.contains(&id) {
            return Ok(());
        }
        visiting.insert(id);
        let requested: Vec<String> = graph
            .modules
            .get(id)
            .and_then(|s| s.as_ref())
            .map(|s| {
                s.record
                    .requested_modules
                    .iter()
                    .map(|r| r.as_str().to_string())
                    .collect()
            })
            .unwrap_or_default();
        for spec in &requested {
            let dep_id = graph.resolve_imported_module(Some(id), spec)?;
            dfs(graph, dep_id, visiting, visited, order)?;
        }
        visiting.remove(&id);
        visited.insert(id);
        order.push(id);
        Ok(())
    }
    dfs(graph, entry, &mut visiting, &mut visited, &mut order)?;
    Ok(order)
}

/// Graph-walking half. Reports the TLA flag across the reachable modules. The
/// module bodies are executed by `Vm::evaluate_module_graph`.
pub fn evaluate_module(
    graph: &mut ModuleGraph,
    module_id: ModuleId,
) -> Result<EvalResult, JsError> {
    let has_tla = evaluation_order(graph, module_id)?.iter().any(|id| {
        graph
            .modules
            .get(*id)
            .and_then(|s| s.as_ref())
            .map(|s| s.has_tla)
            .unwrap_or(false)
    });
    Ok(if has_tla {
        EvalResult::async_()
    } else {
        EvalResult::sync()
    })
}
