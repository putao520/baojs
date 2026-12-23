//! REQ-BAOJS-028 ES2020 object-model foundation acceptance evidence.
//!
//! Every case runs a real script through `execute_with_host` and asserts the
//! observable contract: built-in function own `length`/`name` descriptors,
//! IsConstructor semantics for native/method/bound functions, complete
//! `Function.prototype.bind` behavior (bound this/args, length/name, bound
//! construction and newTarget forwarding), the native NewTarget construction
//! channel, the complete ES2020 well-known Symbol set with `@@hasInstance`
//! driven `instanceof`, and `Object.prototype.toString` reading
//! `@@toStringTag` (including error propagation).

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

fn fails(source: &str, kind: ErrorKind) {
    match run(source) {
        Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}\nscript:\n{source}"),
        Err(error) => assert_eq!(error.kind, kind, "{error}\nscript:\n{source}"),
    }
}

fn throws_type_error(source: &str) {
    expect(
        &format!(
            "var caught = false;\
             try {{ {source} }} catch (e) {{ caught = e instanceof TypeError; }}\
             console.log(caught);"
        ),
        &["true"],
    );
}

// ---------------------------------------------------------------------------
// Built-in function own `length` / `name` properties (§10.3.3 / §10.3.4)
// ---------------------------------------------------------------------------

#[test]
fn builtin_functions_have_spec_length_and_name_descriptors() {
    let script = r#"
        function check(fn, label) {
            var ld = Reflect.getOwnPropertyDescriptor(fn, "length");
            var nd = Reflect.getOwnPropertyDescriptor(fn, "name");
            console.log(label + ":" + ld.value + ":" + ld.writable + ":" + ld.enumerable + ":" + ld.configurable + ":" + nd.value + ":" + nd.writable + ":" + nd.enumerable + ":" + nd.configurable);
        }
        check(Object, "Object");
        check(Function, "Function");
        check(Array, "Array");
        check(String, "String");
        check(Error, "Error");
        check(TypeError, "TypeError");
        check(Math.abs, "Math.abs");
        check(JSON.parse, "JSON.parse");
        check(JSON.stringify, "JSON.stringify");
        check(Reflect.apply, "Reflect.apply");
        check(Reflect.construct, "Reflect.construct");
        check(Reflect.get, "Reflect.get");
        check(Object.prototype.toString, "Object.prototype.toString");
        check(Object.prototype.hasOwnProperty, "Object.prototype.hasOwnProperty");
        check(Object.create, "Object.create");
        check(Object.isFrozen, "Object.isFrozen");
        check(Function.prototype.call, "Function.prototype.call");
        check(Function.prototype.apply, "Function.prototype.apply");
        check(Function.prototype.bind, "Function.prototype.bind");
        check(Array.prototype.map, "Array.prototype.map");
        check(Array.prototype.forEach, "Array.prototype.forEach");
        check(Array.prototype.push, "Array.prototype.push");
        check(Array.prototype.toString, "Array.prototype.toString");
        check(String.prototype.charAt, "String.prototype.charAt");
        check(console.log, "console.log");
    "#;
    let expected = [
        "Object:1:false:false:true:Object:false:false:true",
        "Function:1:false:false:true:Function:false:false:true",
        "Array:1:false:false:true:Array:false:false:true",
        "String:1:false:false:true:String:false:false:true",
        "Error:1:false:false:true:Error:false:false:true",
        "TypeError:1:false:false:true:TypeError:false:false:true",
        "Math.abs:1:false:false:true:abs:false:false:true",
        "JSON.parse:2:false:false:true:parse:false:false:true",
        "JSON.stringify:3:false:false:true:stringify:false:false:true",
        "Reflect.apply:3:false:false:true:apply:false:false:true",
        "Reflect.construct:2:false:false:true:construct:false:false:true",
        "Reflect.get:2:false:false:true:get:false:false:true",
        "Object.prototype.toString:0:false:false:true:toString:false:false:true",
        "Object.prototype.hasOwnProperty:1:false:false:true:hasOwnProperty:false:false:true",
        "Object.create:2:false:false:true:create:false:false:true",
        "Object.isFrozen:1:false:false:true:isFrozen:false:false:true",
        "Function.prototype.call:1:false:false:true:call:false:false:true",
        "Function.prototype.apply:2:false:false:true:apply:false:false:true",
        "Function.prototype.bind:1:false:false:true:bind:false:false:true",
        "Array.prototype.map:1:false:false:true:map:false:false:true",
        "Array.prototype.forEach:1:false:false:true:forEach:false:false:true",
        "Array.prototype.push:1:false:false:true:push:false:false:true",
        "Array.prototype.toString:0:false:false:true:toString:false:false:true",
        "String.prototype.charAt:1:false:false:true:charAt:false:false:true",
        "console.log:0:false:false:true:log:false:false:true",
    ];
    expect(script, &expected);
}

