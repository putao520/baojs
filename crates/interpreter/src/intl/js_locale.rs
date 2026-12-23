//! ECMA-402 locale-list canonicalization and the `Intl.Locale` JS surface.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-029
use crate::error::JsError;
use crate::intl::error::IntlError;
use crate::intl::js_support::{
    self, coerce_options, get_option_string_enum, has_property_trap_aware, option_boolean,
    option_property, option_string, to_js_error, to_length, with_registered,
};
use crate::intl::locale::{self, CaseFirstOption, HourCycleOption, LocaleOptions, LocaleRecord};
use crate::object::{JsObject, ObjectRef, PropertyKey};
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

/// ECMA-402 §9.2.1 CanonicalizeLocaleList applied to the argument at
/// `index`.
///
/// An absent or `undefined` argument yields an empty list. A String or an
/// object carrying an `[[InitializedLocale]]` slot is handled as a
/// single-element list; every other value is converted with ToObject (null is
/// the specified TypeError), read with LengthOfArrayLike (ToLength), and each
/// present index is read with trap-aware HasProperty/Get. Elements must be
/// Strings or Objects (a non-string primitive is a TypeError); an Object with
/// an `[[InitializedLocale]]` slot contributes its slot string, otherwise
/// ToString. Each tag is validated and canonicalized, duplicates are omitted
/// while preserving order.
pub(crate) fn canonicalize_locale_list(
    vm: &mut Vm,
    argument: Option<&Value>,
) -> Result<Vec<String>, JsError> {
    let Some(argument) = argument else {
        return Ok(Vec::new());
    };
    if matches!(argument, Value::Undefined) {
        return Ok(Vec::new());
    }
    let mut tags: Vec<String> = Vec::new();
    if let Value::String(tag) = argument {
        push_tag(&mut tags, &tag.to_lossy_string())?;
        return Ok(tags);
    }
    if let Some(tag) = locale_instance_tag(argument) {
        push_tag(&mut tags, &tag)?;
        return Ok(tags);
    }
    let object = vm.to_object(argument)?;
    let length_key = PropertyKey::from_str("length");
    let length_value = vm.get_property_trap_aware(&object, &length_key)?;
    let length = to_length(vm, &length_value)?;
    let mut index: u64 = 0;
    while index < length {
        let key = PropertyKey::from_str(&index.to_string());
        if has_property_trap_aware(vm, &object, &key)? {
            let element = vm.get_property_trap_aware(&object, &key)?;
            let string_or_object = matches!(
                &element,
                Value::String(_) | Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
            );
            if !string_or_object {
                return Err(JsError::type_error(
                    "Locale language tag must be a string or object",
                ));
            }
            let tag = if let Some(tag) = locale_instance_tag(&element) {
                tag
            } else if let Value::String(tag) = &element {
                tag.to_lossy_string()
            } else {
                vm.to_string(&element)?.to_lossy_string()
            };
            push_tag(&mut tags, &tag)?;
        }
        index += 1;
    }
    Ok(tags)
}

fn push_tag(tags: &mut Vec<String>, tag: &str) -> Result<(), JsError> {
    let canonical = locale::canonicalize(tag).map_err(to_js_error)?;
    if !tags.contains(&canonical) {
        tags.push(canonical);
    }
    Ok(())
}

/// Reads the locale tag of an object carrying the `[[InitializedLocale]]`
/// internal slot (`Intl.Locale` instances), or `None` for every other value.
pub(crate) fn locale_instance_tag(value: &Value) -> Option<String> {
    let id = js_support::try_instance_slot(Some(value), "Intl.Locale")?;
    LOCALE_REGISTRY.with(|registry| {
        let registry = registry.borrow();
        registry
            .get(id)
            .and_then(|entry| entry.as_ref())
            .map(|instance| instance.record.locale.to_string())
    })
}

