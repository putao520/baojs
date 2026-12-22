//! REQ-BAOJS-030 ES2020 built-in completion acceptance evidence.
//!
//! Covers Array.prototype sort/slice/find, Object static methods and property
//! descriptors, String locale/case methods and realm primitive prototype
//! lookup, Number/Boolean constructors and prototypes, Date (§21.4),
//! toLocaleString family via the Intl service APIs, and the ToObject/ToLength/
//! CoerceOptionsToObject helper behavior.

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

#[test]
fn promise_closure_smoke() {
    expect(
        r#"
        console.log(typeof Promise);
        console.log(typeof Promise.prototype.then);
        console.log(typeof Promise.resolve);
        console.log(typeof Promise.prototype.catch);
        "#,
        &["function", "function", "function", "function"],
    );
}

#[test]
fn array_sort_slice_find_semantics() {
    expect(
        r#"
        var lex = [10, 2, 1].slice();
        lex.sort();
        console.log(lex.join(","));
        var numeric = [10, 2, 1];
        numeric.sort(function (a, b) { return a - b; });
        console.log(numeric.join(","));

        var stable = [{k: 1, v: "a"}, {k: 0, v: "b"}, {k: 1, v: "c"}, {k: 0, v: "d"}];
        stable.sort(function (a, b) { return a.k - b.k; });
        var order = "";
        for (var i = 0; i < stable.length; i = i + 1) { order += stable[i].v; }
        console.log(order);

        var holes = [3, , undefined, 1];
        holes.sort();
        console.log(holes.length, holes[0], holes[1], holes[2]);
        console.log(Object.prototype.hasOwnProperty.call(holes, "2"));
        console.log(Object.prototype.hasOwnProperty.call(holes, "3"));

        var throwType = false;
        try { [1, 2].sort(5); } catch (e) { throwType = e instanceof TypeError; }
        console.log(throwType);

        var sliced = [1, 2, 3, 4].slice(1, -1);
        console.log(sliced.join(","));
        var sparse = [1, , 3];
        var sparseSlice = sparse.slice(1);
        console.log(sparseSlice.length, sparseSlice[0] === undefined, sparseSlice[1]);
        console.log(Object.prototype.hasOwnProperty.call(sparseSlice, "0"));
        console.log(Array.prototype.slice.call({0: "a", 1: "b", length: 2}, 1).join(","));

        var seen = "";
        var found = [5, , 7].find(function (value, index) {
            seen += index + ":" + (value === undefined ? "u" : value) + ";";
            return value === 7;
        });
        console.log(found, seen);
        console.log([1, 2, 3].find(function (v) { return v === this.limit; }, {limit: 2}));
        var findThrow = false;
        try { [1].find(5); } catch (e) { findThrow = e instanceof TypeError; }
        console.log(findThrow);
        console.log(Array.prototype.sort.length, Array.prototype.slice.length, Array.prototype.find.length);
        "#,
        &[
            "1,10,2",
            "1,2,10",
            "bdac",
            "4 1 3 undefined",
            "true",
            "false",
            "true",
            "2,3",
            "2 true 3",
            "false",
            "b",
            "7 0:5;1:u;2:7;",
            "2",
            "true",
            "1 2 1",
        ],
    );
}

