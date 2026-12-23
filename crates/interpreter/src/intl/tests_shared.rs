//! Unit tests for the G2 shared Intl machinery: option coercion,
//! `CanonicalizeLocaleList`, `ResolveLocale`, `FilterLocales` and the
//! `Intl.Locale` record / info data paths.
//!
//! @trace REQ-BAOJS-029
use std::rc::Rc;

use num_bigint::BigInt;

use super::error::IntlError;
use super::js_locale::{
    canonicalize_locale_list, locale_calendar, locale_collation, locale_first_day_of_week,
    locale_hour_cycle, locale_language, locale_numeric, locale_region, locale_script,
    locale_to_string, locale_variants, read_locale_options, register_locale,
};
use super::js_support::{
    coerce_options, get_option_string_enum, has_property_trap_aware, option_boolean,
    option_property, option_string, read_locale_matcher, set_instance_slot, to_length,
};
use super::locale::{
    CaseFirstOption, HourCycleOption, LocaleMatcher, LocaleOptions, calendars_of_locale,
    canonicalize_locale_in_place, collations_of_locale, filter_locales, hour_cycles_of_locale,
    locale_from, locale_record_from, numbering_systems_of_locale, parse_locale, resolve_locale,
    text_direction_of_locale, time_zones_of_locale, week_info_of_locale, weekday_to_uvalue,
    weekday_uvalue_to_number,
};
use crate::error::JsError;
use crate::gc;
use crate::object::{JsObject, ObjectRef, PropertyKey};
use crate::string::JsString;
use crate::value::{JsSymbol, Value};
use crate::vm::Vm;

fn new_vm() -> Vm {
    Vm::new(crate::compile("0").expect("test program compiles"))
}

fn new_object(vm: &Vm) -> ObjectRef {
    let object = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    gc::register_object(&object);
    object
}

fn set_value(object: &ObjectRef, key: &str, value: Value) {
    object
        .borrow_mut()
        .set(PropertyKey::from_str(key), value)
        .expect("ordinary property set succeeds");
}

fn set_string(object: &ObjectRef, key: &str, value: &str) {
    set_value(object, key, Value::String(JsString::from_str(value)));
}

fn set_number(object: &ObjectRef, key: &str, value: f64) {
    set_value(object, key, Value::Number(value));
}

fn throwing_getter(
    _vm: &mut Vm,
    _this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Err(JsError::type_error("getter exploded"))
}

fn string_value(value: Value) -> String {
    match value {
        Value::String(text) => text.to_lossy_string(),
        other => panic!("expected string value, got {other:?}"),
    }
}

#[test]
fn coerce_options_matches_to_object() {
    let mut vm = new_vm();

    let missing = coerce_options(&mut vm, None).expect("absent options coerce");
    let Value::Object(missing) = missing else {
        panic!("absent options must produce a null-prototype object");
    };
    assert!(missing.borrow().prototype.is_none());

    let undefined = coerce_options(&mut vm, Some(&Value::Undefined)).expect("undefined options");
    let Value::Object(undefined) = undefined else {
        panic!("undefined options must produce an object");
    };
    assert!(undefined.borrow().prototype.is_none());

    let null_error = coerce_options(&mut vm, Some(&Value::Null)).expect_err("null rejected");
    assert_eq!(null_error.kind, crate::RuntimeErrorKind::TypeError);

    let object = new_object(&vm);
    let preserved = coerce_options(&mut vm, Some(&Value::Object(object.clone()))).unwrap();
    let Value::Object(preserved) = preserved else {
        panic!("object options must pass through");
    };
    assert!(Rc::ptr_eq(&object, &preserved));

    let primitives = [
        Value::Number(7.0),
        Value::Boolean(true),
        Value::String(JsString::from_str("ignored")),
        Value::Symbol(JsSymbol::new(Some(JsString::from_str("s")))),
        Value::BigInt(Rc::new(BigInt::from(9))),
    ];
    for primitive in &primitives {
        let coerced = coerce_options(&mut vm, Some(primitive)).expect("primitive boxes");
        assert!(matches!(coerced, Value::Object(_)));
        assert!(
            option_property(&mut vm, Some(primitive), "localeMatcher")
                .unwrap()
                .is_none()
        );
        assert!(
            option_string(&mut vm, Some(primitive), "calendar")
                .unwrap()
                .is_none()
        );
        assert!(
            option_boolean(&mut vm, Some(primitive), "numeric")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            read_locale_matcher(&mut vm, Some(primitive)).unwrap(),
            LocaleMatcher::BestFit
        );
    }
}

