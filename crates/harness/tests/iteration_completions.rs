//! REQ-BAOJS-001 / REQ-BAOJS-002 acceptance evidence: iteration-protocol
//! completions and the promise/microtask cross-face.
//!
//! Every case drives a real script through `execute_with_host` with a
//! recording host, so only externally observable effects are asserted:
//! `console.log` output lines and the error kind (plus message where it
//! matters) of an uncaught completion. No case passes merely because a
//! script "did not throw": each one pins an exact output sequence or an
//! exact error.
//!
//! Grounding:
//!  - 7.4.1 GetIterator, 7.4.2 IteratorNext, 7.4.3 IteratorComplete,
//!    7.4.6 IteratorClose, 7.4.7 AsyncIteratorClose
//!  - 13.7.5.13 ForIn/OfBodyEvaluation (close only on abrupt completion of
//!    the binding or the statement, not of the `next()` call itself)
//!  - 14.4.14 `yield*`: next(value)/throw/return(value) forwarding
//!  - 25.1.4 CreateAsyncFromSyncIterator / AsyncFromSyncIteratorContinuation
//!  - 27.5.3 GeneratorResume / GeneratorResumeAbrupt, 27.6.3 Await, and the
//!    8.1.7.3 / 27.2 job ordering at the script-end checkpoint
//!
//! De-duplication (verified against the existing suites):
//!  - `builtins.rs` ITERATION-PROTOCOL: Symbol foundation values, lazy
//!    pacing of `yield*`, for-of break/throw close over a custom iterable,
//!    for-await success path, generator `[Symbol.iterator]` self, lazy Array
//!    iterator.
//!  - `vm.rs` generator_tests: destructuring consumption, next/return/throw
//!    methods, nested generator values, `yield*` value count.
//!  - `promise.rs` PROMISE-ASYNC-SEMANTIC: then chaining order, finally,
//!    await deferral, rejection catch, async throw rejection.
//! This file adds the faces those suites do not pin: `yield*` completion
//! values and abrupt-mode forwarding, close ordering against nested
//! `finally` and nested loops, `for await` close paths, negative/boundary
//! inputs (non-callable iterator results, non-iterables), and iteration x
//! microtask interleavings.
//!
//! Execution: authored during the task 8.1 wave without cargo; every test
//! runs at V time (farm, task 8.1/8.2).
//!
//! # Formerly pinned engine gaps (now fixed, see task 5.3b)
//!
//! Two cases were previously registered with `#[ignore]` against tree defects;
//! the defects were fixed in task 5.3b and the cases now execute for real:
//!  - `for_of_next_returning_primitive_is_type_error` (7.4.2 step 3 object
//!    check was missing from the IteratorNext lowering);
//!  - `for_of_return_through_enclosing_finally` (return routing popped the
//!    wrong handlers, leaving the finally handler armed).

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{Error, ErrorKind, HostHooks, execute_with_host};

/// Records `console.log` output in call order so the assertions can compare
/// the full observable trace instead of a single line.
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

/// Runs the script and returns both the completion and every line the host
/// observed, including lines produced before an uncaught abort. A negative
/// case uses this to pin the partial trace as well as the error kind.
fn run_with_trace(source: &str) -> (Result<(), Error>, Vec<String>) {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let outcome = execute_with_host(source, Box::new(Recording(lines.clone()))).map(|_| ());
    let captured = lines.borrow().clone();
    (outcome, captured)
}

/// Asserts the script completes normally with exactly `expected` output.
fn expect(source: &str, expected: &[&str]) {
    match run(source) {
        Ok(lines) => {
            let expected: Vec<String> = expected.iter().map(|line| (*line).to_owned()).collect();
            assert_eq!(lines, expected, "unexpected output for:\n{source}");
        }
        Err(error) => panic!("expected success, got {error}\nscript:\n{source}"),
    }
}

/// Asserts the script fails with `kind` and that the host observed exactly
/// `trace` before the abort (an empty slice when the failure precedes every
/// console call).
fn fails_with_trace(source: &str, kind: ErrorKind, trace: &[&str]) {
    let (outcome, lines) = run_with_trace(source);
    match outcome {
        Ok(()) => panic!("expected {kind:?}, got success with {lines:?}\nscript:\n{source}"),
        Err(error) => {
            assert_eq!(error.kind, kind, "{error}\nscript:\n{source}");
            let expected: Vec<String> = trace.iter().map(|l| (*l).to_owned()).collect();
            assert_eq!(
                lines, expected,
                "unexpected pre-abort trace\nscript:\n{source}"
            );
        }
    }
}

/// Asserts the script fails with `kind` (no trace inspection).
fn fails(source: &str, kind: ErrorKind) {
    match run(source) {
        Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}\nscript:\n{source}"),
        Err(error) => assert_eq!(error.kind, kind, "{error}\nscript:\n{source}"),
    }
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-002 - 14.4.14 `yield*` delegation completions.
// ---------------------------------------------------------------------------

/// 14.4.14 step 3.c.vi.2.2: when the delegated iterator reports `done: true`,
/// the `yield*` expression evaluates to that result's `value`, so a `return`
/// completion of the inner generator is observable in the outer body.
#[test]
fn yield_star_expression_value_is_inner_return_completion() {
    expect(
        r#"
        function* inner() { yield 1; return 42; }
        function* outer() { var r = yield* inner(); console.log(r); }
        var it = outer();
        console.log(it.next().value);
        console.log(it.next().done);
        "#,
        &["1", "42", "true"],
    );
}

/// An empty delegated generator yields no values and its completion value is
/// `undefined`; the outer body still resumes exactly once after `yield*`.
#[test]
fn yield_star_empty_inner_completes_with_undefined() {
    expect(
        r#"
        function* inner() {}
        function* outer() { var r = yield* inner(); console.log(r === undefined); console.log("after"); }
        var it = outer();
        console.log(it.next().done);
        "#,
        // The first next() runs the whole body (the inner generator is
        // empty, so the delegation finishes without yielding): both body
        // prints happen before the outer next() returns its done:true result.
        &["true", "after", "true"],
    );
}

/// Two-level delegation forwards every value of the innermost generator and
/// propagates each level's completion value upward (inner 7 -> middle -> outer).
/// Pacing: next#1 yields 1; next#2 yields 2; next#3 resumes the inner
/// completion (return 7 -> middle prints middle:7 and returns 8 without
/// yielding), and the middle return completes the delegation, so the outer
/// body prints outer:8 and the third result is already done:true.
#[test]
fn yield_star_two_level_delegation_forwarding() {
    expect(
        r#"
        function* inner() { yield 1; yield 2; return 7; }
        function* middle() { var x = yield* inner(); console.log("middle:" + x); return x + 1; }
        function* outer() { var y = yield* middle(); console.log("outer:" + y); }
        var it = outer();
        console.log(it.next().value);
        console.log(it.next().value);
        console.log(it.next().done);
        "#,
        &["1", "2", "middle:7", "outer:8", "true"],
    );
}

/// 14.4.14 throw branch, generator inner iterator: injecting `throw` at the
/// `yield*` suspension point closes the inner iterator exactly once (its
/// `finally` observes the abrupt completion) and the exception propagates to
/// the caller of `outer.throw`.
#[test]
fn yield_star_throw_injection_runs_inner_finally_once() {
    expect(
        r#"
        var outerRan = false;
        function* inner() {
            try { yield 1; yield 2; } finally { console.log("inner-finally"); }
        }
        function* outer() { yield* inner(); outerRan = true; }
        var it = outer();
        console.log(it.next().value);
        try { it.throw("boom"); } catch (e) { console.log("caught:" + e); }
        console.log(outerRan);
        "#,
        &["1", "inner-finally", "caught:boom", "false"],
    );
}

/// 14.4.14 return branch, iterator without a `return` method: the completion
/// is returned as-is (`return` undefined -> Completion(received)), so the
/// outer generator completes with the return argument without calling any
/// close hook (there is none) and without a TypeError. The trace asserts the
/// body did not resume past the delegation (the outer statement after
/// `yield*` never runs).
#[test]
fn yield_star_return_over_iterator_without_return_method() {
    expect(
        r#"
        var resumed = false;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return { next: function () { i = i + 1; return { value: i, done: false }; } };
        };
        function* outer() { yield* iterable; resumed = true; }
        var it = outer();
        console.log(it.next().value);
        var r = it.return(9);
        console.log(r.value);
        console.log(r.done);
        console.log(resumed);
        "#,
        &["1", "9", "true", "false"],
    );
}

