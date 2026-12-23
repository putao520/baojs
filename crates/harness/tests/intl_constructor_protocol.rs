//! REQ-BAOJS-037 Intl constructor protocol acceptance evidence (AC1..AC4).
//!
//! Every case runs a real script through `execute_with_host` and asserts the
//! JS-observable contract. No case is a stub: each one executes the compiler,
//! the VM construct path and the Intl JS bindings.
//!
//! AC1: modern Intl constructors (Locale/DisplayNames/PluralRules/ListFormat/
//!      Segmenter/RelativeTimeFormat) called without `new` raise TypeError;
//!      legacy constructors (Collator/DateTimeFormat/NumberFormat) are callable
//!      without `new` and return a fresh instance.
//! AC2: every constructor derives the instance prototype from NewTarget
//!      (subclass `extends`, `Reflect.construct` custom newTarget.prototype,
//!      non-object prototype intrinsic fallback) and the instance is extensible.
//! AC3: `%Intl%.[[FallbackSymbol]]` (description
//!      "IntlLegacyConstructedSymbol") Chain/unwrap semantics of NumberFormat
//!      and DateTimeFormat: call-on-instance installs the symbol, returns the
//!      same object, descriptor is {w:false,e:false,c:false}, the value is an
//!      instance and methods work through a proxy that observes the symbol.
//! AC4: this file is the farm-V-verified evidence surface.
//!
//! @trace REQ-BAOJS-037 @trace PRD-REQ-BAOJS-010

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

fn throws(source: &str) {
    match run(source) {
        Ok(lines) => panic!("expected a throw, got {lines:?}\nscript:\n{source}"),
        Err(error) => assert_eq!(error.kind, ErrorKind::Type, "{error}\nscript:\n{source}"),
    }
}

// ---------------------------------------------------------------------------
// AC1 — modern constructors require `new`; legacy constructors are callable.
// ---------------------------------------------------------------------------

#[test]
fn ac1_modern_constructors_without_new_throw_type_error() {
    // ECMA-402: Intl.Locale/DisplayNames/PluralRules/ListFormat/Segmenter/
    // RelativeTimeFormat all begin "If NewTarget is undefined, throw TypeError".
    // We assert each in isolation through a `try/catch` and check `instanceof`.
    expect(
        r#"
        function isTypeError(f) {
            try { f(); return "no-throw"; }
            catch (e) { return e instanceof TypeError; }
        }
        console.log(isTypeError(function () { Intl.Locale("en"); }));
        console.log(isTypeError(function () { Intl.DisplayNames("en", {type: "language"}); }));
        console.log(isTypeError(function () { Intl.PluralRules("en"); }));
        console.log(isTypeError(function () { Intl.ListFormat("en"); }));
        console.log(isTypeError(function () { Intl.Segmenter("en"); }));
        console.log(isTypeError(function () { Intl.RelativeTimeFormat("en"); }));
        "#,
        &["true", "true", "true", "true", "true", "true"],
    );
}

#[test]
fn ac1_legacy_constructors_without_new_return_fresh_instance() {
    // Collator/DateTimeFormat/NumberFormat are callable. Each returns an object
    // that is an instance of the corresponding constructor and ignores `this`
    // when `this` is not a matching instance (test262 this-value-ignored.js).
    expect(
        r#"
        var c = Intl.Collator();
        console.log(typeof c, c instanceof Intl.Collator);
        var d = Intl.DateTimeFormat();
        console.log(typeof d, d instanceof Intl.DateTimeFormat);
        var n = Intl.NumberFormat();
        console.log(typeof n, n instanceof Intl.NumberFormat);
        // `this` is ignored for a non-instance receiver.
        var obj = new Intl.Collator();
        var foreign = Intl.DateTimeFormat.call(obj);
        console.log(foreign === obj, foreign instanceof Intl.DateTimeFormat);
        var foreign2 = Intl.NumberFormat.call(obj);
        console.log(foreign2 === obj, foreign2 instanceof Intl.NumberFormat);
        "#,
        &[
            "object true",
            "object true",
            "object true",
            "false true",
            "false true",
        ],
    );
}

// ---------------------------------------------------------------------------
// AC2 — OrdinaryCreateFromConstructor / newTarget.prototype / extensible.
// ---------------------------------------------------------------------------

