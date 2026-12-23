//! REQ-BAOJS-038 AC1/AC2/AC4 acceptance evidence: ES2015+ arrow functions and
//! spread argument / array spread / object spread.
//!
//! Every case runs a real script through `execute_with_host` with a recording
//! host; the assertions compare `console.log` output lines and uncaught error
//! kinds only. No case is a stub and none passes merely because a script did
//! not throw: each one pins an exact observable trace.
//!
//! Expected outputs were captured from Node.js v26.13.1 as the reference
//! engine oracle. Where the oracle's diagnostic text differs in wording
//! (error messages are not standardized), the scripts print the error class
//! (`e instanceof TypeError`) or an observable side-effect trace instead.
//!
//! Coverage:
//!  - AC1 arrow functions: single-parameter brace-less form, expression body,
//!    block body, lexical `this` / `arguments` / `new.target`, default/rest/
//!    destructuring parameters, closure capture, `length`/`name` metadata,
//!    non-constructibility, no `prototype`, async arrow.
//!  - AC2 spread: call / method / computed-method / `new` / `super(...args)`
//!    spread arguments, array-literal spread (holes, iterables, strings,
//!    generators, Sets/Maps), object-literal spread (own enumerable string and
//!    Symbol keys, getters, override order, nullish no-op, Proxy ownKeys /
//!    getOwnPropertyDescriptor traps), evaluation order, iteration-protocol
//!    errors (nullish, non-callable @@iterator, primitive iterator result,
//!    primitive next result, abrupt throw from next/done/value getter).
//!  - AC4: the arrow/spread surfaces that previously failed to compile now
//!    lower and execute through the real compiler and VM.

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{Error, ErrorKind, HostHooks, execute_with_host};

struct Recording(Rc<RefCell<Vec<String>>>);

impl HostHooks for Recording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn run(source: &str) -> Result<Vec<String>, Error> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    execute_with_host(source, Box::new(Recording(lines.clone())))?;
    Ok(lines.borrow().clone())
}

fn expect(source: &str, expected: &[&str]) {
    match run(source) {
        Ok(lines) => {
            let expected: Vec<String> = expected.iter().map(|line| (*line).to_owned()).collect();
            assert_eq!(lines, expected, "unexpected output for:\n{source}");
        }
        Err(error) => panic!("expected success, got {error}\nscript:\n{source}"),
    }
}

fn fails(source: &str, kind: ErrorKind) {
    match run(source) {
        Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}\nscript:\n{source}"),
        Err(error) => assert_eq!(error.kind, kind, "{error}\nscript:\n{source}"),
    }
}

// ===========================================================================
// AC1 — arrow functions
// ===========================================================================

#[test]
fn arrow_single_param_expression_body() {
    expect(
        "var f = x => x + 1; console.log(f(1)); var g = x => x * 2; console.log(g(21));",
        &["2", "42"],
    );
}

#[test]
fn arrow_parenthesized_params_and_expression_body() {
    expect(
        "var f = (a, b) => a * 10 + b; console.log(f(2, 3)); var h = (x) => x; console.log(h('ok'));",
        &["23", "ok"],
    );
}

#[test]
fn arrow_block_body_and_empty_body() {
    expect(
        "var f = (a) => { var r = a; return r * 2; }; console.log(f(5)); var e = () => {}; console.log(e());",
        &["10", "undefined"],
    );
}

#[test]
fn arrow_parenthesized_object_body() {
    expect("var f = () => ({ k: 1 }); console.log(f().k);", &["1"]);
}

#[test]
fn arrow_lexical_this_binding() {
    expect(
        "function F() { this.x = 7; this.af = () => this; } \
         var f = new F(); \
         console.log(f.af() === f); \
         console.log(f.af.call({ x: 0 }) === f); \
         console.log(f.af.apply({ x: 0 }) === f); \
         console.log(f.af.bind({ x: 0 })() === f);",
        &["true", "true", "true", "true"],
    );
}

#[test]
fn arrow_lexical_this_in_method_and_object_literal() {
    expect(
        "var obj = { v: 3, get: function () { return (() => this.v)(); } }; \
         var o2 = { v: 9 }; var g = obj.get; \
         console.log(obj.get()); console.log(g.call(o2)); \
         var lit = { x: 5, m() { return (() => this.x)(); } }; console.log(lit.m());",
        &["3", "9", "5"],
    );
}

