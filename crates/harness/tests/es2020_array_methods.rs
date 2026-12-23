//! REQ-BAOJS-038 AC3/AC4 ES2020 Array.prototype + Object static gaps.
//!
//! Each case runs a real script through `execute_with_host` and asserts
//! observable contract behavior aligned with ECMA-262 (§23.1.3 Array
//! prototype methods, §20.1.2 Object statics, §22.1.1.1 String constructor).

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
fn array_methods_surface_exists_with_spec_lengths() {
    expect(
        r#"
        var names = ["join","push","pop","shift","unshift","map","filter","forEach",
                     "indexOf","lastIndexOf","includes","some","every","reduce",
                     "reduceRight","concat","reverse","fill","flat","flatMap","splice",
                     "find","findIndex","copyWithin","toString","keys","values","entries",
                     "sort","slice","toLocaleString"];
        var missing = [];
        for (var i = 0; i < names.length; i++) {
            if (typeof Array.prototype[names[i]] !== "function") missing.push(names[i]);
        }
        console.log(missing.length, missing.join(","));
        console.log(Array.prototype.join.length, Array.prototype.map.length, Array.prototype.reduce.length);
        console.log(Array.prototype.flat.length, Array.prototype.fill.length, Array.prototype.splice.length);
        "#,
        &["0 ", "1 1 1", "0 1 2"],
    );
}

#[test]
fn array_mutators_and_accessors_semantics() {
    expect(
        r#"
        var a = [1, 2, 3];
        console.log(a.push(4, 5), a.join(","));
        console.log(a.pop(), a.join(","));
        console.log(a.shift(), a.join(","));
        console.log(a.unshift(9, 8), a.join(","));
        console.log(a.indexOf(2), a.lastIndexOf(8), a.includes(9));

        var sparse = [1, , 3];
        console.log(sparse.slice(1).length, sparse.indexOf(undefined), sparse.includes(undefined));

        var mapped = [1, 2, 3].map(function (v) { return v * 2; });
        console.log(mapped.join(","));
        console.log([1, 2, 3].filter(function (v) { return v % 2; }).join(","));
        console.log([1, 2, 3].some(function (v) { return v > 2; }), [1, 2, 3].every(function (v) { return v > 0; }));
        console.log([1, 2, 3].reduce(function (acc, v) { return acc + v; }, 0));
        console.log([1, 2, 3].reduceRight(function (acc, v) { return acc - v; }, 0));

        console.log([1, 2].concat([3], 4).join(","));
        console.log([1, 2, 3].reverse().join(","));
        console.log([1, 2, 3, 4].fill(0, 1, 3).join(","));
        console.log([1, [2, [3]]].flat(2).join(","));
        console.log([1, 2, 3].flatMap(function (v) { return [v, v]; }).join(","));
        var spliced = [1, 2, 3, 4];
        console.log(spliced.splice(1, 2, 9, 8).join(","), spliced.join(","));
        console.log([1, 2, 3, 4].copyWithin(0, 2).join(","));
        console.log([1, 2, 3, 4].findIndex(function (v) { return v === 3; }));
        "#,
        &[
            "5 1,2,3,4,5",
            "5 1,2,3,4",
            "1 2,3,4",
            "5 9,8,2,3,4",
            "2 1 true",
            "2 -1 true",
            "2,4,6",
            "1,3",
            "true true",
            "6",
            "-6",
            "1,2,3,4",
            "3,2,1",
            "1,0,0,4",
            "1,2,3",
            "1,1,2,2,3,3",
            "2,3 1,9,8,4",
            "3,4,3,4",
            "2",
        ],
    );
}