#[test]
fn builtin_length_and_name_are_non_writable_and_non_enumerable() {
    expect(
        r#"
        Math.abs.length = 99;
        Math.abs.name = "renamed";
        console.log(Math.abs.length);
        console.log(Math.abs.name);
        var strictThrow = false;
        (function () {
            "use strict";
            try { Math.abs.length = 5; } catch (e) { strictThrow = e instanceof TypeError; }
        })();
        console.log(strictThrow);
        var strictNameThrow = false;
        (function () {
            "use strict";
            try { Math.abs.name = "x"; } catch (e) { strictNameThrow = e instanceof TypeError; }
        })();
        console.log(strictNameThrow);
        var enumerated = 0;
        for (var key in Math.abs) { enumerated = enumerated + 1; }
        console.log(enumerated);
        var own = Reflect.ownKeys(Math.abs);
        console.log(own.length);
        console.log(own[0]);
        console.log(own[1]);
        "#,
        &["1", "abs", "true", "true", "0", "2", "length", "name"],
    );
}

#[test]
fn collection_symbol_bigint_and_regexp_builtins_report_spec_metadata() {
    expect(
        r#"
        function info(fn) {
            var ld = Reflect.getOwnPropertyDescriptor(fn, "length");
            var nd = Reflect.getOwnPropertyDescriptor(fn, "name");
            console.log(ld.value + ":" + nd.value + ":" + ld.writable + ":" + ld.enumerable + ":" + ld.configurable);
        }
        info(Symbol);
        info(Symbol.for);
        info(Symbol.keyFor);
        info(BigInt);
        info(BigInt.asIntN);
        info(Map);
        info(Map.prototype.set);
        info(Map.prototype.get);
        info(Set);
        info(Set.prototype.add);
        info(WeakMap);
        info(WeakSet);
        info(WeakRef);
        info(Proxy);
        info(Proxy.revocable);
        info(RegExp);
        info(RegExp.prototype.exec);
        info(Symbol.prototype.toString);
        info(Symbol.prototype.valueOf);
        "#,
        &[
            "0:Symbol:false:false:true",
            "1:for:false:false:true",
            "1:keyFor:false:false:true",
            "1:BigInt:false:false:true",
            "2:asIntN:false:false:true",
            "0:Map:false:false:true",
            "2:set:false:false:true",
            "1:get:false:false:true",
            "0:Set:false:false:true",
            "1:add:false:false:true",
            "0:WeakMap:false:false:true",
            "0:WeakSet:false:false:true",
            "1:WeakRef:false:false:true",
            "2:Proxy:false:false:true",
            "2:revocable:false:false:true",
            "2:RegExp:false:false:true",
            "1:exec:false:false:true",
            "0:toString:false:false:true",
            "0:valueOf:false:false:true",
        ],
    );
}

// ---------------------------------------------------------------------------
// IsConstructor: non-constructible native methods, bound-to-nonconstructor
// ---------------------------------------------------------------------------

#[test]
fn non_constructor_natives_reject_new_and_reflect_construct() {
    expect(
        r#"
        function isTypeError(fn) {
            try { fn(); return false; } catch (e) { return e instanceof TypeError; }
        }
        console.log(isTypeError(function () { new (Array.prototype.map)(); }));
        console.log(isTypeError(function () { new Math.abs(); }));
        console.log(isTypeError(function () { new (Object.prototype.toString)(); }));
        console.log(isTypeError(function () { new (Function.prototype.call)(); }));
        console.log(isTypeError(function () { new (Symbol.prototype.toString)(); }));
        console.log(isTypeError(function () { new (BigInt.asIntN)(); }));
        console.log(isTypeError(function () { new (Array.prototype.map.bind(null))(); }));
        console.log(isTypeError(function () { new (Math.abs.bind(null))(); }));
        console.log(isTypeError(function () { Reflect.construct(Array.prototype.map, []); }));
        console.log(isTypeError(function () { Reflect.construct(Math.abs, []); }));
        console.log(isTypeError(function () { Reflect.construct(BigInt, ["1"]); }));
        console.log(isTypeError(function () { Reflect.construct(Symbol, []); }));
        console.log(isTypeError(function () { new BigInt(1); }));
        console.log(isTypeError(function () { new Symbol(); }));
        console.log(isTypeError(function () { new (Intl.Collator.prototype.compare)(); }));
        "#,
        &["true"; 15],
    );
}

