//! Intl misc service residual regressions (REQ-BAOJS-039 AC1..AC3,
//! PRD-REQ-BAOJS-010): Locale long-language parsing/canonicalization and
//! Locale-info region preference, and RelativeTimeFormat quarter/negative-zero
//! service formatting. Segmenter `containing_utf16` is not reachable from the
//! public `baojs_interpreter::intl` surface in this task's write domain (the
//! `segmenter` module is private and `mod.rs` re-exports no `containing_utf16`);
//! that seam is reported to the coordinator instead of being tested here.
//!
//! Every JS case runs a real script through `execute_with_host`; service cases
//! call the public `baojs_interpreter::intl` service surface directly.
//!
//! Pinned test262 evidence paths (test262-pinned/test/intl402):
//! - `Locale/constructor-non-iana-canon.js`
//! - `Locale/constructor-unicode-extension-uvalue-yes.js`
//! - `Locale/likely-subtags.js`
//! - `Locale/prototype/firstDayOfWeek/valid-options.js`
//! - `Locale/prototype/maximize/language-subtag-with-more-than-three-letters.js`
//! - `Locale/prototype/minimize/removing-likely-subtags-first-adds-likely-subtags.js`
//! - `Locale/prototype/getCalendars/region-priority.js`
//! - `Locale/prototype/getHourCycles/region-priority.js`
//! - `Locale/prototype/getHourCycles/region-override.js`
//! - `Locale/prototype/getNumberingSystems/language-subtag-with-more-than-three-letters.js`
//! - `Locale/prototype/getNumberingSystems/unsupported-defaults-to-latn.js`
//! - `Locale/prototype/getTextInfo/script-metadata-rtl-is-unknown.js`
//! - `Locale/prototype/getTextInfo/language-subtag-with-more-than-three-letters.js`
//! - `Locale/prototype/getCollations/und-language.js`
//! - `Locale/prototype/getCollations/language-subtag-with-more-than-three-letters.js`
//! - `RelativeTimeFormat/prototype/format/en-us-numeric-auto.js`
//!
//! @trace REQ-BAOJS-039 @trace PRD-REQ-BAOJS-010

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::intl::{
    LocaleOptions, RelativeTimeFormat, RelativeTimeStyle, RelativeTimeUnit, base_name,
    canonicalize, has_keyword, locale_from, maximize, minimize, parse_locale, property,
};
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

// ---------------------------------------------------------------------------
// Locale: 5-8 letter language subtag wrapper (public IntlLocale service).
// ---------------------------------------------------------------------------

#[test]
fn locale_long_language_parse_format_and_likely_subtags() {
    let plain = parse_locale("abcdefgh").unwrap();
    assert_eq!(plain.to_string(), "abcdefgh");
    assert_eq!(base_name(&plain), "abcdefgh");
    assert_eq!(maximize(&plain).to_string(), "abcdefgh");
    assert_eq!(minimize(&plain, false).to_string(), "abcdefgh");

    let with_subtags = parse_locale("abcdefgh-Latn-AB").unwrap();
    assert_eq!(with_subtags.to_string(), "abcdefgh-Latn-AB");
    assert_eq!(base_name(&with_subtags), "abcdefgh-Latn-AB");
    assert_eq!(maximize(&with_subtags).to_string(), "abcdefgh-Latn-AB");

    let with_extension = parse_locale("abcdefgh-u-ca-gregory").unwrap();
    assert_eq!(with_extension.to_string(), "abcdefgh-u-ca-gregory");
    assert_eq!(property(&with_extension, "ca").as_deref(), Some("gregory"));

    let built = locale_from(
        "abcdefgh",
        &LocaleOptions {
            region: Some("US".to_owned()),
            ..LocaleOptions::default()
        },
    )
    .unwrap();
    assert_eq!(built.to_string(), "abcdefgh-US");
    assert_eq!(base_name(&built), "abcdefgh-US");

    assert!(
        parse_locale("abcd").is_err(),
        "4-letter language is invalid"
    );
    assert!(
        parse_locale("abcdefghi").is_err(),
        "9-letter language is invalid"
    );
}

#[test]
fn locale_long_language_js_surface_matches_service() {
    expect(
        r#"
var loc = new Intl.Locale("abcdefgh");
console.log(loc.toString());
console.log(loc.language);
console.log(loc.script === undefined);
console.log(loc.maximize().script === undefined);
console.log(new Intl.Locale("abcdefgh-Latn").toString());
console.log(new Intl.Locale("abcdefgh-Latn").script);
console.log(new Intl.Locale("abcdefgh-u-ca-gregory").calendar);
"#,
        &[
            "abcdefgh",
            "abcdefgh",
            "true",
            "true",
            "abcdefgh-Latn",
            "Latn",
            "gregory",
        ],
    );
}

