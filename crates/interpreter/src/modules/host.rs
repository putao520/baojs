//! @trace REQ-BAOJS-008 host-side module loading implementations.
//!
//! Core path calls only `HostHooks::host_resolve_imported_module`; these
//! implementations are available to embedders but never invoked by the kernel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::JsError;
use crate::vm::HostHooks;

/// Source returned by a resolver: canonical key + module text.
#[derive(Clone, Debug)]
pub struct HostModuleSource {
    /// Canonical UTF-8 key used to deduplicate modules in the graph.
    pub key: String,
    pub source: String,
}

/// Loader trait implemented by embedders.
pub trait ModuleLoader {
    fn load(
        &mut self,
        referrer: Option<&str>,
        specifier: &str,
    ) -> Result<HostModuleSource, JsError>;
}

/// In-memory module table: canonical key -> source.
pub struct MemoryModuleLoader {
    table: HashMap<String, String>,
}

impl MemoryModuleLoader {
    pub fn new() -> Self {
        Self {
            table: HashMap::new(),
        }
    }

    /// Inserts a module under its canonical key. Callers must pass the same
    /// key they expect resolution to produce; this loader does not normalise
    /// specifiers on lookup.
    pub fn insert(&mut self, key: String, source: String) {
        self.table.insert(key, source);
    }
}

impl ModuleLoader for MemoryModuleLoader {
    fn load(
        &mut self,
        _referrer: Option<&str>,
        specifier: &str,
    ) -> Result<HostModuleSource, JsError> {
        if let Some(source) = self.table.get(specifier).cloned() {
            Ok(HostModuleSource {
                key: specifier.to_string(),
                source,
            })
        } else {
            Err(JsError::type_error(format!(
                "module `{specifier}` not found in memory table"
            )))
        }
    }
}

/// Filesystem loader: resolves specifiers relative to a root directory and
/// enforces that the resolved path stays within that root.
pub struct FileSystemModuleLoader {
    pub root: PathBuf,
}

impl FileSystemModuleLoader {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Resolves a specifier against an optional referrer, canonicalises the
    /// result and verifies it lives under `self.root`. Relative specifiers
    /// (starting with `./` or `../`) resolve against the referrer's parent
    /// directory when present, otherwise against `self.root`. Bare specifiers
    /// resolve directly against `self.root`.
    fn resolve_specifier(
        &self,
        referrer: Option<&str>,
        specifier: &str,
    ) -> Result<PathBuf, JsError> {
        let base = if specifier.starts_with("./") || specifier.starts_with("../") {
            match referrer {
                Some(ref_key) => {
                    let ref_path = Path::new(ref_key);
                    ref_path
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| self.root.clone())
                }
                None => self.root.clone(),
            }
        } else {
            self.root.clone()
        };
        let candidate = base.join(specifier.trim_start_matches("./"));
        let canonical = candidate.canonicalize().map_err(|_| {
            JsError::type_error(format!("module file not found: {}", candidate.display()))
        })?;
        let root_canonical = self
            .root
            .canonicalize()
            .map_err(|_| JsError::internal("module loader root is not accessible"))?;
        if !canonical.starts_with(&root_canonical) {
            return Err(JsError::type_error(format!(
                "module `{specifier}` escapes the loader root boundary"
            )));
        }
        Ok(canonical)
    }
}

impl ModuleLoader for FileSystemModuleLoader {
    fn load(
        &mut self,
        referrer: Option<&str>,
        specifier: &str,
    ) -> Result<HostModuleSource, JsError> {
        let path = self.resolve_specifier(referrer, specifier)?;
        let source = std::fs::read_to_string(&path).map_err(|_| {
            JsError::type_error(format!("module file not found: {}", path.display()))
        })?;
        // Use the canonical UTF-8 path as the deduplication key; lossy
        // conversion would conflate distinct modules whose paths differ only
        // in non-UTF-8 segments.
        let key = path
            .to_str()
            .ok_or_else(|| {
                JsError::type_error(format!(
                    "module path is not valid UTF-8: {}",
                    path.display()
                ))
            })?
            .to_string();
        Ok(HostModuleSource { key, source })
    }
}

/// HostHooks adapter: holds a loader and delegates resolution.
pub struct LoaderHost<H: HostHooks> {
    pub inner: H,
    pub loader: Box<dyn ModuleLoader>,
}

impl<H: HostHooks> HostHooks for LoaderHost<H> {
    fn console_log(&mut self, line: &str) {
        self.inner.console_log(line);
    }
    fn print(&mut self, line: &str) {
        self.inner.print(line);
    }
    fn host_resolve_imported_module(
        &mut self,
        referrer: Option<&str>,
        specifier: &str,
    ) -> Result<HostModuleSource, JsError> {
        self.loader.load(referrer, specifier)
    }
}

/// A loader that always fails: used as a placeholder for detached graphs.
pub struct NoLoader;
impl ModuleLoader for NoLoader {
    fn load(
        &mut self,
        _referrer: Option<&str>,
        specifier: &str,
    ) -> Result<HostModuleSource, JsError> {
        Err(JsError::type_error(format!(
            "no module loader installed for `{specifier}`"
        )))
    }
}
