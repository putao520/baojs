//! REQ-BAOJS-038 / REQ-BAOJS-039 ES2020 literals CreateDataProperty semantics
//! and the arguments object Symbol.iterator protocol.
//!
//! Grounding (ECMA-262):
//!  - 7.3.6 CreateDataProperty / 7.3.7 CreateDataPropertyOrThrow: defines an
//!    own ordinary data property (`writable`/`enumerable`/`configurable` all
//!    true) via [[DefineOwnProperty]]; it never consults a prototype-chain
//!    accessor setter.
//!  - 13.2.5.5 ObjectLiteral PropertyDefinitionEvaluation and 13.2.5.2
//!    ArrayAccumulation install literal elements with CreateDataPropertyOrThrow,
//!    unlike assignment (`13.15.2`) which uses [[Set]] (10.1.9.2
//!    OrdinarySetWithOwnDescriptor, invoking inherited setters).
//!  - 10.4.4.6 / 10.4.4.7 CreateUnmappedArgumentsObject / CreateMappedArguments
//!    Object: step 7 / step 14 perform
//!    CreateDataPropertyOrThrow(obj, @@iterator, %Array.prototype.values%),
//!    giving `arguments` an own non-enumerable, writable, configurable
//!    `Symbol.iterator` data property whose value is the realm's Array iterator
//!    function (the same function object as `Array.prototype[Symbol.iterator]`).
//!
//! Every test runs a real script through `execute_with_host` and asserts the
//! observable contract; the taint cases mirror the test262 intl402 taint
//! tests (`taintProperties`/`taintArray` install throwing setters on
//! Object.prototype/Array.prototype).

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{Error, HostHooks, execute_with_host};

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
            let expected: Vec<String> = expected.iter().map(|line| (*line).to_owned()).collect();
            assert_eq!(lines, expected, "unexpected output for:\n{source}");
        }
        Err(error) => panic!("expected success, got {error}\nscript:\n{source}"),
    }
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-038: object/array literal CreateDataPropertyOrThrow
// ---------------------------------------------------------------------------

#[test]
fn object_literal_does_not_invoke_object_prototype_setter() {
    // taintProperties(["x"]) shape from test262 testIntl.js: a throwing setter
    // on Object.prototype must not run for an object literal's own `x`.
    expect(
        r#"
        Object.defineProperty(Object.prototype, "x", {
            set: function (v) { throw new Error("tainted x"); },
            enumerable: false,
            configurable: true
        });
        var o = { x: 1, y: 2 };
        console.log(o.x, o.y);
        console.log(Object.prototype.hasOwnProperty.call(o, "x"));
        console.log(Object.getOwnPropertyDescriptor(o, "x").writable,
                    Object.getOwnPropertyDescriptor(o, "x").enumerable,
                    Object.getOwnPropertyDescriptor(o, "x").configurable);
        "#,
        &["1 2", "true", "true true true"],
    );
}

#[test]
fn object_literal_shorthand_and_computed_do_not_invoke_prototype_setter() {
    expect(
        r#"
        Object.defineProperty(Object.prototype, "a", {
            set: function (v) { throw new Error("tainted a"); },
            configurable: true
        });
        Object.defineProperty(Object.prototype, "k", {
            set: function (v) { throw new Error("tainted k"); },
            configurable: true
        });
        var a = 7;
        var k = "k";
        var o = { a, [k]: 9 };
        console.log(o.a, o.k);
        console.log(Object.prototype.hasOwnProperty.call(o, "a"));
        console.log(Object.prototype.hasOwnProperty.call(o, "k"));
        "#,
        &["7 9", "true", "true"],
    );
}

#[test]
fn object_literal_method_and_accessor_do_not_invoke_prototype_setter() {
    expect(
        r#"
        Object.defineProperty(Object.prototype, "m", {
            set: function (v) { throw new Error("tainted m"); },
            configurable: true
        });
        Object.defineProperty(Object.prototype, "g", {
            set: function (v) { throw new Error("tainted g"); },
            configurable: true
        });
        Object.defineProperty(Object.prototype, "s", {
            set: function (v) { throw new Error("tainted s"); },
            configurable: true
        });
        var o = { m() { return 1; }, get g() { return 2; }, set s(v) {} };
        console.log(o.m(), o.g);
        "#,
        &["1 2"],
    );
}

#[test]
fn array_literal_does_not_invoke_array_prototype_index_setter() {
    // taintArray() shape: a throwing setter at Array.prototype["0"] must not
    // run for an array literal's own element 0.
    expect(
        r#"
        Object.defineProperty(Array.prototype, "0", {
            set: function (v) { throw new Error("tainted index 0"); },
            enumerable: false,
            configurable: true
        });
        Object.defineProperty(Array.prototype, "1", {
            set: function (v) { throw new Error("tainted index 1"); },
            enumerable: false,
            configurable: true
        });
        var a = [10, 20];
        var b = [a, a];
        console.log(a.join(","));
        console.log(a.length, b.length);
        console.log(Object.prototype.hasOwnProperty.call(a, "0"),
                    Object.prototype.hasOwnProperty.call(a, "1"));
        "#,
        &["10,20", "2 2", "true true"],
    );
}

