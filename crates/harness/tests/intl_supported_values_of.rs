//! JS-observable tests for ECMA-402 `Intl.supportedValuesOf` (REQ-BAOJS-035).
//!
//! Runs real scripts through `execute_with_host` and asserts the JS-observable
//! contract: property descriptors, six key arrays, sorted/unique values,
//! canonicalization, data consistency and key coercion / error kinds.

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
fn supported_values_of_property_descriptors_match_ecma402() {
    let lines = run("var out = [];\n\
         out.push(typeof Intl.supportedValuesOf);\n\
         out.push(Intl.supportedValuesOf.name);\n\
         out.push(Intl.supportedValuesOf.length);\n\
         out.push(Object.getOwnPropertyDescriptor(Intl.supportedValuesOf, 'prototype') === undefined);\n\
         out.push(Object.getPrototypeOf(Intl.supportedValuesOf) === Function.prototype);\n\
         out.push(Object.isExtensible(Intl.supportedValuesOf));\n\
         var pd = Object.getOwnPropertyDescriptor(Intl, 'supportedValuesOf');\n\
         out.push(pd.writable + ':' + pd.enumerable + ':' + pd.configurable);\n\
         var ld = Object.getOwnPropertyDescriptor(Intl.supportedValuesOf, 'length');\n\
         out.push(ld.value + ':' + ld.writable + ':' + ld.enumerable + ':' + ld.configurable);\n\
         var nd = Object.getOwnPropertyDescriptor(Intl.supportedValuesOf, 'name');\n\
         out.push(nd.value + ':' + nd.writable + ':' + nd.enumerable + ':' + nd.configurable);\n\
         console.log(out.join('|'));\n");
    assert_eq!(
        lines,
        vec![
            "function|supportedValuesOf|1|true|true|true|true:false:true|1:false:false:true|supportedValuesOf:false:false:true"
        ]
    );
    assert_eq!(
        fails("new Intl.supportedValuesOf('calendar');"),
        ErrorKind::Type
    );
}

#[test]
fn supported_values_of_six_keys_return_sorted_unique_arrays() {
    let lines = run(
        "var keys = ['calendar', 'collation', 'currency', 'numberingSystem', 'timeZone', 'unit'];\n\
         var out = [];\n\
         for (var i = 0; i < keys.length; i++) {\n\
           var key = keys[i];\n\
           var a = Intl.supportedValuesOf(key);\n\
           var b = Intl.supportedValuesOf(key);\n\
           var sorted = true;\n\
           var unique = true;\n\
           var stringsOnly = true;\n\
           for (var j = 0; j < a.length; j++) {\n\
             if (typeof a[j] !== 'string') stringsOnly = false;\n\
             if (j > 0) {\n\
               if (a[j - 1] > a[j]) sorted = false;\n\
               if (a[j - 1] === a[j]) unique = false;\n\
             }\n\
           }\n\
           out.push(key + ':' + Array.isArray(a) + ':' + (a.length > 0) + ':' + sorted + ':' + unique + ':' + stringsOnly + ':' + (a !== b) + ':' + (Object.getPrototypeOf(a) === Array.prototype) + ':' + (a[0] !== undefined));\n\
         }\n\
         console.log(out.join('|'));\n",
    );
    assert_eq!(lines.len(), 1);
    let entries: Vec<&str> = lines[0].split('|').collect();
    let keys = [
        "calendar",
        "collation",
        "currency",
        "numberingSystem",
        "timeZone",
        "unit",
    ];
    assert_eq!(entries.len(), keys.len());
    for (entry, key) in entries.iter().zip(keys) {
        assert_eq!(
            *entry,
            format!("{key}:true:true:true:true:true:true:true:true"),
            "key {key} shape"
        );
    }
}

