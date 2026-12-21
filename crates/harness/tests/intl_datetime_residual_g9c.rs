//! Intl.DateTimeFormat residual G9c regression (REQ-BAOJS-039 / REQ-BAOJS-031).
//!
//! Covers the residual DateTimeFormat items that are expressible with the
//! current ICU4X-backed service:
//! - item A: a missing/`undefined` date argument to `format`/`formatToParts`
//!   uses the current time (`%Date.now%`), while non-finite values still throw
//!   the Invalid time value `RangeError`;
//! - item B: `formatRange`/`formatRangeToParts` reject an absent/`undefined`
//!   endpoint with `TypeError` before `ToNumber` touches the other endpoint;
//! - item C: `minute`/`second`/`fractionalSecondDigits` requested without `hour`
//!   (and no `timeStyle`) must not render hour/dayPeriod, which ICU4X 2.4's
//!   always-true `TimePrecision::has_hour()` forces into the output;
//! - item J: a requested `-u-hc-*` Unicode extension is dropped from
//!   `resolvedOptions().locale` when the `hour12` option is supplied (and for
//!   a differing `hourCycle` option value), per CreateDateTimeFormat steps
//!   14-15.
//!
//! Tests are written, not executed, in this wave (V-wave runs them).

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

// ---------------------------------------------------------------------------
// G9c item A: format/formatToParts absent/undefined date uses current time.
// ---------------------------------------------------------------------------