#[test]
fn array_keys_values_entries_iterators() {
    expect(
        r#"
        var k = [10, 20].keys();
        console.log(k.next().value, k.next().value, k.next().done);
        var v = [10, 20].values();
        console.log(v.next().value, v.next().value);
        var e = [10, 20].entries();
        var p = e.next().value;
        console.log(p[0], p[1], e.next().value[1]);
        var it = [1, 2][Symbol.iterator]();
        console.log(it.next().value, it.next().value, it.next().done);
        "#,
        &["0 1 true", "10 20", "0 10 20", "1 2 true"],
    );
}

#[test]
fn object_get_own_property_symbols_and_harness_helpers() {
    expect(
        r#"
        var sym = Symbol("s");
        var o = {a: 1};
        o[sym] = 2;
        var symbols = Object.getOwnPropertySymbols(o);
        console.log(symbols.length, symbols[0] === sym);
        console.log(Object.keys(o).join(","));
        console.log(Object.prototype.propertyIsEnumerable.call(o, "a"));
        console.log(Object.prototype.propertyIsEnumerable.call(o, sym));

        var descs = Object.getOwnPropertyDescriptors({x: 1});
        console.log(descs.x.value, descs.x.enumerable);
        var target = {};
        Object.defineProperties(target, {y: {value: 5, enumerable: true}});
        console.log(target.y, Object.keys(target).join(","));
        "#,
        &["1 true", "a", "true", "true", "1 true", "5 y"],
    );
}

#[test]
fn array_holes_and_generic_receivers() {
    expect(
        r#"
        var seen = "";
        var mapped = [1, , 3].map(function (v, i) { seen += i; return v * 2; });
        console.log(mapped.length, mapped[0], 1 in mapped, mapped[2]);
        console.log(seen);
        console.log([1, , 3].filter(function () { return true; }).join(","));
        var visited = "";
        [1, , 3].forEach(function (v, i) { visited += i; });
        console.log(visited);
        console.log([1, , 3].indexOf(undefined), [1, , 3].includes(undefined), [, 1, , 2].includes(undefined));
        console.log([1, , 3].some(function (v) { return v === undefined; }),
                    [1, , 3].every(function (v) { return v !== undefined; }));
        console.log([1, , 3].reduce(function (x, v) { return x + v; }, 0));
        console.log([1, , 3].reduceRight(function (x, v) { return x + "-" + v; }));
        console.log(Array.prototype.join.call({0: "a", 1: "b", length: 2}, "+"));
        console.log(Array.prototype.indexOf.call("abc", "b"));
        console.log(Array.prototype.includes.call("abc", "bc"));
        console.log(Array.prototype.map.call({0: 1, 1: 2, length: 2}, function (x) { return x + x; }).join(","));
        var nullThrew = false;
        try { Array.prototype.map.call(null, function (x) { return x; }); } catch (e) { nullThrew = e instanceof TypeError; }
        console.log(nullThrew);
        "#,
        &[
            "3 2 false 6",
            "02",
            "1,3",
            "02",
            "-1 true true",
            "false true",
            "4",
            "3-1",
            "a+b",
            "1",
            "false",
            "2,4",
            "true",
        ],
    );
}

#[test]
fn array_callbacks_this_arg_and_exceptions() {
    expect(
        r#"
        console.log([1, 2, 3].map(function (x) { return x * this.k; }, {k: 2}).join(","));
        var mapThrew = false;
        try { [1].map(5); } catch (e) { mapThrew = e instanceof TypeError; }
        console.log(mapThrew);
        var reduceThrew = false;
        try { [].reduce(function (a, b) { return a + b; }); } catch (e) { reduceThrew = e instanceof TypeError; }
        console.log(reduceThrew);
        console.log([7].reduce(function () { return 0; }));
        var sortThrew = false;
        try { [1, 2].sort(5); } catch (e) { sortThrew = e instanceof TypeError; }
        console.log(sortThrew);
        "#,
        &["2,4,6", "true", "true", "7", "true"],
    );
}