#[test]
fn existing_constructors_remain_constructible() {
    expect(
        r#"
        console.log(new Object() instanceof Object);
        console.log(new Array(2).length);
        console.log(new Error("m").message);
        console.log(new TypeError("t").name);
        console.log(new String("ab").length);
        console.log(new RegExp("a").source);
        console.log(new Map().size);
        console.log(new Set().size);
        console.log(new WeakMap() instanceof WeakMap);
        console.log(new WeakSet() instanceof WeakSet);
        console.log(new Proxy({}, {}) instanceof Object);
        console.log(typeof new (function C() {})());
        console.log(Reflect.construct(Array, [3]).length);
        console.log(Reflect.construct(Error, ["e"]).message);
        console.log(Reflect.construct(Map, []).size);
        "#,
        &[
            "true",
            "2",
            "m",
            "TypeError",
            "2",
            "a",
            "0",
            "0",
            "true",
            "true",
            "true",
            "object",
            "3",
            "e",
            "0",
        ],
    );
    // A non-constructor target still raises a TypeError through the `new`
    // instruction path (not only through Reflect.construct).
    fails("var x = 1; new x;", ErrorKind::Type);
    fails("new (Array.prototype.map)();", ErrorKind::Type);
}

#[test]
fn native_constructors_observe_new_target_through_construction_context() {
    expect(
        r#"
        function Derived() {}
        var object = Reflect.construct(Object, [], Derived);
        console.log(object instanceof Derived);
        console.log(object instanceof Object);
        var array = Reflect.construct(Array, [2], Derived);
        console.log(array instanceof Derived);
        console.log(array.length);
        var error = Reflect.construct(Error, ["m"], Derived);
        console.log(error instanceof Derived);
        console.log(error.message);
        var map = Reflect.construct(Map, [], Derived);
        console.log(map instanceof Derived);
        console.log(map.size);
        var set = Reflect.construct(Set, [], Derived);
        console.log(set instanceof Derived);
        console.log(set.size);
        // An ordinary construction still uses each constructor's own prototype.
        console.log(new Object() instanceof Object);
        console.log(new Array(1) instanceof Array);
        console.log(new Error("e") instanceof Error);
        console.log(new Map() instanceof Map);
        console.log(new Set() instanceof Set);
        "#,
        &[
            "true", "true", "true", "2", "true", "m", "true", "0", "true", "0", "true", "true",
            "true", "true", "true",
        ],
    );
}

// ---------------------------------------------------------------------------
// Function.prototype.bind and FunctionKind::Bound
// ---------------------------------------------------------------------------

#[test]
fn bind_binds_this_and_arguments_with_length_and_name() {
    expect(
        r#"
        function add(a, b, c) { return this.base + a + b + c; }
        add.name = "add";
        var bound = add.bind({ base: 100 }, 1);
        console.log(bound(2, 3));
        console.log(add.length);
        console.log(bound.length);
        console.log(bound.name);
        var shorter = add.bind(null, 1, 2, 3, 4);
        console.log(shorter.length);
        var ld = Reflect.getOwnPropertyDescriptor(bound, "length");
        var nd = Reflect.getOwnPropertyDescriptor(bound, "name");
        console.log(ld.value + ":" + ld.writable + ":" + ld.enumerable + ":" + ld.configurable);
        console.log(nd.value + ":" + nd.writable + ":" + nd.enumerable + ":" + nd.configurable);
        var builtinBound = Math.abs.bind(null);
        console.log(builtinBound.name);
        console.log(builtinBound.length);
        console.log(builtinBound(-5));
        console.log(Function.prototype.bind.length);
        console.log(Function.prototype.bind.name);
        "#,
        &[
            "106",
            "3",
            "2",
            "bound add",
            "0",
            "2:false:false:true",
            "bound add:false:false:true",
            "bound abs",
            "1",
            "5",
            "1",
            "bind",
        ],
    );
}