#[test]
fn object_static_methods_descriptors_and_enumeration() {
    expect(
        r#"
        var data = Object.getOwnPropertyDescriptor({a: 1}, "a");
        console.log(data.value, data.writable, data.enumerable, data.configurable);
        console.log(Object.getOwnPropertyDescriptor({a: 1}, "missing") === undefined);

        var locked = {};
        Object.defineProperty(locked, "x", {value: 5});
        var lockedDesc = Object.getOwnPropertyDescriptor(locked, "x");
        console.log(lockedDesc.value, lockedDesc.writable, lockedDesc.enumerable, lockedDesc.configurable);
        locked.x = 9;
        console.log(locked.x);
        var redefineThrew = false;
        try { Object.defineProperty(locked, "x", {value: 6}); } catch (e) { redefineThrew = e instanceof TypeError; }
        console.log(redefineThrew);

        var accessor = {};
        var getter = function () { return 42; };
        Object.defineProperty(accessor, "g", {get: getter, enumerable: true, configurable: true});
        var accessorDesc = Object.getOwnPropertyDescriptor(accessor, "g");
        console.log(accessor.g, accessorDesc.get === getter, accessorDesc.set === undefined, accessorDesc.enumerable, accessorDesc.configurable);
        var setterLog = "";
        Object.defineProperty(accessor, "s", {set: function (v) { setterLog = v; }, configurable: true});
        accessor.s = 7;
        console.log(setterLog);
        var mixedThrew = false;
        try { Object.defineProperty({}, "bad", {get: function () {}, value: 1}); } catch (e) { mixedThrew = e instanceof TypeError; }
        console.log(mixedThrew);

        var proto = {inherited: 9};
        var child = Object.create(proto);
        console.log(Object.getPrototypeOf(child) === proto, child.inherited);
        var withProps = Object.create(proto, {x: {value: 7, enumerable: true}});
        console.log(withProps.x, Object.prototype.hasOwnProperty.call(withProps, "x"));
        var nullProto = Object.create(null);
        console.log(Object.getPrototypeOf(nullProto) === null, Object.prototype.toString.call(nullProto));
        console.log(Object.getPrototypeOf(5) === Number.prototype);
        console.log(Object.getPrototypeOf(true) === Boolean.prototype);
        console.log(Object.getPrototypeOf("s") === String.prototype);
        console.log(Object.getPrototypeOf(Symbol("s")) === Symbol.prototype);
        console.log(Object.getPrototypeOf(5n) === BigInt.prototype);

        var cycle = {};
        var cycleThrew = false;
        try { Object.setPrototypeOf(cycle, cycle); } catch (e) { cycleThrew = e instanceof TypeError; }
        console.log(cycleThrew);
        console.log(Reflect.setPrototypeOf(cycle, cycle));

        var sym = Symbol("s");
        var enumObj = {a: 1};
        Object.defineProperty(enumObj, "hidden", {value: 2, enumerable: false});
        enumObj[sym] = 3;
        Object.defineProperty(enumObj, "acc", {get: function () { return 4; }, enumerable: true});
        console.log(Object.getOwnPropertyNames(enumObj).join(","));
        console.log(Object.keys(enumObj).join(","));
        console.log(Object.values(enumObj).join(","));
        console.log(Object.entries(enumObj).length);

        var ordered = {2: "two", 1: "one", b: "B", a: "A"};
        console.log(Object.keys(ordered).join(","));
        console.log(Object.values(ordered).join(","));

        var assignTarget = Object.assign({}, {a: 1}, null, {b: 2});
        var assignSource = {c: 3};
        Object.defineProperty(assignSource, "skip", {value: 4, enumerable: false});
        var assignSym = Symbol("assign");
        assignSource[assignSym] = 5;
        var assigned = Object.assign(assignTarget, assignSource);
        console.log(assigned.a, assigned.b, assigned.c, assigned.skip, assigned[assignSym]);

        console.log(Object.is(NaN, NaN), Object.is(0, -0), Object.is(0, 0), Object.is(null, null));

        var frozen = {a: 1};
        console.log(Object.isFrozen(frozen), Object.isSealed(frozen), Object.isExtensible(frozen));
        Object.freeze(frozen);
        console.log(Object.isFrozen(frozen), Object.isSealed(frozen), Object.isExtensible(frozen));
        var frozenDesc = Object.getOwnPropertyDescriptor(frozen, "a");
        console.log(frozenDesc.writable, frozenDesc.enumerable, frozenDesc.configurable);
        frozen.a = 2;
        console.log(frozen.a);
        console.log(delete frozen.a);
        var freezeAddThrew = false;
        try { Object.defineProperty(frozen, "b", {value: 1}); } catch (e) { freezeAddThrew = e instanceof TypeError; }
        console.log(freezeAddThrew);

        var sealed = {a: 1};
        Object.seal(sealed);
        console.log(Object.isSealed(sealed), Object.isFrozen(sealed));
        sealed.a = 2;
        console.log(sealed.a);
        var prevented = {a: 1};
        Object.preventExtensions(prevented);
        prevented.b = 2;
        console.log(prevented.b, Object.isExtensible(prevented));

        function sample(first, second) {}
        var lengthDesc = Object.getOwnPropertyDescriptor(sample, "length");
        var nameDesc = Object.getOwnPropertyDescriptor(sample, "name");
        console.log(lengthDesc.value, lengthDesc.writable, lengthDesc.enumerable, lengthDesc.configurable);
        console.log(nameDesc.value, nameDesc.writable, nameDesc.enumerable, nameDesc.configurable);

        console.log(Object.getOwnPropertyDescriptor(Object, "keys").value.length);
        console.log(Object.getOwnPropertyDescriptor(Object, "defineProperty").value.length);
        console.log(Object.getOwnPropertyDescriptor(Object.prototype, "toLocaleString").value.length);
        "#,
        &[
            "1 true true true",
            "true",
            "5 false false false",
            "5",
            "true",
            "42 true true true true",
            "7",
            "true",
            "true 9",
            "7 true",
            "true [object Object]",
            "true",
            "true",
            "true",
            "true",
            "true",
            "true",
            "false",
            "a,hidden,acc",
            "a,acc",
            "1,4",
            "2",
            "1,2,b,a",
            "one,two,B,A",
            "1 2 3 undefined 5",
            "true false true true",
            "false false true",
            "true true false",
            "false true false",
            "1",
            "false",
            "true",
            "true false",
            "2",
            "undefined false",
            "2 false false true",
            "sample false false true",
            "1",
            "3",
            "0",
        ],
    );
}

