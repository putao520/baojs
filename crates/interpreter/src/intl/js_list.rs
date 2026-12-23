//! `Intl.ListFormat` JS binding.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034
use crate::error::JsError;
use crate::intl::js_support::{
    create_intl_instance, instance_slot, option_string, read_locale_matcher, register, to_js_error,
    with_registered,
};
use crate::intl::list::{IntlListFormat, ListFormatOptions, ListStyle, ListType};
use crate::object::PropertyKey;
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static LIST_REGISTRY: std::cell::RefCell<Vec<Option<IntlListFormat>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn list_format_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: a modern Intl constructor called without `new`
    // (NewTarget undefined) is the specified TypeError.
    let Some(new_target) = vm.constructing_new_target() else {
        return Err(JsError::type_error(
            "Constructor Intl.ListFormat requires 'new'",
        ));
    };
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(NewTarget,
    // "%Intl.ListFormat.prototype%").
    let object = create_intl_instance(vm, this, "ListFormat")?;
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    // ECMA-402 Intl.ListFormat step 3: GetOptionsObject(options) throws a
    // TypeError for null and every primitive before any option is read.
    let options = super::js_support::get_options_object(vm, arguments.get(1))?;
    let options_bag = Some(&options);
    let matcher = read_locale_matcher(vm, options_bag)?;
    let list_type = match option_string(vm, options_bag, "type")? {
        None => ListType::Conjunction,
        Some(text) => match text.as_str() {
            "conjunction" => ListType::Conjunction,
            "disjunction" => ListType::Disjunction,
            "unit" => ListType::Unit,
            other => {
                return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                    format!("type `{other}`"),
                )));
            }
        },
    };
    let style = match option_string(vm, options_bag, "style")? {
        None => Some(ListStyle::Long),
        Some(text) => Some(match text.as_str() {
            "long" => ListStyle::Long,
            "short" => ListStyle::Short,
            "narrow" => ListStyle::Narrow,
            other => {
                return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                    format!("style `{other}`"),
                )));
            }
        }),
    };
    // ListFormat has no relevant extension keys: ResolveLocale drops every
    // Unicode extension and falls back to the default locale when none of the
    // requested locales is available.
    let resolved = super::locale::resolve_locale(&requested, matcher, &[], &[], |_, _| {
        Ok::<Vec<Option<String>>, crate::intl::error::IntlError>(Vec::new())
    })
    .map_err(to_js_error)?;
    let formatter = IntlListFormat::new(&resolved.locale, list_type, ListFormatOptions { style })
        .map_err(to_js_error)?;
    let id = LIST_REGISTRY.with(|registry| register(registry, formatter));
    super::js_support::set_instance_slot(&object, id, "Intl.ListFormat");
    Ok(Value::Object(object))
}

pub(crate) fn list_format_format(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.ListFormat")?;
    let items = read_string_list(vm, arguments.first())?;
    let refs: Vec<&str> = items.iter().map(String::as_str).collect();
    let text = LIST_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.ListFormat", |formatter| {
            formatter.format(&refs)
        })
    })?;
    Ok(Value::String(JsString::from_str(&text)))
}

pub(crate) fn list_format_to_parts(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.ListFormat")?;
    let items = read_string_list(vm, arguments.first())?;
    let refs: Vec<&str> = items.iter().map(String::as_str).collect();
    let parts = LIST_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.ListFormat", |formatter| {
            formatter.format_to_parts(&refs)
        })
    })?;
    let mut values = Vec::with_capacity(parts.len());
    for part in parts {
        values.push(super::js_support::make_part(
            vm,
            part.part_type,
            &part.value,
        )?);
    }
    super::js_support::make_array(vm, values)
}

pub(crate) fn list_format_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.ListFormat")?;
    let (locale, list_type, style) = LIST_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.ListFormat", |formatter| {
            (
                formatter.locale().to_owned(),
                formatter.list_type(),
                formatter.style(),
            )
        })
    })?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        // Property order per ECMA-402 Intl.ListFormat.prototype.resolvedOptions:
        // locale, type, style.
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("locale"),
            Value::String(JsString::from_str(&locale)),
        )?;
        borrowed.set(
            PropertyKey::from_str("type"),
            Value::String(JsString::from_str(match list_type {
                ListType::Conjunction => "conjunction",
                ListType::Disjunction => "disjunction",
                ListType::Unit => "unit",
            })),
        )?;
        borrowed.set(
            PropertyKey::from_str("style"),
            Value::String(JsString::from_str(match style {
                ListStyle::Long => "long",
                ListStyle::Short => "short",
                ListStyle::Narrow => "narrow",
            })),
        )?;
    }
    Ok(Value::Object(object))
}

/// ECMA-402 StringListFromIterable (§9.2.4): reads an iterable through the
/// iteration protocol. `undefined` (absent or explicit) is the empty list;
/// every produced value must be a String (no ToString coercion) or a TypeError
/// is thrown after closing the iterator through its `return` method.
fn read_string_list(vm: &mut Vm, value: Option<&Value>) -> Result<Vec<String>, JsError> {
    let Some(iterable) = value else {
        return Ok(Vec::new());
    };
    if matches!(iterable, Value::Undefined) {
        return Ok(Vec::new());
    }
    let iterator_key = PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator());
    let method = vm.get_property_trap_aware(iterable, &iterator_key)?;
    if method.is_nullish() {
        return Err(JsError::type_error(format!(
            "{} is not iterable",
            iterable.type_of()
        )));
    }
    if !method.is_callable() {
        return Err(JsError::type_error("iterator method is not a function"));
    }
    let iterator = vm.call_sync(&method, iterable.clone(), Vec::new())?;
    if iterator.is_primitive() {
        return Err(JsError::type_error(
            "Result of the Symbol.iterator method is not an object",
        ));
    }
    let next_key = PropertyKey::from_str("next");
    let done_key = PropertyKey::from_str("done");
    let value_key = PropertyKey::from_str("value");
    let next_method = vm.get_property_trap_aware(&iterator, &next_key)?;
    if !next_method.is_callable() {
        return Err(JsError::type_error("iterator.next is not a function"));
    }
    let mut items = Vec::new();
    loop {
        let result = vm.call_sync(&next_method, iterator.clone(), Vec::new())?;
        if result.is_primitive() {
            return Err(JsError::type_error("Iterator result is not an object"));
        }
        if vm.get_property_trap_aware(&result, &done_key)?.to_boolean() {
            break;
        }
        let next_value = vm.get_property_trap_aware(&result, &value_key)?;
        let Value::String(text) = next_value else {
            close_iterator_for_throw(vm, &iterator);
            return Err(JsError::type_error("Iterator value is not a string"));
        };
        items.push(text.to_lossy_string());
    }
    Ok(items)
}

/// IteratorClose(iteratorRecord, ThrowCompletion(TypeError)): invokes the
/// iterator's `return` method when present and callable; because the pending
/// completion is a throw, any error or non-object result from `return` is
/// ignored so the original TypeError surfaces (ECMA-262 §7.4.6 steps 3-4).
fn close_iterator_for_throw(vm: &mut Vm, iterator: &Value) {
    let key = PropertyKey::from_str("return");
    let Ok(method) = vm.get_property_trap_aware(iterator, &key) else {
        return;
    };
    if method.is_nullish() || !method.is_callable() {
        return;
    }
    let _ = vm.call_sync(&method, iterator.clone(), Vec::new());
}