#[test]
fn ac2_instance_prototype_and_extensible() {
    // Default prototype comes from %Intl.<name>.prototype and instance is extensible.
    expect(
        r#"
        console.log(Object.getPrototypeOf(new Intl.Locale("en")) === Intl.Locale.prototype);
        console.log(Object.getPrototypeOf(new Intl.Collator()) === Intl.Collator.prototype);
        console.log(Object.getPrototypeOf(new Intl.DateTimeFormat()) === Intl.DateTimeFormat.prototype);
        console.log(Object.getPrototypeOf(new Intl.NumberFormat()) === Intl.NumberFormat.prototype);
        console.log(Object.getPrototypeOf(new Intl.PluralRules()) === Intl.PluralRules.prototype);
        console.log(Object.getPrototypeOf(new Intl.ListFormat()) === Intl.ListFormat.prototype);
        console.log(Object.getPrototypeOf(new Intl.Segmenter()) === Intl.Segmenter.prototype);
        console.log(Object.getPrototypeOf(new Intl.DisplayNames("en", {type: "language"})) === Intl.DisplayNames.prototype);
        console.log(Object.getPrototypeOf(new Intl.RelativeTimeFormat("en")) === Intl.RelativeTimeFormat.prototype);
        console.log(Object.isExtensible(new Intl.Locale("en")));
        console.log(Object.isExtensible(new Intl.NumberFormat()));
        "#,
        &[
            "true", "true", "true", "true", "true", "true", "true", "true", "true", "true", "true",
        ],
    );
}

#[test]
fn ac2_subclass_extends_uses_subclass_prototype() {
    // test262 Collator/subclassing.js and Locale/subclassing.js shape: a class
    // extending an Intl constructor produces an instance whose prototype is
    // the subclass prototype, while the internal slot (format/compare) works.
    expect(
        r#"
        class MyCollator extends Intl.Collator {
            constructor(locales, options) { super(locales, options); }
        }
        var c = new MyCollator("en");
        console.log(Object.getPrototypeOf(c) === MyCollator.prototype);
        console.log(c instanceof MyCollator, c instanceof Intl.Collator);
        console.log(c.compare("a", "b") < 0);

        class MyNumberFormat extends Intl.NumberFormat {}
        var n = new MyNumberFormat("en");
        console.log(Object.getPrototypeOf(n) === MyNumberFormat.prototype);
        console.log(n instanceof MyNumberFormat, n instanceof Intl.NumberFormat);
        console.log(typeof n.format(3));
        "#,
        &["true", "true true", "true", "true", "true true", "string"],
    );
}

#[test]
fn ac2_reflect_construct_custom_newtarget_prototype() {
    // A custom newTarget.prototype is used verbatim as the instance prototype.
    // Because that prototype does not chain to %Intl.<name>.prototype%, the
    // format/compare accessors are not inherited (Node v26 oracle: typeof is
    // "undefined"), but the internal slot was initialized at construction, so
    // a prototype method called explicitly on the instance still works.
    expect(
        r#"
        var proto = { tag: "custom" };
        function NT() {}
        NT.prototype = proto;
        var n = Reflect.construct(Intl.NumberFormat, ["en"], NT);
        console.log(Object.getPrototypeOf(n) === proto);
        console.log(typeof n.format);
        console.log(typeof Intl.NumberFormat.prototype.resolvedOptions.call(n));
        var c = Reflect.construct(Intl.Collator, ["en"], NT);
        console.log(Object.getPrototypeOf(c) === proto);
        console.log(typeof c.compare);
        console.log(typeof Intl.Collator.prototype.resolvedOptions.call(c));
        "#,
        &["true", "undefined", "object", "true", "undefined", "object"],
    );
}

#[test]
fn ac2_non_object_newtarget_prototype_falls_back_to_intrinsic() {
    // test262 proto-from-ctor-realm.js shape (same-realm arm): a non-object
    // newTarget.prototype falls back to the intrinsic %Intl.<name>.prototype%,
    // NOT to Object.prototype (which the generic VM path would choose).
    expect(
        r#"
        function NT() {}
        var values = [undefined, null, true, "", 1];
        for (var i = 0; i < values.length; i++) {
            NT.prototype = values[i];
            var n = Reflect.construct(Intl.NumberFormat, [], NT);
            console.log(Object.getPrototypeOf(n) === Intl.NumberFormat.prototype);
            var c = Reflect.construct(Intl.Collator, [], NT);
            console.log(Object.getPrototypeOf(c) === Intl.Collator.prototype);
        }
        "#,
        &[
            "true", "true", "true", "true", "true", "true", "true", "true", "true", "true",
        ],
    );
}