#[test]
fn string_locale_case_and_primitive_prototype_lookup() {
    expect(
        r#"
        console.log("abc".toUpperCase(), "ABC".toLowerCase());
        console.log("ß".toUpperCase());
        var lone = "\uD800";
        console.log(lone.toUpperCase().length, lone.toUpperCase() === lone);
        console.log("a".localeCompare("b"), "a".localeCompare("a"), "b".localeCompare("a"));
        console.log("ä".localeCompare("a", "de"));
        console.log("a".localeCompare("A", "en", {sensitivity: "base"}));
        console.log("I".toLocaleLowerCase("tr"), "i".toLocaleUpperCase("tr"));
        console.log("I".toLocaleLowerCase("az"));
        console.log("abc".toLocaleString());
        console.log(String.prototype.toLocaleString.call(123));
        console.log(String.prototype.toLocaleString.call(new String("xy")));
        var invalidLocale = false;
        try { "a".toLocaleLowerCase("not a locale"); } catch (e) { invalidLocale = e instanceof RangeError; }
        console.log(invalidLocale);
        var invalidOption = false;
        try { "a".localeCompare("b", "en", {sensitivity: "bogus"}); } catch (e) { invalidOption = e instanceof RangeError; }
        console.log(invalidOption);
        var nullThrow = false;
        try { "a".localeCompare("b", "en", null); } catch (e) { nullThrow = e instanceof TypeError; }
        console.log(nullThrow);
        console.log(String.prototype.toLowerCase.length, String.prototype.toUpperCase.length);
        console.log(String.prototype.localeCompare.length, String.prototype.toLocaleLowerCase.length, String.prototype.toLocaleUpperCase.length);

        console.log("abc".toUpperCase());
        console.log((123).toString());
        console.log((true).valueOf());
        console.log(Symbol("d").description);
        console.log((255n).toString(16));
        console.log(Object.prototype.toString.call(5));
        console.log(Object.prototype.toString.call(true));
        console.log(Object.prototype.toString.call("s"));
        console.log(Object.prototype.toString.call(1n));
        console.log(Object.prototype.toString.call(Symbol("q")));
        console.log(Number.prototype.valueOf());
        console.log(Boolean.prototype.valueOf());
        console.log(String.prototype.length, String.prototype.toString());
        console.log(Object.prototype.toString.call(String.prototype));
        console.log(Object.prototype.toString.call(Number.prototype));
        console.log(Object.prototype.toString.call(Boolean.prototype));
        console.log(Object.prototype.toString.call(Date.prototype));
        "#,
        &[
            "ABC abc",
            "SS",
            "1 true",
            "-1 0 1",
            "1",
            "0",
            "ı İ",
            "ı",
            "abc",
            "123",
            "xy",
            "true",
            "true",
            "true",
            "0 0",
            "1 0 0",
            "ABC",
            "123",
            "true",
            "d",
            "ff",
            "[object Number]",
            "[object Boolean]",
            "[object String]",
            "[object BigInt]",
            "[object Symbol]",
            "0",
            "false",
            "0 ",
            "[object String]",
            "[object Number]",
            "[object Boolean]",
            "[object Object]",
        ],
    );
}