/// Selects the best available locale: the first requested locale, or the
/// host default (`en-US`) when the list is empty. ICU4X compiled data covers
/// the full locale set, so the requested locale is always available.
pub(crate) fn select_locale(tags: &[String]) -> String {
    tags.first().cloned().unwrap_or_else(|| "en-US".to_owned())
}

/// The ECMA-402 `Intl.Locale` instance state: the canonical locale plus the
/// internal-slot values derived by MakeLocaleRecord.
#[derive(Clone)]
pub(crate) struct LocaleInstance {
    pub(crate) record: LocaleRecord,
}

thread_local! {
    static LOCALE_REGISTRY: std::cell::RefCell<Vec<Option<LocaleInstance>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn register_locale(record: LocaleRecord) -> usize {
    LOCALE_REGISTRY.with(|registry| js_support::register(registry, LocaleInstance { record }))
}

fn read_locale_slot(this: Option<&Value>) -> Result<LocaleRecord, JsError> {
    let id = js_support::instance_slot(this, "Intl.Locale")?;
    LOCALE_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.Locale", |instance| {
            instance.record.clone()
        })
    })
}

/// `Intl.Locale` options: the full ECMA-402 bag in spec getter order
/// (`language`, `script`, `region`, `variants`, `calendar`, `collation`,
/// `firstDayOfWeek`, `hourCycle`, `caseFirst`, `numeric`, `numberingSystem`).
/// Each getter runs at its option position and its value is validated
/// immediately so a RangeError from an early option precedes later getters,
/// and getter exceptions propagate.
pub(crate) fn read_locale_options(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<LocaleOptions, JsError> {
    let coerced = coerce_options(vm, options)?;
    let options = Some(&coerced);

    let language = match option_string(vm, options, "language")? {
        None => None,
        Some(text) => {
            locale::validate_language_option(&text).map_err(to_js_error)?;
            Some(text)
        }
    };
    let script = match option_string(vm, options, "script")? {
        None => None,
        Some(text) => {
            locale::validate_script_option(&text).map_err(to_js_error)?;
            Some(text)
        }
    };
    let region = match option_string(vm, options, "region")? {
        None => None,
        Some(text) => {
            locale::validate_region_option(&text).map_err(to_js_error)?;
            Some(text)
        }
    };
    let variants = match option_string(vm, options, "variants")? {
        None => None,
        Some(text) => {
            locale::validate_variants_option(&text).map_err(to_js_error)?;
            Some(text)
        }
    };
    let calendar = match option_string(vm, options, "calendar")? {
        None => None,
        Some(text) => {
            locale::validate_unicode_type_option("calendar", &text).map_err(to_js_error)?;
            Some(text)
        }
    };
    let collation = match option_string(vm, options, "collation")? {
        None => None,
        Some(text) => {
            locale::validate_unicode_type_option("collation", &text).map_err(to_js_error)?;
            Some(text)
        }
    };
    let first_day_of_week = match option_string(vm, options, "firstDayOfWeek")? {
        None => None,
        Some(text) => {
            let mapped = locale::weekday_to_uvalue(&text);
            locale::validate_unicode_type_option("firstDayOfWeek", &mapped).map_err(to_js_error)?;
            Some(mapped)
        }
    };
    let hour_cycle =
        match get_option_string_enum(vm, options, "hourCycle", &["h11", "h12", "h23", "h24"])? {
            None => None,
            Some(text) => Some(parse_hour_cycle(&text)?),
        };
    let case_first =
        match get_option_string_enum(vm, options, "caseFirst", &["upper", "lower", "false"])? {
            None => None,
            Some(text) => Some(parse_case_first(&text)?),
        };
    let numeric = option_boolean(vm, options, "numeric")?;
    let numbering_system = match option_string(vm, options, "numberingSystem")? {
        None => None,
        Some(text) => {
            locale::validate_unicode_type_option("numberingSystem", &text).map_err(to_js_error)?;
            Some(text)
        }
    };
    Ok(LocaleOptions {
        language,
        script,
        region,
        variants,
        calendar,
        collation,
        first_day_of_week,
        case_first,
        hour_cycle,
        numbering_system,
        numeric,
    })
}

fn parse_case_first(text: &str) -> Result<CaseFirstOption, JsError> {
    match text {
        "upper" => Ok(CaseFirstOption::Upper),
        "lower" => Ok(CaseFirstOption::Lower),
        "false" => Ok(CaseFirstOption::False),
        other => Err(to_js_error(IntlError::InvalidValue(format!(
            "caseFirst `{other}`"
        )))),
    }
}

fn parse_hour_cycle(text: &str) -> Result<HourCycleOption, JsError> {
    match text {
        "h11" => Ok(HourCycleOption::H11),
        "h12" => Ok(HourCycleOption::H12),
        "h23" => Ok(HourCycleOption::H23),
        "h24" => Ok(HourCycleOption::H24),
        other => Err(to_js_error(IntlError::InvalidValue(format!(
            "hourCycle `{other}`"
        )))),
    }
}

/// `Intl.Locale.prototype.toString` / `baseName` / `maximize` / `minimize`
/// and the keyword accessors. Each accessor answers from the instance record.
pub(crate) fn locale_to_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(Value::String(JsString::from_str(
        &record.locale.to_string(),
    )))
}