#[test]
fn ac2_single_get_of_newtarget_prototype_through_proxy_and_explicit_object_prototype() {
    // GetPrototypeFromConstructor performs Get(NewTarget, "prototype") exactly
    // once. An explicit newTarget.prototype === Object.prototype must be used
    // verbatim (not mistaken for the VM's non-object fallback), and a Proxy
    // get trap must observe exactly one "prototype" read.
    expect(
        r#"
        var reads = 0;
        function NT() {}
        NT.prototype = Object.prototype;
        var newTarget = new Proxy(NT, {
            get: function (target, key) {
                if (key === "prototype") reads++;
                return target[key];
            }
        });
        var n = Reflect.construct(Intl.NumberFormat, ["en"], newTarget);
        console.log(reads);
        console.log(Object.getPrototypeOf(n) === Object.prototype);

        function NT2() {}
        NT2.prototype = Object.prototype;
        var l = Reflect.construct(Intl.Locale, ["en"], NT2);
        console.log(Object.getPrototypeOf(l) === Object.prototype);

        var readsNonObject = 0;
        function NT3() {}
        var nonObjectNT = new Proxy(NT3, {
            get: function (target, key) {
                if (key === "prototype") readsNonObject++;
                return undefined;
            }
        });
        var c = Reflect.construct(Intl.Collator, [], nonObjectNT);
        console.log(readsNonObject);
        console.log(Object.getPrototypeOf(c) === Intl.Collator.prototype);
        "#,
        &["1", "true", "true", "1", "true"],
    );
}

#[test]
fn ac2_cross_realm_non_object_prototype_uses_newtarget_realm_intrinsic() {
    // test262 proto-from-ctor-realm.js: GetFunctionRealm(NewTarget) selects
    // the intrinsic %Intl.<name>.prototype% of the NewTarget's realm, not the
    // executing realm's. `$262.createRealm()` supplies the second realm.
    let mut realm = baojs_interpreter::Realm::new_test262();
    realm
        .run(
            r#"
        var other = $262.createRealm().global;
        function check(CtorName, args) {
            var Ctor = Intl[CtorName];
            var NT = new other.Function();
            var values = [undefined, null, true, "str", Symbol(), 0];
            for (var i = 0; i < values.length; i++) {
                NT.prototype = values[i];
                var instance = Reflect.construct(Ctor, args, NT);
                if (Object.getPrototypeOf(instance) !== other.Intl[CtorName].prototype) {
                    throw new Error("wrong realm intrinsic for " + CtorName + " value " + i);
                }
            }
        }
        check("NumberFormat", []);
        check("DateTimeFormat", []);
        check("Collator", []);
        check("Locale", ["de"]);
        check("PluralRules", []);
        check("ListFormat", []);
        check("Segmenter", []);
        check("DisplayNames", ["en", { type: "language" }]);
        check("RelativeTimeFormat", []);
        "#,
        )
        .expect("cross-realm NewTarget non-object prototype must use NewTarget realm intrinsic");
}

#[test]
fn ac2_function_prototype_is_a_strict_identity_object() {
    // ECMA-262 GetPrototypeFromConstructor: Type(proto) is Object includes
    // function objects. A function-valued NewTarget.prototype must become the
    // instance's [[Prototype]] by strict identity — never the intrinsic
    // %Object.prototype%, %Function.prototype% or %Intl.<name>.prototype% —
    // and the function object's own properties are inherited through the
    // instance's [[Prototype]] chain (Node v26.13.1 oracle).
    expect(
        r#"
        function ProtoFunction() {}
        ProtoFunction.marker = 7;

        function NT() {}
        NT.prototype = ProtoFunction;
        var n = Reflect.construct(Intl.NumberFormat, ["en"], NT);
        console.log(Object.getPrototypeOf(n) === ProtoFunction);
        console.log(Object.getPrototypeOf(n) === Function.prototype);
        console.log(Object.getPrototypeOf(n) === Intl.NumberFormat.prototype);
        console.log(n instanceof NT);
        console.log(Object.isExtensible(n));
        console.log(n.marker);
        console.log(typeof n.format);
        console.log(typeof Intl.NumberFormat.prototype.resolvedOptions.call(n));

        function ProtoLocale() {}
        ProtoLocale.tag = "fn-locale";
        function LocaleNT() {}
        LocaleNT.prototype = ProtoLocale;
        var l = Reflect.construct(Intl.Locale, ["en"], LocaleNT);
        console.log(Object.getPrototypeOf(l) === ProtoLocale);
        console.log(l instanceof LocaleNT);
        console.log(l.tag);
        "#,
        &[
            "true",
            "false",
            "false",
            "true",
            "true",
            "7",
            "undefined",
            "object",
            "true",
            "true",
            "fn-locale",
        ],
    );
}