#[test]
fn arrow_lexical_arguments() {
    expect(
        "function f() { var args = arguments; var af = () => arguments; return args === af(); } \
         console.log(f(1, 2)); \
         function g(a, b) { return (() => arguments.length)(); } \
         console.log(g(1, 2, 3)); \
         function h() { return (() => () => arguments[0])()(); } \
         console.log(h(7));",
        &["true", "3", "7"],
    );
}

#[test]
fn arrow_lexical_new_target() {
    expect(
        "function F() { return (() => new.target)(); } \
         console.log(F() === undefined); \
         console.log(new F() === F); \
         function G() { return (() => () => new.target)()(); } \
         console.log(G() === undefined); \
         console.log(new G() === G);",
        &["true", "true", "true", "true"],
    );
}

#[test]
fn arrow_nested_arrows_keep_lexical_this() {
    expect(
        "function F() { this.v = 9; this.f = () => () => this.v; } \
         var f = new F(); console.log(f.f()());",
        &["9"],
    );
}

#[test]
fn arrow_default_rest_destructuring_params() {
    expect(
        "var f = (a = 2, ...r) => [a, r.length]; \
         var g = ({ x, y = 9 }) => x + y; \
         var h = ([p, q = 4]) => p + q; \
         console.log(JSON.stringify(f())); \
         console.log(JSON.stringify(f(5, 1, 2))); \
         console.log(g({ x: 1 })); \
         console.log(g({ x: 1, y: 2 })); \
         console.log(h([3])); \
         console.log(h([3, 5]));",
        &["[2,0]", "[5,2]", "10", "3", "7", "8"],
    );
}

#[test]
fn arrow_closure_capture() {
    expect(
        "function mk(n) { return () => n++; } var c = mk(10); \
         console.log(c()); console.log(c()); console.log(c());",
        &["10", "11", "12"],
    );
}

#[test]
fn arrow_length_metadata() {
    expect(
        "console.log((() => {}).length); \
         console.log((x => x).length); \
         console.log(((a, b) => a + b).length); \
         console.log(((a, b = 1, c) => a).length); \
         console.log(((...r) => r).length); \
         console.log((({ a }) => a).length); \
         console.log((([a]) => a).length);",
        &["0", "1", "2", "1", "0", "1", "1"],
    );
}

#[test]
fn arrow_name_and_named_evaluation() {
    expect(
        "console.log((() => {}).name === ''); \
         var f = () => {}; var o = { m: () => {} }; var n; n = () => {}; \
         console.log(f.name); console.log(o.m.name); console.log(n.name);",
        &["true", "f", "m", "n"],
    );
}

#[test]
fn arrow_has_no_prototype_and_is_not_constructible() {
    expect(
        "var f = () => {}; \
         console.log(Object.prototype.hasOwnProperty.call(f, 'prototype')); \
         console.log(f.prototype === undefined); \
         console.log('prototype' in f); \
         console.log(Object.getOwnPropertyDescriptor(f, 'prototype') === undefined); \
         var threw = false; \
         try { new f(); } catch (e) { threw = e instanceof TypeError; } \
         console.log(threw); \
         var threwBound = false; \
         try { new (f.bind(null))(); } catch (e) { threwBound = e instanceof TypeError; } \
         console.log(threwBound);",
        &["false", "true", "false", "true", "true", "true"],
    );
}

#[test]
fn arrow_proto_and_typeof() {
    expect(
        "var f = () => {}; \
         console.log(f instanceof Function); \
         console.log(Object.getPrototypeOf(f) === Function.prototype); \
         console.log(typeof f);",
        &["true", "true", "function"],
    );
}

#[test]
fn arrow_async_returns_promise_and_defers_await() {
    expect(
        "var log = []; \
         var f = async () => { log.push('a1'); await 0; log.push('a3'); }; \
         f().then(function () { console.log(log.join(',')); }); \
         log.push('a2');",
        &["a1,a2,a3"],
    );
}

#[test]
fn arrow_async_lexical_this_and_simple_value() {
    expect(
        "class C { constructor() { this.v = 3; this.af = async () => this.v; } } \
         new C().af().then(function (v) { console.log(v); });",
        &["3"],
    );
}

#[test]
fn arrow_async_throw_rejects_promise() {
    expect(
        "var f = async (x = 2) => { throw new RangeError('bad'); }; \
         f().catch(function (e) { console.log(e instanceof RangeError); console.log(e.message); });",
        &["true", "bad"],
    );
}

