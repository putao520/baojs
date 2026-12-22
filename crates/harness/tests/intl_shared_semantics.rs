//! JS-observable tests for the shared ECMA-402 Intl semantics delivered by
//! G2 (REQ-BAOJS-029): constructor/method length+name tables, accessor-bound
//! getters, `Object.prototype` descriptor shapes, `@@toStringTag`, shared
//! option coercion/`localeMatcher` validation, `supportedLocalesOf` filtering,
//! `getCanonicalLocales`/`CanonicalizeLocaleList`, and `Intl.Locale`
//! construction/accessors/info methods.
//!
//! @trace REQ-BAOJS-029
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

const CONSTRUCTORS: [&str; 9] = [
    "Locale",
    "Collator",
    "DateTimeFormat",
    "NumberFormat",
    "PluralRules",
    "ListFormat",
    "Segmenter",
    "DisplayNames",
    "RelativeTimeFormat",
];

const WITH_SUPPORTED: [&str; 8] = [
    "Collator",
    "DateTimeFormat",
    "NumberFormat",
    "PluralRules",
    "ListFormat",
    "Segmenter",
    "DisplayNames",
    "RelativeTimeFormat",
];

#[test]
fn constructor_and_method_length_name_tables_match_ecma402() {
    let constructors: Vec<String> = CONSTRUCTORS
        .iter()
        .map(|name| format!("[\"{name}\"]"))
        .collect();
    let with_supported: Vec<String> = WITH_SUPPORTED
        .iter()
        .map(|name| format!("[\"{name}\"]"))
        .collect();
    let source = format!(
        r#"
var lines = [];
var ctors = [{}];
for (var i = 0; i < ctors.length; i++) {{
  var name = ctors[i];
  var ctor = Intl[name];
  lines.push(name + ":" + ctor.name + ":" + ctor.length);
}}
lines.push("getCanonicalLocales:" + Intl.getCanonicalLocales.name + ":" + Intl.getCanonicalLocales.length);
var methods = [
  ["Locale", "toString", 0],
  ["Locale", "maximize", 0],
  ["Locale", "minimize", 0],
  ["Locale", "getCalendars", 0],
  ["Locale", "getCollations", 0],
  ["Locale", "getHourCycles", 0],
  ["Locale", "getNumberingSystems", 0],
  ["Locale", "getTimeZones", 0],
  ["Locale", "getTextInfo", 0],
  ["Locale", "getWeekInfo", 0],
  ["Collator", "resolvedOptions", 0],
  ["DateTimeFormat", "formatToParts", 1],
  ["DateTimeFormat", "formatRange", 2],
  ["DateTimeFormat", "resolvedOptions", 0],
  ["NumberFormat", "formatToParts", 1],
  ["NumberFormat", "resolvedOptions", 0],
  ["PluralRules", "select", 1],
  ["PluralRules", "selectRange", 2],
  ["PluralRules", "resolvedOptions", 0],
  ["ListFormat", "format", 1],
  ["ListFormat", "formatToParts", 1],
  ["ListFormat", "resolvedOptions", 0],
  ["Segmenter", "segment", 1],
  ["Segmenter", "resolvedOptions", 0],
  ["DisplayNames", "of", 1],
  ["DisplayNames", "resolvedOptions", 0],
  ["RelativeTimeFormat", "format", 2],
  ["RelativeTimeFormat", "formatToParts", 2],
  ["RelativeTimeFormat", "resolvedOptions", 0]
];
for (var i = 0; i < methods.length; i++) {{
  var item = methods[i];
  var fn = Intl[item[0]].prototype[item[1]];
  lines.push(item[0] + "." + item[1] + ":" + fn.name + ":" + fn.length + ":" + (fn.length === item[2]));
}}
var statics = [{}];
for (var i = 0; i < statics.length; i++) {{
  var ctor = Intl[statics[i]];
  var fn = ctor.supportedLocalesOf;
  lines.push(statics[i] + ".supportedLocalesOf:" + fn.name + ":" + fn.length);
}}
lines.push("Locale.supportedLocalesOf:" + typeof Intl.Locale.supportedLocalesOf);
console.log(lines.join("|"));
"#,
        constructors.join(", "),
        with_supported.join(", ")
    );
    let expected = concat!(
        "Locale:Locale:1|Collator:Collator:0|DateTimeFormat:DateTimeFormat:0|",
        "NumberFormat:NumberFormat:0|PluralRules:PluralRules:0|",
        "ListFormat:ListFormat:0|Segmenter:Segmenter:0|DisplayNames:DisplayNames:2|",
        "RelativeTimeFormat:RelativeTimeFormat:0|",
        "getCanonicalLocales:getCanonicalLocales:1|",
        "Locale.toString:toString:0:true|Locale.maximize:maximize:0:true|",
        "Locale.minimize:minimize:0:true|Locale.getCalendars:getCalendars:0:true|",
        "Locale.getCollations:getCollations:0:true|",
        "Locale.getHourCycles:getHourCycles:0:true|",
        "Locale.getNumberingSystems:getNumberingSystems:0:true|",
        "Locale.getTimeZones:getTimeZones:0:true|Locale.getTextInfo:getTextInfo:0:true|",
        "Locale.getWeekInfo:getWeekInfo:0:true|",
        "Collator.resolvedOptions:resolvedOptions:0:true|",
        "DateTimeFormat.formatToParts:formatToParts:1:true|",
        "DateTimeFormat.formatRange:formatRange:2:true|",
        "DateTimeFormat.resolvedOptions:resolvedOptions:0:true|",
        "NumberFormat.formatToParts:formatToParts:1:true|",
        "NumberFormat.resolvedOptions:resolvedOptions:0:true|",
        "PluralRules.select:select:1:true|PluralRules.selectRange:selectRange:2:true|",
        "PluralRules.resolvedOptions:resolvedOptions:0:true|",
        "ListFormat.format:format:1:true|ListFormat.formatToParts:formatToParts:1:true|",
        "ListFormat.resolvedOptions:resolvedOptions:0:true|",
        "Segmenter.segment:segment:1:true|Segmenter.resolvedOptions:resolvedOptions:0:true|",
        "DisplayNames.of:of:1:true|DisplayNames.resolvedOptions:resolvedOptions:0:true|",
        "RelativeTimeFormat.format:format:2:true|",
        "RelativeTimeFormat.formatToParts:formatToParts:2:true|",
        "RelativeTimeFormat.resolvedOptions:resolvedOptions:0:true|",
        "Collator.supportedLocalesOf:supportedLocalesOf:1|",
        "DateTimeFormat.supportedLocalesOf:supportedLocalesOf:1|",
        "NumberFormat.supportedLocalesOf:supportedLocalesOf:1|",
        "PluralRules.supportedLocalesOf:supportedLocalesOf:1|",
        "ListFormat.supportedLocalesOf:supportedLocalesOf:1|",
        "Segmenter.supportedLocalesOf:supportedLocalesOf:1|",
        "DisplayNames.supportedLocalesOf:supportedLocalesOf:1|",
        "RelativeTimeFormat.supportedLocalesOf:supportedLocalesOf:1|",
        "Locale.supportedLocalesOf:undefined"
    );
    assert_eq!(run(&source), vec![expected.to_owned()]);
}

