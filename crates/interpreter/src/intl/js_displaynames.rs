//! `Intl.DisplayNames` JS binding.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034
use crate::error::JsError;
use crate::intl::displaynames::{
    DisplayNames, DisplayNamesFallback, DisplayNamesLanguageDisplay, DisplayNamesStyle,
    DisplayNamesType,
};
use crate::intl::js_support::{
    create_intl_instance, instance_slot, option_string, read_locale_matcher, register, to_js_error,
    with_registered,
};
use crate::object::PropertyKey;
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static DISPLAY_REGISTRY: std::cell::RefCell<Vec<Option<DisplayNames>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn display_names_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: a modern Intl constructor called without `new`
    // (NewTarget undefined) is the specified TypeError.
    let Some(new_target) = vm.constructing_new_target() else {
        return Err(JsError::type_error(
            "Constructor Intl.DisplayNames requires 'new'",
        ));
    };
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(NewTarget,
    // "%Intl.DisplayNames.prototype%").
    let object = create_intl_instance(vm, this, "DisplayNames")?;
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let options = arguments.get(1);
    // Option getter order per ECMA-402 §12.1.1: localeMatcher, style, type,
    // fallback, languageDisplay.
    let matcher = read_locale_matcher(vm, options)?;
    let style = match option_string(vm, options, "style")? {
        None => DisplayNamesStyle::Long,
        Some(text) => DisplayNamesStyle::parse(&text).ok_or_else(|| {
            to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
                "style `{text}`"
            )))
        })?,
    };
    // `type` is required; a missing or invalid value is the specified
    // TypeError / RangeError.
    let type_text = match option_string(vm, options, "type")? {
        Some(text) => text,
        None => {
            return Err(JsError::type_error(
                "Intl.DisplayNames requires a `type` option",
            ));
        }
    };
    let kind = DisplayNamesType::parse(&type_text).ok_or_else(|| {
        to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
            "type `{type_text}`"
        )))
    })?;
    let fallback = match option_string(vm, options, "fallback")? {
        None => DisplayNamesFallback::Code,
        Some(text) => match text.as_str() {
            "code" => DisplayNamesFallback::Code,
            "none" => DisplayNamesFallback::None,
            other => {
                return Err(to_js_error(crate::intl::error::IntlError::InvalidValue(
                    format!("fallback `{other}`"),
                )));
            }
        },
    };
    // `languageDisplay` is validated for every type; its slot is only set
    // when type is "language" (ECMA-402 InitializeDisplayNames).
    let language_display = match option_string(vm, options, "languageDisplay")? {
        None => DisplayNamesLanguageDisplay::Dialect,
        Some(text) => DisplayNamesLanguageDisplay::parse(&text).ok_or_else(|| {
            to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
                "languageDisplay `{text}`"
            )))
        })?,
    };
    // DisplayNames has no relevant extension keys: ResolveLocale drops every
    // Unicode extension and falls back to the default locale when none of the
    // requested locales is available.
    let resolved = super::locale::resolve_locale(&requested, matcher, &[], &[], |_, _| {
        Ok::<Vec<Option<String>>, crate::intl::error::IntlError>(Vec::new())
    })
    .map_err(to_js_error)?;
    let display = DisplayNames::new_with_language_display(
        resolved.locale,
        kind,
        style,
        fallback,
        language_display,
    );
    let id = DISPLAY_REGISTRY.with(|registry| register(registry, display));
    super::js_support::set_instance_slot(&object, id, "Intl.DisplayNames");
    Ok(Value::Object(object))
}

pub(crate) fn display_names_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.DisplayNames")?;
    let code = vm
        .to_string(arguments.first().unwrap_or(&Value::Undefined))?
        .to_lossy_string();
    let name = DISPLAY_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.DisplayNames", |display| {
            display.of(&code)
        })
    })??;
    Ok(match name {
        Some(text) => Value::String(JsString::from_str(&text)),
        None => Value::Undefined,
    })
}

pub(crate) fn display_names_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.DisplayNames")?;
    let display = DISPLAY_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.DisplayNames", |display| display.clone())
    })?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        // Property order per ECMA-402 §12.3.2: locale, style, type, fallback,
        // then languageDisplay only for type "language".
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("locale"),
            Value::String(JsString::from_str(&display.locale)),
        )?;
        borrowed.set(
            PropertyKey::from_str("style"),
            Value::String(JsString::from_str(match display.style {
                DisplayNamesStyle::Long => "long",
                DisplayNamesStyle::Short => "short",
                DisplayNamesStyle::Narrow => "narrow",
            })),
        )?;
        borrowed.set(
            PropertyKey::from_str("type"),
            Value::String(JsString::from_str(display.kind.as_str())),
        )?;
        borrowed.set(
            PropertyKey::from_str("fallback"),
            Value::String(JsString::from_str(match display.fallback {
                DisplayNamesFallback::Code => "code",
                DisplayNamesFallback::None => "none",
            })),
        )?;
        if let Some(language_display) = display.language_display {
            borrowed.set(
                PropertyKey::from_str("languageDisplay"),
                Value::String(JsString::from_str(language_display.as_str())),
            )?;
        }
    }
    Ok(Value::Object(object))
}
