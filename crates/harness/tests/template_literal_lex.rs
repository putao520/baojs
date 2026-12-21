//! REQ-BAOJS-041 template-literal substitution lexing.
//!
//! The lexer must find the end of each `${…}` substitution in lexical
//! context (ECMA-262 §12.9.6 TemplateLiteralLexical + InputElementTemplateTail
//! with the parser's InputElementRegExp decision), never by counting
//! characters. These tests pin the forms a character-level scan mishandles:
//! regular expression literals inside `${}`, strings containing `}`, `${`,
//! backticks and escapes, nested template literals, object/block/function
//! braces, comments, division versus regular expression ambiguity, and the
//! `harness/temporalHelpers.js` line 27 shape that motivated the fix.
//!
//! Expected outputs were captured from Node.js v26.13.1 as the reference
//! engine oracle.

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

fn expect_error(source: &str) -> String {
    match run(source) {
        Ok(lines) => panic!("expected a SyntaxError, got success with {lines:?}:\n{source}"),
        Err(error) => {
            assert_eq!(
                error.kind.name(),
                "SyntaxError",
                "unexpected error: {error}"
            );
            format!("{error}")
        }
    }
}

/// The exact line 27 text of the pinned test262 `harness/temporalHelpers.js`:
///
/// ```text
///         return `${objectName}['${propertyKey.replace(/'/g, "\\'")}']`;
/// ```
///
/// It is reproduced verbatim inside a two-parameter function. The function is
/// never called here, so this test proves the line lexes and parses: the
/// `/'/g` regular expression literal sits inside a nested substitution whose
/// single-quoted and double-quoted strings contain `}'`, `\\'` and the
/// surrounding template's quotes and braces.
const TEMPORAL_HELPERS_LINE_27: &str = r#"function formatPropertyName(objectName, propertyKey) {
        return `${objectName}['${propertyKey.replace(/'/g, "\\'")}']`;
}
"#;

/// Evaluation model for the line above: `propertyKey` is an object with its own
/// `replace` method, so the test does not depend on the engine's
/// `String.prototype.replace`. The replacement loop reproduces the observable
/// result of `text.replace(/'/g, "\\'")`: every `'` becomes `\'`.
///
/// The template expression still evaluates the real `/'/g` regular expression
/// literal and the real `"\\'"` string argument; the model only replaces the
/// built-in matching machinery.
const REPLACER_HELPER: &str = r#"var quotedA = { text: "a'b", replace: function (pattern, replacement) {
  var out = "";
  var i = 0;
  while (i < this.text.length) {
    var ch = this.text.charAt(i);
    if (ch === "'") {
      out = out + replacement;
    } else {
      out = out + ch;
    }
    i = i + 1;
  }
  return out;
}};
var quotedB = { text: "'", replace: quotedA.replace };
var quotedC = { text: "x'y'z", replace: quotedA.replace };
function renderProperty(objectName, propertyKey) {
  return `${objectName}['${propertyKey.replace(/'/g, "\\'")}']`;
}
"#;