#[test]
fn number_and_boolean_constructors_prototypes_and_formatting() {
    expect(
        r#"
        console.log(Number.EPSILON === 2.220446049250313e-16);
        console.log(Number.MAX_SAFE_INTEGER === 9007199254740991);
        console.log(Number.MIN_SAFE_INTEGER === -9007199254740991);
        console.log(Number.MAX_VALUE > 0, Number.MIN_VALUE > 0);
        console.log(Number.isFinite(1), Number.isFinite("1"), Number.isFinite(Infinity));
        console.log(Number.isInteger(1), Number.isInteger(1.5), Number.isInteger("1"));
        console.log(Number.isNaN(NaN), Number.isNaN("NaN"));
        console.log(Number.isSafeInteger(9007199254740991), Number.isSafeInteger(9007199254740992));
        console.log(Number.parseInt("0x10"), Number.parseInt("12px", 10), Number.parseInt("11", 2));
        console.log(Number.parseFloat(" 3.14xyz"), Number.isNaN(Number.parseFloat("abc")));
        console.log(Number(), Number(""), Number("0x10"), Number(true), Number(null), Number.isNaN(Number(undefined)));
        console.log(Number.length, Number.isFinite.length, Number.parseInt.length, Number.parseFloat.length);
        var constantDesc = Object.getOwnPropertyDescriptor(Number, "MAX_SAFE_INTEGER");
        console.log(constantDesc.writable, constantDesc.enumerable, constantDesc.configurable);

        console.log((255).toString(16), (255).toString(2), (255).toString(36));
        console.log((10).toString());
        console.log((1.25).toFixed(1), (-1.25).toFixed(1), (1.005).toFixed(2), (-0).toFixed(2));
        console.log((12345).toExponential(), (12345).toExponential(2), (0).toExponential(2), (1.25).toExponential(1));
        console.log((12345).toPrecision(2), (1.25).toPrecision(2), (9.99).toPrecision(2), (0).toPrecision(2));
        console.log((0.000123).toPrecision(2), (12345).toPrecision());
        var rangeOk = true;
        try { (1).toString(1); rangeOk = false; } catch (e) { rangeOk = e instanceof RangeError; }
        console.log(rangeOk);
        var fixedRangeOk = true;
        try { (1).toFixed(101); fixedRangeOk = false; } catch (e) { fixedRangeOk = e instanceof RangeError; }
        console.log(fixedRangeOk);
        console.log(Number.prototype.toString.length, Number.prototype.valueOf.length);
        console.log(Number.prototype.toFixed.length, Number.prototype.toExponential.length, Number.prototype.toPrecision.length);
        console.log(Number.prototype.toLocaleString.length);
        console.log(new Number(7).valueOf(), new Number(7).toString(), new Number(7) === 7);
        console.log(Object.prototype.toString.call(new Number(7)));

        var boxedBool = new Boolean(false);
        console.log(Boolean(boxedBool), boxedBool.valueOf(), boxedBool.toString());
        console.log(Boolean(0), Boolean(), Boolean(""), Boolean("x"));
        console.log(Boolean.prototype.valueOf(), Boolean.prototype.toString());
        console.log(Boolean.length, Boolean.prototype.toString.length, Boolean.prototype.valueOf.length);

        console.log((1234.5).toLocaleString("en-US"));
        console.log((1234.5).toLocaleString("de-DE"));
        console.log((NaN).toLocaleString("en-US"), (Infinity).toLocaleString("en-US"), (-Infinity).toLocaleString("en-US"));
        console.log((1234567n).toLocaleString("en-US"));
        "#,
        &[
            "true",
            "true",
            "true",
            "true true",
            "true false false",
            "true false false",
            "true false",
            "true false",
            "16 12 3",
            "3.14 true",
            "0 0 16 1 0 true",
            "1 1 2 1",
            "false false false",
            "ff 11111111 73",
            "10",
            "1.3 -1.3 1.00 0.00",
            "1.2345e+4 1.23e+4 0.00e+0 1.3e+0",
            "1.2e+4 1.3 10 0.0",
            "0.00012 12345",
            "true",
            "true",
            "1 0",
            "1 1 1",
            "0",
            "7 7 false",
            "[object Number]",
            "true false false",
            "false false false true",
            "false false",
            "1 0 0",
            "1,234.5",
            "1.234,5",
            "NaN ∞ -∞",
            "1,234,567",
        ],
    );
}