#[test]
fn to_length_clamps_and_rejects_symbols() {
    let mut vm = new_vm();
    assert_eq!(to_length(&mut vm, &Value::Undefined).unwrap(), 0);
    assert_eq!(to_length(&mut vm, &Value::Number(3.9)).unwrap(), 3);
    assert_eq!(to_length(&mut vm, &Value::Number(-4.0)).unwrap(), 0);
    assert_eq!(to_length(&mut vm, &Value::Number(f64::NAN)).unwrap(), 0);
    assert_eq!(
        to_length(&mut vm, &Value::Number(1e20)).unwrap(),
        9_007_199_254_740_991
    );
    assert_eq!(
        to_length(&mut vm, &Value::String(JsString::from_str("4"))).unwrap(),
        4
    );
    let error = to_length(&mut vm, &Value::Symbol(JsSymbol::new(None))).unwrap_err();
    assert_eq!(error.kind, crate::RuntimeErrorKind::TypeError);
}

#[test]
fn option_enum_and_locale_matcher_validate_values() {
    let mut vm = new_vm();

    let lookup = new_object(&vm);
    set_string(&lookup, "localeMatcher", "lookup");
    assert_eq!(
        read_locale_matcher(&mut vm, Some(&Value::Object(lookup))).unwrap(),
        LocaleMatcher::Lookup
    );

    let best_fit = new_object(&vm);
    set_string(&best_fit, "localeMatcher", "best fit");
    assert_eq!(
        read_locale_matcher(&mut vm, Some(&Value::Object(best_fit))).unwrap(),
        LocaleMatcher::BestFit
    );

    let invalid = new_object(&vm);
    set_string(&invalid, "localeMatcher", "invalid");
    let error = read_locale_matcher(&mut vm, Some(&Value::Object(invalid))).unwrap_err();
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    let allowed = new_object(&vm);
    set_string(&allowed, "kind", "b");
    assert_eq!(
        get_option_string_enum(&mut vm, Some(&Value::Object(allowed)), "kind", &["a", "b"])
            .unwrap(),
        Some("b".to_owned())
    );

    let disallowed = new_object(&vm);
    set_string(&disallowed, "kind", "c");
    let error = get_option_string_enum(
        &mut vm,
        Some(&Value::Object(disallowed)),
        "kind",
        &["a", "b"],
    )
    .unwrap_err();
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    assert_eq!(
        get_option_string_enum(&mut vm, None, "kind", &["a", "b"]).unwrap(),
        None
    );

    let throwing = new_object(&vm);
    let function_prototype = vm.realm_function_prototype();
    super::js_support::define_getter_property(
        &throwing,
        &function_prototype,
        "localeMatcher",
        "get localeMatcher",
        throwing_getter,
    );
    let error = read_locale_matcher(&mut vm, Some(&Value::Object(throwing))).unwrap_err();
    assert_eq!(error.kind, crate::RuntimeErrorKind::TypeError);
    assert!(error.message.contains("getter exploded"));
}

