//! Intl residual-gap regression: `resolvedOptions` field completeness and
//! property order, `numberingSystem` / `languageDisplay` option resolution,
//! DisplayNames structural code validation, and option getter order for
//! `ListFormat`, `RelativeTimeFormat`, `DisplayNames` and `Segmenter`.
//!
//! @trace REQ-BAOJS-034 (ECMA-402 / ES2020 Intl; ICU4X 2.4.x).
//!
//! Oracle sources: ECMA-402 sections for each constructor and
//! `resolvedOptions`, node v26.13.1 measurements, and ICU4X
//! `icu_experimental-0.7.0/src/displaynames/displaynames.rs`
//! (`test_language_display` dialect/standard pins). Where node v26.13.1
//! passes a code through without case canonicalization (`region.of("us")` ->
//! `"us"`, `currency.of("xyz")` -> `"xyz"`, `calendar.of("GREGORY")` ->
//! `"GREGORY"`), these tests follow the ECMA-402 CanonicalCodeForDisplayNames
//! case rules (ASCII-uppercase region/currency, ASCII-lowercase calendar);
//! test262 `DisplayNames/prototype/of/type-region-invalid.js` quotes the same
//! uppercase rule. Every other asserted string matches node v26.13.1.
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
// Intl.ListFormat: resolvedOptions locale/type/style + ResolveLocale locale.
// ---------------------------------------------------------------------------

