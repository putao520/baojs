//! P1 compiler and register interpreter. No AST is evaluated at runtime.
//! @trace REQ-PURE-013

mod builtins;
mod compiler;
mod error;
pub mod gc; // @trace REQ-PURE-015
pub mod intl; // @trace REQ-PURE-015 @trace REQ-BAOJS-007
pub mod modules;
mod number;
mod object;
mod parser;
pub mod regexp; // @trace REQ-BAOJS-020 @trace REQ-BAOJS-004
pub mod shape; // @trace REQ-BAOJS-042 shape (hidden class) model for JIT inline caches
mod string;
mod value;
mod vm;

#[cfg(feature = "jit")]
pub mod jit; // @trace REQ-BAOJS-011 Tier-1 JIT backend (feature-gated).

pub use compiler::{compile, compile_module, parse};
pub use error::{ErrorKind as RuntimeErrorKind, JsError, UnsupportedReason};
pub use object::{JsObject, ObjectKind, ObjectRef, PropertyKey};
pub use string::JsString;
pub use value::{
    BindingCell, BindingCellRef, FunctionKind, FunctionRef, JsFunction, NativeFunction, Value,
    WeakObjectRef,
};
pub use vm::{HostHooks, NullHost, StdoutHost, Vm};

use std::cell::RefCell;
use std::rc::Rc;

use crate::modules::{HostModuleSource, MemoryModuleLoader, ModuleGraph, ModuleId, ModuleLoader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Parse,
    Unsupported,
    Reference,
    Type,
    Range,
    Test262,
    Internal,
    Thrown,
}

impl ErrorKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Parse => "SyntaxError",
            Self::Unsupported => "Unsupported",
            Self::Reference => "ReferenceError",
            Self::Type => "TypeError",
            Self::Range => "RangeError",
            Self::Test262 => "Test262Error",
            Self::Internal => "InternalError",
            Self::Thrown => "Thrown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    pub unsupported: Option<UnsupportedReason>,
}
impl Error {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            unsupported: None,
        }
    }
    pub(crate) fn unsupported(reason: UnsupportedReason, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Unsupported,
            message: message.into(),
            unsupported: Some(reason),
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}
impl std::error::Error for Error {}

/// Parse, lower, then execute a script in a fresh VM.
fn map_runtime(error: JsError) -> Error {
    let kind = match error.kind {
        RuntimeErrorKind::SyntaxError => ErrorKind::Parse,
        RuntimeErrorKind::TypeError => ErrorKind::Type,
        RuntimeErrorKind::ReferenceError => ErrorKind::Reference,
        RuntimeErrorKind::RangeError => ErrorKind::Range,
        RuntimeErrorKind::Test262Error => ErrorKind::Test262,
        RuntimeErrorKind::InternalError => ErrorKind::Internal,
        RuntimeErrorKind::Unsupported => ErrorKind::Unsupported,
        RuntimeErrorKind::Throw => ErrorKind::Thrown,
    };
    let unsupported = if kind == ErrorKind::Unsupported {
        Some(
            error
                .unsupported
                .unwrap_or(UnsupportedReason::EngineSurface),
        )
    } else {
        None
    };
    Error {
        kind,
        message: error.to_string(),
        unsupported,
    }
}

pub fn execute(source: &str) -> Result<Value, Error> {
    execute_with_host(source, Box::new(StdoutHost))
}

/// Execute with a caller-provided host. The test262 carrier uses `NullHost` so
/// `console.log` does not corrupt its JSONL result stream.
pub fn execute_with_host(source: &str, host: Box<dyn HostHooks>) -> Result<Value, Error> {
    let program = compile(source)?;
    let mut vm = Vm::with_host(program, host);
    vm.run().map_err(map_runtime)
}

pub fn execute_quiet(source: &str) -> Result<Value, Error> {
    execute_with_host(source, Box::new(NullHost))
}

/// In-process module host: a `ModuleGraph` over an in-memory module table,
/// driven against a `Vm` without any file I/O. The engine kernel only knows
/// the `HostResolveImportedModule` callback (`ModuleLoader`); this type is the
/// host implementation that supplies modules from memory. File-system loading
/// is a different host implementation (`modules::FileSystemModuleLoader`).
///
/// Modules are registered by verbatim specifier, linked and evaluated, and
/// dynamic `import()` can be driven from the host. The host owns its graph
/// across calls; it is lent to the VM only during evaluation and during a
/// host-driven dynamic import, then reclaimed, so module identity and
/// evaluation state (including top-level await) persist.
///
/// @trace REQ-BAOJS-008 (PRD-DEC-BAOJS-016).
pub struct InProcessModuleHost {
    graph: ModuleGraph,
    table: Rc<RefCell<MemoryModuleLoader>>,
}

