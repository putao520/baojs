//! REQ-BAOJS-033: NumberFormat digit/rounding options (B-15),
//! resolvedOptions full field order (B-16), formatRange/formatRangeToParts
//! (B-17), and PluralRules options/resolvedOptions (B-19).
//!
//! Node v26.13.1 oracle evidence for each assertion group:
//! - B-15: `node -e` probes against `Intl.NumberFormat` with
//!   minimum/maximum Fraction/SignificantDigits, roundingMode,
//!   roundingIncrement, roundingPriority, trailingZeroDisplay,
//!   minimumIntegerDigits, numberingSystem, NaN/Infinity, missing currency.
//! - B-16: `Object.keys(fmt.resolvedOptions()).join(",")` and value joins
//!   for default, currency, unit, compact, significant-digits and
//!   useGrouping:false shapes.
//! - B-17: `formatRange` / `formatRangeToParts` probes for decimal and
//!   currency (en USD maximumFractionDigits:0), reversed endpoints, NaN and
//!   undefined errors.
//! - B-19: `Intl.PluralRules` getter-order probes, resolvedOptions key/value
//!   joins, select rounding probes and selectRange error probes.
//!
//! @trace REQ-BAOJS-033
use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{ErrorKind, HostHooks, execute_with_host};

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

fn fails(source: &str) -> ErrorKind {
    match execute_with_host(
        source,
        Box::new(Recording(Rc::new(RefCell::new(Vec::new())))),
    ) {
        Ok(_) => panic!("expected JS error for script:\n{source}"),
        Err(error) => error.kind,
    }
}

#[test]
fn number_format_digit_and_rounding_options_affect_formatting_b15() {
    let lines = run(r#"
var out = [];
function f(opts, value) { return new Intl.NumberFormat("en", opts).format(value); }
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, roundingMode: "ceil"}, -1.234));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, roundingMode: "floor"}, -1.234));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, roundingMode: "expand"}, -1.234));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, roundingMode: "trunc"}, -1.234));
out.push(f({maximumFractionDigits: 0, roundingMode: "halfEven"}, 2.5));
out.push(f({maximumFractionDigits: 0, roundingMode: "halfEven"}, 3.5));
out.push(f({minimumSignificantDigits: 2, maximumSignificantDigits: 4}, 1.2));
out.push(f({minimumSignificantDigits: 3, maximumSignificantDigits: 3}, 1.2345));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, minimumSignificantDigits: 2, maximumSignificantDigits: 4, roundingPriority: "morePrecision"}, 123.456));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, minimumSignificantDigits: 2, maximumSignificantDigits: 4, roundingPriority: "lessPrecision"}, 123.456));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, minimumSignificantDigits: 2, maximumSignificantDigits: 4, roundingPriority: "morePrecision"}, 0));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, minimumSignificantDigits: 2, maximumSignificantDigits: 4, roundingPriority: "lessPrecision"}, 0));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, roundingIncrement: 5}, 1.23));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, roundingIncrement: 5}, 1.37));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, trailingZeroDisplay: "stripIfInteger"}, 1));
out.push(f({minimumFractionDigits: 2, maximumFractionDigits: 2, trailingZeroDisplay: "stripIfInteger"}, 1.5));
out.push(f({minimumIntegerDigits: 5}, 1));
out.push(f({numberingSystem: "thai"}, 1234.5));
out.push(f({style: "percent"}, 1.2345));
out.push(f({style: "percent", minimumFractionDigits: 2, maximumFractionDigits: 2}, 1.2345));
out.push(f({style: "currency", currency: "USD", minimumFractionDigits: 0, maximumFractionDigits: 0}, 3));
out.push(new Intl.NumberFormat("en").format(NaN));
out.push(new Intl.NumberFormat("en").format(Infinity));
out.push(new Intl.NumberFormat("en").format(-Infinity));
out.push(new Intl.NumberFormat("en", {signDisplay: "always"}).format(NaN));
out.push(new Intl.NumberFormat("en", {signDisplay: "exceptZero"}).format(-0));
out.push(new Intl.NumberFormat("en").format(-0));
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![
            "-1.23|-1.24|-1.24|-1.23|2|4|1.2|1.23|123.46|123.5|0.0|0.00|1.25|1.35|1|1.50|00,001|\u{0e51},\u{0e52}\u{0e53}\u{0e54}.\u{0e55}|123%|123.45%|$3|NaN|\u{221e}|-\u{221e}|+NaN|0|-0"
        ]
    );
}

