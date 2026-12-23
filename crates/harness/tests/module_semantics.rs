//! Semantic regression tests for the ECMAScript Modules public surface.
//!
//! Covers record/link, dependency-first evaluation order, live binding,
//! top-level await (TLA), circular graphs, dynamic import resolution and
//! rejection, `import.meta.url`, and the memory/filesystem loaders. Every case
//! drives the public API (`InProcessModuleHost`, `Vm`, `ModuleGraph`,
//! `MemoryModuleLoader`, `FileSystemModuleLoader`) through real module bodies
//! and real console output.
//!
//! @trace REQ-BAOJS-008 @trace REQ-BAOJS-010

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use baojs_interpreter::modules::evaluator::{evaluate_module, evaluation_order};
use baojs_interpreter::modules::{
    FileSystemModuleLoader, MemoryModuleLoader, ModuleGraph, ModuleLoader, ModuleStatus,
};
use baojs_interpreter::{
    Error, ErrorKind, HostHooks, InProcessModuleHost, JsString, Value, Vm, compile,
};

/// Records `console.log` output in call order so assertions compare the full
/// observable trace.
struct Recording(Rc<RefCell<Vec<String>>>);

impl HostHooks for Recording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn make_vm(host: Box<dyn HostHooks>) -> Vm {
    let program = compile("0;").expect("a trivial driver program must compile");
    Vm::with_host(program, host)
}

/// Registers every `(specifier, source)` pair on a fresh in-process host,
/// evaluates `entry`, and returns the outcome plus the captured output.
fn run_modules(modules: &[(&str, &str)], entry: &str) -> (Result<Value, Error>, Vec<String>) {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let mut vm = make_vm(Box::new(Recording(lines.clone())));
    let mut host = InProcessModuleHost::new();
    let mut entry_id: Option<usize> = None;
    for (spec, source) in modules {
        let id = host.add_module(spec, source).expect("module must register");
        if *spec == entry {
            entry_id = Some(id);
        }
    }
    let entry_id = match entry_id {
        Some(id) => id,
        // Defensive: the entry may not be listed among the modules.
        None => host.add_module(entry, "").expect("entry must register"),
    };
    let outcome = host.evaluate(&mut vm, entry_id);
    let captured = lines.borrow().clone();
    (outcome, captured)
}

#[test]
fn add_module_is_idempotent_and_conflicts_fail_closed() {
    let mut host = InProcessModuleHost::new();
    let first = host
        .add_module("m", "export const x = 1;")
        .expect("first registration must succeed");
    let second = host
        .add_module("m", "export const x = 1;")
        .expect("identical re-registration must be idempotent");
    assert_eq!(first, second, "idempotent registration returns the same id");

    let conflict = host.add_module("m", "export const x = 2;");
    assert!(conflict.is_err(), "conflicting source must fail");
    assert_eq!(
        conflict.unwrap_err().kind,
        ErrorKind::Type,
        "conflict must be a typed Type error"
    );

    let bad = host.add_module("broken", "export const = ;");
    assert!(bad.is_err(), "unparseable source must fail");
    assert_eq!(
        bad.unwrap_err().kind,
        ErrorKind::Parse,
        "parse failure must be a typed Parse error"
    );
    // A failed parse leaves no residue: a corrected registration succeeds.
    let fixed = host.add_module("broken", "export const x = 1;");
    assert!(
        fixed.is_ok(),
        "registration after a parse failure must succeed"
    );
}

#[test]
fn memory_loader_serves_verbatim_keys_and_rejects_missing() {
    let mut loader = MemoryModuleLoader::new();
    loader.insert("a".to_owned(), "export const x = 1;".to_owned());
    let source = loader.load(None, "a").expect("known key resolves");
    assert_eq!(source.key, "a");
    assert!(source.source.contains("export"));

    let missing = loader.load(None, "missing");
    assert!(missing.is_err(), "unknown key must fail closed");

    let mut graph = ModuleGraph::new(Box::new(MemoryModuleLoader::new()));
    let miss = graph.resolve_imported_module(None, "no-such-module");
    assert!(miss.is_err(), "resolution failure must be reported");
    assert!(graph.link(0).is_err(), "linking a nonexistent id must fail");
}

