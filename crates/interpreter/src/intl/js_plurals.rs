//! `Intl.PluralRules` JS binding.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-033
use crate::error::JsError;
use crate::intl::js_support::{
    coerce_options, create_intl_instance, get_option_string_enum, instance_slot,
    read_locale_matcher, register, to_js_error, with_registered,
};
use crate::intl::number::{NumberFormatOptions, NumberNotation, RoundingMode};
use crate::intl::plurals::{IntlPluralRules, PluralCategory, PluralRuleKind};
use crate::object::PropertyKey;
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static PLURALS_REGISTRY: std::cell::RefCell<Vec<Option<IntlPluralRules>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn plural_rules_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: a modern Intl constructor called without `new`
    // (NewTarget undefined) is the specified TypeError.
    let Some(new_target) = vm.constructing_new_target() else {
        return Err(JsError::type_error(
            "Constructor Intl.PluralRules requires 'new'",
        ));
    };
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(NewTarget,
    // "%Intl.PluralRules.prototype%").
    let object = create_intl_instance(vm, this, "PluralRules")?;
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let coerced = coerce_options(vm, arguments.get(1))?;
    let options_arg = Some(&coerced);
    let matcher = read_locale_matcher(vm, options_arg)?;
    let resolved =
        super::locale::resolve_locale(&requested, matcher, &[], &[], |_, _| Ok(Vec::new()))
            .map_err(to_js_error)?;
    let locale = resolved.locale;
    let mut options = NumberFormatOptions::default();
    options.locale = locale.clone();
    let kind = match read_enum_option(vm, options_arg, "type", &["cardinal", "ordinal"])?.as_deref()
    {
        None | Some("cardinal") => PluralRuleKind::Cardinal,
        Some("ordinal") => PluralRuleKind::Ordinal,
        Some(_) => unreachable!("type option was validated above"),
    };
    let notation_compact = match read_enum_option(
        vm,
        options_arg,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
    )?
    .as_deref()
    {
        None | Some("standard") => {
            options.notation = NumberNotation::Standard;
            false
        }
        Some("scientific") => {
            options.notation = NumberNotation::Scientific;
            false
        }
        Some("engineering") => {
            options.notation = NumberNotation::Engineering;
            false
        }
        Some("compact") => {
            options.notation = NumberNotation::CompactShort;
            true
        }
        Some(_) => unreachable!("notation option was validated above"),
    };
    if let Some(display) = read_enum_option(vm, options_arg, "compactDisplay", &["short", "long"])?
    {
        options.compact_display = display.clone();
        if notation_compact {
            options.notation = if display == "long" {
                NumberNotation::CompactLong
            } else {
                NumberNotation::CompactShort
            };
        }
    } else if notation_compact {
        options.compact_display = "short".to_owned();
    }
    super::js_number::read_digit_options_into(vm, options_arg, &mut options)?;
    let rules = IntlPluralRules::new_with_options(&locale, kind, options).map_err(to_js_error)?;
    let id = PLURALS_REGISTRY.with(|registry| register(registry, rules));
    super::js_support::set_instance_slot(&object, id, "Intl.PluralRules");
    Ok(Value::Object(object))
}

fn read_enum_option(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
    allowed: &[&str],
) -> Result<Option<String>, JsError> {
    get_option_string_enum(vm, options, name, allowed)
}

pub(crate) fn plural_rules_select(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.PluralRules")?;
    let value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    PLURALS_REGISTRY
        .with(|registry| {
            with_registered(registry, id, "Intl.PluralRules", |rules| {
                rules.select_f64(value)
            })
        })
        .map(|category| Value::String(JsString::from_str(plural_category_str(category))))
}

pub(crate) fn plural_rules_select_range(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.PluralRules")?;
    let start = required_range_argument(vm, arguments.first())?;
    let end = required_range_argument(vm, arguments.get(1))?;
    let category = PLURALS_REGISTRY
        .with(|registry| {
            with_registered(registry, id, "Intl.PluralRules", |rules| {
                rules.select_range(start, end)
            })
        })?
        .map_err(to_js_error)?;
    Ok(Value::String(JsString::from_str(plural_category_str(
        category,
    ))))
}