// ---------------------------------------------------------------------------
// Locale: `yes` keyword alias and firstDayOfWeek slot values.
// ---------------------------------------------------------------------------

#[test]
fn locale_yes_alias_canonicalizes_boolean_collation_keys_only() {
    for key in ["kb", "kc", "kh", "kk", "kn"] {
        let tag = format!("en-u-{key}-yes");
        assert_eq!(
            canonicalize(&tag).unwrap(),
            format!("en-u-{key}"),
            "{tag} must canonicalize to the bare true key"
        );
    }
    assert_eq!(canonicalize("en-u-ca-yes").unwrap(), "en-u-ca-yes");

    let built = locale_from("en-u-kb-yes", &LocaleOptions::default()).unwrap();
    assert_eq!(built.to_string(), "en-u-kb");
    assert!(has_keyword(&built, "kb"));
    assert_eq!(property(&built, "kb").as_deref(), Some(""));
}

#[test]
fn locale_first_day_of_week_true_empty_slot_and_weekday_mapping() {
    let true_slot = locale_from(
        "en",
        &LocaleOptions {
            first_day_of_week: Some("true".to_owned()),
            ..LocaleOptions::default()
        },
    )
    .unwrap();
    assert_eq!(property(&true_slot, "fw").as_deref(), Some(""));
    assert_eq!(true_slot.to_string(), "en-u-fw");
    assert!(has_keyword(&true_slot, "fw"));

    let false_slot = locale_from(
        "en",
        &LocaleOptions {
            first_day_of_week: Some("false".to_owned()),
            ..LocaleOptions::default()
        },
    )
    .unwrap();
    assert_eq!(property(&false_slot, "fw").as_deref(), Some("false"));
    assert_eq!(false_slot.to_string(), "en-u-fw-false");

    let sun_from_zero = locale_from(
        "en",
        &LocaleOptions {
            first_day_of_week: Some("0".to_owned()),
            ..LocaleOptions::default()
        },
    )
    .unwrap();
    assert_eq!(property(&sun_from_zero, "fw").as_deref(), Some("sun"));

    let sun_from_seven = locale_from(
        "en",
        &LocaleOptions {
            first_day_of_week: Some("7".to_owned()),
            ..LocaleOptions::default()
        },
    )
    .unwrap();
    assert_eq!(property(&sun_from_seven, "fw").as_deref(), Some("sun"));

    let mon_from_one = locale_from(
        "en",
        &LocaleOptions {
            first_day_of_week: Some("1".to_owned()),
            ..LocaleOptions::default()
        },
    )
    .unwrap();
    assert_eq!(property(&mon_from_one, "fw").as_deref(), Some("mon"));
}

#[test]
fn locale_first_day_of_week_js_slots_match_test262_vectors() {
    expect(
        r#"
function slot(tag, options) {
  var value = new Intl.Locale(tag, options).firstDayOfWeek;
  return value === undefined ? "undefined" : value;
}
console.log(slot("en", {firstDayOfWeek: true}));
console.log(slot("en-u-fw-WED", {firstDayOfWeek: true}));
console.log(slot("en", {firstDayOfWeek: false}));
console.log(slot("en", {firstDayOfWeek: 0}));
console.log(slot("en", {firstDayOfWeek: 7}));
console.log(slot("en", {firstDayOfWeek: 1}));
console.log(slot("en", {firstDayOfWeek: "tue"}));
console.log(slot("en-u-fw-wed"));
"#,
        &["", "", "false", "sun", "sun", "mon", "tue", "wed"],
    );
}

// ---------------------------------------------------------------------------
// Locale: Add/Remove Likely Subtags incl. `und` fallback and explicit subtags.
// ---------------------------------------------------------------------------

#[test]
fn locale_maximize_and_minimize_likely_subtags() {
    let maximal = [
        ("en", "en-Latn-US"),
        ("en-US", "en-Latn-US"),
        ("en-Shaw", "en-Shaw-GB"),
        ("und", "en-Latn-US"),
        ("und-AQ", "en-Latn-AQ"),
        ("und-150", "en-Latn-150"),
        ("und-419", "es-Latn-419"),
        ("und-AT", "de-Latn-AT"),
        ("und-Thai", "th-Thai-TH"),
        ("und-Cyrl-RO", "bg-Cyrl-RO"),
    ];
    for (tag, expected) in maximal {
        let locale = parse_locale(tag).unwrap();
        assert_eq!(maximize(&locale).to_string(), expected, "maximize({tag})");
    }

    let minimal = [
        ("en", "en"),
        ("en-US", "en"),
        ("en-Latn", "en"),
        ("en-Shaw-GB", "en-Shaw"),
        ("en-Arab-US", "en-Arab"),
        ("es-Latn-419", "es-419"),
        ("th-Thai-TH", "th"),
        ("und", "en"),
        ("und-Latn-AQ", "en-AQ"),
    ];
    for (tag, expected) in minimal {
        let locale = parse_locale(tag).unwrap();
        assert_eq!(
            minimize(&locale, false).to_string(),
            expected,
            "minimize({tag})"
        );
    }
}