#[test]
fn list_format_resolved_options_fields_and_order() {
    let lines = run(r#"
var def = new Intl.ListFormat("en");
console.log(Object.keys(def.resolvedOptions()).join(","));
console.log(def.resolvedOptions().locale + "|" + def.resolvedOptions().type + "|" + def.resolvedOptions().style);
var custom = new Intl.ListFormat("fr", {type: "unit", style: "narrow"});
console.log(Object.keys(custom.resolvedOptions()).join(","));
console.log(custom.resolvedOptions().locale + "|" + custom.resolvedOptions().type + "|" + custom.resolvedOptions().style);
console.log(new Intl.ListFormat("en-US-u-ca-gregory").resolvedOptions().locale);
console.log(new Intl.ListFormat("xx").resolvedOptions().locale);
"#);
    assert_eq!(
        lines,
        vec![
            "locale,type,style",
            "en|conjunction|long",
            "locale,type,style",
            "fr|unit|narrow",
            "en-US",
            "en-US",
        ]
    );
}

#[test]
fn list_format_rejects_invalid_type_and_style() {
    assert_eq!(
        fails("new Intl.ListFormat('en', {type: 'bogus'});"),
        ErrorKind::Range
    );
    assert_eq!(
        fails("new Intl.ListFormat('en', {style: 'bogus'});"),
        ErrorKind::Range
    );
}

// ---------------------------------------------------------------------------
// Intl.RelativeTimeFormat: numberingSystem option/extension resolution,
// formatting digits, and the full resolvedOptions table order.
// ---------------------------------------------------------------------------

#[test]
fn relative_time_format_numbering_system_and_resolved_options() {
    let lines = run(r#"
var def = new Intl.RelativeTimeFormat("en");
console.log(Object.keys(def.resolvedOptions()).join(","));
console.log(def.resolvedOptions().locale + "|" + def.resolvedOptions().style + "|" + def.resolvedOptions().numeric + "|" + def.resolvedOptions().numberingSystem);
var arab = new Intl.RelativeTimeFormat("en", {numberingSystem: "arab"});
console.log(arab.resolvedOptions().locale + "|" + arab.resolvedOptions().numberingSystem);
console.log(arab.format(-1, "day"));
var styled = new Intl.RelativeTimeFormat("en", {numberingSystem: "arab", style: "short", numeric: "auto"});
console.log(styled.resolvedOptions().style + "|" + styled.resolvedOptions().numeric + "|" + styled.resolvedOptions().numberingSystem);
var ext = new Intl.RelativeTimeFormat("en-u-nu-arab");
console.log(ext.resolvedOptions().locale + "|" + ext.resolvedOptions().numberingSystem);
console.log(ext.format(-1, "day"));
var overrideNu = new Intl.RelativeTimeFormat("en-u-nu-arab", {numberingSystem: "latn"});
console.log(overrideNu.resolvedOptions().locale + "|" + overrideNu.resolvedOptions().numberingSystem);
console.log(overrideNu.format(-1, "day"));
var bogus = new Intl.RelativeTimeFormat("en", {numberingSystem: "bogus"});
console.log(bogus.resolvedOptions().locale + "|" + bogus.resolvedOptions().numberingSystem);
var extDropped = new Intl.RelativeTimeFormat("en-u-ca-gregory-nu-arab");
console.log(extDropped.resolvedOptions().locale + "|" + extDropped.resolvedOptions().numberingSystem);
var extBogus = new Intl.RelativeTimeFormat("en-u-nu-bogus");
console.log(extBogus.resolvedOptions().locale + "|" + extBogus.resolvedOptions().numberingSystem);
"#);
    assert_eq!(
        lines,
        vec![
            "locale,style,numeric,numberingSystem",
            "en|long|always|latn",
            "en|arab",
            "١ day ago",
            "short|auto|arab",
            "en-u-nu-arab|arab",
            "١ day ago",
            "en|latn",
            "1 day ago",
            "en|latn",
            "en-u-nu-arab|arab",
            "en|latn",
        ]
    );
}

#[test]
fn relative_time_format_rejects_invalid_options() {
    for source in [
        "new Intl.RelativeTimeFormat('en', {numberingSystem: '1'});",
        "new Intl.RelativeTimeFormat('en', {numberingSystem: 'ab'});",
        "new Intl.RelativeTimeFormat('en', {numberingSystem: 'waytoolong'});",
        "new Intl.RelativeTimeFormat('en', {numberingSystem: 'latn-x'});",
        "new Intl.RelativeTimeFormat('en', {style: 'bogus'});",
        "new Intl.RelativeTimeFormat('en', {numeric: 'bogus'});",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }
}

// ---------------------------------------------------------------------------
// Intl.DisplayNames: languageDisplay option, resolvedOptions order,
// locale resolution, and CanonicalCodeForDisplayNames structural validation.
// ---------------------------------------------------------------------------

#[test]
fn display_names_language_display_and_resolved_options() {
    let lines = run(r#"
var lang = new Intl.DisplayNames("en", {type: "language"});
console.log(Object.keys(lang.resolvedOptions()).join(","));
console.log(lang.resolvedOptions().locale + "|" + lang.resolvedOptions().style + "|" + lang.resolvedOptions().type + "|" + lang.resolvedOptions().fallback + "|" + lang.resolvedOptions().languageDisplay);
var region = new Intl.DisplayNames("en", {type: "region"});
console.log(Object.keys(region.resolvedOptions()).join(","));
console.log(region.resolvedOptions().languageDisplay === undefined);
var dialect = new Intl.DisplayNames(["en"], {type: "language", languageDisplay: "dialect"});
var standard = new Intl.DisplayNames(["en"], {type: "language", languageDisplay: "standard"});
console.log(dialect.resolvedOptions().languageDisplay + "|" + standard.resolvedOptions().languageDisplay);
console.log(dialect.of("en-GB"));
console.log(standard.of("en-GB"));
console.log(dialect.of("zh-Hant"));
console.log(standard.of("zh-Hant"));
console.log(dialect.of("zh-hant"));
console.log(dialect.of("en-posix"));
console.log(new Intl.DisplayNames(["en"], {type: "language", fallback: "none"}).of("zz-GB") === undefined);
var styled = new Intl.DisplayNames("en", {type: "language", style: "short", fallback: "none", languageDisplay: "standard"});
console.log(styled.resolvedOptions().locale + "|" + styled.resolvedOptions().style + "|" + styled.resolvedOptions().fallback + "|" + styled.resolvedOptions().languageDisplay);
console.log(new Intl.DisplayNames("en-US-u-ca-gregory", {type: "region"}).resolvedOptions().locale);
console.log(new Intl.DisplayNames("xx", {type: "region"}).resolvedOptions().locale);
"#);
    assert_eq!(
        lines,
        vec![
            "locale,style,type,fallback,languageDisplay",
            "en|long|language|code|dialect",
            "locale,style,type,fallback",
            "true",
            "dialect|standard",
            "British English",
            "English (United Kingdom)",
            "Traditional Chinese",
            "Chinese (Traditional)",
            "Traditional Chinese",
            "English (Computer)",
            "true",
            "en|short|none|standard",
            "en-US",
            "en-US",
        ]
    );
}

#[test]
fn display_names_rejects_invalid_language_display() {
    assert_eq!(
        fails("new Intl.DisplayNames('en', {type: 'language', languageDisplay: 'bogus'});"),
        ErrorKind::Range
    );
    assert_eq!(
        fails("new Intl.DisplayNames('en', {type: 'region', languageDisplay: 'bogus'});"),
        ErrorKind::Range
    );
}

#[test]
fn display_names_of_valid_unknown_codes_follow_fallback() {
    let lines = run(r#"
var currency = new Intl.DisplayNames(["en"], {type: "currency"});
console.log(currency.of("USD"));
console.log(currency.of("usd"));
console.log(currency.of("xyz"));
console.log(new Intl.DisplayNames(["en"], {type: "currency", fallback: "none"}).of("XYZ") === undefined);
var calendar = new Intl.DisplayNames(["en"], {type: "calendar"});
console.log(calendar.of("gregory"));
console.log(calendar.of("GREGORY"));
console.log(calendar.of("foo"));
var region = new Intl.DisplayNames(["en"], {type: "region"});
console.log(region.of("us"));
var dtf = new Intl.DisplayNames(["en"], {type: "dateTimeField"});
console.log(dtf.of("year"));
console.log(dtf.of("weekOfYear"));
var language = new Intl.DisplayNames(["en"], {type: "language"});
console.log(language.of("zzzzzzzz"));
var fields = ["era", "year", "quarter", "month", "weekOfYear", "weekday", "day", "dayPeriod", "hour", "minute", "second", "timeZoneName"];
var allFields = true;
for (var i = 0; i < fields.length; i++) {
  var value = dtf.of(fields[i]);
  if (typeof value !== "string" || value.length === 0) {
    allFields = false;
  }
}
console.log(allFields);
"#);
    assert_eq!(
        lines,
        vec![
            "US Dollar",
            "US Dollar",
            "XYZ",
            "true",
            "Gregorian Calendar",
            "Gregorian Calendar",
            "foo",
            "United States",
            "year",
            "week",
            "zzzzzzzz",
            "true",
        ]
    );
}

#[test]
fn display_names_of_structurally_invalid_codes_raise_range_error() {
    let invalid = [
        ("currency", "US"),
        ("currency", "USDD"),
        ("currency", "123"),
        ("currency", "U$D"),
        ("currency", ""),
        ("calendar", "00"),
        ("calendar", "0"),
        ("calendar", "waytoolongcalendar"),
        ("calendar", "gregory-x"),
        ("dateTimeField", "dayOfYear"),
        ("dateTimeField", "bogusField"),
        ("dateTimeField", "Year"),
        ("dateTimeField", "00"),
        ("dateTimeField", ""),
        ("language", "en_US"),
        ("language", "00"),
        ("language", "root"),
        ("language", "en-u-ca-gregory"),
        ("language", "x-private"),
        ("language", "aa-aaaa-bbbb"),
        ("language", "aa-bb-cc"),
        ("language", "aa-aaaaa-aaaaa"),
        ("language", "en--GB"),
        ("language", "abcd-GB"),
        ("region", "usa"),
        ("region", "00"),
        ("region", "u"),
        ("region", "a01"),
        ("script", "abc"),
        ("script", "abcde"),
        ("script", "00"),
        ("variant", "00"),
        ("variant", "yes"),
        ("variant", "toolongvariant"),
    ];
    for (kind, code) in invalid {
        let source = format!("new Intl.DisplayNames('en', {{type: '{kind}'}}).of('{code}');");
        assert_eq!(
            fails(&source),
            ErrorKind::Range,
            "type {kind} code {code:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Intl.Segmenter: resolvedOptions locale/granularity + ResolveLocale locale.
// ---------------------------------------------------------------------------

#[test]
fn segmenter_resolved_options_and_locale_resolution() {
    let lines = run(r#"
var def = new Intl.Segmenter("en");
console.log(Object.keys(def.resolvedOptions()).join(","));
console.log(def.resolvedOptions().locale + "|" + def.resolvedOptions().granularity);
var custom = new Intl.Segmenter("fr", {granularity: "sentence"});
console.log(custom.resolvedOptions().locale + "|" + custom.resolvedOptions().granularity);
console.log(new Intl.Segmenter("en-US-u-ca-gregory").resolvedOptions().locale);
console.log(new Intl.Segmenter("en-u-nu-arab").resolvedOptions().locale);
console.log(new Intl.Segmenter("xx").resolvedOptions().locale);
"#);
    assert_eq!(
        lines,
        vec![
            "locale,granularity",
            "en|grapheme",
            "fr|sentence",
            "en-US",
            "en",
            "en-US",
        ]
    );
    assert_eq!(
        fails("new Intl.Segmenter('en', {granularity: 'bogus'});"),
        ErrorKind::Range
    );
}

// ---------------------------------------------------------------------------
// Option getter read order per ECMA-402 (node v26.13.1 measured).
// ---------------------------------------------------------------------------

#[test]
fn intl_misc_option_getter_orders_match_ecma402() {
    let lines = run(r#"
var order = [];
function track(bag, name, value) {
  Object.defineProperty(bag, name, {
    get: function() { order.push(name); return value; },
    enumerable: true
  });
}
var listBag = {};
track(listBag, "localeMatcher", undefined);
track(listBag, "type", undefined);
track(listBag, "style", undefined);
new Intl.ListFormat("en", listBag);
console.log(order.join(","));

order = [];
var rtfBag = {};
track(rtfBag, "localeMatcher", undefined);
track(rtfBag, "numberingSystem", undefined);
track(rtfBag, "style", undefined);
track(rtfBag, "numeric", undefined);
new Intl.RelativeTimeFormat("en", rtfBag);
console.log(order.join(","));

order = [];
var dnBag = {};
track(dnBag, "localeMatcher", undefined);
track(dnBag, "style", undefined);
track(dnBag, "type", "language");
track(dnBag, "fallback", undefined);
track(dnBag, "languageDisplay", undefined);
new Intl.DisplayNames("en", dnBag);
console.log(order.join(","));

order = [];
var segBag = {};
track(segBag, "localeMatcher", undefined);
track(segBag, "granularity", undefined);
new Intl.Segmenter("en", segBag);
console.log(order.join(","));
"#);
    assert_eq!(
        lines,
        vec![
            "localeMatcher,type,style",
            "localeMatcher,numberingSystem,style,numeric",
            "localeMatcher,style,type,fallback,languageDisplay",
            "localeMatcher,granularity",
        ]
    );
}