#[test]
fn ac2_cross_realm_fallback_unaffected_by_function_prototype_rewrite_bound_proxy() {
    // GetFunctionRealm(NewTarget) is a fixed [[Realm]] fact, not derived from a
    // mutable [[Prototype]] link: rewriting the function's [[Prototype]], using
    // a bound function wrapper, or wrapping in a Proxy with getPrototypeOf /
    // get("prototype") traps must not change the fallback intrinsic realm for
    // a primitive NewTarget.prototype (Node v26.13.1 oracle).
    let mut realm = baojs_interpreter::Realm::new_test262();
    realm
        .run(
            r#"
        var other = $262.createRealm().global;
        var names = [
            "NumberFormat", "DateTimeFormat", "Collator", "Locale",
            "PluralRules", "ListFormat", "Segmenter", "DisplayNames",
            "RelativeTimeFormat"
        ];
        var values = [undefined, null];
        function argsFor(name) {
            if (name === "Locale") return ["de"];
            if (name === "DisplayNames") return ["en", {type: "language"}];
            return [];
        }
        function check(label, makeNewTarget) {
            for (var v = 0; v < values.length; v++) {
                for (var i = 0; i < names.length; i++) {
                    var name = names[i];
                    var nt = makeNewTarget();
                    nt.prototype = values[v];
                    var instance = Reflect.construct(Intl[name], argsFor(name), nt);
                    if (Object.getPrototypeOf(instance) !== other.Intl[name].prototype) {
                        throw new Error(label + " wrong realm for " + name + " value " + v);
                    }
                }
            }
        }
        check("plain", function () { return new other.Function(); });
        check("setproto-null", function () {
            var nt = new other.Function();
            Object.setPrototypeOf(nt, null);
            return nt;
        });
        check("setproto-current-function-prototype", function () {
            var nt = new other.Function();
            Object.setPrototypeOf(nt, Function.prototype);
            return nt;
        });
        check("setproto-other-object-prototype", function () {
            var nt = new other.Function();
            Object.setPrototypeOf(nt, other.Object.prototype);
            return nt;
        });
        check("bound", function () {
            var nt = new other.Function();
            return Function.prototype.bind.call(nt, null);
        });
        check("bound-setproto-null", function () {
            var nt = new other.Function();
            var bound = Function.prototype.bind.call(nt, null);
            Object.setPrototypeOf(bound, null);
            return bound;
        });
        check("bound-setproto-current-function-prototype", function () {
            var nt = new other.Function();
            var bound = Function.prototype.bind.call(nt, null);
            Object.setPrototypeOf(bound, Function.prototype);
            return bound;
        });
        check("proxy-nullproto", function () {
            var nt = new other.Function();
            Object.setPrototypeOf(nt, null);
            return new Proxy(nt, {
                get: function (target, key) {
                    if (key === "prototype") return undefined;
                    return target[key];
                },
                getPrototypeOf: function () { return null; }
            });
        });
        check("proxy-bound", function () {
            var nt = new other.Function();
            var bound = Function.prototype.bind.call(nt, null);
            Object.setPrototypeOf(bound, null);
            return new Proxy(bound, {
                get: function (target, key) {
                    if (key === "prototype") return undefined;
                    return target[key];
                },
                getPrototypeOf: function () { return Function.prototype; }
            });
        });
        check("proxy-target-current-function-prototype", function () {
            var nt = new other.Function();
            Object.setPrototypeOf(nt, Function.prototype);
            return new Proxy(nt, {
                get: function (target, key) {
                    if (key === "prototype") return undefined;
                    return target[key];
                },
                getPrototypeOf: function () { return Function.prototype; }
            });
        });
        "#,
        )
        .expect(
            "cross-realm primitive prototype fallback must ignore function [[Prototype]] rewriting, bound wrappers and Proxy boundaries",
        );
}