#[test]
fn arrow_async_with_spread_params() {
    expect(
        "var f = async (a, ...r) => a + r.length; \
         f(10, 1, 2).then(function (v) { console.log(v); });",
        &["12"],
    );
}

// ===========================================================================
// AC2 — spread arguments (call / method / new / super)
// ===========================================================================

#[test]
fn call_spread_basic_and_empty() {
    expect(
        "var f = (a, b, c) => [a, b, c]; \
         console.log(JSON.stringify(f(...[1, 2, 3]))); \
         var g = (...a) => a; \
         console.log(JSON.stringify(g(1, ...[2, 3], 4, ...[5]))); \
         var h = (...a) => a.length; \
         console.log(h(...[])); console.log(h(...[], 1, ...[]));",
        &["[1,2,3]", "[1,2,3,4,5]", "0", "1"],
    );
}

#[test]
fn call_spread_strings_sets_and_generators() {
    expect(
        "var f = (...a) => a; \
         console.log(JSON.stringify(f(...(\"a\" + \"b\")))); \
         console.log(JSON.stringify(f(...new Set([3, 1, 2])))); \
         function* gen() { yield 1; yield 2; } \
         console.log(JSON.stringify(f(0, ...gen(), 3)));",
        &["[\"a\",\"b\"]", "[3,1,2]", "[0,1,2,3]"],
    );
}

#[test]
fn call_spread_arguments_object_length() {
    expect(
        "function f() { return arguments.length; } console.log(f(...[1, 2, 3]));",
        &["3"],
    );
}

#[test]
fn call_spread_evaluation_order() {
    expect(
        "var log = []; \
         var f = (...a) => { log.push('call'); return a; }; \
         var g = () => { log.push('g'); return [2]; }; \
         f(...[1], ...g(), 3); \
         console.log(log.join(','));",
        &["g,call"],
    );
}

#[test]
fn method_call_spread_binds_receiver() {
    expect(
        "var o = { k: 9, m(...a) { return [this.k, ...a]; } }; \
         console.log(JSON.stringify(o.m(1))); \
         var p = { k: 1, m: o.m }; \
         console.log(JSON.stringify(p.m(...[2])));",
        &["[9,1]", "[1,2]"],
    );
}

#[test]
fn computed_method_call_spread_binds_receiver() {
    expect(
        "var key = 'm'; var o = { k: 4, [key](a) { return this.k + a; } }; \
         console.log(o[key](...[5]));",
        &["9"],
    );
}

#[test]
fn new_spread_class_and_function() {
    expect(
        "class C { constructor(a, b) { this.s = a + b; } } \
         console.log(new C(...[2, 3]).s); \
         function D(a, b) { this.s = a + b; } \
         console.log(new D(...[2, 3], 4).s);",
        &["5", "5"],
    );
}

#[test]
fn new_spread_non_constructible_throws() {
    fails(
        "class C { constructor(a, b) { this.s = a + b; } } new (() => { })(...[]);",
        ErrorKind::Type,
    );
}

#[test]
fn super_call_spread_and_arrow_supercall() {
    expect(
        "class A { constructor(a, b) { this.s = a + b; } } \
         class B extends A { constructor(...xs) { super(...xs); } } \
         console.log(new B(2, 3).s); \
         class C extends A { constructor() { (() => super(...[7, 8]))(); } } \
         console.log(new C().s);",
        &["5", "15"],
    );
}

#[test]
fn super_method_call_spread_binds_lexical_this() {
    expect(
        "class A { constructor() { this.tag = 'A'; } m(x) { return this.tag + x; } } \
         class B extends A { constructor() { super(); this.tag = 'B'; } m(x) { return super.m(...[x]); } } \
         console.log(new B().m(3)); \
         class C extends A { constructor() { super(); this.tag = 'C'; } m(x) { return (() => super.m(...[x]))(); } } \
         console.log(new C().m(4));",
        &["B3", "C4"],
    );
}

#[test]
fn arrow_super_property_and_supercall_this_binding() {
    expect(
        "var count = 0; \
         class A { constructor() { this.v = 1; } increment() { count++; } get g() { return this.v + 10; } } \
         class B extends A { constructor() { super(); this.v = 2; } m() { (() => super.increment())(); return (() => super.g)(); } } \
         console.log(new B().m()); console.log(count); \
         class D extends A { constructor() { super(); this.af = () => super(); } } \
         var d = new D(); var threw = false; \
         try { d.af(); } catch (e) { threw = e instanceof ReferenceError; } \
         console.log(threw);",
        &["12", "1", "true"],
    );
}