#[test]
fn bound_function_construction_and_new_target_semantics() {
    expect(
        r#"
        function Pair(a, b) { this.sum = a + b; }
        var BoundPair = Pair.bind({ ignored: true }, 4);
        var instance = new BoundPair(5);
        console.log(instance.sum);
        console.log(instance instanceof Pair);
        console.log(instance instanceof BoundPair);
        var boundThisIgnored = new (Pair.bind({ sum: 999 }))(1, 2);
        console.log(boundThisIgnored.sum);

        function CaptureTarget() { this.nt = new.target; }
        var BoundCapture = CaptureTarget.bind(null);
        var plain = new BoundCapture();
        console.log(plain.nt === CaptureTarget);

        function OtherTarget() {}
        var forwarded = Reflect.construct(BoundCapture, [], OtherTarget);
        console.log(forwarded instanceof OtherTarget);
        console.log(forwarded instanceof CaptureTarget);
        console.log(forwarded.nt === OtherTarget);

        class Base { constructor(v) { this.v = v; } }
        var BoundBase = Base.bind(null, 7);
        var baseInstance = new BoundBase();
        console.log(baseInstance.v);
        console.log(baseInstance instanceof Base);
        console.log(baseInstance instanceof BoundBase);
        "#,
        &[
            "9", "true", "true", "3", "true", "true", "false", "true", "7", "true", "true",
        ],
    );

    // A bound non-constructor is neither constructible nor usable as a bound
    // constructor target; calling it remains valid.
    throws_type_error("new (Math.abs.bind(null))();");
    throws_type_error("Reflect.construct(Math.abs.bind(null), []);");
    expect(
        "var abs = Math.abs.bind(null); console.log(abs(-8));",
        &["8"],
    );
}

#[test]
fn bound_function_call_keeps_bound_this_and_arguments() {
    expect(
        r#"
        var holder = { v: 11 };
        function read(extra) { return this.v + extra; }
        var bound = read.bind(holder, 4);
        console.log(bound());
        "#,
        &["15"],
    );
}

// ---------------------------------------------------------------------------
// Well-known Symbols, Symbol.hasInstance and instanceof
// ---------------------------------------------------------------------------

#[test]
fn well_known_symbol_set_is_complete_and_fixed() {
    expect(
        r#"
        var names = ["asyncIterator", "hasInstance", "isConcatSpreadable", "iterator", "match", "matchAll", "replace", "search", "species", "split", "toPrimitive", "toStringTag", "unscopables"];
        for (var i = 0; i < names.length; i = i + 1) {
            console.log(typeof Symbol[names[i]]);
        }
        console.log(Symbol.iterator === Symbol.iterator);
        console.log(Symbol.iterator === Symbol.asyncIterator);
        var d = Reflect.getOwnPropertyDescriptor(Symbol, "hasInstance");
        console.log(d.writable);
        console.log(d.enumerable);
        console.log(d.configurable);
        console.log(Symbol.iterator.toString());
        console.log(Symbol("local") === Symbol("local"));
        "#,
        &[
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "symbol",
            "true",
            "false",
            "false",
            "false",
            "false",
            "Symbol(Symbol.iterator)",
            "false",
        ],
    );
}

#[test]
fn symbol_for_key_for_description_and_prototype_surface() {
    expect(
        r#"
        var shared = Symbol.for("shared.key");
        console.log(shared === Symbol.for("shared.key"));
        console.log(Symbol.keyFor(shared));
        console.log(Symbol.keyFor(Symbol("local")) === undefined);
        var keyForThrew = false;
        try { Symbol.keyFor("not-a-symbol"); } catch (e) { keyForThrew = e instanceof TypeError; }
        console.log(keyForThrew);
        var described = Symbol("desc");
        console.log(described.description);
        var descriptionThrew = false;
        try { var ignored = Symbol.prototype.description; } catch (e) { descriptionThrew = e instanceof TypeError; }
        console.log(descriptionThrew);
        var descriptionDescriptor = Reflect.getOwnPropertyDescriptor(Symbol.prototype, "description");
        console.log(typeof descriptionDescriptor.get);
        console.log(descriptionDescriptor.enumerable);
        console.log(descriptionDescriptor.configurable);
        console.log(Symbol.prototype[Symbol.toStringTag]);
        console.log(Object.prototype.toString.call(Symbol.prototype));
        var primitive = Symbol.prototype.valueOf.call(described);
        console.log(primitive === described);
        var toPrimitive = Symbol.prototype[Symbol.toPrimitive];
        console.log(toPrimitive.length);
        console.log(toPrimitive.name);
        console.log(toPrimitive.call(described) === described);
        "#,
        &[
            "true",
            "shared.key",
            "true",
            "true",
            "desc",
            "true",
            "function",
            "false",
            "true",
            "Symbol",
            "[object Symbol]",
            "true",
            "1",
            "[Symbol.toPrimitive]",
            "true",
        ],
    );
}

