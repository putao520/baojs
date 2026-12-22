//! Locale conversion and special-casing regressions (G9f / REQ-BAOJS-040,
//! PRD-REQ-BAOJS-010): `String.prototype.localeCompare`,
//! `String.prototype.toLocaleLowerCase`/`toLocaleUpperCase`, and the
//! `toLocaleString` family on BigInt/Number/Date/Array.
//!
//! Oracle: node v26.13.1 for every asserted string, exception class and
//! expanded special-casing mapping (Turkish/Azeri/Lithuanian conditional
//! SpecialCasing, Greek final sigma, default Unicode mappings); the date
//! locale-formatting case follows the engine's pinned ICU4X 2.4 CLDR 49 data
//! (node v26.13.1 embeds older ICU data returning ASCII spaces and
//! `1.1.1970`). Pinned
//! test262 evidence paths (`test/intl402`):
//! - `String/prototype/localeCompare/throws-same-exceptions-as-Collator.js`
//! - `String/prototype/localeCompare/returns-same-results-as-Collator.js`
//! - `String/prototype/toLocaleLowerCase/special_casing_Azeri.js`,
//!   `special_casing_Lithuanian.js`, `special_casing_Turkish.js`,
//!   `capital_I_with_dot.js`, `validates-all-locale-identifiers.js`
//! - `String/prototype/toLocaleUpperCase/special_casing_Lithuanian.js`,
//!   `special_casing_Turkish.js`, `special_casing_Azeri.js`
//! - `Number/prototype/toLocaleString/returns-same-results-as-NumberFormat.js`,
//!   `throws-same-exceptions-as-NumberFormat.js`, `length.js`
//! - `BigInt/prototype/toLocaleString/throws-same-exceptions-as-NumberFormat.js`,
//!   `this-value-invalid.js`, `length.js`, `prop-desc.js`
//! - `Date/prototype/throws-same-exceptions-as-DateTimeFormat.js`,
//!   `this-value-invalid-date.js`, `toLocaleString/length.js`
//! - `Array/prototype/toLocaleString/calls-toLocaleString-number-elements.js`
//!
//! Tests are written, not executed, in this wave (V-wave runs them on farm).
//!
//! @trace REQ-BAOJS-040 @trace PRD-REQ-BAOJS-010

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

fn expect(source: &str, expected: &[&str]) {
    let lines = run(source);
    let expected: Vec<String> = expected.iter().map(|line| (*line).to_owned()).collect();
    assert_eq!(lines, expected, "unexpected output for:\n{source}");
}

#[test]
fn special_casing_turkic_azerbaijani_and_default_mappings() {
    // node v26.13.1 oracle for every line.
    expect(
        r#"
var lines = [];
lines.push("İ".toLocaleLowerCase("tr"));
lines.push("İ".toLocaleLowerCase("tr"));
lines.push("Ị̇".toLocaleLowerCase("tr"));
lines.push("IȦ".toLocaleLowerCase("tr"));
lines.push("Ì̇".toLocaleLowerCase("tr"));
lines.push("I".toLocaleLowerCase("tr"));
lines.push("İ".toLocaleLowerCase("az"));
lines.push("i".toLocaleUpperCase("tr"));
lines.push("ı".toLocaleUpperCase("tr"));
lines.push("İ".toLocaleUpperCase("tr"));
lines.push("İ".toLocaleUpperCase("az"));
lines.push("İ".toLocaleLowerCase("und"));
lines.push("İ".toLocaleLowerCase("und"));
lines.push("OΣ".toLocaleLowerCase("und"));
lines.push("OΣ".toLocaleLowerCase("tr"));
lines.push("I".toLocaleLowerCase("az-Cyrl"));
lines.push("i".toLocaleUpperCase("az-Cyrl"));
lines.push("İ𐇽".toLocaleLowerCase("tr"));
lines.push("i𝆅".toLocaleUpperCase("tr"));
console.log(lines.join("|"));
"#,
        &[
            "i|i|i\u{0323}|\u{0131}a\u{0307}|\u{0131}\u{0300}\u{0307}|\u{0131}|i|\u{0130}|I|\u{0130}|\u{0130}|i\u{0307}|i\u{0307}|o\u{03C2}|o\u{03C2}|\u{0131}|\u{0130}|i\u{101FD}|\u{0130}\u{1D185}",
        ],
    );
}