/// Normal exhaustion of `yield*` must not call the iterator's `return`
/// (7.4.6 closes only on abrupt completion); a counting iterator proves the
/// hook stayed untouched while the values were fully delivered.
#[test]
fn yield_star_normal_completion_does_not_close_iterator() {
    expect(
        r#"
        var returns = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: i > 2 }; },
                "return": function () { returns = returns + 1; return {}; }
            };
        };
        function* outer() { yield* iterable; }
        var it = outer();
        console.log(it.next().value);
        console.log(it.next().value);
        console.log(it.next().done);
        console.log(returns);
        "#,
        &["1", "2", "true", "0"],
    );
}

/// `yield*` over a String iterates code points through the string iterator
/// (21.1.5.3.1); the completion value of the string iterator is `undefined`.
#[test]
fn yield_star_over_string_yields_code_points() {
    expect(
        r#"
        function* outer() { var tail = yield* "ab"; console.log(tail === undefined); }
        var it = outer();
        console.log(it.next().value);
        console.log(it.next().value);
        console.log(it.next().done);
        "#,
        &["a", "b", "true", "true"],
    );
}

/// 7.4.1 step 3.c/4: a `yield*` operand with no `Symbol.iterator` method is
/// the specified TypeError, catchable by the generator's own body.
#[test]
fn yield_star_non_iterable_operand_is_type_error() {
    expect(
        r#"
        function* g() {
            try { yield* {}; } catch (e) { console.log(e instanceof TypeError); }
        }
        var it = g();
        console.log(it.next().done);
        "#,
        &["true", "true"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-002 - 13.7.5.13 ForIn/OfBodyEvaluation: close on abrupt
// completion, never on normal exhaustion, and exactly once per exited loop.
// ---------------------------------------------------------------------------

/// A counting iterable whose `return` records the trace: `break` closes the
/// loop's iterator exactly once and the loop exit runs after the close.
#[test]
fn for_of_break_closes_exactly_once_before_exit() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: i > 9 }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        for (var v of iterable) {
            if (v === 2) { break; }
            log = log + v + ",";
        }
        log = log + "after";
        console.log(log);
        "#,
        &["1,close,after"],
    );
}

/// Normal exhaustion (`done: true`) must not call `return` (§13.7.5.13 closes
/// only on abrupt completion); a sibling loop over a second iterator then
/// closes only its own.
#[test]
fn for_of_normal_exhaustion_does_not_close() {
    expect(
        r#"
        var log = "";
        function make(name, limit) {
            var c = 0;
            return {
                next: function () { c = c + 1; return { value: c, done: c > limit }; },
                "return": function () { log = log + "close-" + name + ","; return {}; }
            };
        }
        var a = {};
        a[Symbol.iterator] = function () { return make("a", 2); };
        var b = {};
        b[Symbol.iterator] = function () { return make("b", 5); };
        var s = "";
        for (var v of a) { s = s + v; }
        for (var w of b) { if (w === 2) { break; } }
        console.log(s);
        console.log(log);
        "#,
        &["12", "close-b,"],
    );
}

/// A throw inside the body closes the iterator before the exception reaches
/// the enclosing `catch` (§7.4.6: the close call runs first, and a throw
/// completion returns unchanged afterwards).
#[test]
fn for_of_throw_closes_before_catch() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        try {
            for (var v of iterable) { throw "body-error"; }
        } catch (e) {
            log = log + "caught:" + e;
        }
        console.log(log);
        "#,
        &["close,caught:body-error"],
    );
}

/// `return` out of a function inside a `for-of` closes the iterator before
/// the function completes (13.7.5.13 sudden-completion close path).
#[test]
fn for_of_return_closes_before_function_completes() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        function f() {
            for (var v of iterable) { if (v === 1) { return "done"; } }
        }
        console.log(f());
        console.log(log);
        "#,
        &["done", "close,"],
    );
}

/// 13.7.5.13 + 14.15.3: a `return` out of a `for-of` nested in a
/// `try/finally` must close the iterator AND run the finally before the
/// function completes. The return routing pops the finally region together
/// with the loop's catch-only handler nested inside it before arming the
/// finally pad, so the pad's trailing return dispatch reaches a handler stack
/// with no pending finally left.
#[test]
fn for_of_return_through_enclosing_finally() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        function f() {
            try {
                for (var v of iterable) { if (v === 1) { return "done"; } }
            } finally {
                log = log + "finally";
            }
        }
        console.log(f());
        console.log(log);
        "#,
        &["done", "close,finally"],
    );
}

/// `continue` keeps the target loop's iterator open: only values up to the
/// continue point are consumed and no close runs until the loop naturally
/// finishes.
#[test]
fn for_of_continue_keeps_iterator_open() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: i > 3 }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        var seen = "";
        for (var v of iterable) {
            if (v === 2) { continue; }
            seen = seen + v;
        }
        console.log(seen);
        console.log(log === "");
        "#,
        &["13", "true"],
    );
}

/// A `continue` in the inner loop must not close the outer loop's iterator;
/// each `break` out of the inner loop closes exactly that fresh inner
/// iterator, and the final `break` out of the outer loop closes the outer one
/// (one close per exited loop, §13.7.5.13). The outer iterator terminates
/// after three values so an erroneous no-close on the outer loop cannot hang
/// the case.
#[test]
fn nested_for_of_continue_closes_only_exited_inner_loop() {
    expect(
        r#"
        var log = "";
        function make(name, limit) {
            var c = 0;
            return {
                next: function () { c = c + 1; return { value: c, done: c > limit }; },
                "return": function () { log = log + "close-" + name + ","; return {}; }
            };
        }
        var outer = {};
        outer[Symbol.iterator] = function () { return make("outer", 3); };
        var inner = {};
        inner[Symbol.iterator] = function () { return make("inner", 5); };
        for (var a of outer) {
            for (var b of inner) {
                if (b === 1) { continue; }
                break;
            }
            if (a === 2) { break; }
        }
        console.log(log);
        "#,
        &["close-inner,close-inner,close-outer,"],
    );
}

/// `break` out of the inner loop closes the inner iterator; the following
/// `break` out of the outer loop closes the outer one — two distinct abrupt
/// exits, inner first (§13.7.5.13 closes the loop the `break` targets).
#[test]
fn nested_for_of_break_closes_inner_first_then_outer() {
    expect(
        r#"
        var log = "";
        function make(name) {
            return {
                next: function () { return { value: 1, done: false }; },
                "return": function () { log = log + "close-" + name + ","; return {}; }
            };
        }
        var outer = {};
        outer[Symbol.iterator] = function () { return make("outer"); };
        var inner = {};
        inner[Symbol.iterator] = function () { return make("inner"); };
        for (var a of outer) {
            for (var b of inner) {
                break;
            }
            break;
        }
        console.log(log);
        "#,
        &["close-inner,close-outer,"],
    );
}

/// A single `break` out of two nested loops closes both iterators,
/// innermost-first, before the statement after the outer loop runs
/// (§13.7.5.13 closes every iterator the abrupt completion exits, the
/// compiler's `emit_abrupt_exit` walks the exited scopes in reverse).
#[test]
fn nested_for_of_break_closes_both_loops_inner_first() {
    expect(
        r#"
        var log = "";
        function make(name) {
            return {
                next: function () { return { value: 1, done: false }; },
                "return": function () { log = log + "close-" + name + ","; return {}; }
            };
        }
        var outerSeq = {};
        outerSeq[Symbol.iterator] = function () { return make("outer"); };
        var innerSeq = {};
        innerSeq[Symbol.iterator] = function () { return make("inner"); };
        outer: for (var a of outerSeq) {
            for (var b of innerSeq) {
                break outer;
            }
        }
        log = log + "after";
        console.log(log);
        "#,
        &["close-inner,close-outer,after"],
    );
}

/// 7.4.2 step 3: a `next()` result that is not an Object is the specified
/// TypeError, catchable by the loop's enclosing handler. The `IteratorNext`
/// lowering performs the object check before writing the result, so the
/// engine TypeError is dispatched through the runtime handler stack like any
/// other catchable error (the loop closes its iterator, then the enclosing
/// `catch` observes a real TypeError).
#[test]
fn for_of_next_returning_primitive_is_type_error() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            return { next: function () { return 5; } };
        };
        try {
            for (var v of iterable) { console.log("body"); }
            console.log("unreachable");
        } catch (e) {
            console.log(e instanceof TypeError);
        }
        "#,
        &["true"],
    );
}

/// A `next` property that is not callable is the specified TypeError at
/// IteratorNext (7.4.2), catchable by the loop's enclosing handler.
#[test]
fn for_of_non_callable_next_is_type_error() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.iterator] = function () { return { next: 3 }; };
        try {
            for (var v of iterable) { }
            console.log("unreachable");
        } catch (e) {
            console.log(e instanceof TypeError);
        }
        "#,
        &["true"],
    );
}