#[test]
fn date_constructor_getters_setters_and_formatting() {
    expect(
        r#"
        console.log(typeof Date(), typeof Date.now(), Date.length, Date.UTC.length, Date.parse.length);
        console.log(new Date(0).getTime(), new Date(0).valueOf(), new Date(0).toISOString());
        console.log(new Date(0).getUTCFullYear(), new Date(0).getUTCMonth(), new Date(0).getUTCDate());
        console.log(new Date(0).getUTCDay(), new Date(0).getUTCHours(), new Date(0).getUTCMinutes());
        console.log(new Date(0).getUTCSeconds(), new Date(0).getUTCMilliseconds());

        var d = new Date(Date.UTC(2020, 4, 15, 12, 34, 56, 789));
        console.log(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCDay());
        console.log(d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds(), d.getUTCMilliseconds());

        console.log(new Date(99, 0, 1).getFullYear(), new Date(0, 0, 1).getFullYear());
        console.log(Date.UTC(99, 0, 1) === Date.UTC(1999, 0, 1), Date.UTC(0, 0, 1) === Date.UTC(1900, 0, 1));

        var local = new Date(2020, 0, 2, 3, 4, 5, 6);
        console.log(local.getFullYear(), local.getMonth(), local.getDate(), local.getDay());
        console.log(local.getHours(), local.getMinutes(), local.getSeconds(), local.getMilliseconds());
        var offsetDate = new Date(2020, 0, 1);
        console.log(offsetDate.getTime() === Date.UTC(2020, 0, 1) + offsetDate.getTimezoneOffset() * 60000);
        console.log(new Date(2020, 0, 1).getYear());

        console.log(new Date("2020-01-01").getTime() === Date.UTC(2020, 0, 1));
        console.log(new Date("2020-01-01T00:00:00Z").getTime() === Date.UTC(2020, 0, 1));
        console.log(new Date("2020-01-01T00:00:00+08:00").getTime() === Date.UTC(2019, 11, 31, 16, 0, 0));
        console.log(new Date("2020-06-15T12:30:00").getTime() === new Date(2020, 5, 15, 12, 30, 0).getTime());
        console.log(Date.parse("2020-02-30") === Date.UTC(2020, 2, 1));
        console.log(Number.isNaN(Date.parse("nonsense")), Number.isNaN(Date.parse("")));
        console.log(new Date(new Date(123)).getTime());

        var s = new Date(Date.UTC(2020, 0, 1, 12, 0, 0, 0));
        console.log(s.setUTCFullYear(2021) === Date.UTC(2021, 0, 1, 12, 0, 0, 0));
        console.log(s.setUTCMonth(6) === Date.UTC(2021, 6, 1, 12, 0, 0, 0));
        console.log(s.setUTCDate(15) === Date.UTC(2021, 6, 15, 12, 0, 0, 0));
        console.log(s.setUTCHours(5, 30, 15, 250) === Date.UTC(2021, 6, 15, 5, 30, 15, 250));
        console.log(s.setUTCMinutes(10) === Date.UTC(2021, 6, 15, 5, 10, 15, 250));
        console.log(s.setUTCSeconds(20) === Date.UTC(2021, 6, 15, 5, 10, 20, 250));
        console.log(s.setUTCMilliseconds(500) === Date.UTC(2021, 6, 15, 5, 10, 20, 500));
        console.log(s.setTime(0) === 0, s.getTime());

        var localSet = new Date(2020, 0, 1, 10, 20, 30, 400);
        localSet.setHours(11, 22, 33, 444);
        console.log(localSet.getFullYear(), localSet.getMonth(), localSet.getDate());
        console.log(localSet.getHours(), localSet.getMinutes(), localSet.getSeconds(), localSet.getMilliseconds());
        localSet.setFullYear(2021, 5, 15);
        console.log(localSet.getFullYear(), localSet.getMonth(), localSet.getDate(), localSet.getHours());
        localSet.setYear(99);
        console.log(localSet.getFullYear());
        console.log(Number.isNaN(localSet.setYear(NaN)));

        console.log(Number.isNaN(new Date(NaN).setMonth(0)));
        console.log(!Number.isNaN(new Date(NaN).setFullYear(2020)));
        console.log(new Date(NaN).setUTCFullYear(2020) === Date.UTC(2020, 0, 1));

        console.log(new Date(8.64e15).toISOString());
        console.log(new Date(-8.64e15).toISOString());
        console.log(Number.isNaN(new Date(8.64e15 + 1).getTime()));

        console.log(new Date(0).toUTCString());
        console.log(Date.prototype.toGMTString === Date.prototype.toUTCString);
        console.log(new Date(NaN).toString(), new Date(NaN).toUTCString());
        console.log(new Date(NaN).toJSON() === null);
        console.log(new Date(0).toJSON());
        var localString = new Date(2020, 0, 2, 3, 4, 5).toString();
        console.log(localString.indexOf("Thu Jan 02 2020 03:04:05 GMT") === 0);
        console.log(new Date(2020, 0, 2, 3, 4, 5).toDateString() === "Thu Jan 02 2020");
        var timeString = new Date(2020, 0, 2, 3, 4, 5).toTimeString();
        console.log(timeString.indexOf("03:04:05 GMT") === 0);

        var isoThrew = false;
        try { new Date(NaN).toISOString(); } catch (e) { isoThrew = e instanceof RangeError; }
        console.log(isoThrew);
        console.log(Object.prototype.toString.call(Date.prototype));
        var receiverThrew = false;
        try { Date.prototype.getTime(); } catch (e) { receiverThrew = e instanceof TypeError; }
        console.log(receiverThrew);
        var localeReceiverThrew = false;
        try { Date.prototype.toLocaleString.call({}); } catch (e) { localeReceiverThrew = e instanceof TypeError; }
        console.log(localeReceiverThrew);

        console.log(new Date(0).toLocaleString("en-US", {timeZone: "UTC"}));
        console.log(new Date(0).toLocaleDateString("en-US", {timeZone: "UTC"}));
        console.log(new Date(0).toLocaleTimeString("en-US", {timeZone: "UTC"}));
        console.log(new Date(NaN).toLocaleString("en-US", null));
        var conflictThrew = false;
        try { new Date(0).toLocaleString("en-US", {dateStyle: "short", hour: "numeric"}); } catch (e) { conflictThrew = e instanceof TypeError; }
        console.log(conflictThrew);
        var dateTimeStyleThrew = false;
        try { new Date(0).toLocaleDateString("en-US", {timeStyle: "short"}); } catch (e) { dateTimeStyleThrew = e instanceof TypeError; }
        console.log(dateTimeStyleThrew);

        console.log(+new Date(123) === 123);
        console.log(new Date(123) + "" === new Date(123).toString());
        console.log(Date.prototype.setFullYear.length, Date.prototype.toJSON.length, Date.prototype.toISOString.length);
        console.log(Date.prototype[Symbol.toPrimitive].length, Date.prototype[Symbol.toPrimitive].name);
        var genericJson = {valueOf: function () { return 1; }, toISOString: function () { return "iso"; }};
        console.log(Date.prototype.toJSON.call(genericJson));
        var nanJson = {valueOf: function () { return NaN; }, toISOString: function () { return "never"; }};
        console.log(Date.prototype.toJSON.call(nanJson) === null);
        "#,
        &[
            "string number 7 7 1",
            "0 0 1970-01-01T00:00:00.000Z",
            "1970 0 1",
            "4 0 0",
            "0 0",
            "2020 4 15 5",
            "12 34 56 789",
            "1999 1900",
            "true true",
            "2020 0 2 4",
            "3 4 5 6",
            "true",
            "120",
            "true",
            "true",
            "true",
            "true",
            "true",
            "true true",
            "123",
            "true",
            "true",
            "true",
            "true",
            "true",
            "true",
            "true",
            "true 0",
            "2020 0 1",
            "11 22 33 444",
            "2021 5 15 11",
            "1999",
            "true",
            "true",
            "true",
            "true",
            "+275760-09-13T00:00:00.000Z",
            "-271821-04-20T00:00:00.000Z",
            "true",
            "Thu, 01 Jan 1970 00:00:00 GMT",
            "true",
            "Invalid Date Invalid Date",
            "true",
            "1970-01-01T00:00:00.000Z",
            "true",
            "true",
            "true",
            "true",
            "[object Object]",
            "true",
            "true",
            // ICU4X/CLDR en time patterns use U+202F before AM/PM; the host
            // normalizes it to ASCII space like V8 (Replace202F) / JSC.
            "1/1/1970, 12:00:00 AM",
            "1/1/1970",
            "12:00:00 AM",
            "Invalid Date",
            "true",
            "true",
            "true",
            "true",
            "3 1 0",
            "1 [Symbol.toPrimitive]",
            "iso",
            "true",
        ],
    );
}

