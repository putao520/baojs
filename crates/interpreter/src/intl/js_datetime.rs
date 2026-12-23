//! `Intl.DateTimeFormat` JS binding.
//!
//! The ECMA-402 input is a `Date` value (milliseconds since the UNIX epoch).
//! This engine has no `Date` builtin yet, so the constructor also accepts a
//! Number (epoch milliseconds) directly. `TimeClip`, epoch-to-calendar field
//! conversion (RataDie for zone-free formats, jiff IANA TZDB conversion for
//! zone-aware formats) and formatting all live in the service layer; this
//! module validates the JS argument, reads options, and echoes the resolved
//! options.
//!
//! @trace REQ-BAOJS-025 @trace REQ-BAOJS-007 @trace REQ-BAOJS-031
use crate::error::JsError;
use crate::intl::datetime::{
    ComponentLength, DateRange, DateTimeFormat, DateTimeFormatOptions, Style, TimeZoneName,
    validate_time_zone_identifier,
};
use crate::intl::js_support::{
    cached_bound_function, chain_legacy_instance, coerce_options, create_intl_instance,
    create_intl_instance_call, get_option_string_enum, instance_slot, instance_slot_legacy,
    option_boolean, option_number, option_string, read_locale_matcher, register, to_js_error,
    unwrap_legacy, with_registered,
};
use crate::intl::locale::{self, HourCycleOption, LocaleMatcher};
use crate::object::PropertyKey;
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static DATETIME_REGISTRY: std::cell::RefCell<Vec<Option<DateTimeFormat>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn date_time_format_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: Intl.DateTimeFormat is a legacy constructor —
    // callable without `new`. AC2: the instance prototype follows NewTarget.
    let new_target = vm.constructing_new_target();
    let object = match &new_target {
        Some(new_target) => create_intl_instance(vm, this, "DateTimeFormat")?,
        None => create_intl_instance_call(vm, "DateTimeFormat")?,
    };
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let read = read_datetime_options(vm, arguments.get(1))?;
    let formatter = DateTimeFormat::new_with_locales(&requested, read.matcher, &read.options)
        .map_err(to_js_error)?;
    let id = DATETIME_REGISTRY.with(|registry| register(registry, formatter));
    super::js_support::set_instance_slot(&object, id, "Intl.DateTimeFormat");
    // @trace REQ-BAOJS-037 AC3: ChainDateTimeFormat installs the fallback
    // symbol on a legacy `this` that is a DateTimeFormat instance.
    chain_legacy_instance(vm, new_target.as_ref(), this, &object, "DateTimeFormat")
}

pub(crate) struct DateTimeOptionsRead {
    pub(crate) options: DateTimeFormatOptions,
    pub(crate) matcher: LocaleMatcher,
}

