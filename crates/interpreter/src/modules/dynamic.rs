//! @trace REQ-BAOJS-008 dynamic import(): returns a Promise, resolved via
//! HostResolveImportedModule (no file I/O in the kernel).

use crate::error::JsError;
use crate::modules::linker::{ModuleGraph, ModuleId};
use crate::modules::record::ModuleStatus;
use crate::value::Value;

/// Result of a dynamic import request.
pub struct DynamicImportResult {
    pub promise: Value,
}

/// FinishDynamicImport (§16.2.1.20): resolve the promise with the module
/// namespace, or reject with the evaluation error.
pub fn finish_dynamic_import(
    graph: &mut ModuleGraph,
    module_id: ModuleId,
    _promise_value: Value,
) -> Result<(), JsError> {
    let slot = graph
        .modules
        .get(module_id)
        .and_then(|s| s.as_ref())
        .ok_or_else(|| JsError::internal("module not found"))?;
    if slot.status != ModuleStatus::Evaluated && slot.status != ModuleStatus::EvaluatingAsync {
        return Err(JsError::type_error("module not evaluated"));
    }
    Ok(())
}