#[test]
fn to_locale_string_family_and_option_coercion() {
    expect(
        r#"
        console.log(Object.prototype.toLocaleString.call({toString: function () { return "custom"; }}));
        console.log(Object.prototype.toLocaleString.call({}));
        console.log(Array.prototype.toLocaleString.call([null, undefined, 1000, 2000], "en-US"));
        console.log(Array.prototype.toLocaleString.call([1000, 2000], "de-DE"));
        var seenArgs = "";
        var custom = {toLocaleString: function (locales, options) {
            seenArgs = (locales === undefined ? "u" : locales) + ":" + (options === undefined ? "u" : "o");
            return "X";
        }};
        console.log([custom].toLocaleString(), seenArgs);
        console.log(Array.prototype.toLocaleString.call([custom], "en-US", {useGrouping: false}), seenArgs);
        var badElement = {toLocaleString: 5};
        var badElementThrew = false;
        try { [badElement].toLocaleString(); } catch (e) { badElementThrew = e instanceof TypeError; }
        console.log(badElementThrew);

        var nullOptions = false;
        try { (123).toLocaleString("en-US", null); } catch (e) { nullOptions = e instanceof TypeError; }
        console.log(nullOptions);
        console.log((123).toLocaleString("en-US", 5));
        var nullLocales = false;
        try { (123).toLocaleString(null); } catch (e) { nullLocales = e instanceof TypeError; }
        console.log(nullLocales);
        var badLocale = false;
        try { (123).toLocaleString("not a locale"); } catch (e) { badLocale = e instanceof RangeError; }
        console.log(badLocale);
        var badOption = false;
        try { (123).toLocaleString("en-US", {localeMatcher: "bogus"}); } catch (e) { badOption = e instanceof RangeError; }
        console.log(badOption);

        console.log(Array.prototype.toLocaleString.length, Object.prototype.toLocaleString.length);
        console.log(String.prototype.toLocaleString.call(123));
        var stringNullThrew = false;
        try { String.prototype.toLocaleString.call(null); } catch (e) { stringNullThrew = e instanceof TypeError; }
        console.log(stringNullThrew);
        "#,
        &[
            "custom",
            "[object Object]",
            ",,1,000,2,000",
            "1.000,2.000",
            "X u:u",
            "X en-US:o",
            "true",
            "true",
            "123",
            "true",
            "true",
            "true",
            "0 0",
            "123",
            "true",
        ],
    );
}

#[test]
fn to_length_and_to_object_observable_behavior() {
    expect(
        r#"
        console.log(Object.keys(123).length);
        console.log(Object.keys("ab").join(","));
        var boxed = Object.prototype.valueOf.call(5);
        console.log(typeof boxed, boxed.valueOf());
        console.log(Object.prototype.toLocaleString.call(5));
        console.log(Object.prototype.toString.call(Object.prototype.valueOf.call("s")));
        console.log(Object.prototype.toString.call(Object.prototype.valueOf.call(1n)));
        console.log(Object.prototype.toString.call(Object.prototype.valueOf.call(Symbol("z"))));

        var arrayLike = {length: 2.9, 0: "a", 1: "b", 2: "c"};
        console.log(Array.prototype.slice.call(arrayLike).join(","));
        console.log(Array.prototype.slice.call(arrayLike, 1).length);
        var visited = "";
        Array.prototype.find.call(arrayLike, function (value, index) {
            visited += index + ":" + value + ";";
            return false;
        });
        console.log(visited);
        var sortedLike = {length: 3, 0: "c", 1: "a", 2: "b"};
        Array.prototype.sort.call(sortedLike);
        console.log(sortedLike[0], sortedLike[1], sortedLike[2], sortedLike.length);

        function sum2(a, b) { return a + b; }
        console.log(sum2.apply(null, {length: 2.9, 0: 1, 1: 2, 2: 3}));
        var applyThrow = false;
        try { sum2.apply(null, 5); } catch (e) { applyThrow = e instanceof TypeError; }
        console.log(applyThrow);
        "#,
        &[
            "0",
            "0,1",
            "object 5",
            "5",
            "[object String]",
            "[object BigInt]",
            "[object Symbol]",
            "a,b",
            "1",
            "0:a;1:b;",
            "a b c 3",
            "3",
            "true",
        ],
    );
}

