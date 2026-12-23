//! JS-binding support layer for the Intl namespace: per-kind instance
//! registries, receiver extraction, option-bag reads and `IntlError` →
//! `JsError` translation.
//!
//! ECMA-402 instances are ordinary objects whose behaviour is defined by
//! internal slots. This engine stores a hidden numeric registry id plus the
//! instance's kind under sentinel keys (values beginning with U+0000 are not
//! source-addressable and are filtered from own-key enumeration); the Rust
//! formatter lives in a thread-local registry. `instance_slot` checks both the
//! registry id and the kind so a receiver without the matching internal slot
//! (including another Intl instance kind) is the specified TypeError.
//! Registry entries are not reclaimed when the JS object is collected:
//! formatters own ICU4X data payloads and are cheap to rebuild, but a
//! long-lived heap of discarded Intl objects would retain them. This is
//! registered as a known P1 limitation, not papered over.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-029
use std::cell::RefCell;

use crate::error::JsError;
use crate::intl::error::IntlError;
use crate::intl::locale::LocaleMatcher;
use crate::object::{
    JsObject, ObjectRef, PropertyAccessor, PropertyAttributes, PropertyKey, define_with_attributes,
};
use crate::string::JsString;
use crate::value::{JsFunction, JsSymbol, NativeFunction, Value};
use crate::vm::{RealmSnapshot, Vm};

/// Hidden own-property key carrying an instance's registry id. The leading
/// U+0000 keeps the spelling outside the identifier grammar, so no source
/// code can address it.
pub(crate) const INTL_SLOT_KEY: &str = "\u{0}baojs-intl-slot";

/// Hidden own-property key carrying the instance's internal-slot kind (e.g.
/// `"Intl.Locale"`). Brand checks require both the registry id and this tag.
pub(crate) const INTL_KIND_KEY: &str = "\u{0}baojs-intl-kind";

/// `%Intl%.[[FallbackSymbol]]`'s `[[Description]]`.
pub(crate) const FALLBACK_SYMBOL_DESCRIPTION: &str = "IntlLegacyConstructedSymbol";

// ---------------------------------------------------------------------------
// REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor / GetPrototypeFromConstructor
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-037 the realm snapshot of the active native callee's realm
/// (falling back to the current VM realm when no native callee is recorded).
/// Used to resolve `%Intl.<name>%`, `%Intl.<name>.prototype%` and
/// `%Intl%.[[FallbackSymbol]]` independently of mutable global properties and
/// across realms.
pub(crate) fn active_realm_snapshot(vm: &Vm) -> Result<RealmSnapshot, JsError> {
    vm.active_native_realm()
}

/// ECMA-402 OrdinaryCreateFromConstructor(NewTarget, "%Intl.<name>.Prototype%"):
/// the VM construct path performed the single `Get(NewTarget, "prototype")`
/// (`GetPrototypeFromConstructor`) and exposes its raw result through
/// `constructing_new_target_prototype`. An object or function result is the
/// instance prototype verbatim (including an explicit `%Object.prototype%` and
/// a function-valued prototype keeping strict identity); a non-object result
/// falls back to `GetFunctionRealm(NewTarget)`'s intrinsic
/// `%Intl.<name>.prototype%`. No second `Get` is issued, so getter/Proxy traps
/// observe exactly one `"prototype"` read.
///
/// The VM receiver (`this`) was allocated by `GetPrototypeFromConstructor`
/// with the shared prototype edge already set for object/function results; for
/// the non-object fallback the prototype is corrected to the realm intrinsic
/// here, preserving the instance identity the VM handed to the constructor.
pub(crate) fn create_intl_instance(
    vm: &mut Vm,
    this: Option<&Value>,
    name: &str,
) -> Result<ObjectRef, JsError> {
    let resolved = crate::builtins::ordinary_create_from_constructor(vm, |snapshot| {
        snapshot.prototype(name).ok_or_else(|| {
            JsError::internal(format!(
                "GetFunctionRealm(NewTarget) has no registered `{name}` prototype"
            ))
        })
    })?
    .ok_or_else(|| {
        JsError::internal(
            "Intl constructor reached OrdinaryCreateFromConstructor without the native construct target",
        )
    })?;
    if let Some(Value::Object(receiver)) = this {
        let same = receiver
            .borrow()
            .prototype
            .as_ref()
            .is_some_and(|existing| existing.same(&resolved));
        if !same {
            crate::object::JsObject::assign_prototype(&receiver, Some(resolved));
        }
        return Ok(receiver.clone());
    }
    let object = JsObject::new_with_shared_prototype(Some(resolved));
    crate::gc::register_object(&object);
    Ok(object)
}

