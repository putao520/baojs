//! Intl.Collator residual GAP regression suite (G4 / REQ-BAOJS-032).
//!
//! Covers:
//! - `co`/`kn`/`kf` ResolveLocale resolution: an explicit option overrides the
//!   locale extension only when supported, an absent option keeps the
//!   extension value, a conflicting option removes the extension keyword from
//!   the resolved locale, and an equal option retains it;
//! - `resolvedOptions()` resolved values and ECMA-402 property order;
//! - `[[SortLocaleData]]` / `[[SearchLocaleData]]` defaults for
//!   `ignorePunctuation`, `sensitivity` and `caseFirst` (ICU4X collation
//!   metadata through CLDR 49.0.0 / icuexportdata release-79.1rc);
//! - option validation and read/validation order per ECMA-402 §10.1.1 and
//!   §9.2.8 ResolveOptions.
//!
//! Oracle: node v26.13.1 `Intl.Collator` `resolvedOptions()` and getter-order
//! measurements for every asserted string. The property-order and
//! getter-order cases use `Object.getOwnPropertyNames` / `Object.defineProperty`,
//! which are delivered by G1 (engine builtins); the other JS assertions use
//! only the core language and `Intl.Collator`.
//!
//! Tests are written, not executed, in this wave (V-wave runs them).

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::intl::{
    CollatorCaseFirst, CollatorOptionsIn, CollatorSensitivity, CollatorUsage, IntlCollator,
};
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
fn collator_native_locale_data_defaults_and_extensions() {
    // Service-layer checks that do not depend on the G1 JS builtins.
    let kf = IntlCollator::new("en-u-kf-upper", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(kf.resolved_locale(), "en-u-kf-upper");
    assert_eq!(kf.locale(), "en-u-kf-upper");
    assert_eq!(kf.requested_options().case_first, CollatorCaseFirst::Upper);

    let kn = IntlCollator::new("en-u-kn-true", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(kn.resolved_locale(), "en-u-kn");
    assert!(kn.requested_options().numeric);
    assert_eq!(format!("{:?}", kn.resolved_numeric()), "True");

    // ICU4X collation metadata defaults: Danish standard caseFirst is upper,
    // Thai standard ignorePunctuation is true, search metadata has neither.
    let da = IntlCollator::new("da", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(da.requested_options().case_first, CollatorCaseFirst::Upper);

    let th = IntlCollator::new("th", &CollatorOptionsIn::default()).unwrap();
    assert!(th.requested_options().ignore_punctuation);

    let th_search = IntlCollator::new(
        "th",
        &CollatorOptionsIn {
            usage: CollatorUsage::Search,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!th_search.requested_options().ignore_punctuation);
    assert_eq!(
        th_search.requested_options().sensitivity,
        CollatorSensitivity::Variant
    );
}

#[test]
fn numeric_extension_and_option_resolve_locale() {
    // node v26.13.1 oracle:
    // en-u-kn-true+{numeric:true}  -> locale "en-u-kn", numeric true
    // en-u-kn-true+{numeric:false} -> locale "en", numeric false
    // en-u-kn-true                 -> locale "en-u-kn", numeric true
    // en-u-kn-false+{numeric:true} -> locale "en", numeric true
    // en-u-kn-false+{numeric:false}-> locale "en-u-kn-false", numeric false
    // de-u-kn-kf-upper             -> locale "de-u-kf-upper-kn", numeric true,
    //                                 caseFirst "upper"
    let lines = run(r#"
var c1 = new Intl.Collator("en-u-kn-true", {numeric: true}).resolvedOptions();
console.log(c1.locale + "|" + c1.numeric);
var c2 = new Intl.Collator("en-u-kn-true", {numeric: false}).resolvedOptions();
console.log(c2.locale + "|" + c2.numeric);
var c3 = new Intl.Collator("en-u-kn-true").resolvedOptions();
console.log(c3.locale + "|" + c3.numeric);
var c4 = new Intl.Collator("en-u-kn-false", {numeric: true}).resolvedOptions();
console.log(c4.locale + "|" + c4.numeric);
var c5 = new Intl.Collator("en-u-kn-false", {numeric: false}).resolvedOptions();
console.log(c5.locale + "|" + c5.numeric);
var c6 = new Intl.Collator("de-u-kn-kf-upper").resolvedOptions();
console.log(c6.locale + "|" + c6.numeric + "|" + c6.caseFirst);
console.log(new Intl.Collator("en", {numeric: true}).compare("a10b", "a2b") > 0);
"#);
    assert_eq!(
        lines,
        vec![
            "en-u-kn|true",
            "en|false",
            "en-u-kn|true",
            "en|true",
            "en-u-kn-false|false",
            "de-u-kf-upper-kn|true|upper",
            "true",
        ]
    );
}

#[test]
fn case_first_extension_and_option_resolve_locale() {
    // node v26.13.1 oracle:
    // en-u-kf-upper                         -> "en-u-kf-upper"|upper
    // en-u-kf-upper+{caseFirst:lower}        -> "en"|lower
    // en-u-kf-upper+{caseFirst:upper}        -> "en-u-kf-upper"|upper
    // en-u-kf-lower+{caseFirst:lower}        -> "en-u-kf-lower"|lower
    // en-u-kf-false+{caseFirst:false}        -> "en-u-kf-false"|false
    // da (sort)                              -> "da"|upper
    // da (search)                            -> "da"|false
    // da-u-kf-lower                          -> "da-u-kf-lower"|lower
    // da-u-kf-upper+{caseFirst:false}        -> "da"|false
    let lines = run(r#"
var a = new Intl.Collator("en-u-kf-upper").resolvedOptions();
console.log(a.locale + "|" + a.caseFirst);
var b = new Intl.Collator("en-u-kf-upper", {caseFirst: "lower"}).resolvedOptions();
console.log(b.locale + "|" + b.caseFirst);
var c = new Intl.Collator("en-u-kf-upper", {caseFirst: "upper"}).resolvedOptions();
console.log(c.locale + "|" + c.caseFirst);
var d = new Intl.Collator("en-u-kf-lower", {caseFirst: "lower"}).resolvedOptions();
console.log(d.locale + "|" + d.caseFirst);
var e = new Intl.Collator("en-u-kf-false", {caseFirst: "false"}).resolvedOptions();
console.log(e.locale + "|" + e.caseFirst);
var da = new Intl.Collator("da").resolvedOptions();
console.log(da.locale + "|" + da.caseFirst);
var daSearch = new Intl.Collator("da", {usage: "search"}).resolvedOptions();
console.log(daSearch.locale + "|" + daSearch.caseFirst);
var daLower = new Intl.Collator("da-u-kf-lower").resolvedOptions();
console.log(daLower.locale + "|" + daLower.caseFirst);
var daFalse = new Intl.Collator("da-u-kf-upper", {caseFirst: "false"}).resolvedOptions();
console.log(daFalse.locale + "|" + daFalse.caseFirst);
"#);
    assert_eq!(
        lines,
        vec![
            "en-u-kf-upper|upper",
            "en|lower",
            "en-u-kf-upper|upper",
            "en-u-kf-lower|lower",
            "en-u-kf-false|false",
            "da|upper",
            "da|false",
            "da-u-kf-lower|lower",
            "da|false",
        ]
    );
}

#[test]
fn collation_extension_and_option_resolve_locale() {
    // node v26.13.1 oracle / test262 resolved-collation-unicode-extensions-and-options:
    // de-u-co-phonebk+{collation:pinyin} -> "de-u-co-phonebk"|phonebk
    // de-u-co-phonebk+{collation:eor}    -> "de"|eor
    // de-u-co-phonebk+{collation:phonebk}-> "de-u-co-phonebk"|phonebk
    // en-u-co-phonebk+{collation:pinyin} -> "en"|default
    // de-u-co-phonebk usage search       -> "de-u-co-phonebk"|default
    // en-u-co-phonebk usage search       -> "en"|default
    let lines = run(r#"
var r1 = new Intl.Collator("de-u-co-phonebk", {collation: "pinyin"}).resolvedOptions();
console.log(r1.locale + "|" + r1.collation);
var r2 = new Intl.Collator("de-u-co-phonebk", {collation: "eor"}).resolvedOptions();
console.log(r2.locale + "|" + r2.collation);
var r3 = new Intl.Collator("de-u-co-phonebk", {collation: "phonebk"}).resolvedOptions();
console.log(r3.locale + "|" + r3.collation);
var r4 = new Intl.Collator("en-u-co-phonebk", {collation: "pinyin"}).resolvedOptions();
console.log(r4.locale + "|" + r4.collation);
var r5 = new Intl.Collator("de-u-co-phonebk", {usage: "search"}).resolvedOptions();
console.log(r5.locale + "|" + r5.collation);
var r6 = new Intl.Collator("en-u-co-phonebk", {usage: "search"}).resolvedOptions();
console.log(r6.locale + "|" + r6.collation);
"#);
    assert_eq!(
        lines,
        vec![
            "de-u-co-phonebk|phonebk",
            "de|eor",
            "de-u-co-phonebk|phonebk",
            "en|default",
            "de-u-co-phonebk|default",
            "en|default",
        ]
    );
}

#[test]
fn resolved_options_property_order_and_resolved_values() {
    // test262 intl402/Collator/prototype/resolvedOptions/order.js property
    // order; resolved values are those computed at construction time, not the
    // raw request.
    let lines = run(r#"
var ro = new Intl.Collator("de-u-co-phonebk", {
  numeric: true,
  caseFirst: "lower",
  ignorePunctuation: true,
  sensitivity: "base",
  usage: "sort"
}).resolvedOptions();
console.log(Object.getOwnPropertyNames(ro).join(","));
console.log(ro.locale);
console.log(ro.usage);
console.log(ro.sensitivity);
console.log(ro.ignorePunctuation);
console.log(ro.collation);
console.log(ro.numeric);
console.log(ro.caseFirst);
var c = new Intl.Collator("en-u-kn-true", {numeric: false});
var first = c.resolvedOptions();
var second = c.resolvedOptions();
console.log(first !== second);
console.log(first.locale + "|" + first.numeric);
"#);
    assert_eq!(
        lines,
        vec![
            "locale,usage,sensitivity,ignorePunctuation,collation,numeric,caseFirst",
            "de-u-co-phonebk",
            "sort",
            "base",
            "true",
            "phonebk",
            "true",
            "lower",
            "true",
            "en|false",
        ]
    );
}

#[test]
fn search_and_sort_locale_data_defaults() {
    // node v26.13.1 oracle:
    // en sort/search defaults: sensitivity "variant", ignorePunctuation false,
    // caseFirst "false", numeric false, collation "default";
    // th sort ignorePunctuation true (ICU standard collation alternate=shifted),
    // th search ignorePunctuation false (search collation metadata), explicit
    // options override the locale defaults; th-u-kn keeps both kn true and the
    // sort ignorePunctuation default.
    let lines = run(r#"
var enSort = new Intl.Collator("en").resolvedOptions();
console.log(enSort.sensitivity + "|" + enSort.ignorePunctuation + "|" + enSort.caseFirst + "|" + enSort.numeric);
var enSearch = new Intl.Collator("en", {usage: "search"}).resolvedOptions();
console.log(enSearch.usage + "|" + enSearch.sensitivity + "|" + enSearch.ignorePunctuation + "|" + enSearch.collation);
var thSort = new Intl.Collator("th").resolvedOptions();
console.log(thSort.locale + "|" + thSort.ignorePunctuation + "|" + thSort.sensitivity);
var thSearch = new Intl.Collator("th", {usage: "search"}).resolvedOptions();
console.log(thSearch.locale + "|" + thSearch.ignorePunctuation + "|" + thSearch.sensitivity);
var thExplicit = new Intl.Collator("th", {ignorePunctuation: false}).resolvedOptions();
console.log("explicit:" + thExplicit.ignorePunctuation);
var thSearchExplicit = new Intl.Collator("th", {usage: "search", ignorePunctuation: true}).resolvedOptions();
console.log("explicitSearch:" + thSearchExplicit.ignorePunctuation);
var thKn = new Intl.Collator("th-u-kn").resolvedOptions();
console.log(thKn.locale + "|" + thKn.ignorePunctuation + "|" + thKn.numeric);
var deSearchBase = new Intl.Collator("de", {usage: "search", sensitivity: "base"}).resolvedOptions();
console.log(deSearchBase.sensitivity);
"#);
    assert_eq!(
        lines,
        vec![
            "variant|false|false|false",
            "search|variant|false|default",
            "th|true|variant",
            "th|false|variant",
            "explicit:false",
            "explicitSearch:true",
            "th-u-kn|true|true",
            "base",
        ]
    );
}

#[test]
fn invalid_options_are_range_errors() {
    for source in [
        "new Intl.Collator('de', {usage: 'bogus'});",
        "new Intl.Collator('de', {usage: null});",
        "new Intl.Collator('de', {sensitivity: 'bogus'});",
        "new Intl.Collator('de', {sensitivity: null});",
        "new Intl.Collator('de', {caseFirst: 'bogus'});",
        "new Intl.Collator('de', {caseFirst: 'UPPER'});",
        "new Intl.Collator('de', {caseFirst: null});",
        "new Intl.Collator('de', {collation: ''});",
        "new Intl.Collator('de', {collation: 'ab'});",
        "new Intl.Collator('de', {collation: 'phonebk-kn'});",
        "new Intl.Collator('de', {collation: 'a234567890'});",
        "new Intl.Collator('de', {localeMatcher: 'bogus'});",
    ] {
        assert_eq!(fails(source), ErrorKind::Range, "{source}");
    }

    // GetBooleanOption / GetStringOption coercion.
    let lines = run(r#"
console.log(new Intl.Collator("en", {numeric: 1}).resolvedOptions().numeric);
console.log(new Intl.Collator("en", {numeric: "yes"}).resolvedOptions().numeric);
console.log(new Intl.Collator("en", {numeric: 0}).resolvedOptions().numeric);
console.log(new Intl.Collator("en", {numeric: null}).resolvedOptions().numeric);
console.log(new Intl.Collator("en", {ignorePunctuation: 1}).resolvedOptions().ignorePunctuation);
console.log(new Intl.Collator("en", {ignorePunctuation: null}).resolvedOptions().ignorePunctuation);
console.log(new Intl.Collator("en", {collation: "PHONEBK"}).resolvedOptions().collation);
"#);
    assert_eq!(
        lines,
        vec!["true", "true", "false", "false", "true", "false", "default",]
    );
}

#[test]
fn option_read_order_and_validation_precedence_match_ecma402() {
    // node v26.13.1 getter-order oracle (ECMA-402 §10.1.1 + §9.2.8
    // ResolveOptions): usage, localeMatcher, collation, numeric, caseFirst,
    // sensitivity, ignorePunctuation. Validation happens at each option's read,
    // before later option getters run.
    let lines = run(r#"
var order = [];
var names = ["usage", "localeMatcher", "collation", "numeric", "caseFirst", "sensitivity", "ignorePunctuation"];
var options = {};
for (var i = 0; i < names.length; i++) {
  (function (name) {
    Object.defineProperty(options, name, {
      get: function () { order.push(name); return undefined; },
      enumerable: true,
      configurable: true
    });
  })(names[i]);
}
new Intl.Collator("en", options);
console.log(order.join(","));

var touched = false;
var badUsage = {};
Object.defineProperty(badUsage, "usage", {get: function () { return "bad"; }});
Object.defineProperty(badUsage, "localeMatcher", {get: function () { touched = true; return "lookup"; }});
var threw = false;
try { new Intl.Collator("en", badUsage); } catch (e) { threw = true; }
console.log(threw && !touched);

touched = false;
var badMatcher = {};
badMatcher.localeMatcher = "bad";
Object.defineProperty(badMatcher, "collation", {get: function () { touched = true; return "phonebk"; }});
threw = false;
try { new Intl.Collator("en", badMatcher); } catch (e) { threw = true; }
console.log(threw && !touched);

touched = false;
var badCollation = {};
badCollation.collation = "!!!";
Object.defineProperty(badCollation, "numeric", {get: function () { touched = true; return true; }});
threw = false;
try { new Intl.Collator("en", badCollation); } catch (e) { threw = true; }
console.log(threw && !touched);

touched = false;
var badCaseFirst = {};
badCaseFirst.caseFirst = "bad";
Object.defineProperty(badCaseFirst, "sensitivity", {get: function () { touched = true; return "base"; }});
threw = false;
try { new Intl.Collator("en", badCaseFirst); } catch (e) { threw = true; }
console.log(threw && !touched);

touched = false;
var badSensitivity = {};
badSensitivity.sensitivity = "bad";
Object.defineProperty(badSensitivity, "ignorePunctuation", {get: function () { touched = true; return true; }});
threw = false;
try { new Intl.Collator("en", badSensitivity); } catch (e) { threw = true; }
console.log(threw && !touched);
"#);
    assert_eq!(
        lines,
        vec![
            "usage,localeMatcher,collation,numeric,caseFirst,sensitivity,ignorePunctuation",
            "true",
            "true",
            "true",
            "true",
            "true",
        ]
    );
}