#[test]
fn canonicalize_locale_list_follows_array_like_semantics() {
    let mut vm = new_vm();

    assert!(canonicalize_locale_list(&mut vm, None).unwrap().is_empty());
    assert!(
        canonicalize_locale_list(&mut vm, Some(&Value::Undefined))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        canonicalize_locale_list(&mut vm, Some(&Value::String(JsString::from_str("EN-us"))))
            .unwrap(),
        vec!["en-US".to_owned()]
    );

    let null_error = canonicalize_locale_list(&mut vm, Some(&Value::Null)).unwrap_err();
    assert_eq!(null_error.kind, crate::RuntimeErrorKind::TypeError);

    let array_like = new_object(&vm);
    set_number(&array_like, "length", 3.0);
    set_string(&array_like, "0", "EN-us");
    set_string(&array_like, "2", "fr");
    assert_eq!(
        canonicalize_locale_list(&mut vm, Some(&Value::Object(array_like))).unwrap(),
        vec!["en-US".to_owned(), "fr".to_owned()]
    );

    let prototype = new_object(&vm);
    set_string(&prototype, "0", "de");
    let inherited = JsObject::new_with_prototype(Some(prototype));
    gc::register_object(&inherited);
    set_number(&inherited, "length", 1.0);
    assert_eq!(
        canonicalize_locale_list(&mut vm, Some(&Value::Object(inherited))).unwrap(),
        vec!["de".to_owned()]
    );

    let number_pass = canonicalize_locale_list(&mut vm, Some(&Value::Number(5.0))).unwrap();
    assert!(number_pass.is_empty());

    let bad_element = new_object(&vm);
    set_number(&bad_element, "length", 1.0);
    set_number(&bad_element, "0", 1.0);
    let type_error =
        canonicalize_locale_list(&mut vm, Some(&Value::Object(bad_element))).unwrap_err();
    assert_eq!(type_error.kind, crate::RuntimeErrorKind::TypeError);

    let bad_tag = Value::String(JsString::from_str("not_a_tag"));
    let range_error = canonicalize_locale_list(&mut vm, Some(&bad_tag)).unwrap_err();
    assert_eq!(range_error.kind, crate::RuntimeErrorKind::RangeError);

    let record =
        locale_record_from("en-us", &LocaleOptions::default()).expect("locale record builds");
    let id = register_locale(record);
    let locale_object = new_object(&vm);
    set_instance_slot(&locale_object, id, "Intl.Locale");
    assert_eq!(
        canonicalize_locale_list(&mut vm, Some(&Value::Object(locale_object))).unwrap(),
        vec!["en-US".to_owned()]
    );

    let key = PropertyKey::from_str("0");
    let present = new_object(&vm);
    assert!(!has_property_trap_aware(&mut vm, &Value::Object(present.clone()), &key).unwrap());
    set_string(&present, "0", "en");
    assert!(has_property_trap_aware(&mut vm, &Value::Object(present), &key).unwrap());
    let primitive_error = has_property_trap_aware(&mut vm, &Value::Number(1.0), &key).unwrap_err();
    assert_eq!(primitive_error.kind, crate::RuntimeErrorKind::TypeError);
}

fn supported_collation_and_kn(_locale: &str, key: &str) -> Result<Vec<Option<String>>, IntlError> {
    match key {
        "co" => Ok(vec![
            None,
            Some("phonebk".to_owned()),
            Some("emoji".to_owned()),
        ]),
        "kn" => Ok(vec![Some("false".to_owned()), Some("true".to_owned())]),
        _ => Ok(vec![None]),
    }
}

fn supported_kn(_locale: &str, key: &str) -> Result<Vec<Option<String>>, IntlError> {
    match key {
        "kn" => Ok(vec![Some("false".to_owned()), Some("true".to_owned())]),
        _ => Ok(vec![None]),
    }
}