#[test]
fn special_casing_lithuanian_conditional_rules() {
    expect(
        r#"
var lines = [];
lines.push("Ì".toLocaleLowerCase("lt"));
lines.push("J̀".toLocaleLowerCase("lt"));
lines.push("Į̀".toLocaleLowerCase("lt"));
lines.push("IÀ".toLocaleLowerCase("lt"));
lines.push("Ì".toLocaleLowerCase("lt"));
lines.push("Í".toLocaleLowerCase("lt"));
lines.push("Ĩ".toLocaleLowerCase("lt"));
lines.push("Ì̥".toLocaleLowerCase("lt"));
lines.push("Ì𐇽".toLocaleLowerCase("lt"));
lines.push("I̥𝆅".toLocaleLowerCase("lt"));
lines.push("i̇".toLocaleUpperCase("lt"));
lines.push("İ".toLocaleUpperCase("lt"));
lines.push("ị̇".toLocaleUpperCase("lt"));
lines.push("i𐇽̇".toLocaleUpperCase("lt"));
lines.push("i".toLocaleUpperCase("lt"));
lines.push("ɉ̇".toLocaleUpperCase("lt"));
lines.push("і̣̇".toLocaleUpperCase("lt"));
console.log(lines.join("|"));
"#,
        &[
            "i\u{0307}\u{0300}|j\u{0307}\u{0300}|\u{012F}\u{0307}\u{0300}|ia\u{0300}|i\u{0307}\u{0300}|i\u{0307}\u{0301}|i\u{0307}\u{0303}|i\u{0307}\u{0325}\u{0300}|i\u{0307}\u{101FD}\u{0300}|i\u{0307}\u{0325}\u{1D185}|I|I\u{0307}|I\u{0323}|I\u{101FD}|I|\u{0248}|\u{0406}\u{0323}",
        ],
    );
}

#[test]
fn locale_list_argument_validation_and_intl_locale_objects() {
    expect(
        r#"
var lines = [];
function err(fn) {
  try { fn(); return "no-throw"; }
  catch (e) { return e.name; }
}
lines.push(err(function () { return "".toLocaleLowerCase(null); }));
lines.push(err(function () { return "".toLocaleLowerCase([NaN]); }));
lines.push(err(function () { return "".toLocaleLowerCase(["i"]); }));
lines.push(err(function () { return "".toLocaleLowerCase(["de_DE"]); }));
lines.push(err(function () { return "".toLocaleLowerCase(["en-US", "this is not a valid locale"]); }));
lines.push("".toLocaleLowerCase(5));
lines.push("I".toLocaleLowerCase(new Intl.Locale("tr")));
lines.push("I".toLocaleLowerCase([new Intl.Locale("tr")]));
lines.push("I".toLocaleLowerCase([, "tr"]));
lines.push(err(function () { return (0).toLocaleString(null); }));
lines.push(err(function () { return (0).toLocaleString([NaN]); }));
lines.push(err(function () { return (0).toLocaleString(["i"]); }));
lines.push(err(function () { return (0n).toLocaleString(null); }));
lines.push(err(function () { return (0n).toLocaleString([NaN]); }));
lines.push(err(function () { return (0n).toLocaleString(["de_DE"]); }));
lines.push(err(function () { return new Date(0).toLocaleString(null); }));
lines.push(err(function () { return new Date(0).toLocaleString([NaN]); }));
lines.push(new Date(NaN).toLocaleString(null));
lines.push(new Date(NaN).toLocaleString(["bad locale"]));
lines.push(new Date(NaN).toLocaleDateString("en", {hour: "long"}));
console.log(lines.join("|"));
"#,
        &[
            // ECMA-402 CanonicalizeLocaleList validates every requested tag
            // (test262 validates-all-locale-identifiers.js expects RangeError;
            // node v26.13.1 deviates there and accepts the list).
            "TypeError|TypeError|RangeError|RangeError|RangeError||\u{0131}|\u{0131}|\u{0131}|TypeError|TypeError|RangeError|TypeError|TypeError|RangeError|TypeError|TypeError|Invalid Date|Invalid Date|Invalid Date",
        ],
    );
}