/// Reads the DateTimeFormat option bag in ECMA-402 CreateDateTimeFormat order
/// (matching the node v26.13.1 getter-order oracle): `localeMatcher`,
/// `calendar`, `numberingSystem`, `hour12`, `hourCycle`, `timeZone`, then the
/// component options in Table 7 order, `formatMatcher`, `dateStyle`,
/// `timeStyle`. Validation happens at each option's read position so an early
/// RangeError precedes later getters.
pub(crate) fn read_datetime_options(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<DateTimeOptionsRead, JsError> {
    let coerced = coerce_options(vm, options)?;
    let bag = Some(&coerced);
    let matcher = read_locale_matcher(vm, bag)?;

    let calendar = read_unicode_type_option(vm, bag, "calendar", "ca")?;
    let numbering_system = read_unicode_type_option(vm, bag, "numberingSystem", "nu")?;

    let hour12 = option_boolean(vm, bag, "hour12")?;
    let hour_cycle =
        match get_option_string_enum(vm, bag, "hourCycle", &["h11", "h12", "h23", "h24"])? {
            None => None,
            Some(text) => Some(parse_hour_cycle(&text)?),
        };
    let time_zone = match option_string(vm, bag, "timeZone")? {
        None => None,
        Some(text) => {
            validate_time_zone_identifier(&text).map_err(to_js_error)?;
            Some(text)
        }
    };

    let weekday = read_component_option(vm, bag, "weekday", &["narrow", "short", "long"])?;
    let era = read_component_option(vm, bag, "era", &["narrow", "short", "long"])?;
    let year = read_component_option(vm, bag, "year", &["2-digit", "numeric"])?;
    let month = read_component_option(
        vm,
        bag,
        "month",
        &["2-digit", "numeric", "narrow", "short", "long"],
    )?;
    let day = read_component_option(vm, bag, "day", &["2-digit", "numeric"])?;
    let day_period = read_component_option(vm, bag, "dayPeriod", &["narrow", "short", "long"])?;
    let hour = read_component_option(vm, bag, "hour", &["2-digit", "numeric"])?;
    let minute = read_component_option(vm, bag, "minute", &["2-digit", "numeric"])?;
    let second = read_component_option(vm, bag, "second", &["2-digit", "numeric"])?;
    let fractional_second_digits = match option_number(vm, bag, "fractionalSecondDigits")? {
        None => None,
        Some(value) => {
            if value.is_nan() || value < 1.0 || value > 3.0 {
                return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                    "fractionalSecondDigits must be 1, 2, or 3".into(),
                )));
            }
            Some(value.floor() as u8)
        }
    };
    let time_zone_name = match get_option_string_enum(
        vm,
        bag,
        "timeZoneName",
        &[
            "short",
            "long",
            "shortOffset",
            "longOffset",
            "shortGeneric",
            "longGeneric",
        ],
    )? {
        None => None,
        Some(text) => Some(match text.as_str() {
            "long" => TimeZoneName::Long,
            "short" => TimeZoneName::Short,
            "shortOffset" => TimeZoneName::ShortOffset,
            "longOffset" => TimeZoneName::LongOffset,
            "shortGeneric" => TimeZoneName::ShortGeneric,
            "longGeneric" => TimeZoneName::LongGeneric,
            other => {
                return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                    format!("timeZoneName `{other}`"),
                )));
            }
        }),
    };
    // `formatMatcher` is read and validated at its specified position; ICU4X
    // field-set selection is always best-fit (honest boundary registered).
    let _format_matcher = get_option_string_enum(vm, bag, "formatMatcher", &["basic", "best fit"])?;
    let date_style = parse_style_option(vm, bag, "dateStyle")?;
    let time_style = parse_style_option(vm, bag, "timeStyle")?;

    let options = DateTimeFormatOptions {
        date_style,
        time_style,
        weekday,
        era,
        year,
        month,
        day,
        hour,
        minute,
        second,
        fractional_second_digits,
        day_period,
        hour12,
        time_zone,
        time_zone_name,
        hour_cycle,
        calendar,
        numbering_system,
    };
    let has_explicit_format_components = options.weekday.is_some()
        || options.era.is_some()
        || options.year.is_some()
        || options.month.is_some()
        || options.day.is_some()
        || options.day_period.is_some()
        || options.hour.is_some()
        || options.minute.is_some()
        || options.second.is_some()
        || options.fractional_second_digits.is_some()
        || options.time_zone_name.is_some();
    if (options.date_style.is_some() || options.time_style.is_some())
        && has_explicit_format_components
    {
        return Err(JsError::type_error("Invalid option : option"));
    }
    Ok(DateTimeOptionsRead { options, matcher })
}

fn read_unicode_type_option(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
    key: &str,
) -> Result<Option<String>, JsError> {
    let Some(text) = option_string(vm, options, name)? else {
        return Ok(None);
    };
    locale::validate_unicode_type_option(name, &text).map_err(to_js_error)?;
    Ok(Some(locale::canonicalize_uvalue(key, &text)))
}

fn parse_hour_cycle(text: &str) -> Result<HourCycleOption, JsError> {
    match text {
        "h11" => Ok(HourCycleOption::H11),
        "h12" => Ok(HourCycleOption::H12),
        "h23" => Ok(HourCycleOption::H23),
        "h24" => Ok(HourCycleOption::H24),
        other => Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
            format!("hourCycle `{other}`"),
        ))),
    }
}

fn parse_style_option(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
) -> Result<Option<Style>, JsError> {
    let Some(text) =
        get_option_string_enum(vm, options, name, &["full", "long", "medium", "short"])?
    else {
        return Ok(None);
    };
    Ok(Some(match text.as_str() {
        "full" => Style::Full,
        "long" => Style::Long,
        "medium" => Style::Medium,
        "short" => Style::Short,
        other => {
            return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                format!("{name} `{other}`"),
            )));
        }
    }))
}