#[test]
fn string_index_of_and_base_methods() {
    expect(
        r#"
        console.log("hello world".indexOf("o"), "hello world".indexOf("o", 5), "hello world".indexOf("z"));
        console.log("abc".indexOf(""), "abc".indexOf("", 10), "abc".indexOf("a", -5), "abc".indexOf("a", NaN));
        console.log("undefined".indexOf(), "abc".indexOf());
        console.log("banana".lastIndexOf("an"), "banana".lastIndexOf("a"), "abc".lastIndexOf(""), "abc".lastIndexOf("", -1), "banana".lastIndexOf("a", NaN));
        console.log("A".charCodeAt(0), "A".charCodeAt(1), "😀".charCodeAt(0), "😀".codePointAt(0), "😀".codePointAt(1), "😀".codePointAt(2));
        console.log("a".concat("b", 1), "ab".concat(), "abc".concat("").length);
        console.log("hello".includes("ell"), "hello".includes("ell", 1), "hello".includes("ell", 2), "undefined".includes());
        console.log("hello".startsWith("he"), "hello".startsWith("el", 1), "hello".startsWith("he", -1), "hello".startsWith("", 99));
        console.log("hello".endsWith("lo"), "hello".endsWith("hell", 4), "hello".endsWith("hello", 0), "undefined".endsWith());
        console.log("abcdef".slice(1, -1), "abcdef".slice(-4, -1), "abcdef".slice(5, 2) === "", "abcdef".slice(NaN, 2));
        console.log("abcdef".substring(3, 1), "abcdef".substring(-2, 2), "abcdef".substring(2));
        console.log("ab".repeat(3), "ab".repeat(0) === "", "x".repeat(2.9));
        var repeatNegative = false;
        try { "a".repeat(-1); } catch (e) { repeatNegative = e instanceof RangeError; }
        var repeatInfinity = false;
        try { "a".repeat(Infinity); } catch (e) { repeatInfinity = e instanceof RangeError; }
        console.log(repeatNegative, repeatInfinity);
        console.log("abc".padStart(6, "xy"), "abc".padEnd(5, "12"), "abc".padStart(2), "abc".padEnd(0), "abc".padStart(4) === " abc", "abc".padEnd(5, "") === "abc");
        console.log("  abc  ".trim(), "  abc  ".trim().length, "  abc  ".trimStart().length, "  abc  ".trimEnd().length, String.prototype.trimLeft === String.prototype.trimStart, String.prototype.trimRight === String.prototype.trimEnd);
        var ws = " ﻿\u0009\u000Aabc\u000D";
        console.log(ws.trim() === "abc");
        var incReject = false;
        try { "abc".includes(/a/); } catch (e) { incReject = e instanceof TypeError; }
        var swReject = false;
        try { "abc".startsWith(/a/); } catch (e) { swReject = e instanceof TypeError; }
        var ewReject = false;
        try { "abc".endsWith(/a/); } catch (e) { ewReject = e instanceof TypeError; }
        console.log(incReject, swReject, ewReject);
        console.log(String.prototype.indexOf.length, String.prototype.lastIndexOf.length, String.prototype.slice.length, String.prototype.substring.length, String.prototype.trim.length, String.prototype.repeat.length, String.prototype.padStart.length, String.prototype.padEnd.length, String.prototype.includes.length, String.prototype.startsWith.length, String.prototype.endsWith.length, String.prototype.charCodeAt.length, String.prototype.codePointAt.length, String.prototype.concat.length);
        console.log(String.prototype.indexOf.name, String.prototype.trimStart.name, String.prototype.trimLeft.name, String.prototype.trimEnd.name, String.prototype.trimRight.name);
        "#,
        &[
            "4 7 -1",
            "0 3 0 0",
            "0 -1",
            "3 5 3 0 5",
            "65 NaN 55357 128512 56832 undefined",
            "ab1 ab 3",
            "true true false true",
            "true true true true",
            "true true false true",
            "bcde cde true ab",
            "bc ab cdef",
            "ababab true xx",
            "true true",
            "xyxabc abc12 abc abc true true",
            "abc 3 5 5 true true",
            "true",
            "true true true",
            "1 1 2 2 0 1 1 1 1 1 1 1 1 1",
            "indexOf trimStart trimStart trimEnd trimEnd",
        ],
    );
}