#[test]
fn string_locale_compare_and_option_exception_parity() {
    expect(
        r#"
var lines = [];
function err(fn) {
  try { fn(); return "no-throw"; }
  catch (e) { return e.name; }
}
var locales = [null, [NaN], ["i"], ["de_DE"]];
for (var i = 0; i < locales.length; i++) {
  var reference = err(function () { return new Intl.Collator(locales[i]); });
  var actual = err(function () { return "".localeCompare("", locales[i]); });
  lines.push(reference + ":" + actual + ":" + (reference === actual));
}
var options = [
  {localeMatcher: null},
  {usage: "invalid"},
  {sensitivity: "invalid"}
];
for (var j = 0; j < options.length; j++) {
  var referenceOption = err(function () { return new Intl.Collator([], options[j]); });
  var actualOption = err(function () { return "".localeCompare("", [], options[j]); });
  lines.push(referenceOption + ":" + actualOption + ":" + (referenceOption === actualOption));
}
lines.push("a".localeCompare("b") < 0);
lines.push("a".localeCompare("a"));
lines.push("b".localeCompare("a") > 0);
lines.push("".localeCompare("", 5));
lines.push("a".localeCompare("b", [], {numeric: true}) < 0);
console.log(lines.join("|"));
"#,
        &[
            "TypeError:TypeError:true|TypeError:TypeError:true|RangeError:RangeError:true|RangeError:RangeError:true|RangeError:RangeError:true|RangeError:RangeError:true|RangeError:RangeError:true|true|0|true|0|true",
        ],
    );
}

#[test]
fn number_and_bigint_to_locale_string_delegate_to_number_format() {
    expect(
        r#"
var lines = [];
for (var i = 0; i < 3; i++) {
  var values = [Infinity, -Infinity, NaN];
  lines.push(values[i].toLocaleString("en", {style: "percent"}));
  lines.push(values[i].toLocaleString("en", {style: "currency", currency: "EUR"}));
}
lines.push((1234.56).toLocaleString("de"));
lines.push((12344501000000000000000000000000000n).toLocaleString("en"));
lines.push((12344501000000000000000000000000000n).toLocaleString("en", {style: "percent"}));
lines.push((123n).toLocaleString("en", {style: "currency", currency: "EUR"}));
lines.push((-123n).toLocaleString("en", {style: "currency", currency: "EUR"}));
lines.push((9007199254740993n).toLocaleString("en"));
lines.push((1234n).toLocaleString("de"));
lines.push((1234).toLocaleString(new Intl.Locale("de")));
lines.push((1234n).toLocaleString(new Intl.Locale("de")));
lines.push((0).toLocaleString("en"));
lines.push((0n).toLocaleString("en"));
lines.push(errNumber());
function errNumber() {
  try { return (0).toLocaleString("en", {style: "invalid"}); }
  catch (e) { return e.name; }
}
var lines2 = [];
lines2.push(lines.join("|"));
console.log(lines2[0]);
"#,
        &[
            "∞%|€∞|-∞%|-€∞|NaN%|€NaN|1.234,56|12,344,501,000,000,000,000,000,000,000,000,000|1,234,450,100,000,000,000,000,000,000,000,000,000%|€123.00|-€123.00|9,007,199,254,740,993|1.234|1.234|1.234|0|0|RangeError",
        ],
    );
}