#[test]
fn number_format_missing_currency_is_type_error_b15() {
    assert_eq!(
        fails("new Intl.NumberFormat('en', {style: 'currency'});"),
        ErrorKind::Type
    );
}

#[test]
fn number_format_option_getter_order_matches_ecma402() {
    let lines = run(r#"
var keys = [
  "localeMatcher", "numberingSystem", "style", "currency", "currencyDisplay",
  "currencySign", "unit", "unitDisplay", "notation", "minimumIntegerDigits",
  "minimumFractionDigits", "maximumFractionDigits", "minimumSignificantDigits",
  "maximumSignificantDigits", "roundingIncrement", "roundingMode",
  "roundingPriority", "trailingZeroDisplay", "compactDisplay", "useGrouping",
  "signDisplay"
];
var log = [];
var options = {};
for (var i = 0; i < keys.length; i++) {
  (function (key) {
    Object.defineProperty(options, key, {
      enumerable: true,
      get: function () { log.push(key); return undefined; }
    });
  })(keys[i]);
}
new Intl.NumberFormat("en", options);
console.log(log.join(","));
"#);
    assert_eq!(
        lines,
        vec![
            "localeMatcher,numberingSystem,style,currency,currencyDisplay,currencySign,unit,unitDisplay,notation,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,minimumSignificantDigits,maximumSignificantDigits,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay,compactDisplay,useGrouping,signDisplay"
        ]
    );
}

#[test]
fn number_format_resolved_options_full_field_order_b16() {
    let lines = run(r#"
function describe(fmt) {
  var ro = fmt.resolvedOptions();
  var keys = Object.keys(ro);
  var values = [];
  for (var i = 0; i < keys.length; i++) {
    var value = ro[keys[i]];
    values.push(typeof value + ":" + String(value));
  }
  return keys.join(",") + "\n" + values.join("|");
}
console.log(describe(new Intl.NumberFormat("en")));
console.log(describe(new Intl.NumberFormat("en", {style: "currency", currency: "usd"})));
console.log(describe(new Intl.NumberFormat("en", {style: "unit", unit: "meter", unitDisplay: "long"})));
console.log(describe(new Intl.NumberFormat("en", {notation: "compact"})));
console.log(describe(new Intl.NumberFormat("en", {minimumSignificantDigits: 2, maximumSignificantDigits: 4})));
console.log(describe(new Intl.NumberFormat("en", {useGrouping: false})));
"#);
    assert_eq!(
        lines,
        vec![
            "locale,numberingSystem,style,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,useGrouping,notation,signDisplay,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:latn|string:decimal|number:1|number:0|number:3|string:auto|string:standard|string:auto|number:1|string:halfExpand|string:auto|string:auto",
            "locale,numberingSystem,style,currency,currencyDisplay,currencySign,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,useGrouping,notation,signDisplay,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:latn|string:currency|string:USD|string:symbol|string:standard|number:1|number:2|number:2|string:auto|string:standard|string:auto|number:1|string:halfExpand|string:auto|string:auto",
            "locale,numberingSystem,style,unit,unitDisplay,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,useGrouping,notation,signDisplay,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:latn|string:unit|string:meter|string:long|number:1|number:0|number:3|string:auto|string:standard|string:auto|number:1|string:halfExpand|string:auto|string:auto",
            "locale,numberingSystem,style,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,minimumSignificantDigits,maximumSignificantDigits,useGrouping,notation,compactDisplay,signDisplay,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:latn|string:decimal|number:1|number:0|number:0|number:1|number:2|string:min2|string:compact|string:short|string:auto|number:1|string:halfExpand|string:morePrecision|string:auto",
            "locale,numberingSystem,style,minimumIntegerDigits,minimumSignificantDigits,maximumSignificantDigits,useGrouping,notation,signDisplay,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:latn|string:decimal|number:1|number:2|number:4|string:auto|string:standard|string:auto|number:1|string:halfExpand|string:auto|string:auto",
            "locale,numberingSystem,style,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,useGrouping,notation,signDisplay,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:latn|string:decimal|number:1|number:0|number:3|boolean:false|string:standard|string:auto|number:1|string:halfExpand|string:auto|string:auto",
        ]
    );
}

#[test]
fn number_format_format_range_and_parts_b17() {
    let lines = run(r#"
var decimal = new Intl.NumberFormat("en");
console.log(decimal.formatRange(3, 5));
console.log(decimal.formatRange(5, 3));
function partText(parts) {
  var text = [];
  for (var i = 0; i < parts.length; i++) {
    text.push(parts[i].type + ":" + parts[i].value + ":" + parts[i].source);
  }
  return text.join("|");
}
function partJoin(parts) {
  var text = "";
  for (var i = 0; i < parts.length; i++) {
    text = text + parts[i].value;
  }
  return text;
}
var decimalParts = decimal.formatRangeToParts(3, 5);
console.log(partText(decimalParts));
console.log(partJoin(decimalParts) === decimal.formatRange(3, 5));
var currency = new Intl.NumberFormat("en", {style: "currency", currency: "USD", maximumFractionDigits: 0});
console.log(currency.formatRange(3, 5));
console.log(currency.formatRange(2.9, 3.1));
console.log(partText(currency.formatRangeToParts(3, 5)));
console.log(partText(currency.formatRangeToParts(2.9, 3.1)));
console.log(Intl.NumberFormat.prototype.formatRange.length);
console.log(Intl.NumberFormat.prototype.formatRangeToParts.length);
"#);
    assert_eq!(
        lines,
        vec![
            "3\u{2013}5",
            "5\u{2013}3",
            "integer:3:startRange|literal:\u{2013}:shared|integer:5:endRange",
            "true",
            "$3 \u{2013} $5",
            "~$3",
            "currency:$:startRange|integer:3:startRange|literal: \u{2013} :shared|currency:$:endRange|integer:5:endRange",
            "approximatelySign:~:shared|currency:$:shared|integer:3:shared",
            "2",
            "2",
        ]
    );
    assert_eq!(
        fails("new Intl.NumberFormat('en').formatRange(NaN, 1);"),
        ErrorKind::Range
    );
    assert_eq!(
        fails("new Intl.NumberFormat('en').formatRange(1, NaN);"),
        ErrorKind::Range
    );
    assert_eq!(
        fails("new Intl.NumberFormat('en').formatRange(undefined, 1);"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("new Intl.NumberFormat('en').formatRange(1, undefined);"),
        ErrorKind::Type
    );
}

#[test]
fn plural_rules_options_resolved_options_and_select_b19() {
    let lines = run(r#"
function describe(pr) {
  var ro = pr.resolvedOptions();
  var keys = Object.keys(ro);
  var values = [];
  for (var i = 0; i < keys.length; i++) {
    var key = keys[i];
    var value = ro[key];
    if (key === "pluralCategories") {
      values.push("array:" + value.join(","));
    } else {
      values.push(typeof value + ":" + String(value));
    }
  }
  return keys.join(",") + "\n" + values.join("|");
}
console.log(describe(new Intl.PluralRules("en")));
console.log(describe(new Intl.PluralRules("en", {type: "ordinal"})));
console.log(describe(new Intl.PluralRules("en", {notation: "compact"})));
console.log(describe(new Intl.PluralRules("en", {minimumSignificantDigits: 2, maximumSignificantDigits: 4})));
console.log(describe(new Intl.PluralRules("en", {minimumFractionDigits: 2, maximumFractionDigits: 2, roundingIncrement: 5, roundingMode: "ceil", trailingZeroDisplay: "stripIfInteger"})));
var out = [];
out.push(new Intl.PluralRules("en", {minimumFractionDigits: 2}).select(1));
out.push(new Intl.PluralRules("en", {maximumFractionDigits: 0}).select(0.5));
out.push(new Intl.PluralRules("en", {maximumFractionDigits: 0}).select(1.2));
out.push(new Intl.PluralRules("en", {maximumFractionDigits: 0}).select(1.5));
out.push(new Intl.PluralRules("en").select(NaN));
out.push(new Intl.PluralRules("en").select(Infinity));
out.push(new Intl.PluralRules("en").selectRange(0, 2));
out.push(new Intl.PluralRules("en").selectRange(Infinity, 2));
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![
            "locale,type,notation,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,pluralCategories,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:cardinal|string:standard|number:1|number:0|number:3|array:one,other|number:1|string:halfExpand|string:auto|string:auto",
            "locale,type,notation,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,pluralCategories,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:ordinal|string:standard|number:1|number:0|number:3|array:one,two,few,other|number:1|string:halfExpand|string:auto|string:auto",
            "locale,type,notation,compactDisplay,minimumIntegerDigits,minimumSignificantDigits,maximumSignificantDigits,pluralCategories,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:cardinal|string:compact|string:short|number:1|number:1|number:2|array:one,other|number:1|string:halfExpand|string:morePrecision|string:auto",
            "locale,type,notation,minimumIntegerDigits,minimumSignificantDigits,maximumSignificantDigits,pluralCategories,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:cardinal|string:standard|number:1|number:2|number:4|array:one,other|number:1|string:halfExpand|string:auto|string:auto",
            "locale,type,notation,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,pluralCategories,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay\nstring:en|string:cardinal|string:standard|number:1|number:2|number:2|array:one,other|number:5|string:ceil|string:auto|string:stripIfInteger",
            "other|one|one|other|other|other|other|other",
        ]
    );
    assert_eq!(
        fails("new Intl.PluralRules('en').selectRange(undefined, 1);"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("new Intl.PluralRules('en').selectRange(1, undefined);"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("new Intl.PluralRules('en').selectRange(NaN, 1);"),
        ErrorKind::Range
    );
    assert_eq!(
        fails("new Intl.PluralRules('en').selectRange(1, NaN);"),
        ErrorKind::Range
    );
}

#[test]
fn plural_rules_option_getter_order_matches_ecma402() {
    let lines = run(r#"
var keys = [
  "localeMatcher", "type", "notation", "compactDisplay",
  "minimumIntegerDigits", "minimumFractionDigits", "maximumFractionDigits",
  "minimumSignificantDigits", "maximumSignificantDigits", "roundingIncrement",
  "roundingMode", "roundingPriority", "trailingZeroDisplay", "useGrouping"
];
var log = [];
var options = {};
for (var i = 0; i < keys.length; i++) {
  (function (key) {
    Object.defineProperty(options, key, {
      enumerable: true,
      get: function () { log.push(key); return undefined; }
    });
  })(keys[i]);
}
new Intl.PluralRules("en", options);
console.log(log.join(","));
"#);
    assert_eq!(
        lines,
        vec![
            "localeMatcher,type,notation,compactDisplay,minimumIntegerDigits,minimumFractionDigits,maximumFractionDigits,minimumSignificantDigits,maximumSignificantDigits,roundingIncrement,roundingMode,roundingPriority,trailingZeroDisplay"
        ]
    );
}