#[test]
fn function_metadata_and_method_shapes() {
    expect(
        r#"
        function decl(a, b = 1, c) { return a + b + c; }
        var declName = Object.getOwnPropertyDescriptor(decl, "name");
        var declLength = Object.getOwnPropertyDescriptor(decl, "length");
        console.log(declName.value, declName.writable, declName.enumerable, declName.configurable);
        console.log(declLength.value, declLength.writable, declLength.enumerable, declLength.configurable);
        console.log(typeof decl.prototype);
        function rest(a, ...more) {}
        console.log(rest.length, rest.name);
        var named = function inner(x, y) {};
        console.log(named.name, named.length);
        var anon = function(x, y = 2, ...z) {};
        console.log(anon.name, anon.length);
        var assigned;
        assigned = function(z) {};
        console.log(assigned.name, assigned.length);
        var propObj = { p: function(a) {} };
        console.log(propObj.p.name, propObj.p.length, typeof propObj.p.prototype);
        var key = "computedProp";
        var compObj = { [key]: function(a, b = 1) {} };
        console.log(compObj.computedProp.name, compObj.computedProp.length);
        var obj = {
            m(a, b = 1) { return a + b; },
            get g() { return 7; },
            set s(v) { this._s = v; },
            [key + "Method"](x) { return x; }
        };
        console.log(obj.m(2), obj.m.name, obj.m.length, typeof obj.m.prototype, obj.g, obj.g);
        obj.s = 9;
        console.log(obj._s);
        var gDesc = Object.getOwnPropertyDescriptor(obj, "g");
        console.log(gDesc.get.name, gDesc.get.length, typeof gDesc.get.prototype);
        var sDesc = Object.getOwnPropertyDescriptor(obj, "s");
        console.log(sDesc.set.name, sDesc.set.length);
        console.log(obj.computedPropMethod.name, obj.computedPropMethod.length);
        var mThrew = false;
        try { new obj.m(); } catch (e) { mThrew = e instanceof TypeError; }
        console.log(mThrew);
        class C {
            constructor(a, b = 1) { this.a = a; this.b = b; }
            m(x) { return x + 1; }
            static sm(y, z = 2) { return y + z; }
            get cg() { return 11; }
            set cs(v) { this._cs = v; }
        }
        var c = new C(5);
        console.log(c.a, c.b, c.m(1), C.sm(3));
        console.log(C.name, C.length);
        var protoDesc = Object.getOwnPropertyDescriptor(C, "prototype");
        console.log(protoDesc.writable, protoDesc.enumerable, protoDesc.configurable);
        console.log(C.prototype.m.name, C.prototype.m.length, typeof C.prototype.m.prototype);
        console.log(C.sm.name, C.sm.length, typeof C.sm.prototype);
        var cgDesc = Object.getOwnPropertyDescriptor(C.prototype, "cg");
        console.log(cgDesc.get.name, cgDesc.get.length, typeof cgDesc.get.prototype);
        var csDesc = Object.getOwnPropertyDescriptor(C.prototype, "cs");
        console.log(csDesc.set.name, csDesc.set.length);
        var cmThrew = false;
        try { new C.prototype.m(); } catch (e) { cmThrew = e instanceof TypeError; }
        console.log(cmThrew);
        c.cs = 12;
        console.log(c.cg, c._cs);
        var ExprClass = class { m() {} };
        console.log(ExprClass.name, ExprClass.length, ExprClass.prototype.m.name, ExprClass.prototype.m.length);
        var NamedClass = class Inner { constructor(x) {} };
        console.log(NamedClass.name, NamedClass.length);
        "#,
        &[
            "decl false false true",
            "1 false false true",
            "object",
            "1 rest",
            "inner 2",
            "anon 1",
            "assigned 1",
            "p 1 object",
            "computedProp 1",
            "3 m 1 undefined 7 7",
            "9",
            "get g 0 undefined",
            "set s 1",
            "computedPropMethod 1",
            "true",
            "5 1 2 5",
            "C 1",
            "false false false",
            "m 1 undefined",
            "sm 1 undefined",
            "get cg 0 undefined",
            "set cs 1",
            "true",
            "11 12",
            "ExprClass 0 m 0",
            "Inner 1",
        ],
    );
}

#[test]
fn array_is_array_static_method() {
    expect(
        r#"
        console.log(Array.isArray([]), Array.isArray([1, 2]));
        console.log(Array.isArray({length: 0}), Array.isArray("x"), Array.isArray(1), Array.isArray(null), Array.isArray());
        console.log(Array.isArray(Array.prototype), Array.isArray(Object.create(Array.prototype)));
        console.log(Array.isArray((function () { return arguments; })()), Array.isArray(new Proxy([], {})), Array.isArray(new Proxy({}, {})));
        var revoked = Proxy.revocable([], {});
        revoked.revoke();
        var revokedThrew = false;
        try { Array.isArray(revoked.proxy); } catch (e) { revokedThrew = e instanceof TypeError; }
        console.log(revokedThrew);
        var d = Object.getOwnPropertyDescriptor(Array, "isArray");
        console.log(typeof d.value, d.value.name, d.value.length, d.writable, d.enumerable, d.configurable);
        console.log(Array.isArray.name, Array.isArray.length);
        "#,
        &[
            "true true",
            "false false false false false",
            "true false",
            "false true false",
            "true",
            "function isArray 1 true false true",
            "isArray 1",
        ],
    );
}