#[test]
fn number_bigint_and_date_option_exception_parity() {
    expect(
        r#"
var lines = [];
function err(fn) {
  try { fn(); return "no-throw"; }
  catch (e) { return e.name; }
}
var options = [
  {localeMatcher: null},
  {style: "invalid"},
  {style: "currency"},
  {style: "currency", currency: "ßP"},
  {maximumSignificantDigits: -Infinity}
];
for (var i = 0; i < options.length; i++) {
  var refNum = err(function () { return new Intl.NumberFormat([], options[i]); });
  var num = err(function () { return (0).toLocaleString([], options[i]); });
  var big = err(function () { return (0n).toLocaleString([], options[i]); });
  lines.push(refNum + ":" + num + ":" + big);
}
var dateOptions = [
  {localeMatcher: null},
  {timeZone: "invalid"},
  {hour: "long"},
  {formatMatcher: "invalid"}
];
for (var j = 0; j < dateOptions.length; j++) {
  var refDate = err(function () { return new Intl.DateTimeFormat([], dateOptions[j]); });
  var ds = err(function () { return new Date(0).toLocaleDateString([], dateOptions[j]); });
  var dt = err(function () { return new Date(0).toLocaleTimeString([], dateOptions[j]); });
  var dts = err(function () { return new Date(0).toLocaleString([], dateOptions[j]); });
  lines.push(refDate + ":" + ds + ":" + dt + ":" + dts);
}
lines.push(err(function () { return new Date(0).toLocaleDateString("en", {timeStyle: "short"}); }));
lines.push(err(function () { return new Date(0).toLocaleTimeString("en", {dateStyle: "short"}); }));
lines.push(err(function () { return new Date(0).toLocaleDateString("en", {dateStyle: "short", weekday: "short"}); }));
lines.push(err(function () { return Date.prototype.toLocaleString.call(undefined); }));
lines.push(err(function () { return Date.prototype.toLocaleString.call(5); }));
console.log(lines.join("|"));
"#,
        &[
            "RangeError:RangeError:RangeError|RangeError:RangeError:RangeError|TypeError:TypeError:TypeError|RangeError:RangeError:RangeError|RangeError:RangeError:RangeError|RangeError:RangeError:RangeError:RangeError|RangeError:RangeError:RangeError:RangeError|RangeError:RangeError:RangeError:RangeError|RangeError:RangeError:RangeError:RangeError|TypeError|TypeError|TypeError|TypeError|TypeError",
        ],
    );
}

#[test]
fn date_locale_methods_delegate_to_date_time_format() {
    // ICU4X 2.4 CLDR 49 data: en medium/short time patterns carry U+202F
    // before AM/PM; the host normalizes it to ASCII space like V8
    // (`Replace202F`) and JSC. The de medium date renders `dd.MM.y` as CLDR
    // 49 defines it.
    expect(
        r#"
var lines = [];
var d = new Date(0);
var utc = {timeZone: "UTC"};
lines.push(d.toLocaleString("en", utc));
lines.push(d.toLocaleDateString("en", utc));
lines.push(d.toLocaleTimeString("en", utc));
lines.push(d.toLocaleDateString("en", {hour: "numeric", timeZone: "UTC"}));
lines.push(d.toLocaleTimeString("en", {year: "numeric", timeZone: "UTC"}));
lines.push(d.toLocaleString("en", {dateStyle: "short", timeZone: "UTC"}));
lines.push(d.toLocaleString("en", {timeStyle: "short", timeZone: "UTC"}));
lines.push(d.toLocaleString("en", {weekday: "short", timeZone: "UTC"}));
lines.push(d.toLocaleString("en", {era: "short", timeZone: "UTC"}));
lines.push(d.toLocaleDateString("en", {era: "short", timeZone: "UTC"}));
lines.push(d.toLocaleTimeString("en", {hour: "numeric", timeZone: "UTC"}));
lines.push(d.toLocaleString([new Intl.Locale("de")], {timeZone: "UTC"}));
lines.push(new Date(NaN).toLocaleString("en"));
lines.push(new Date(NaN).toLocaleDateString("en"));
lines.push(new Date(NaN).toLocaleTimeString("en"));
console.log(lines.join("|"));
"#,
        &[
            "1/1/1970, 12:00:00 AM|1/1/1970|12:00:00 AM|1/1/1970, 12 AM|1970, 12:00:00 AM|1/1/70|12:00 AM|Thu|1/1/1970 AD, 12:00:00 AM|1/1/1970 AD|12 AM|01.01.1970, 00:00:00|Invalid Date|Invalid Date|Invalid Date",
        ],
    );
}