#[test]
fn ac2_derived_super_reads_newtarget_prototype_once_early_return_object_reads_none() {
    // Derived constructor via super(): the newTarget prototype is read exactly
    // once (by the parent construct in OrdinaryCreateFromConstructor), not
    // again before the derived body runs. A derived constructor that returns an
    // object without calling super() never triggers that read at all.
    expect(
        r#"
        class MyNumberFormat extends Intl.NumberFormat {
            constructor(locales, options) { super(locales, options); }
        }
        var reads = 0;
        var proxy = new Proxy(MyNumberFormat, {
            get: function (target, key) {
                if (key === "prototype") reads++;
                return target[key];
            }
        });
        var instance = Reflect.construct(MyNumberFormat, ["en"], proxy);
        console.log(reads);
        console.log(Object.getPrototypeOf(instance) === MyNumberFormat.prototype);
        console.log(typeof instance.format);

        class Implicit extends Intl.NumberFormat {}
        var implicitReads = 0;
        var implicitProxy = new Proxy(Implicit, {
            get: function (target, key) {
                if (key === "prototype") implicitReads++;
                return target[key];
            }
        });
        var implicitInstance = Reflect.construct(Implicit, ["en"], implicitProxy);
        console.log(implicitReads);
        console.log(Object.getPrototypeOf(implicitInstance) === Implicit.prototype);

        class Early extends Intl.NumberFormat {
            constructor() { return { early: true }; }
        }
        var earlyReads = 0;
        var earlyProxy = new Proxy(Early, {
            get: function (target, key) {
                if (key === "prototype") earlyReads++;
                return target[key];
            }
        });
        var early = Reflect.construct(Early, [], earlyProxy);
        console.log(earlyReads);
        console.log(early.early);
        console.log(Object.getPrototypeOf(early) === Object.prototype);

        class Bad extends Intl.NumberFormat {
            constructor() { return 1; }
        }
        var badReads = 0;
        var badProxy = new Proxy(Bad, {
            get: function (target, key) {
                if (key === "prototype") badReads++;
                return target[key];
            }
        });
        var badThrew = false;
        try { Reflect.construct(Bad, [], badProxy); }
        catch (e) { badThrew = e instanceof TypeError; }
        console.log(badThrew, badReads);

        class Throwing extends Intl.NumberFormat {
            constructor(locales, options) { super(locales, options); }
        }
        var throwReads = 0;
        var sentinel = { tag: "prototype-get-sentinel" };
        var throwingProxy = new Proxy(Throwing, {
            get: function (target, key) {
                if (key === "prototype") { throwReads++; throw sentinel; }
                return target[key];
            }
        });
        var caught = null;
        try { Reflect.construct(Throwing, ["en"], throwingProxy); }
        catch (e) { caught = e; }
        console.log(caught === sentinel, throwReads);
        "#,
        &[
            "1", "true", "function", "1", "true", "0", "true", "true", "true 0", "true 1",
        ],
    );
}

// ---------------------------------------------------------------------------
// AC3 — IntlLegacyConstructedSymbol Chain + unwrap.
// ---------------------------------------------------------------------------

#[test]
fn ac3_numberformat_legacy_chain_symbol_and_descriptor() {
    // test262 NumberFormat/intl-legacy-constructed-symbol-property.js:
    // Intl.NumberFormat.call(Object.create(Intl.NumberFormat.prototype))
    // returns the same object, installs a Symbol described
    // "IntlLegacyConstructedSymbol" whose value is a NumberFormat instance,
    // with descriptor {writable:false, enumerable:false, configurable:false}.
    expect(
        r#"
        var obj = Object.create(Intl.NumberFormat.prototype);
        var out = Intl.NumberFormat.call(obj, "en");
        console.log(out === obj);
        var syms = Object.getOwnPropertySymbols(out);
        var sym = null;
        for (var i = 0; i < syms.length; i++) { if (syms[i].description === "IntlLegacyConstructedSymbol") sym = syms[i]; }
        console.log(sym !== null);
        console.log(out[sym] instanceof Intl.NumberFormat);
        var d = Object.getOwnPropertyDescriptor(out, sym);
        console.log(d.writable, d.enumerable, d.configurable);
        console.log(out.format(1234) === new Intl.NumberFormat("en").format(1234));
        "#,
        &["true", "true", "true", "false false false", "true"],
    );
}