/// A `for-of` over a non-iterable object is the GetIterator TypeError
/// (7.4.1 step 3.c.iv / the missing-method TypeError in step 4).
#[test]
fn for_of_non_iterable_object_is_type_error() {
    expect(
        r#"
        try {
            for (var v of {}) { }
        } catch (e) {
            console.log(e instanceof TypeError);
        }
        "#,
        &["true"],
    );
}

/// An uncaught GetIterator TypeError at the top level surfaces as the
/// TypeError completion (not swallowed by any implicit handler). The operand
/// is a plain object: its `Symbol.iterator` read is an ordinary miss, so the
/// missing method is the specified TypeError (a primitive operand instead
/// hits the engine-gap primitive prototype lookup before the method check).
#[test]
fn for_of_non_iterable_uncaught_surfaces_type_error() {
    fails("for (var v of {}) { }", ErrorKind::Type);
}

/// `yield*` over a non-iterable with no enclosing handler surfaces the
/// TypeError when the generator is first resumed (the throw originates inside
/// the suspended body, not at generator creation).
#[test]
fn yield_star_non_iterable_uncaught_surfaces_on_first_next() {
    fails(
        r#"
        function* g() { yield* {}; }
        var it = g();
        it.next();
        "#,
        ErrorKind::Type,
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-002 + REQ-BAOJS-001 - `for await` (GetAsyncIterator, async-from-
// sync wrapping, async close). The body is an async function, so the
// observable trace is delivered through the script-end microtask checkpoint.
//
// Every async function below returns a string: these cases measure iteration
// semantics. (A primitive completion value resolves the promise directly per
// 27.2.1.3.2 step 8; that path is pinned separately by
// `async_return_primitive_completions_fulfil_promise`.)
// ---------------------------------------------------------------------------

/// 7.4.3 GetAsyncIterator step 2: an async iterable's own `next()` result is
/// awaited before 7.4.5 IteratorStep reads `done`/`value`; three promise-wrapped
/// steps deliver 1,2,3 in order and the loop completes normally.
#[test]
fn for_await_of_async_iterable_delivers_values_in_order() {
    expect(
        r#"
        var seen = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () {
                    i = i + 1;
                    return Promise.resolve({ value: i, done: i > 3 });
                }
            };
        };
        async function run() {
            for await (var v of asyncIterable) { seen = seen + v; }
            return seen;
        }
        run().then(function (r) { console.log(r); console.log("after"); return "ok"; });
        "#,
        &["123", "after"],
    );
}

/// 25.1.4.1/25.1.4.4 async-from-sync: a plain `Symbol.iterator` iterator is
/// eligible for `for await`; each sync result is wrapped into a promise and
/// awaited, so the values still arrive one step at a time through the
/// microtask queue (the sync body observes them all after the sync script end).
#[test]
fn for_await_of_sync_iterable_async_from_sync() {
    expect(
        r#"
        var log = "";
        async function run() {
            for await (var v of [10, 20]) { log = log + v + ","; }
            return "done";
        }
        run().then(function (r) { console.log(log); console.log(r); return "ok"; });
        console.log("sync");
        "#,
        &["sync", "10,20,", "done"],
    );
}

/// Async close on `break` follows ECMA-262 §27.6.3.8 AsyncIteratorClose:
/// `return()` is called, its result is awaited through the async `Await`
/// machinery (the return method hands back the pending derived promise of
/// its own `then` chain), the fulfilled close result is checked for
/// Object-ness, and only then does the loop exit and record "after".
#[test]
fn for_await_break_calls_async_close_before_exit() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () {
                    log = log + "close-called,";
                    return Promise.resolve("r").then(function () { log = log + "close-awaited,"; return {}; });
                }
            };
        };
        async function run() {
            for await (var v of asyncIterable) {
                log = log + "v" + v + ",";
                break;
            }
            log = log + "after";
            return log;
        }
        run().then(function (r) { console.log(r); return "1"; });
        Promise.resolve("z").then(function () { console.log("z:" + log); return "2"; });
        "#,
        // Job order after the script: [resume-await, then-z]. The resume
        // records "v1," and "close-called,", then suspends the async frame on
        // the close promise's Await reaction (appended after then-z), so
        // then-z sees the close *called* but not yet awaited. The Await
        // reaction resumes the frame: "close-awaited," is recorded, "after" is
        // appended, and the run promise settles (its reaction prints the
        // final trace).
        &["z:v1,close-called,", "v1,close-called,close-awaited,after"],
    );
}

/// Async close under a `break` whose `return()` promise is rejected: the
/// close Await rejection propagates to the async body's enclosing `try/catch`
/// (§27.6.3.8 step 8.d / §27.6.3 Await step 4.c), and the loop body's catch
/// pad does not close the iterator a second time.
#[test]
fn for_await_break_rejected_close_rejects_run() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () {
                    closes = closes + 1;
                    log = log + "close-called,";
                    return Promise.reject("close-boom");
                }
            };
        };
        async function run() {
            try {
                for await (var v of asyncIterable) {
                    log = log + "v" + v + ",";
                    break;
                }
                log = log + "after";
            } catch (e) {
                log = log + "caught:" + e;
            }
            return log + "|" + closes;
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["v1,close-called,caught:close-boom|1"],
    );
}

/// Async close under an original body `throw`: the close Await rejection is
/// dropped so the original throw completion wins (§27.6.3.8 step 8.b: "If
/// completion is a throw completion, return ? completion").
#[test]
fn for_await_throw_rejected_close_original_throw_wins() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () {
                    closes = closes + 1;
                    log = log + "close-called,";
                    return Promise.reject("close-boom");
                }
            };
        };
        async function run() {
            try {
                for await (var v of asyncIterable) {
                    throw "body-boom";
                }
            } catch (e) {
                return log + "caught:" + e + "|" + closes;
            }
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["close-called,caught:body-boom|1"],
    );
}

/// Async close fulfilled with a primitive under a `break`: the awaited close
/// result must be an Object (§27.6.3.8 step 8.f); a primitive is the
/// specified TypeError and propagates into the body's catch.
#[test]
fn for_await_break_fulfilled_primitive_close_is_type_error() {
    expect(
        r#"
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () { return Promise.resolve(42); }
            };
        };
        async function run() {
            try {
                for await (var v of asyncIterable) {
                    break;
                }
                return "no-error";
            } catch (e) {
                return "type:" + (e instanceof TypeError);
            }
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["type:true"],
    );
}

/// Async close with a non-callable `return` under a `break`: GetMethod of a
/// non-callable, non-undefined method is the specified TypeError
/// (§27.6.3.8 step 5.a.iv / §7.3.11 step 4).
#[test]
fn for_await_break_non_callable_return_is_type_error() {
    expect(
        r#"
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": 5
            };
        };
        async function run() {
            try {
                for await (var v of asyncIterable) {
                    break;
                }
                return "no-error";
            } catch (e) {
                return "type:" + (e instanceof TypeError);
            }
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["type:true"],
    );
}

/// Nested `break` out of two `for await` loops awaits both closes
/// innermost-first, exactly once each, before the statement after the outer
/// loop runs (§13.7.5.13 closes every iterator the abrupt completion exits).
#[test]
fn nested_for_await_break_awaits_closes_inner_first_exactly_once() {
    expect(
        r#"
        var log = "";
        function make(name, outerCall) {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () {
                    log = log + "close-" + name + "-called,";
                    return Promise.resolve("x").then(function () {
                        log = log + "close-" + name + "-awaited,";
                        return {};
                    });
                }
            };
        }
        var outer = {};
        outer[Symbol.asyncIterator] = function () { return make("outer"); };
        var inner = {};
        inner[Symbol.asyncIterator] = function () { return make("inner"); };
        async function run() {
            outerLoop: for await (var a of outer) {
                for await (var b of inner) {
                    log = log + "v,";
                    break outerLoop;
                }
            }
            log = log + "after";
            return log;
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["v,close-inner-called,close-inner-awaited,close-outer-called,close-outer-awaited,after"],
    );
}

/// Sync IteratorClose with a non-callable `return` under a `for-of` `break`
/// is the specified TypeError (§7.4.6 step 4.a / §7.3.11 step 4), catchable
/// by the enclosing `try/catch`.
#[test]
fn for_of_break_non_callable_return_is_type_error() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": "not-callable"
            };
        };
        try {
            for (var v of iterable) { break; }
            console.log("no-error");
        } catch (e) {
            console.log("type:" + (e instanceof TypeError));
        }
        "#,
        &["type:true"],
    );
}

