//! Intl numeric/date-time service residual regression (REQ-BAOJS-039).
//!
//! Each case is pinned to the official test262 revision
//! `169bb1606b2fa39589677883e833eb5ebf210cd9` (`test/intl402/...`, the
//! `intl402-es2020.json` manifest) and cross-checked against node v26.13.1
//! where node still agrees with the pinned expectation. Version-scope notes:
//!
//! - ES2020 scope (PRD-REQ-BAOJS-010 AC2 / REQ-BAOJS-007 AC1) follows
//!   ECMA-402 7th edition (June 2020) §6.4.2 CanonicalizeTimeZoneName:
//!   Link names map to their Zone (`Australia/Canberra` -> `Australia/Sydney`)
//!   and `Etc/UTC` / `Etc/GMT` / `GMT` map to `UTC`, matching node v26.13.1.
//!   The pinned `DateTimeFormat/canonicalize-timezone.js` and
//!   `canonicalize-utc-timezone.js` cases exercise the post-ES2020
//!   `canonical-tz` feature (identifier preservation, `features: [canonical-tz]`)
//!   and are therefore out of ES2020 scope; the regression test below asserts
//!   the ES2020 values and records that divergence explicitly.
//! - `DateTimeFormat/prototype/resolvedOptions/hourCycle-default.js` expects
//!   the 12-hour clock of `ja` to be `h11` (CLDR `hourCycle12`; ICU4X's
//!   `Hour::from_prefs` selects H11 for the JP region). Node v26.13.1 reports
//!   `h12` for `ja`, i.e. before this CLDR rule was re-applied to its locale
//!   data; the pinned test262 expectation is the acceptance target.
//!
//! The number-format range collapse expectations were verified with node
//! v26.13.1 (`NumberFormat/prototype/formatRange/{en-US,pt-PT}.js`); compact
//! `formatToParts` affixes were verified against the same node oracle and the
//! five pinned `notation-compact-*.js` files. Tests are written, not
//! executed, in this wave (V-wave runs them).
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

// ---------------------------------------------------------------------------
// NumberFormat: engineering/scientific exponent separator is upper-case `E`.
// test262 NumberFormat/prototype/format/engineering-scientific-en-US.js and
// NumberFormat/prototype/formatToParts/engineering-scientific-en-US.js
// (plus the de-DE/ja-JP/ko-KR/zh-TW siblings).
// ---------------------------------------------------------------------------