#[test]
fn symbol_has_instance_drives_instanceof() {
    expect(
        r#"
        function F() {}
        var f = new F();
        console.log(f instanceof F);
        var hasInstance = Function.prototype[Symbol.hasInstance];
        console.log(hasInstance.name);
        console.log(hasInstance.length);
        var descriptor = Reflect.getOwnPropertyDescriptor(Function.prototype, Symbol.hasInstance);
        console.log(descriptor.writable);
        console.log(descriptor.enumerable);
        console.log(descriptor.configurable);
        console.log(hasInstance.call(F, f));
        console.log(hasInstance.call(F, {}));
        console.log(hasInstance.call(null, f));

        var even = { [Symbol.hasInstance]: function (value) { return value % 2 === 0; } };
        console.log(42 instanceof even);
        console.log(41 instanceof even);

        var nonCallable = { [Symbol.hasInstance]: 7 };
        var threw = false;
        try { 1 instanceof nonCallable; } catch (e) { threw = e instanceof TypeError; }
        console.log(threw);

        var bound = F.bind(null);
        console.log(new F() instanceof bound);
        "#,
        &[
            "true",
            "[Symbol.hasInstance]",
            "1",
            "false",
            "false",
            "false",
            "true",
            "false",
            "false",
            "true",
            "false",
            "true",
            "true",
        ],
    );
}

// ---------------------------------------------------------------------------
// Object.prototype.toString reads @@toStringTag (§20.1.3.6)
// ---------------------------------------------------------------------------

#[test]
fn object_prototype_to_string_reads_to_string_tag() {
    expect(
        r#"
        console.log(Object.prototype.toString.call({}));
        console.log(Object.prototype.toString.call({ [Symbol.toStringTag]: "X" }));
        console.log(Object.prototype.toString.call({ [Symbol.toStringTag]: 42 }));
        console.log(Object.prototype.toString.call([]));
        console.log(Object.prototype.toString.call(function () {}));
        console.log(Object.prototype.toString.call(new Error("m")));
        console.log(Object.prototype.toString.call(/a/));
        console.log(Object.prototype.toString.call(new Map()));
        console.log(Object.prototype.toString.call(new Set()));
        console.log(Object.prototype.toString.call(null));
        console.log(Object.prototype.toString.call(undefined));
        console.log(Object.prototype.toString.call("abc"));
        console.log(Object.prototype.toString.call(42));
        console.log(Object.prototype.toString.call(true));
        console.log(Object.prototype.toString.call(Symbol("s")));
        console.log(Object.prototype.toString.call(1n));
        console.log(Object.prototype.toString.call(Math));
        console.log(Object.prototype.toString.call(JSON));
        var taggedArray = [1, 2];
        taggedArray[Symbol.toStringTag] = "CustomArray";
        console.log(Object.prototype.toString.call(taggedArray));
        var taggedFunction = function () {};
        taggedFunction[Symbol.toStringTag] = "CustomFunction";
        console.log(Object.prototype.toString.call(taggedFunction));
        String.prototype[Symbol.toStringTag] = "CustomStringProto";
        console.log(Object.prototype.toString.call("abc"));
        BigInt.prototype[Symbol.toStringTag] = "IgnoredBigInt";
        console.log(Object.prototype.toString.call(1n));
        "#,
        &[
            "[object Object]",
            "[object X]",
            "[object Object]",
            "[object Array]",
            "[object Function]",
            "[object Error]",
            "[object RegExp]",
            "[object Map]",
            "[object Set]",
            "[object Null]",
            "[object Undefined]",
            "[object String]",
            "[object Number]",
            "[object Boolean]",
            "[object Symbol]",
            "[object BigInt]",
            "[object Math]",
            "[object JSON]",
            "[object CustomArray]",
            "[object CustomFunction]",
            "[object CustomStringProto]",
            "[object BigInt]",
        ],
    );
}

#[test]
fn object_prototype_to_string_propagates_to_string_tag_get_errors() {
    expect(
        r#"
        var proxy = new Proxy({}, {
            get: function (target, key) {
                if (key === Symbol.toStringTag) { throw new TypeError("tag boom"); }
                return target[key];
            }
        });
        var caught = false;
        try { Object.prototype.toString.call(proxy); } catch (e) { caught = e instanceof TypeError; }
        console.log(caught);
        "#,
        &["true"],
    );
}