#[test]
fn to_string_tags_and_prototype_descriptors_match_ecma402() {
    let source = r#"
var lines = [];
var d = Object.getOwnPropertyDescriptor(Intl, Symbol.toStringTag);
lines.push(d.value + ":" + d.writable + ":" + d.enumerable + ":" + d.configurable);
var ctors = ["Locale", "Collator", "DateTimeFormat", "NumberFormat", "PluralRules", "ListFormat", "Segmenter", "DisplayNames", "RelativeTimeFormat"];
for (var i = 0; i < ctors.length; i++) {
  var desc = Object.getOwnPropertyDescriptor(Intl[ctors[i]].prototype, Symbol.toStringTag);
  lines.push(ctors[i] + ":" + desc.value + ":" + desc.writable + ":" + desc.enumerable + ":" + desc.configurable);
}
var pd = Object.getOwnPropertyDescriptor(Intl.Collator, "prototype");
lines.push("prototype:" + pd.writable + ":" + pd.enumerable + ":" + pd.configurable + ":" + (pd.value === Intl.Collator.prototype));
var cd = Object.getOwnPropertyDescriptor(Intl.Collator.prototype, "constructor");
lines.push("constructor:" + (cd.value === Intl.Collator) + ":" + cd.writable + ":" + cd.enumerable + ":" + cd.configurable);
var cmp = Object.getOwnPropertyDescriptor(Intl.Collator.prototype, "compare");
lines.push("compare:" + typeof cmp.get + ":" + cmp.get.name + ":" + cmp.get.length + ":" + cmp.set + ":" + cmp.enumerable + ":" + cmp.configurable);
var fmt = Object.getOwnPropertyDescriptor(Intl.DateTimeFormat.prototype, "format");
lines.push("dtf-format:" + typeof fmt.get + ":" + fmt.get.name + ":" + fmt.get.length + ":" + fmt.set + ":" + fmt.enumerable + ":" + fmt.configurable);
var nfmt = Object.getOwnPropertyDescriptor(Intl.NumberFormat.prototype, "format");
lines.push("nf-format:" + typeof nfmt.get + ":" + nfmt.get.name + ":" + nfmt.get.length + ":" + nfmt.set + ":" + nfmt.enumerable + ":" + nfmt.configurable);
var names = ["baseName", "calendar", "caseFirst", "collation", "firstDayOfWeek", "hourCycle", "language", "numeric", "numberingSystem", "region", "script", "variants"];
var localeOk = true;
for (var i = 0; i < names.length; i++) {
  var gd = Object.getOwnPropertyDescriptor(Intl.Locale.prototype, names[i]);
  if (typeof gd.get != "function" ||
      gd.get.name !== "get " + names[i] ||
      gd.get.length !== 0 ||
      gd.set !== undefined ||
      gd.enumerable !== false ||
      gd.configurable !== true) {
    localeOk = false;
  }
}
lines.push("locale-getters:" + localeOk);
console.log(lines.join("|"));
"#;
    let expected = concat!(
        "Intl:false:false:true|",
        "Locale:Intl.Locale:false:false:true|",
        "Collator:Intl.Collator:false:false:true|",
        "DateTimeFormat:Intl.DateTimeFormat:false:false:true|",
        "NumberFormat:Intl.NumberFormat:false:false:true|",
        "PluralRules:Intl.PluralRules:false:false:true|",
        "ListFormat:Intl.ListFormat:false:false:true|",
        "Segmenter:Intl.Segmenter:false:false:true|",
        "DisplayNames:Intl.DisplayNames:false:false:true|",
        "RelativeTimeFormat:Intl.RelativeTimeFormat:false:false:true|",
        "prototype:false:false:false:true|",
        "constructor:true:true:false:true|",
        "compare:function:get compare:0:undefined:false:true|",
        "dtf-format:function:get format:0:undefined:false:true|",
        "nf-format:function:get format:0:undefined:false:true|",
        "locale-getters:true"
    );
    assert_eq!(run(source), vec![expected.to_owned()]);
}