fn required_range_argument(vm: &mut Vm, argument: Option<&Value>) -> Result<f64, JsError> {
    match argument {
        None | Some(Value::Undefined) => Err(JsError::type_error(
            "Intl.PluralRules selectRange requires start and end arguments",
        )),
        Some(value) => vm.to_number(value),
    }
}

pub(crate) fn plural_rules_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.PluralRules")?;
    let (locale, kind, options, categories) = PLURALS_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.PluralRules", |rules| {
            (
                rules.locale().to_owned(),
                rules.kind(),
                rules.options().clone(),
                rules.categories(),
            )
        })
    })?;
    let values: Vec<Value> = categories
        .into_iter()
        .map(|category| Value::String(JsString::from_str(plural_category_str(category))))
        .collect();
    let categories_array = super::js_support::make_array(vm, values)?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        set_string(&mut borrowed, "locale", &locale)?;
        set_string(
            &mut borrowed,
            "type",
            match kind {
                PluralRuleKind::Cardinal => "cardinal",
                PluralRuleKind::Ordinal => "ordinal",
            },
        )?;
        let notation = match options.notation {
            NumberNotation::Standard => "standard",
            NumberNotation::Scientific => "scientific",
            NumberNotation::Engineering => "engineering",
            NumberNotation::CompactShort | NumberNotation::CompactLong => "compact",
        };
        set_string(&mut borrowed, "notation", notation)?;
        if matches!(
            options.notation,
            NumberNotation::CompactShort | NumberNotation::CompactLong
        ) {
            set_string(&mut borrowed, "compactDisplay", &options.compact_display)?;
        }
        set_number(
            &mut borrowed,
            "minimumIntegerDigits",
            f64::from(options.minimum_integer_digits.unwrap_or(1)),
        )?;
        if options.minimum_significant_digits.is_some() {
            if let Some(value) = options.minimum_significant_digits {
                set_number(&mut borrowed, "minimumSignificantDigits", f64::from(value))?;
            }
            if let Some(value) = options.maximum_significant_digits {
                set_number(&mut borrowed, "maximumSignificantDigits", f64::from(value))?;
            }
        } else {
            if let Some(value) = options.minimum_fraction_digits {
                set_number(&mut borrowed, "minimumFractionDigits", f64::from(value))?;
            }
            if let Some(value) = options.maximum_fraction_digits {
                set_number(&mut borrowed, "maximumFractionDigits", f64::from(value))?;
            }
        }
        borrowed.set(PropertyKey::from_str("pluralCategories"), categories_array)?;
        set_number(
            &mut borrowed,
            "roundingIncrement",
            f64::from(options.rounding_increment),
        )?;
        set_string(
            &mut borrowed,
            "roundingMode",
            match options.rounding_mode {
                RoundingMode::Ceil => "ceil",
                RoundingMode::Floor => "floor",
                RoundingMode::Expand => "expand",
                RoundingMode::Trunc => "trunc",
                RoundingMode::HalfCeil => "halfCeil",
                RoundingMode::HalfFloor => "halfFloor",
                RoundingMode::HalfExpand => "halfExpand",
                RoundingMode::HalfTrunc => "halfTrunc",
                RoundingMode::HalfEven => "halfEven",
            },
        )?;
        set_string(
            &mut borrowed,
            "roundingPriority",
            if options.rounding_priority.is_empty() {
                "auto"
            } else {
                &options.rounding_priority
            },
        )?;
        set_string(
            &mut borrowed,
            "trailingZeroDisplay",
            if options.trailing_zero_display.is_empty() {
                "auto"
            } else {
                &options.trailing_zero_display
            },
        )?;
    }
    Ok(Value::Object(object))
}

fn set_string(object: &mut crate::object::JsObject, key: &str, value: &str) -> Result<(), JsError> {
    object.set(
        PropertyKey::from_str(key),
        Value::String(JsString::from_str(value)),
    )
}

fn set_number(object: &mut crate::object::JsObject, key: &str, value: f64) -> Result<(), JsError> {
    object.set(PropertyKey::from_str(key), Value::Number(value))
}

fn plural_category_str(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}