#[test]
fn array_concat_flat_splice_and_to_string() {
    expect(
        r#"
        console.log([1, 2].concat([3], 4, [5, 6]).join(","));
        var spread = {};
        spread[Symbol.isConcatSpreadable] = true;
        spread.length = 2;
        spread[0] = "a";
        spread[1] = "b";
        console.log([0].concat(spread).join(","));
        console.log(JSON.stringify([1, [2, [3, [4]]]].flat()));
        console.log(JSON.stringify([1, [2, [3, [4]]]].flat(2)));
        console.log([1, 2].flatMap(function (x) { return [x, x * 10]; }).join(","));
        var sp = [1, 2, 3, 4];
        var removed = sp.splice(1, 2, 9, 8);
        console.log(removed.join(","), sp.join(","));
        console.log(Array.prototype.toString.call({join: function () { return "J"; }}));
        console.log([null, undefined, 1, , 2].join("-"));
        "#,
        &[
            "1,2,3,4,5,6",
            "0,a,b",
            "[1,2,[3,[4]]]",
            "[1,2,3,[4]]",
            "1,10,2,20",
            "2,3 1,9,8,4",
            "J",
            "--1--2",
        ],
    );
}

#[test]
fn object_symbols_and_property_helpers() {
    expect(
        r#"
        var s1 = Symbol("a");
        var s2 = Symbol("b");
        var o = {x: 1};
        o[s1] = 2;
        Object.defineProperty(o, "hidden", {value: 3, enumerable: false});
        o[s2] = 4;
        var syms = Object.getOwnPropertySymbols(o);
        console.log(syms.length, syms[0] === s1, syms[1] === s2);
        console.log(Object.keys(o).join(","));
        console.log(Object.prototype.propertyIsEnumerable.call(o, "x"),
                    Object.prototype.propertyIsEnumerable.call(o, "hidden"),
                    Object.prototype.propertyIsEnumerable.call(o, s1));
        console.log(Object.prototype.propertyIsEnumerable.call("ab", 0),
                    Object.prototype.propertyIsEnumerable.call("ab", "length"));
        var descs = Object.getOwnPropertyDescriptors(o);
        console.log(descs.x.value, descs.x.writable, descs.hidden.enumerable, descs[s1].value);
        var target = {};
        Object.defineProperties(target, {a: {value: 1, enumerable: true}, b: {value: 2, enumerable: false}});
        console.log(target.a, target.b, Object.keys(target).join(","));
        console.log(Array.prototype.values === Array.prototype[Symbol.iterator]);
        console.log(Object.getOwnPropertySymbols.length, Object.defineProperties.length,
                    Object.getOwnPropertyDescriptors.length, Object.prototype.propertyIsEnumerable.length);
        "#,
        &[
            "2 true true",
            "x",
            "true false true",
            "true false",
            "1 true false 2",
            "1 2 a",
            "true",
            "1 2 1 1",
        ],
    );
}

#[test]
fn array_access_observation_order() {
    expect(
        r#"
        var log = "";
        var source = {};
        Object.defineProperty(source, "length", {get: function () { log += "L"; return 2; }});
        Object.defineProperty(source, "0", {get: function () { log += "0"; return "a"; }});
        Object.defineProperty(source, "1", {get: function () { log += "1"; return "b"; }});
        Array.prototype.some.call(source, function (x) { log += "C"; return false; });
        console.log(log);
        "#,
        &["L0C1C"],
    );
}