/// Loader adapter: `MemoryModuleLoader` owns its table privately and its
/// `insert` is an inherent method, so once `ModuleGraph` takes the boxed
/// loader the host could no longer register modules. This adapter keeps the
/// table shared (through `Rc<RefCell<..>>`) while delegating every lookup to
/// the existing `MemoryModuleLoader` implementation, so resolution semantics
/// stay identical (verbatim specifier match, no normalisation). No new
/// dependencies and no file I/O.
struct SharedMemoryLoader {
    table: Rc<RefCell<MemoryModuleLoader>>,
}

impl ModuleLoader for SharedMemoryLoader {
    fn load(
        &mut self,
        referrer: Option<&str>,
        specifier: &str,
    ) -> Result<HostModuleSource, JsError> {
        self.table.borrow_mut().load(referrer, specifier)
    }
}

impl InProcessModuleHost {
    /// Creates an empty host with no modules registered.
    pub fn new() -> Self {
        let table = Rc::new(RefCell::new(MemoryModuleLoader::new()));
        let graph = ModuleGraph::new(Box::new(SharedMemoryLoader {
            table: Rc::clone(&table),
        }));
        Self { graph, table }
    }

    /// Registers `source` under `specifier` and returns the module id.
    ///
    /// The specifier is used verbatim as the canonical key (the in-memory
    /// loader does not normalise), matching `MemoryModuleLoader::insert`.
    /// Registration is idempotent: a repeated call with the same source
    /// returns the existing module id; with conflicting sources it fails
    /// instead of silently keeping whichever record reached the graph first.
    pub fn add_module(&mut self, specifier: &str, source: &str) -> Result<ModuleId, Error> {
        // The graph caches modules by key on first resolution, so a
        // conflicting re-registration must be reported rather than overwriting
        // the loader entry the cached record was parsed from.
        let existing = self
            .table
            .borrow_mut()
            .load(None, specifier)
            .ok()
            .map(|loaded| loaded.source);
        match existing {
            Some(existing) if existing != source => {
                return Err(map_runtime(JsError::type_error(format!(
                    "module `{specifier}` is already registered with a different source"
                ))));
            }
            Some(_) => {}
            None => {
                // Validate before registering: `MemoryModuleLoader` has no
                // removal API, so a source that fails to parse would otherwise
                // stay in the table and block a corrected re-registration with
                // the "different source" conflict above. Parsing here uses the
                // same `parser::parse_module` the linker runs, and the error
                // still travels through `map_runtime` only.
                if let Err(error) = crate::parser::parse_module(source) {
                    return Err(map_runtime(JsError::syntax(error.to_string())));
                }
                self.table
                    .borrow_mut()
                    .insert(specifier.to_owned(), source.to_owned());
            }
        }
        self.graph
            .resolve_imported_module(None, specifier)
            .map_err(map_runtime)
    }

    /// Links and evaluates the module graph reachable from `entry` on `vm`,
    /// running module bodies in dependency order and draining the microtask
    /// queue. Returns `Undefined` for a fully synchronous graph, otherwise the
    /// aggregate promise that settles once every top-level await completes.
    pub fn evaluate(&mut self, vm: &mut Vm, entry: ModuleId) -> Result<Value, Error> {
        vm.evaluate_module_graph(&mut self.graph, entry)
            .map_err(map_runtime)
    }

    /// Host-driven `import(specifier)`: installs this host's graph on `vm`
    /// (restoring any graph the embedder had previously installed), runs the
    /// VM's dynamic-import path through it, reclaims the graph, and returns
    /// the promise settled with the namespace object (or rejected with the
    /// resolution/evaluation error).
    pub fn dynamic_import(&mut self, vm: &mut Vm, specifier: &str) -> Result<Value, Error> {
        let previous = vm.take_module_graph();
        let lent = std::mem::replace(&mut self.graph, ModuleGraph::detached());
        vm.install_module_graph(lent);
        let outcome = vm.dynamic_import(Value::String(JsString::from_str(specifier)));
        self.graph = vm
            .take_module_graph()
            .expect("the module graph lent to the VM must still be installed");
        if let Some(previous) = previous {
            vm.install_module_graph(previous);
        }
        outcome.map_err(map_runtime)
    }
}