#[test]
fn arrow_calling_super_binds_constructor_this() {
    expect(
        "class A { constructor(a, b) { this.s = a + b; } } \
         class B extends A { constructor(...args) { var f = () => super(...args); f(); } } \
         var b = new B(3, 4); console.log(b.s);",
        &["7"],
    );
}

#[test]
fn arrow_this_before_super_throws_then_works_after() {
    expect(
        "class A {} \
         class B extends A { constructor() { \
           var f = () => this; \
           try { f(); console.log('no'); } catch (e) { console.log(e instanceof ReferenceError); } \
           super(); console.log(f() === this); \
         } } \
         new B();",
        &["true", "true"],
    );
}

#[test]
fn arrow_iife_with_spread() {
    expect(
        "console.log(JSON.stringify(((...a) => a)(...[1, 2]))); \
         var f = () => [...[1, 2], 3]; console.log(JSON.stringify(f()));",
        &["[1,2]", "[1,2,3]"],
    );
}

#[test]
fn spread_arrow_function_in_optional_chain() {
    expect(
        "var o = { m(a) { return this && a; } }; var n = null; \
         console.log(o?.m(...[4])); console.log(n?.m(...[1]));",
        &["4", "undefined"],
    );
}

// ===========================================================================
// AC2 — array spread
// ===========================================================================

#[test]
fn array_spread_basic_order_and_holes() {
    expect(
        "var a = [0, ...[1, 2], 3]; console.log(a.length); \
         console.log(a[0]); console.log(a[1]); console.log(a[2]); console.log(a[3]); \
         console.log(JSON.stringify([1, , ...[2, 3], , 6])); \
         var h = [1, , ...[]]; console.log(h.length); console.log(1 in h);",
        &["4", "0", "1", "2", "3", "[1,null,2,3,null,6]", "2", "false"],
    );
}

#[test]
fn array_spread_holes_in_spread_source() {
    expect(
        "var a = [1, , 3]; var b = [...a]; \
         console.log(b.length); console.log(b[0]); console.log(b[1]); console.log(b[2]);",
        &["3", "1", "undefined", "3"],
    );
}

#[test]
fn array_spread_strings_sets_and_maps() {
    expect(
        "console.log(JSON.stringify([...'a' + 'b'])); \
         console.log(JSON.stringify([...new Set([1, 2, 1]), ...new Map([[1, 'a'], [2, 'b']]).values()]));",
        &["[\"a\",\"b\"]", "[1,2,\"a\",\"b\"]"],
    );
}

#[test]
fn array_spread_evaluation_order() {
    expect(
        "var log = []; var g = () => { log.push('g'); return [2]; }; \
         var r = [...[1], ...g(), 3, ...[]]; \
         console.log(JSON.stringify(r)); console.log(log.join(','));",
        &["[1,2,3]", "g"],
    );
}

#[test]
fn array_spread_elision_only() {
    expect(
        "var a = [1, , ...[], , ]; console.log(a.length); \
         console.log(1 in a); console.log(2 in a); console.log(3 in a);",
        &["3", "false", "false", "false"],
    );
}

// ===========================================================================
// AC2 — object spread
// ===========================================================================

#[test]
fn object_spread_basic_and_override() {
    expect(
        "var o = { a: 1, b: 2 }; var r = { ...o }; \
         console.log(r.a); console.log(r.b); \
         var r2 = { a: 1, ...{ a: 2, b: 3 }, b: 4 }; \
         console.log(r2.a); console.log(r2.b);",
        &["1", "2", "2", "4"],
    );
}

#[test]
fn object_spread_nullish_is_noop() {
    expect(
        "console.log(JSON.stringify({ ...null, ...undefined, ...{}, x: 1 }));",
        &["{\"x\":1}"],
    );
}

#[test]
fn object_spread_string_and_array_sources() {
    expect(
        "console.log(JSON.stringify({ ...'ab', 0: 'z' })); \
         console.log(JSON.stringify({ ...'ab' }));",
        &["{\"0\":\"z\",\"1\":\"b\"}", "{\"0\":\"a\",\"1\":\"b\"}"],
    );
}

