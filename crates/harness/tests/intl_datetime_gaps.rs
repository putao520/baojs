//! Intl.DateTimeFormat residual-gap regression (REQ-BAOJS-031): option
//! pipeline order and validation (B-08/B-09), resolvedOptions Table 6 order
//! and ResolveLocale filtering (B-10), offset timeZone identifiers (B-11),
//! formatRangeToParts sources (B-12), weekday/era composition (B-13), and
//! formatRange timeZoneName behaviour (B-14).
//!
//! Oracle sources: ECMA-402 (2024) `CreateDateTimeFormat`, `ResolveLocale`,
//! `resolvedOptions` Table 6, field option Table 7, `FormatOffsetTimeZoneIdentifier`,
//! `formatRangeToParts`; node v26.13.1 measurements (getter-order probe with
//! all 20 option getters, `resolvedOptions` key probes, offset normalization
//! and range-part comparisons); and pins from ICU4X 2.4.0 fieldset docs
//! (`fieldsets.rs` T h11/h12/h23/h24 examples, `zone` localized-offset
//! fallbacks). Known ICU4X capability boundaries are asserted honestly, not
//! disguised: h24 formats through H23 (`00` at midnight), `+00:00` uses the
//! UTC zone rather than an offset zone, and ICU4X 2.4 field sets have no
//! flexible day-period field (the option is validated/echoed and the locale's
//! AM/PM day period is rendered).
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
// B-08: option getter order and single CoerceOptionsToObject.
// ---------------------------------------------------------------------------