#[test]
fn array_to_locale_string_delegates_and_skips_nullish_elements() {
    expect(
        r#"
var lines = [];
lines.push([1000, 2000].toLocaleString("en"));
lines.push([1000, 2000].toLocaleString("de", {useGrouping: false}));
lines.push([1000, 2000].toLocaleString("en", {style: "percent"}));
lines.push([null, undefined, 5].toLocaleString("en"));
lines.push([1000, [2000, 3000]].toLocaleString("de"));
lines.push([1000, 2000].toLocaleString("de"));
lines.push([].toLocaleString(null));
lines.push([null].toLocaleString("bad locale"));
lines.push([,].toLocaleString("bad locale"));
function err(fn) {
  try { fn(); return "no-throw"; }
  catch (e) { return e.name; }
}
lines.push(err(function () { return [1].toLocaleString("bad locale"); }));
lines.push(err(function () { return [{toLocaleString: 5}].toLocaleString("en"); }));
console.log(lines.join("|"));
console.log(err(function () { return [1].toLocaleString("bad locale"); }));
console.log(err(function () { return [{toLocaleString: 5}].toLocaleString("en"); }));
"#,
        &[
            "1,000,2,000|1000,2000|100,000%,200,000%|,,5|1.000,2.000,3.000|1.000,2.000||||RangeError|TypeError",
            "RangeError",
            "TypeError",
        ],
    );
}

#[test]
fn bigint_to_locale_string_receiver_and_descriptors() {
    // node v26.13.1 oracle for receiver coercion and the built-in function
    // property shape (also covers test262 this-value-invalid/length/name/
    // prop-desc checks). String(Symbol()) in the message path is the
    // REQ-BAOJS-038 call-form contract.
    expect(
        r#"
var lines = [];
var bad = [undefined, null, false, "5", Symbol(), 5, -1234567.89, NaN, -Infinity,
  {valueOf: function () { return 5; }},
  {valueOf: function () { return 5n; }}];
for (var i = 0; i < bad.length; i++) {
  try { BigInt.prototype.toLocaleString.call(bad[i]); lines.push("no-throw"); }
  catch (e) { lines.push(e.name + ":" + String(bad[i])); }
}
var lengthDesc = Object.getOwnPropertyDescriptor(BigInt.prototype.toLocaleString, "length");
lines.push(lengthDesc.value + ":" + lengthDesc.writable + ":" + lengthDesc.enumerable + ":" + lengthDesc.configurable);
var propDesc = Object.getOwnPropertyDescriptor(BigInt.prototype, "toLocaleString");
lines.push(typeof BigInt.prototype.toLocaleString + ":" + propDesc.writable + ":" + propDesc.enumerable + ":" + propDesc.configurable);
var numLength = Object.getOwnPropertyDescriptor(Number.prototype.toLocaleString, "length");
lines.push(numLength.value + ":" + numLength.writable + ":" + numLength.enumerable + ":" + numLength.configurable);
var strLength = Object.getOwnPropertyDescriptor(String.prototype.localeCompare, "length");
lines.push(strLength.value + ":" + strLength.writable + ":" + strLength.enumerable + ":" + strLength.configurable);
console.log(lines.join("|"));
"#,
        &[
            "TypeError:undefined|TypeError:null|TypeError:false|TypeError:5|TypeError:Symbol()|TypeError:5|TypeError:-1234567.89|TypeError:NaN|TypeError:-Infinity|TypeError:[object Object]|TypeError:[object Object]|0:false:false:true|function:true:false:true|0:false:false:true|1:false:false:true",
        ],
    );
}