/// Sync IteratorClose fulfilled with a primitive under a `for-of` `break` is
/// the specified TypeError (§7.4.6 step 8).
#[test]
fn for_of_break_primitive_close_result_is_type_error() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { return 7; }
            };
        };
        try {
            for (var v of iterable) { break; }
            console.log("no-error");
        } catch (e) {
            console.log("type:" + (e instanceof TypeError));
        }
        "#,
        &["type:true"],
    );
}

/// Sync IteratorClose whose `return` throws under a `for-of` `break`: the
/// break is a non-throw completion, so the close error propagates (§7.4.6
/// step 6), closes exactly once, and is caught by the enclosing handler.
#[test]
fn for_of_break_throwing_close_propagates() {
    expect(
        r#"
        var closes = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { closes = closes + 1; throw "close-boom"; }
            };
        };
        try {
            for (var v of iterable) { break; }
            console.log("no-error");
        } catch (e) {
            console.log("caught:" + e + "|" + closes);
        }
        "#,
        &["caught:close-boom|1"],
    );
}

/// Async close rejections are non-throw completion errors and must propagate:
/// both a `break` close and a `return` close whose returned promise rejects
/// reject the async function's promise with the close reason (they are not
/// swallowed, and `after` / the returned value never run).
#[test]
fn for_await_break_and_return_close_rejection_rejects_run() {
    expect(
        r#"
        function makeIterable(label) {
            var iterable = {};
            iterable[Symbol.asyncIterator] = function () {
                return {
                    next: function () { return Promise.resolve({ value: 1, done: false }); },
                    "return": function () { return Promise.reject(label); }
                };
            };
            return iterable;
        }
        var breakIterable = makeIterable("break-close");
        var returnIterable = makeIterable("return-close");
        async function onBreak() {
            for await (var v of breakIterable) { break; }
            return "unreachable";
        }
        async function onReturn() {
            for await (var v of returnIterable) { return "done"; }
            return "unreachable";
        }
        onBreak().then(
            function (r) { console.log("fulfilled:" + r); return "a"; },
            function (e) { console.log("break-rejected:" + e); return "b"; }
        );
        onReturn().then(
            function (r) { console.log("fulfilled:" + r); return "c"; },
            function (e) { console.log("return-rejected:" + e); return "d"; }
        );
        "#,
        &["break-rejected:break-close", "return-rejected:return-close"],
    );
}

/// Async close under an original body `throw` still awaits the close result
/// through a real async suspension: the full trace shows the close's derived
/// promise callback running before the original throw reaches the rejection
/// handler (§27.6.3.8 step 4.d executes even for a throw completion).
#[test]
fn for_await_throw_awaits_fulfilled_close_before_propagating_original_throw() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    log = log + "close-called,";
                    return Promise.resolve("r").then(function () {
                        log = log + "close-awaited,";
                        return {};
                    });
                }
            };
        };
        async function run() {
            for await (var v of asyncIterable) { throw "boom"; }
            return "unreachable";
        }
        run().then(
            function (r) { console.log("fulfilled:" + r + "|" + log); return "x"; },
            function (e) { console.log("rejected:" + e + "|" + log); return "y"; }
        );
        "#,
        &["rejected:boom|close-called,close-awaited,"],
    );
}

/// Async close under an original body `throw` still awaits the close result,
/// but a rejected close is subordinate to the original throw completion: the
/// async function's promise rejects with the original thrown value.
#[test]
fn for_await_throw_close_rejection_rejects_with_original_throw() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    log = log + "close-called,";
                    return Promise.reject("close-error");
                }
            };
        };
        async function run() {
            for await (var v of asyncIterable) { throw "original"; }
            return "unreachable";
        }
        run().then(
            function (r) { console.log("fulfilled:" + r + "|" + log); return "x"; },
            function (e) { console.log("rejected:" + e + "|" + log); return "y"; }
        );
        "#,
        &["rejected:original|close-called,"],
    );
}

/// GetMethod treats a `null` `return` method the same as `undefined`
/// (ECMA-262 §7.3.10 step 2): the close hook is absent, no await/call runs,
/// and the original `break` completion completes normally.
#[test]
fn for_await_break_null_return_skips_close_and_completes_break() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": null
            };
        };
        async function run() {
            for await (var v of asyncIterable) {
                log = log + "v" + v + ",";
                break;
            }
            log = log + "after";
            return log;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["v1,after"],
    );
}

/// An explicit `return: undefined` means the close hook is absent: no await
/// and no TypeError, and the original `break` completion continues.
#[test]
fn for_await_undefined_return_method_skips_close() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": undefined
            };
        };
        async function run() {
            for await (var v of asyncIterable) {
                log = log + "v" + v + ",";
                break;
            }
            log = log + "after";
            return log;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["v1,after"],
    );
}

/// Nested `for await` throw closes the inner iterator first (awaiting its
/// rejected close result, which the original throw outranks), then the outer
/// iterator, exactly once each, and rejects with the original throw value.
#[test]
fn for_await_nested_throw_closes_inner_then_outer_with_original_throw() {
    expect(
        r#"
        var log = "";
        var outer = {};
        outer[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    log = log + "close-outer,";
                    return Promise.resolve({});
                }
            };
        };
        var inner = {};
        inner[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    log = log + "close-inner,";
                    return Promise.reject("inner-close-error");
                }
            };
        };
        async function run() {
            try {
                for await (var a of outer) {
                    for await (var b of inner) {
                        throw "boom";
                    }
                }
            } catch (e) {
                return "caught:" + e + "|" + log;
            }
            return "unreachable";
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["caught:boom|close-inner,close-outer,"],
    );
}

/// Nested `for await` break whose inner close promise rejects: the inner
/// close error propagates as a throw completion through the outer loop, which
/// still closes the outer iterator under the original error before the body's
/// catch observes the inner close reason.
#[test]
fn for_await_nested_break_rejected_inner_close_closes_outer() {
    expect(
        r#"
        var log = "";
        var outer = {};
        outer[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    log = log + "close-outer,";
                    return Promise.resolve({});
                }
            };
        };
        var inner = {};
        inner[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    log = log + "close-inner,";
                    return Promise.reject("inner-close-error");
                }
            };
        };
        async function run() {
            try {
                outerLoop: for await (var a of outer) {
                    for await (var b of inner) {
                        break outerLoop;
                    }
                }
            } catch (e) {
                return "caught:" + e + "|" + log;
            }
            return "unreachable";
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["caught:inner-close-error|close-inner,close-outer,"],
    );
}

/// Labelled `continue` targeting the outer `for await` loop closes and awaits
/// only the exited inner iterator, leaving the target outer iterator open so
/// the loop continues to its natural exhaustion (§13.7.5.13 non-throw
/// completion close, §14.13 continue semantics).
#[test]
fn nested_for_await_labelled_continue_awaits_inner_close_and_keeps_outer_open() {
    expect(
        r#"
        var log = "";
        var outerCloses = 0;
        var innerCloses = 0;
        function make(name) {
            var i = 0;
            return {
                next: function () {
                    i = i + 1;
                    return Promise.resolve({ value: i, done: i > 1 });
                },
                "return": function () {
                    if (name === "outer") {
                        outerCloses = outerCloses + 1;
                    } else {
                        innerCloses = innerCloses + 1;
                    }
                    log = log + "close-" + name + "-called,";
                    return Promise.resolve("x").then(function () {
                        log = log + "close-" + name + "-awaited,";
                        return {};
                    });
                }
            };
        }
        var outer = {};
        outer[Symbol.asyncIterator] = function () { return make("outer"); };
        var inner = {};
        inner[Symbol.asyncIterator] = function () { return make("inner"); };
        async function run() {
            outerLoop: for await (var a of outer) {
                for await (var b of inner) {
                    continue outerLoop;
                }
            }
            log = log + "after";
            return log + "|outer=" + outerCloses + "|inner=" + innerCloses;
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["close-inner-called,close-inner-awaited,after|outer=0|inner=1"],
    );
}

/// GetMethod(iterator, "return") goes through the proxy-aware [[Get]] path:
/// a Proxy iterator's `get` trap supplies the return method, its result is
/// awaited before the loop exits, and the target's own return method is never
/// called.
#[test]
fn for_await_break_uses_proxy_return_getter_and_awaits_trap_result() {
    expect(
        r#"
        var log = "";
        var targetReturns = 0;
        var iterable = {};
        iterable[Symbol.asyncIterator] = function () {
            var i = 0;
            var target = {
                next: function () {
                    i = i + 1;
                    return Promise.resolve({ value: i, done: false });
                },
                "return": function () {
                    targetReturns = targetReturns + 1;
                    return Promise.resolve({});
                }
            };
            return new Proxy(target, {
                get: function (t, key) {
                    if (key === "return") {
                        return function () {
                            log = log + "trap-return-called,";
                            return Promise.resolve("x").then(function () {
                                log = log + "trap-return-awaited,";
                                return {};
                            });
                        };
                    }
                    return t[key];
                }
            });
        };
        async function run() {
            for await (var v of iterable) {
                log = log + "v" + v + ",";
                break;
            }
            log = log + "after";
            return log + "|" + targetReturns;
        }
        run().then(function (r) { console.log(r); return "1"; });
        "#,
        &["v1,trap-return-called,trap-return-awaited,after|0"],
    );
}

/// `yield*` return completion: the finally-pad `IteratorClose` runs with the
/// return completion (non-throw), so a close error propagates and replaces the
/// outer generator's `return()` result (§7.4.6 step 6).
#[test]
fn yield_star_return_close_error_propagates() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { log = log + "close,"; throw "close-boom"; }
            };
        };
        function* outer() { yield* iterable; }
        var it = outer();
        console.log(it.next().value);
        try {
            it.return(9);
            console.log("no-error");
        } catch (e) {
            console.log("caught:" + e + "|" + log);
        }
        "#,
        &["1", "caught:close-boom|close,"],
    );
}