#[test]
fn datetime_option_getter_order_and_early_validation() {
    let lines = run(r#"
var order = [];
var options = {};
var names = ["localeMatcher", "calendar", "numberingSystem", "hour12", "hourCycle", "timeZone", "weekday", "era", "year", "month", "day", "dayPeriod", "hour", "minute", "second", "fractionalSecondDigits", "timeZoneName", "formatMatcher", "dateStyle", "timeStyle"];
for (var i = 0; i < names.length; i++) {
  (function (name) {
    Object.defineProperty(options, name, {
      get: function () { order.push(name); return undefined; },
      enumerable: true
    });
  })(names[i]);
}
new Intl.DateTimeFormat("en", options);
console.log(order.join(","));

var marker = {};
var bad = { timeZone: "UTC" };
Object.defineProperty(bad, "year", {
  get: function () { throw marker; }
});
var caught = false;
try {
  new Intl.DateTimeFormat("en", bad);
} catch (error) {
  caught = (error === marker);
}
console.log(caught);

var partial = [];
var badCalendar = {};
Object.defineProperty(badCalendar, "calendar", {
  get: function () { partial.push("calendar"); return "a"; }
});
Object.defineProperty(badCalendar, "numberingSystem", {
  get: function () { partial.push("numberingSystem"); return "latn"; }
});
var calendarThrew = false;
try {
  new Intl.DateTimeFormat("en", badCalendar);
} catch (error) {
  calendarThrew = true;
}
console.log(partial.join(",") + "|" + calendarThrew);

var partialTz = [];
var badTz = {};
Object.defineProperty(badTz, "timeZone", {
  get: function () { partialTz.push("timeZone"); return "Not/AZone"; }
});
Object.defineProperty(badTz, "weekday", {
  get: function () { partialTz.push("weekday"); return "short"; }
});
var tzThrew = false;
try {
  new Intl.DateTimeFormat("en", badTz);
} catch (error) {
  tzThrew = true;
}
console.log(partialTz.join(",") + "|" + tzThrew);
"#);
    assert_eq!(
        lines,
        vec![
            concat!(
                "localeMatcher,calendar,numberingSystem,hour12,hourCycle,timeZone,",
                "weekday,era,year,month,day,dayPeriod,hour,minute,second,",
                "fractionalSecondDigits,timeZoneName,formatMatcher,dateStyle,timeStyle"
            ),
            "true",
            "calendar|true",
            "timeZone|true",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-09: option validation domains, coercion and primitive/ToObject bags.
// ---------------------------------------------------------------------------

#[test]
fn datetime_option_validation_and_primitive_options() {
    assert_eq!(
        fails("new Intl.DateTimeFormat('en', null);"),
        ErrorKind::Type
    );
    for source in [
        "new Intl.DateTimeFormat('en', {dateStyle: 'short', year: 'numeric'});",
        "new Intl.DateTimeFormat('en', {dateStyle: 'short', timeZoneName: 'short'});",
        "new Intl.DateTimeFormat('en', {timeStyle: 'short', hour: 'numeric'});",
        "new Intl.DateTimeFormat('en', {dateStyle: 'short', dayPeriod: 'short'});",
        "new Intl.DateTimeFormat('en', {timeStyle: 'short', fractionalSecondDigits: 1});",
    ] {
        assert_eq!(fails(source), ErrorKind::Type, "{source}");
    }
    for source in [
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: 0});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: -1});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: 4});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: 0 / 0});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: 1 / 0});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: -1 / 0});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: ''});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: null});",
        "new Intl.DateTimeFormat('en', {fractionalSecondDigits: false});",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }
    for source in [
        "new Intl.DateTimeFormat('en', {weekday: 'numeric'});",
        "new Intl.DateTimeFormat('en', {weekday: '2-digit'});",
        "new Intl.DateTimeFormat('en', {era: 'numeric'});",
        "new Intl.DateTimeFormat('en', {era: '2-digit'});",
        "new Intl.DateTimeFormat('en', {year: 'long'});",
        "new Intl.DateTimeFormat('en', {year: 'short'});",
        "new Intl.DateTimeFormat('en', {month: 'bogus'});",
        "new Intl.DateTimeFormat('en', {day: 'long'});",
        "new Intl.DateTimeFormat('en', {dayPeriod: 'numeric'});",
        "new Intl.DateTimeFormat('en', {dayPeriod: '2-digit'});",
        "new Intl.DateTimeFormat('en', {hour: 'long'});",
        "new Intl.DateTimeFormat('en', {minute: 'long'});",
        "new Intl.DateTimeFormat('en', {second: 'long'});",
        "new Intl.DateTimeFormat('en', {timeZoneName: 'offset'});",
        "new Intl.DateTimeFormat('en', {hourCycle: 'h25'});",
        "new Intl.DateTimeFormat('en', {formatMatcher: 'exact'});",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }
    for source in [
        "new Intl.DateTimeFormat('en', {calendar: 'a'});",
        "new Intl.DateTimeFormat('en', {calendar: ''});",
        "new Intl.DateTimeFormat('en', {calendar: 'gregory-x'});",
        "new Intl.DateTimeFormat('en', {calendar: 'gregory_x'});",
        "new Intl.DateTimeFormat('en', {calendar: 'waytoolong'});",
        "new Intl.DateTimeFormat('en', {numberingSystem: 'a'});",
        "new Intl.DateTimeFormat('en', {numberingSystem: ''});",
        "new Intl.DateTimeFormat('en', {numberingSystem: 'latn-x'});",
        "new Intl.DateTimeFormat('en', {numberingSystem: 'ab'});",
        "new Intl.DateTimeFormat('en', {numberingSystem: 'waytoolong'});",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }

    let lines = run(r#"
var primes = [5, "x", true];
var allOk = true;
for (var i = 0; i < primes.length; i++) {
  try {
    var formatter = new Intl.DateTimeFormat("en", primes[i]);
    if (formatter.resolvedOptions().locale !== "en") allOk = false;
  } catch (error) {
    allOk = false;
  }
}
console.log(allOk);

console.log(new Intl.DateTimeFormat("en", {fractionalSecondDigits: 1.5, timeZone: "UTC"}).resolvedOptions().fractionalSecondDigits);
console.log(new Intl.DateTimeFormat("en", {fractionalSecondDigits: 2.9, timeZone: "UTC"}).resolvedOptions().fractionalSecondDigits);
console.log(new Intl.DateTimeFormat("en", {fractionalSecondDigits: true, timeZone: "UTC"}).resolvedOptions().fractionalSecondDigits);
console.log(new Intl.DateTimeFormat("en", {fractionalSecondDigits: "2.7", timeZone: "UTC"}).resolvedOptions().fractionalSecondDigits);

var wk = new Intl.DateTimeFormat("en", {weekday: "narrow"}).resolvedOptions();
var er = new Intl.DateTimeFormat("en", {era: "long"}).resolvedOptions();
var dpLong = new Intl.DateTimeFormat("en", {dayPeriod: "long"}).resolvedOptions();
var dpNarrow = new Intl.DateTimeFormat("en", {dayPeriod: "narrow"}).resolvedOptions();
console.log(wk.weekday + "|" + er.era + "|" + er.year + "|" + dpLong.dayPeriod + "|" + dpNarrow.dayPeriod);
"#);
    assert_eq!(
        lines,
        vec![
            "true",
            "1",
            "2",
            "1",
            "2",
            "narrow|long|numeric|long|narrow",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-08: hour12 / hourCycle resolution and overrides.
// ---------------------------------------------------------------------------

#[test]
fn datetime_hour_cycle_options_and_overrides() {
    let lines = run(r#"
function partValue(formatter, ms, type) {
  var parts = formatter.formatToParts(ms);
  for (var i = 0; i < parts.length; i++) {
    if (parts[i].type === type) return parts[i].value;
  }
  return "none";
}

var h11 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h11", timeZone: "UTC"});
var h11ro = h11.resolvedOptions();
console.log(h11ro.hourCycle + "|" + h11ro.hour12 + "|" + partValue(h11, 0, "hour") + "|" + partValue(h11, 0, "dayPeriod"));

var h12 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h12", timeZone: "UTC"});
var h12ro = h12.resolvedOptions();
console.log(h12ro.hourCycle + "|" + h12ro.hour12 + "|" + partValue(h12, 0, "hour") + "|" + partValue(h12, 13 * 3600000, "hour") + "|" + partValue(h12, 13 * 3600000, "dayPeriod"));

var h23 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h23", timeZone: "UTC"});
var h23ro = h23.resolvedOptions();
console.log(h23ro.hourCycle + "|" + h23ro.hour12 + "|" + partValue(h23, 0, "hour") + "|" + partValue(h23, 13 * 3600000, "hour") + "|" + partValue(h23, 0, "dayPeriod"));

var h24 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h24", timeZone: "UTC"});
var h24ro = h24.resolvedOptions();
console.log(h24ro.hourCycle + "|" + h24ro.hour12 + "|" + partValue(h24, 0, "hour"));

var o1 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hour12: true, hourCycle: "h23", timeZone: "UTC"});
console.log(o1.resolvedOptions().hourCycle + "|" + o1.resolvedOptions().hour12 + "|" + partValue(o1, 0, "hour"));

var o2 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hour12: false, hourCycle: "h12", timeZone: "UTC"});
console.log(o2.resolvedOptions().hourCycle + "|" + o2.resolvedOptions().hour12 + "|" + partValue(o2, 0, "hour"));

var ja = new Intl.DateTimeFormat("ja-JP", {hour: "numeric", hour12: true, timeZone: "UTC"});
console.log(ja.resolvedOptions().hourCycle + "|" + ja.resolvedOptions().hour12);

var jaDefault = new Intl.DateTimeFormat("ja-JP", {hour: "numeric", timeZone: "UTC"});
console.log(jaDefault.resolvedOptions().hourCycle + "|" + jaDefault.resolvedOptions().hour12);
"#);
    assert_eq!(
        lines,
        vec![
            "h11|true|0|AM",
            "h12|true|12|1|PM",
            "h23|false|00|13|none",
            "h24|false|00",
            "h12|true|12",
            "h23|false|00",
            "h11|true",
            "h23|false",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-08: calendar / numberingSystem / dayPeriod option resolution.
// ---------------------------------------------------------------------------

#[test]
fn datetime_calendar_numbering_system_and_day_period_options() {
    let lines = run(r#"
function partValue(formatter, ms, type) {
  var parts = formatter.formatToParts(ms);
  for (var i = 0; i < parts.length; i++) {
    if (parts[i].type === type) return parts[i].value;
  }
  return "none";
}

var bud = new Intl.DateTimeFormat("en", {calendar: "buddhist", year: "numeric", timeZone: "UTC"});
console.log(bud.resolvedOptions().calendar + "|" + bud.resolvedOptions().locale);
console.log(bud.format(1626030000000).indexOf("2564") >= 0);

var hev = new Intl.DateTimeFormat("en", {calendar: "hebrew", year: "numeric", timeZone: "UTC"});
console.log(hev.resolvedOptions().calendar + "|" + (hev.format(1626030000000).indexOf("5781") >= 0));

var arab = new Intl.DateTimeFormat("en", {numberingSystem: "arab", year: "numeric", timeZone: "UTC"});
console.log(arab.resolvedOptions().numberingSystem + "|" + arab.format(1626030000000));

var reg = new Intl.DateTimeFormat("en", {calendar: "GREGORY", numberingSystem: "arab", timeZone: "UTC"});
console.log(reg.resolvedOptions().calendar + "|" + reg.resolvedOptions().numberingSystem);

var alias = new Intl.DateTimeFormat("en", {calendar: "islamicc", timeZone: "UTC"});
console.log(alias.resolvedOptions().calendar);

var dp = new Intl.DateTimeFormat("en", {hour: "numeric", dayPeriod: "short", timeZone: "UTC"});
console.log(dp.resolvedOptions().dayPeriod + "|" + partValue(dp, 1626030000000, "hour") + "|" + partValue(dp, 1626030000000, "dayPeriod"));
"#);
    assert_eq!(
        lines,
        vec![
            "buddhist|en",
            "true",
            "hebrew|true",
            "arab|٢٠٢١",
            "gregory|arab",
            "islamic-civil",
            "short|7|PM",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-10: resolvedOptions Table 6 order, defaults, style suppression and values.
// ---------------------------------------------------------------------------

#[test]
fn datetime_resolved_options_table_order_and_defaults() {
    let lines = run(r#"
var full = new Intl.DateTimeFormat("en", {
  weekday: "short",
  era: "short",
  year: "numeric",
  month: "short",
  day: "numeric",
  dayPeriod: "short",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  fractionalSecondDigits: 3,
  timeZoneName: "short",
  timeZone: "UTC"
});
var ro = full.resolvedOptions();
console.log(Object.keys(ro).join(","));
console.log(ro.locale + "|" + ro.calendar + "|" + ro.numberingSystem + "|" + ro.timeZone + "|" + ro.hourCycle + "|" + ro.hour12);
console.log(ro.weekday + "|" + ro.era + "|" + ro.year + "|" + ro.month + "|" + ro.day + "|" + ro.dayPeriod + "|" + ro.hour + "|" + ro.minute + "|" + ro.second + "|" + ro.fractionalSecondDigits + "|" + ro.timeZoneName);

var styled = new Intl.DateTimeFormat("en", {dateStyle: "medium", timeStyle: "short", timeZone: "UTC"});
var sro = styled.resolvedOptions();
console.log(Object.keys(sro).join(","));
console.log(sro.locale + "|" + sro.calendar + "|" + sro.numberingSystem + "|" + sro.timeZone + "|" + sro.hourCycle + "|" + sro.hour12 + "|" + sro.dateStyle + "|" + sro.timeStyle);

console.log(Object.keys(new Intl.DateTimeFormat("en", {dateStyle: "medium", timeZone: "UTC"}).resolvedOptions()).join(","));

var def = new Intl.DateTimeFormat("en", {timeZone: "UTC"}).resolvedOptions();
console.log(Object.keys(def).join(","));
console.log(def.year + "|" + def.month + "|" + def.day);

console.log(Object.keys(new Intl.DateTimeFormat("en", {hour12: true, timeZone: "UTC"}).resolvedOptions()).join(","));
console.log(Object.keys(new Intl.DateTimeFormat("en", {hour: "numeric", timeZone: "UTC"}).resolvedOptions()).join(","));
"#);
    assert_eq!(
        lines,
        vec![
            "locale,calendar,numberingSystem,timeZone,hourCycle,hour12,weekday,era,year,month,day,dayPeriod,hour,minute,second,fractionalSecondDigits,timeZoneName",
            "en|gregory|latn|UTC|h12|true",
            "short|short|numeric|short|numeric|short|2-digit|2-digit|2-digit|3|short",
            "locale,calendar,numberingSystem,timeZone,hourCycle,hour12,dateStyle,timeStyle",
            "en|gregory|latn|UTC|h12|true|medium|short",
            "locale,calendar,numberingSystem,timeZone,dateStyle",
            "locale,calendar,numberingSystem,timeZone,year,month,day",
            "numeric|numeric|numeric",
            "locale,calendar,numberingSystem,timeZone,year,month,day",
            "locale,calendar,numberingSystem,timeZone,hourCycle,hour12,hour",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-10: ResolveLocale locale echo and extension filtering.
// ---------------------------------------------------------------------------

#[test]
fn datetime_resolved_options_locale_filtering() {
    let lines = run(r#"
var ext = new Intl.DateTimeFormat("en-US-u-ca-buddhist-nu-arab-hc-h23", {timeZone: "UTC"}).resolvedOptions();
console.log(ext.locale + "|" + ext.calendar + "|" + ext.numberingSystem);

var same = new Intl.DateTimeFormat("en-US-u-ca-buddhist", {calendar: "buddhist", timeZone: "UTC"}).resolvedOptions();
console.log(same.locale + "|" + same.calendar);

var over = new Intl.DateTimeFormat("en-US-u-ca-buddhist", {calendar: "hebrew", timeZone: "UTC"}).resolvedOptions();
console.log(over.locale + "|" + over.calendar);

var nuOver = new Intl.DateTimeFormat("en-US-u-nu-arab", {numberingSystem: "latn", timeZone: "UTC"}).resolvedOptions();
console.log(nuOver.locale + "|" + nuOver.numberingSystem);

var irrelevant = new Intl.DateTimeFormat("en-US-u-co-phonebk", {timeZone: "UTC"}).resolvedOptions();
console.log(irrelevant.locale + "|" + irrelevant.calendar + "|" + irrelevant.numberingSystem);

var bogus = new Intl.DateTimeFormat("en-US-u-ca-bogus", {timeZone: "UTC"}).resolvedOptions();
console.log(bogus.locale + "|" + bogus.calendar);

console.log(new Intl.DateTimeFormat("und", {timeZone: "UTC"}).resolvedOptions().locale);
console.log(new Intl.DateTimeFormat(["und", "en"], {timeZone: "UTC"}).resolvedOptions().locale);

var arEg = new Intl.DateTimeFormat("ar-EG", {timeZone: "UTC"}).resolvedOptions();
console.log(arEg.locale + "|" + arEg.numberingSystem);
"#);
    assert_eq!(
        lines,
        vec![
            "en-US-u-ca-buddhist-hc-h23-nu-arab|buddhist|arab",
            "en-US-u-ca-buddhist|buddhist",
            "en-US|hebrew",
            "en-US|latn",
            "en-US|gregory|latn",
            "en-US|gregory",
            "en-US",
            "en",
            "ar-EG|arab",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-11: offset timeZone identifiers normalization, conversion and names.
// ---------------------------------------------------------------------------

#[test]
fn datetime_offset_time_zone_normalization_and_formatting() {
    let lines = run(r#"
function partValue(formatter, ms, type) {
  var parts = formatter.formatToParts(ms);
  for (var i = 0; i < parts.length; i++) {
    if (parts[i].type === type) return parts[i].value;
  }
  return "none";
}

var tzs = ["+03", "+03:00", "+0530", "-05:30", "-00:00", "+00:00", "+23:59", "-23:59", "+0000", "-00", "+00"];
for (var i = 0; i < tzs.length; i++) {
  console.log(tzs[i] + "=>" + new Intl.DateTimeFormat("en", {timeZone: tzs[i]}).resolvedOptions().timeZone);
}

var plus3 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h23", timeZone: "+03"});
console.log(partValue(plus3, 1626030000000, "hour") + "|" + partValue(plus3, 1626030000000, "minute"));

var minus530 = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h23", timeZone: "-0530"});
console.log(partValue(minus530, 1626030000000, "hour") + "|" + partValue(minus530, 1626030000000, "minute"));

var styles = ["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"];
var styleOut = [];
for (var i = 0; i < styles.length; i++) {
  var zf = new Intl.DateTimeFormat("en", {hour: "numeric", minute: "numeric", hourCycle: "h23", timeZone: "+03", timeZoneName: styles[i]});
  styleOut.push(styles[i] + "=" + partValue(zf, 1626030000000, "timeZoneName"));
}
console.log(styleOut.join(","));
"#);
    assert_eq!(
        lines,
        vec![
            "+03=>+03:00",
            "+03:00=>+03:00",
            "+0530=>+05:30",
            "-05:30=>-05:30",
            "-00:00=>+00:00",
            "+00:00=>+00:00",
            "+23:59=>+23:59",
            "-23:59=>-23:59",
            "+0000=>+00:00",
            "-00=>+00:00",
            "+00=>+00:00",
            "22|00",
            "13|30",
            "short=GMT+3,long=GMT+03:00,shortOffset=GMT+3,longOffset=GMT+03:00,shortGeneric=GMT+3,longGeneric=GMT+03:00",
        ]
    );
}

#[test]
fn datetime_offset_time_zone_rejections() {
    for tz in [
        "+3",
        "+3:00",
        "+03:0",
        "+03:60",
        "+24:00",
        "-24:00",
        "+2360",
        "+05:30:00",
        "+053000",
        "+000",
        "UTC+03",
        "GMT+3",
        "z",
        "Z",
    ] {
        let source = format!("new Intl.DateTimeFormat('en', {{timeZone: '{tz}'}});");
        assert_eq!(fails(&source), ErrorKind::Range, "{source}");
    }
}

// ---------------------------------------------------------------------------
// B-13: weekday preserved with year+month; era-only and era combos.
// ---------------------------------------------------------------------------

#[test]
fn datetime_weekday_with_year_month_and_era_defaults() {
    let lines = run(r#"
var wym = new Intl.DateTimeFormat("en", {weekday: "short", year: "numeric", month: "short", timeZone: "UTC"});
var wymRo = wym.resolvedOptions();
console.log(wymRo.weekday + "|" + wymRo.year + "|" + wymRo.month + "|" + (wymRo.day === undefined));
console.log(wym.format(1626030000000));
var wymParts = wym.formatToParts(1626030000000);
var wk = "", mo = "", yr = "";
for (var i = 0; i < wymParts.length; i++) {
  if (wymParts[i].type === "weekday") wk = wymParts[i].value;
  else if (wymParts[i].type === "month") mo = wymParts[i].value;
  else if (wymParts[i].type === "year") yr = wymParts[i].value;
}
console.log(wk + "|" + mo + "|" + yr);

var eraOnly = new Intl.DateTimeFormat("en", {era: "short", timeZone: "UTC"});
var eraRo = eraOnly.resolvedOptions();
console.log(Object.keys(eraRo).join(","));
console.log(eraRo.era + "|" + eraRo.year + "|" + eraRo.month + "|" + eraRo.day);
var eraParts = eraOnly.formatToParts(1626030000000);
var em = "", ed = "", ey = "", ee = "";
for (var i = 0; i < eraParts.length; i++) {
  if (eraParts[i].type === "month") em = eraParts[i].value;
  else if (eraParts[i].type === "day") ed = eraParts[i].value;
  else if (eraParts[i].type === "year") ey = eraParts[i].value;
  else if (eraParts[i].type === "era") ee = eraParts[i].value;
}
console.log(em + "|" + ed + "|" + ey + "|" + ee);
console.log(eraOnly.format(1626030000000).indexOf("AD") >= 0);

var eraYear = new Intl.DateTimeFormat("en", {era: "short", year: "numeric", timeZone: "UTC"});
console.log(eraYear.format(1626030000000));
var eraYm = new Intl.DateTimeFormat("en", {era: "short", year: "numeric", month: "long", timeZone: "UTC"});
console.log(eraYm.format(1626030000000));
"#);
    assert_eq!(
        lines,
        vec![
            "short|numeric|short|true",
            "Sun, Jul 11, 2021",
            "Sun|Jul|2021",
            "locale,calendar,numberingSystem,timeZone,era,year,month,day",
            "short|numeric|numeric|numeric",
            "7|11|2021|AD",
            "true",
            "2021 AD",
            "July 2021 AD",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-12: formatRangeToParts native contract (sources, key order, join).
// ---------------------------------------------------------------------------

#[test]
fn datetime_format_range_to_parts_native_contract() {
    let lines = run(r#"
var proto = Intl.DateTimeFormat.prototype;
console.log(proto.formatRangeToParts.name + "|" + proto.formatRangeToParts.length);

var f = new Intl.DateTimeFormat("en", {dateStyle: "medium", timeZone: "UTC"});
var a = 1626030000000;
var b = 1626116400000;

var eq = f.formatRangeToParts(a, a);
var allShared = true;
var eqJoined = "";
for (var i = 0; i < eq.length; i++) {
  eqJoined += eq[i].value;
  if (eq[i].source !== "shared") allShared = false;
}
console.log(Object.keys(eq[0]).join(","));
console.log((eqJoined === f.formatRange(a, a)) + "|" + (f.formatRange(a, a) === f.format(a)) + "|" + allShared);

var parts = f.formatRangeToParts(a, b);
var joined = "";
var hasStart = false;
var hasEnd = false;
var valid = true;
for (var i = 0; i < parts.length; i++) {
  joined += parts[i].value;
  if (parts[i].source === "startRange") hasStart = true;
  else if (parts[i].source === "endRange") hasEnd = true;
  else if (parts[i].source !== "shared") valid = false;
}
console.log((joined === f.formatRange(a, b)) + "|" + hasStart + "|" + hasEnd + "|" + valid);
"#);
    assert_eq!(
        lines,
        vec![
            "formatRangeToParts|2",
            "type,value,source",
            "true|true|true",
            "true|true|true|true",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-12/B-14: composed range parts, source assignment, timeZoneName policy.
// ---------------------------------------------------------------------------

#[test]
fn datetime_format_range_to_parts_composed_and_time_zone_name() {
    let lines = run(r#"
var c = new Intl.DateTimeFormat("en", {year: "numeric", timeZoneName: "short", timeZone: "America/Los_Angeles"});
var rows = [];
var r = c.formatRangeToParts(1626030000000, 1641927600000);
for (var i = 0; i < r.length; i++) {
  rows.push(r[i].type + ":" + r[i].source + ":" + r[i].value);
}
console.log(rows.join("|"));
console.log(c.formatRange(1626030000000, 1641927600000));

var adj = c.formatRangeToParts(1626030000000, 1626116400000);
var adjJoined = "";
var adjShared = true;
for (var i = 0; i < adj.length; i++) {
  adjJoined += adj[i].value;
  if (adj[i].source !== "shared") adjShared = false;
}
console.log(adjShared + "|" + (adjJoined === c.formatRange(1626030000000, 1626116400000)));

var m = new Intl.DateTimeFormat("en", {year: "numeric", month: "long", timeZoneName: "short", timeZone: "America/Los_Angeles"});
console.log(m.formatRange(1626030000000, 1628708400000));
console.log(m.formatRange(1626030000000, 1626116400000));
var mp = m.formatRangeToParts(1626030000000, 1628708400000);
var zones = 0;
var mpJoined = "";
for (var i = 0; i < mp.length; i++) {
  mpJoined += mp[i].value;
  if (mp[i].type === "timeZoneName") zones++;
}
console.log(zones + "|" + (mpJoined === m.formatRange(1626030000000, 1628708400000)));
"#);
    assert_eq!(
        lines,
        vec![
            "year:startRange:2021|literal:startRange:, |timeZoneName:startRange:PDT|literal:shared:\u{2009}–\u{2009}|year:endRange:2022|literal:endRange:, |timeZoneName:endRange:PST",
            "2021, PDT\u{2009}–\u{2009}2022, PST",
            "true|true",
            "July 2021 at PDT\u{2009}–\u{2009}August 2021 at PDT",
            "July 2021 at PDT",
            "2|true",
        ]
    );
}

// ---------------------------------------------------------------------------
// B-12: formatRange / formatRangeToParts argument error kinds.
// ---------------------------------------------------------------------------

#[test]
fn datetime_format_range_errors() {
    for source in [
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange();",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(1);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(undefined, 1);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts();",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(1);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(1, undefined);",
    ] {
        assert_eq!(fails(source), ErrorKind::Type, "{source}");
    }
    for source in [
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(0 / 0, 1);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(1, 1 / 0);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(0 / 0, 1);",
        "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(1, 1 / 0);",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }
}