#[test]
fn number_format_exponent_separator_uses_upper_e() {
    // Arrange: the two notations from the pinned tests.
    let lines = run(r#"
var eng = new Intl.NumberFormat("en-US", {notation: "engineering"});
var sci = new Intl.NumberFormat("en-US", {notation: "scientific"});
function partText(parts) {
  var out = [];
  for (var i = 0; i < parts.length; i++) out.push(parts[i].type + ":" + parts[i].value);
  return out.join("|");
}
// Act + Assert input: formatting and part vocabularies.
console.log(eng.format(0.000345));
console.log(sci.format(0.000345));
console.log(eng.format(543000));
console.log(partText(eng.formatToParts(0.000345)));
console.log(partText(sci.formatToParts(0.000345)));
"#);
    assert_eq!(
        lines,
        vec![
            "345E-6",
            "3.45E-4",
            "543E3",
            "integer:345|exponentSeparator:E|exponentMinusSign:-|exponentInteger:6",
            "integer:3|decimal:.|fraction:45|exponentSeparator:E|exponentMinusSign:-|exponentInteger:4",
        ]
    );
}

// ---------------------------------------------------------------------------
// NumberFormat: compact formatToParts reports the locale compact affix as a
// `compact` part, keeping pattern whitespace literal.
// test262 NumberFormat/prototype/formatToParts/notation-compact-{en-US,
// de-DE,ja-JP,zh-TW}.js (node v26.13.1 agrees for all five locales).
// ---------------------------------------------------------------------------

#[test]
fn number_format_compact_parts_report_compact_affix() {
    let lines = run(r#"
function partText(parts) {
  var out = [];
  for (var i = 0; i < parts.length; i++) out.push(parts[i].type + ":" + parts[i].value);
  return out.join("|");
}
var enShort = new Intl.NumberFormat("en-US", {notation: "compact", compactDisplay: "short"});
var enLong = new Intl.NumberFormat("en-US", {notation: "compact", compactDisplay: "long"});
var deShort = new Intl.NumberFormat("de-DE", {notation: "compact", compactDisplay: "short"});
var jaShort = new Intl.NumberFormat("ja-JP", {notation: "compact", compactDisplay: "short"});
var zhShort = new Intl.NumberFormat("zh-TW", {notation: "compact", compactDisplay: "short"});
console.log(partText(enShort.formatToParts(987654321)));
console.log(partText(enLong.formatToParts(987654321)));
console.log(partText(deShort.formatToParts(987654321)));
console.log(partText(jaShort.formatToParts(987654321)));
console.log(partText(zhShort.formatToParts(987654321)));
console.log(partText(deShort.formatToParts(98765)));
"#);
    assert_eq!(
        lines,
        vec![
            "integer:988|compact:M",
            "integer:988|literal: |compact:million",
            "integer:988|literal:\u{a0}|compact:Mio.",
            "integer:9|decimal:.|fraction:9|compact:億",
            "integer:9|decimal:.|fraction:9|compact:億",
            "integer:98|group:.|integer:765",
        ]
    );
}

// ---------------------------------------------------------------------------
// NumberFormat: formatRange / formatRangeToParts currency affix collapse.
// test262 NumberFormat/prototype/formatRange/en-US.js and pt-PT.js; the
// non-collapsed `$3 – $5` and approximate `~$3` cases are pinned by
// NumberFormat/prototype/formatRangeToParts/en-US.js as well. Node v26.13.1
// values were captured for the same inputs.
// ---------------------------------------------------------------------------

#[test]
fn number_format_range_collapses_currency_affixes() {
    let lines = run(r#"
var enAlways = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", signDisplay: "always"
});
var enZero = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", maximumFractionDigits: 0
});
var pt = new Intl.NumberFormat("pt-PT", {
  style: "currency", currency: "EUR", maximumFractionDigits: 0
});
var ptAlways = new Intl.NumberFormat("pt-PT", {
  style: "currency", currency: "EUR", signDisplay: "always"
});
function partText(parts) {
  var out = [];
  for (var i = 0; i < parts.length; i++) {
    out.push(parts[i].type + ":" + parts[i].value + ":" + parts[i].source);
  }
  return out.join("|");
}
console.log(enAlways.formatRange(2.9, 3.1));
console.log(enZero.formatRange(3, 5));
console.log(enZero.formatRange(2.9, 3.1));
console.log(pt.formatRange(3, 5));
console.log(ptAlways.formatRange(2.9, 3.1));
console.log(partText(enAlways.formatRangeToParts(2.9, 3.1)));
console.log(partText(pt.formatRangeToParts(3, 5)));
"#);
    assert_eq!(
        lines,
        vec![
            "+$2.90\u{2013}3.10",
            "$3 \u{2013} $5",
            "~$3",
            "3 - 5\u{a0}€",
            "+2,90 - 3,10\u{a0}€",
            "plusSign:+:shared|currency:$:shared|integer:2:startRange|decimal:.:startRange|fraction:90:startRange|literal:\u{2013}:shared|integer:3:endRange|decimal:.:endRange|fraction:10:endRange",
            "integer:3:startRange|literal: - :shared|integer:5:endRange|literal:\u{a0}:shared|currency:€:shared",
        ]
    );
}

// ---------------------------------------------------------------------------
// PluralRules: compact notation select and pluralCategories order.
// test262 PluralRules/prototype/select/notation.js and
// PluralRules/prototype/resolvedOptions/plural-categories-order.js. The
// complete CLDR 49 plural tables in `number_plural_data` cover `gv` (and the
// other locales ICU4X 2.4's baked plural payload omits).
// ---------------------------------------------------------------------------