/// `yield*` return completion: a fulfilled primitive close result is the
/// specified TypeError (§7.4.6 step 8) and replaces the return completion.
#[test]
fn yield_star_return_primitive_close_is_type_error() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { return 7; }
            };
        };
        function* outer() { yield* iterable; }
        var it = outer();
        console.log(it.next().value);
        try {
            it.return(9);
            console.log("no-error");
        } catch (e) {
            console.log("type:" + (e instanceof TypeError));
        }
        "#,
        &["1", "type:true"],
    );
}

/// Async body throw with a rejecting async close: the outer async `catch`
/// must observe only the original body error, and the iterator closes exactly
/// once (§27.6.3.8 step 4.d original throw outranks close/Await errors).
#[test]
fn for_await_throw_rejected_close_outer_catch_gets_original_throw_once() {
    expect(
        r#"
        var closes = 0;
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    closes = closes + 1;
                    return Promise.reject("close-rejection");
                }
            };
        };
        async function run() {
            try {
                for await (var v of asyncIterable) { throw "body-error"; }
            } catch (e) {
                return "caught:" + e + "|" + closes;
            }
            return "unreachable";
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["caught:body-error|1"],
    );
}

/// Async close under a `throw` completion whose close promise rejects inside
/// an enclosing try/catch: the close rejection never reaches the catch as the
/// caught value (the original throw does), and the close runs exactly once.
#[test]
fn for_await_throw_rejected_close_does_not_leak_into_catch() {
    expect(
        r#"
        var closes = 0;
        var seen = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return {
                next: function () { return Promise.resolve({ value: 1, done: false }); },
                "return": function () {
                    closes = closes + 1;
                    return Promise.reject("close-should-not-be-caught");
                }
            };
        };
        async function run() {
            try {
                try {
                    for await (var v of asyncIterable) { throw "body-error"; }
                } catch (e) {
                    seen = seen + "inner:" + e + ";";
                    throw "rethrown";
                }
            } catch (e) {
                seen = seen + "outer:" + e;
            }
            return seen + "|" + closes;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["inner:body-error;outer:rethrown|1"],
    );
}

/// `yield*` throw completion: the finally-pad `IteratorClose` runs with
/// `throw_mode: true`, so the original thrown value outranks a throwing close
/// (§7.4.6 step 5.a), and the inner iterator is closed exactly once.
#[test]
fn yield_star_throw_close_error_original_throw_wins() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { closes = closes + 1; log = log + "close,"; throw "close-boom"; }
            };
        };
        function* outer() { yield* iterable; }
        var it = outer();
        console.log(it.next().value);
        try {
            it.throw("body-boom");
            console.log("no-error");
        } catch (e) {
            console.log("caught:" + e + "|" + log + "|" + closes);
        }
        "#,
        &["1", "caught:body-boom|close,|1"],
    );
}

/// A rejected `next()` promise propagates as a catchable rejection inside the
/// async function at the `Await(nextResult)` point (27.6.3 step 4), so the
/// body's own `try/catch` observes it and the loop terminates.
#[test]
fn for_await_next_rejection_is_catchable() {
    expect(
        r#"
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            return { next: function () { return Promise.reject("nope"); } };
        };
        async function run() {
            try {
                for await (var v of asyncIterable) { console.log("unreachable"); }
            } catch (e) {
                return "caught:" + e;
            }
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["caught:nope"],
    );
}