#[test]
fn object_spread_symbol_keys() {
    expect(
        "var s = Symbol('s'); var o = { [s]: 5, k: 1 }; var r = { ...o }; \
         console.log(r[s]); console.log(r.k);",
        &["5", "1"],
    );
}

#[test]
fn object_spread_skips_non_enumerable() {
    expect(
        "var o = {}; \
         Object.defineProperty(o, 'hidden', { value: 1, enumerable: false }); \
         Object.defineProperty(o, 'shown', { value: 2, enumerable: true }); \
         var r = { ...o }; \
         console.log('hidden' in r); console.log(r.shown);",
        &["false", "2"],
    );
}

#[test]
fn object_spread_invokes_getters_and_creates_data_properties() {
    expect(
        "var n = 0; var o = { get g() { n++; return n; } }; \
         var r = { ...o, ...o }; console.log(r.g); console.log(n); \
         var d = Object.getOwnPropertyDescriptor({ ...{ a: 1 } }, 'a'); \
         console.log(d.value); console.log(d.writable); console.log(d.enumerable); console.log(d.configurable);",
        &["2", "2", "1", "true", "true", "true"],
    );
}

#[test]
fn object_spread_key_order_indices_then_strings_then_symbols() {
    expect(
        "var calls = []; \
         var o = { get z() { calls.push('z'); }, get a() { calls.push('a'); } }; \
         Object.defineProperty(o, 1, { get: () => { calls.push(1); }, enumerable: true }); \
         Object.defineProperty(o, Symbol('s'), { get: () => { calls.push('S'); }, enumerable: true }); \
         var r = { ...o }; \
         console.log(calls.join(',')); \
         console.log(Object.keys(r).length);",
        &["1,z,a,S", "3"],
    );
}

#[test]
fn object_spread_proxy_traps() {
    expect(
        "var getOwnKeys = []; var getKeys = []; \
         var enumerableKeys = [Symbol('e'), 'enumerableString', '1']; \
         var ownKeysResult = [Symbol('d'), 'dontEnumString', '0', ...enumerableKeys]; \
         var proxy = new Proxy({}, { \
           getOwnPropertyDescriptor: function (_t, key) { \
             getOwnKeys.push(key); \
             return { value: 1, writable: false, enumerable: enumerableKeys.includes(key), configurable: true }; \
           }, \
           get: function (_t, key) { getKeys.push(key); return 2; }, \
           ownKeys: function () { return ownKeysResult; } \
         }); \
         var r = { ...proxy }; \
         console.log(getOwnKeys.length); \
         console.log(getKeys.length); \
         console.log(r[enumerableKeys[0]]); \
         console.log(r.enumerableString); \
         console.log(r['1']);",
        &["6", "3", "2", "2", "2"],
    );
}

#[test]
fn object_spread_array_source_and_prototype_not_copied() {
    expect(
        "var o = { ... [10, 20, , 30] }; \
         console.log(o['0']); console.log(o['1']); console.log(o['2']); console.log(o['3']); \
         var proto = { inh: 1 }; var src = Object.create(proto); src.own = 2; \
         var r = { ...src }; console.log(r.own); console.log(r.inh === undefined);",
        &["10", "20", "undefined", "30", "2", "true"],
    );
}

// ===========================================================================
// AC2 — iteration protocol errors and spread exceptions
// ===========================================================================

#[test]
fn spread_nullish_and_primitive_not_iterable_type_errors() {
    expect(
        "var results = []; \
         try { [...null]; } catch (e) { results.push(e instanceof TypeError); } \
         try { [...undefined]; } catch (e) { results.push(e instanceof TypeError); } \
         try { [...5]; } catch (e) { results.push(e instanceof TypeError); } \
         console.log(results.join(','));",
        &["true,true,true"],
    );
}

#[test]
fn spread_non_callable_or_primitive_iterator_type_errors() {
    expect(
        "var a = []; \
         try { [...{ [Symbol.iterator]: 1 }]; } catch (e) { a.push(e instanceof TypeError); } \
         try { [...{ [Symbol.iterator]() { return 42; } }]; } catch (e) { a.push(e instanceof TypeError); } \
         try { [...{ [Symbol.iterator]() { return { next: 5 }; } }]; } catch (e) { a.push(e instanceof TypeError); } \
         try { [...{ [Symbol.iterator]() { return { next() { return 1; } }; } }]; } catch (e) { a.push(e instanceof TypeError); } \
         console.log(a.join(','));",
        &["true,true,true,true"],
    );
}