#[test]
fn ac3_datetimeformat_legacy_chain_symbol_and_descriptor() {
    // test262 DateTimeFormat/intl-legacy-constructed-symbol-property.js shape.
    expect(
        r#"
        var obj = Object.create(Intl.DateTimeFormat.prototype);
        var out = Intl.DateTimeFormat.call(obj, "en");
        console.log(out === obj);
        var syms = Object.getOwnPropertySymbols(out);
        var sym = null;
        for (var i = 0; i < syms.length; i++) { if (syms[i].description === "IntlLegacyConstructedSymbol") sym = syms[i]; }
        console.log(sym !== null);
        console.log(out[sym] instanceof Intl.DateTimeFormat);
        var d = Object.getOwnPropertyDescriptor(out, sym);
        console.log(d.writable, d.enumerable, d.configurable);
        "#,
        &["true", "true", "true", "false false false"],
    );
}

#[test]
fn ac3_legacy_chain_second_call_redefine_throws() {
    // Node v26 oracle: a second Intl.NumberFormat.call on the same legacy
    // object re-defines a non-configurable symbol property ⇒ TypeError.
    expect(
        r#"
        var obj = Object.create(Intl.NumberFormat.prototype);
        Intl.NumberFormat.call(obj, "en");
        var threw = false;
        try { Intl.NumberFormat.call(obj, "en"); }
        catch (e) { threw = e instanceof TypeError; }
        console.log(threw);
        "#,
        &["true"],
    );
}

#[test]
fn ac3_on_unwrap_proxy_observes_fallback_symbol() {
    // test262 NumberFormat/intl-legacy-constructed-symbol-on-unwrap.js:
    // after Chain installs the symbol, calling a prototype method on a Proxy
    // whose `get` trap records the key must observe a Symbol described
    // "IntlLegacyConstructedSymbol".
    expect(
        r#"
        var base = new Intl.NumberFormat("en");
        var legacy = Intl.NumberFormat.call(base, "en");
        var seen = null;
        var proxy = new Proxy(legacy, {
            get: function (t, key) {
                if (typeof key === "symbol" && key.description === "IntlLegacyConstructedSymbol") seen = key;
                return t[key];
            }
        });
        var out = Intl.NumberFormat.prototype.resolvedOptions.call(proxy);
        console.log(typeof out.locale);
        console.log(seen !== null);
        console.log(seen.description);
        "#,
        &["string", "true", "IntlLegacyConstructedSymbol"],
    );
}

#[test]
fn ac3_ordinary_instance_direct_call_installs_symbol_on_receiver() {
    // test262 NumberFormat/intl-legacy-constructed-symbol.js: calling the
    // constructor as a function on an existing instance returns that same
    // instance and installs the fallback symbol on it.
    expect(
        r#"
        var inst = new Intl.NumberFormat("en");
        var out = Intl.NumberFormat.call(inst);
        console.log(out === inst);
        var syms = Object.getOwnPropertySymbols(out);
        var found = false;
        for (var i = 0; i < syms.length; i++) {
            if (syms[i].description === "IntlLegacyConstructedSymbol") found = true;
        }
        console.log(found);
        "#,
        &["true", "true"],
    );
}

#[test]
fn ac3_legacy_chain_uses_ordinary_has_instance_not_symbol_hook() {
    // test262 NumberFormat/constructor-no-instanceof.js / DateTimeFormat:
    // the Chain step must use OrdinaryHasInstance, so a hostile
    // Symbol.hasInstance getter must never be touched by the constructor call.
    // The plain call `Intl.NumberFormat()` has no `this`; the Chain step reads
    // the constructor's own `prototype` directly and never invokes the
    // `instanceof` operator's Symbol.hasInstance lookup.
    expect(
        r#"
        Object.defineProperty(Intl.NumberFormat, Symbol.hasInstance, {
            get: function () { throw new Error("must not be read"); }
        });
        Object.defineProperty(Intl.DateTimeFormat, Symbol.hasInstance, {
            get: function () { throw new Error("must not be read"); }
        });
        Intl.NumberFormat();
        Intl.DateTimeFormat();
        console.log("ok");
        "#,
        &["ok"],
    );
}