/// Creates an Intl instance rooted at the active constructor's realm intrinsic
/// `Intl.<name>.prototype`. Used by the legacy constructors when called without
/// `new` (NewTarget undefined ⇒ active function object ⇒ its `.prototype`).
pub(crate) fn create_intl_instance_call(vm: &mut Vm, name: &str) -> Result<ObjectRef, JsError> {
    let snapshot = active_realm_snapshot(vm)?;
    let prototype = snapshot.prototype(name).ok_or_else(|| {
        JsError::internal(format!(
            "realm Intl namespace is missing the `{name}` prototype"
        ))
    })?;
    let object = JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    Ok(object)
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-037 AC3: %Intl%.[[FallbackSymbol]] + ChainX / UnwrapX
// ---------------------------------------------------------------------------

/// Registers the realm's `[[FallbackSymbol]]` (ECMA-402 §9.1.1.1): a fresh
/// `%Symbol%` per realm whose [[Description]] is `"IntlLegacyConstructedSymbol"`.
/// The symbol lives in the VM realm registry (an internal slot, not a property),
/// so it is invisible to `Reflect.ownKeys` / `getOwnPropertyNames` and cannot
/// be read or overwritten through any JS string key.
pub(crate) fn install_fallback_symbol(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let symbol = JsSymbol::new(Some(JsString::from_str(FALLBACK_SYMBOL_DESCRIPTION)));
    crate::vm::register_intl_realm(global, object_prototype, function_prototype, symbol);
}

/// Reads the active realm's `%Intl%.[[FallbackSymbol]]`.
pub(crate) fn fallback_symbol(vm: &Vm) -> Result<JsSymbol, JsError> {
    Ok(active_realm_snapshot(vm)?.fallback_symbol.clone())
}

/// Resolves a realm-internal Intl prototype registered under `name` in the
/// active native callee's realm (`%Segments.prototype%`,
/// `%SegmentIterator.prototype%`; installed by `js_install` with
/// `vm::register_intl_prototype`). The lookup uses the intrinsic registry and
/// never the mutable global `Intl` namespace properties.
pub(crate) fn realm_prototype(vm: &Vm, name: &str) -> Result<ObjectRef, JsError> {
    let snapshot = active_realm_snapshot(vm)?;
    snapshot.prototype(name).ok_or_else(|| {
        JsError::internal(format!(
            "realm Intl namespace is missing the `{name}` prototype"
        ))
    })
}

/// ECMA-402 ChainNumberFormat / ChainDateTimeFormat (§9.2.1.4 / §9.2.1.5):
/// called without `new` (`new_target` is `None`), if `OrdinaryHasInstance(%Name%,
/// this)` holds, `this` receives a non-writable, non-enumerable,
/// non-configurable own `%Intl%.[[FallbackSymbol]]` property whose value is the
/// freshly built instance, and `this` is returned. A second call on the same
/// `this` re-defines the non-configurable symbol property, which is the
/// `DefinePropertyOrThrow` TypeError. Otherwise the new instance is returned
/// unchanged. Under `new` / `Reflect.construct` (`new_target` present) the
/// instance is returned directly with no Chain step.
pub(crate) fn chain_legacy_instance(
    vm: &mut Vm,
    new_target: Option<&Value>,
    this: Option<&Value>,
    instance: &ObjectRef,
    constructor_name: &str,
) -> Result<Value, JsError> {
    if new_target.is_some() {
        return Ok(Value::Object(instance.clone()));
    }
    let Some(this_value) = this.cloned() else {
        return Ok(Value::Object(instance.clone()));
    };
    if !matches!(
        this_value,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    ) {
        return Ok(Value::Object(instance.clone()));
    }
    let constructor = Value::Function(resolve_constructor_value(vm, constructor_name)?);
    if !vm.ordinary_has_instance(&constructor, &this_value)? {
        return Ok(Value::Object(instance.clone()));
    }
    let symbol = fallback_symbol(vm)?;
    define_fallback_property(vm, &this_value, &symbol, Value::Object(instance.clone()))?;
    Ok(this_value)
}

/// `DefinePropertyOrThrow(this, %Intl%.[[FallbackSymbol]], PropertyDescriptor{
/// [[Value]]: instance, [[Writable]]: false, [[Enumerable]]: false,
/// [[Configurable]]: false })`. Uses the shared `[[DefineOwnProperty]]`
/// internal operation (ordinary objects, functions, nested Proxy targets and
/// `defineProperty` traps all share the same invariants and trap order).
fn define_fallback_property(
    vm: &mut Vm,
    target: &Value,
    symbol: &JsSymbol,
    instance: Value,
) -> Result<(), JsError> {
    let descriptor = crate::builtins::DescriptorInput {
        value: Some(instance),
        writable: Some(false),
        enumerable: Some(false),
        configurable: Some(false),
        get: None,
        set: None,
    };
    let key = PropertyKey::Symbol(symbol.clone());
    if crate::builtins::define_own_property_value(vm, target, &key, &descriptor)? {
        Ok(())
    } else {
        Err(JsError::type_error(
            "Cannot redefine property: Symbol(IntlLegacyConstructedSymbol)",
        ))
    }
}

/// ECMA-402 UnwrapNumberFormat / UnwrapDateTimeFormat: when the receiver
/// lacks the matching internal slot and `OrdinaryHasInstance(%Intl.<name>%,
/// receiver)` is true, read `%Intl%.[[FallbackSymbol]]` through the trap-aware
/// `Get` path and use that value; otherwise return the receiver unchanged (the
/// caller's `RequireInternalSlot` reports the TypeError). The
/// `OrdinaryHasInstance` gate is load-bearing: a non-instance receiver does not
/// observe the symbol `Get` (Node v26 oracle; Proxy `get` trap would otherwise
/// fire).
pub(crate) fn unwrap_legacy(
    vm: &mut Vm,
    this: Option<&Value>,
    kind: &str,
) -> Result<Option<Value>, JsError> {
    if try_instance_slot(this, kind).is_some() {
        return Ok(this.cloned());
    }
    let Some(this_value) = this.cloned() else {
        return Ok(this.cloned());
    };
    if !matches!(
        this_value,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    ) {
        return Ok(this.cloned());
    }
    let name = kind.strip_prefix("Intl.").unwrap_or(kind);
    let constructor = Value::Function(resolve_constructor_value(vm, name)?);
    if !vm.ordinary_has_instance(&constructor, &this_value)? {
        return Ok(Some(this_value));
    }
    let symbol = fallback_symbol(vm)?;
    let wrapper = vm.get_property_trap_aware(&this_value, &PropertyKey::Symbol(symbol))?;
    Ok(Some(wrapper))
}

/// Resolves `%Intl.<name>%` from the active realm's registered intrinsic
/// constructors (independent of the mutable global `Intl.<name>` property),
/// used by the legacy Chain step's `OrdinaryHasInstance(%Intl.<name>%, this)`
/// check. Reads the intrinsic directly (no `Symbol.hasInstance` lookup),
/// matching the spec's requirement that `constructor-no-instanceof.js`
/// observes no user hook.
fn resolve_constructor_value(
    vm: &mut Vm,
    name: &str,
) -> Result<crate::value::FunctionRef, JsError> {
    let snapshot = active_realm_snapshot(vm)?;
    snapshot
        .constructor(name)
        .ok_or_else(|| JsError::internal(format!("Intl realm is missing `{name}`")))
}

/// Reads the registry id stored on an Intl instance object when the object
/// also carries the matching kind tag.
pub(crate) fn try_instance_slot(this: Option<&Value>, kind: &str) -> Option<usize> {
    let Some(Value::Object(object)) = this else {
        return None;
    };
    let borrowed = object.borrow();
    let id = borrowed
        .get(&PropertyKey::from_str(INTL_SLOT_KEY))
        .and_then(|value| match value {
            Value::Number(id) if id.is_finite() && id >= 0.0 => Some(id as usize),
            _ => None,
        })?;
    let matches_kind = matches!(
        borrowed.get(&PropertyKey::from_str(INTL_KIND_KEY)),
        Some(Value::String(tag)) if tag.to_lossy_string() == kind
    );
    matches_kind.then_some(id)
}

/// Reads the registry id stored on an Intl instance object and verifies its
/// internal-slot kind.
pub(crate) fn instance_slot(this: Option<&Value>, kind: &str) -> Result<usize, JsError> {
    try_instance_slot(this, kind).ok_or_else(|| {
        JsError::type_error(format!("{kind} method called on an incompatible receiver"))
    })
}

/// ECMA-402 UnwrapNumberFormat / UnwrapDateTimeFormat: a prototype method's
/// receiver that lacks the internal slot but carries the realm's
/// `%Intl%.[[FallbackSymbol]]` own property is unwrapped to that symbol's value
/// before the slot is read. Used by the legacy constructors' `resolvedOptions`
/// and the `format` getter only (ECMA-402 formatToParts/formatRange/
/// formatRangeToParts perform RequireInternalSlot directly).
pub(crate) fn instance_slot_legacy(
    vm: &mut Vm,
    this: Option<&Value>,
    kind: &str,
) -> Result<usize, JsError> {
    let unwrapped = unwrap_legacy(vm, this, kind)?;
    instance_slot(unwrapped.as_ref(), kind)
}

/// Stores an instance id and kind tag on a freshly created Intl object.
pub(crate) fn set_instance_slot(object: &ObjectRef, id: usize, kind: &str) {
    define_with_attributes(
        object,
        INTL_SLOT_KEY,
        Value::Number(id as f64),
        PropertyAttributes::builtin(),
    );
    define_with_attributes(
        object,
        INTL_KIND_KEY,
        Value::String(JsString::from_str(kind)),
        PropertyAttributes::builtin(),
    );
}

/// ECMA-402 §9.2.10 CoerceOptionsToObject: an absent or `undefined` options
/// argument yields a fresh null-prototype ordinary object; `null` is a
/// TypeError; an object-like bag passes through unchanged; every other
/// primitive is wrapped through ToObject.
pub(crate) fn coerce_options(vm: &mut Vm, options: Option<&Value>) -> Result<Value, JsError> {
    match options {
        None | Some(Value::Undefined) => {
            let object = JsObject::new_with_prototype(None);
            crate::gc::register_object(&object);
            Ok(Value::Object(object))
        }
        Some(Value::Null) => Err(JsError::type_error("options must be an object, not null")),
        Some(value @ (Value::Object(_) | Value::WeakObject(_) | Value::Function(_))) => {
            Ok(value.clone())
        }
        Some(value) => vm.to_object(value),
    }
}

/// ECMA-402 §9.2.9 GetOptionsObject: an absent or `undefined` options
/// argument yields a fresh null-prototype ordinary object; an object-like bag
/// passes through unchanged; `null` and every other primitive is a TypeError
/// (unlike CoerceOptionsToObject, primitives are never wrapped).
pub(crate) fn get_options_object(
    _vm: &mut Vm,
    options: Option<&Value>,
) -> Result<Value, JsError> {
    match options {
        None | Some(Value::Undefined) => {
            let object = JsObject::new_with_prototype(None);
            crate::gc::register_object(&object);
            Ok(Value::Object(object))
        }
        Some(Value::Null) => Err(JsError::type_error("options must be an object, not null")),
        Some(value @ (Value::Object(_) | Value::WeakObject(_) | Value::Function(_))) => {
            Ok(value.clone())
        }
        Some(_) => Err(JsError::type_error("options must be an object")),
    }
}

/// ECMA-262 §7.1.20 ToLength applied to `value`.
pub(crate) fn to_length(vm: &mut Vm, value: &Value) -> Result<u64, JsError> {
    vm.to_length(value)
}

/// Maps an `IntlError` onto the engine's error kinds: a locale that cannot be
/// parsed is the ECMA-402 `RangeError` (CanonicalizeLocaleList), an
/// out-of-domain numeric input is a `RangeError`, a missing required option
/// (e.g. `style: "unit"` without `unit`) is the ECMA-402 `TypeError`, and an
/// explicit `Unsupported` surface stays the engine's honest `Unsupported`
/// error.
pub(crate) fn to_js_error(error: IntlError) -> JsError {
    match error {
        IntlError::LocaleParse(message) => {
            JsError::range(format!("Incorrect locale information provided: {message}"))
        }
        IntlError::InvalidValue(message) => JsError::range(format!("Invalid value: {message}")),
        IntlError::MissingOption(message) => {
            JsError::type_error(format!("Invalid option: {message}"))
        }
        IntlError::DataUnavailable(message) => {
            JsError::range(format!("ICU data unavailable: {message}"))
        }
        IntlError::Unsupported(reason) => JsError::unsupported(format!("Unsupported: {reason:?}")),
    }
}

impl From<IntlError> for JsError {
    fn from(error: IntlError) -> Self {
        to_js_error(error)
    }
}

/// Reads an options-bag property with the VM's trap-aware Get pipeline after
/// CoerceOptionsToObject. The bag is always coerced to an Object first, so a
/// null bag is the specified TypeError and a primitive bag reads every option
/// as `undefined` through its wrapper object.
pub(crate) fn option_property(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
) -> Result<Option<Value>, JsError> {
    let options = coerce_options(vm, options)?;
    let key = PropertyKey::from_str(name);
    let value = vm.get_property_trap_aware(&options, &key)?;
    if matches!(&value, Value::Undefined) {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

/// Reads an options-bag property and converts it with ToString.
pub(crate) fn option_string(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
) -> Result<Option<String>, JsError> {
    match option_property(vm, options, name)? {
        None => Ok(None),
        Some(value) => Ok(Some(vm.to_string(&value)?.to_lossy_string())),
    }
}

/// Reads an options-bag property and converts it with ToBoolean.
pub(crate) fn option_boolean(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
) -> Result<Option<bool>, JsError> {
    Ok(option_property(vm, options, name)?.map(|value| value.to_boolean()))
}

/// Reads an options-bag property and converts it with ToNumber; a NaN result
/// is surfaced to the caller, which applies the ECMA-402 GetOption range
/// check.
pub(crate) fn option_number(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
) -> Result<Option<f64>, JsError> {
    match option_property(vm, options, name)? {
        None => Ok(None),
        Some(value) => Ok(Some(vm.to_number(&value)?)),
    }
}

/// ECMA-402 GetOption for a String option restricted to `allowed` values
/// (`get_option_string_enum`): an absent (undefined) property yields `None`;
/// any other value is converted with ToString and must be in `allowed`, else
/// the specified RangeError. Getter exceptions propagate unchanged.
pub(crate) fn get_option_string_enum(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
    allowed: &[&str],
) -> Result<Option<String>, JsError> {
    let Some(value) = option_property(vm, options, name)? else {
        return Ok(None);
    };
    let text = vm.to_string(&value)?.to_lossy_string();
    if !allowed.is_empty() && !allowed.contains(&text.as_str()) {
        return Err(JsError::range(format!(
            "Value {text} out of range for options property {name}"
        )));
    }
    Ok(Some(text))
}

/// ECMA-402 GetOption(options, "localeMatcher", string, « "lookup", "best
/// fit" », "best fit").
pub(crate) fn read_locale_matcher(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<LocaleMatcher, JsError> {
    match get_option_string_enum(vm, options, "localeMatcher", &["lookup", "best fit"])? {
        Some(text) if text == "lookup" => Ok(LocaleMatcher::Lookup),
        _ => Ok(LocaleMatcher::BestFit),
    }
}

/// ECMA-262 §7.3.11 HasProperty with proxy `has`-trap dispatch. Ordinary
/// receivers use the prototype-chain presence walk; a live proxy runs its
/// `has` trap (or delegates to its target when the trap is absent).
pub(crate) fn has_property_trap_aware(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
) -> Result<bool, JsError> {
    if let Some(object) = target.as_object()
        && let Some(proxy) = crate::object::proxy_slots(&object)
    {
        if proxy.revoked {
            return Err(JsError::type_error(
                "Cannot perform 'has' on a revoked proxy",
            ));
        }
        let handler = proxy
            .handler
            .clone()
            .ok_or_else(|| JsError::type_error("Cannot perform 'has' on a revoked proxy"))?;
        let trap = vm.get_property_trap_aware(&handler, &PropertyKey::from_str("has"))?;
        if trap.is_nullish() {
            return has_property_trap_aware(vm, &proxy.target, key);
        }
        if !trap.is_callable() {
            return Err(JsError::type_error(
                "proxy handler's 'has' trap is not callable",
            ));
        }
        let key_value = property_key_to_value(key);
        let result = vm.call_sync(&trap, handler, vec![proxy.target.clone(), key_value])?;
        return Ok(result.to_boolean());
    }
    if target.is_primitive() {
        return Err(JsError::type_error(
            "HasProperty called on a non-object target",
        ));
    }
    target.has_property_ordinary(key)
}

fn property_key_to_value(key: &PropertyKey) -> Value {
    match key {
        PropertyKey::Index(index) => Value::String(JsString::from_str(&index.to_string())),
        PropertyKey::Name(name) => Value::String(name.clone()),
        PropertyKey::Symbol(symbol) => Value::Symbol(symbol.clone()),
    }
}

/// ECMA-402 accessor-backed bound function cache (`compare`/`format`): brand
/// checks `this` as `kind`, returns the cached bound function when present,
/// otherwise creates a non-constructible bound function of `target` with
/// `this` as bound receiver, the empty bound-argument list, the empty name and
/// the specified `length`, and caches it under a hidden sentinel key.
pub(crate) fn cached_bound_function(
    this: Option<&Value>,
    kind: &str,
    cache_key: &str,
    target: NativeFunction,
    length: f64,
    function_prototype: &ObjectRef,
) -> Result<Value, JsError> {
    let _ = instance_slot(this, kind)?;
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(format!(
            "{kind} method called on an incompatible receiver"
        )));
    };
    let key = PropertyKey::from_str(cache_key);
    if let Some(value @ Value::Function(_)) = object.borrow().get(&key) {
        return Ok(value);
    }
    let target_value = crate::builtins::builtin_native(function_prototype, "", target);
    let bound = JsFunction::bound(
        target_value,
        this.cloned().unwrap_or(Value::Undefined),
        Vec::new(),
        JsString::from_str(""),
        length,
        Some(crate::object::PrototypeValue::Object(
            function_prototype.clone(),
        )),
    );
    let value = Value::Function(bound);
    crate::object::set_internal_property(object, cache_key, value.clone());
    Ok(value)
}

/// Installs an accessor property `{ get: getter, set: undefined,
/// enumerable: false, configurable: true }` on `object`. The getter function
/// is a non-constructible built-in method with the given name and length 0.
pub(crate) fn define_getter_property(
    object: &ObjectRef,
    function_prototype: &ObjectRef,
    property_name: &str,
    getter_name: &str,
    getter: NativeFunction,
) {
    let getter_value =
        crate::builtins::builtin_native_with_length(function_prototype, getter_name, 0, getter);
    object.borrow_mut().set_accessor(
        PropertyKey::from_str(property_name),
        PropertyAccessor {
            get: Some(getter_value),
            set: None,
        },
        PropertyAttributes {
            writable: false,
            configurable: true,
            enumerable: false,
        },
    );
}

/// Installs a non-writable, non-enumerable, configurable `@@toStringTag`
/// data property on `object`.
pub(crate) fn define_to_string_tag(object: &ObjectRef, tag: &str) {
    crate::object::define_with_attributes_keyed(
        object,
        PropertyKey::Symbol(JsSymbol::well_known_to_string_tag()),
        Value::String(JsString::from_str(tag)),
        PropertyAttributes::builtin_tag(),
    );
}

/// Builds a fresh Array holding `values`, rooted at the realm's
/// `%Array.prototype%`.
pub(crate) fn make_array(vm: &mut crate::vm::Vm, values: Vec<Value>) -> Result<Value, JsError> {
    let prototype = vm.realm_array_prototype();
    make_array_with_prototype(values, &prototype)
}

/// Builds a fresh Array holding `values` with an explicit prototype.
pub(crate) fn make_array_with_prototype(
    values: Vec<Value>,
    prototype: &ObjectRef,
) -> Result<Value, JsError> {
    let length = u32::try_from(values.len())
        .map_err(|_| JsError::range("array length exceeds supported capacity"))?;
    let object = crate::object::JsObject::try_new_array(length)?;
    crate::gc::register_object(&object);
    {
        crate::object::JsObject::assign_prototype(
            &object,
            Some(crate::object::PrototypeValue::Object(prototype.clone())),
        );
        let mut borrowed = object.borrow_mut();
        if let crate::object::ObjectKind::Array(elements) = &mut borrowed.kind {
            for (slot, value) in elements.iter_mut().zip(values) {
                *slot = Some(value);
            }
        }
    }
    Ok(Value::Object(object))
}

/// Builds a `{ type: <string>, value: <string> }` part object for
/// `formatToParts`, rooted at `%Object.prototype%`.
pub(crate) fn make_part(
    vm: &mut crate::vm::Vm,
    part_type: &str,
    value: &str,
) -> Result<Value, JsError> {
    let prototype = vm.realm_object_prototype();
    make_part_with_prototype(&prototype, part_type, value)
}

/// Builds a part object with an explicit `%Object.prototype%`.
pub(crate) fn make_part_with_prototype(
    prototype: &ObjectRef,
    part_type: &str,
    value: &str,
) -> Result<Value, JsError> {
    make_part_object(prototype, part_type, value, None)
}

/// Builds a `{ type, value, unit? }` part object for
/// `Intl.RelativeTimeFormat.prototype.formatToParts` (ECMA-402
/// FormatRelativeTimeToParts): `unit` is present only on the numeric part
/// entries (`integer`/`group`/`decimal`/`fraction`) and absent on literals.
pub(crate) fn make_part_with_unit(
    vm: &mut crate::vm::Vm,
    part_type: &str,
    value: &str,
    unit: Option<&str>,
) -> Result<Value, JsError> {
    let prototype = vm.realm_object_prototype();
    make_part_object(&prototype, part_type, value, unit)
}

fn make_part_object(
    prototype: &ObjectRef,
    part_type: &str,
    value: &str,
    unit: Option<&str>,
) -> Result<Value, JsError> {
    let object = crate::object::JsObject::new_with_prototype(Some(prototype.clone()));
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
        if let Some(unit) = unit {
            borrowed.set(
                PropertyKey::from_str("unit"),
                Value::String(JsString::from_str(unit)),
            )?;
        }
    }
    Ok(Value::Object(object))
}

/// Shared per-kind registry helper: append a formatter, return its id.
pub(crate) fn register<T>(registry: &RefCell<Vec<Option<T>>>, value: T) -> usize {
    let mut registry = registry.borrow_mut();
    let id = registry.len();
    registry.push(Some(value));
    id
}

/// Shared per-kind registry helper: read a formatter by id.
pub(crate) fn with_registered<T, R>(
    registry: &RefCell<Vec<Option<T>>>,
    id: usize,
    kind: &str,
    action: impl FnOnce(&T) -> R,
) -> Result<R, JsError> {
    let registry = registry.borrow();
    let entry = registry
        .get(id)
        .and_then(|entry| entry.as_ref())
        .ok_or_else(|| JsError::internal(format!("{kind} registry entry vanished")))?;
    Ok(action(entry))
}