fn read_component_option(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
    allowed: &[&str],
) -> Result<Option<ComponentLength>, JsError> {
    let Some(text) = get_option_string_enum(vm, options, name, allowed)? else {
        return Ok(None);
    };
    Ok(Some(match text.as_str() {
        "numeric" => ComponentLength::Numeric,
        "2-digit" => ComponentLength::TwoDigit,
        "long" => ComponentLength::Long,
        "short" => ComponentLength::Short,
        "narrow" => ComponentLength::Narrow,
        other => {
            return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                format!("{name} `{other}`"),
            )));
        }
    }))
}

pub(crate) fn date_time_format_format_getter(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let function_prototype = vm.realm_function_prototype();
    // @trace REQ-BAOJS-037 AC3: unwrap the legacy fallback symbol so the
    // `format` accessor works on a legacy-constructed receiver.
    let unwrapped = unwrap_legacy(vm, this, "Intl.DateTimeFormat")?;
    cached_bound_function(
        unwrapped.as_ref(),
        "Intl.DateTimeFormat",
        "\u{0}baojs-intl-bound-format",
        date_time_format_format,
        1.0,
        &function_prototype,
    )
}

pub(crate) fn date_time_format_format(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // The bound `format` target always receives the unwrapped instance as its
    // bound `this` (the getter's UnwrapDateTimeFormat already ran); the method
    // itself performs a direct RequireInternalSlot.
    let id = instance_slot(this, "Intl.DateTimeFormat")?;
    let milliseconds = value_to_millis(vm, arguments.first())?;
    let text = DATETIME_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.DateTimeFormat", |formatter| {
            formatter.format_millis(milliseconds)
        })
    })??;
    Ok(Value::String(JsString::from_str(&text)))
}

pub(crate) fn date_time_format_to_parts(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 §11.3.6 formatToParts: RequireInternalSlot directly (no
    // UnwrapDateTimeFormat; only resolvedOptions and the format getter unwrap).
    let id = instance_slot(this, "Intl.DateTimeFormat")?;
    let milliseconds = value_to_millis(vm, arguments.first())?;
    let entries = DATETIME_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.DateTimeFormat", |formatter| {
            formatter.format_to_parts_millis(milliseconds)
        })
    })??;
    let mut values = Vec::with_capacity(entries.len());
    for entry in entries {
        values.push(super::js_support::make_part(
            vm,
            entry.part_type,
            &entry.value,
        )?);
    }
    super::js_support::make_array(vm, values)
}

pub(crate) fn date_time_format_range(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 §11.3.4 formatRange: RequireInternalSlot directly (no unwrap).
    let id = instance_slot(this, "Intl.DateTimeFormat")?;
    check_range_arguments_defined(arguments)?;
    let start = range_value_to_millis(vm, arguments.first(), "startDate")?;
    let end = range_value_to_millis(vm, arguments.get(1), "endDate")?;
    let (options, locale_tag) = DATETIME_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.DateTimeFormat", |formatter| {
            (
                formatter.options().clone(),
                formatter.resolved_locale().to_owned(),
            )
        })
    })?;
    let range = DateRange::new(&locale_tag, &options).map_err(to_js_error)?;
    let text = range.format_millis(start, end).map_err(to_js_error)?;
    Ok(Value::String(JsString::from_str(&text)))
}

pub(crate) fn date_time_format_range_to_parts(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 §11.3.5 formatRangeToParts: RequireInternalSlot directly (no unwrap).
    let id = instance_slot(this, "Intl.DateTimeFormat")?;
    check_range_arguments_defined(arguments)?;
    let start = range_value_to_millis(vm, arguments.first(), "startDate")?;
    let end = range_value_to_millis(vm, arguments.get(1), "endDate")?;
    let (options, locale_tag) = DATETIME_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.DateTimeFormat", |formatter| {
            (
                formatter.options().clone(),
                formatter.resolved_locale().to_owned(),
            )
        })
    })?;
    let range = DateRange::new(&locale_tag, &options).map_err(to_js_error)?;
    let entries = range
        .format_to_parts_millis(start, end)
        .map_err(to_js_error)?;
    let mut values = Vec::with_capacity(entries.len());
    for entry in entries {
        values.push(make_range_part(
            vm,
            entry.part_type,
            &entry.value,
            entry.source,
        )?);
    }
    super::js_support::make_array(vm, values)
}