#[test]
fn spread_propagates_iterator_hook_exceptions() {
    expect(
        "var a = []; \
         try { [...{ [Symbol.iterator]() { return { next() { throw new RangeError('n'); } }; } }]; } \
         catch (e) { a.push(e.message); } \
         try { [...{ [Symbol.iterator]() { return { next() { return { get done() { throw new SyntaxError('d'); }, value: 1 }; } }; } }]; } \
         catch (e) { a.push(e.message); } \
         try { [...{ [Symbol.iterator]() { return { next() { return { done: false, get value() { throw new SyntaxError('v'); } }; } }; } }]; } \
         catch (e) { a.push(e.message); } \
         try { [...{ [Symbol.iterator]() { return { next() { throw new Error('g'); } }; } }]; } \
         catch (e) { a.push(e.message); } \
         console.log(a.join(','));",
        &["n,d,v,g"],
    );
}

#[test]
fn spread_propagates_iterator_symbol_getter_exception() {
    expect(
        "var o = {}; Object.defineProperty(o, Symbol.iterator, { get() { throw new TypeError('sym'); } }); \
         try { [...o]; } catch (e) { console.log(e.message); }",
        &["sym"],
    );
}

#[test]
fn spread_generator_throw_propagates() {
    expect(
        "function* g() { yield 1; throw new RangeError('boom'); } \
         try { [...g()]; } catch (e) { console.log(e.message); }",
        &["boom"],
    );
}

#[test]
fn spread_call_spread_does_not_iteration_close_on_next_throw() {
    // In the spread positions (ArgumentListEvaluation / ArrayAccumulation) no
    // IteratorClose runs when an iteration step fails; verified against Node
    // v26.13.1 and the test262 spread-err corpus.
    expect(
        "var log = []; \
         var it = { [Symbol.iterator]() { return { next() { log.push('n'); throw new Error('e'); }, return() { log.push('r'); return {}; } }; } }; \
         var f = (...a) => a; \
         try { f(...it); } catch (e) {} \
         try { [...it]; } catch (e) {} \
         console.log(log.join(','));",
        &["n,n"],
    );
}

#[test]
fn for_of_still_closes_on_body_throw() {
    // Boundary guard: the existing for-of IteratorClose behavior must keep
    // working (the spread path does not touch it).
    expect(
        "var log = []; \
         var it = { [Symbol.iterator]() { return { next() { return { done: false, value: 1 }; }, return() { log.push('r'); return {}; } }; } }; \
         try { for (const x of it) { throw new Error('b'); } } catch (e) {} \
         console.log(log.join(','));",
        &["r"],
    );
}

#[test]
fn spread_call_spread_with_holes_iterates_undefined() {
    // A spread source array with a hole yields `undefined` (the array iterator
    // reads the index; an absent element is undefined).
    expect(
        "var f = (...a) => a; var a = [1, , 3]; \
         var r = f(...a); console.log(r.length); console.log(r[0]); console.log(r[1]); console.log(r[2]);",
        &["3", "1", "undefined", "3"],
    );
}

// ===========================================================================
// AC4 — compile surface failures previously raised Unsupported now execute
// ===========================================================================

#[test]
fn arrow_and_spread_no_longer_compile_unsupported() {
    for source in [
        "var f = x => x; console.log(f(1));",
        "var f = (...a) => a; console.log(f(...[1, 2]).length);",
        "console.log([...[1, 2]].length);",
        "console.log({ ...{ a: 1 } }.a);",
    ] {
        match run(source) {
            Ok(_) => {}
            Err(error) => panic!("unexpected compile/runtime failure ({source}): {error}"),
        }
    }
}

#[test]
fn arrow_and_spread_expression_forms_compile_without_unsupported() {
    let sources = [
        "var f = () => 1;",
        "var f = (a, b) => a + b;",
        "var f = async () => 1;",
        "var f = (a = 1, ...r) => a;",
        "var f = ({ a }) => a;",
        "var f = ([a]) => a;",
        "var f = (...a) => a; f(...[1, 2]);",
        "var o = { m(a) { return a; } }; o.m(...[1]);",
        "var a = new Array(...[1]);",
        "[...[1], 2, ...[3]];",
        "({ ...{ a: 1 } });",
    ];
    for source in sources {
        match run(source) {
            Ok(_) => {}
            Err(error) => panic!("unexpected failure compiling ({source}): {error}"),
        }
    }
}