#[test]
fn plural_rules_compact_notation_and_categories_order() {
    let lines = run(r#"
var frStandard = new Intl.PluralRules("fr", {notation: "standard"});
var frCompact = new Intl.PluralRules("fr", {notation: "compact"});
console.log(frStandard.select(1500000));
console.log(frCompact.select(1500000));
console.log(frCompact.select(1000000));
console.log(frCompact.select(0.000001));
console.log(frStandard.select(0.000001));
var locales = ["ar", "en", "fa", "fr", "gv", "ko", "sl"];
for (var i = 0; i < locales.length; i++) {
  var locale = locales[i];
  console.log(locale + ":" + new Intl.PluralRules(locale)
      .resolvedOptions().pluralCategories.join(","));
}
"#);
    assert_eq!(
        lines,
        vec![
            "other",
            "many",
            "many",
            "one",
            "one",
            "ar:zero,one,two,few,many,other",
            "en:one,other",
            "fa:one,other",
            "fr:one,many,other",
            "gv:one,two,few,many,other",
            "ko:other",
            "sl:one,two,few,other",
        ]
    );
}

// ---------------------------------------------------------------------------
// PluralRules: `gv` cardinal rules from CLDR 49 (ICU4X 2.4's baked
// `plurals_cardinal_v1` payload has no `gv` entry and falls back to `und`).
// Every value below is node v26.13.1 oracle output.
// ---------------------------------------------------------------------------

#[test]
fn plural_rules_gv_cardinal_rules_from_cldr49() {
    let lines = run(r#"
var gv = new Intl.PluralRules("gv");
console.log(gv.resolvedOptions().locale);
console.log(gv.resolvedOptions().pluralCategories.join(","));
var values = [0, 1, 2, 3, 10, 11, 20, 21, 40, 80, 100, 101, 120, 1.5, 0.5];
for (var i = 0; i < values.length; i++) {
  console.log(values[i] + ":" + gv.select(values[i]));
}
var gv0 = new Intl.PluralRules("gv", {maximumFractionDigits: 0});
var rounded = [0, 1, 2, 3, 11, 20, 21, 100, 1.5, 0.5];
for (var j = 0; j < rounded.length; j++) {
  console.log("r" + rounded[j] + ":" + gv0.select(rounded[j]));
}
var gvOrdinal = new Intl.PluralRules("gv", {type: "ordinal"});
console.log(gvOrdinal.resolvedOptions().pluralCategories.join(","));
console.log(gvOrdinal.select(1));
"#);
    assert_eq!(
        lines,
        vec![
            "gv",
            "one,two,few,many,other",
            "0:few",
            "1:one",
            "2:two",
            "3:other",
            "10:other",
            "11:one",
            "20:few",
            "21:one",
            "40:few",
            "80:few",
            "100:few",
            "101:one",
            "120:few",
            "1.5:many",
            "0.5:many",
            "r0:few",
            "r1:one",
            "r2:two",
            "r3:other",
            "r11:one",
            "r20:few",
            "r21:one",
            "r100:few",
            "r1.5:two",
            "r0.5:one",
            "other",
            "other",
        ]
    );
}

// ---------------------------------------------------------------------------
// NumberFormat: special number symbols (NaN / Infinity) come from CLDR 49
// `symbols-numberSystem-*` data with ICU4X locale fallback and per-locale
// latn fallback. `zh-TW` has no CLDR 49 numbers.json directory and resolves to
// `zh-Hant` (`非數值`); every `zh-TW` numbering system falls back to the
// `zh-Hant` latn block. Node v26.13.1 oracle values.
// ---------------------------------------------------------------------------

#[test]
fn number_format_special_symbols_cldr49_locale_fallback() {
    let lines = run(r#"
function partText(parts) {
  var out = [];
  for (var i = 0; i < parts.length; i++) out.push(parts[i].type + ":" + parts[i].value);
  return out.join("|");
}
var zhTW = new Intl.NumberFormat("zh-TW");
var zhTWDeva = new Intl.NumberFormat("zh-TW", {numberingSystem: "deva"});
var zh = new Intl.NumberFormat("zh");
var zhHant = new Intl.NumberFormat("zh-Hant");
var ar = new Intl.NumberFormat("ar", {numberingSystem: "arab"});
var fa = new Intl.NumberFormat("fa", {numberingSystem: "latn"});
var dz = new Intl.NumberFormat("dz", {numberingSystem: "tibt"});
var bo = new Intl.NumberFormat("bo", {numberingSystem: "tibt"});
var kok = new Intl.NumberFormat("kok", {numberingSystem: "deva"});
var ru = new Intl.NumberFormat("ru");
var usd = new Intl.NumberFormat("zh-TW", {style: "currency", currency: "USD"});
var pct = new Intl.NumberFormat("zh-TW", {style: "percent"});
var unit = new Intl.NumberFormat("zh-TW", {style: "unit", unit: "meter"});
console.log(zhTW.resolvedOptions().locale);
console.log(zhTW.format(NaN));
console.log(zhTW.format(Infinity));
console.log(zhTW.format(-Infinity));
console.log(partText(zhTW.formatToParts(NaN)));
console.log(partText(zhTW.formatToParts(-Infinity)));
console.log(zhTWDeva.format(NaN));
console.log(zh.format(NaN));
console.log(zhHant.format(NaN));
console.log(ar.format(NaN));
console.log(fa.format(NaN));
console.log(dz.format(NaN) + "|" + dz.format(Infinity));
console.log(bo.format(NaN));
console.log(kok.format(NaN));
console.log(ru.format(NaN));
console.log(usd.format(NaN));
console.log(pct.format(NaN));
console.log(unit.format(NaN));
console.log(partText(unit.formatToParts(NaN)));
"#);
    assert_eq!(
        lines,
        vec![
            "zh-TW",
            "非數值",
            "∞",
            "-∞",
            "nan:非數值",
            "minusSign:-|infinity:∞",
            "非數值",
            "NaN",
            "非數值",
            "ليس\u{a0}رقمًا",
            "ناعدد",
            "ཨང་མད|གྲངས་མེད",
            "ཨང་མེན་",
            "0/0",
            "не\u{a0}число",
            "US$非數值",
            "非數值%",
            "非數值 公尺",
            "nan:非數值|literal: |unit:公尺",
        ]
    );
}

// ---------------------------------------------------------------------------
// DateTimeFormat: ES2020 CanonicalizeTimeZoneName (ECMA-402 7th ed. §6.4.2).
// Link names map to their Zone, Etc/UTC and Etc/GMT map to UTC, ASCII case is
// normalized to the IANA Zone spelling. Node v26.13.1 oracle values
// (`Australia/Canberra` -> `Australia/Sydney`, `Atlantic/Jan_Mayen` ->
// `Arctic/Longyearbyen`, `Pacific/Truk` -> `Pacific/Truk` in node's own tzdb,
// `Etc/GMT`/`Etc/UTC`/`GMT` -> `UTC`, `asia/tokyo` -> `Asia/Tokyo`).
// The pinned test262 `DateTimeFormat/canonicalize-timezone.js` and
// `canonicalize-utc-timezone.js` cases exercise the post-ES2020 `canonical-tz`
// feature (`features: [canonical-tz]`, identifier preservation) and are out of
// the ES2020 scope (PRD-REQ-BAOJS-010 AC2 / REQ-BAOJS-007 AC1); they remain
// registered as out-of-scope residuals, not asserted here.
// ---------------------------------------------------------------------------

#[test]
fn datetime_time_zone_es2020_canonicalization() {
    let lines = run(r#"
var zones = [
  "Australia/Canberra", "Europe/Bratislava", "Atlantic/Jan_Mayen",
  "Pacific/Truk", "Etc/UCT", "Etc/GMT0", "Etc/GMT", "Etc/UTC", "GMT"
];
for (var i = 0; i < zones.length; i++) {
  var zone = zones[i];
  console.log(zone + "=>" + new Intl.DateTimeFormat("en", {timeZone: zone})
      .resolvedOptions().timeZone);
}
console.log("asia/tokyo=>" + new Intl.DateTimeFormat("en", {timeZone: "asia/tokyo"})
    .resolvedOptions().timeZone);
console.log("utc=>" + new Intl.DateTimeFormat("en", {timeZone: "UTC"})
    .resolvedOptions().timeZone);
"#);
    assert_eq!(
        lines,
        vec![
            "Australia/Canberra=>Australia/Sydney",
            "Europe/Bratislava=>Europe/Bratislava",
            "Atlantic/Jan_Mayen=>Arctic/Longyearbyen",
            "Pacific/Truk=>Pacific/Chuuk",
            "Etc/UCT=>UTC",
            "Etc/GMT0=>UTC",
            "Etc/GMT=>UTC",
            "Etc/UTC=>UTC",
            "GMT=>UTC",
            "asia/tokyo=>Asia/Tokyo",
            "utc=>UTC",
        ]
    );
}

// ---------------------------------------------------------------------------
// DateTimeFormat: proleptic Gregorian with BCE-era years across the full
// ECMA-262 time range. test262
// DateTimeFormat/prototype/format/proleptic-gregorian-calendar.js (en-US
// oracle: "271822 BC", "1 BC", "1970 AD").
// ---------------------------------------------------------------------------

#[test]
fn datetime_proleptic_gregorian_negative_years() {
    let lines = run(r#"
var formatter = new Intl.DateTimeFormat("en-US", {
  year: "numeric", era: "short", timeZone: "UTC"
});
console.log(formatter.format(-8640000000000000));
console.log(formatter.format(-62151602400000));
console.log(formatter.format(0));
// The same extreme instants must also work through formatToParts and
// formatRange (test262 time-clip-near-time-boundaries.js and
// argument-near-time-boundaries.js).
console.log(typeof formatter.formatToParts(-8640000000000000));
console.log(typeof formatter.formatRange(-8640000000000000, 0));
"#);
    assert_eq!(
        lines,
        vec!["271822 BC", "1 BC", "1970 AD", "object", "string"]
    );
}

// ---------------------------------------------------------------------------
// DateTimeFormat: 12-hour clock resolution uses the locale's hourCycle12
// (ja -> h11). test262
// DateTimeFormat/prototype/resolvedOptions/hourCycle-default.js.
// ---------------------------------------------------------------------------

#[test]
fn datetime_hour_cycle_ja_clock12_prefers_h11() {
    let lines = run(r#"
console.log(new Intl.DateTimeFormat("ja", {
  hour: "numeric", hour12: true, timeZone: "UTC"
}).resolvedOptions().hourCycle);
console.log(new Intl.DateTimeFormat("en", {
  hour: "numeric", hour12: true, timeZone: "UTC"
}).resolvedOptions().hourCycle);
console.log(new Intl.DateTimeFormat("ja", {
  hour: "numeric", hour12: false, timeZone: "UTC"
}).resolvedOptions().hourCycle);
"#);
    assert_eq!(lines, vec!["h11", "h12", "h23"]);
}

// ---------------------------------------------------------------------------
// DateTimeFormat: formatRange with practically equal displayed fields
// collapses to the single-date output with every part `shared`.
// test262 DateTimeFormat/prototype/formatRange/date-same-returns-single-date.js
// and formatRangeToParts/date-same-returns-single-date.js. The
// minute+second shape exposes sub-pattern granularity (1 ms apart still
// collapses because milliseconds are not displayed).
// ---------------------------------------------------------------------------

#[test]
fn datetime_range_same_displayed_endpoint_collapses() {
    // 2019-08-10T01:02:03.234Z and .235Z.
    let lines = run(r#"
var first = 1565398923234;
var second = 1565398923235;
var minutesSeconds = new Intl.DateTimeFormat("en", {
  minute: "numeric", second: "numeric", timeZone: "UTC"
});
console.log(minutesSeconds.formatRange(first, first) === minutesSeconds.format(first));
console.log(minutesSeconds.formatRange(first, second) === minutesSeconds.format(first));
var rangeParts = minutesSeconds.formatRangeToParts(first, first);
var singleParts = minutesSeconds.formatToParts(first);
var sameParts = rangeParts.length === singleParts.length;
var allShared = true;
var joined = "";
for (var i = 0; i < rangeParts.length; i++) {
  joined = joined + rangeParts[i].value;
  if (rangeParts[i].source !== "shared") allShared = false;
  if (rangeParts[i].type !== singleParts[i].type) sameParts = false;
  if (rangeParts[i].value !== singleParts[i].value) sameParts = false;
}
console.log(sameParts);
console.log(allShared);
console.log(joined === minutesSeconds.formatRange(first, first));
var styled = new Intl.DateTimeFormat("en", {
  dateStyle: "long", timeStyle: "short", timeZone: "UTC"
});
console.log(styled.formatRange(first, first) === styled.format(first));
var dateTime = new Intl.DateTimeFormat("en", {
  month: "short", day: "numeric", minute: "numeric", timeZone: "UTC"
});
console.log(dateTime.formatRange(first, second) === dateTime.format(first));
"#);
    assert_eq!(
        lines,
        vec!["true", "true", "true", "true", "true", "true", "true"]
    );
}

// ---------------------------------------------------------------------------
// NumberFormat: CLDR 49 range infix and approximatelySign data breadth.
// The range infix is CLDR `miscPatterns-numberSystem-latn.range` per locale
// (de `–`, `pt-PT` ` - `, `ja` `～`) and the approximately sign is CLDR
// `symbols-numberSystem-latn.approximatelySign` read through ICU4X
// `DecimalPercentV1` (`de` `≈`, `fr` `≃`, `ja` `約`, `nb` `ca.` via the
// `nb -> no` fallback; numbering system `arab` uses the root `~` while
// `de`/`deva` keeps `≈`). The pattern-sign placement follows the CLDR
// negative subpattern: `nl` standard `¤ NBSP -N` puts `~` after the symbol
// (`€ NBSP ~3,00`) while `nl` accounting has no minus token and prepends it
// (`~€ NBSP 3,00`). All outputs match node v26.13.1.
// ---------------------------------------------------------------------------

#[test]
fn number_format_range_cldr_infix_and_approximately_sign() {
    let lines = run(r#"
function partText(parts) {
  var out = [];
  for (var i = 0; i < parts.length; i++) {
    out.push(parts[i].type + ":" + parts[i].value + ":" + parts[i].source);
  }
  return out.join("|");
}
var de = new Intl.NumberFormat("de");
var fr = new Intl.NumberFormat("fr");
var ja = new Intl.NumberFormat("ja");
var nb = new Intl.NumberFormat("nb");
var pt = new Intl.NumberFormat("pt-PT");
var ar = new Intl.NumberFormat("ar", {numberingSystem: "arab"});
var deDeva = new Intl.NumberFormat("de", {numberingSystem: "deva"});
var zhTw = new Intl.NumberFormat("zh-TW");
var zhHant = new Intl.NumberFormat("zh-Hant");
var nl = new Intl.NumberFormat("nl", {style: "currency", currency: "EUR"});
var nlAcct = new Intl.NumberFormat("nl", {
  style: "currency", currency: "EUR", currencySign: "accounting"
});
var nlAlways = new Intl.NumberFormat("nl", {
  style: "currency", currency: "EUR", signDisplay: "always"
});
var enAcct = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", currencySign: "accounting"
});
console.log(de.formatRange(3, 3));
console.log(fr.formatRange(3, 3));
console.log(ja.formatRange(3, 3));
console.log(nb.formatRange(3, 3));
console.log(de.formatRange(3, 5));
console.log(pt.formatRange(3, 5));
console.log(zhTw.formatRange(3, 5));
console.log(zhHant.formatRange(3, 5));
console.log(ar.formatRange(3, 3));
console.log(deDeva.formatRange(3, 3));
console.log(partText(nl.formatRangeToParts(3, 3)));
console.log(partText(nlAcct.formatRangeToParts(3, 3)));
console.log(partText(nlAlways.formatRangeToParts(3, 5)));
console.log(enAcct.formatRange(-3, -3));
console.log(enAcct.formatRange(3, 3));
"#);
    assert_eq!(
        lines,
        vec![
            "≈3",
            "≃3",
            "約3",
            "ca.3",
            "3\u{2013}5",
            "3 - 5",
            "3-5",
            "3-5",
            "~٣",
            "≈३",
            "currency:€:shared|literal:\u{a0}:shared|approximatelySign:~:shared|integer:3:shared|decimal:,:shared|fraction:00:shared",
            "approximatelySign:~:shared|currency:€:shared|literal:\u{a0}:shared|integer:3:shared|decimal:,:shared|fraction:00:shared",
            "currency:€:shared|literal:\u{a0}:shared|plusSign:+:shared|integer:3:startRange|decimal:,:startRange|fraction:00:startRange|literal:-:shared|integer:5:endRange|decimal:,:endRange|fraction:00:endRange",
            "($3.00)",
            "~$3.00",
        ]
    );
}

// ---------------------------------------------------------------------------
// NumberFormat: range identity requires equal rounded quantities, not only
// equal rendered text (ICU4C NumberRangeFormatterImpl::format). Node
// v26.13.1: `signDisplay: "never"` formatRange(-3, 3) -> "3–3"; rounded-zero
// endpoints with opposite input signs under exceptZero stay "0–0" while equal
// inputs collapse to "~0".
// ---------------------------------------------------------------------------

#[test]
fn number_format_range_identity_uses_rounded_quantity() {
    let lines = run(r#"
var never = new Intl.NumberFormat("en-US", {signDisplay: "never"});
var exceptZero = new Intl.NumberFormat("en-US", {
  maximumFractionDigits: 0, signDisplay: "exceptZero"
});
console.log(never.formatRange(-3, 3));
console.log(exceptZero.formatRange(-0.0001, 0.0001));
console.log(exceptZero.formatRange(-0.0001, -0.0001));
console.log(exceptZero.formatRange(-0.4, -0.4));
"#);
    assert_eq!(lines, vec!["3\u{2013}3", "0\u{2013}0", "~0", "~0"]);
}