#[test]
fn resolve_locale_retains_and_filters_unicode_extensions() {
    let requested = vec!["en-US-u-co-phonebk".to_owned()];
    let result = resolve_locale(
        &requested,
        LocaleMatcher::Lookup,
        &["co"],
        &[("co", None)],
        supported_collation_and_kn,
    )
    .unwrap();
    assert_eq!(result.locale, "en-US-u-co-phonebk");
    assert_eq!(result.data_locale, "en-US");
    assert_eq!(result.values, vec![Some("phonebk".to_owned())]);

    let same_option = resolve_locale(
        &requested,
        LocaleMatcher::BestFit,
        &["co"],
        &[("co", Some("phonebk".to_owned()))],
        supported_collation_and_kn,
    )
    .unwrap();
    assert_eq!(same_option.locale, "en-US-u-co-phonebk");
    assert_eq!(same_option.values, vec![Some("phonebk".to_owned())]);

    let overridden = resolve_locale(
        &requested,
        LocaleMatcher::Lookup,
        &["co"],
        &[("co", Some("emoji".to_owned()))],
        supported_collation_and_kn,
    )
    .unwrap();
    assert_eq!(overridden.locale, "en-US");
    assert_eq!(overridden.values, vec![Some("emoji".to_owned())]);

    let unsupported_extension = resolve_locale(
        &["en-US-u-co-searchjl".to_owned()],
        LocaleMatcher::Lookup,
        &["co"],
        &[("co", None)],
        supported_collation_and_kn,
    )
    .unwrap();
    assert_eq!(unsupported_extension.locale, "en-US");
    assert_eq!(unsupported_extension.values, vec![None]);

    let unrelated_extension = resolve_locale(
        &["en-US-u-ca-buddhist-co-phonebk".to_owned()],
        LocaleMatcher::Lookup,
        &["co"],
        &[("co", None)],
        supported_collation_and_kn,
    )
    .unwrap();
    assert_eq!(unrelated_extension.locale, "en-US-u-co-phonebk");
    assert_eq!(unrelated_extension.values, vec![Some("phonebk".to_owned())]);

    let unsupported_option = resolve_locale(
        &requested,
        LocaleMatcher::Lookup,
        &["co"],
        &[("co", Some("foo".to_owned()))],
        supported_collation_and_kn,
    )
    .unwrap();
    assert_eq!(unsupported_option.locale, "en-US-u-co-phonebk");
    assert_eq!(unsupported_option.values, vec![Some("phonebk".to_owned())]);

    let bare_kn = resolve_locale(
        &["en-US-u-kn".to_owned()],
        LocaleMatcher::Lookup,
        &["kn"],
        &[("kn", None)],
        supported_kn,
    )
    .unwrap();
    assert_eq!(bare_kn.locale, "en-US-u-kn");
    assert_eq!(bare_kn.values, vec![Some("true".to_owned())]);

    let option_true = resolve_locale(
        &["en-US".to_owned()],
        LocaleMatcher::Lookup,
        &["kn"],
        &[("kn", Some("true".to_owned()))],
        supported_kn,
    )
    .unwrap();
    assert_eq!(option_true.locale, "en-US");
    assert_eq!(option_true.values, vec![Some("true".to_owned())]);

    let option_false_overrides = resolve_locale(
        &["en-US-u-kn".to_owned()],
        LocaleMatcher::Lookup,
        &["kn"],
        &[("kn", Some("false".to_owned()))],
        supported_kn,
    )
    .unwrap();
    assert_eq!(option_false_overrides.locale, "en-US");
    assert_eq!(
        option_false_overrides.values,
        vec![Some("false".to_owned())]
    );

    let default_match = resolve_locale(
        &[],
        LocaleMatcher::Lookup,
        &["kn"],
        &[("kn", None)],
        supported_kn,
    )
    .unwrap();
    assert_eq!(default_match.locale, "en-US");
    assert_eq!(default_match.data_locale, "en-US");
    assert_eq!(default_match.values, vec![Some("false".to_owned())]);
}

#[test]
fn filter_locales_drops_unavailable_languages() {
    let requested = vec!["en-US".to_owned(), "und".to_owned(), "zxx".to_owned()];
    assert_eq!(
        filter_locales(&requested, LocaleMatcher::Lookup).unwrap(),
        vec!["en-US".to_owned()]
    );
}