#[test]
fn ac3_legacy_methods_unwrap_only_resolved_options_and_format_getter() {
    // ECMA-402: only `resolvedOptions` and the `format` getter call
    // UnwrapNumberFormat / UnwrapDateTimeFormat. formatToParts, formatRange
    // and formatRangeToParts perform RequireInternalSlot directly, so a legacy
    // wrapper throws TypeError and their receiver check must not read the
    // fallback symbol.
    expect(
        r#"
        function makeLegacy(Ctor) {
            var obj = Object.create(Ctor.prototype);
            Ctor.call(obj, "en");
            return obj;
        }
        function probe(fn) {
            try { fn(); return "ok"; }
            catch (e) { return e instanceof TypeError ? "TypeError" : "other"; }
        }
        var legacyNF = makeLegacy(Intl.NumberFormat);
        var legacyDTF = makeLegacy(Intl.DateTimeFormat);
        console.log(typeof Intl.NumberFormat.prototype.resolvedOptions.call(legacyNF));
        console.log(typeof Object.getOwnPropertyDescriptor(Intl.NumberFormat.prototype, "format").get.call(legacyNF));
        console.log(probe(function () { Intl.NumberFormat.prototype.formatToParts.call(legacyNF, 1); }));
        console.log(probe(function () { Intl.NumberFormat.prototype.formatRange.call(legacyNF, 1, 2); }));
        console.log(probe(function () { Intl.NumberFormat.prototype.formatRangeToParts.call(legacyNF, 1, 2); }));
        console.log(typeof Intl.DateTimeFormat.prototype.resolvedOptions.call(legacyDTF));
        console.log(typeof Object.getOwnPropertyDescriptor(Intl.DateTimeFormat.prototype, "format").get.call(legacyDTF));
        console.log(probe(function () { Intl.DateTimeFormat.prototype.formatToParts.call(legacyDTF, 0); }));
        console.log(probe(function () { Intl.DateTimeFormat.prototype.formatRange.call(legacyDTF, 0, 1); }));
        console.log(probe(function () { Intl.DateTimeFormat.prototype.formatRangeToParts.call(legacyDTF, 0, 1); }));

        // formatToParts / formatRange on a Proxy over a legacy wrapper must
        // not observe a symbol Get (RequireInternalSlot fails before any Get).
        var symbolReads = 0;
        var proxy = new Proxy(legacyNF, {
            get: function (target, key) {
                if (typeof key === "symbol" && key.description === "IntlLegacyConstructedSymbol") symbolReads++;
                return target[key];
            }
        });
        console.log(probe(function () { Intl.NumberFormat.prototype.formatToParts.call(proxy, 1); }));
        console.log(symbolReads);
        console.log(typeof Intl.NumberFormat.prototype.resolvedOptions.call(proxy));
        console.log(symbolReads);
        "#,
        &[
            "object",
            "function",
            "TypeError",
            "TypeError",
            "TypeError",
            "object",
            "function",
            "TypeError",
            "TypeError",
            "TypeError",
            "TypeError",
            "0",
            "object",
            "1",
        ],
    );
}

#[test]
fn ac3_unwrap_requires_ordinary_has_instance_before_symbol_get() {
    // UnwrapNumberFormat / UnwrapDateTimeFormat step 2: the fallback symbol
    // Get only runs when OrdinaryHasInstance(%Intl.<Name>%, receiver) is true.
    // A plain object with a planted symbol realizes no legacy unwrap and must
    // not observe the symbol Get (Node v26 oracle).
    expect(
        r#"
        function makeLegacy(Ctor) {
            var obj = Object.create(Ctor.prototype);
            Ctor.call(obj, "en");
            return obj;
        }
        function findSymbol(obj) {
            var syms = Object.getOwnPropertySymbols(obj);
            for (var i = 0; i < syms.length; i++) {
                if (syms[i].description === "IntlLegacyConstructedSymbol") return syms[i];
            }
            return null;
        }
        var legacy = makeLegacy(Intl.NumberFormat);
        var real = findSymbol(legacy);
        var planted = legacy[real];

        // Fake with Intl.NumberFormat.prototype in its prototype chain:
        // OrdinaryHasInstance is true, so a planted symbol unwraps.
        var fake = Object.create(Intl.NumberFormat.prototype);
        Object.defineProperty(fake, real, { value: planted, writable: false, enumerable: false, configurable: false });
        console.log(typeof Intl.NumberFormat.prototype.resolvedOptions.call(fake));

        // Plain object (no Intl.NumberFormat.prototype in chain) with the
        // symbol planted: OrdinaryHasInstance false ⇒ TypeError and no symbol
        // read through a Proxy get trap.
        var plain = {};
        Object.defineProperty(plain, real, { value: planted, writable: false, enumerable: false, configurable: false });
        var plainReads = 0;
        var plainProxy = new Proxy(plain, {
            get: function (target, key) {
                if (key === real) plainReads++;
                return target[key];
            }
        });
        var threw = false;
        try { Intl.NumberFormat.prototype.resolvedOptions.call(plainProxy); }
        catch (e) { threw = e instanceof TypeError; }
        console.log(threw);
        console.log(plainReads);

        // Same gate for DateTimeFormat: fake chaining DateTimeFormat.prototype
        // with its planted symbol unwraps; plain object throws.
        var legacyDTF = makeLegacy(Intl.DateTimeFormat);
        var realDTF = findSymbol(legacyDTF);
        var fakeDTF = Object.create(Intl.DateTimeFormat.prototype);
        Object.defineProperty(fakeDTF, realDTF, { value: legacyDTF[realDTF], writable: false, enumerable: false, configurable: false });
        console.log(typeof Intl.DateTimeFormat.prototype.resolvedOptions.call(fakeDTF));
        var plainDTF = {};
        Object.defineProperty(plainDTF, realDTF, { value: legacyDTF[realDTF], writable: false, enumerable: false, configurable: false });
        threw = false;
        try { Intl.DateTimeFormat.prototype.resolvedOptions.call(plainDTF); }
        catch (e) { threw = e instanceof TypeError; }
        console.log(threw);
        "#,
        &["object", "true", "0", "object", "true"],
    );
}