pub(crate) fn locale_base_name(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(Value::String(JsString::from_str(
        &record.locale.id.to_string(),
    )))
}

pub(crate) fn locale_maximize(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let maximized = locale::maximize(&record.locale);
    let new_record = LocaleRecord::from_locale(maximized);
    let id = register_locale(new_record);
    new_locale_object(vm, id)
}

pub(crate) fn locale_minimize(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let favor_script = match option_property(vm, arguments.first(), "script")? {
        Some(value) => {
            let text = vm.to_string(&value)?.to_lossy_string();
            text == "script"
        }
        None => false,
    };
    let minimized = locale::minimize(&record.locale, favor_script);
    let new_record = LocaleRecord::from_locale(minimized);
    let id = register_locale(new_record);
    new_locale_object(vm, id)
}

pub(crate) fn new_locale_object_with_prototype(
    prototype: ObjectRef,
    id: usize,
) -> Result<Value, JsError> {
    let object = JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    js_support::set_instance_slot(&object, id, "Intl.Locale");
    Ok(Value::Object(object))
}

fn new_locale_object(vm: &mut Vm, id: usize) -> Result<Value, JsError> {
    let prototype = js_support::realm_prototype(vm, "Locale")?;
    new_locale_object_with_prototype(prototype, id)
}

fn slot_value(value: Option<&str>) -> Value {
    match value {
        Some(text) => Value::String(JsString::from_str(text)),
        None => Value::Undefined,
    }
}

fn language_value(record: &LocaleRecord) -> Value {
    Value::String(JsString::from_str(record.locale.id.language.as_str()))
}

fn script_value(record: &LocaleRecord) -> Value {
    match record.locale.id.script {
        Some(script) => Value::String(JsString::from_str(script.as_str())),
        None => Value::Undefined,
    }
}

fn region_value(record: &LocaleRecord) -> Value {
    match record.locale.id.region {
        Some(region) => Value::String(JsString::from_str(region.as_str())),
        None => Value::Undefined,
    }
}

fn variants_value(record: &LocaleRecord) -> Value {
    if record.locale.id.variants.is_empty() {
        return Value::Undefined;
    }
    let mut text = String::new();
    for (index, variant) in record.locale.id.variants.iter().enumerate() {
        if index > 0 {
            text.push('-');
        }
        text.push_str(variant.as_str());
    }
    Value::String(JsString::from_str(&text))
}

/// The `numeric` accessor: ECMA-402 defines it as a boolean derived from the
/// `kn` keyword (true when the keyword is `"true"` or empty, false otherwise).
pub(crate) fn locale_numeric(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(Value::Boolean(record.numeric))
}