#[test]
fn locale_record_matches_ecma402_getters_and_options() {
    let langtag = "de-latn-de-fonipa-1996-u-ca-gregory-co-phonebk-hc-h23-kf-true-kn-false-nu-latn";
    let record = locale_record_from(langtag, &LocaleOptions::default()).unwrap();
    assert_eq!(
        record.locale.to_string(),
        "de-Latn-DE-1996-fonipa-u-ca-gregory-co-phonebk-hc-h23-kf-kn-false-nu-latn"
    );
    assert_eq!(record.calendar.as_deref(), Some("gregory"));
    assert_eq!(record.collation.as_deref(), Some("phonebk"));
    assert_eq!(record.hour_cycle.as_deref(), Some("h23"));
    assert_eq!(record.case_first.as_deref(), Some(""));
    assert!(!record.numeric);
    assert_eq!(record.numbering_system.as_deref(), Some("latn"));
    assert_eq!(record.first_day_of_week, None);

    let options = LocaleOptions {
        language: Some("ja".to_owned()),
        script: Some("jpan".to_owned()),
        region: Some("jp".to_owned()),
        variants: Some("Hepburn".to_owned()),
        calendar: Some("japanese".to_owned()),
        collation: Some("search".to_owned()),
        first_day_of_week: None,
        hour_cycle: Some(HourCycleOption::H24),
        case_first: Some(CaseFirstOption::False),
        numeric: Some(true),
        numbering_system: Some("jpanfin".to_owned()),
    };
    let record = locale_record_from(langtag, &options).unwrap();
    assert_eq!(
        record.locale.to_string(),
        "ja-Jpan-JP-hepburn-u-ca-japanese-co-search-hc-h24-kf-false-kn-nu-jpanfin"
    );
    assert_eq!(record.calendar.as_deref(), Some("japanese"));
    assert_eq!(record.collation.as_deref(), Some("search"));
    assert_eq!(record.hour_cycle.as_deref(), Some("h24"));
    assert_eq!(record.case_first.as_deref(), Some("false"));
    assert!(record.numeric);
    assert_eq!(record.numbering_system.as_deref(), Some("jpanfin"));

    let partial = LocaleOptions {
        language: Some("fr".to_owned()),
        region: Some("ca".to_owned()),
        collation: Some("standard".to_owned()),
        hour_cycle: Some(HourCycleOption::H11),
        ..Default::default()
    };
    let record = locale_record_from(langtag, &partial).unwrap();
    assert_eq!(
        record.locale.to_string(),
        "fr-Latn-CA-1996-fonipa-u-ca-gregory-co-standard-hc-h11-kf-kn-false-nu-latn"
    );
    assert_eq!(record.case_first.as_deref(), Some(""));
    assert!(!record.numeric);
}

#[test]
fn locale_accessors_read_record_slots_with_brand_checks() {
    let mut vm = new_vm();
    let record = locale_record_from(
        "de-latn-de-fonipa-1996-u-ca-gregory-co-phonebk-hc-h23-kf-true-kn-false-nu-latn",
        &LocaleOptions::default(),
    )
    .unwrap();
    let id = register_locale(record);
    let object = new_object(&vm);
    set_instance_slot(&object, id, "Intl.Locale");
    let value = Value::Object(object);

    assert_eq!(
        string_value(locale_to_string(&mut vm, Some(&value), &[]).unwrap()),
        "de-Latn-DE-1996-fonipa-u-ca-gregory-co-phonebk-hc-h23-kf-kn-false-nu-latn"
    );
    check_string(&mut vm, &value, locale_language, "de");
    check_string(&mut vm, &value, locale_script, "Latn");
    check_string(&mut vm, &value, locale_region, "DE");
    check_string(&mut vm, &value, locale_variants, "1996-fonipa");
    check_string(&mut vm, &value, locale_calendar, "gregory");
    check_string(&mut vm, &value, locale_collation, "phonebk");
    check_string(&mut vm, &value, locale_hour_cycle, "h23");
    assert!(matches!(
        locale_first_day_of_week(&mut vm, Some(&value), &[]).unwrap(),
        Value::Undefined
    ));
    assert!(matches!(
        locale_numeric(&mut vm, Some(&value), &[]).unwrap(),
        Value::Boolean(false)
    ));

    let plain_object = Value::Object(new_object(&vm));
    let brand_error = locale_language(&mut vm, Some(&plain_object), &[])
        .expect_err("brand check rejects plain object");
    assert_eq!(brand_error.kind, crate::RuntimeErrorKind::TypeError);
}

fn check_string(
    vm: &mut Vm,
    value: &Value,
    getter: fn(&mut Vm, Option<&Value>, &[Value]) -> Result<Value, JsError>,
    expected: &str,
) {
    let actual = getter(vm, Some(value), &[]).expect("locale getter succeeds");
    assert_eq!(string_value(actual), expected);
}