#[test]
fn locale_minimize_und_js_matches_test262() {
    expect(
        r#"
console.log(new Intl.Locale("und").maximize().toString());
console.log(new Intl.Locale("und").minimize().toString());
console.log(new Intl.Locale("und-AQ").maximize().toString());
console.log(new Intl.Locale("und-150").maximize().toString());
console.log(new Intl.Locale("und-Latn-AQ").minimize().toString());
"#,
        &["en-Latn-US", "en", "en-Latn-AQ", "en-Latn-150", "en-AQ"],
    );
}

// ---------------------------------------------------------------------------
// Locale-info: CalendarsOfLocale region preference priority.
// ---------------------------------------------------------------------------

#[test]
fn locale_calendars_region_preference_priority() {
    expect(
        r#"
function joinArray(list) {
  var out = "";
  for (var i = 0; i < list.length; i++) {
    if (i > 0) out += ",";
    out += list[i];
  }
  return out;
}
console.log(joinArray(new Intl.Locale("fa-JP-u-sd-inka-rg-thzzzz").getCalendars()));
console.log(joinArray(new Intl.Locale("fa-JP-u-sd-inka").getCalendars()));
console.log(joinArray(new Intl.Locale("fa-u-sd-inka").getCalendars()));
console.log(joinArray(new Intl.Locale("fa").getCalendars()));
console.log(joinArray(new Intl.Locale("eo").getCalendars()));
console.log(joinArray(new Intl.Locale("en-u-ca-hebrew").getCalendars()));
"#,
        &[
            "buddhist,gregory",
            "gregory,japanese",
            "gregory,indian",
            "persian,gregory,islamic,islamic-civil,islamic-tbla",
            "gregory",
            "hebrew",
        ],
    );
}

// ---------------------------------------------------------------------------
// Locale-info: HourCyclesOfLocale region preference priority.
// ---------------------------------------------------------------------------