#[test]
fn array_method_descriptors_and_iterator_identity() {
    expect(
        r#"
        function d(o, k) { return Object.getOwnPropertyDescriptor(o, k); }
        var m = d(Array.prototype, "map");
        console.log(typeof m.value, m.writable, m.enumerable, m.configurable);
        var nm = d(Array.prototype.map, "name");
        console.log(nm.value, nm.writable, nm.enumerable, nm.configurable);
        var ln = d(Array.prototype.map, "length");
        console.log(ln.value, ln.writable, ln.enumerable, ln.configurable);
        var it = d(Array.prototype, Symbol.iterator);
        console.log(typeof it.value, it.value === Array.prototype.values, it.writable, it.enumerable, it.configurable);
        var itname = d(it.value, "name");
        console.log(itname.value, itname.writable);
        console.log(Object.getPrototypeOf([].values()) === Object.getPrototypeOf([][Symbol.iterator]()));
        var x = [1].values();
        console.log(x[Symbol.iterator]() === x);
        var aip = Object.getPrototypeOf([].values());
        console.log(Object.getOwnPropertyNames(aip).join(","));
        var nxt = d(aip, "next");
        console.log(nxt.writable, nxt.enumerable, nxt.configurable);
        console.log(nxt.value.length, nxt.value.name);
        var tag = d(aip, Symbol.toStringTag);
        console.log(tag.value, tag.writable, tag.enumerable, tag.configurable);
        "#,
        &[
            "function true false true",
            "map false false true",
            "1 false false true",
            "function true true false true",
            "values false",
            "true",
            "true",
            "next",
            "true false true",
            "0 next",
            "Array Iterator false false true",
        ],
    );
}

#[test]
fn array_splice_and_search_boundaries() {
    expect(
        r#"
        var sp0 = [1, 2, 3];
        console.log(sp0.splice().length, sp0.join(","));
        var sp1 = [1, 2, 3];
        var r1 = sp1.splice(1);
        console.log(r1.join(","), sp1.join(","));
        var spu = [1, 2, 3];
        var ru = spu.splice(1, undefined, 9);
        console.log(ru.join(","), spu.join(","));
        var spn = [1, 2, 3, 4];
        var rn = spn.splice(-2, 1);
        console.log(rn.join(","), spn.join(","));
        var sph = [1, , 3];
        var rh = sph.splice(1, 1);
        console.log(rh.length, 0 in rh, sph.join(","));
        console.log([1, 2, 3].lastIndexOf(1, undefined), [1, 2, 3].lastIndexOf(3, undefined),
                    [1, 2, 3].indexOf(1, Infinity), [1, 2, 3].lastIndexOf(1, -10),
                    [1, 2, 3].includes(3, -1), [1, 2, 3].includes(1, 1));
        "#,
        &[
            "0 1,2,3",
            "2,3 1",
            " 1,9,2,3",
            "3 1,2,4",
            "1 false 1,3",
            "0 -1 -1 -1 true false",
        ],
    );
}

#[test]
fn array_iterator_exhaustion_latch_and_read_order() {
    expect(
        r#"
        var o = {length: 1, 0: "a"};
        var itv = Array.prototype.values.call(o);
        console.log("latch1", itv.next().value, itv.next().done);
        o.length = 3;
        o[1] = "b";
        o[2] = "c";
        console.log("latch2", itv.next().done);

        var g = 0;
        var src = {length: 2};
        Object.defineProperty(src, "0", {get: function () { g++; return "x"; }, configurable: true});
        Object.defineProperty(src, "1", {get: function () { g++; return "y"; }, configurable: true});
        var kit = Array.prototype.keys.call(src);
        kit.next(); kit.next(); kit.next();
        console.log("keys-get", g);
        var vit = Array.prototype.values.call(src);
        vit.next(); vit.next();
        console.log("vals-get", g);

        var calls = 0;
        var bad = {length: 2, 1: "second"};
        Object.defineProperty(bad, "0", {get: function () { calls++; throw new TypeError("boom"); }, configurable: true});
        var bit = Array.prototype.values.call(bad);
        var threw = false;
        try { bit.next(); } catch (e) { threw = e instanceof TypeError; }
        console.log("advance", threw, bit.next().value, calls);

        var nestedIt, nestedKey, nested = false;
        var al = {};
        Object.defineProperty(al, "length", {get: function () {
            var self = nestedIt;
            if (!nested) {
                nested = true;
                nestedKey = self.next().value;
            }
            return 2;
        }, configurable: true});
        nestedIt = Array.prototype.keys.call(al);
        var outerKey = nestedIt.next().value;
        console.log("nested", nestedKey, outerKey, nestedIt.next().value);
        "#,
        &[
            "latch1 a true",
            "latch2 true",
            "keys-get 0",
            "vals-get 2",
            "advance true second 1",
            "nested 0 0 1",
        ],
    );
}