#[test]
fn read_locale_options_maps_weekday_and_validates_options() {
    let mut vm = new_vm();
    let options = new_object(&vm);
    set_number(&options, "firstDayOfWeek", 7.0);
    set_string(&options, "calendar", "islamicc");
    set_string(&options, "numberingSystem", "latn");
    let parsed = read_locale_options(&mut vm, Some(&Value::Object(options))).unwrap();
    assert_eq!(parsed.first_day_of_week.as_deref(), Some("sun"));
    assert_eq!(parsed.calendar.as_deref(), Some("islamicc"));
    assert_eq!(parsed.numbering_system.as_deref(), Some("latn"));

    for (name, value) in [
        ("calendar", "a"),
        ("collation", "a"),
        ("numberingSystem", "a"),
        ("hourCycle", "h25"),
        ("caseFirst", "bogus"),
    ] {
        let options = new_object(&vm);
        set_string(&options, name, value);
        let error = read_locale_options(&mut vm, Some(&Value::Object(options)))
            .expect_err("invalid option rejected");
        assert_eq!(
            error.kind,
            crate::RuntimeErrorKind::RangeError,
            "option {name} value {value}"
        );
    }

    let invalid_first_day = new_object(&vm);
    set_number(&invalid_first_day, "firstDayOfWeek", 8.0);
    let error = read_locale_options(&mut vm, Some(&Value::Object(invalid_first_day)))
        .expect_err("firstDayOfWeek 8 rejected");
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    let invalid_variants = new_object(&vm);
    set_string(&invalid_variants, "variants", "posix-posix");
    let error = read_locale_options(&mut vm, Some(&Value::Object(invalid_variants)))
        .expect_err("duplicate variants rejected");
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    let invalid_language = new_object(&vm);
    set_string(&invalid_language, "language", "root");
    let error = read_locale_options(&mut vm, Some(&Value::Object(invalid_language)))
        .expect_err("root language rejected");
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    let invalid_script = new_object(&vm);
    set_string(&invalid_script, "script", "Lat");
    let error = read_locale_options(&mut vm, Some(&Value::Object(invalid_script)))
        .expect_err("short script rejected");
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    let invalid_region = new_object(&vm);
    set_string(&invalid_region, "region", "U");
    let error = read_locale_options(&mut vm, Some(&Value::Object(invalid_region)))
        .expect_err("short region rejected");
    assert_eq!(error.kind, crate::RuntimeErrorKind::RangeError);

    let null_error =
        read_locale_options(&mut vm, Some(&Value::Null)).expect_err("null options rejected");
    assert_eq!(null_error.kind, crate::RuntimeErrorKind::TypeError);
}

#[test]
fn locale_canonicalizes_twice_and_option_aliases() {
    let language = LocaleOptions {
        language: Some("ru".to_owned()),
        ..Default::default()
    };
    assert_eq!(
        locale_from("und-Armn-SU", &language).unwrap().to_string(),
        "ru-Armn-AM"
    );

    let oxford = LocaleOptions {
        region: Some("US".to_owned()),
        calendar: Some("gregory".to_owned()),
        ..Default::default()
    };
    assert_eq!(
        locale_from("en-GB-oxendict", &oxford).unwrap().to_string(),
        "en-US-oxendict-u-ca-gregory"
    );
    assert!(parse_locale("no-bok").is_err());

    assert_eq!(
        locale_from("en-u-ca-islamicc", &LocaleOptions::default())
            .unwrap()
            .to_string(),
        "en-u-ca-islamic-civil"
    );
    let ethioaa = LocaleOptions {
        calendar: Some("ethiopic-amete-alem".to_owned()),
        ..Default::default()
    };
    let record = locale_record_from("en", &ethioaa).unwrap();
    assert_eq!(record.calendar.as_deref(), Some("ethioaa"));
    assert_eq!(record.locale.to_string(), "en-u-ca-ethioaa");

    let mut locale = parse_locale("und-Armn-SU").unwrap();
    canonicalize_locale_in_place(&mut locale);
    assert_eq!(locale.to_string(), "und-Armn-AM");
}