#[test]
fn record_link_and_dependency_order() {
    let mut loader = MemoryModuleLoader::new();
    loader.insert("c".to_owned(), "export const c = 3;".to_owned());
    loader.insert("b".to_owned(), "import 'c'; export const b = 2;".to_owned());
    loader.insert("a".to_owned(), "import 'b'; export const a = 1;".to_owned());
    let mut graph = ModuleGraph::new(Box::new(loader));
    let a_id = graph.resolve_imported_module(None, "a").expect("resolve");

    let order = evaluation_order(&mut graph, a_id).expect("evaluation order");
    let keys: Vec<&str> = order
        .iter()
        .map(|id| graph.modules[*id].as_ref().unwrap().key.as_str())
        .collect();
    assert_eq!(
        keys,
        vec!["c", "b", "a"],
        "dependencies must be evaluated before dependents"
    );

    assert!(graph.link(a_id).is_ok(), "acyclic graph must link");
    assert_eq!(
        graph.modules[a_id].as_ref().unwrap().status,
        ModuleStatus::Linked,
        "linking must mark the entry module Linked"
    );
    // Link is idempotent: a second call succeeds without re-linking.
    assert!(
        graph.link(a_id).is_ok(),
        "re-linking an already-linked graph is idempotent"
    );

    let eval = evaluate_module(&mut graph, a_id).expect("evaluate_module walk");
    assert!(!eval.has_tla, "synchronous graph must report sync");
}

#[test]
fn link_error_for_missing_export() {
    let mut loader = MemoryModuleLoader::new();
    loader.insert("dep".to_owned(), "export const x = 1;".to_owned());
    loader.insert(
        "main".to_owned(),
        "import { missing } from 'dep'; export const m = 1;".to_owned(),
    );
    let mut graph = ModuleGraph::new(Box::new(loader));
    let main_id = graph
        .resolve_imported_module(None, "main")
        .expect("resolve");
    let result = graph.link(main_id);
    assert!(
        result.is_err(),
        "importing a missing export must fail at link time"
    );
    assert!(
        result.unwrap_err().to_string().contains("not found"),
        "the link error must name the missing export"
    );
}

#[test]
fn finish_dynamic_import_requires_evaluated_module() {
    let mut loader = MemoryModuleLoader::new();
    loader.insert("m".to_owned(), "export const x = 1;".to_owned());
    let mut graph = ModuleGraph::new(Box::new(loader));
    let id = graph.resolve_imported_module(None, "m").expect("resolve");
    graph.link(id).expect("link");
    let finish_before = baojs_interpreter::modules::dynamic::finish_dynamic_import(
        &mut graph,
        id,
        Value::Undefined,
    );
    assert!(
        finish_before.is_err(),
        "an unlinked module must not finish an import"
    );
    graph.evaluate(id).expect("mark evaluated");
    assert_eq!(
        graph.modules[id].as_ref().unwrap().status,
        ModuleStatus::Evaluated
    );
    let finish = baojs_interpreter::modules::dynamic::finish_dynamic_import(
        &mut graph,
        id,
        Value::Undefined,
    );
    assert!(
        finish.is_ok(),
        "finish_dynamic_import must succeed for an evaluated module"
    );
}

#[test]
fn live_binding_reads_through_shared_cell() {
    let (outcome, lines) = run_modules(
        &[
            (
                "dep",
                "export let value = 1; export function bump() { value = value + 1; }",
            ),
            (
                "main",
                "import { value, bump } from 'dep'; console.log(value); bump(); console.log(value);",
            ),
        ],
        "main",
    );
    assert!(
        outcome.is_ok(),
        "live-binding graph must evaluate: {outcome:?}"
    );
    assert_eq!(
        lines,
        vec!["1", "2"],
        "imported binding must observe the exporter's mutation"
    );
}

#[test]
fn dependency_order_runs_bodies_once() {
    let (outcome, lines) = run_modules(
        &[
            ("c", "export const c = 3; console.log('c');"),
            ("b", "import 'c'; export const b = 2; console.log('b');"),
            ("a", "import 'b'; export const a = 1; console.log('a');"),
        ],
        "a",
    );
    assert!(outcome.is_ok(), "acyclic graph must evaluate: {outcome:?}");
    assert_eq!(
        lines,
        vec!["c", "b", "a"],
        "dependencies must run before dependents, each once"
    );
}

#[test]
fn namespace_import_observes_exports() {
    let (outcome, lines) = run_modules(
        &[
            (
                "dep",
                "export const answer = 42; console.log('dep-evaluated');",
            ),
            (
                "main",
                "import * as ns from 'dep'; console.log(ns.answer); console.log(typeof ns);",
            ),
        ],
        "main",
    );
    assert!(
        outcome.is_ok(),
        "namespace import must evaluate: {outcome:?}"
    );
    assert_eq!(
        lines,
        vec!["dep-evaluated", "42", "object"],
        "namespace import must expose the exporter's binding"
    );
}

#[test]
fn import_meta_url_is_the_module_key() {
    let (outcome, lines) = run_modules(
        &[(
            "meta",
            "console.log(import.meta.url); console.log(import.meta === import.meta);",
        )],
        "meta",
    );
    assert!(
        outcome.is_ok(),
        "import.meta module must evaluate: {outcome:?}"
    );
    assert_eq!(
        lines,
        vec!["meta", "true"],
        "import.meta.url must be the module key and import.meta must be cached"
    );
}