#[test]
fn array_literal_with_spread_does_not_invoke_prototype_index_setter() {
    expect(
        r#"
        Object.defineProperty(Array.prototype, "0", {
            set: function (v) { throw new Error("tainted index 0"); },
            configurable: true
        });
        Object.defineProperty(Array.prototype, "1", {
            set: function (v) { throw new Error("tainted index 1"); },
            configurable: true
        });
        var src = [3];
        var mixed = [1, ...src, 4];
        console.log(mixed.join(","));
        console.log(mixed.length);
        "#,
        &["1,3,4", "3"],
    );
}

#[test]
fn spread_call_argument_staging_does_not_invoke_prototype_index_setter() {
    expect(
        r#"
        Object.defineProperty(Array.prototype, "0", {
            set: function (v) { throw new Error("tainted index 0"); },
            configurable: true
        });
        Object.defineProperty(Array.prototype, "1", {
            set: function (v) { throw new Error("tainted index 1"); },
            configurable: true
        });
        function pair(x, y) { return x + ":" + y; }
        console.log(pair(1, ...[2]));
        "#,
        &["1:2"],
    );
}

#[test]
fn plain_assignment_still_uses_set_property_protocol() {
    // Keeping the two protocols distinct: `o.x = 3` is [[Set]] and must still
    // invoke an inherited setter, while a literal defines its own data property.
    expect(
        r#"
        var hits = 0;
        Object.defineProperty(Object.prototype, "x", {
            set: function (v) { hits = hits + 1; },
            configurable: true
        });
        var o = { x: 1 };
        console.log(o.x, hits);
        o.x = 2;
        console.log(o.x, hits);
        var p = {};
        p.x = 3;
        console.log(hits, Object.prototype.hasOwnProperty.call(p, "x"));
        "#,
        &["1 0", "2 0", "1 false"],
    );
}

#[test]
fn plain_array_assignment_still_uses_set_property_protocol() {
    expect(
        r#"
        var hits = 0;
        Object.defineProperty(Array.prototype, "0", {
            set: function (v) { hits = hits + 1; },
            configurable: true
        });
        var a = [];
        a[0] = 5;
        console.log(hits, Object.prototype.hasOwnProperty.call(a, "0"));
        "#,
        &["1 false"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-039: arguments object Symbol.iterator protocol
// ---------------------------------------------------------------------------

#[test]
fn arguments_has_own_symbol_iterator_and_is_spreadable() {
    expect(
        r#"
        function f() { return [...arguments].join(","); }
        console.log(f(1, 2, 3));
        function g() {
            return arguments[Symbol.iterator] === Array.prototype[Symbol.iterator];
        }
        console.log(g(1, 2));
        "#,
        &["1,2,3", "true"],
    );
}

#[test]
fn arguments_symbol_iterator_descriptor_attributes() {
    expect(
        r#"
        function f() { return arguments; }
        var a = f(1, 2);
        var d = Object.getOwnPropertyDescriptor(a, Symbol.iterator);
        console.log(typeof d.value, d.writable, d.enumerable, d.configurable);
        console.log(a[Symbol.iterator] === [][Symbol.iterator]);
        "#,
        &["function true false true", "true"],
    );
}

#[test]
fn arguments_is_iterable_via_for_of_and_strict_mode() {
    expect(
        r#"
        function collect() {
            var out = [];
            for (var v of arguments) { out.push(v); }
            return out.join(",");
        }
        console.log(collect(4, 5, 6));
        function strictArgs() {
            "use strict";
            return [...arguments].join("+");
        }
        console.log(strictArgs(7, 8));
        "#,
        &["4,5,6", "7+8"],
    );
}

#[test]
fn arguments_iterable_after_array_prototype_iterator_reassigned() {
    // ECMA-262 captures %Array.prototype.values% at arguments-object creation
    // from the intrinsic, not from the mutable Array.prototype property.
    expect(
        r#"
        var orig = Array.prototype[Symbol.iterator];
        Array.prototype[Symbol.iterator] = function () {
            return { next: function () { return { done: true }; } };
        };
        function f() { return arguments; }
        var a = f(1, 2);
        console.log(a[Symbol.iterator] === orig);
        function g() { return [...arguments].join(","); }
        console.log(g(1, 2));
        Array.prototype[Symbol.iterator] = orig;
        "#,
        &["true", "1,2"],
    );
}

#[test]
fn arguments_handler_reflect_get_and_has_via_spread() {
    // NumberFormat constructor-locales-get-tostring / hasproperty handler
    // shape: Reflect.get(...arguments) and Reflect.has(...arguments).
    expect(
        r#"
        var lookups = [];
        var handlers = {
            get: function (obj, prop) {
                lookups.push("g:" + prop);
                return Reflect.get(...arguments);
            },
            has: function (obj, prop) {
                lookups.push("h:" + prop);
                return Reflect.has(...arguments);
            }
        };
        var target = { length: 2, 0: "en", 1: "de" };
        var proxy = new Proxy(target, handlers);
        console.log(proxy[0], proxy[1]);
        console.log(0 in proxy);
        console.log(lookups.join(","));
        "#,
        &["en de", "true", "g:0,g:1,h:0"],
    );
}

#[test]
fn arguments_own_symbol_iterator_not_enumerable() {
    expect(
        r#"
        function f() { return arguments; }
        var a = f(1, 2);
        console.log(Object.keys(a).join(","));
        console.log(a.propertyIsEnumerable(Symbol.iterator));
        "#,
        &["0,1", "false"],
    );
}