#[test]
fn locale_first_day_of_week_mapping_and_validation() {
    assert_eq!(weekday_to_uvalue("0"), "sun");
    assert_eq!(weekday_to_uvalue("7"), "sun");
    assert_eq!(weekday_to_uvalue("1"), "mon");
    assert_eq!(weekday_to_uvalue("6"), "sat");
    assert_eq!(weekday_to_uvalue("wed"), "wed");
    assert_eq!(weekday_uvalue_to_number("mon"), Some(1));
    assert_eq!(weekday_uvalue_to_number("sun"), Some(7));
    assert_eq!(weekday_uvalue_to_number("0"), None);

    let record = locale_record_from(
        "en",
        &LocaleOptions {
            first_day_of_week: Some("sun".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(record.first_day_of_week.as_deref(), Some("sun"));
    assert_eq!(record.locale.to_string(), "en-u-fw-sun");

    let record = locale_record_from(
        "en-u-fw-WED",
        &LocaleOptions {
            first_day_of_week: Some("wed".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(record.locale.to_string(), "en-u-fw-wed");

    for bad in ["", "m", "mo", "longerThan8Chars", "abc\0abc", "abc?", "8"] {
        let options = LocaleOptions {
            first_day_of_week: Some(bad.to_owned()),
            ..Default::default()
        };
        let error = locale_record_from("en", &options).unwrap_err();
        assert!(
            matches!(&error, IntlError::InvalidValue(_)),
            "firstDayOfWeek {bad:?} must be InvalidValue"
        );
    }

    for bad in [
        LocaleOptions {
            calendar: Some("a".to_owned()),
            ..Default::default()
        },
        LocaleOptions {
            numbering_system: Some("a".to_owned()),
            ..Default::default()
        },
        LocaleOptions {
            collation: Some("bad!".to_owned()),
            ..Default::default()
        },
    ] {
        let error = locale_record_from("en", &bad).unwrap_err();
        assert!(
            matches!(&error, IntlError::InvalidValue(_)),
            "invalid unicode type option must be InvalidValue, got {error:?}"
        );
    }
}

#[test]
fn locale_info_data_paths_produce_deterministic_results() {
    let en_us = parse_locale("en-US").unwrap();
    let de_de = parse_locale("de-DE").unwrap();
    let ar_eg = parse_locale("ar-EG").unwrap();
    let en = parse_locale("en").unwrap();

    assert_eq!(
        calendars_of_locale(&en_us, None).unwrap(),
        vec!["gregory".to_owned()]
    );
    assert_eq!(
        calendars_of_locale(&en_us, Some("buddhist")).unwrap(),
        vec!["buddhist".to_owned()]
    );

    assert_eq!(
        collations_of_locale(&en_us, None).unwrap(),
        vec!["emoji".to_owned(), "eor".to_owned()]
    );
    assert_eq!(
        collations_of_locale(&de_de, None).unwrap(),
        vec!["emoji".to_owned(), "eor".to_owned(), "phonebk".to_owned()]
    );
    assert_eq!(
        collations_of_locale(&ar_eg, None).unwrap(),
        vec!["compat".to_owned(), "emoji".to_owned(), "eor".to_owned()]
    );
    assert_eq!(
        collations_of_locale(&en_us, Some("emoji")).unwrap(),
        vec!["emoji".to_owned()]
    );

    assert_eq!(
        hour_cycles_of_locale(&en_us, None).unwrap(),
        vec!["h12".to_owned()]
    );
    assert_eq!(
        hour_cycles_of_locale(&de_de, None).unwrap(),
        vec!["h23".to_owned()]
    );

    assert_eq!(
        numbering_systems_of_locale(&en_us, None).unwrap(),
        vec!["latn".to_owned()]
    );
    assert_eq!(
        numbering_systems_of_locale(&ar_eg, None).unwrap(),
        vec!["arab".to_owned()]
    );

    assert_eq!(time_zones_of_locale(&en).unwrap(), None);
    let zones = time_zones_of_locale(&en_us)
        .unwrap()
        .expect("en-US has region zones");
    assert!(zones.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(zones.contains(&"America/New_York".to_owned()));

    assert_eq!(text_direction_of_locale(&en_us), Some("ltr"));
    assert_eq!(text_direction_of_locale(&ar_eg), Some("rtl"));

    assert_eq!(week_info_of_locale(&en_us).unwrap(), (7, vec![6, 7]));
    assert_eq!(week_info_of_locale(&de_de).unwrap(), (1, vec![6, 7]));
    assert_eq!(week_info_of_locale(&ar_eg).unwrap(), (6, vec![5, 6]));
}