/// A non-async-iterable and non-iterable source is the GetAsyncIterator
/// TypeError (7.4.3 step 2/3), catchable inside the async body (the missing
/// `Symbol.asyncIterator` is followed by a missing `Symbol.iterator` on a
/// plain object, so the error is raised at loop entry, before any await).
#[test]
fn for_await_non_iterable_is_type_error() {
    expect(
        r#"
        async function run() {
            try {
                for await (var v of {}) { }
                return "unreachable";
            } catch (e) {
                return "type:" + (e instanceof TypeError);
            }
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["type:true"],
    );
}

/// `continue` in a `for await` loop keeps the iterator open; the loop runs to
/// natural completion without any `return()` call.
#[test]
fn for_await_continue_does_not_close() {
    expect(
        r#"
        var closes = 0;
        var seen = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: i > 3 }); },
                "return": function () { closes = closes + 1; return Promise.resolve({ done: true }); }
            };
        };
        async function run() {
            for await (var v of asyncIterable) {
                if (v === 2) { continue; }
                seen = seen + v;
            }
            return seen + "|" + closes;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["13|0"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-001 - generator abrupt completions (27.5.3.3 GeneratorResume,
// 27.5.3.4 GeneratorResumeAbrupt) and on-demand pacing of `for-of`.
// ---------------------------------------------------------------------------

/// `for-of` consumes a generator one step at a time: the body sees value 1
/// before the generator body produces 2 (never an eager materialisation).
#[test]
fn for_of_over_generator_is_demand_driven() {
    expect(
        r#"
        function* g() { console.log("g1"); yield 1; console.log("g2"); yield 2; }
        for (var v of g()) { console.log("body:" + v); }
        "#,
        &["g1", "body:1", "g2", "body:2"],
    );
}

/// `return(value)` on a suspended generator routes through the pending
/// `finally` exactly once and completes with the return argument
/// (27.5.3.4 step 4.b: the return completion is re-issued after the pad).
#[test]
fn generator_return_through_finally_completes_with_argument() {
    expect(
        r#"
        function* g() { try { yield 1; yield 2; } finally { console.log("fin"); } }
        var it = g();
        console.log(it.next().value);
        var r = it.return(7);
        console.log(r.value);
        console.log(r.done);
        "#,
        &["1", "fin", "7", "true"],
    );
}

/// `throw(e)` at a suspension point inside `try/catch/finally`: the catch
/// observes the injected value, its `return` completion runs the finally, and
/// the resulting IteratorResult is done with the handler's value.
#[test]
fn generator_throw_into_catch_then_finally_then_completion() {
    expect(
        r#"
        function* g() {
            try { yield 1; }
            catch (e) { console.log("catch:" + e); return "handled"; }
            finally { console.log("fin"); }
        }
        var it = g();
        console.log(it.next().value);
        var r = it.throw("boom");
        console.log(r.value);
        console.log(r.done);
        "#,
        &["1", "catch:boom", "fin", "handled", "true"],
    );
}

/// After a generator completes, `next()` keeps answering `{undefined, true}`
/// and `throw()` re-throws to the caller (27.5.3.3 step 3 / 27.5.3.4 step 3
/// completed-generator short circuits).
#[test]
fn generator_completed_next_and_throw_short_circuit() {
    expect(
        r#"
        function* g() { yield 1; }
        var it = g();
        console.log(it.next().value);
        console.log(it.next().done);
        var again = it.next();
        console.log(again.value === undefined);
        console.log(again.done);
        try { it.throw("late"); } catch (e) { console.log("threw:" + e); }
        "#,
        &["1", "true", "true", "true", "threw:late"],
    );
}

/// Re-entering a running generator is the 27.5.3.2 step 3 TypeError; the
/// generator body observes it as a catchable exception and keeps running.
#[test]
fn generator_reentry_while_running_is_type_error() {
    expect(
        r#"
        var it;
        function* g() {
            try { it.next(); }
            catch (e) { console.log("re-entry:" + (e instanceof TypeError)); }
            yield 1;
        }
        it = g();
        console.log(it.next().value);
        "#,
        &["re-entry:true", "1"],
    );
}

/// 27.5.1.5: a generator object's [[Prototype]] is the generator function's
/// `prototype` property, so a user-added method on `g.prototype` is reachable
/// from the generator instance; `[Symbol.iterator]` still answers `this`.
/// (The prototype-identity assertion avoids inspecting `g.prototype` itself:
/// this engine's `GetProp` on a Function is fine, but keeping the case to
/// instance behaviour keeps it independent of function-property internals.)
#[test]
fn generator_object_prototype_chain_is_function_prototype() {
    expect(
        r#"
        function* g() { yield 1; }
        g.prototype.extra = function () { return "x"; };
        var it = g();
        console.log(it.extra());
        console.log(it[Symbol.iterator]() === it);
        console.log(typeof it.next);
        "#,
        &["x", "true", "function"],
    );
}

/// `throw` before the first `next()` completes the generator without running
/// the body and surfaces the exception to the caller (27.5.3.4 step 2: the
/// suspendedStart generator is closed before any user code runs).
#[test]
fn generator_throw_before_start_never_runs_body() {
    expect(
        r#"
        var ran = false;
        function* g() { ran = true; yield 1; }
        var it = g();
        try { it.throw("early"); } catch (e) { console.log("threw:" + e); }
        console.log(ran);
        console.log(it.next().done);
        "#,
        &["threw:early", "false", "true"],
    );
}

/// A generator that returns without yielding completes on the first `next()`
/// with `{value, done: true}` (27.5.3.3 step 5: completion value becomes the
/// result value once the body finishes).
#[test]
fn generator_return_without_yield_completes_immediately() {
    expect(
        r#"
        function* g() { return "r"; }
        var it = g();
        var first = it.next();
        console.log(first.value);
        console.log(first.done);
        "#,
        &["r", "true"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-001 - 8.1.7.3 microtask checkpoint: FIFO ordering across
// independent chains, jobs enqueued during the drain, and the checkpoint
// running even when the script body throws.
// ---------------------------------------------------------------------------

/// Two independent `then` chains interleave strictly FIFO: the first two jobs
/// are a1 then b1; a2 and b2 only enqueue after their producers run, so the
/// observer planted as the fourth link of chain B sees a1,b1,a2,b2 — a
/// sequential (chain-at-a-time) scheduler would have produced a1,a2,b1,b2
/// (§27.2.2.1 reaction-job ordering through the single job queue).
///
/// Every handler returns a string: a handler's completion value resolves the
/// derived promise, and PromiseResolve reads `then` off the value (27.2.1.3
/// step 8), so a primitive return keeps the chain on the plain fulfilment
/// path this engine implements.
#[test]
fn microtask_independent_chains_interleave_fifo() {
    expect(
        r#"
        var log = "";
        Promise.resolve("a")
            .then(function () { log = log + "a1,"; return "a"; })
            .then(function () { log = log + "a2,"; return "a"; });
        Promise.resolve("b")
            .then(function () { log = log + "b1,"; return "b"; })
            .then(function () { log = log + "b2,"; return "b"; })
            .then(function () { console.log(log); return "b"; });
        "#,
        &["a1,b1,a2,b2,"],
    );
}

/// A job enqueued while the checkpoint is draining runs in the same
/// checkpoint, after the jobs already queued (the drain loops until empty).
#[test]
fn microtask_checkpoint_drains_jobs_enqueued_during_drain() {
    expect(
        r#"
        Promise.resolve("x").then(function () {
            Promise.resolve("y").then(function () { console.log("inner"); return "y"; });
            console.log("outer");
            return "x";
        });
        console.log("sync");
        "#,
        &["sync", "outer", "inner"],
    );
}

/// The checkpoint also runs when the script body itself throws: the job was
/// already queued, so its observable side effect precedes the caller seeing
/// the uncaught completion (the embedding performs the checkpoint on abrupt
/// script completion as well).
#[test]
fn microtask_checkpoint_runs_before_uncaught_throw_surfaces() {
    fails_with_trace(
        r#"
        Promise.resolve("x").then(function () { console.log("after-throw"); return "x"; });
        throw "boom";
        "#,
        ErrorKind::Thrown,
        &["after-throw"],
    );
}

/// `await` in a loop parks and resumes once per iteration through the queue,
/// so a synchronous append after the call lands before every continuation.
#[test]
fn await_loop_resumes_once_per_iteration() {
    expect(
        r#"
        var log = "";
        async function seq() {
            for (var i = 0; i < 3; i++) { await ("" + i); log = log + i; }
            return log;
        }
        seq().then(function (r) { console.log(r); return "done"; });
        log = log + "s,";
        "#,
        &["s,012"],
    );
}

/// An `await`-continuation and a `then` reaction queued in that order run in
/// that order: the async body's second half precedes the plain reaction.
#[test]
fn await_continuation_precedes_later_then_reaction() {
    expect(
        r#"
        var log = "";
        async function f() { log = log + "f1,"; await "0"; log = log + "f2,"; return "f"; }
        f().then(function () { return "ignored"; });
        Promise.resolve("t").then(function () { log = log + "t,"; return "t"; });
        Promise.resolve("z").then(function () { console.log(log); return "z"; });
        console.log("sync");
        "#,
        &["sync", "f1,f2,t,"],
    );
}

/// Postponement of `await` inside a `return`ed async function: `f()` resolves
/// only after the continuation, and the `then` observing it sees the value.
#[test]
fn async_return_value_observed_through_then() {
    expect(
        r#"
        async function f() { await "x"; return "v"; }
        f().then(function (r) { console.log(r); console.log("end"); return "e"; });
        "#,
        &["v", "end"],
    );
}

/// A rejection produced by a nested async call is caught by the awaiting
/// caller's own `try/catch` at the suspension point (27.6.3 step 4.c); its
/// handler completion ("caught:x") then fulfils the caller's promise.
#[test]
fn await_nested_async_rejection_caught_by_caller() {
    expect(
        r#"
        async function inner() { throw "x"; }
        async function outer() {
            try { await inner(); return "unreachable"; }
            catch (e) { return "caught:" + e; }
        }
        outer().then(function (r) { console.log(r); return "x"; });
        "#,
        &["caught:x"],
    );
}

/// Uncaught rejection at the checkpoint is not silently dropped: the settled
/// rejection has no handler, so the script completes without output — the
/// point is that no spurious success line appears and the run stays clean.
#[test]
fn unhandled_rejection_does_not_abort_the_script() {
    expect(
        r#"
        Promise.reject("unobserved");
        console.log("script-end");
        "#,
        &["script-end"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-001 - 27.2.1.3.2 Promise Resolve Functions: a primitive
// resolution value fulfils the promise directly; its `then` property is never
// read, so Number/Boolean/null/undefined completions settle normally.
// ---------------------------------------------------------------------------

/// An async function whose body completes with a primitive resolves its
/// promise with exactly that value (27.2.1.3.2 step 8: only an Object
/// resolution has `then` read; the former unconditional read turned these
/// completions into engine errors that broke the settling script).
#[test]
fn async_return_primitive_completions_fulfil_promise() {
    expect(
        r#"
        async function num() { return 42; }
        async function bool() { return false; }
        async function nul() { return null; }
        async function undef() { return undefined; }
        num().then(function (v) { console.log("num:" + v); return "a"; });
        bool().then(function (v) { console.log("bool:" + v); return "b"; });
        nul().then(function (v) { console.log("null:" + v); return "c"; });
        undef().then(function (v) { console.log("undef:" + v); return "d"; });
        "#,
        &["num:42", "bool:false", "null:null", "undef:undefined"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-002 - abrupt-completion ordering with `finally`: constructs are
// exited innermost-to-outermost (try/finally inside a loop runs the finally
// before IteratorClose; a try/finally enclosing a loop closes the loop before
// the finally). Node oracle for the same scripts matches every trace below.
// ---------------------------------------------------------------------------

/// Return inside `try/finally` inside `for-of`: finally runs first, then the
/// loop's IteratorClose runs exactly once before the return value is produced.
#[test]
fn for_of_try_finally_inside_loop_return_runs_finally_then_closes() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        function f() {
            for (var v of iterable) {
                try { log = log + "body,"; return "orig"; }
                finally { log = log + "fin,"; }
            }
            return "end";
        }
        console.log(f());
        console.log(log);
        "#,
        &["orig", "body,fin,close,"],
    );
}

/// A `return` inside `finally` replaces the pending return completion; the
/// loop still closes exactly once for the new completion.
#[test]
fn for_of_try_finally_return_override_closes_once_with_new_completion() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { closes = closes + 1; log = log + "close,"; return {}; }
            };
        };
        function f() {
            for (var v of iterable) {
                try { return "orig"; } finally { log = log + "fin,"; return "over"; }
            }
            return "end";
        }
        console.log(f());
        console.log(log + "|" + closes);
        "#,
        &["over", "fin,close,|1"],
    );
}

/// A `throw` inside `finally` replaces the pending return; the loop closes
/// exactly once with the throw completion priority (the finally throw wins
/// over the close throw, §7.4.6 step 5).
#[test]
fn for_of_try_finally_throw_override_closes_once_with_original_throw() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { closes = closes + 1; log = log + "close,"; throw "closeerr"; }
            };
        };
        function f() {
            try {
                for (var v of iterable) {
                    try { return "orig"; } finally { log = log + "fin,"; throw "finerr"; }
                }
            } catch (e) {
                log = log + "caught:" + e;
            }
        }
        f();
        console.log(log + "|" + closes);
        "#,
        &["fin,close,caught:finerr|1"],
    );
}

/// `break` inside `try/finally` inside `for-of`: the finally runs before the
/// loop closes its iterator, and the close error (if any) propagates out of
/// the loop itself rather than back into its own catch pad.
#[test]
fn for_of_break_inside_try_finally_runs_finally_then_closes_once() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { closes = closes + 1; log = log + "close,"; return {}; }
            };
        };
        for (var v of iterable) {
            try { log = log + "body,"; break; }
            finally { log = log + "fin,"; }
        }
        console.log(log + "|" + closes);
        "#,
        &["body,fin,close,|1"],
    );
}

