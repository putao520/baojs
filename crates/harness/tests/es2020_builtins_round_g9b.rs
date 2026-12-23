//! REQ-BAOJS-030 / REQ-BAOJS-004 / REQ-BAOJS-038 / REQ-BAOJS-039 ES2020
//! built-in round g9b acceptance evidence.
//!
//! Covers Math static semantics, String.fromCharCode, String.prototype
//! split/replace/match/search (string + RegExp + @@ symbol dispatch and
//! GetSubstitution tokens), the §22.1.3.17 replace step order (searchValue
//! ToString precedes replaceValue coercion), object-literal CreateDataProperty
//! not triggering an inherited setter, and Reflect / Proxy prototype and
//! extensibility cycle guards.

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
fn math_static_semantics() {
    expect(
        r#"
        console.log(Math.PI);
        console.log(Math.max());
        console.log(Math.max(1, NaN, 2));
        console.log(Math.min());
        console.log(1 / Math.min(0, -0));
        console.log(Math.pow(NaN, 0));
        console.log(Math.pow(1, Infinity));
        console.log(Math.floor(-0.5));
        console.log(Math.floor(1));
        "#,
        &[
            "3.141592653589793",
            "-Infinity",
            "NaN",
            "Infinity",
            "-Infinity",
            "1",
            "NaN",
            "-1",
            "1",
        ],
    );
}

#[test]
fn string_from_char_code_semantics() {
    expect(
        r#"
        console.log(String.fromCharCode() === "");
        console.log(String.fromCharCode(72, 105));
        console.log(String.fromCharCode(65.9));
        console.log(String.fromCharCode(-1).charCodeAt(0));
        "#,
        &["true", "Hi", "A", "65535"],
    );
}

#[test]
fn string_split_and_symbol_split_dispatch() {
    expect(
        r#"
        console.log("a,b,c".split(",").join("|"));
        console.log("abc".split("").join(","));
        console.log("abc".split(undefined).join(","));
        console.log("a,b,c".split(",", 2).join(","));
        console.log("a1b2c".split(/(\d)/).join(","));
        var spliced = "abc".split({ [Symbol.split]: function (s, l) { return ["custom", s, l]; } }, 5);
        console.log(spliced.join(","));
        "#,
        &["a|b|c", "a,b,c", "abc", "a,b", "a,1,b,2,c", "custom,abc,5"],
    );
}

#[test]
fn string_replace_step_order_and_substitutions() {
    expect(
        r#"
        console.log("abcabc".replace("b", "X"));
        console.log("abcabc".replace(/b/g, "X"));
        console.log("abc".replace(/b/, function (m, pos, str) { return m + pos + str + arguments.length; }));
        console.log("abc".replace(/(b)/, "[$1|$&|$`|$'|$$]"));
        console.log("abc".replace(/(?<x>b)/, "<$<x>>"));
        console.log("abc".replace("x", "y"));

        var order = [];
        var searchValue = { toString: function () { order.push("search"); return "b"; } };
        var replaceValue = { toString: function () { order.push("replace"); return "X"; } };
        console.log("abc".replace(searchValue, replaceValue));
        console.log(order.join(","));
        "#,
        &[
            "aXcabc",
            "aXcaXc",
            "ab1abc3c",
            "a[b|b|a|c|$]c",
            "a<b>c",
            "abc",
            "aXc",
            "search,replace",
        ],
    );
}

#[test]
fn string_match_and_search_semantics() {
    expect(
        r#"
        console.log("abab".match(/a/g).join(","));
        console.log("abab".match(/x/) === null);
        var empty = "abc".match();
        console.log(empty.length);
        console.log(empty[0] === "");
        console.log("abab".search(/b/));
        console.log("abc".search(/x/));
        "#,
        &["a,a", "true", "1", "true", "1", "-1"],
    );
}

#[test]
fn literal_create_data_property_and_prototype_cycle_guards() {
    expect(
        r#"
        Object.defineProperty(Object.prototype, "x", {
            set: function () { throw new Error("tainted"); },
            configurable: true,
        });
        var o = { x: 1 };
        console.log(o.x);
        delete Object.prototype.x;

        var c = {};
        console.log(Reflect.setPrototypeOf(c, c));
        try {
            Object.setPrototypeOf(c, c);
            console.log("no");
        } catch (e) {
            console.log(e instanceof TypeError);
        }

        var t = {};
        var p = new Proxy(t, { preventExtensions: function () { return true; } });
        try {
            Reflect.preventExtensions(p);
            console.log("no");
        } catch (e) {
            console.log(e instanceof TypeError);
        }
        "#,
        &["1", "false", "true", "true"],
    );
}