#[test]
fn array_flat_and_generic_receiver_edges() {
    expect(
        r#"
        console.log(JSON.stringify([1, , 3].flat()), [1, , 3].flat().length);
        console.log(JSON.stringify([1, undefined, 3].flat()), 1 in [1, undefined, 3].flat());
        console.log(JSON.stringify([1, [2, , 3]].flat(2)), JSON.stringify([1, [2, [3]]].flat(-1)));
        console.log(JSON.stringify([1, [2, [3]]].flat(Infinity)));
        console.log([1, 2, 3].flatMap(function (x) { return x === 2 ? [7, 8] : x; }).join(","));
        console.log([1].flatMap(function (x) { return [this.k + x]; }, {k: 10}).join(","));
        console.log(Array.prototype.toString.call({join: 5}));
        console.log((function () { var a = [1]; a.join = 5; return Array.prototype.toString.call(a); })());
        console.log((function () { var a = [1, 2]; a.join = function () { return "X"; }; return a.toString(); })());
        console.log((function () { var r = Array.prototype.concat.call("ab", 1); return r.length + " " + typeof r[0] + " " + String(r[0]) + " " + r[1]; })());
        console.log((function () { var k = Array.prototype.keys.call("ab"); return JSON.stringify([k.next().value, k.next().value, k.next().done]); })());
        console.log((function () { var k = Array.prototype.keys.call(function (a, b) {}); return JSON.stringify([k.next().value, k.next().value, k.next().done]); })());
        "#,
        &[
            "[1,3] 2",
            "[1,null,3] true",
            "[1,2,3] [1,[2,[3]]]",
            "[1,2,3]",
            "1,7,8,3",
            "11",
            "[object Object]",
            "[object Array]",
            "X",
            "2 object ab 1",
            "[0,1,true]",
            "[0,1,true]",
        ],
    );
}

#[test]
fn array_reverse_copywithin_and_concat_holes() {
    expect(
        r#"
        var ra = [1, , 3];
        ra.reverse();
        console.log(JSON.stringify(ra), 0 in ra, 1 in ra);
        console.log(JSON.stringify([1, 2, 3, 4].copyWithin(1, 0)), JSON.stringify([1, 2, 3, 4].copyWithin(0, 1)));
        console.log(JSON.stringify([1, 2, 3, 4, 5].copyWithin(3, 0)), JSON.stringify([1, 2, 3, 4, 5].copyWithin(4, 1)));
        var ch = [, 1];
        var chc = [0].concat(ch);
        console.log(chc.length, 1 in chc, 2 in chc, JSON.stringify(chc));
        "#,
        &[
            "[3,null,1] true false",
            "[1,1,2,3] [2,3,4,4]",
            "[1,2,3,1,2] [1,2,3,4,2]",
            "3 false true [0,null,1]",
        ],
    );
}

#[test]
fn string_of_symbol_returns_descriptive_string_only_in_call_form() {
    expect(
        r#"
        console.log(String(Symbol("x")));
        console.log(String(Symbol()));
        var concatThrew = false;
        try { "" + Symbol("x"); } catch (e) { concatThrew = e instanceof TypeError; }
        console.log(concatThrew);
        var templateThrew = false;
        try { var s = `${Symbol("x")}`; } catch (e) { templateThrew = e instanceof TypeError; }
        console.log(templateThrew);
        var newStringThrew = false;
        try { new String(Symbol("x")); } catch (e) { newStringThrew = e instanceof TypeError; }
        console.log(newStringThrew);
        "#,
        &["Symbol(x)", "Symbol()", "true", "true", "true"],
    );
}
