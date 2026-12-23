//! `Intl.NumberFormat` exact-decimal string regression (REQ-BAOJS-039).
//!
//! The integer and fraction cases drive ECMA-402 `ToIntlMathematicalValue`
//! exact-string paths (`NumberFormat::format_str` / `format_str_to_parts` /
//! `format_range_str` / `format_range_to_parts_str`); the `1e-40000` case pins
//! the fail-closed boundary of that same exact-string path.
//!
//! Pinned oracle: node v26.13.1 (en locale) for the integer/range/fraction
//! cases. The `1e-40000` case deliberately diverges from node v26.13.1
//! (`format("1e-40000")` returns `"0"` on node): the decimal exponent lies
//! outside the `fixed_decimal::Decimal` `i16` range (first and last digit
//! exponent -40000 < `i16::MIN`), and `parse_decimal_grammar` rejects it with
//! `JsError::range` ("Intl.NumberFormat decimal magnitude exceeds exact
//! formatting service range"), i.e. a JS `RangeError` at the boundary — never
//! a fabricated numeric result.
//!
//! @trace REQ-BAOJS-039

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{HostHooks, execute_with_host};

struct Recording(Rc<RefCell<Vec<String>>>);

impl HostHooks for Recording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn run(source: &str) -> Vec<String> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    execute_with_host(source, Box::new(Recording(lines.clone()))).unwrap_or_else(|error| {
        panic!("JS script failed: {error:?}\n--- source ---\n{source}");
    });
    let output = lines.borrow().clone();
    output
}

#[test]
fn number_format_exact_integer_format_to_parts() {
    let lines = run(r#"
var nf = new Intl.NumberFormat("en");
var parts = nf.formatToParts("987654321987654321");
var out = [];
for (var i = 0; i < parts.length; i++) out.push(parts[i].type + ":" + parts[i].value);
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![
            "integer:987|group:,|integer:654|group:,|integer:321|group:,|integer:987|group:,|integer:654|group:,|integer:321",
        ]
    );
}

#[test]
fn number_format_exact_integer_format_range() {
    let lines = run(r#"
var nf = new Intl.NumberFormat("en");
console.log(nf.formatRange("987654321987654321", "987654321987654322"));
"#);
    assert_eq!(
        lines,
        vec!["987,654,321,987,654,321\u{2013}987,654,321,987,654,322"]
    );
}

#[test]
fn number_format_exact_integer_format_range_to_parts() {
    let lines = run(r#"
var nf = new Intl.NumberFormat("en");
var parts = nf.formatRangeToParts("987654321987654321", "987654321987654322");
var out = [];
for (var i = 0; i < parts.length; i++) {
  out.push(parts[i].type + ":" + parts[i].value + ":" + parts[i].source);
}
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![
            "integer:987:startRange|group:,:startRange|integer:654:startRange|group:,:startRange|integer:321:startRange|group:,:startRange|integer:987:startRange|group:,:startRange|integer:654:startRange|group:,:startRange|integer:321:startRange|literal:\u{2013}:shared|integer:987:endRange|group:,:endRange|integer:654:endRange|group:,:endRange|integer:321:endRange|group:,:endRange|integer:987:endRange|group:,:endRange|integer:654:endRange|group:,:endRange|integer:322:endRange",
        ]
    );
}

#[test]
fn number_format_exact_integer_sign_display_always() {
    let lines = run(r#"
var nf = new Intl.NumberFormat("en", {signDisplay: "always"});
var parts = nf.formatToParts("987654321987654321");
var out = [];
for (var i = 0; i < parts.length; i++) out.push(parts[i].type + ":" + parts[i].value);
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![
            "plusSign:+|integer:987|group:,|integer:654|group:,|integer:321|group:,|integer:987|group:,|integer:654|group:,|integer:321",
        ]
    );
}

#[test]
fn number_format_exact_integer_range_equal_endpoints() {
    let lines = run(r#"
var nf = new Intl.NumberFormat("en");
console.log(nf.formatRange("987654321987654321", "987654321987654321"));
"#);
    assert_eq!(lines, vec!["~987,654,321,987,654,321"]);
}

#[test]
fn number_format_exact_fraction_digits_twenty() {
    // Node v26.13.1 oracle: the trailing `1` survives (the default 3-digit
    // maximumFractionDigits would round it away).
    let lines = run(r#"
var nf = new Intl.NumberFormat("en", {maximumFractionDigits: 20});
var parts = nf.formatToParts("0.10000000000000001");
var out = [];
for (var i = 0; i < parts.length; i++) out.push(parts[i].type + ":" + parts[i].value);
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec!["integer:0|decimal:.|fraction:10000000000000001"]
    );
}

#[test]
fn number_format_exact_string_out_of_fixed_decimal_exponent_range() {
    // Boundary: 1e-40000 is outside the fixed_decimal i16 exponent range
    // (first digit exponent -40000, last digit exponent -40000 < i16::MIN =
    // -32768), so the exact path fails closed with a JS RangeError. Node
    // v26.13.1 returns "0" here; this engine refuses that value at the JS
    // boundary instead of fabricating a formatted numeric result.
    let lines = run(r#"
var nf = new Intl.NumberFormat("en");
try {
  console.log("NO_THROW:" + nf.format("1e-40000"));
} catch (error) {
  console.log(error instanceof RangeError ? "RangeError" : "OTHER:" + error.name);
}
"#);
    assert_eq!(lines, vec!["RangeError"]);
}