#[test]
fn dynamic_import_resolves_namespace_and_runs_then() {
    let (outcome, lines) = run_modules(
        &[
            (
                "dep",
                "export const answer = 42; console.log('dep-evaluated');",
            ),
            (
                "main",
                "import('dep').then(function (ns) { console.log('resolved:' + ns.answer); }, function () { console.log('rejected'); }); console.log('sync');",
            ),
        ],
        "main",
    );
    assert!(outcome.is_ok(), "dynamic import must evaluate: {outcome:?}");
    assert_eq!(
        lines,
        vec!["dep-evaluated", "sync", "resolved:42"],
        "dynamic import must resolve the namespace and drain its then-handler"
    );
}

#[test]
fn dynamic_import_rejects_missing_specifier() {
    let (outcome, lines) = run_modules(
        &[(
            "main",
            "import('missing').then(function () { console.log('resolved'); }, function (e) { console.log('rejected:' + e.name); }); console.log('sync');",
        )],
        "main",
    );
    assert!(
        outcome.is_ok(),
        "dynamic import rejection must settle: {outcome:?}"
    );
    assert_eq!(
        lines,
        vec!["sync", "rejected:TypeError"],
        "dynamic import must reject with a TypeError"
    );
}

#[test]
fn dynamic_import_non_string_specifier_rejects_type_error() {
    let (outcome, lines) = run_modules(
        &[(
            "main",
            "import(5).then(function () { console.log('resolved'); }, function (e) { console.log('rejected:' + e.name); }); console.log('sync');",
        )],
        "main",
    );
    assert!(
        outcome.is_ok(),
        "non-string import must settle: {outcome:?}"
    );
    assert_eq!(
        lines,
        vec!["sync", "rejected:TypeError"],
        "non-string specifiers must be rejected as TypeError"
    );
}

#[test]
fn top_level_await_runs_continuation_and_returns_promise() {
    let (outcome, lines) = run_modules(
        &[(
            "tla",
            "console.log('before'); await 1; console.log('after'); export const value = 42;",
        )],
        "tla",
    );
    assert!(outcome.is_ok(), "TLA module must evaluate: {outcome:?}");
    assert_eq!(
        lines,
        vec!["before", "after"],
        "top-level await must resume its continuation during microtask drain"
    );
    // A graph with top-level await returns the aggregate promise rather than
    // the synchronous Undefined completion.
    assert!(
        matches!(outcome.unwrap(), Value::Object(_)),
        "TLA graph must return an aggregate promise object"
    );
}

#[test]
fn cyclic_graph_links_and_evaluates_dependencies_first() {
    let (outcome, lines) = run_modules(
        &[
            (
                "a",
                "import { b } from 'b'; export const a = 'a'; console.log('a:' + b);",
            ),
            (
                "b",
                "import { a } from 'a'; export const b = 'b'; console.log('b');",
            ),
        ],
        "a",
    );
    assert!(outcome.is_ok(), "cyclic graph must evaluate: {outcome:?}");
    assert_eq!(
        lines,
        vec!["b", "a:b"],
        "cyclic graph must evaluate dependencies first"
    );
}

#[test]
fn tdz_read_of_unevaluated_cycle_binding_is_reference_error() {
    let (outcome, lines) = run_modules(
        &[
            (
                "a",
                "import { b } from 'b'; export const a = b + 1; console.log('a');",
            ),
            (
                "b",
                "import { a } from 'a'; export const b = a + 1; console.log('b');",
            ),
        ],
        "a",
    );
    assert!(
        outcome.is_err(),
        "reading an uninitialized binding must throw"
    );
    assert_eq!(
        outcome.unwrap_err().kind,
        ErrorKind::Reference,
        "TDZ access must be a ReferenceError"
    );
    assert!(lines.is_empty(), "no body must have completed: {lines:?}");
}

#[test]
fn missing_export_is_a_link_error_through_the_host() {
    let (outcome, lines) = run_modules(
        &[
            ("dep", "export const x = 1;"),
            (
                "main",
                "import { missing } from 'dep'; console.log('unreachable');",
            ),
        ],
        "main",
    );
    assert!(outcome.is_err(), "importing a missing export must fail");
    assert_eq!(
        outcome.unwrap_err().kind,
        ErrorKind::Reference,
        "missing export must surface as a ReferenceError"
    );
    assert!(lines.is_empty(), "no body must have completed: {lines:?}");
}

