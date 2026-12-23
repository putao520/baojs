//! `Intl.Collator` JS binding.
//!
//! Option reading and validation follow ECMA-402 §10.1.1 InitializeCollator and
//! §9.2.8 ResolveOptions: `usage`, `localeMatcher`, the Resolution Option
//! Descriptors in order (`collation`, `numeric`, `caseFirst`), `sensitivity`,
//! then `ignorePunctuation` (node v26.13.1 getter-order oracle).
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-032
use crate::error::JsError;
use crate::intl::collator::{
    CollatorCaseFirst, CollatorOptionRequest, CollatorSensitivity, CollatorUsage, IntlCollator,
    validate_collation_option,
};
use crate::intl::error::IntlError;
use crate::intl::js_support::{
    cached_bound_function, coerce_options, create_intl_instance, create_intl_instance_call,
    instance_slot, option_boolean, option_string, read_locale_matcher, register, to_js_error,
    with_registered,
};
use crate::object::PropertyKey;
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static COLLATOR_REGISTRY: std::cell::RefCell<Vec<Option<IntlCollator>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn collator_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: Intl.Collator is a legacy constructor — it is
    // callable without `new`, in which case NewTarget is undefined and the
    // active function object is the default constructor. ECMA-402 §10.1.1 has
    // no ChainCollator step (unlike NumberFormat/DateTimeFormat), so `this` is
    // always ignored and a fresh instance is returned.
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(newTarget,
    // "%Intl.Collator.prototype%"). Under a plain call NewTarget is undefined
    // and the active function object's `.prototype` is the intrinsic one.
    let object = match vm.constructing_new_target() {
        Some(new_target) => create_intl_instance(vm, this, "Collator")?,
        None => create_intl_instance_call(vm, "Collator")?,
    };
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let options = read_collator_options(vm, arguments.get(1))?;
    let collator = IntlCollator::from_request(&requested, &options).map_err(to_js_error)?;
    let id = COLLATOR_REGISTRY.with(|registry| register(registry, collator));
    super::js_support::set_instance_slot(&object, id, "Intl.Collator");
    Ok(Value::Object(object))
}

/// Reads the Collator options bag in ECMA-402 §10.1.1 observable order:
/// `usage` (default "sort"), `localeMatcher`, `collation` (validated against
/// the Unicode `type` nonterminal immediately), `numeric` (ToBoolean),
/// `caseFirst`, `sensitivity`, `ignorePunctuation` (ToBoolean). Each option is
/// absent (`None`) when its value is `undefined`, so ResolveLocale can keep an
/// extension value intact.
fn read_collator_options(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<CollatorOptionRequest, JsError> {
    // CoerceOptionsToObject precedes the first option read.
    let coerced = coerce_options(vm, options)?;
    let options = Some(&coerced);

    let usage = match option_string(vm, options, "usage")? {
        None => CollatorUsage::Sort,
        Some(text) => parse_usage(&text)?,
    };
    let locale_matcher = read_locale_matcher(vm, options)?;
    let collation = match option_string(vm, options, "collation")? {
        None => None,
        Some(raw) => {
            validate_collation_option(&raw).map_err(to_js_error)?;
            Some(raw)
        }
    };
    let numeric = option_boolean(vm, options, "numeric")?;
    let case_first = match option_string(vm, options, "caseFirst")? {
        None => None,
        Some(text) => Some(parse_case_first(&text)?),
    };
    let sensitivity = match option_string(vm, options, "sensitivity")? {
        None => None,
        Some(text) => Some(parse_sensitivity(&text)?),
    };
    let ignore_punctuation = option_boolean(vm, options, "ignorePunctuation")?;

    Ok(CollatorOptionRequest {
        locale_matcher,
        usage,
        sensitivity,
        numeric,
        case_first,
        ignore_punctuation,
        collation,
    })
}

fn parse_usage(text: &str) -> Result<CollatorUsage, JsError> {
    match text {
        "sort" => Ok(CollatorUsage::Sort),
        "search" => Ok(CollatorUsage::Search),
        other => Err(to_js_error(IntlError::InvalidValue(format!(
            "usage `{other}`"
        )))),
    }
}

fn parse_case_first(text: &str) -> Result<CollatorCaseFirst, JsError> {
    match text {
        "upper" => Ok(CollatorCaseFirst::Upper),
        "lower" => Ok(CollatorCaseFirst::Lower),
        "false" => Ok(CollatorCaseFirst::False),
        other => Err(to_js_error(IntlError::InvalidValue(format!(
            "caseFirst `{other}`"
        )))),
    }
}

fn parse_sensitivity(text: &str) -> Result<CollatorSensitivity, JsError> {
    match text {
        "base" => Ok(CollatorSensitivity::Base),
        "accent" => Ok(CollatorSensitivity::Accent),
        "case" => Ok(CollatorSensitivity::Case),
        "variant" => Ok(CollatorSensitivity::Variant),
        other => Err(to_js_error(IntlError::InvalidValue(format!(
            "sensitivity `{other}`"
        )))),
    }
}

pub(crate) fn collator_compare_getter(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let function_prototype = vm.realm_function_prototype();
    cached_bound_function(
        this,
        "Intl.Collator",
        "\u{0}baojs-intl-bound-compare",
        collator_compare,
        2.0,
        &function_prototype,
    )
}

pub(crate) fn collator_compare(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.Collator")?;
    let left = vm
        .to_string(arguments.first().unwrap_or(&Value::Undefined))?
        .to_lossy_string();
    let right = vm
        .to_string(arguments.get(1).unwrap_or(&Value::Undefined))?
        .to_lossy_string();
    COLLATOR_REGISTRY
        .with(|registry| {
            with_registered(registry, id, "Intl.Collator", |collator| {
                collator.compare(&left, &right)
            })
        })
        .map(|ordering| Value::Number(ordering_to_number(ordering)))
}

fn ordering_to_number(ordering: std::cmp::Ordering) -> f64 {
    match ordering {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    }
}

pub(crate) fn collator_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.Collator")?;
    let (locale, resolved_collation, options) = COLLATOR_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.Collator", |collator| {
            (
                collator.resolved_locale().to_owned(),
                collator.resolved_collation().to_owned(),
                collator.requested_options().clone(),
            )
        })
    })?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        // Property order per ECMA-402 §10.3.2 (Table 3): locale, usage,
        // sensitivity, ignorePunctuation, collation, numeric, caseFirst.
        // Every value is the resolved value computed at construction time
        // (ResolveLocale + locale data defaults), never the raw request.
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("locale"),
            Value::String(JsString::from_str(&locale)),
        )?;
        borrowed.set(
            PropertyKey::from_str("usage"),
            Value::String(JsString::from_str(options.usage.as_str())),
        )?;
        borrowed.set(
            PropertyKey::from_str("sensitivity"),
            Value::String(JsString::from_str(options.sensitivity.as_str())),
        )?;
        borrowed.set(
            PropertyKey::from_str("ignorePunctuation"),
            Value::Boolean(options.ignore_punctuation),
        )?;
        borrowed.set(
            PropertyKey::from_str("collation"),
            Value::String(JsString::from_str(&resolved_collation)),
        )?;
        borrowed.set(
            PropertyKey::from_str("numeric"),
            Value::Boolean(options.numeric),
        )?;
        borrowed.set(
            PropertyKey::from_str("caseFirst"),
            Value::String(JsString::from_str(options.case_first.as_str())),
        )?;
    }
    Ok(Value::Object(object))
}