#[test]
fn ac3_fallback_symbol_is_not_a_js_visible_property_of_intl() {
    // %Intl%.[[FallbackSymbol]] is an internal slot. No own key of the Intl
    // namespace — string, symbol, or the old engine-internal string key —
    // exposes it.
    expect(
        r#"
        var keys = Reflect.ownKeys(Intl);
        var leaked = false;
        for (var i = 0; i < keys.length; i++) {
            var k = keys[i];
            if (typeof k === "string" && k.indexOf("baojs") >= 0) leaked = true;
            if (typeof k === "string" && k.indexOf("fallback") >= 0) leaked = true;
            if (typeof k === "symbol" && k.description === "IntlLegacyConstructedSymbol") leaked = true;
        }
        console.log(leaked);
        console.log(typeof Intl["\u0000baojs-intl-fallback-symbol"]);
        console.log(Intl.propertyIsEnumerable("\u0000baojs-intl-fallback-symbol"));
        var names = Object.getOwnPropertyNames(Intl);
        var foundName = false;
        for (var j = 0; j < names.length; j++) {
            if (names[j].charCodeAt(0) === 0) foundName = true;
        }
        console.log(foundName);
        "#,
        &["false", "undefined", "false", "false"],
    );
}

#[test]
fn ac3_chain_on_proxy_receiver_dispatches_define_property_trap() {
    // Chain's DefinePropertyOrThrow(this, %Intl%.[[FallbackSymbol]], ...) on a
    // Proxy receiver observes the defineProperty trap (Node v26 oracle).
    expect(
        r#"
        var target = Object.create(Intl.NumberFormat.prototype);
        var trapKeys = [];
        var proxy = new Proxy(target, {
            defineProperty: function (t, key, desc) {
                if (typeof key === "symbol") trapKeys.push(key.description);
                return Reflect.defineProperty(t, key, desc);
            }
        });
        var out = Intl.NumberFormat.call(proxy, "en");
        console.log(out === proxy);
        console.log(trapKeys.length);
        console.log(trapKeys[0]);
        console.log(typeof Intl.NumberFormat.prototype.resolvedOptions.call(proxy).locale);
        "#,
        &["true", "1", "IntlLegacyConstructedSymbol", "string"],
    );
}

#[test]
fn ac3_chain_on_frozen_target_throws_type_error() {
    expect(
        r#"
        var target = Object.create(Intl.NumberFormat.prototype);
        Object.preventExtensions(target);
        var threw = false;
        try { Intl.NumberFormat.call(target, "en"); }
        catch (e) { threw = e instanceof TypeError; }
        console.log(threw);
        "#,
        &["true"],
    );
}

// ---------------------------------------------------------------------------
// AC4 — error surface and cross-constructor non-regression.
// ---------------------------------------------------------------------------

#[test]
fn ac4_no_new_type_error_kind_is_type() {
    // The thrown error kind must be TypeError (not an engine Unsupported gap).
    throws("Intl.Locale();");
    throws("Intl.DisplayNames('en', {type: 'language'});");
    throws("Intl.PluralRules();");
    throws("Intl.ListFormat();");
    throws("Intl.Segmenter();");
    throws("Intl.RelativeTimeFormat();");
    // Legacy calls succeed at the top level.
    expect(
        "Intl.Collator(); Intl.DateTimeFormat(); Intl.NumberFormat(); console.log('ok');",
        &["ok"],
    );
}