impl Default for InProcessModuleHost {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
enum RealmHost {
    Null,
    Test262,
}

struct Test262Host;

impl HostHooks for Test262Host {
    fn console_log(&mut self, line: &str) {
        eprintln!("{line}");
    }
    fn print(&mut self, line: &str) {
        eprintln!("{line}");
    }
}

/// Honest, evidence-style report of the test262 `$262` host face. The two lists
/// are configuration facts (which official members this build really
/// implements and which are genuinely missing); `ready` is the structural
/// verdict: `missing` is empty *and* the installed `$262` object verifies
/// (print host function, `$262` carrier of kind `HostApi`, `global` weak
/// handle, realm back-reference and every implemented member present).
/// A missing member is reported as missing — it is never represented by an
/// always-throwing placeholder. @trace REQ-PURE-015
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFaceStatus {
    pub implemented: Vec<&'static str>,
    pub missing: Vec<&'static str>,
    pub ready: bool,
}

/// A realm that keeps its global object between scripts. `Realm::new` is the
/// ordinary host surface. `Realm::new_test262` opts into the test262 host
/// initialization (`print`/`$262`). Official execution is not gated up front:
/// `host_face_status` reports the implemented/missing member sets as evidence,
/// and each official case exercises the members it needs for real.
pub struct Realm {
    globals: object::ObjectRef,
    host: RealmHost,
}

impl Default for Realm {
    fn default() -> Self {
        Self::new()
    }
}

impl Realm {
    pub fn new() -> Self {
        Self {
            globals: builtins::install(),
            host: RealmHost::Null,
        }
    }

    /// Creates the test262 carrier realm. The `print`/`$262` host surface is
    /// installed here, not in the ordinary `execute`/`Realm::new` path.
    pub fn new_test262() -> Self {
        let globals = builtins::install();
        builtins::install_test262(&globals);
        Self {
            globals,
            host: RealmHost::Test262,
        }
    }

    /// Reports the test262 host face as evidence: the members this build
    /// really implements, the official members that are genuinely missing, and
    /// a structural `ready` verdict (missing empty + the installed `$262`
    /// object verifies). The harness records both lists in its summary and
    /// no longer blocks official execution on them; every case exposes a
    /// missing member through its own real evaluation (`undefined` reads,
    /// real `undefined is not a function` TypeErrors). @trace REQ-PURE-015
    pub fn host_face_status(&self) -> HostFaceStatus {
        let implemented = builtins::TEST262_HOST_APIS_IMPLEMENTED.to_vec();
        let missing = builtins::TEST262_HOST_APIS_MISSING.to_vec();
        let ready = missing.is_empty() && self.host_face_is_intact(&implemented);
        HostFaceStatus {
            implemented,
            missing,
            ready,
        }
    }

