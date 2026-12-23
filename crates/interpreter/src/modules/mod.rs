//! @trace REQ-BAOJS-008 ECMAScript Modules — linker/evaluator/host loader.
//!
//! Pure data structures for the Source Text Module Record live in `record.rs`.
//! Linking, evaluation, dynamic import and top-level await live in the sibling
//! modules below.

mod record;

#[cfg(test)]
mod record_tests;

#[cfg(test)]
mod tests;

pub mod dynamic;
pub mod evaluator;
pub mod host;
pub mod linker;

pub use dynamic::DynamicImportResult;
pub use evaluator::{EvalResult, evaluate_module, evaluation_order};
pub use host::{
    FileSystemModuleLoader, HostModuleSource, MemoryModuleLoader, ModuleLoader, NoLoader,
};
pub use linker::{ModuleGraph, ModuleId, ModuleLinkError, ModuleSlot, link};
pub use record::{
    ExportEntry, ImportEntry, ModuleDigest, ModuleRequest, ModuleStatus, ResolvedBinding,
    SourceTextModuleRecord, StarExportEntry, digest_module, resolve_export_local,
};