#[test]
fn datetime_format_undefined_date_uses_current_time() {
    let lines = run(r#"
var dtf = new Intl.DateTimeFormat("en", {timeZone: "UTC"});
var noArg = dtf.format();
var undefinedArg = dtf.format(undefined);
var parts = dtf.formatToParts();
var partsUndefined = dtf.formatToParts(undefined);
console.log(noArg.length > 0 && undefinedArg.length > 0);
console.log(parts.length === partsUndefined.length);
var allPartsAreTypeValue = true;
var joined = "";
for (var i = 0; i < parts.length; i++) {
  if (typeof parts[i].type !== "string" || typeof parts[i].value !== "string") {
    allPartsAreTypeValue = false;
  }
  joined = joined + parts[i].value;
}
console.log(allPartsAreTypeValue);
console.log(joined.length > 0);
"#);
    assert_eq!(lines, vec!["true", "true", "true", "true"]);
    for source in [
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format(0 / 0);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format(1 / 0);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatToParts(-1 / 0);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format('not a number');",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }
}

// ---------------------------------------------------------------------------
// G9c item B: formatRange/formatRangeToParts undefined checks before ToNumber.
// ---------------------------------------------------------------------------

#[test]
fn datetime_format_range_undefined_checked_before_coercion() {
    for source in [
        "var poison = { valueOf: function () { throw 42; } }; new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(undefined, poison);",
        "var poison = { valueOf: function () { throw 42; } }; new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(poison, undefined);",
        "var poison = { valueOf: function () { throw 42; } }; new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(poison);",
        "var poison = { valueOf: function () { throw 42; } }; new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(undefined, poison);",
        "var poison = { valueOf: function () { throw 42; } }; new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(poison, undefined);",
        "var poison = { valueOf: function () { throw 42; } }; new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(poison);",
    ] {
        assert_eq!(fails(source), ErrorKind::Type, "{source}");
    }
    let lines = run(r#"
var dtf = new Intl.DateTimeFormat("en", {timeZone: "UTC"});
var calls = [];
var start = { valueOf: function () { calls.push("start"); return 0; } };
var end = { valueOf: function () { calls.push("end"); return 86400000; } };
var out = dtf.formatRange(start, end);
var partsOut = dtf.formatRangeToParts(start, end);
console.log(calls.join(","));
console.log(out.length > 0 && partsOut.length > 0);
"#);
    assert_eq!(lines, vec!["start,end,start,end", "true"]);
}

// ---------------------------------------------------------------------------
// G9c item J: requested -u-hc-* extension dropped with hour12/hourCycle options.
// ---------------------------------------------------------------------------

#[test]
fn datetime_resolved_locale_drops_hc_with_hour_options() {
    let lines = run(r#"
var def = new Intl.DateTimeFormat().resolvedOptions().locale;
var withHc = def + "-u-hc-h11";
console.log(new Intl.DateTimeFormat(withHc, { hour: "2-digit", hour12: false, hourCycle: "h23" }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat(withHc, { hour: "2-digit", hour12: false }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat(withHc, { hour: "2-digit", hourCycle: "h23" }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat(withHc, { hour: "2-digit" }).resolvedOptions().locale === withHc);
console.log(new Intl.DateTimeFormat(withHc, { hour12: false, hourCycle: "h23" }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat(withHc, { hour12: false }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat(withHc, { hourCycle: "h23" }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat(withHc, {}).resolvedOptions().locale === withHc);
console.log(new Intl.DateTimeFormat(def, { hour12: false, hourCycle: "h23" }).resolvedOptions().locale === def);
console.log(new Intl.DateTimeFormat("en-US-u-hc-h23", { hour: "numeric", hour12: false, hourCycle: "h23", timeZone: "UTC" }).resolvedOptions().locale);
"#);
    assert_eq!(
        lines,
        vec![
            "true", "true", "true", "true", "true", "true", "true", "true", "true", "en-US",
        ]
    );
}

// ---------------------------------------------------------------------------
// G9c item C: fractionalSecondDigits without hour must not render hour/dayPeriod.
// ECMA-402 requests minute/second/fractionalSecondDigits only, but ICU4X 2.4's
// TimePrecision::has_hour() is always true so the formatter emits an hour part
// (and under h12 a dayPeriod). Drop hour/dayPeriod + their adjacent literal
// separators via post-processing.
// ---------------------------------------------------------------------------

#[test]
fn datetime_format_minute_second_without_hour_drops_hour_and_dayperiod() {
    let lines = run(r#"
// d1 = 2019-08-10T01:02:03.234Z, d2 = .567Z
var d1 = 1565398923234;
var d2 = 1565398923567;

var dtf = new Intl.DateTimeFormat("en", {
  minute: "numeric", second: "numeric"
});
console.log(dtf.format(d1));
console.log(dtf.format(d2));

var frac1 = new Intl.DateTimeFormat("en", {
  minute: "numeric", second: "numeric", fractionalSecondDigits: 1
});
console.log(frac1.format(d1));
console.log(frac1.format(d2));

var frac2 = new Intl.DateTimeFormat("en", {
  minute: "numeric", second: "numeric", fractionalSecondDigits: 3
});
console.log(frac2.format(d1));
console.log(frac2.format(d2));

function partsText(parts) {
  var out = [];
  for (var i = 0; i < parts.length; i++) {
    out.push(parts[i].type + ":" + parts[i].value);
  }
  return out.join("|");
}
console.log(partsText(dtf.formatToParts(d1)));
console.log(partsText(frac1.formatToParts(d1)));
console.log(partsText(frac2.formatToParts(d1)));

// formatRange / formatRangeToParts
console.log(dtf.formatRange(d1, d2));
console.log(frac1.formatRange(d1, d2));
var rp = frac2.formatRangeToParts(d1, d2);
for (var i = 0; i < rp.length; i++) {
  console.log(rp[i].source + ":" + rp[i].type + ":" + rp[i].value);
}
"#);
    assert_eq!(
        lines,
        vec![
            "02:03",
            "02:03",
            "02:03.2",
            "02:03.5",
            "02:03.234",
            "02:03.567",
            "minute:02|literal::|second:03",
            "minute:02|literal::|second:03|literal:.|fractionalSecond:2",
            "minute:02|literal::|second:03|literal:.|fractionalSecond:234",
            "02:03",
            "02:03.2\u{2009}\u{2013}\u{2009}02:03.5",
            "startRange:minute:02",
            "startRange:literal::",
            "startRange:second:03",
            "startRange:literal:.",
            "startRange:fractionalSecond:234",
            "shared:literal:\u{2009}\u{2013}\u{2009}",
            "endRange:minute:02",
            "endRange:literal::",
            "endRange:second:03",
            "endRange:literal:.",
            "endRange:fractionalSecond:567",
        ]
    );
}