#[test]
fn temporal_helpers_line_27_morphology_parses_and_evaluates() {
    // Both completion modes the harness runs: sloppy and strict-anchor.
    for prefix in ["", "\"use strict\";\n"] {
        let source = format!("{prefix}{TEMPORAL_HELPERS_LINE_27}");
        expect(&source, &[]);
    }
    let source = format!(
        "{REPLACER_HELPER}
console.log(renderProperty(\"obj\", quotedA));
console.log(renderProperty(\"obj\", quotedB));
console.log(renderProperty(\"\", quotedC));
"
    );
    expect(&source, &["obj['a\\'b']", "obj['\\'']", "['x\\'y\\'z']"]);
}

#[test]
fn substitution_strings_swallow_structural_and_template_characters() {
    let source = r#"
console.log(`a${ "}" }b`);
console.log(`a${ '}' }b`);
console.log(`a${ "`" }b`);
console.log(`a${ '`' }b`);
console.log(`a${ "${" }b`);
console.log(`a${ "a\
b" }b`);
console.log(`a${ "q\\x" }b`);
console.log(`a${ 'it\'s' }b`);
console.log(`a${ "x\"y" }b`);
"#;
    expect(
        source,
        &[
            "a}b", "a}b", "a`b", "a`b", "a${b", "aabb", "aq\\xb", "ait'sb", "ax\"yb",
        ],
    );
}

#[test]
fn substitution_regular_expression_literals_are_whole_tokens() {
    let source = r#"
console.log(`a${/}/.test("}")}b`);
console.log(`a${/[}]/g.test("}")}b`);
console.log(`a${/[/]/.test("/")}b`);
console.log(`a${/'/.test("'")}b`);
console.log(`a${/`/.test("`")}b`);
console.log(`a${/\//.test("/")}b`);
console.log(`a${/a{1,2}/.test("aa")}b`);
console.log(`a${/[{}]/.test("}")}b`);
"#;
    expect(
        source,
        &[
            "atrueb", "atrueb", "atrueb", "atrueb", "atrueb", "atrueb", "atrueb", "atrueb",
        ],
    );
}

#[test]
fn substitution_division_versus_regular_expression_ambiguity() {
    let source = r#"
function id(v) { return v; }
var obj = {};
obj.if = 8;
obj.return = 4;
console.log(`x${8 / 2 / 2}y`);
console.log(`x${10 / 2}y`);
console.log(`x${1 / 2}y`);
console.log(`x${"8" / 2}y`);
console.log(`x${ [8][0] / 2 }y`);
console.log(`x${ (8) / 2 }y`);
console.log(`x${ 1 / /a/.test("a") }y`);
console.log(`x${ 10 / /re/.test("re") }y`);
console.log(`x${ /a/.test("a") / 2 }y`);
console.log(`x${ /a/ / 2 }y`);
console.log(`x${ 1 + /}/.test("}") }y`);
console.log(`x${!/a/.test("b")}y`);
console.log(`x${ true ? /'/.test("'") : "no" }y`);
console.log(`x${ [ /}/.test("}") ][0] }y`);
console.log(`x${ {a: /}/.test("}")}.a }y`);
console.log(`x${ id(/}/.test("}")) }y`);
console.log(`x${ obj.if / 2 }y`);
console.log(`x${ obj.return / 2 }y`);
"#;
    expect(
        source,
        &[
            "x2y", "x5y", "x0.5y", "x4y", "x4y", "x4y", "x1y", "x10y", "x0.5y", "xNaNy", "x2y",
            "xtruey", "xtruey", "xtruey", "xtruey", "xtruey", "x4y", "x2y",
        ],
    );
}

#[test]
fn substitution_object_function_and_block_braces() {
    // Object literals, function bodies and statement blocks all hold their own
    // braces. Inside a function body a `/` after an `if` block or a function
    // declaration starts a regular expression literal, while the `/` after a
    // function expression ends an expression and stays division.
    let source = r#"
console.log(`x${(function () { var o = {a: {b: 1}}; return o.a.b; })()}y`);
console.log(`x${(function () { if (true) { return 2; } return 3; })()}y`);
console.log(`x${(function () { var n = 1; n = n + 1; return n / 2; })()}y`);
console.log(`x${(function () { return `inner${1}`; })()}y`);
console.log(`x${(function () { if (true) {} return /}/.test("}"); })()}y`);
console.log(`x${(function () { var r = { k: /}/.test("}") }; return r.k; })()}y`);
console.log(`x${(function () { if (true) {} /}/.test("}"); return 1; })()}y`);
console.log(`x${(function () { function g() {} /}/.test("}"); return 2; })()}y`);
console.log(`x${(function () {}) / 2}y`);
console.log(`x${({a: 2}).a / 2}y`);
"#;
    expect(
        source,
        &[
            "x1y", "x2y", "x1y", "xinner1y", "xtruey", "xtruey", "x1y", "x2y", "xNaNy", "x1y",
        ],
    );
}

#[test]
fn substitution_comments_hide_braces_and_quotes() {
    let source = r#"
console.log(`a${ 1 /* } ${ ` ' " */ + 2 }b`);
console.log(`a${ 1 // }
 + 2 }b`);
"#;
    expect(source, &["a3b", "a3b"]);
}

#[test]
fn substitution_nested_template_literals() {
    let source = r#"
console.log(`a${1}b${2}c`);
console.log(`${1}${2}${3}`);
console.log(`head${"x"}${`y${4}z`}tail`);
console.log(`a${""}b`);
console.log(`${`a${1}b`}`);
console.log(`x${`a${`b${2}c`}d`}y`);
console.log(`x${ {a: `nested${"}"}`}.a }y`);
"#;
    expect(
        source,
        &[
            "a1b2c",
            "123",
            "headxy4ztail",
            "ab",
            "a1b",
            "xab2cdy",
            "xnested}y",
        ],
    );
}

#[test]
fn unclosed_template_substitution_still_reports_syntax_error() {
    // An unterminated string inside a substitution is a SyntaxError from the
    // ordinary string scanner; the legacy character-scanning message
    // `unterminated string in template` must no longer be produced.
    let unterminated_string = expect_error("var x = `${ 'abc }`;");
    assert!(
        !unterminated_string.contains("unterminated string in template"),
        "an unterminated string must be reported by the string lexer: {unterminated_string}"
    );
    for source in [
        "var x = `${ /abc }`;",
        "var x = `${ `abc }`;",
        "var x = `${ 1 + }`;",
        "var x = `a${1}b;",
        "var x = `${ { a: 1 }`;",
        "var x = `${ /* unterminated }`;",
        "var x = `${ 1 // }\n;",
        "var x = `${ /a/gg }`;",
    ] {
        let message = expect_error(source);
        assert!(
            !message.contains("unterminated string in template"),
            "unexpected legacy template error for {source}: {message}"
        );
    }
}

/// A regular expression literal immediately after `await` inside an async
/// function's template substitution: the `/` token starts an operand
/// expression (ECMA-262 §12.9.6 + §13.2.8), so the lexer must re-scan it as
/// a regular expression literal over its `}` character. Inside a generator,
/// `yield` has the same lexical goal.
#[test]
fn async_generator_await_and_yield_take_regex_operand() {
    let source = r#"
async function fAsync() {
  return `${ await /}/.test("}") }`;
}
function* gGen() {
  return `${ yield /}/.test("}") }`;
}
fAsync().then(function (v) { console.log("async:" + v); });
var g = gGen();
console.log("yield-one:" + g.next().value);
console.log("yield-two:" + g.next(true).value);
"#;
    expect(source, &["yield-one:true", "yield-two:true", "async:true"]);
}

/// `for-of` heads at top level (not inside a substitution): the assignment
/// expression after the `of` separator begins with a regular expression
/// literal (`for (x of /}/…/)`), so the token after `of` must not be read in
/// a division position. Covers plain, destructuring and parenthesized heads.
#[test]
fn for_of_head_rhs_regular_expression_literals() {
    let source = r#"
function runForOf() {
  var out = [];
  for (var x of /}/.test("}") ? ["plain"] : []) { out.push(x); }
  for (const y of /[}]/.test("}") ? ["const"] : []) { out.push(y); }
  for (var {0: ch} of /}/.test("}") ? [["pat"]] : []) { out.push(ch); }
  for (var z of (/}/.test("}") ? ["paren"] : [])) { out.push(z); }
  return out.join(",");
}
console.log(runForOf());
"#;
    expect(source, &["plain,const,pat,paren"]);

    // `for await (... of /.../)` inside an async function in top-level script.
    let source = r#"
async function runForAwait() {
  var out = [];
  for await (var x of /}/.test("}") ? ["awaited"] : []) { out.push(x); }
  return out.join(",");
}
runForAwait().then(function (v) { console.log(v); });
"#;
    expect(source, &["awaited"]);

    // The same forms inside a template substitution body.
    let source = r#"
function inSub() {
  return `${ (function () {
    var out = [];
    for (var x of /}/.test("}") ? ["sub"] : []) { out.push(x); }
    return out.join(",");
  })() }`;
}
async function inSubAwait() {
  return `${ await (async function () {
    var out = [];
    for await (const x of /}/.test("}") ? ["await-sub"] : []) { out.push(x); }
    return out.join(",");
  })() }`;
}
console.log(inSub());
inSubAwait().then(function (v) { console.log(v); });
"#;
    expect(source, &["sub", "await-sub"]);
}

/// Negative controls: `for-of` heads whose `of` is not the separator must not
/// put the following `/` in a regular-expression position.
#[test]
fn for_of_head_identifier_member_and_div_number_controls() {
    let source = r#"
function runControls() {
  var result = [];
  var of = 8;
  for (of / 2; ; ) { result.push("head:" + (of / 2)); break; }
  var a = 4;
  var b = 8;
  for (a, b / 2; ; ) { result.push("comma:" + (b / 2)); break; }
  for (var of of [7]) { result.push("binding:" + of); }
  var obj = { of: 0 };
  for (obj.of of [9]) { result.push("member:" + obj.of); }
  return result.join("|") + "|obj:" + `${ obj.of / 2 }`;
}
console.log(runControls());
"#;
    expect(source, &["head:4|comma:4|binding:7|member:9|obj:4.5"]);
}

/// `await` and `yield` as identifiers (not operators): in non-async/non-generator
/// code, and as `.await`/`.yield` member names inside async/generator code,
/// the following `/` stays division.
#[test]
fn await_and_yield_identifier_and_member_division_controls() {
    let source = r#"
function awaitIdent() {
  var await = 8;
  return `${ await / 2 }`;
}
function yieldIdent() {
  var yield = 8;
  return `${ yield / 2 }`;
}
async function awaitMember() {
  var obj = { await: 8 };
  return `${ obj.await / 2 }`;
}
function* yieldMember() {
  var obj = { yield: 8 };
  return `${ obj.yield / 2 }`;
}
console.log("wait:" + awaitIdent());
console.log("yield:" + yieldIdent());
console.log("yield-member:" + yieldMember().next().value);
awaitMember().then(function (v) { console.log("await-member:" + v); });
"#;
    expect(
        source,
        &["wait:4", "yield:4", "yield-member:4", "await-member:4"],
    );
}

/// Nested ordinary functions reset the async/generator lexical goal inside an
/// async function or generator's substitution: `await`/`yield` there are
/// identifiers and a following `/` is division.
#[test]
fn nested_plain_function_resets_async_generator_goal() {
    let source = r#"
async function fAsync() {
  var inner = function () { var await = 8; return `${ await / 2 }`; };
  return `${ inner() }|${ await Promise.resolve(4) }`;
}
function* gGen() {
  var inner = function () { var yield = 8; return `${ yield / 2 }`; };
  return `${ inner() }`;
}
fAsync().then(function (v) { console.log(v); });
console.log(gGen().next().value);
"#;
    expect(source, &["4", "4|4"]);
}

/// Arrow bodies reset the generator goal and receive the arrow's own async
/// goal. Inside an async arrow the substitution's `await` takes a regex
/// operand; inside a non-async arrow in an async function the `await / 2`
/// remains division.
#[test]
fn arrow_body_async_goal_controls_await_division() {
    let source = r#"
async function fAsync() {
  var g = () => { var await = 8; return `${ await / 2 }`; };
  var h = async () => `${ await /}/.test("}") }`;
  return `${ await h() }|${ g() }`;
}
fAsync().then(function (v) { console.log(v); });
"#;
    expect(source, &["true|4"]);
}

/// `for (let of of xs)` and `for (of of xs)`: `of` is the binding identifier
/// before the separator, so the first `of` does not change the lexical goal.
#[test]
fn for_of_let_binding_and_leading_of_identifier_controls() {
    let source = r#"
"use strict";
function run() {
  var out = [];
  var of = 0;
  for (let of of [7]) { out.push(of); }
  for (of of [8]) { out.push(of); }
  return out.join(",");
}
console.log(run());
"#;
    expect(source, &["7,8"]);
}

/// Object literal and class async/generator methods shape the lexical goal of
/// their own bodies inside a template substitution.
#[test]
fn substitution_object_and_class_method_goals() {
    let source = r#"
function runMethods() {
  var it = { *g() { return `${ yield /}/.test("}") }`; } };
  var gen = it.g();
  var one = gen.next().value;
  var two = gen.next(true).value;
  return `${ one }|${ two }`;
}
console.log(runMethods());
var obj = { async m() { return `${ await /}/.test("}") }`; } };
obj.m().then(function (v) { console.log("object:" + v); });
class ClassAsyncHolder {
  async m() { return `${ await /}/.test("}") }`; }
}
new ClassAsyncHolder().m().then(function (v) { console.log("class:" + v); });
"#;
    expect(source, &["true|true", "object:true", "class:true"]);
}

/// A control head's closing `)` is followed by a statement, so the `{` after
/// `if (…)`, `else`, `for (;;)`, `while (…)` and `switch (…)` opens a block
/// whose closing `}` leaves the stream at a statement start where `/` begins a
/// regular expression literal. A parenthesized expression `)` instead ends an
/// operand, so its `/` stays division; `(async) => await / 2` is a non-async
/// arrow whose `await` identifier is divided by 2.
#[test]
fn control_head_blocks_and_parenthesized_arrow_operands() {
    let source = r#"
console.log(`x${(function () {
  var out = [];
  if (true) {} /}/.test("}") ? out.push("if") : out.push("miss");
  if (false) {} else {} /}/.test("}") ? out.push("else") : out.push("miss");
  for (;;) { break; } /}/.test("}") ? out.push("for") : out.push("miss");
  while (false) {} /}/.test("}") ? out.push("while") : out.push("miss");
  switch (1) {} /}/.test("}") ? out.push("switch") : out.push("miss");
  var a = 8;
  out.push("num:" + a / 2);
  return out.join(",");
})()}y`);
var await = 8;
console.log(`z${ ((async) => await / 2)(1) }w`);
"#;
    expect(source, &["xif,else,for,while,switch,num:4y", "z4w"]);
}