#[test]
fn locale_hour_cycles_region_preference_priority() {
    expect(
        r#"
function sameArray(a, b) {
  if (a.length !== b.length) return false;
  for (var i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}
function hourCycles(tag) {
  return new Intl.Locale(tag).getHourCycles();
}
console.log(hourCycles("en-US")[0]);
console.log(hourCycles("en-GB")[0]);
console.log(sameArray(hourCycles("en-US-u-sd-gbeng-rg-gbzzzz"), hourCycles("en-GB")));
console.log(sameArray(hourCycles("en-US-u-sd-gbeng"), hourCycles("en-US")));
console.log(sameArray(hourCycles("en-u-sd-gbeng"), hourCycles("en-GB")));
console.log(sameArray(hourCycles("en"), hourCycles("en-US")));
console.log(sameArray(hourCycles("eo"), hourCycles("eo-001")));
console.log(sameArray(hourCycles("en-u-hc-h11"), ["h11"]));
"#,
        &["h12", "h23", "true", "true", "true", "true", "true", "true"],
    );
}

// ---------------------------------------------------------------------------
// Locale-info: NumberingSystemsOfLocale defaults and explicit extension slot.
// ---------------------------------------------------------------------------

#[test]
fn locale_numbering_systems_for_long_and_unsupported_locales() {
    expect(
        r#"
function joinArray(list) {
  var out = "";
  for (var i = 0; i < list.length; i++) {
    if (i > 0) out += ",";
    out += list[i];
  }
  return out;
}
console.log(joinArray(new Intl.Locale("en").getNumberingSystems()));
console.log(joinArray(new Intl.Locale("und").getNumberingSystems()));
console.log(joinArray(new Intl.Locale("abcdefgh").getNumberingSystems()));
console.log(joinArray(new Intl.Locale("abcdefgh-u-nu-arab").getNumberingSystems()));
console.log(joinArray(new Intl.Locale("tlh").getNumberingSystems()));
"#,
        &["latn", "latn", "latn", "arab", "latn"],
    );
}

// ---------------------------------------------------------------------------
// Locale-info: TextDirectionOfLocale unknown scripts and long languages.
// ---------------------------------------------------------------------------

#[test]
fn locale_text_info_unknown_script_and_long_language() {
    expect(
        r#"
function direction(tag) {
  return new Intl.Locale(tag).getTextInfo().direction;
}
console.log(direction("abcdefgh") === undefined);
console.log(direction("abcdefgh-Latn"));
console.log(direction("abcdefgh-Arab"));
console.log(direction("abcdefgh-Zzzz") === undefined);
console.log(direction("en-Zzzz") === undefined);
console.log(direction("en-Arab"));
console.log(direction("en"));
"#,
        &["true", "ltr", "rtl", "true", "true", "rtl", "ltr"],
    );
}

// ---------------------------------------------------------------------------
// Locale-info: CollationsOfLocale root set, explicit slot and sorted output.
// ---------------------------------------------------------------------------

#[test]
fn locale_collations_root_sorted_and_explicit_values() {
    expect(
        r#"
function joinArray(list) {
  var out = "";
  for (var i = 0; i < list.length; i++) {
    if (i > 0) out += ",";
    out += list[i];
  }
  return out;
}
console.log(joinArray(new Intl.Locale("und").getCollations()));
console.log(joinArray(new Intl.Locale("abcdefgh").getCollations()));
console.log(joinArray(new Intl.Locale("abcdefgh-u-co-phonebk").getCollations()));
console.log(new Intl.Locale("abcdefgh-u-co-phonebk").collation);
console.log(new Intl.Locale("en-u-co").collation === "");
var empty = new Intl.Locale("en-u-co").getCollations();
console.log(empty.length);
console.log(empty[0] === "");
"#,
        &[
            "emoji,eor",
            "emoji,eor",
            "phonebk",
            "phonebk",
            "true",
            "1",
            "true",
        ],
    );
}

// ---------------------------------------------------------------------------
// RelativeTimeFormat: quarter unit, plural unit parsing, negative zero.
// ---------------------------------------------------------------------------

#[test]
fn relative_time_quarter_and_negative_zero_service_format() {
    let always = RelativeTimeFormat::new("en", RelativeTimeStyle::Long, false).unwrap();
    assert_eq!(
        always.format(1.0, RelativeTimeUnit::Quarter).unwrap(),
        "in 1 quarter"
    );
    assert_eq!(
        always.format(-1.0, RelativeTimeUnit::Quarter).unwrap(),
        "1 quarter ago"
    );
    assert_eq!(
        always.format(2.0, RelativeTimeUnit::Quarter).unwrap(),
        "in 2 quarters"
    );
    assert_eq!(
        always.format(-0.0, RelativeTimeUnit::Second).unwrap(),
        "0 seconds ago"
    );
    assert_eq!(
        always.format(1000.0, RelativeTimeUnit::Second).unwrap(),
        "in 1,000 seconds"
    );

    let auto = RelativeTimeFormat::new("en", RelativeTimeStyle::Long, true).unwrap();
    assert_eq!(
        auto.format(1.0, RelativeTimeUnit::Quarter).unwrap(),
        "next quarter"
    );
    assert_eq!(
        auto.format(-1.0, RelativeTimeUnit::Quarter).unwrap(),
        "last quarter"
    );
    assert_eq!(
        auto.format(0.0, RelativeTimeUnit::Quarter).unwrap(),
        "this quarter"
    );
    assert_eq!(auto.format(-0.0, RelativeTimeUnit::Second).unwrap(), "now");

    let short = RelativeTimeFormat::new("en", RelativeTimeStyle::Short, false).unwrap();
    assert_eq!(
        short.format(1.0, RelativeTimeUnit::Quarter).unwrap(),
        "in 1 qtr."
    );
    assert_eq!(
        short.format(-1.0, RelativeTimeUnit::Quarter).unwrap(),
        "1 qtr. ago"
    );
    assert_eq!(
        short.format(2.0, RelativeTimeUnit::Quarter).unwrap(),
        "in 2 qtrs."
    );

    assert_eq!(
        RelativeTimeUnit::parse("quarter"),
        Some(RelativeTimeUnit::Quarter)
    );
    assert_eq!(
        RelativeTimeUnit::parse("quarters"),
        Some(RelativeTimeUnit::Quarter)
    );
    assert_eq!(
        RelativeTimeUnit::parse("seconds"),
        Some(RelativeTimeUnit::Second)
    );
    assert_eq!(RelativeTimeUnit::parse("bogus"), None);
}

#[test]
fn relative_time_quarter_and_plural_units_js_format() {
    expect(
        r#"
var always = new Intl.RelativeTimeFormat("en", {numeric: "always", style: "long"});
console.log(always.format(1, "quarter"));
console.log(always.format(-1, "quarters"));
console.log(always.format(2, "quarters"));
var auto = new Intl.RelativeTimeFormat("en", {numeric: "auto", style: "long"});
console.log(auto.format(1, "quarter"));
console.log(auto.format(-1, "quarters"));
console.log(auto.format(0, "quarter"));
"#,
        &[
            "in 1 quarter",
            "1 quarter ago",
            "in 2 quarters",
            "next quarter",
            "last quarter",
            "this quarter",
        ],
    );
}