    /// Structural verification of the installed host face. Any deviation is an
    /// engine invariant break and makes `ready` false; the list contents stay
    /// the configuration facts so the report never hides what is missing.
    /// @trace REQ-PURE-015
    fn host_face_is_intact(&self, implemented: &[&'static str]) -> bool {
        let global = self.globals.borrow();
        let print_key = PropertyKey::from_str("print");
        let print_ok = matches!(global.get(&print_key), Some(Value::Function(_)))
            && global.attributes.get(&print_key).is_some_and(|attributes| {
                attributes.writable && attributes.configurable && !attributes.enumerable
            });
        if !print_ok {
            return false;
        }
        let host_key = PropertyKey::from_str("$262");
        let host = match global.get(&host_key) {
            Some(Value::Object(host)) => host,
            _ => return false,
        };
        if !global.attributes.get(&host_key).is_some_and(|attributes| {
            attributes.writable && attributes.configurable && !attributes.enumerable
        }) {
            return false;
        }
        let host = host.borrow();
        if !matches!(host.kind, ObjectKind::HostApi) {
            return false;
        }
        let global_key = PropertyKey::from_str("global");
        if !matches!(host.get(&global_key), Some(Value::WeakObject(_)))
            || !host
                .attributes
                .get(&global_key)
                .is_some_and(|attributes| attributes.writable)
        {
            return false;
        }
        if host.realm_global.is_none() {
            return false;
        }
        implemented
            .iter()
            .all(|name| host.properties.contains_key(&PropertyKey::from_str(name)))
    }

    pub fn run(&mut self, source: &str) -> Result<Value, Error> {
        let program = compile(source)?;
        self.run_program(program)
    }

    pub fn run_program(
        &mut self,
        program: std::rc::Rc<baojs_bytecode::Program>,
    ) -> Result<Value, Error> {
        let mut vm = match self.host {
            RealmHost::Null => Vm::with_globals(program, self.globals.clone()),
            RealmHost::Test262 => {
                Vm::with_globals_and_host(program, self.globals.clone(), Box::new(Test262Host))
            }
        };
        vm.run().map_err(map_runtime)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{Error, ErrorKind, HostHooks, Realm, execute_with_host};

    struct Recording(Rc<RefCell<Vec<String>>>);

    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, Error> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        execute_with_host(source, Box::new(Recording(lines.clone())))?;
        let captured = lines.borrow().clone();
        Ok(captured)
    }

    fn expect(source: &str, expected: &[&str]) {
        match run(source) {
            Ok(lines) => {
                let expected: Vec<String> =
                    expected.iter().map(|line| (*line).to_owned()).collect();
                assert_eq!(lines, expected);
            }
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    fn fails(source: &str, kind: ErrorKind) {
        match run(source) {
            Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind, "{error}"),
        }
    }

    #[test]
    fn arithmetic_and_console_observation() {
        expect("console.log(1 + 2 * 3);", &["7"]);
        expect("var x = 1; x += 2; console.log(x);", &["3"]);
        expect("console.log(5 % 2);", &["1"]);
        expect("console.log(1 << 3);", &["8"]);
        expect("console.log(\"a\" + \"b\");", &["ab"]);
    }

    #[test]
    fn functions_and_control_flow() {
        expect(
            "function add(a, b) { return a + b; } console.log(add(2, 3));",
            &["5"],
        );
        expect(
            "var i = 0; var s = 0; while (i < 10) { s = s + i; i = i + 1; } console.log(s);",
            &["45"],
        );
        expect(
            "var i = 0; for (i = 0; i < 3; i = i + 1) { } console.log(i);",
            &["3"],
        );
    }

    #[test]
    fn arrays_objects_and_strings() {
        expect(
            "var a = [1, 2]; a[1] = 3; console.log(a.length); console.log(a[0]);",
            &["2", "1"],
        );
        expect("var o = { x: 2 }; o.x = o.x + 1; console.log(o.x);", &["3"]);
        expect("console.log(\"abc\".length);", &["3"]);
    }

    #[test]
    fn lexical_bindings_are_reinitialized_on_block_reentry() {
        // A block's `let`/`const` bindings are created anew every time the
        // block is actually entered, including loop iterations, `continue`
        // re-entry and a `for`/`switch` statement that is itself re-executed.
        expect(
            "var i = 0; var s = 0; while (i < 2) { let x = i; s = s + x; i = i + 1; } console.log(s);",
            &["1"],
        );
        expect(
            "var i = 0; var s = 0; do { const x = i + 10; s = s + x; i = i + 1; } while (i < 2); console.log(s);",
            &["21"],
        );
        expect(
            "var s = 0; for (let i = 0; i < 2; i = i + 1) { let x = i + 1; s = s + x; } console.log(s);",
            &["3"],
        );
        expect(
            "var i = 0; var s = 0; while (i < 3) { i = i + 1; if (i === 2) { continue; } let x = i; s = s + x; } console.log(s);",
            &["4"],
        );
        expect(
            "var i = 0; var s = 0; while (i < 2) { let x = i; var j = 0; while (j < 2) { let y = i + j; s = s + y; j = j + 1; } i = i + 1; } console.log(s);",
            &["4"],
        );
        // The inner `for` statement is executed twice; its header binding must
        // be fresh on each execution, while its body block is fresh per iteration.
        expect(
            "var i = 0; var s = 0; while (i < 2) { for (let x = 0; x < 2; x = x + 1) { s = s + x; } i = i + 1; } console.log(s);",
            &["2"],
        );
        // The switch CaseBlock environment is re-created on each evaluation.
        expect(
            "var i = 0; var s = 0; while (i < 2) { switch (i) { case 0: let x = 1; s = s + x; break; case 1: let y = 2; s = s + y; break; } i = i + 1; } console.log(s);",
            &["3"],
        );
        // The discriminant is evaluated outside the CaseBlock lexical scope,
        // so it must read the outer `x`, not the case-level `let x`.
        expect(
            "var x = 2; switch (x) { case 2: let x = 9; console.log(x); break; }",
            &["9"],
        );
    }

    #[test]
    fn lexical_reset_keeps_tdz_and_const_read_only() {
        // A reset must produce an uninitialized binding, not an initialized
        // `undefined`: reading before this entry's initializer stays a TDZ error.
        fails(
            "while (true) { console.log(x); let x = 1; break; }",
            ErrorKind::Reference,
        );
        // Case expressions run inside the CaseBlock environment, so a lexical
        // binding declared later in a case body is still in the TDZ.
        fails(
            "switch (0) { case x: let x = 1; break; }",
            ErrorKind::Reference,
        );
        // Re-entering the block must not weaken `const`.
        fails(
            "while (true) { const x = 1; x = 2; break; }",
            ErrorKind::Type,
        );
    }

    #[test]
    fn const_and_tdz_errors() {
        fails("const x = 1; x = 2;", ErrorKind::Type);
        fails("x; let x = 1;", ErrorKind::Reference);
    }

    #[test]
    fn strict_undeclared_assignment() {
        fails("\"use strict\"; y = 1;", ErrorKind::Reference);
    }

    #[test]
    fn globals_are_visible_to_functions_without_capture() {
        expect(
            "var x = 1; function f() { return x; } console.log(f());",
            &["1"],
        );
    }

    // @trace REQ-PURE-015 closure capture flipped from the P1 Unsupported
    // boundary to a real implementation (same source, now executed).
    #[test]
    fn closures_capture_outer_bindings() {
        expect(
            "let x = 1; function f() { return x; } console.log(f());",
            &["1"],
        );
    }

    #[test]
    fn compound_assignment_reads_before_rhs() {
        expect("var x = 1; x += (x = 5); console.log(x);", &["6"]);
        expect(
            "var o = { x: 1 }; o.x += (o.x = 5); console.log(o.x);",
            &["6"],
        );
        fails("x += (x = 1); let x = 0;", ErrorKind::Reference);
    }

    #[test]
    fn function_expressions_and_self_recursion() {
        expect(
            "var f = function(x) { return x + 1; }; console.log(f(2));",
            &["3"],
        );
        expect(
            "var f = function g(n) { if (n < 2) { return n; } return g(n - 1) + g(n - 2); }; console.log(f(6));",
            &["8"],
        );
        // @trace REQ-PURE-015 the arguments object is now real.
        expect(
            "function f() { return arguments.length; } console.log(f());",
            &["0"],
        );
    }

    // @trace REQ-PURE-015 an in-bounds array hole is an absent own property,
    // so its read follows the ordinary [[Prototype]] chain: `undefined`
    // without an inherited index, and the inherited value when one exists.
    #[test]
    fn strings_math_and_array_holes() {
        expect(
            "console.log(\"abc\"[0]); console.log(Math.abs(-3));",
            &["a", "3"],
        );
        expect("console.log([1, , 3][1]);", &["undefined"]);
        expect(
            "Array.prototype[1] = 42; var v = [1, , 3][1]; Array.prototype[1] = undefined; console.log(v);",
            &["42"],
        );
    }

    /// Runs `source` in a fresh test262 realm (`print`/`$262` installed) and
    /// records the `console.log` output. Only the host-face tests use this;
    /// the plain `run` helper stays on the ordinary realm so the existing
    /// suite keeps measuring the non-test262 surface.
    /// @trace REQ-PURE-015
    fn run_test262(source: &str) -> Result<Vec<String>, Error> {
        let globals = super::builtins::install();
        super::builtins::install_test262(&globals);
        let program = super::compile(source)?;
        let lines = Rc::new(RefCell::new(Vec::new()));
        let mut vm =
            super::Vm::with_globals_and_host(program, globals, Box::new(Recording(lines.clone())));
        vm.run().map_err(super::map_runtime)?;
        let captured = lines.borrow().clone();
        Ok(captured)
    }

    fn expect_test262(source: &str, expected: &[&str]) {
        match run_test262(source) {
            Ok(lines) => {
                let expected: Vec<String> =
                    expected.iter().map(|line| (*line).to_owned()).collect();
                assert_eq!(lines, expected);
            }
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    fn fails_test262(source: &str, kind: ErrorKind) {
        match run_test262(source) {
            Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind, "{error}"),
        }
    }

    // @trace REQ-PURE-015 the host face reports implemented and missing
    // members as evidence instead of a single all-or-nothing gate.
    #[test]
    fn test262_host_face_reports_implemented_and_missing() {
        let realm = Realm::new_test262();
        let status = realm.host_face_status();
        assert_eq!(status.implemented, vec!["createRealm", "evalScript", "gc"]);
        assert_eq!(
            status.missing,
            vec!["detachArrayBuffer", "AbstractModuleSource", "agent"]
        );
        assert!(
            !status.ready,
            "three required members are genuinely missing in P2"
        );
    }

    // @trace REQ-PURE-015 $262.createRealm builds an isolated realm whose
    // $262 carries its own evalScript; writes there never leak into the
    // creating realm.
    #[test]
    fn test262_create_realm_eval_script_roundtrip() {
        expect_test262(
            "var r = $262.createRealm(); r.evalScript(\"var y = 42;\"); console.log(r.global.y);",
            &["42"],
        );
        expect_test262(
            "var r = $262.createRealm(); r.evalScript(\"var y = 42;\"); console.log(typeof y);",
            &["undefined"],
        );
    }

    // @trace REQ-PURE-015 $262.evalScript on the current realm compiles and
    // executes against the current global object (official completion value
    // semantics).
    #[test]
    fn test262_eval_script_current_realm() {
        expect_test262("$262.evalScript(\"var z = 7;\"); console.log(z);", &["7"]);
    }

    // @trace REQ-PURE-015 evalScript returns program throws as throw
    // completions and surfaces parse errors as catchable SyntaxErrors.
    #[test]
    fn test262_eval_script_error_propagation() {
        expect_test262(
            "try { $262.evalScript(\"throw 3;\"); } catch (e) { console.log(e); }",
            &["3"],
        );
        fails_test262("$262.evalScript(\"var ;\");", ErrorKind::Parse);
        expect_test262(
            "try { $262.evalScript(\"var ;\"); } catch (e) { console.log(e instanceof SyntaxError); }",
            &["true"],
        );
    }

    // @trace REQ-PURE-015 official gc contract: the member exists and runs a
    // real collection now that the capability is present (INTERPRETING.md).
    #[test]
    fn test262_gc_capability_absent_throws() {
        expect_test262("$262.gc();", &[]);
    }

    // @trace REQ-PURE-015 the three missing members are genuinely absent:
    // reads yield undefined (typeof "undefined") instead of an engine error,
    // and a call raises the ordinary `undefined is not a function` TypeError.
    #[test]
    fn test262_missing_members_are_absent() {
        expect_test262(
            "console.log(typeof $262.detachArrayBuffer); console.log(typeof $262.AbstractModuleSource); console.log(typeof $262.agent);",
            &["undefined", "undefined", "undefined"],
        );
        fails_test262("$262.detachArrayBuffer();", ErrorKind::Type);
    }

    #[test]
    fn realm_keeps_global_functions_and_vars_across_scripts() {
        let mut realm = Realm::new();
        // The ordinary realm must not gain test262 host globals; its host face
        // is structurally absent even though the build implements three
        // official members.
        assert!(!realm.host_face_status().ready);
        realm
            .run("var base = 4; function add(x, y) { return x + y + base; }")
            .expect("first script should compile and execute");
        realm
            .run("var result = add(2, 3);")
            .expect("second script should call the first script's function");
        let value = realm
            .globals
            .borrow()
            .get(&super::PropertyKey::from_str("result"))
            .expect("result global must be present");
        assert_eq!(value.debug_string(), "9");
    }

    // @trace REQ-PURE-015 prototypes, new, instanceof.
    #[test]
    fn object_model_prototypes_new_and_instanceof() {
        expect(
            "function C(x) { this.x = x; } C.prototype.get = function() { return this.x; }; var c = new C(3); console.log(c.get()); console.log(c instanceof C); console.log(c instanceof Object); function A() {} function B() {} console.log(new A() instanceof B);",
            &["3", "true", "true", "false"],
        );
        expect(
            "function A() { return { z: 5 }; } console.log(new A().z); function B() { this.k = 1; return 7; } console.log(new B().k);",
            &["5", "1"],
        );
        fails("var x = 1; new x;", ErrorKind::Type);
    }

    // @trace REQ-PURE-015 this binding and globalThis.
    #[test]
    fn object_model_this_binding() {
        expect(
            "var o = { v: 2, get: function() { return this.v; } }; console.log(o.get());",
            &["2"],
        );
        expect(
            "var f = function() { return typeof this; }; console.log(f() === \"object\" ? \"global\" : f());",
            &["global"],
        );
        expect(
            "function f() { \"use strict\"; return typeof this; } console.log(f() === \"undefined\" ? \"undef\" : f());",
            &["undef"],
        );
        expect(
            "console.log(globalThis.Infinity === Infinity ? \"yes\" : \"no\");",
            &["yes"],
        );
    }

    // @trace REQ-PURE-015 throw, try, catch, finally.
    #[test]
    fn exception_throw_catch_finally() {
        expect(
            "try { throw \"boom\"; } catch (e) { console.log(e); }",
            &["boom"],
        );
        expect(
            "try { throw 7; } catch { console.log(\"caught\"); } finally { console.log(\"fin\"); }",
            &["caught", "fin"],
        );
        expect(
            "function f() { try { return 1; } finally { console.log(\"fin\"); } } console.log(f());",
            &["fin", "1"],
        );
        expect(
            "function f() { try { return 1; } finally { return 2; } } console.log(f());",
            &["2"],
        );
        expect(
            "function f() { try { throw \"a\"; } finally { return 3; } } console.log(f());",
            &["3"],
        );
        expect(
            "function f() { try { return 1; } finally { throw \"x\"; } } var ok = false; try { f(); } catch (e) { console.log(e); }",
            &["x"],
        );
        fails(
            "function f() { try { return 1; } finally { throw \"x\"; } } f();",
            ErrorKind::Thrown,
        );
    }

    // @trace REQ-PURE-015 nested and re-entrant try; also the wrapper
    // `function f() { <inner> }` gives the inner region a real frame boundary
    // so no outer runtime handler is required for the rethrow.
    #[test]
    fn exception_nested_and_reentrant() {
        expect(
            "function f() { try { throw 1; } catch (e) { return e + 1; } } console.log(f());",
            &["2"],
        );
        expect(
            "var i = 0; var s = 0; while (i < 3) { try { if (i === 1) { throw i; } s = s + 1; } catch (e) { s = s + 100; } i = i + 1; } console.log(s);",
            &["102"],
        );
        expect(
            "var outer = 0; try { try { throw 1; } catch (e) { outer = 2; } } finally { outer = outer + 3; } console.log(outer);",
            &["5"],
        );
    }

    // @trace REQ-PURE-015 engine TypeError is catchable and becomes an Error object.
    #[test]
    fn exception_engine_type_error_caught() {
        expect(
            "try { var x = 1; x(); } catch (e) { console.log(e instanceof TypeError); }",
            &["true"],
        );
        expect(
            "try { throw new Error(\"m\"); } catch (e) { console.log(e instanceof Error); console.log(e.message); }",
            &["true", "m"],
        );
        fails(
            "try { var x = 1; x(); } catch (e) { throw e; }",
            ErrorKind::Type,
        );
    }

    // @trace REQ-PURE-015 built-in Error family and toString.
    #[test]
    fn error_family_and_to_string() {
        expect(
            "var e = new TypeError(\"bad\"); console.log(e.name); console.log(e.message); console.log(e instanceof TypeError); console.log(e instanceof Error);",
            &["TypeError", "bad", "true", "true"],
        );
        expect("console.log(new Error(\"m\").toString());", &["Error: m"]);
        expect("console.log(new RangeError().name);", &["RangeError"]);
        expect(
            "console.log(Object.prototype.toString.call(new Error(\"m\")));",
            &["[object Error]"],
        );
    }

    // @trace REQ-PURE-015 Object.prototype.toString and typeof undeclared globals.
    #[test]
    fn object_to_string_and_typeof_undeclared() {
        expect(
            "console.log(Object.prototype.toString.call({})); console.log(Object.prototype.toString.call([])); console.log(Object.prototype.toString.call(function(){})); console.log(Object.prototype.toString.call(null)); console.log(Object.prototype.toString.call(undefined)); console.log(Object.prototype.toString.call(\"abc\"));",
            &[
                "[object Object]",
                "[object Array]",
                "[object Function]",
                "[object Null]",
                "[object Undefined]",
                "[object String]",
            ],
        );
        expect("console.log(typeof notDeclaredGlobal);", &["undefined"]);
        expect("console.log(typeof JSON !== \"undefined\");", &["true"]);
    }

    // @trace REQ-PURE-015 Function.prototype.call/apply minimum.
    #[test]
    fn function_prototype_call_apply() {
        expect(
            "var f = function(a, b) { return a + b; }; console.log(f.call(null, 1, 2));",
            &["3"],
        );
        expect(
            "function g(a, b) { return a * b; } console.log(g.apply(null, [2, 3]));",
            &["6"],
        );
        expect(
            "var n = Object.prototype.toString; console.log(n.call([]));",
            &["[object Array]"],
        );
    }

    // @trace REQ-PURE-015 JSON minimal parse/stringify.
    #[test]
    fn json_parse_and_stringify_roundtrip() {
        expect(
            "var v = JSON.parse(\"{\\\"a\\\":[1,2.5,true,null,\\\"x\\\"],\\\"b\\\":{\\\"c\\\":-3e2}}\"); console.log(v.a[0]); console.log(v.a[1]); console.log(v.a[2]); console.log(v.a[3]); console.log(v.a[4]); console.log(v.b.c); console.log(JSON.stringify(v));",
            &[
                "1",
                "2.5",
                "true",
                "null",
                "x",
                "-300",
                "{\"a\":[1,2.5,true,null,\"x\"],\"b\":{\"c\":-300}}",
            ],
        );
        expect("console.log(JSON.stringify(undefined));", &["undefined"]);
        expect(
            "console.log(JSON.stringify([undefined, 1]));",
            &["[null,1]"],
        );
        expect("console.log(JSON.stringify({a:undefined}));", &["{}"]);
        expect("console.log(JSON.stringify(NaN));", &["null"]);
        expect("console.log(JSON.stringify([Infinity]));", &["[null]"]);
        expect("console.log(JSON.parse(\"1e400\"));", &["Infinity"]);
        expect(
            "console.log(JSON.stringify({z:1,a:2}));",
            &["{\"a\":2,\"z\":1}"],
        );
        expect(
            "var o = {}; o.self = o; try { JSON.stringify(o); } catch (e) { console.log(e instanceof TypeError); }",
            &["true"],
        );
        expect(
            "try { JSON.parse(\"{\"); } catch (e) { console.log(e instanceof SyntaxError); console.log(e.name); }",
            &["true", "SyntaxError"],
        );
        fails("JSON.parse(\"{\");", ErrorKind::Parse);
        fails("JSON.parse(\"[1,]\");", ErrorKind::Parse);
        fails("JSON.parse(\"{1:2}\");", ErrorKind::Parse);
        fails("JSON.parse(\"'a'\");", ErrorKind::Parse);
        fails("JSON.parse(\"1e\");", ErrorKind::Parse);
    }

    // @trace REQ-PURE-015 try/catch early errors (V8 oracle probed 2026-12-10:
    // simple-parameter var shadowing is allowed, lexical/function collisions
    // and destructuring-parameter var collisions are SyntaxErrors).
    #[test]
    fn try_catch_early_errors() {
        fails("try { } catch (e) { function e() {} }", ErrorKind::Parse);
        fails("try { } catch (e) { let e; }", ErrorKind::Parse);
        fails("try { } catch (e) { const e = 1; }", ErrorKind::Parse);
        fails("try { } catch ([e, e]) { }", ErrorKind::Parse);
        fails("try { } catch ([e]) { var e; }", ErrorKind::Parse);
        expect(
            "try { } catch (e) { var x; } console.log(\"ok1\");",
            &["ok1"],
        );
        expect(
            "try { } catch (e) { let x; } console.log(\"ok2\");",
            &["ok2"],
        );
        // @trace REQ-PURE-015 block-level function declarations are part of
        // this slice (the former engine boundary is gone): a non-conflicting
        // declaration inside a catch block compiles and executes. Annex B.3.3
        // scope-leak semantics are outside this slice, so only successful
        // execution is observed here.
        expect(
            "try { } catch (e) { function x() {} } console.log(\"ok3\");",
            &["ok3"],
        );
        // Annex B.3.5: a simple identifier parameter may shadow a var.
        expect(
            "try { } catch (e) { var e; } console.log(\"annex\");",
            &["annex"],
        );
        expect(
            "try { let e = 1; } catch (e) { } console.log(\"sibling\");",
            &["sibling"],
        );
    }

    // @trace REQ-PURE-015 JSON null members and the toJSON boundary.
    #[test]
    fn json_stringify_null_and_tojson_boundary() {
        expect("console.log(JSON.stringify(null));", &["null"]);
        expect("console.log(JSON.stringify({a:null}));", &["{\"a\":null}"]);
        fails(
            "var o = {a: 1, toJSON: function() { return 1; }}; JSON.stringify(o);",
            ErrorKind::Unsupported,
        );
    }

    // @trace REQ-PURE-015 closure capture suite.
    #[test]
    fn closure_capture_and_mutation() {
        expect(
            "let x = 1; function f() { return x; } x = 2; console.log(f());",
            &["2"],
        );
        expect(
            "var y = 1; function g() { y = y + 1; } g(); console.log(y);",
            &["2"],
        );
    }
    #[test]
    fn closure_nested_three_levels() {
        expect(
            "function a() { let x = 1; function b() { function c() { return x; } return c(); } return b(); } console.log(a());",
            &["1"],
        );
    }
    #[test]
    fn closure_shared_cell() {
        expect(
            "function mk() { let n = 0; return [function(){ n = n + 1; return n; }, function(){ return n; }]; } var p = mk(); p[0](); console.log(p[1]());",
            &["1"],
        );
    }
    #[test]
    fn closure_loop_let_per_iteration() {
        expect(
            "var fns = []; for (let i = 0; i < 3; i++) { fns[i] = function() { return i; }; } console.log(fns[0]()); console.log(fns[1]()); console.log(fns[2]());",
            &["0", "1", "2"],
        );
    }
    #[test]
    fn closure_loop_var_shared() {
        expect(
            "var fns = []; for (var i = 0; i < 3; i++) { fns[i] = function() { return i; }; } console.log(fns[0]()); console.log(fns[2]());",
            &["3", "3"],
        );
    }
    #[test]
    fn closure_iife() {
        expect(
            "var f = (function(x) { return function() { return x; }; })(7); console.log(f());",
            &["7"],
        );
    }
    #[test]
    fn closure_self_capture() {
        expect(
            "var f = function g() { return function() { return g; }; }; console.log(f()() === f);",
            &["true"],
        );
    }
    #[test]
    fn closure_try_catch_capture() {
        expect(
            "var f; try { throw 1; } catch (e) { f = function() { return e; }; } console.log(f());",
            &["1"],
        );
    }
    // @trace REQ-PURE-015 arguments object suite.
    #[test]
    fn arguments_length_and_index() {
        expect(
            "function f() { return arguments.length; } console.log(f(1,2,3));",
            &["3"],
        );
        expect(
            "function f(a,b) { return arguments[1]; } console.log(f(1,2)); console.log(f(1));",
            &["2", "undefined"],
        );
        expect(
            "function f() { return Object.prototype.toString.call(arguments); } console.log(f());",
            &["[object Arguments]"],
        );
    }
    #[test]
    fn arguments_linkage_sloppy() {
        expect(
            "function f(a) { a = 5; return arguments[0]; } console.log(f(1));",
            &["5"],
        );
        expect(
            "function f(a) { arguments[0] = 9; return a; } console.log(f(1));",
            &["9"],
        );
    }
    #[test]
    fn arguments_strict_no_linkage() {
        expect(
            "function f(a) { \"use strict\"; a = 5; return arguments[0]; } console.log(f(1));",
            &["1"],
        );
    }
    #[test]
    fn arguments_extra_and_missing() {
        expect(
            "function f(a) { return arguments[1]; } console.log(f(1,7)); console.log(f(1));",
            &["7", "undefined"],
        );
    }
    #[test]
    fn closure_undeclared_reference_error() {
        expect(
            "function f() { return notThere; } try { f(); } catch (e) { console.log(e instanceof ReferenceError); }",
            &["true"],
        );
    }
}