/// Reads the keyword `ca` (calendar).
pub(crate) fn locale_calendar(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(slot_value(record.calendar.as_deref()))
}

/// Reads the keyword `co` (collation).
pub(crate) fn locale_collation(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(slot_value(record.collation.as_deref()))
}

/// Reads the keyword `hc` (hourCycle).
pub(crate) fn locale_hour_cycle(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(slot_value(record.hour_cycle.as_deref()))
}

/// Reads the keyword `kf` (caseFirst).
pub(crate) fn locale_case_first(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(slot_value(record.case_first.as_deref()))
}

/// Reads the keyword `nu` (numberingSystem).
pub(crate) fn locale_numbering_system(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(slot_value(record.numbering_system.as_deref()))
}

/// Reads the keyword `fw` (firstDayOfWeek).
pub(crate) fn locale_first_day_of_week(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(slot_value(record.first_day_of_week.as_deref()))
}

/// `Intl.Locale.prototype.language` / `script` / `region` / `variants`: the
/// base-name subtags, each `undefined` when absent.
pub(crate) fn locale_language(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(language_value(&record))
}

pub(crate) fn locale_script(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(script_value(&record))
}

pub(crate) fn locale_region(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(region_value(&record))
}

/// `Intl.Locale.prototype.variants`: the variant subtags joined with `-` in
/// canonical order, `undefined` when none.
pub(crate) fn locale_variants(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    Ok(variants_value(&record))
}

fn string_array(vm: &mut Vm, tags: Vec<String>) -> Result<Value, JsError> {
    let values: Vec<Value> = tags
        .into_iter()
        .map(|tag| Value::String(JsString::from_str(&tag)))
        .collect();
    js_support::make_array(vm, values)
}

pub(crate) fn locale_get_calendars(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let list = locale::calendars_of_locale(&record.locale, record.calendar.as_deref())
        .map_err(to_js_error)?;
    string_array(vm, list)
}

pub(crate) fn locale_get_collations(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let list = locale::collations_of_locale(&record.locale, record.collation.as_deref())
        .map_err(to_js_error)?;
    string_array(vm, list)
}

pub(crate) fn locale_get_hour_cycles(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let list = locale::hour_cycles_of_locale(&record.locale, record.hour_cycle.as_deref())
        .map_err(to_js_error)?;
    string_array(vm, list)
}

pub(crate) fn locale_get_numbering_systems(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let list =
        locale::numbering_systems_of_locale(&record.locale, record.numbering_system.as_deref())
            .map_err(to_js_error)?;
    string_array(vm, list)
}

pub(crate) fn locale_get_time_zones(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    match locale::time_zones_of_locale(&record.locale).map_err(to_js_error)? {
        None => Ok(Value::Undefined),
        Some(list) => string_array(vm, list),
    }
}

pub(crate) fn locale_get_text_info(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let direction = locale::text_direction_of_locale(&record.locale);
    let prototype = vm.realm_object_prototype();
    let object = JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    object
        .borrow_mut()
        .set(PropertyKey::from_str("direction"), slot_value(direction))?;
    Ok(Value::Object(object))
}

pub(crate) fn locale_get_week_info(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let record = read_locale_slot(this)?;
    let (first_day, weekend) = locale::week_info_of_locale(&record.locale).map_err(to_js_error)?;
    let weekend_values: Vec<Value> = weekend
        .into_iter()
        .map(|day| Value::Number(f64::from(day)))
        .collect();
    let weekend_array = js_support::make_array(vm, weekend_values)?;
    let prototype = vm.realm_object_prototype();
    let object = JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("firstDay"),
            Value::Number(f64::from(first_day)),
        )?;
        borrowed.set(PropertyKey::from_str("weekend"), weekend_array)?;
    }
    Ok(Value::Object(object))
}