fn make_range_part(
    vm: &mut Vm,
    part_type: &str,
    value: &str,
    source: &str,
) -> Result<Value, JsError> {
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("type"),
            Value::String(JsString::from_str(part_type)),
        )?;
        borrowed.set(
            PropertyKey::from_str("value"),
            Value::String(JsString::from_str(value)),
        )?;
        borrowed.set(
            PropertyKey::from_str("source"),
            Value::String(JsString::from_str(source)),
        )?;
    }
    Ok(Value::Object(object))
}

pub(crate) fn date_time_format_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot_legacy(vm, this, "Intl.DateTimeFormat")?;
    let (options, locale, calendar, numbering_system, hour_cycle, hour12, time_zone) =
        DATETIME_REGISTRY.with(|registry| {
            with_registered(registry, id, "Intl.DateTimeFormat", |formatter| {
                (
                    formatter.options().clone(),
                    formatter.resolved_locale().to_owned(),
                    formatter.resolved_calendar().to_owned(),
                    formatter.resolved_numbering_system().to_owned(),
                    formatter.resolved_hour_cycle(),
                    formatter.resolved_hour12(),
                    formatter.resolved_time_zone().to_owned(),
                )
            })
        })?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        // Property order per ECMA-402 §11.3.7 Table 6: locale, calendar,
        // numberingSystem, timeZone, hourCycle, hour12, weekday, era, year,
        // month, day, dayPeriod, hour, minute, second, fractionalSecondDigits,
        // timeZoneName, dateStyle, timeStyle.
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("locale"),
            Value::String(JsString::from_str(&locale)),
        )?;
        borrowed.set(
            PropertyKey::from_str("calendar"),
            Value::String(JsString::from_str(&calendar)),
        )?;
        borrowed.set(
            PropertyKey::from_str("numberingSystem"),
            Value::String(JsString::from_str(&numbering_system)),
        )?;
        borrowed.set(
            PropertyKey::from_str("timeZone"),
            Value::String(JsString::from_str(&time_zone)),
        )?;
        if let Some(hour_cycle) = hour_cycle {
            borrowed.set(
                PropertyKey::from_str("hourCycle"),
                Value::String(JsString::from_str(hour_cycle_str(hour_cycle))),
            )?;
            let hour12 = hour12.unwrap_or(matches!(
                hour_cycle,
                HourCycleOption::H11 | HourCycleOption::H12
            ));
            borrowed.set(PropertyKey::from_str("hour12"), Value::Boolean(hour12))?;
        }
        let has_style = options.date_style.is_some() || options.time_style.is_some();
        if !has_style {
            if let Some(length) = options.weekday {
                borrowed.set(
                    PropertyKey::from_str("weekday"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.era {
                borrowed.set(
                    PropertyKey::from_str("era"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.year {
                borrowed.set(
                    PropertyKey::from_str("year"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.month {
                borrowed.set(
                    PropertyKey::from_str("month"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.day {
                borrowed.set(
                    PropertyKey::from_str("day"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.day_period {
                borrowed.set(
                    PropertyKey::from_str("dayPeriod"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.hour {
                borrowed.set(
                    PropertyKey::from_str("hour"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.minute {
                borrowed.set(
                    PropertyKey::from_str("minute"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(length) = options.second {
                borrowed.set(
                    PropertyKey::from_str("second"),
                    Value::String(JsString::from_str(component_str(length))),
                )?;
            }
            if let Some(digits) = options.fractional_second_digits {
                borrowed.set(
                    PropertyKey::from_str("fractionalSecondDigits"),
                    Value::Number(f64::from(digits)),
                )?;
            }
            if let Some(name) = options.time_zone_name {
                borrowed.set(
                    PropertyKey::from_str("timeZoneName"),
                    Value::String(JsString::from_str(time_zone_name_str(name))),
                )?;
            }
        }
        if let Some(style) = options.date_style {
            borrowed.set(
                PropertyKey::from_str("dateStyle"),
                Value::String(JsString::from_str(style_str(style))),
            )?;
        }
        if let Some(style) = options.time_style {
            borrowed.set(
                PropertyKey::from_str("timeStyle"),
                Value::String(JsString::from_str(style_str(style))),
            )?;
        }
    }
    Ok(Value::Object(object))
}

fn hour_cycle_str(hour_cycle: HourCycleOption) -> &'static str {
    match hour_cycle {
        HourCycleOption::H11 => "h11",
        HourCycleOption::H12 => "h12",
        HourCycleOption::H23 => "h23",
        HourCycleOption::H24 => "h24",
    }
}

fn component_str(length: ComponentLength) -> &'static str {
    match length {
        ComponentLength::Numeric => "numeric",
        ComponentLength::TwoDigit => "2-digit",
        ComponentLength::Long => "long",
        ComponentLength::Short => "short",
        ComponentLength::Narrow => "narrow",
    }
}

fn style_str(style: Style) -> &'static str {
    match style {
        Style::Full => "full",
        Style::Long => "long",
        Style::Medium => "medium",
        Style::Short => "short",
    }
}

fn time_zone_name_str(name: TimeZoneName) -> &'static str {
    match name {
        TimeZoneName::Long => "long",
        TimeZoneName::Short => "short",
        TimeZoneName::ShortOffset => "shortOffset",
        TimeZoneName::LongOffset => "longOffset",
        TimeZoneName::ShortGeneric => "shortGeneric",
        TimeZoneName::LongGeneric => "longGeneric",
    }
}

/// Coerces an ECMA-402 Date argument (epoch milliseconds Number) to a
/// number. Per ECMA-402 `FormatDateTime`, a missing or `undefined` argument
/// means the current time (`%Date.now%`); the engine's Date builtin supplies
/// the same epoch milliseconds from the system clock. Any other value goes
/// through `ToNumber`, and a non-finite result is the Invalid time value
/// `RangeError`. `TimeClip` (the ±8.64e15 ms bound and truncation toward
/// zero) and zone conversion are applied in the service layer.
fn value_to_millis(vm: &mut Vm, value: Option<&Value>) -> Result<f64, JsError> {
    let milliseconds = match value {
        None | Some(Value::Undefined) => current_time_millis(),
        Some(value) => vm.to_number(value)?,
    };
    if !milliseconds.is_finite() {
        return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
            "Invalid time value".into(),
        )));
    }
    Ok(milliseconds)
}

/// Current time as epoch milliseconds, matching `Date.now`'s source in the
/// Date builtin (`builtins::current_date_time_milliseconds`).
fn current_time_millis() -> f64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as f64,
        Err(error) => -(error.duration().as_millis() as f64),
    }
}

/// ECMA-402 formatRange / formatRangeToParts: a `TypeError` is thrown when
/// either endpoint is absent or `undefined`, before any `ToNumber` coercion
/// runs on the other endpoint (the undefined checks precede
/// `ToNumber(startDate)` / `ToNumber(endDate)`).
fn check_range_arguments_defined(arguments: &[Value]) -> Result<(), JsError> {
    let is_undefined = |value: Option<&Value>| matches!(value, None | Some(Value::Undefined));
    if is_undefined(arguments.first()) || is_undefined(arguments.get(1)) {
        return Err(JsError::type_error("startDate or endDate is undefined"));
    }
    Ok(())
}

/// ECMA-402 formatRange / formatRangeToParts date coercion: an absent or
/// `undefined` endpoint is the specified `TypeError`; a non-finite numeric
/// value (NaN/Infinity) is the `RangeError` Invalid time value raised by the
/// service layer.
fn range_value_to_millis(vm: &mut Vm, value: Option<&Value>, name: &str) -> Result<f64, JsError> {
    let value = match value {
        None | Some(Value::Undefined) => {
            return Err(JsError::type_error(format!("{name} is undefined")));
        }
        Some(value) => value,
    };
    let milliseconds = vm.to_number(value)?;
    if !milliseconds.is_finite() {
        return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
            "Invalid time value".into(),
        )));
    }
    Ok(milliseconds)
}