#[test]
fn bound_accessors_are_cached_non_constructible_and_callable() {
    let lines = run(r#"
var c = new Intl.Collator("en");
var f = c.compare;
var out = [];
out.push(f === c.compare);
out.push(f.length);
out.push(f.name);
out.push(typeof f);
out.push(c.compare.call(c, "a", "b"));
out.push(f("b", "a"));
var nf = new Intl.NumberFormat("en");
var nff = nf.format;
out.push(nff === nf.format);
out.push(nff.length);
out.push(nff.name);
out.push(typeof nff(1234.5));
var dtf = new Intl.DateTimeFormat("en", {year: "numeric"});
var dff = dtf.format;
out.push(dff === dtf.format);
out.push(dff.length);
out.push(dff.name);
out.push(typeof dff(1626030000000));
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec!["true|2||function|-1|1|true|1||string|true|1||string"]
    );
}

#[test]
fn accessor_getters_reject_incompatible_receivers() {
    assert_eq!(fails("Intl.Collator.prototype.compare;"), ErrorKind::Type);
    assert_eq!(
        fails("Intl.DateTimeFormat.prototype.format;"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("Intl.NumberFormat.prototype.format;"),
        ErrorKind::Type
    );
    assert_eq!(fails("Intl.Locale.prototype.language;"), ErrorKind::Type);
    assert_eq!(
        fails("Object.getOwnPropertyDescriptor(Intl.Locale.prototype, 'numeric').get.call({});"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("var f = new Intl.Collator('en').compare; new f();"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("var f = new Intl.DateTimeFormat('en').format; new f();"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("var f = new Intl.NumberFormat('en').format; new f();"),
        ErrorKind::Type
    );
}

#[test]
fn primitive_options_coerce_through_to_object() {
    // ECMA-402 splits primitive `options` handling across two abstract ops:
    // Collator/DateTimeFormat/NumberFormat/PluralRules/RelativeTimeFormat use
    // CoerceOptionsToObject (§9.2.10: primitives wrap through ToObject), while
    // ListFormat/Segmenter use GetOptionsObject (§9.2.9: primitives throw
    // TypeError). Node v26.13.1 matches both groups; pinned test262
    // `ListFormat/constructor/constructor/options-getoptionsobject.js` and
    // `Segmenter/constructor/constructor/options-getoptionsobject.js` assert
    // TypeError for every primitive, and the same-wave
    // intl_misc_residual_g9d.rs `list_format_constructor_non_object_options_throw_type_error`
    // pins ListFormat. This test therefore keeps the ToObject group on the
    // success path and asserts TypeError for the GetOptionsObject pair.
    let lines = run(r#"
var coerce = ["Collator", "DateTimeFormat", "NumberFormat", "PluralRules", "RelativeTimeFormat"];
var out = [];
for (var i = 0; i < coerce.length; i++) {
  var name = coerce[i];
  var a = new Intl[name]("en", 5);
  var b = new Intl[name]("en", {localeMatcher: "lookup"});
  var c = new Intl[name]("en", {localeMatcher: "best fit"});
  out.push(name + ":" + typeof a + ":" + b.resolvedOptions().locale + ":" + c.resolvedOptions().locale);
}
var get = ["ListFormat", "Segmenter"];
for (var i = 0; i < get.length; i++) {
  var name = get[i];
  var threw = false;
  try {
    new Intl[name]("en", 5);
  } catch (error) {
    threw = error instanceof TypeError;
  }
  out.push(name + ":" + (threw ? "typeerror" : "accepted"));
}
var primitives = [7, true, "x", Symbol("s"), BigInt(9)];
var ok = true;
for (var i = 0; i < primitives.length; i++) {
  try {
    var collator = new Intl.Collator("en", primitives[i]);
    if (collator.resolvedOptions().locale !== "en") {
      ok = false;
    }
  } catch (error) {
    ok = false;
  }
}
out.push("primitives:" + ok);
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![concat!(
            "Collator:object:en:en|DateTimeFormat:object:en:en|",
            "NumberFormat:object:en:en|PluralRules:object:en:en|",
            "RelativeTimeFormat:object:en:en|",
            "ListFormat:typeerror|Segmenter:typeerror|primitives:true"
        )]
    );
}

#[test]
fn null_options_and_invalid_locale_matcher_are_typed_errors() {
    for name in WITH_SUPPORTED {
        let null_source = format!("new Intl.{name}(\"en\", null);");
        assert_eq!(fails(&null_source), ErrorKind::Type, "{name} null options");
        let matcher_source = if name == "DisplayNames" {
            "new Intl.DisplayNames(\"en\", {localeMatcher: \"invalid\", type: \"language\"});"
                .to_owned()
        } else {
            format!("new Intl.{name}(\"en\", {{localeMatcher: \"invalid\"}});")
        };
        assert_eq!(
            fails(&matcher_source),
            ErrorKind::Range,
            "{name} invalid localeMatcher"
        );
    }
    assert_eq!(
        fails("new Intl.DisplayNames(\"en\", 5);"),
        ErrorKind::Type,
        "primitive options still require type"
    );
}

#[test]
fn option_locale_matcher_getter_exceptions_propagate() {
    let source = format!(
        r#"
function Marker() {{}}
var ctors = [{}];
var out = [];
for (var i = 0; i < ctors.length; i++) {{
  var name = ctors[i];
  var marker = new Marker();
  var options = (name === "DisplayNames") ? {{type: "language"}} : {{}};
  Object.defineProperty(options, "localeMatcher", {{
    get: function() {{ throw marker; }},
    enumerable: true
  }});
  var caught = false;
  try {{
    new Intl[name]("en", options);
  }} catch (error) {{
    caught = (error === marker);
  }}
  out.push(name + ":" + caught);
}}
console.log(out.join("|"));
"#,
        WITH_SUPPORTED
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let expected = WITH_SUPPORTED
        .iter()
        .map(|name| format!("{name}:true"))
        .collect::<Vec<_>>()
        .join("|");
    assert_eq!(run(&source), vec![expected]);
}

#[test]
fn supported_locales_of_filters_and_validates_options() {
    let source = format!(
        r#"
var ctors = [{}];
var out = [];
for (var i = 0; i < ctors.length; i++) {{
  var name = ctors[i];
  var found = Intl[name].supportedLocalesOf(["en-US", "zxx", "und"]);
  out.push(name + ":" + found.length + ":" + found.join(","));
}}
var single = Intl.Collator.supportedLocalesOf("EN-us");
out.push("single:" + single.length + ":" + single.join(","));
var marker = {{}};
var options = {{}};
Object.defineProperty(options, "localeMatcher", {{
  get: function() {{ throw marker; }},
  enumerable: true
}});
var caught = false;
try {{
  Intl.Collator.supportedLocalesOf(["en"], options);
}} catch (error) {{
  caught = (error === marker);
}}
out.push("getter:" + caught);
console.log(out.join("|"));
"#,
        WITH_SUPPORTED
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let expected = format!(
        "{}|single:1:en-US|getter:true",
        WITH_SUPPORTED
            .iter()
            .map(|name| format!("{name}:1:en-US"))
            .collect::<Vec<_>>()
            .join("|")
    );
    assert_eq!(run(&source), vec![expected]);

    assert_eq!(
        fails("Intl.Collator.supportedLocalesOf([\"en\"], null);"),
        ErrorKind::Type
    );
    assert_eq!(
        fails("Intl.Collator.supportedLocalesOf([\"en\"], {localeMatcher: \"nope\"});"),
        ErrorKind::Range
    );
    assert_eq!(
        fails("Intl.Collator.supportedLocalesOf([1]);"),
        ErrorKind::Type
    );
}

#[test]
fn canonicalize_locale_list_object_length_and_traps() {
    let lines = run(r#"
var out = [];
out.push(Intl.getCanonicalLocales().length);
out.push(Intl.getCanonicalLocales(undefined).length);
out.push(Intl.getCanonicalLocales("EN-us").join(","));
out.push(Intl.getCanonicalLocales(["en-us", "EN-US", "sh", "de-DE"]).join(","));
out.push(Intl.getCanonicalLocales(5).length);
out.push(Intl.getCanonicalLocales({length: 1.9, 0: "fr"}).join(","));
out.push(Intl.getCanonicalLocales({length: -1, 0: "fr"}).length);
var sparse = [];
sparse.length = 2;
sparse[0] = "en";
out.push(Intl.getCanonicalLocales(sparse).join(","));
var stringable = {toString: function() { return "FR"; }};
out.push(Intl.getCanonicalLocales([stringable]).join(","));
var locale = new Intl.Locale("en-US");
out.push(Intl.getCanonicalLocales([locale]).join(","));
var seenHas = [];
var seenGet = [];
var proxy = new Proxy({length: 2, 0: "en-us"}, {
  has: function(target, key) {
    seenHas.push(key);
    return key in target;
  },
  get: function(target, key) {
    seenGet.push(key);
    return target[key];
  }
});
out.push(Intl.getCanonicalLocales(proxy).join(","));
out.push(seenHas.join(","));
out.push(seenGet.join(","));
var marker = {};
var throwingProxy = new Proxy({length: 1, 0: "en"}, {
  get: function() { throw marker; }
});
var caught = false;
try {
  Intl.getCanonicalLocales(throwingProxy);
} catch (error) {
  caught = (error === marker);
}
out.push("trap-throw:" + caught);
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![concat!(
            "0|0|en-US|en-US,sr-Latn,de-DE|0|fr|0|en|fr|en-US|",
            "en-US|0,1|length,0|trap-throw:true"
        )]
    );

    assert_eq!(fails("Intl.getCanonicalLocales(null);"), ErrorKind::Type);
    assert_eq!(fails("Intl.getCanonicalLocales([1]);"), ErrorKind::Type);
    assert_eq!(
        fails("Intl.getCanonicalLocales([\"not_a_tag\"]);"),
        ErrorKind::Range
    );
}

#[test]
fn locale_accessor_getters_and_option_overrides_match_ecma402() {
    let lines = run(r#"
var langtag = "de-latn-de-fonipa-1996-u-ca-gregory-co-phonebk-hc-h23-kf-true-kn-false-nu-latn";
var loc = new Intl.Locale(langtag);
var out = [];
out.push(loc.toString());
out.push(loc.baseName);
out.push(loc.language);
out.push(loc.script);
out.push(loc.region);
out.push(loc.variants);
out.push(loc.calendar);
out.push(loc.collation);
out.push(loc.hourCycle);
out.push(loc.caseFirst);
out.push(loc.numeric);
out.push(loc.numberingSystem);
out.push(loc.firstDayOfWeek === undefined);
out.push(Object.getOwnPropertyDescriptor(loc, "language") === undefined);
out.push(Object.getOwnPropertyDescriptor(loc, "numeric") === undefined);
var replaced = new Intl.Locale(langtag, {
  language: "ja",
  script: "jpan",
  region: "jp",
  variants: "Hepburn",
  calendar: "japanese",
  collation: "search",
  hourCycle: "h24",
  caseFirst: "false",
  numeric: "true",
  numberingSystem: "jpanfin"
});
out.push(replaced.toString());
out.push(replaced.baseName);
out.push(replaced.language + "," + replaced.script + "," + replaced.region + "," + replaced.variants);
out.push(replaced.calendar + "," + replaced.collation + "," + replaced.hourCycle);
out.push(replaced.caseFirst + "," + replaced.numeric + "," + replaced.numberingSystem);
var partial = new Intl.Locale(langtag, {
  language: "fr",
  region: "ca",
  collation: "standard",
  hourCycle: "h11"
});
out.push(partial.toString());
out.push(partial.baseName);
out.push(partial.language + "," + partial.script + "," + partial.region + "," + partial.variants);
out.push(partial.caseFirst + "," + partial.numeric);
var und = new Intl.Locale("und");
out.push(und.toString() + "," + und.language + "," + (und.script === undefined) + "," + (und.region === undefined) + "," + (und.variants === undefined));
var emoji = new Intl.Locale("und-US-u-co-emoji");
out.push(emoji.toString() + "," + emoji.baseName + "," + emoji.collation);
var fromLocale = new Intl.Locale(new Intl.Locale("de-DE"), {region: "US"});
out.push(fromLocale.toString());
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![concat!(
            "de-Latn-DE-1996-fonipa-u-ca-gregory-co-phonebk-hc-h23-kf-kn-false-nu-latn|",
            "de-Latn-DE-1996-fonipa|de|Latn|DE|1996-fonipa|gregory|phonebk|h23||false|latn|",
            "true|true|true|",
            "ja-Jpan-JP-hepburn-u-ca-japanese-co-search-hc-h24-kf-false-kn-nu-jpanfin|",
            "ja-Jpan-JP-hepburn|ja,Jpan,JP,hepburn|japanese,search,h24|false,true,jpanfin|",
            "fr-Latn-CA-1996-fonipa-u-ca-gregory-co-standard-hc-h11-kf-kn-false-nu-latn|",
            "fr-Latn-CA-1996-fonipa|fr,Latn,CA,1996-fonipa|,false|",
            "und,und,true,true,true|und-US-u-co-emoji,und-US,emoji|de-US"
        )]
    );
}

#[test]
fn locale_constructor_first_day_of_week_and_aliases() {
    let lines = run(r#"
var out = [];
var cases = [
  ["mon", "en-u-fw-mon"],
  ["7", "en-u-fw-sun"],
  ["0", "en-u-fw-sun"],
  [0, "en-u-fw-sun"],
  [1, "en-u-fw-mon"],
  [100, "en-u-fw-100"],
  [true, "en-u-fw"],
  [false, "en-u-fw-false"],
  [NaN, "en-u-fw-nan"],
  [Infinity, "en-u-fw-infinity"],
  ["YUNG-FONG", "en-u-fw-yung-fong"],
  ["frank-yung-fong-tang", "en-u-fw-frank-yung-fong-tang"]
];
var ok = true;
for (var i = 0; i < cases.length; i++) {
  var options = {firstDayOfWeek: cases[i][0]};
  var actual = new Intl.Locale("en", options).toString();
  if (actual !== cases[i][1]) {
    out.push("bad:" + i + ":" + actual);
    ok = false;
  }
}
out.push("firstDay:" + ok);
out.push(new Intl.Locale("en-u-fw-WED", {firstDayOfWeek: "mon"}).toString());
out.push(new Intl.Locale("und-Armn-SU", {language: "ru"}).toString());
out.push(new Intl.Locale("en-GB-oxendict", {region: "US", calendar: "gregory"}).toString());
out.push(new Intl.Locale("en-u-ca-islamicc").calendar);
out.push(new Intl.Locale("en", {calendar: "islamicc"}).calendar);
out.push(new Intl.Locale("en-u-ca-ethiopic-amete-alem").calendar);
out.push(new Intl.Locale("en", {calendar: "ethiopic-amete-alem"}).calendar);
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![concat!(
            "firstDay:true|en-u-fw-mon|ru-Armn-AM|en-US-oxendict-u-ca-gregory|",
            "islamic-civil|islamic-civil|ethioaa|ethioaa"
        )]
    );

    for expression in [
        "new Intl.Locale(\"en\", {firstDayOfWeek: \"\"});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: \"mo\"});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: \"longerThan8Chars\"});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: \"abc?\"});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: 8});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: -1});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: 0.5});",
        "new Intl.Locale(\"en\", {firstDayOfWeek: -Infinity});",
        "new Intl.Locale(\"en\", {calendar: \"a\"});",
        "new Intl.Locale(\"en\", {numberingSystem: \"a\"});",
        "new Intl.Locale(\"en\", {collation: \"a\"});",
        "new Intl.Locale(\"no-bok\");",
    ] {
        assert_eq!(fails(expression), ErrorKind::Range, "{expression}");
    }
}

#[test]
fn locale_constructor_getter_order_and_throwing_getters() {
    let lines = run(r#"
var order = [];
function handleGet(name, value) {
  order.push("get " + name);
  return {
    toString: function() {
      order.push("toString " + name);
      return value;
    }
  };
}
function defineOption(options, name, value) {
  Object.defineProperty(options, name, {
    get: function() {
      if (name === "numeric") {
        order.push("get numeric");
        return false;
      }
      return handleGet(name, value);
    },
    enumerable: true
  });
}
var options = {};
defineOption(options, "language", "de");
defineOption(options, "script", "Latn");
defineOption(options, "region", "DE");
defineOption(options, "variants", "fonipa-1996");
defineOption(options, "calendar", "gregory");
defineOption(options, "collation", "zhuyin");
defineOption(options, "firstDayOfWeek", "wed");
defineOption(options, "hourCycle", "h24");
defineOption(options, "caseFirst", "upper");
defineOption(options, "numeric", false);
defineOption(options, "numberingSystem", "latn");
var loc = new Intl.Locale(
  {toString: function() { order.push("tag toString"); return "en"; }},
  options
);
console.log(order.join("|"));
console.log(loc.toString());

function Marker() {}
var names = ["language", "script", "region", "variants", "calendar", "collation", "firstDayOfWeek", "hourCycle", "caseFirst", "numeric", "numberingSystem"];
var caught = 0;
for (var i = 0; i < names.length; i++) {
  var marker = new Marker();
  var options = {};
  Object.defineProperty(options, names[i], {
    get: (function(current) {
      return function() { throw current; };
    })(marker),
    enumerable: true
  });
  try {
    new Intl.Locale("en", options);
  } catch (error) {
    if (error === marker) {
      caught = caught + 1;
    }
  }
}
console.log(caught);
"#);
    assert_eq!(
        lines,
        vec![
            concat!(
                "tag toString|get language|toString language|get script|toString script|",
                "get region|toString region|get variants|toString variants|get calendar|",
                "toString calendar|get collation|toString collation|get firstDayOfWeek|",
                "toString firstDayOfWeek|get hourCycle|toString hourCycle|get caseFirst|",
                "toString caseFirst|get numeric|get numberingSystem|toString numberingSystem"
            ),
            "de-Latn-DE-1996-fonipa-u-ca-gregory-co-zhuyin-fw-wed-hc-h24-kf-upper-kn-false-nu-latn",
            "11",
        ]
    );
}

#[test]
fn locale_constructor_new_target_prototype_and_no_new() {
    // Oracle: Node v26.13.1 confirms `Reflect.construct(Intl.Locale, ["en"], Sub)`
    // returns an instance whose [[Prototype]] is `Sub.prototype`, and that
    // `constructed.language` is "en" when `Sub.prototype` inherits from
    // `Intl.Locale.prototype` (without that inheritance the getter is not in
    // the prototype chain and the property is undefined).
    let lines = run(r#"
var out = [];
function Sub() {}
Sub.prototype = Object.create(Intl.Locale.prototype);
Sub.prototype.custom = true;
var proto = Sub.prototype;
var constructed = Reflect.construct(Intl.Locale, ["en"], Sub);
out.push(Object.getPrototypeOf(constructed) === proto);
out.push(constructed.language);
function BadProto() {}
BadProto.prototype = 5;
var fallback = Reflect.construct(Intl.Locale, ["en"], BadProto);
out.push(Object.getPrototypeOf(fallback) === Intl.Locale.prototype);
out.push(fallback.toString());
console.log(out.join("|"));
"#);
    assert_eq!(lines, vec!["true|en|true|en"]);

    assert_eq!(fails("Intl.Locale(\"en\");"), ErrorKind::Type);
}

#[test]
fn locale_info_methods_return_icu4x_data_and_honor_explicit_slots() {
    let lines = run(r#"
function has(list, value) {
  for (var i = 0; i < list.length; i++) {
    if (list[i] === value) {
      return true;
    }
  }
  return false;
}
var out = [];
var enUS = new Intl.Locale("en-US");
var deDE = new Intl.Locale("de-DE");
var arEG = new Intl.Locale("ar-EG");
out.push(enUS.getCalendars().join(","));
out.push(deDE.getCalendars().join(","));
out.push(new Intl.Locale("en-US", {calendar: "buddhist"}).getCalendars().join(","));
out.push(enUS.getCollations().join(","));
out.push(deDE.getCollations().join(","));
out.push(arEG.getCollations().join(","));
out.push(new Intl.Locale("en-US", {collation: "emoji"}).getCollations().join(","));
out.push(enUS.getHourCycles().join(","));
out.push(deDE.getHourCycles().join(","));
out.push(new Intl.Locale("en-US", {hourCycle: "h24"}).getHourCycles().join(","));
out.push(enUS.getNumberingSystems().join(","));
out.push(arEG.getNumberingSystems().join(","));
out.push(new Intl.Locale("en-US", {numberingSystem: "latn"}).getNumberingSystems().join(","));
out.push(new Intl.Locale("en").getTimeZones() === undefined);
var zones = enUS.getTimeZones();
out.push(has(zones, "America/New_York"));
out.push(has(deDE.getTimeZones(), "Europe/Berlin"));
out.push(enUS.getTextInfo().direction);
out.push(arEG.getTextInfo().direction);
out.push(enUS.getWeekInfo().firstDay + ":" + enUS.getWeekInfo().weekend.join(","));
out.push(deDE.getWeekInfo().firstDay + ":" + deDE.getWeekInfo().weekend.join(","));
out.push(arEG.getWeekInfo().firstDay + ":" + arEG.getWeekInfo().weekend.join(","));
console.log(out.join("|"));
"#);
    assert_eq!(
        lines,
        vec![concat!(
            "gregory|gregory|buddhist|emoji,eor|emoji,eor,phonebk|compat,emoji,eor|",
            "emoji|h12|h23|h24|latn|arab|latn|true|true|true|ltr|rtl|",
            "7:6,7|1:6,7|6:5,6"
        )]
    );
}