#[test]
fn supported_values_of_membership_canonicalization_and_constructor_consistency() {
    let lines = run("function includes(list, value) {\n\
           for (var i = 0; i < list.length; i++) {\n\
             if (list[i] === value) return true;\n\
           }\n\
           return false;\n\
         }\n\
         var out = [];\n\
         var calendars = Intl.supportedValuesOf('calendar');\n\
         out.push(includes(calendars, 'gregory'));\n\
         out.push(includes(calendars, 'buddhist'));\n\
         out.push(includes(calendars, 'islamic-civil'));\n\
         out.push(includes(calendars, 'islamicc'));\n\
         out.push(includes(calendars, 'ethiopic-amete-alem'));\n\
         var calOk = true;\n\
         for (var i = 0; i < calendars.length; i++) {\n\
           if (new Intl.Locale('und', {calendar: calendars[i]}).calendar !== calendars[i]) calOk = false;\n\
         }\n\
         out.push('calCanonical:' + calOk);\n\
         var collations = Intl.supportedValuesOf('collation');\n\
         out.push(includes(collations, 'phonebk'));\n\
         out.push(includes(collations, 'trad'));\n\
         out.push(includes(collations, 'pinyin'));\n\
         out.push(includes(collations, 'searchjl'));\n\
         out.push(includes(collations, 'emoji'));\n\
         out.push(includes(collations, 'eor'));\n\
         out.push(includes(collations, 'standard'));\n\
         out.push(includes(collations, 'search'));\n\
         out.push(includes(collations, 'ducet'));\n\
         var colOk = true;\n\
         for (var i = 0; i < collations.length; i++) {\n\
           if (new Intl.Locale('und', {collation: collations[i]}).collation !== collations[i]) colOk = false;\n\
         }\n\
         out.push('colCanonical:' + colOk);\n\
         var currencies = Intl.supportedValuesOf('currency');\n\
         out.push(includes(currencies, 'USD'));\n\
         out.push(includes(currencies, 'EUR'));\n\
         out.push(includes(currencies, 'JPY'));\n\
         out.push(includes(currencies, 'XYZ'));\n\
         var curOk = true;\n\
         for (var i = 0; i < currencies.length; i++) {\n\
           if (!/^[A-Z]{3}$/.test(currencies[i])) curOk = false;\n\
         }\n\
         out.push('curFormat:' + curOk);\n\
         var ns = Intl.supportedValuesOf('numberingSystem');\n\
         out.push(includes(ns, 'latn'));\n\
         out.push(includes(ns, 'thai'));\n\
         out.push(includes(ns, 'arab'));\n\
         out.push(includes(ns, 'hanidec'));\n\
         var nsOk = true;\n\
         for (var i = 0; i < ns.length; i++) {\n\
           if (new Intl.Locale('und', {numberingSystem: ns[i]}).numberingSystem !== ns[i]) nsOk = false;\n\
         }\n\
         out.push('nsCanonical:' + nsOk);\n\
         var tz = Intl.supportedValuesOf('timeZone');\n\
         out.push(includes(tz, 'UTC'));\n\
         out.push(includes(tz, 'Etc/GMT+1'));\n\
         out.push(includes(tz, 'Etc/GMT-14'));\n\
         out.push(includes(tz, 'America/Los_Angeles'));\n\
         out.push(includes(tz, 'Asia/Kolkata'));\n\
         out.push(includes(tz, 'Etc/UTC'));\n\
         out.push(includes(tz, 'GMT'));\n\
         out.push(includes(tz, 'US/Pacific'));\n\
         out.push(new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).resolvedOptions().timeZone);\n\
         out.push(new Intl.DateTimeFormat('en', {timeZone: 'Etc/GMT+1'}).resolvedOptions().timeZone);\n\
         out.push(new Intl.DateTimeFormat('en', {timeZone: 'Etc/GMT'}).resolvedOptions().timeZone);\n\
         out.push(new Intl.DateTimeFormat('en', {timeZone: 'asia/tokyo'}).resolvedOptions().timeZone);\n\
         var units = Intl.supportedValuesOf('unit');\n\
         out.push(includes(units, 'meter'));\n\
         out.push(includes(units, 'foot'));\n\
         out.push(includes(units, 'year'));\n\
         out.push(includes(units, 'mile-scandinavian'));\n\
         out.push(includes(units, 'percent'));\n\
         out.push(includes(units, 'kilometer-per-hour'));\n\
         out.push(includes(units, 'square-meter'));\n\
         var unitOk = true;\n\
         for (var i = 0; i < units.length; i++) {\n\
           if (new Intl.NumberFormat('en', {style: 'unit', unit: units[i]}).resolvedOptions().unit !== units[i]) unitOk = false;\n\
         }\n\
         out.push('unitAccepted:' + unitOk);\n\
         console.log(out.join('|'));\n");
    assert_eq!(
        lines,
        vec![concat!(
            "true|true|true|false|false|calCanonical:true|",
            "true|true|true|true|true|true|false|false|false|colCanonical:true|",
            "true|true|true|false|curFormat:true|",
            "true|true|true|true|nsCanonical:true|",
            "true|true|true|true|true|false|false|false|UTC|Etc/GMT+1|UTC|Asia/Tokyo|",
            "true|true|true|true|true|false|false|unitAccepted:true"
        )]
    );
}

#[test]
fn supported_values_of_coerces_key_to_string_and_rejects_invalid_keys() {
    let lines = run("var cal = Intl.supportedValuesOf('calendar');\n\
         var boxed = Intl.supportedValuesOf(new String('calendar'));\n\
         var custom = Intl.supportedValuesOf({toString: function() { return 'calendar'; }});\n\
         console.log(boxed.length === cal.length && boxed[0] === cal[0]);\n\
         console.log(custom.length === cal.length && custom[0] === cal[0]);\n");
    assert_eq!(lines, vec!["true", "true"]);

    for expression in [
        "Intl.supportedValuesOf();",
        "Intl.supportedValuesOf(undefined);",
        "Intl.supportedValuesOf(null);",
        "Intl.supportedValuesOf(false);",
        "Intl.supportedValuesOf(true);",
        "Intl.supportedValuesOf(NaN);",
        "Intl.supportedValuesOf(0);",
        "Intl.supportedValuesOf(BigInt(123));",
        "Intl.supportedValuesOf({});",
        "Intl.supportedValuesOf([]);",
        "Intl.supportedValuesOf('');",
        "Intl.supportedValuesOf('calendar ');",
        "Intl.supportedValuesOf('Calendar');",
        "Intl.supportedValuesOf('calendars');",
        "Intl.supportedValuesOf('numberingsystem');",
        "Intl.supportedValuesOf('timezone');",
        "Intl.supportedValuesOf('hourCycle');",
        "Intl.supportedValuesOf('locale');",
    ] {
        assert_eq!(fails(expression), ErrorKind::Range, "{expression}");
    }
    assert_eq!(
        fails("Intl.supportedValuesOf(Symbol('x'));"),
        ErrorKind::Type
    );
}