/// `continue` inside `try/finally` inside `for-of`: each iteration runs the
/// finally before continuing; the final `break` closes the iterator once.
#[test]
fn for_of_continue_inside_try_finally_runs_finally_then_break_closes() {
    expect(
        r#"
        var log = "";
        var closes = 0;
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: i > 3 }; },
                "return": function () { closes = closes + 1; log = log + "close,"; return {}; }
            };
        };
        for (var v of iterable) {
            try {
                log = log + v + ",";
                if (v < 3) { continue; }
                break;
            } finally {
                log = log + "fin,";
            }
        }
        console.log(log + "|" + closes);
        "#,
        &["1,fin,2,fin,3,fin,close,|1"],
    );
}

/// `break outer` with an inner loop inside a try/finally inside the outer
/// loop: inner close, then the finally, then outer close (Node oracle
/// `inner-close,fin,outer-close`).
#[test]
fn for_of_nested_break_outer_with_inner_try_finally_orders_closes_and_finally() {
    expect(
        r#"
        var log = "";
        function make(name) {
            return {
                next: function () { return { value: 1, done: false }; },
                "return": function () { log = log + name + "-close,"; return {}; }
            };
        }
        var outer = {};
        outer[Symbol.iterator] = function () { return make("outer"); };
        var inner = {};
        inner[Symbol.iterator] = function () { return make("inner"); };
        outerLoop: for (var x of outer) {
            try {
                for (var y of inner) { break outerLoop; }
            } finally {
                log = log + "fin,";
            }
        }
        console.log(log);
        "#,
        &["inner-close,fin,outer-close,"],
    );
}

/// Async `return` with `finally` inside `for await`: the finally runs first,
/// then the VM awaits the close promise before the function settles (Node
/// oracle: `done|start,try,fin,close-called,close-awaited`).
#[test]
fn for_await_return_with_inner_finally_awaits_close_after_finally() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () {
                    log = log + "close-called,";
                    return Promise.resolve("x").then(function () {
                        log = log + "close-awaited,";
                        return {};
                    });
                }
            };
        };
        async function f() {
            log = log + "start,";
            for await (var v of asyncIterable) {
                try { log = log + "try,"; return "done"; } finally { log = log + "fin,"; }
            }
            return "unreachable";
        }
        f().then(function (r) { console.log(r + "|" + log); return "x"; });
        "#,
        &["done|start,try,fin,close-called,close-awaited,"],
    );
}

/// Async `return` through a `try/finally` enclosing `for await`: the loop's
/// awaited close settles before the enclosing finally runs (Node oracle:
/// `done|start,try,close-called,close-awaited,fin`).
#[test]
fn for_await_return_through_enclosing_finally_awaits_close_before_finally() {
    expect(
        r#"
        var log = "";
        var asyncIterable = {};
        asyncIterable[Symbol.asyncIterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
                "return": function () {
                    log = log + "close-called,";
                    return Promise.resolve("x").then(function () {
                        log = log + "close-awaited,";
                        return {};
                    });
                }
            };
        };
        async function f() {
            log = log + "start,";
            try {
                for await (var v of asyncIterable) { log = log + "try,"; return "done"; }
            } finally {
                log = log + "fin,";
            }
            return "unreachable";
        }
        f().then(function (r) { console.log(r + "|" + log); return "x"; });
        "#,
        &["done|start,try,close-called,close-awaited,fin,"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-002 / REQ-BAOJS-001 - PromiseResolve trap-aware `then`
// assimilation for async close results, and iterator-protocol GetMethod /
// result-object checks.
// ---------------------------------------------------------------------------

/// An async close whose `return()` returns a Proxy thenable: `PromiseResolve`
/// observes `then` through the proxy `get` trap, the callable `then` runs
/// through ResolveThenableJob with resolve/reject, and the close resumes only
/// after that resolution settles.
#[test]
fn for_await_break_close_proxy_thenable_get_trap_is_awaited() {
    expect(
        r#"
        var log = "";
        var thenReads = 0;
        var thenCalls = 0;
        var iterable = {};
        iterable[Symbol.asyncIterator] = function () {
          var i = 0;
          return {
            next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
            "return": function () {
              return new Proxy({}, {
                get: function (t, key) {
                  if (key === "then") {
                    thenReads = thenReads + 1;
                    log = log + "then-read,";
                    return function (resolve, reject) {
                      thenCalls = thenCalls + 1;
                      log = log + "then-call,";
                      resolve({});
                    };
                  }
                  return t[key];
                }
              });
            }
          };
        };
        async function run() {
          for await (var v of iterable) {
            log = log + "v" + v + ",";
            break;
          }
          log = log + "after";
          return log + "|" + thenReads + "|" + thenCalls;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["v1,then-read,then-call,after|1|1"],
    );
}

/// A Proxy close thenable whose `get` trap throws on `then` makes
/// PromiseResolve reject; a `break` or `return` close must reject the async
/// function's promise with that error (exactly once each).
#[test]
fn for_await_break_and_return_proxy_then_get_throw_rejects() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.asyncIterator] = function () {
          return {
            next: function () { return Promise.resolve({ value: 1, done: false }); },
            "return": function () {
              return new Proxy({}, {
                get: function (t, key) {
                  if (key === "then") { throw "then-boom"; }
                  return t[key];
                }
              });
            }
          };
        };
        async function onBreak() {
          for await (var v of iterable) { break; }
          return "unreachable";
        }
        async function onReturn() {
          for await (var v of iterable) { return "done"; }
          return "unreachable";
        }
        onBreak().then(
          function (r) { console.log("fulfilled:" + r); return "a"; },
          function (e) { console.log("break-rejected:" + e); return "b"; }
        );
        onReturn().then(
          function (r) { console.log("fulfilled:" + r); return "c"; },
          function (e) { console.log("return-rejected:" + e); return "d"; }
        );
        "#,
        &["break-rejected:then-boom", "return-rejected:then-boom"],
    );
}