#[test]
fn side_effect_import_runs_once() {
    let (outcome, lines) = run_modules(
        &[
            ("dep", "export const x = 1; console.log('dep-body');"),
            ("main", "import 'dep'; import 'dep'; console.log('main');"),
        ],
        "main",
    );
    assert!(
        outcome.is_ok(),
        "side-effect import must evaluate: {outcome:?}"
    );
    assert_eq!(
        lines,
        vec!["dep-body", "main"],
        "duplicate import statements must not re-evaluate the module"
    );
}

#[test]
fn evaluate_is_idempotent_and_returns_undefined_for_sync_graph() {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let mut vm = make_vm(Box::new(Recording(lines.clone())));
    let mut host = InProcessModuleHost::new();
    host.add_module("dep", "export const x = 1;").expect("dep");
    let main = host
        .add_module("main", "import { x } from 'dep'; console.log(x);")
        .expect("main");

    let first = host.evaluate(&mut vm, main).expect("first evaluate");
    assert!(
        matches!(first, Value::Undefined),
        "synchronous graph must return Undefined"
    );
    let after_first = lines.borrow().clone();
    assert_eq!(after_first, vec!["1"]);

    let second = host.evaluate(&mut vm, main).expect("second evaluate");
    assert!(
        matches!(second, Value::Undefined),
        "re-evaluation must still return Undefined"
    );
    assert_eq!(
        lines.borrow().clone(),
        after_first,
        "re-evaluation of an already-evaluated graph must not re-run bodies"
    );
}

#[test]
fn host_dynamic_import_returns_promise_and_evaluates_module() {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let mut vm = make_vm(Box::new(Recording(lines.clone())));
    let mut host = InProcessModuleHost::new();
    host.add_module("dep", "export const x = 1; console.log('dep-body');")
        .expect("dep");
    let promise = host
        .dynamic_import(&mut vm, "dep")
        .expect("dynamic import must succeed");
    assert!(
        matches!(promise, Value::Object(_)),
        "dynamic import must return a promise object"
    );
    assert_eq!(
        lines.borrow().clone(),
        vec!["dep-body"],
        "dynamic import must evaluate the resolved module"
    );
}

#[test]
fn dynamic_import_without_installed_graph_rejects_honestly() {
    let mut vm = make_vm(Box::new(Recording(Rc::new(RefCell::new(Vec::new())))));
    let promise = vm.dynamic_import(Value::String(JsString::from_str("missing")));
    assert!(
        promise.is_ok(),
        "a missing graph must yield a rejected promise, not an error"
    );
    assert!(
        matches!(promise.unwrap(), Value::Object(_)),
        "the returned value must be a promise object"
    );
}

#[test]
fn filesystem_loader_resolves_within_root_and_rejects_escape() {
    let base = std::env::temp_dir().join(format!("baojs-mod-fs-{}", std::process::id()));
    let root = base.join("root");
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(root.join("lib")).expect("create root");
    fs::write(base.join("outside.js"), "export const outside = 'outside';").expect("write outside");
    fs::write(
        root.join("dep.js"),
        "export const dep = 'dep'; console.log('fs-dep');",
    )
    .expect("write dep");
    fs::write(
        root.join("main.js"),
        "import { dep } from './dep.js'; console.log('fs-main:' + dep);",
    )
    .expect("write main");

    let mut loader = FileSystemModuleLoader::new(root.clone());
    let main_source = loader
        .load(None, "main.js")
        .expect("bare specifier resolves within root");
    assert!(main_source.key.ends_with("main.js"));

    // Relative referrer resolution stays inside the root.
    let dep_source = loader
        .load(Some(&main_source.key), "./dep.js")
        .expect("relative specifier resolves against referrer");
    assert!(dep_source.key.ends_with("dep.js"));

    let missing = loader.load(None, "nope.js");
    assert!(missing.is_err(), "missing file must fail closed");

    let escape = loader.load(None, "../outside.js");
    assert!(escape.is_err(), "path escaping the root must fail closed");
    assert!(
        escape
            .unwrap_err()
            .message
            .contains("escapes the loader root boundary"),
        "escape must be reported as a boundary violation"
    );

    // End-to-end evaluation through the filesystem loader.
    let mut graph = ModuleGraph::new(Box::new(FileSystemModuleLoader::new(root.clone())));
    let main_id = graph
        .resolve_imported_module(None, "main.js")
        .expect("resolve main");
    let lines = Rc::new(RefCell::new(Vec::new()));
    let mut vm = make_vm(Box::new(Recording(lines.clone())));
    let outcome = vm.evaluate_module_graph(&mut graph, main_id);
    assert!(
        outcome.is_ok(),
        "filesystem graph must evaluate: {outcome:?}"
    );
    assert_eq!(
        lines.borrow().clone(),
        vec!["fs-dep", "fs-main:dep"],
        "filesystem graph must execute in dependency order"
    );

    let _ = fs::remove_dir_all(&base);
}
