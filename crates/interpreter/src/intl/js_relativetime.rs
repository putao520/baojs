//! `Intl.RelativeTimeFormat` JS binding.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034
use crate::error::JsError;
use crate::intl::js_support::{
    create_intl_instance, instance_slot, option_string, read_locale_matcher, register, to_js_error,
    with_registered,
};
use crate::intl::relativetime::{RelativeTimeFormat, RelativeTimeStyle, RelativeTimeUnit};
use crate::object::PropertyKey;
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static RELATIVE_REGISTRY: std::cell::RefCell<Vec<Option<RelativeTimeFormat>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn relative_time_format_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: a modern Intl constructor called without `new`
    // (NewTarget undefined) is the specified TypeError.
    let Some(new_target) = vm.constructing_new_target() else {
        return Err(JsError::type_error(
            "Constructor Intl.RelativeTimeFormat requires 'new'",
        ));
    };
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(NewTarget,
    // "%Intl.RelativeTimeFormat.prototype%").
    let object = create_intl_instance(vm, this, "RelativeTimeFormat")?;
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let options = arguments.get(1);
    let matcher = read_locale_matcher(vm, options)?;
    let numbering_system = match option_string(vm, options, "numberingSystem")? {
        None => None,
        Some(text) => {
            super::locale::validate_unicode_type_option("numberingSystem", &text)
                .map_err(to_js_error)?;
            Some(text)
        }
    };
    let style = match option_string(vm, options, "style")? {
        None => RelativeTimeStyle::Long,
        Some(text) => RelativeTimeStyle::parse(&text).ok_or_else(|| {
            to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
                "style `{text}`"
            )))
        })?,
    };
    let numeric_auto = match option_string(vm, options, "numeric")? {
        None => false,
        Some(text) => match text.as_str() {
            "always" => false,
            "auto" => true,
            other => {
                return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                    format!("numeric `{other}`"),
                )));
            }
        },
    };
    let resolved = super::relativetime::resolve_relative_time_locale(
        &requested,
        matcher,
        numbering_system.as_deref(),
    )
    .map_err(to_js_error)?;
    let formatter = RelativeTimeFormat::from_resolved(
        &resolved.locale,
        style,
        numeric_auto,
        &resolved.numbering_system,
    )
    .map_err(to_js_error)?;
    let id = RELATIVE_REGISTRY.with(|registry| register(registry, formatter));
    super::js_support::set_instance_slot(&object, id, "Intl.RelativeTimeFormat");
    Ok(Value::Object(object))
}

pub(crate) fn relative_time_format_format(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.RelativeTimeFormat")?;
    let value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let unit_text = vm
        .to_string(arguments.get(1).unwrap_or(&Value::Undefined))?
        .to_lossy_string();
    let unit = RelativeTimeUnit::parse(&unit_text).ok_or_else(|| {
        to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
            "unit `{unit_text}`"
        )))
    })?;
    let text = RELATIVE_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.RelativeTimeFormat", |formatter| {
            formatter.format(value, unit)
        })
    })??;
    Ok(Value::String(JsString::from_str(&text)))
}

pub(crate) fn relative_time_format_to_parts(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 PartitionRelativeTimePattern: ToNumber(value) then
    // ToString(unit), and the service layer owns the part decomposition
    // (`literal`, `integer`, `group`, `decimal`, `fraction`, with `unit`
    // carried on numeric entries per FormatRelativeTimeToParts).
    let id = instance_slot(this, "Intl.RelativeTimeFormat")?;
    let value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let unit_text = vm
        .to_string(arguments.get(1).unwrap_or(&Value::Undefined))?
        .to_lossy_string();
    let unit = RelativeTimeUnit::parse(&unit_text).ok_or_else(|| {
        to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
            "unit `{unit_text}`"
        )))
    })?;
    let parts = RELATIVE_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.RelativeTimeFormat", |formatter| {
            formatter.format_to_parts(value, unit)
        })
    })??;
    let mut values = Vec::with_capacity(parts.len());
    for part in parts {
        values.push(super::js_support::make_part_with_unit(
            vm,
            part.part_type,
            &part.value,
            part.unit.as_deref(),
        )?);
    }
    super::js_support::make_array(vm, values)
}

pub(crate) fn relative_time_format_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.RelativeTimeFormat")?;
    let formatter = RELATIVE_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.RelativeTimeFormat", |formatter| {
            formatter.clone()
        })
    })?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        // Property order per ECMA-402 Intl.RelativeTimeFormat.prototype.resolvedOptions:
        // locale, style, numeric, numberingSystem.
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("locale"),
            Value::String(JsString::from_str(&formatter.locale)),
        )?;
        borrowed.set(
            PropertyKey::from_str("style"),
            Value::String(JsString::from_str(match formatter.style {
                RelativeTimeStyle::Long => "long",
                RelativeTimeStyle::Short => "short",
                RelativeTimeStyle::Narrow => "narrow",
            })),
        )?;
        borrowed.set(
            PropertyKey::from_str("numeric"),
            Value::String(JsString::from_str(if formatter.numeric_auto {
                "auto"
            } else {
                "always"
            })),
        )?;
        borrowed.set(
            PropertyKey::from_str("numberingSystem"),
            Value::String(JsString::from_str(&formatter.numbering_system)),
        )?;
    }
    Ok(Value::Object(object))
}