/// Under an original body `throw`, a Proxy close thenable whose `get` trap
/// throws on `then` is subordinate to the original throw: the body error
/// wins, the iterator closes exactly once, and the catch sees only the body
/// error.
#[test]
fn for_await_throw_proxy_then_get_throw_original_throw_wins_once() {
    expect(
        r#"
        var closes = 0;
        var iterable = {};
        iterable[Symbol.asyncIterator] = function () {
          return {
            next: function () { return Promise.resolve({ value: 1, done: false }); },
            "return": function () {
              closes = closes + 1;
              return new Proxy({}, {
                get: function (t, key) {
                  if (key === "then") { throw "then-boom"; }
                  return t[key];
                }
              });
            }
          };
        };
        async function run() {
          try {
            for await (var v of iterable) { throw "body-error"; }
          } catch (e) {
            return "caught:" + e + "|" + closes;
          }
          return "unreachable";
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["caught:body-error|1"],
    );
}

/// Nested async closes returning Proxy thenables: inner close's thenable is
/// observed/awaited before the outer close's thenable, each close runs once,
/// and the loop exits only after both resolve.
#[test]
fn nested_for_await_proxy_thenable_closes_inner_first_exactly_once() {
    expect(
        r#"
        var log = "";
        var outerCloses = 0;
        var innerCloses = 0;
        function make(name) {
          var i = 0;
          return {
            next: function () { i = i + 1; return Promise.resolve({ value: i, done: false }); },
            "return": function () {
              if (name === "outer") { outerCloses = outerCloses + 1; }
              else { innerCloses = innerCloses + 1; }
              return new Proxy({}, {
                get: function (t, key) {
                  if (key === "then") {
                    log = log + "then-" + name + "-get,";
                    return function (resolve, reject) {
                      log = log + "then-" + name + "-call,";
                      resolve({});
                    };
                  }
                  return t[key];
                }
              });
            }
          };
        }
        var outer = {};
        outer[Symbol.asyncIterator] = function () { return make("outer"); };
        var inner = {};
        inner[Symbol.asyncIterator] = function () { return make("inner"); };
        async function run() {
          outerLoop: for await (var a of outer) {
            for await (var b of inner) {
              log = log + "v,";
              break outerLoop;
            }
          }
          log = log + "after";
          return log + "|outer=" + outerCloses + "|inner=" + innerCloses;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["v,then-inner-get,then-inner-call,then-outer-get,then-outer-call,after|outer=1|inner=1"],
    );
}

/// GetIterator GetMethod: a `null` or non-callable `Symbol.iterator` method
/// is the specified TypeError, catchable inside an enclosing handler.
#[test]
fn for_of_null_or_noncallable_iterator_method_is_type_error() {
    expect(
        r#"
        var out = "";
        var nullObj = {};
        nullObj[Symbol.iterator] = null;
        var nonCallable = {};
        nonCallable[Symbol.iterator] = 42;
        try {
            for (var x of nullObj) { out = out + "null-body,"; }
        } catch (e) {
            out = out + "null:" + (e instanceof TypeError) + ",";
        }
        try {
            for (var y of nonCallable) { out = out + "nc-body,"; }
        } catch (e) {
            out = out + "noncallable:" + (e instanceof TypeError);
        }
        console.log(out);
        "#,
        &["null:true,noncallable:true"],
    );
}

/// GetIterator: the `Symbol.iterator` method's call result must be an Object;
/// a primitive result is the specified TypeError rather than a later engine
/// gap error.
#[test]
fn for_of_iterator_method_primitive_result_is_type_error() {
    expect(
        r#"
        var iterable = {};
        iterable[Symbol.iterator] = function () { return 7; };
        try {
            for (var v of iterable) { console.log("unreachable"); }
        } catch (e) {
            console.log("type:" + (e instanceof TypeError));
        }
        "#,
        &["type:true"],
    );
}

/// IteratorNext reads `next` through the proxy-aware [[Get]] path and checks
/// the call result is an Object: a Proxy iterator's `get` trap supplies both
/// `next` and the absent `return`; a primitive next result is a TypeError.
#[test]
fn for_of_proxy_iterator_next_get_trap_and_primitive_result_is_type_error() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            return new Proxy({}, {
                get: function (t, key) {
                    if (key === "next") {
                        log = log + "next-get,";
                        return function () { return { value: 7, done: false }; };
                    }
                    return t[key];
                }
            });
        };
        for (var v of iterable) {
            log = log + "v" + v + ",";
            break;
        }
        var bad = {};
        bad[Symbol.iterator] = function () {
            return new Proxy({}, {
                get: function (t, key) {
                    if (key === "next") {
                        return function () { return 5; };
                    }
                    return t[key];
                }
            });
        };
        try { for (var w of bad) { log = log + "unreachable,"; } }
        catch (e) { log = log + "type:" + (e instanceof TypeError); }
        console.log(log);
        "#,
        &["next-get,v7,type:true"],
    );
}

/// GetAsyncIterator GetMethod: `null` and `undefined` async methods are both
/// absent and adopt the synchronous iterator protocol (`Symbol.iterator`); a
/// non-nullish non-callable `Symbol.asyncIterator` is a TypeError and must not
/// fall back.
#[test]
fn for_await_async_iterator_noncallable_is_type_error_and_null_falls_back() {
    expect(
        r#"
        async function run() {
            var out = "";
            function syncIterable() {
                var o = {};
                o[Symbol.asyncIterator] = undefined;
                o[Symbol.iterator] = function () {
                    var i = 0;
                    return { next: function () { i = i + 1; return { value: i, done: i > 1 }; } };
                };
                return o;
            }
            var nullAsync = {};
            nullAsync[Symbol.asyncIterator] = null;
            nullAsync[Symbol.iterator] = function () {
                var i = 0;
                return { next: function () { i = i + 1; return { value: 99, done: i > 1 }; } };
            };
            var numericAsync = {};
            numericAsync[Symbol.asyncIterator] = 5;
            numericAsync[Symbol.iterator] = function () {
                var i = 0;
                return { next: function () { i = i + 1; return { value: 99, done: i > 1 }; } };
            };
            try { for await (var v of nullAsync) { out = out + "null-body:" + v + ","; } }
            catch (e) { out = out + "null-type:" + (e instanceof TypeError) + ";"; }
            try { for await (var v of numericAsync) { out = out + "num-body:" + v + ","; } }
            catch (e) { out = out + "num-type:" + (e instanceof TypeError) + ";"; }
            for await (var v of syncIterable()) { out = out + "sync:" + v + ","; }
            return out;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["null-body:99,num-type:true;sync:1,"],
    );
}

/// 7.4.3 GetAsyncIterator: a `null` `Symbol.asyncIterator` is absent by
/// GetMethod, so the source falls back to a valid synchronous `Symbol.iterator`
/// and CreateAsyncFromSyncIterator exhausts it normally.
#[test]
fn for_await_async_iterator_null_falls_back_to_sync_iterator_to_exhaustion() {
    expect(
        r#"
        var log = "";
        var source = {};
        source[Symbol.asyncIterator] = null;
        source[Symbol.iterator] = function () {
            var i = 0;
            return { next: function () { i = i + 1; return { value: i, done: i > 2 }; } };
        };
        async function run() {
            for await (var v of source) { log = log + v + ","; }
            return "done";
        }
        run().then(function (r) { console.log(log); console.log(r); return "x"; });
        "#,
        &["1,2,", "done"],
    );
}

/// GetAsyncIterator: both the async method and the synchronous fallback
/// method must return an Object; primitive results are TypeErrors.
#[test]
fn for_await_async_iterator_method_primitive_result_is_type_error() {
    expect(
        r#"
        async function run() {
            var out = "";
            var badAsync = {};
            badAsync[Symbol.asyncIterator] = function () { return 5; };
            var badSync = {};
            badSync[Symbol.asyncIterator] = undefined;
            badSync[Symbol.iterator] = function () { return 6; };
            try { for await (var v of badAsync) { out = out + "a-body,"; } }
            catch (e) { out = out + "async:" + (e instanceof TypeError) + ","; }
            try { for await (var v of badSync) { out = out + "s-body,"; } }
            catch (e) { out = out + "sync:" + (e instanceof TypeError); }
            return out;
        }
        run().then(function (r) { console.log(r); return "x"; });
        "#,
        &["async:true,sync:true"],
    );
}

/// `break` out of `for-of` nested in an enclosing `try/finally`: the loop
/// closes before the finally (try/finally encloses the loop statement).
#[test]
fn for_of_break_through_enclosing_finally_closes_before_finally() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            var i = 0;
            return {
                next: function () { i = i + 1; return { value: i, done: false }; },
                "return": function () { log = log + "close,"; return {}; }
            };
        };
        try {
            for (var v of iterable) { break; }
        } finally {
            log = log + "finally,";
        }
        console.log(log);
        "#,
        &["close,finally,"],
    );
}

/// A close error from a `return` inside a loop nested in `try/finally`:
/// the close error propagates into the enclosing finally, which still runs
/// once, and then reaches the outer catch.
#[test]
fn for_of_return_enclosing_finally_close_error_runs_finally_then_catches() {
    expect(
        r#"
        var log = "";
        var iterable = {};
        iterable[Symbol.iterator] = function () {
            return {
                next: function () { return { value: 1, done: false }; },
                "return": function () { log = log + "close,"; throw "closeerr"; }
            };
        };
        function f() {
            try {
                try {
                    for (var v of iterable) { return "orig"; }
                } finally {
                    log = log + "finally,";
                }
            } catch (e) {
                log = log + "caught:" + e;
            }
            return "end";
        }
        console.log(f());
        console.log(log);
        "#,
        &["end", "close,finally,caught:closeerr"],
    );
}
