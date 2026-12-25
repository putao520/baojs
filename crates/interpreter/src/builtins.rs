//! Minimal host surface.
//! @trace REQ-PURE-015 object-model slice: `Object.prototype`
//! (`toString`/`valueOf`), `Function.prototype` (`call`/`apply`),
//! `Array.prototype`, the global `Object`/`Function`/`Array` constructors and
//! the built-in `Error` family (Error/TypeError/ReferenceError/RangeError/
//! SyntaxError/EvalError with `name`/`message`/`toString` and a proper
//! prototype chain). test262's `assert`/`Test262Error` are still provided by
//! the official `harness/assert.js` and `harness/sta.js`; this engine must not
//! replace them with a native shortcut that would manufacture test262 PASS
//! results.
//!
//! Test262 has its own host initialization (`install_test262`). The ordinary
//! `install` used by `execute`/`Realm::new` deliberately does not expose
//! `print` or `$262`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use baojs_bytecode::Program;

use crate::error::{ErrorKind, JsError};
use crate::number;
use crate::object::{
    ArrayIteratorObject, CollectionSlot, IterationKind, JsObject, MapIteratorObject, MapObject,
    ObjectKind, ObjectRef, PropertyAttributes, PropertyKey, PrototypeValue, ProxyObject,
    SetIteratorObject, SetObject, StringIteratorObject, WeakKey, WeakMapObject, WeakRefObject,
    WeakSetObject, define_with_attributes, define_with_attributes_keyed, is_length,
};
use crate::string::JsString;
use crate::value::{FunctionKind, FunctionRef, JsFunction, NativeFunction, Value};
use crate::vm::{RealmSnapshot, Vm};

/// Official `$262` members this build really implements. `createRealm`,
/// `evalScript` and `gc` are the three INTERPRETING.md members whose P2
/// dependencies exist today: realm construction, script compilation, and the
/// no-collector answer (the member must exist and throw while the capability
/// is absent). @trace REQ-PURE-015
pub(crate) const TEST262_HOST_APIS_IMPLEMENTED: [&str; 3] = ["createRealm", "evalScript", "gc"];

/// Official `$262` members that are genuinely missing in P2. They are never
/// registered and never replaced by always-throwing placeholders: a test that
/// reads them observes `undefined` (`typeof` is "undefined") and calling them
/// raises the ordinary `undefined is not a function` TypeError. Their P2
/// dependencies are ArrayBuffer (`detachArrayBuffer`), module sources
/// (`AbstractModuleSource`) and the multi-agent fabric (`agent`).
/// `IsHTMLDDA` is not listed at all: it is an optional host feature and its
/// tests are feature-gated by the runner. @trace REQ-PURE-015
pub(crate) const TEST262_HOST_APIS_MISSING: [&str; 3] =
    ["detachArrayBuffer", "AbstractModuleSource", "agent"];

/// @trace REQ-PURE-015 the compiler-emitted sentinel names of the two
/// internal callees (`in` and the tagged-template object). They are never
/// registered on the realm's global object: `Vm`'s `GetGlobal` arm intercepts
/// them before any lookup, and the `Call` arm recognises the internal handle
/// by identity, so no source-visible name reaches them. The leading U+0000
/// keeps the spelling outside the identifier grammar, so no user identifier
/// can produce these names either.
pub(crate) const IN_OPERATOR_INTERNAL: &str = "\u{0}baojs-in";
pub(crate) const TEMPLATE_OBJECT_INTERNAL: &str = "\u{0}baojs-template";
/// @trace REQ-BAOJS-008 the compiler-emitted sentinel for dynamic `import()`
/// (same unreachable-name mechanism as the helpers above); the VM dispatches
/// it to `internal_dynamic_import`.
pub(crate) const DYNAMIC_IMPORT_INTERNAL: &str = "\u{0}baojs-dynamic-import";
/// @trace REQ-BAOJS-008 dynamic import: the compiler emits a sentinel call
/// to this native, which the VM intercepts and drives through the module
/// graph. The native body is unreachable.
pub(crate) fn dynamic_import_native(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    vm.dynamic_import(arguments.first().cloned().unwrap_or(Value::Undefined))
}

/// @trace REQ-BAOJS-008 `import.meta`: the compiler emits a sentinel call to
/// this native; the VM builds the per-module meta object.
pub(crate) fn import_meta_native(
    vm: &mut Vm,
    _this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    vm.import_meta()
}
/// @trace REQ-BAOJS-008 the compiler-emitted sentinel for `import.meta`.
/// The VM constructs the meta object on demand; this name is never visible
/// to user code.
pub(crate) const IMPORT_META_INTERNAL: &str = "\u{0}baojs-import-meta";
/// @trace REQ-BAOJS-004 the compiler-emitted sentinel for regexp literals.
/// The compiler reads it through `GetGlobal`; the VM intercepts the name by
/// identity and dispatches to `regexp_literal`. Same unreachable-name
/// mechanism as the sentinels above; it is never a realm global.
pub(crate) const REGEXP_LITERAL_INTERNAL: &str = "\u{0}baojs-regexp-literal";
/// @trace REQ-BAOJS-014 the compiler-emitted sentinels for object-literal
/// accessor definitions (`get x() {}` / `set x(v) {}`). Same unreachable-name
/// mechanism as the sentinels above: never a realm global, dispatched by the
/// VM's `Call` arm to the accessor-definition natives. The getter and setter
/// are defined separately so a computed key expression is evaluated once, at
/// the property's own source position, before any function value is built.
pub(crate) const DEFINE_GETTER_INTERNAL: &str = "\u{0}baojs-define-getter";
pub(crate) const DEFINE_SETTER_INTERNAL: &str = "\u{0}baojs-define-setter";
/// @trace REQ-BAOJS-030 compiler-emitted sentinel for the runtime SetFunctionName
/// / SetFunctionLength helper (§10.2.9, §10.3.3, §10.3.4): arguments are the
/// function target, the name value (string or property key), the optional
/// ExpectedArgumentCount, and an optional accessor prefix. The helper installs
/// `name` and `length` with the spec descriptor attributes
/// { writable: false, enumerable: false, configurable: true }.
pub(crate) const FUNCTION_METADATA_INTERNAL: &str = "\u{0}baojs-function-metadata";

/// @trace REQ-BAOJS-014 ObjectLiteral PropertyDefinitionEvaluation for an
/// accessor (§12.2.6.9): `arguments` are (object, key, accessor) where
/// `undefined` is the absent accessor slot. The descriptor attributes are
/// { [[Enumerable]]: true, [[Configurable]]: true } as the specification
/// requires for both forms.
pub(crate) fn define_object_accessor(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
    define_getter: bool,
) -> Result<Value, JsError> {
    let target = arguments
        .first()
        .ok_or_else(|| JsError::internal("accessor definition requires an object receiver"))?
        .clone();
    let key_value = arguments
        .get(1)
        .ok_or_else(|| JsError::internal("accessor definition requires a key"))?;
    let key = vm.to_property_key(key_value)?;
    let accessor = match arguments.get(2) {
        None | Some(Value::Undefined) => None,
        Some(value) if value.is_callable() => Some(value.clone()),
        Some(_) => return Err(JsError::type_error("accessor must be callable")),
    };
    let merge = |previous: Option<crate::object::PropertyAccessor>| {
        let previous = previous.unwrap_or_default();
        if define_getter {
            crate::object::PropertyAccessor {
                get: accessor.clone().or(previous.get),
                set: previous.set,
            }
        } else {
            crate::object::PropertyAccessor {
                get: previous.get,
                set: accessor.clone().or(previous.set),
            }
        }
    };
    match target {
        Value::Object(object) => {
            let mut object = object.borrow_mut();
            // §10.1.6.3: a non-configurable accessor property may only gain the
            // previously absent complementary accessor (a non-configurable data
            // property cannot become an accessor).
            if let Some(existing) = object.attributes.get(&key).copied()
                && !existing.configurable
            {
                return Err(JsError::type_error("Cannot redefine property"));
            }
            let merged = merge(object.accessor(&key).cloned());
            let attributes = object
                .attributes
                .get(&key)
                .copied()
                .unwrap_or(PropertyAttributes::ordinary());
            object.set_accessor(key, merged, attributes);
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak accessor receiver is dead"))?;
            let mut object = object.borrow_mut();
            if let Some(existing) = object.attributes.get(&key).copied()
                && !existing.configurable
            {
                return Err(JsError::type_error("Cannot redefine property"));
            }
            let merged = merge(object.accessor(&key).cloned());
            let attributes = object
                .attributes
                .get(&key)
                .copied()
                .unwrap_or(PropertyAttributes::ordinary());
            object.set_accessor(key, merged, attributes);
        }
        // @trace REQ-BAOJS-014 a class's static accessor has the constructor
        // function as its [[HomeObject]]; functions carry the same own accessor
        // table as ordinary objects (JsFunction::accessors).
        Value::Function(function) => {
            if let Some(value) = &accessor {
                crate::gc::note_value(value);
            }
            // A function's data properties live in `properties`; defining an
            // accessor replaces a same-key data entry.
            function.properties.borrow_mut().remove(&key);
            let merged = merge(function.accessors.borrow().get(&key).cloned());
            function.accessors.borrow_mut().insert(key, merged);
        }
        _ => {
            return Err(JsError::internal(
                "accessor definition requires an object receiver",
            ));
        }
    }
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-014 internal callee for `get key() {}` definitions
/// (never reachable from source).
pub(crate) fn define_getter_native(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    define_object_accessor(vm, this, arguments, true)
}

/// @trace REQ-BAOJS-014 internal callee for `set key(v) {}` definitions
/// (never reachable from source).
pub(crate) fn define_setter_native(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    define_object_accessor(vm, this, arguments, false)
}

/// @trace REQ-BAOJS-030 compiler-internal function metadata helper: applies
/// SetFunctionName (§10.2.9) and, when a length is supplied, the function's
/// ExpectedArgumentCount (§10.3.3 / §10.3.4) with the own-property descriptor
/// attributes { writable: false, enumerable: false, configurable: true }.
/// `arguments` are [target, name, lengthOrUndefined, optionalPrefix].
pub(crate) fn function_metadata_native(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Function(function)) = arguments.first() else {
        return Err(JsError::internal(
            "function metadata helper requires a function target",
        ));
    };
    let raw_name = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let base_name = match &raw_name {
        Value::Symbol(symbol) => match symbol.description() {
            Some(description) => format!("[{}]", description.to_lossy_string()),
            None => String::new(),
        },
        Value::Undefined => String::new(),
        other => vm.to_string(other)?.to_lossy_string(),
    };
    let prefix = match arguments.get(3) {
        None | Some(Value::Undefined) => None,
        Some(Value::String(text)) => Some(text.to_lossy_string()),
        Some(_) => {
            return Err(JsError::internal(
                "function metadata prefix must be a string",
            ));
        }
    };
    let name = match prefix {
        Some(prefix) => format!("{prefix} {base_name}"),
        None => base_name,
    };
    function.define_property_with_attributes(
        "name",
        Value::String(JsString::from_str(&name)),
        PropertyAttributes::function_length_name(),
    );
    match arguments.get(2) {
        None | Some(Value::Undefined) => {}
        Some(Value::Number(length)) => {
            function.define_property_with_attributes(
                "length",
                Value::Number(*length),
                PropertyAttributes::function_length_name(),
            );
        }
        Some(_) => {
            return Err(JsError::internal(
                "function metadata length must be a number",
            ));
        }
    }
    Ok(arguments[0].clone())
}

/// @trace REQ-BAOJS-004 `/pattern/flags` literal evaluation: the operand pair
/// arrives as strings and the result is a fresh instance.
pub(crate) fn regexp_literal(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let pattern = match arguments.first() {
        Some(Value::String(pattern)) => pattern.clone(),
        _ => return Err(JsError::internal("regexp literal without a pattern string")),
    };
    let flags = match arguments.get(1) {
        Some(Value::String(flags)) => flags.clone(),
        _ => return Err(JsError::internal("regexp literal without a flags string")),
    };
    build_regexp(vm, pattern, &flags)
}

/// The built-in error families, in constructor-name order.
const ERROR_FAMILIES: [&str; 6] = [
    "Error",
    "TypeError",
    "ReferenceError",
    "RangeError",
    "SyntaxError",
    "EvalError",
];

pub(crate) fn builtin_native(prototype: &ObjectRef, name: &str, function: NativeFunction) -> Value {
    builtin_native_with_length(prototype, name, 0, function)
}

/// @trace REQ-BAOJS-028 built-in/native method with its ECMA-262 specified
/// `length`. The created function is callable but not a constructor and
/// carries own `length`/`name` properties with `{ writable: false, enumerable:
/// false, configurable: true }` (§10.3.3 / §10.3.4).
pub(crate) fn builtin_native_with_length(
    prototype: &ObjectRef,
    name: &str,
    length: u32,
    function: NativeFunction,
) -> Value {
    let function = JsFunction::builtin_method(name, f64::from(length), function);
    if function.realm.borrow().is_none()
        && let Some(global) = crate::vm::realm_global_for_prototype(prototype)
    {
        function.set_realm(Some(global));
    }
    function.set_proto(Some(prototype.clone()));
    Value::Function(function)
}

/// @trace REQ-BAOJS-028 built-in constructor function object (IsConstructor
/// true) carrying its specified `length`/`name` own properties. Its fixed
/// realm is captured now: an explicit install realm when present, else the
/// realm registered for the constructor's intended prototype.
pub(crate) fn builtin_constructor_function(
    name: &str,
    length: u32,
    function: NativeFunction,
) -> FunctionRef {
    JsFunction::builtin_constructor(name, f64::from(length), function)
}

/// @trace REQ-BAOJS-028 a built-in constructor whose `[[Construct]]` returns
/// its own result without allocating from `NewTarget.prototype` (Proxy): no
/// `Get(NewTarget, "prototype")` read happens.
pub(crate) fn builtin_constructor_function_skipping_prototype_read(
    name: &str,
    length: u32,
    function: NativeFunction,
) -> FunctionRef {
    JsFunction::builtin_constructor_skipping_prototype_read(name, f64::from(length), function)
}

pub(crate) fn define_builtin(object: &ObjectRef, name: &str, value: Value) {
    define_with_attributes(object, name, value, PropertyAttributes::builtin());
}

/// @trace REQ-BAOJS-028 built-in `@@toStringTag` data property: non-writable,
/// non-enumerable and configurable.
fn define_builtin_to_string_tag(object: &ObjectRef, tag: &str) {
    define_with_attributes_keyed(
        object,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_to_string_tag()),
        Value::String(JsString::from_str(tag)),
        PropertyAttributes::builtin_tag(),
    );
}

/// @trace REQ-BAOJS-028 defines a built-in function object's own property with
/// the ordinary built-in attribute set (`writable`/`configurable` true,
/// `enumerable` false).
pub(crate) fn define_function_builtin(function: &JsFunction, name: &str, value: Value) {
    function.define_property_with_attributes(name, value, PropertyAttributes::builtin());
}

/// @trace REQ-BAOJS-028 defines a non-writable, non-configurable,
/// non-enumerable own property on a built-in function object.
pub(crate) fn define_function_fixed(function: &JsFunction, name: &str, value: Value) {
    function.define_property_with_attributes(name, value, PropertyAttributes::fixed_builtin());
}

/// @trace REQ-BAOJS-002 installs a builtin property under a real Symbol key.
/// Used for `[Symbol.iterator]`, `[Symbol.toStringTag]` and other well-known
/// symbol members so that user code and the VM resolve them through the same
/// identity (`JsSymbol::well_known_*`).
pub(crate) fn define_builtin_symbol(object: &ObjectRef, key: PropertyKey, value: Value) {
    define_with_attributes_keyed(object, key, value, PropertyAttributes::builtin());
}

/// Resolves `global[constructor] . prototype`. Used by `install_test262` and by
/// the VM for realm-level defaults; a missing entry is an engine invariant
/// violation and is reported as an internal error, never silently replaced.
pub(crate) fn resolve_prototype(
    global: &ObjectRef,
    constructor_name: &str,
) -> Result<ObjectRef, JsError> {
    let ctor_key = PropertyKey::from_str(constructor_name);
    let constructor = match global.borrow().get(&ctor_key) {
        Some(Value::Function(constructor)) => constructor,
        _ => {
            return Err(JsError::internal(format!(
                "realm is missing the `{constructor_name}` constructor"
            )));
        }
    };
    let prototype_key = PropertyKey::from_str("prototype");
    match constructor.properties.borrow().get(&prototype_key).cloned() {
        Some(Value::Object(prototype)) => Ok(prototype),
        _ => Err(JsError::internal(format!(
            "realm constructor `{constructor_name}` has no prototype object"
        ))),
    }
}

pub fn install() -> ObjectRef {
    let global = JsObject::new_ordinary();
    let _realm_guard = crate::vm::enter_realm_creation(&global);
    define_with_attributes(
        &global,
        "undefined",
        Value::Undefined,
        PropertyAttributes::ordinary(),
    );
    define_with_attributes(
        &global,
        "NaN",
        Value::Number(f64::NAN),
        PropertyAttributes::ordinary(),
    );
    define_with_attributes(
        &global,
        "Infinity",
        Value::Number(f64::INFINITY),
        PropertyAttributes::ordinary(),
    );
    define_with_attributes(
        &global,
        "globalThis",
        Value::WeakObject(Rc::downgrade(&global)),
        PropertyAttributes::builtin(),
    );

    // Prototype objects first, so every other built-in can link to them.
    let object_prototype = JsObject::new_ordinary();
    let function_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    let array_prototype = JsObject::new_array(0);
    JsObject::assign_prototype(
        &array_prototype,
        Some(PrototypeValue::Object(object_prototype.clone())),
    );

    // Object.prototype (toString / valueOf) and the Object constructor.
    define_builtin(
        &object_prototype,
        "toString",
        builtin_native_with_length(&function_prototype, "toString", 0, object_to_string),
    );
    define_builtin(
        &object_prototype,
        "valueOf",
        builtin_native_with_length(&function_prototype, "valueOf", 0, object_value_of),
    );
    // @trace REQ-BAOJS-014 §20.1.3.2 Object.prototype.hasOwnProperty: the
    // own-property face of HasOwnProperty, distinct from `in` (which walks the
    // prototype chain).
    define_builtin(
        &object_prototype,
        "hasOwnProperty",
        builtin_native_with_length(
            &function_prototype,
            "hasOwnProperty",
            1,
            object_prototype_has_own_property,
        ),
    );
    // @trace REQ-BAOJS-038 §20.1.3.3 Object.prototype.propertyIsEnumerable.
    define_builtin(
        &object_prototype,
        "propertyIsEnumerable",
        builtin_native_with_length(
            &function_prototype,
            "propertyIsEnumerable",
            1,
            object_prototype_property_is_enumerable,
        ),
    );
    define_builtin(
        &object_prototype,
        "toLocaleString",
        builtin_native_with_length(
            &function_prototype,
            "toLocaleString",
            0,
            object_prototype_to_locale_string,
        ),
    );
    let object_constructor = builtin_constructor_function("Object", 1, object_constructor);
    object_constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &object_prototype,
        "constructor",
        Value::Function(object_constructor.clone()),
    );
    object_constructor.define("prototype", Value::Object(object_prototype.clone()));
    // @trace REQ-BAOJS-030 §20.1.2 Object static methods (descriptors, own-key
    // enumeration, assign, integrity levels, SameValue).
    install_object_es2020_methods(&object_constructor, &function_prototype);
    // @trace REQ-PURE-015 the integrity-level predicates of §20.1.2.12 /
    // §20.1.2.14: both walk the own descriptors of the argument and are the
    // observable face of the tagged-template freeze.
    define_function_builtin(
        &object_constructor,
        "isFrozen",
        builtin_native_with_length(&function_prototype, "isFrozen", 1, object_is_frozen),
    );
    define_function_builtin(
        &object_constructor,
        "isSealed",
        builtin_native_with_length(&function_prototype, "isSealed", 1, object_is_sealed),
    );
    // @trace REQ-BAOJS-014 §20.1.2.2 Object.create: an ordinary object whose
    // [[Prototype]] is the argument (an Object or null).
    define_function_builtin(
        &object_constructor,
        "create",
        builtin_native_with_length(&function_prototype, "create", 2, object_create),
    );
    define_builtin(&global, "Object", Value::Function(object_constructor));

    // Function.prototype (call / apply / bind), its @@hasInstance member and
    // the Function constructor.
    define_builtin(
        &function_prototype,
        "call",
        builtin_native_with_length(&function_prototype, "call", 1, function_call),
    );
    define_builtin(
        &function_prototype,
        "apply",
        builtin_native_with_length(&function_prototype, "apply", 2, function_apply),
    );
    define_builtin(
        &function_prototype,
        "bind",
        builtin_native_with_length(&function_prototype, "bind", 1, function_bind),
    );
    // @trace REQ-BAOJS-028 §20.2.3.2 Function.prototype[@@hasInstance]: the
    // ordinary-has-instance hook, non-writable and non-configurable.
    define_with_attributes_keyed(
        &function_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_has_instance()),
        builtin_native_with_length(
            &function_prototype,
            "[Symbol.hasInstance]",
            1,
            function_prototype_has_instance,
        ),
        PropertyAttributes::fixed_builtin(),
    );
    let function_constructor = builtin_constructor_function("Function", 1, function_constructor);
    function_constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &function_prototype,
        "constructor",
        Value::Function(function_constructor.clone()),
    );
    function_constructor.define("prototype", Value::Object(function_prototype.clone()));
    define_builtin(&global, "Function", Value::Function(function_constructor));

    // Array.prototype and the Array constructor.
    let array_constructor = builtin_constructor_function("Array", 1, array_constructor);
    array_constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &array_prototype,
        "constructor",
        Value::Function(array_constructor.clone()),
    );
    array_constructor.define("prototype", Value::Object(array_prototype.clone()));
    // @trace REQ-BAOJS-038 §22.1.5.2.1 Array.prototype[@@iterator] is
    // installed together with `values` in install_array_es2020_methods below,
    // so both names resolve to the same function object (spec requirement).
    // @trace REQ-BAOJS-014 §23.1.3.12/§23.1.3.16/§23.1.3.10 Array.prototype
    // iteration builtins: each performs HasProperty(k, O) before invoking the
    // callback, so array holes are skipped instead of visited as `undefined`.
    define_builtin(
        &array_prototype,
        "forEach",
        builtin_native_with_length(&function_prototype, "forEach", 1, array_prototype_for_each),
    );
    define_builtin(
        &array_prototype,
        "map",
        builtin_native_with_length(&function_prototype, "map", 1, array_prototype_map),
    );
    define_builtin(
        &array_prototype,
        "filter",
        builtin_native_with_length(&function_prototype, "filter", 1, array_prototype_filter),
    );
    // @trace REQ-BAOJS-003 §23.1.3.18/§23.1.3.17 standard Array.prototype
    // push and join: push appends through trap-aware Set and returns the new
    // length; join stringifies each element with holes/undefined/null empty.
    define_builtin(
        &array_prototype,
        "push",
        builtin_native_with_length(&function_prototype, "push", 1, array_prototype_push),
    );
    define_builtin(
        &array_prototype,
        "join",
        builtin_native_with_length(&function_prototype, "join", 1, array_prototype_join),
    );
    // @trace REQ-BAOJS-014 §23.1.3.30 Array.prototype.toString: Array
    // objects call join with no arguments. Non-array receivers fall back to
    // Object.prototype.toString (the generic `toString` lookup).
    define_builtin(
        &array_prototype,
        "toString",
        builtin_native_with_length(
            &function_prototype,
            "toString",
            0,
            array_prototype_to_string,
        ),
    );
    // @trace REQ-BAOJS-030 §23.1.3 sort/slice/find/toLocaleString and
    // Array.isArray (§23.1.2.2).
    install_array_es2020_methods(&array_prototype, &array_constructor, &function_prototype);
    define_builtin(&global, "Array", Value::Function(array_constructor));

    // @trace REQ-PURE-015 AC11 generator intrinsics must be installed while
    // `object_prototype` is still owned (it is moved into the String
    // constructor below); the prototypes are realm-internal and reach the VM
    // through the sentinel keys at realm construction. @trace REQ-BAOJS-002
    // they are installed before the collections so %MapIteratorPrototype% and
    // %SetIteratorPrototype% can chain under %IteratorPrototype% (§23.1.5.2).
    install_generator_intrinsics(&global, &object_prototype, &function_prototype);

    // @trace REQ-BAOJS-003 @trace REQ-BAOJS-006 ES2020 collection, Weak* and
    // Proxy/Reflect builtins. Installed while both prototype objects are still
    // owned (they are moved into the String constructor below).
    install_collection_builtins(&global, &object_prototype, &function_prototype);

    // @trace REQ-BAOJS-001 D2 Promise builtins (%Promise%, %Promise.prototype%,
    // then/catch/finally/resolve/reject) installed at the same point; the
    // prototype reaches the VM through its sentinel key.
    crate::vm::promise::install_promise_intrinsics(&global, &object_prototype, &function_prototype);
    let promise_prototype =
        resolve_intrinsic(&global, crate::vm::promise::PROMISE_PROTOTYPE_INTERNAL)
            .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
    define_builtin_to_string_tag(&promise_prototype, "Promise");

    // @trace REQ-BAOJS-004 the RegExp constructor and prototype
    // (exec/test/lastIndex/source/flags), backed by the `regexp` module.
    install_regexp_builtins(&global, &object_prototype, &function_prototype);

    // @trace REQ-BAOJS-007 the `Intl` namespace object and its member
    // constructors, installed while both prototype objects are still owned.
    crate::intl::install_intl(&global, &object_prototype, &function_prototype);

    // Error family: each constructor links to its own prototype; prototypes
    // chain TypeError/ReferenceError/RangeError/SyntaxError/EvalError under
    // Error.prototype, which links to Object.prototype.
    let error_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    define_builtin(
        &error_prototype,
        "name",
        Value::String(JsString::from_str("Error")),
    );
    define_builtin(
        &error_prototype,
        "message",
        Value::String(JsString::from_str("")),
    );
    define_builtin(
        &error_prototype,
        "toString",
        builtin_native_with_length(&function_prototype, "toString", 0, error_to_string),
    );
    let error_constructor = builtin_constructor_function("Error", 1, error_constructor);
    error_constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &error_prototype,
        "constructor",
        Value::Function(error_constructor.clone()),
    );
    error_constructor.define("prototype", Value::Object(error_prototype.clone()));
    define_builtin(&global, "Error", Value::Function(error_constructor));
    for family in ERROR_FAMILIES {
        if family == "Error" {
            continue;
        }
        let prototype = JsObject::new_with_prototype(Some(error_prototype.clone()));
        define_builtin(
            &prototype,
            "name",
            Value::String(JsString::from_str(family)),
        );
        define_builtin(&prototype, "message", Value::String(JsString::from_str("")));
        let constructor = match family {
            "TypeError" => builtin_constructor_function(family, 1, type_error_constructor),
            "ReferenceError" => {
                builtin_constructor_function(family, 1, reference_error_constructor)
            }
            "RangeError" => builtin_constructor_function(family, 1, range_error_constructor),
            "SyntaxError" => builtin_constructor_function(family, 1, syntax_error_constructor),
            "EvalError" => builtin_constructor_function(family, 1, eval_error_constructor),
            other => panic_with_unknown_family(other),
        };
        constructor.set_proto(Some(function_prototype.clone()));
        define_builtin(
            &prototype,
            "constructor",
            Value::Function(constructor.clone()),
        );
        constructor.define("prototype", Value::Object(prototype));
        define_builtin(&global, family, Value::Function(constructor));
    }

    let console = JsObject::new_with_prototype(Some(object_prototype.clone()));
    define_builtin(
        &console,
        "log",
        builtin_native_with_length(&function_prototype, "log", 0, console_log),
    );
    define_builtin(&global, "console", Value::Object(console));

    // JSON: real minimal parse/stringify (the official harness probes
    // `typeof JSON !== "undefined"`; the P2 JSON slice delivers the
    // round-trip subset instead of a placeholder). @trace REQ-PURE-015
    let json = JsObject::new_with_prototype(Some(object_prototype.clone()));
    define_builtin(
        &json,
        "parse",
        builtin_native_with_length(&function_prototype, "parse", 2, json_parse),
    );
    define_builtin(
        &json,
        "stringify",
        builtin_native_with_length(&function_prototype, "stringify", 3, json_stringify),
    );
    define_builtin_to_string_tag(&json, "JSON");
    define_builtin(&global, "JSON", Value::Object(json));

    let math = JsObject::new_with_prototype(Some(object_prototype.clone()));
    define_builtin(
        &math,
        "abs",
        builtin_native_with_length(&function_prototype, "abs", 1, math_abs),
    );
    // @trace REQ-BAOJS-030 §20.2.1.x constants, §20.2.2.15 max, §20.2.2.17 min,
    // §20.2.2.26 pow and §20.2.2.16 floor.
    define_with_attributes(
        &math,
        "PI",
        Value::Number(std::f64::consts::PI),
        PropertyAttributes::fixed_builtin(),
    );
    define_builtin(
        &math,
        "max",
        builtin_native_with_length(&function_prototype, "max", 2, math_max),
    );
    define_builtin(
        &math,
        "min",
        builtin_native_with_length(&function_prototype, "min", 2, math_min),
    );
    define_builtin(
        &math,
        "pow",
        builtin_native_with_length(&function_prototype, "pow", 2, math_pow),
    );
    define_builtin(
        &math,
        "floor",
        builtin_native_with_length(&function_prototype, "floor", 1, math_floor),
    );
    define_builtin_to_string_tag(&math, "Math");
    define_builtin(&global, "Math", Value::Object(math));

    // @trace REQ-PURE-015 BigInt: the constructor is callable but not
    // constructible (`new BigInt()` throws), `BigInt.asIntN` is the static
    // conversion this slice implements, and `BigInt.prototype` carries the
    // minimal `toString`/`valueOf` pair.
    let bigint_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    define_builtin(
        &bigint_prototype,
        "toString",
        builtin_native_with_length(
            &function_prototype,
            "toString",
            0,
            bigint_prototype_to_string,
        ),
    );
    define_builtin(
        &bigint_prototype,
        "valueOf",
        builtin_native_with_length(&function_prototype, "valueOf", 0, bigint_prototype_value_of),
    );
    define_builtin_to_string_tag(&bigint_prototype, "BigInt");
    let bigint_constructor = JsFunction::builtin_method("BigInt", 1.0, bigint_constructor);
    bigint_constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &bigint_prototype,
        "constructor",
        Value::Function(bigint_constructor.clone()),
    );
    bigint_constructor.define("prototype", Value::Object(bigint_prototype.clone()));
    define_function_builtin(
        &bigint_constructor,
        "asIntN",
        builtin_native_with_length(&function_prototype, "asIntN", 2, bigint_as_int_n),
    );
    define_builtin(&global, "BigInt", Value::Function(bigint_constructor));
    define_builtin(
        &bigint_prototype,
        "toLocaleString",
        builtin_native_with_length(
            &function_prototype,
            "toLocaleString",
            0,
            bigint_prototype_to_locale_string,
        ),
    );

    // @trace REQ-BAOJS-030 Number/Boolean/Date constructors and prototypes.
    install_number_builtins(&global, &object_prototype, &function_prototype);
    install_boolean_builtins(&global, &object_prototype, &function_prototype);
    install_date_builtins(&global, &object_prototype, &function_prototype);

    // @trace REQ-PURE-015 String constructor and String.prototype.
    // `String(value)` returns ToString(value) (`String()` with no argument is
    // `""`); `new String(value)` produces the wrapper object whose ordinary
    // prototype chain carries String.prototype. Constructor-versus-call is
    // decided by the receiver shape: the VM hands a native constructor the
    // fresh instance as `this` (`Value::Object`) under `new`, while a plain
    // call passes `None`/a non-object — the same discrimination the Error
    // family already uses in `error_constructor_impl`. Because this slice has
    // no dedicated boxed-string object kind, the wrapper stores the primitive
    // as own `length`/index properties, and `string_receiver` reconstructs the
    // primitive from them.
    let string_prototype = JsObject::new_with_prototype(Some(object_prototype));
    crate::gc::register_object(&string_prototype);
    define_string_wrapper(&string_prototype, &JsString::from_str(""));
    define_builtin(
        &string_prototype,
        "toString",
        builtin_native_with_length(
            &function_prototype,
            "toString",
            0,
            string_prototype_to_string,
        ),
    );
    define_builtin(
        &string_prototype,
        "valueOf",
        builtin_native_with_length(&function_prototype, "valueOf", 0, string_prototype_value_of),
    );
    define_builtin(
        &string_prototype,
        "charAt",
        builtin_native_with_length(&function_prototype, "charAt", 1, string_prototype_char_at),
    );
    // @trace REQ-BAOJS-030 §21.1.3 String case/locale methods and toLocaleString.
    install_string_es2020_methods(&string_prototype, &function_prototype);
    let string_constructor = builtin_constructor_function("String", 1, string_constructor);
    string_constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &string_prototype,
        "constructor",
        Value::Function(string_constructor.clone()),
    );
    string_constructor.define("prototype", Value::Object(string_prototype.clone()));
    // @trace REQ-BAOJS-030 §21.1.2.2 String.fromCharCode: builds a string from
    // UTF-16 code units, one ToUint16 per argument.
    define_function_builtin(
        &string_constructor,
        "fromCharCode",
        builtin_native_with_length(
            &function_prototype,
            "fromCharCode",
            1,
            string_from_char_code,
        ),
    );
    // @trace REQ-BAOJS-002 §21.1.5.3.1 String.prototype[@@iterator] returns a
    // fresh lazy String Iterator producing one code point per `next()`.
    define_builtin_symbol(
        &string_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(
            &function_prototype,
            "[Symbol.iterator]",
            0,
            string_prototype_iterator,
        ),
    );
    define_builtin(&global, "String", Value::Function(string_constructor));

    // @trace REQ-BAOJS-028 capture every core intrinsic prototype in the
    // realm registry before returning the installed global (script code has
    // not run yet, so these are the immutable intrinsics).
    crate::vm::register_realm_intrinsic_prototypes(&global);
    global
}

/// @trace REQ-PURE-015 AC11 the realm intrinsics of the generator slice.
/// `%IteratorPrototype%` links to `Object.prototype` (no `[Symbol.iterator]`
/// yet: the eager-iteration slice has no symbol surface, and the generator
/// object itself is returned by the compiler-emitted `GeneratorCreate`).
/// `%GeneratorPrototype%` links to `%IteratorPrototype%` and carries the
/// `next`/`return`/`throw` methods. Neither intrinsic is installed on the
/// global object; the VM resolves them through the sentinel keys below, so
/// user code has no path to them (mirroring the `in`/template sentinel
/// callees).
pub(crate) const ITERATOR_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-iterator-prototype";
pub(crate) const GENERATOR_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-generator-prototype";

/// @trace REQ-BAOJS-002 realm-internal sentinel keys for the lazy Array/String
/// iterator prototypes (installed by `install_generator_intrinsics`, resolved by
/// the VM at realm construction).
pub(crate) const ARRAY_ITERATOR_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-array-iterator-prototype";
pub(crate) const STRING_ITERATOR_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-string-iterator-prototype";

fn install_generator_intrinsics(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let iterator_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&iterator_prototype);
    let generator_prototype = JsObject::new_with_prototype(Some(iterator_prototype.clone()));
    crate::gc::register_object(&generator_prototype);
    define_builtin_to_string_tag(&generator_prototype, "Generator");
    define_builtin(
        &generator_prototype,
        "next",
        builtin_native_with_length(&function_prototype.clone(), "next", 1, generator_next),
    );
    define_builtin(
        &generator_prototype,
        "return",
        builtin_native_with_length(&function_prototype.clone(), "return", 1, generator_return),
    );
    define_builtin(
        &generator_prototype,
        "throw",
        builtin_native_with_length(&function_prototype.clone(), "throw", 1, generator_throw),
    );
    // @trace REQ-BAOJS-002 §7.4.13 every iterator prototype answers
    // `[Symbol.iterator]` with the receiver, so that a generator object (whose
    // [[Prototype]] is %GeneratorPrototype%) is itself iterable.
    define_builtin_symbol(
        &iterator_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(function_prototype, "[Symbol.iterator]", 0, iterator_self),
    );
    define_builtin_symbol(
        &generator_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(function_prototype, "[Symbol.iterator]", 0, iterator_self),
    );
    // @trace REQ-BAOJS-002 %ArrayIteratorPrototype% / %StringIteratorPrototype%:
    // lazy one-step-per-next iterators over an Array/String. Installed under
    // sentinel keys the VM resolves at realm construction.
    let array_iterator_prototype = JsObject::new_with_prototype(Some(iterator_prototype.clone()));
    crate::gc::register_object(&array_iterator_prototype);
    define_builtin(
        &array_iterator_prototype,
        "next",
        builtin_native_with_length(function_prototype, "next", 0, array_iterator_next),
    );
    define_builtin_to_string_tag(&array_iterator_prototype, "Array Iterator");
    define_builtin_symbol(
        &array_iterator_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(function_prototype, "[Symbol.iterator]", 0, iterator_self),
    );
    let string_iterator_prototype = JsObject::new_with_prototype(Some(iterator_prototype.clone()));
    crate::gc::register_object(&string_iterator_prototype);
    define_builtin(
        &string_iterator_prototype,
        "next",
        builtin_native_with_length(function_prototype, "next", 0, string_iterator_next),
    );
    define_builtin_to_string_tag(&string_iterator_prototype, "String Iterator");
    define_builtin_symbol(
        &string_iterator_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(function_prototype, "[Symbol.iterator]", 0, iterator_self),
    );
    // Sentinel-key registration: the keys start with U+0000, so no source
    // identifier can spell them and no ordinary global read can reach them
    // (the VM's `resolve_intrinsic` is the only consumer).
    define_with_attributes(
        global,
        ITERATOR_PROTOTYPE_INTERNAL,
        Value::Object(iterator_prototype),
        PropertyAttributes::builtin(),
    );
    define_with_attributes(
        global,
        GENERATOR_PROTOTYPE_INTERNAL,
        Value::Object(generator_prototype),
        PropertyAttributes::builtin(),
    );
    define_with_attributes(
        global,
        ARRAY_ITERATOR_PROTOTYPE_INTERNAL,
        Value::Object(array_iterator_prototype),
        PropertyAttributes::builtin(),
    );
    define_with_attributes(
        global,
        STRING_ITERATOR_PROTOTYPE_INTERNAL,
        Value::Object(string_iterator_prototype),
        PropertyAttributes::builtin(),
    );
}

/// @trace REQ-PURE-015 AC11 resolves a realm-internal prototype installed
/// under a sentinel key by `install_generator_intrinsics`. Used by the VM at
/// realm construction; a missing entry is an engine invariant violation.
pub(crate) fn resolve_intrinsic(global: &ObjectRef, key: &str) -> Result<ObjectRef, JsError> {
    match global.borrow().get(&PropertyKey::from_str(key)) {
        Some(Value::Object(object)) => Ok(object),
        _ => Err(JsError::internal(format!(
            "realm is missing the `{key}` intrinsic"
        ))),
    }
}

// ---------------------------------------------------------------------------
// RegExp. @trace REQ-BAOJS-004 §21.2
//
// The instance is an ordinary object carrying a `CollectionSlot::RegExp`
// internal slot (the compiled matcher) and `lastIndex` as an ordinary own data
// property. `RegExp.prototype.exec` projects the match into the specified
// result array and mutates `lastIndex` through the property model, so the two
// never disagree.
// ---------------------------------------------------------------------------

fn install_regexp_builtins(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let regexp_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&regexp_prototype);
    define_builtin(
        &regexp_prototype,
        "exec",
        builtin_native_with_length(function_prototype, "exec", 1, regexp_exec),
    );
    define_builtin(
        &regexp_prototype,
        "test",
        builtin_native_with_length(function_prototype, "test", 1, regexp_test),
    );
    define_builtin(
        &regexp_prototype,
        "toString",
        builtin_native_with_length(
            function_prototype,
            "toString",
            0,
            regexp_prototype_to_string,
        ),
    );
    define_builtin_to_string_tag(&regexp_prototype, "RegExp");
    let regexp_constructor = builtin_constructor_function("RegExp", 2, regexp_constructor);
    regexp_constructor.set_proto(Some(function_prototype.clone()));
    regexp_constructor.define("prototype", Value::Object(regexp_prototype.clone()));
    define_builtin(
        &regexp_prototype,
        "constructor",
        Value::Function(regexp_constructor.clone()),
    );
    define_builtin(global, "RegExp", Value::Function(regexp_constructor));
}

/// @trace REQ-BAOJS-004 §21.2.3.1 RegExpCreate for the constructor, the
/// literal path and `RegExp(pattern, flags)` with a RegExp first argument.
pub(crate) fn create_regexp(
    vm: &mut Vm,
    pattern: &Value,
    flags: Option<&Value>,
) -> Result<Value, JsError> {
    // §21.2.3.1 step 3-4: a RegExp pattern without a flags argument is
    // returned unchanged (the IsRegExp branch of the constructor).
    let (pattern_text, flags_text) = match pattern {
        Value::Object(object)
            if matches!(
                object.borrow().collection.as_ref(),
                Some(CollectionSlot::RegExp(_))
            ) =>
        {
            match flags {
                None => return Ok(pattern.clone()),
                Some(flags) => {
                    let flags_value = vm.to_string(flags)?;
                    let borrowed = object.borrow();
                    let Some(CollectionSlot::RegExp(regexp)) = &borrowed.collection else {
                        return Err(JsError::internal("regexp slot vanished"));
                    };
                    (regexp.source(), flags_value)
                }
            }
        }
        Value::Undefined => (JsString::from_str("(?:)"), JsString::from_str("")),
        other => {
            let text = vm.to_string(other)?;
            let flags = match flags {
                Some(flags) => vm.to_string(flags)?,
                None => JsString::from_str(""),
            };
            (text, flags)
        }
    };
    build_regexp(vm, pattern_text, &flags_text)
}

/// @trace REQ-BAOJS-004 RegExpAlloc + RegExpInitialize: compiles and binds the
/// instance. An invalid pattern/flag is the specified SyntaxError.
pub(crate) fn build_regexp(
    vm: &mut Vm,
    pattern: JsString,
    raw_flags: &JsString,
) -> Result<Value, JsError> {
    let regexp = crate::regexp::RegExp::new(pattern, &raw_flags.to_lossy_string())?;
    let prototype = resolve_prototype(&vm.realm_globals(), "RegExp")?;
    let object = JsObject::new_with_collection(
        Some(prototype),
        CollectionSlot::RegExp(crate::object::RegExpObject { regexp }),
    );
    crate::gc::register_object(&object);
    // §21.2.3.2 step 5: lastIndex starts at 0, writable, non-enumerable,
    // non-configurable.
    crate::object::define_with_attributes(
        &object,
        "lastIndex",
        Value::Number(0.0),
        PropertyAttributes {
            writable: true,
            configurable: false,
            enumerable: false,
        },
    );
    Ok(Value::Object(object))
}

fn regexp_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let pattern = arguments.first().cloned().unwrap_or(Value::Undefined);
    let flags = arguments.get(1);
    // §21.2.3.1: called as a function, a RegExp pattern without flags returns
    // the pattern unchanged; under `new`, the instance is prepared by the VM
    // (the `this` receiver) and initialised here.
    let value = create_regexp(vm, &pattern, flags)?;
    if let Some(Value::Object(instance)) = this {
        if let Value::Object(source) = &value
            && let Some(slot) = source.borrow().collection.clone()
            && let CollectionSlot::RegExp(regexp) = slot
        {
            instance.borrow_mut().collection = Some(CollectionSlot::RegExp(regexp));
            crate::gc::register_object(instance);
            crate::object::define_with_attributes(
                instance,
                "lastIndex",
                Value::Number(0.0),
                PropertyAttributes {
                    writable: true,
                    configurable: false,
                    enumerable: false,
                },
            );
            return Ok(Value::Object(instance.clone()));
        }
    }
    Ok(value)
}

fn require_regexp_object(
    this: Option<&Value>,
) -> Result<(ObjectRef, crate::regexp::RegExp), JsError> {
    if let Some(Value::Object(object)) = this {
        let regexp = {
            let borrowed = object.borrow();
            match &borrowed.collection {
                Some(CollectionSlot::RegExp(regexp)) => Some(regexp.regexp.clone()),
                _ => None,
            }
        };
        if let Some(regexp) = regexp {
            return Ok((object.clone(), regexp));
        }
    }
    Err(JsError::type_error(
        "RegExp method called on incompatible receiver",
    ))
}

/// @trace REQ-BAOJS-004 §21.2.3.2.1 RegExp.prototype.exec: the built-in exec
/// on a real RegExp instance (the generic fast path). `lastIndex` is read,
/// validated and written through the ordinary property model.
pub(crate) fn regexp_builtin_exec(
    vm: &mut Vm,
    object: &ObjectRef,
    regexp: &crate::regexp::RegExp,
    input: &JsString,
) -> Result<Value, JsError> {
    let last_index_key = PropertyKey::from_str("lastIndex");
    let flags = regexp.flags();
    let global_or_sticky = flags.global || flags.sticky;
    let start = if global_or_sticky {
        let value = Value::Object(object.clone()).get_property(&last_index_key)?;
        let number = vm.to_number(&value)?;
        if !number.is_finite() || number < 0.0 {
            return Ok(Value::Null);
        }
        number.trunc() as usize
    } else {
        0
    };
    let mut state = regexp.initial_state();
    state.set_last_index(start);
    let matched = regexp.exec(input.as_utf16(), &mut state);
    if global_or_sticky {
        let new_index = state.last_index();
        Value::Object(object.clone())
            .set_property(last_index_key, Value::Number(new_index as f64))?;
    }
    let Some(info) = matched else {
        return Ok(Value::Null);
    };
    regexp_match_result(vm, input, &info)
}

/// @trace REQ-BAOJS-004 §21.2.3.2.2 the match array: group 0 at index 0, the
/// capture groups after it (unmatched groups are `undefined`) and, when the
/// pattern has named groups, an own `groups` object.
fn regexp_match_result(
    vm: &mut Vm,
    input: &JsString,
    info: &crate::regexp::MatchInfo,
) -> Result<Value, JsError> {
    let prototype = vm.realm_array_prototype();
    let units = input.as_utf16();
    let groups = std::iter::once(Some(info.range.clone()))
        .chain(info.captures.iter().cloned())
        .map(|range| match range {
            Some(range) => Value::String(JsString::from_utf16(&units[range])),
            None => Value::Undefined,
        })
        .collect::<Vec<Value>>();
    let array = array_from_elements(groups, &prototype)?;
    let Value::Object(array_object) = &array else {
        return Err(JsError::internal("regexp match result is not an object"));
    };
    // @trace REQ-BAOJS-004 §21.2.3.2.2 steps 9-10: `index` is the match start
    // offset in UTF-16 units and `input` is the original input string, both
    // own ordinary data properties of the result array.
    crate::object::define_with_attributes(
        array_object,
        "index",
        Value::Number(info.range.start as f64),
        PropertyAttributes::ordinary(),
    );
    crate::object::define_with_attributes(
        array_object,
        "input",
        Value::String(input.clone()),
        PropertyAttributes::ordinary(),
    );
    if !info.named_groups.is_empty() {
        let groups_object = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
        crate::gc::register_object(&groups_object);
        for (name, range) in &info.named_groups {
            let value = match range {
                Some(range) => Value::String(JsString::from_utf16(&units[range.clone()])),
                None => Value::Undefined,
            };
            groups_object
                .borrow_mut()
                .set(PropertyKey::from_str(name), value)?;
        }
        crate::object::define_with_attributes(
            array_object,
            "groups",
            Value::Object(groups_object),
            PropertyAttributes::ordinary(),
        );
    }
    Ok(array)
}

/// @trace REQ-BAOJS-004 §21.2.3.2.1 RegExp.prototype.exec, including the
/// `Symbol.match`-style generic path: a non-RegExp receiver's `exec` is an
/// engine boundary only when it has no [[RegExpMatcher]] slot, which this
/// slice reports as the specified receiver TypeError.
fn regexp_exec(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, regexp) = require_regexp_object(this)?;
    let input = vm.to_string(arguments.first().unwrap_or(&Value::Undefined))?;
    regexp_builtin_exec(vm, &object, &regexp, &input)
}

fn regexp_test(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, regexp) = require_regexp_object(this)?;
    let input = vm.to_string(arguments.first().unwrap_or(&Value::Undefined))?;
    // §21.2.3.2.3 step 3: the built-in exec either returns null or an object.
    let result = regexp_builtin_exec(vm, &object, &regexp, &input)?;
    Ok(Value::Boolean(!matches!(result, Value::Null)))
}

/// @trace REQ-BAOJS-004 §21.2.3.6 RegExp.prototype.toString: `/source/flags`.
fn regexp_prototype_to_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "RegExp.prototype.toString requires a RegExp receiver",
        ));
    };
    let (source, flags) = {
        let borrowed = object.borrow();
        match &borrowed.collection {
            Some(CollectionSlot::RegExp(regexp)) => {
                (regexp.source(), regexp.regexp.flags().canonical_string())
            }
            _ => (JsString::from_str("(?:)"), String::new()),
        }
    };
    Ok(Value::String(JsString::from_str(&format!(
        "/{}/{flags}",
        source.to_lossy_string()
    ))))
}

/// @trace REQ-PURE-015 AC11 the three native methods of %GeneratorPrototype%.
/// They forward to the VM's single resume entry, which performs the receiver
/// check (a non-generator receiver is a TypeError), the done short-circuit and
/// the re-entrancy guard.
fn generator_next(vm: &mut Vm, this: Option<&Value>, args: &[Value]) -> Result<Value, JsError> {
    let sent = args.first().cloned().unwrap_or(Value::Undefined);
    vm.resume_generator(this, crate::vm::GeneratorResumeMode::Next, sent)
}
fn generator_return(vm: &mut Vm, this: Option<&Value>, args: &[Value]) -> Result<Value, JsError> {
    let sent = args.first().cloned().unwrap_or(Value::Undefined);
    vm.resume_generator(this, crate::vm::GeneratorResumeMode::Return, sent)
}
fn generator_throw(vm: &mut Vm, this: Option<&Value>, args: &[Value]) -> Result<Value, JsError> {
    let sent = args.first().cloned().unwrap_or(Value::Undefined);
    vm.resume_generator(this, crate::vm::GeneratorResumeMode::Throw, sent)
}

fn panic_with_unknown_family(family: &str) -> ! {
    panic!("unknown built-in error family `{family}`: the table and the constructor list diverged")
}

/// Adds the test262 host surface to a realm that opts into it. `print` is a
/// real host function; `$262.global` is a weak handle to the actual global, so
/// there is no `Rc` cycle. The three implemented members are real functions
/// (`createRealm`, `evalScript`, `gc`); the three missing members are
/// genuinely absent and are never replaced by always-throwing placeholders.
pub(crate) fn install_test262(global: &ObjectRef) {
    let _realm_guard = crate::vm::enter_realm_creation(global);
    let function_prototype = match resolve_prototype(global, "Function") {
        Ok(prototype) => prototype,
        Err(error) => {
            panic!("the ordinary realm must be installed before the test262 host face: {error}")
        }
    };
    let print_function = builtin_native(&function_prototype, "print", print);
    define_with_attributes(
        global,
        "print",
        print_function,
        PropertyAttributes::host_global(),
    );

    let host = JsObject::new_host_api();
    for (name, function) in [
        ("createRealm", create_realm as NativeFunction),
        ("evalScript", eval_script as NativeFunction),
        ("gc", gc as NativeFunction),
    ] {
        define_with_attributes(
            &host,
            name,
            builtin_native(&function_prototype, name, function),
            PropertyAttributes::host_global(),
        );
    }
    // @trace REQ-PURE-015 fill the realm back-reference that `evalScript`
    // compiles into. The host object is owned by `global` through the `$262`
    // property, so this is an Rc cycle between the realm and its `$262`
    // carrier — the same shape as the function/prototype pair and one that the
    // P2 GC (slice 4b) is expected to collect.
    host.borrow_mut().realm_global = Some(global.clone());
    define_with_attributes(
        &host,
        "global",
        Value::WeakObject(Rc::downgrade(global)),
        PropertyAttributes::ordinary(),
    );
    define_with_attributes(
        global,
        "$262",
        Value::Object(host),
        PropertyAttributes::host_global(),
    );
}

fn print(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let value = arguments.first().unwrap_or(&Value::Undefined);
    let text = vm.to_string(value)?;
    vm.print_line(&text.to_lossy_string());
    Ok(Value::Undefined)
}

/// `$262.createRealm()` (INTERPRETING.md): "creates a new ECMAScript Realm
/// ... and returns the `$262` property of the new realm's global object".
/// The new realm gets the full ordinary global plus its own test262 host face;
/// a fresh realm missing `$262` is an engine invariant, never a host
/// condition. @trace REQ-PURE-015
fn create_realm(
    _vm: &mut Vm,
    _this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let global = install();
    install_test262(&global);
    let host_key = PropertyKey::from_str("$262");
    match global.borrow().get(&host_key) {
        Some(Value::Object(host)) => Ok(Value::Object(host)),
        _ => Err(JsError::internal(
            "a freshly installed realm must carry its $262 host object",
        )),
    }
}

/// `$262.evalScript(sourceText)` (INTERPRETING.md): ParseScript in the
/// receiver's realm, "Parse errors cause the first error to be returned as a
/// throw completion", and the script's completion value is returned.
///
/// The receiver must be the `$262` object of a realm (the `realm_global`
/// back-reference); a detached receiver violates the host contract and raises
/// a TypeError. The nested VM runs with the default `NullHost` hooks, so
/// `print`/`console.log` issued *inside* `evalScript` are silent while it
/// runs — a documented boundary of this slice, never a value-shape change.
/// @trace REQ-PURE-015
fn eval_script(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let receiver = this.ok_or_else(|| {
        JsError::type_error("$262.evalScript must be called with the $262 object as its receiver")
    })?;
    let host = match receiver {
        Value::Object(host) if matches!(host.borrow().kind, ObjectKind::HostApi) => host.clone(),
        _ => {
            return Err(JsError::type_error(
                "$262.evalScript must be called with the $262 object as its receiver",
            ));
        }
    };
    let realm_global = host.borrow().realm_global.clone().ok_or_else(|| {
        JsError::type_error("$262.evalScript receiver is not attached to a realm")
    })?;
    let source = match arguments.first() {
        Some(Value::String(text)) => text.clone(),
        Some(other) => {
            return Err(JsError::type_error(format!(
                "$262.evalScript expects a string argument, got {}",
                other.type_of()
            )));
        }
        None => {
            return Err(JsError::type_error(
                "$262.evalScript expects a string argument",
            ));
        }
    };
    let program = match crate::compile(&source.to_lossy_string()) {
        Ok(program) => program,
        Err(error) => {
            return Err(JsError::syntax(format!(
                "$262.evalScript: {}",
                error.message
            )));
        }
    };
    let mut vm = Vm::with_globals(program, realm_global);
    vm.run()
}

/// `$262.gc` (INTERPRETING.md: "Must throw an exception if no capability
/// exists"). GC v1 (slice 4b, REQ-PURE-015) wires the real collector, so this
/// arm now runs a major collection over the live VM roots and returns
/// `undefined` — the capability exists, therefore it must not throw.
/// @trace REQ-PURE-015
fn gc(vm: &mut Vm, _this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    vm.collect_garbage();
    Ok(Value::Undefined)
}

fn console_log(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let mut parts = Vec::with_capacity(arguments.len());
    for value in arguments {
        parts.push(vm.to_string(value)?.to_lossy_string());
    }
    vm.console_line(&parts.join(" "));
    Ok(Value::Undefined)
}

fn math_abs(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    Ok(Value::Number(value.abs()))
}

/// @trace REQ-BAOJS-030 §20.2.2.15 Math.max: every argument is converted with
/// ToNumber in order; no argument yields -Infinity, any NaN yields NaN, and
/// +0 dominates -0.
fn math_max(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let mut result = f64::NEG_INFINITY;
    let mut saw_nan = false;
    for argument in arguments {
        let number = vm.to_number(argument)?;
        if number.is_nan() {
            saw_nan = true;
            continue;
        }
        if saw_nan {
            continue;
        }
        if number > result {
            result = number;
        } else if number == 0.0 && result == 0.0 && number.is_sign_positive() {
            result = 0.0;
        }
    }
    if saw_nan {
        return Ok(Value::Number(f64::NAN));
    }
    Ok(Value::Number(result))
}

/// @trace REQ-BAOJS-030 §20.2.2.17 Math.min: mirror of Math.max; -0 dominates
/// +0 and no argument yields +Infinity.
fn math_min(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let mut result = f64::INFINITY;
    let mut saw_nan = false;
    for argument in arguments {
        let number = vm.to_number(argument)?;
        if number.is_nan() {
            saw_nan = true;
            continue;
        }
        if saw_nan {
            continue;
        }
        if number < result {
            result = number;
        } else if number == 0.0 && result == 0.0 && number.is_sign_negative() {
            result = -0.0;
        }
    }
    if saw_nan {
        return Ok(Value::Number(f64::NAN));
    }
    Ok(Value::Number(result))
}

fn is_odd_integral_number(value: f64) -> bool {
    value.is_finite() && value.trunc() == value && (value % 2.0) != 0.0
}

/// @trace REQ-BAOJS-030 §20.2.2.26 Math.pow / Number::exponentiate: the full
/// special-case table (exponent NaN/±0 before base NaN; ±Infinity and ±0 bases
/// with odd-integer exponents; ±1 bases with infinite exponents yielding NaN).
fn number_exponentiate(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() {
        return f64::NAN;
    }
    if exponent == 0.0 {
        return 1.0;
    }
    if base.is_nan() {
        return f64::NAN;
    }
    if base == f64::INFINITY {
        return if exponent > 0.0 { f64::INFINITY } else { 0.0 };
    }
    if base == f64::NEG_INFINITY {
        return if exponent > 0.0 {
            if is_odd_integral_number(exponent) {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }
        } else if is_odd_integral_number(exponent) {
            -0.0
        } else {
            0.0
        };
    }
    if base == 0.0 {
        let positive = base.is_sign_positive();
        return if exponent > 0.0 {
            if positive || !is_odd_integral_number(exponent) {
                0.0
            } else {
                -0.0
            }
        } else if positive || !is_odd_integral_number(exponent) {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        };
    }
    if exponent == f64::INFINITY {
        return if base.abs() > 1.0 {
            f64::INFINITY
        } else if base.abs() == 1.0 {
            f64::NAN
        } else {
            0.0
        };
    }
    if exponent == f64::NEG_INFINITY {
        return if base.abs() > 1.0 {
            0.0
        } else if base.abs() == 1.0 {
            f64::NAN
        } else {
            f64::INFINITY
        };
    }
    if base < 0.0 && exponent.trunc() != exponent {
        return f64::NAN;
    }
    base.powf(exponent)
}

fn math_pow(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let base = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let exponent = vm.to_number(arguments.get(1).unwrap_or(&Value::Undefined))?;
    Ok(Value::Number(number_exponentiate(base, exponent)))
}

/// @trace REQ-BAOJS-030 §20.2.2.16 Math.floor: -0 stays -0, NaN stays NaN,
/// infinities pass through unchanged.
fn math_floor(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    Ok(Value::Number(value.floor()))
}

/// @trace REQ-PURE-015 the `in` operator's runtime (§13.10.1): step 5 checks
/// the right operand first (non-Object → TypeError, string primitive
/// included), step 6 then converts the key (`ToPropertyKey`) and walks the
/// [[Prototype]] chain. The native is never registered on the global object —
/// the VM hands it out through an internal callee handle no source identifier
/// can reach.
pub(crate) fn in_operator(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let key_value = arguments
        .first()
        .ok_or_else(|| JsError::internal("the `in` helper requires a key argument"))?;
    let target = arguments
        .get(1)
        .ok_or_else(|| JsError::internal("the `in` helper requires a target argument"))?;
    // §13.10.1 step 5: "If rightValue is not an Object, throw a TypeError
    // exception." A function is an Object; every primitive — string included —
    // is rejected here, before any key conversion.
    if !matches!(
        target,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    ) {
        return Err(JsError::type_error(format!(
            "cannot use the `in` operator on a {} (right-hand side must be an object)",
            target.type_of()
        )));
    }
    // §13.10.1 step 6: "Return ? HasProperty(rightValue,
    // ? ToPropertyKey(leftValue))."
    let key = vm.to_property_key(key_value)?;
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return match proxy_has(vm, Some(target), &[key_to_value(&key)])? {
            Value::Boolean(flag) => Ok(Value::Boolean(flag)),
            other => Ok(Value::Boolean(other.to_boolean())),
        };
    }
    Ok(Value::Boolean(has_property(target, &key)?))
}

/// @trace REQ-PURE-015 the presence walk behind the `in` helper (§7.3.11
/// HasProperty). Objects (and functions, which are objects) follow their
/// [[Prototype]] chain (§10.1.8.1 OrdinaryHasProperty). The operands were
/// already type-checked by `in_operator`'s step-5 gate, so this walk only
/// sees the object shapes.
fn has_property(target: &Value, key: &PropertyKey) -> Result<bool, JsError> {
    const MAX_PROTOTYPE_DEPTH: usize = 100;
    let mut current = Some(target.clone());
    let mut depth = 0usize;
    while let Some(holder) = current {
        let (present, next) = match &holder {
            Value::Object(object) => {
                let borrowed = object.borrow();
                (borrowed.has(key), borrowed.prototype.clone())
            }
            Value::WeakObject(weak) => {
                let object = weak
                    .upgrade()
                    .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
                (false, Some(PrototypeValue::Object(object)))
            }
            Value::Function(function) => {
                if function.properties.borrow().contains_key(key)
                    || function.accessors.borrow().contains_key(key)
                {
                    return Ok(true);
                }
                (false, function.proto.borrow().clone())
            }
            // Unreachable through the operator: `in_operator` rejects every
            // primitive before calling the walk. Kept explicit so the signature
            // stays total without a silent `Ok(false)` guess.
            _ => {
                return Err(JsError::internal(
                    "HasProperty called on a non-object target",
                ));
            }
        };
        if present {
            return Ok(true);
        }
        current = next.map(|prototype| prototype.to_value());
        depth += 1;
        if depth > MAX_PROTOTYPE_DEPTH {
            return Err(JsError::internal(
                "prototype chain exceeds the implemented depth limit",
            ));
        }
    }
    Ok(false)
}

/// @trace REQ-PURE-015 `GetTemplateObject` (§13.2.8.4) for tagged templates,
/// invoked through the VM's internal callee handle. `arguments[0]` is the
/// compiler-assigned site id; the remaining arguments are the static chunk
/// data in two equal halves — the cooked chunks (a NotEscapeSequence chunk
/// arrives as `undefined`) then the raw chunks.
///
/// Steps 2/3.1/16: the realm's [[TemplateMap]] is consulted first, and the
/// same Parse Node's array is returned unchanged on every later evaluation.
/// Steps 13/15: the minimal face of `SetIntegrityLevel(…, frozen)` installs
/// every element and the `raw` property non-writable and non-configurable,
/// and the VM's property write entry honours those descriptors.
pub(crate) fn template_object(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let site_value = arguments
        .first()
        .ok_or_else(|| JsError::internal("the template helper requires a site id"))?;
    let site = match site_value {
        Value::Number(number) if number.is_finite() && *number >= 0.0 => number::to_uint32(*number),
        _ => {
            return Err(JsError::internal(
                "the template helper requires a non-negative numeric site id",
            ));
        }
    };
    let chunks = &arguments[1..];
    if chunks.len() % 2 != 0 {
        return Err(JsError::internal(
            "the template helper requires equal cooked and raw chunk counts",
        ));
    }
    let count = chunks.len() / 2;
    let cooked = &chunks[..count];
    let raw = &chunks[count..];
    let realm = vm.realm_globals();
    let program = vm.current_program()?;
    if let Some(cached) = template_registry_lookup(&realm, &program, site) {
        return Ok(Value::Object(cached));
    }
    let prototype = vm.realm_array_prototype();
    let strings = frozen_template_array(cooked, &prototype)?;
    let raw_object = frozen_template_array(raw, &prototype)?;
    define_with_attributes(
        &strings,
        "raw",
        Value::Object(raw_object),
        PropertyAttributes {
            writable: false,
            configurable: false,
            enumerable: false,
        },
    );
    template_registry_store(&realm, &program, site, &strings);
    Ok(Value::Object(strings))
}

/// @trace REQ-PURE-015 one frozen template array: every element, the `raw`
/// property's carrier and the array's `length` are installed non-writable and
/// non-configurable. The VM's property write entry (`set_property_checked`)
/// honours the descriptor: a sloppy write is silently ignored and a strict
/// write raises a TypeError, which is the observable `SetIntegrityLevel(…,
/// frozen)` core of §13.2.8.4 steps 13/15.
fn frozen_template_array(chunks: &[Value], prototype: &ObjectRef) -> Result<ObjectRef, JsError> {
    let length = u32::try_from(chunks.len())
        .map_err(|_| JsError::range("template chunk count exceeds the array capacity"))?;
    let object = JsObject::try_new_array(length)?;
    JsObject::assign_prototype(&object, Some(PrototypeValue::Object(prototype.clone())));
    for (index, chunk) in chunks.iter().enumerate() {
        let key = PropertyKey::Index(index as u32);
        object.borrow_mut().set(key.clone(), chunk.clone())?;
        object.borrow_mut().attributes.insert(
            key,
            PropertyAttributes {
                writable: false,
                configurable: false,
                enumerable: true,
            },
        );
    }
    // @trace REQ-PURE-015 the array's `length` is non-writable after freeze.
    object.borrow_mut().attributes.insert(
        PropertyKey::from_str("length"),
        PropertyAttributes {
            writable: false,
            configurable: false,
            enumerable: false,
        },
    );
    // @trace REQ-PURE-015 the preventExtensions face of
    // `SetIntegrityLevel(…, frozen)`: a frozen array can no longer gain a new
    // own property, which is what `Object.isFrozen` observes and what the VM's
    // property write entry enforces for a key the object does not own.
    object.borrow_mut().extensible = false;
    // @trace REQ-PURE-015 GC v1: the template object is a tracked node.
    crate::gc::register_object(&object);
    Ok(object)
}

/// @trace REQ-PURE-015 the realm's [[TemplateMap]] (§13.2.8.4 step 2), keyed
/// by (realm global identity, program identity, site id). `Weak` handles let a
/// dead realm's or program's entries be pruned on the next access.
thread_local! {
    static TEMPLATE_REGISTRY: RefCell<Vec<TemplateMapEntry>> = const { RefCell::new(Vec::new()) };
}

struct TemplateMapEntry {
    realm: Weak<RefCell<JsObject>>,
    program: Weak<Program>,
    site: u32,
    template: ObjectRef,
}

fn template_registry_lookup(
    realm: &ObjectRef,
    program: &Rc<Program>,
    site: u32,
) -> Option<ObjectRef> {
    TEMPLATE_REGISTRY.with(|registry| {
        let registry = registry.borrow();
        registry.iter().find_map(|entry| {
            let live_realm = entry.realm.upgrade()?;
            let live_program = entry.program.upgrade()?;
            if Rc::ptr_eq(&live_realm, realm)
                && Rc::ptr_eq(&live_program, program)
                && entry.site == site
            {
                Some(entry.template.clone())
            } else {
                None
            }
        })
    })
}

fn template_registry_store(
    realm: &ObjectRef,
    program: &Rc<Program>,
    site: u32,
    template: &ObjectRef,
) {
    TEMPLATE_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.retain(|entry| entry.realm.strong_count() > 0 && entry.program.strong_count() > 0);
        registry.push(TemplateMapEntry {
            realm: Rc::downgrade(realm),
            program: Rc::downgrade(program),
            site,
            template: template.clone(),
        });
    });
}

/// @trace REQ-BAOJS-030 ECMA-402 / ECMA-262 §7.1.1.1 `ToObject`-style wrapper
/// creation for `new String(...)` and `ToObject` on a string primitive.
/// The wrapper's own properties follow the §10.4.3 String exotic descriptors.
pub(crate) fn define_string_wrapper(self_object: &ObjectRef, text: &JsString) {
    crate::object::define_string_wrapper_properties(self_object, text);
}

/// `Object.prototype.toString`. §20.1.3.6: the builtin tag is derived from the
/// receiver's internal slots (Array / Arguments / Function / Error / RegExp /
/// primitives), then `Get(O, @@toStringTag)` replaces it when it yields a
/// string; a throwing Get propagates unchanged. @trace REQ-PURE-015
pub(crate) fn object_to_string(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(value) = this else {
        return Ok(Value::String(JsString::from_str("[object Undefined]")));
    };
    if matches!(value, Value::Undefined) {
        return Ok(Value::String(JsString::from_str("[object Undefined]")));
    }
    if matches!(value, Value::Null) {
        return Ok(Value::String(JsString::from_str("[object Null]")));
    }
    let builtin_tag = match value {
        Value::Boolean(_) => "Boolean",
        Value::Number(_) => "Number",
        Value::BigInt(_) => "BigInt",
        Value::String(_) => "String",
        // @trace REQ-BAOJS-002 §20.4.3.6 Object.prototype.toString on a Symbol.
        Value::Symbol(_) => "Symbol",
        Value::Function(_) => "Function",
        Value::Object(_) | Value::WeakObject(_) => {
            let kind = value.as_object().map(|object| object.borrow().kind.clone());
            let is_regexp = value.as_object().is_some_and(|object| {
                matches!(
                    object.borrow().collection.as_ref(),
                    Some(CollectionSlot::RegExp(_))
                )
            });
            let boxed_tag = value.as_object().and_then(|object| {
                if crate::object::internal_property(&object, crate::object::DATE_VALUE_KEY)
                    .is_some()
                {
                    return Some("Date");
                }
                crate::object::internal_property(&object, crate::object::BOXED_PRIMITIVE_KEY).map(
                    |boxed| match boxed {
                        Value::Number(_) => "Number",
                        Value::Boolean(_) => "Boolean",
                        Value::Symbol(_) => "Symbol",
                        Value::BigInt(_) => "BigInt",
                        Value::String(_) => "String",
                        _ => "Object",
                    },
                )
            });
            if vm.is_error_instance(value) {
                "Error"
            } else if matches!(kind, Some(ObjectKind::Array(_))) {
                "Array"
            } else if matches!(kind, Some(ObjectKind::Arguments { .. })) {
                "Arguments"
            } else if is_regexp {
                "RegExp"
            } else if let Some(tag) = boxed_tag {
                tag
            } else if value.is_callable() {
                "Function"
            } else {
                "Object"
            }
        }
        Value::Undefined | Value::Null => unreachable!("handled above"),
    };
    let tag_key = PropertyKey::Symbol(crate::value::JsSymbol::well_known_to_string_tag());
    let tag = match value {
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => {
            let tag_value = vm.get_property_trap_aware(value, &tag_key)?;
            match tag_value {
                Value::String(text) => Some(text.to_lossy_string()),
                _ => None,
            }
        }
        // §20.1.3.6 step 3: a primitive receiver is wrapped, so `Get(O,
        // @@toStringTag)` consults the intrinsic prototype. Every primitive
        // type has a realm prototype; its tag (or a user-installed tag on that
        // prototype) overrides the builtin tag.
        Value::String(_)
        | Value::BigInt(_)
        | Value::Symbol(_)
        | Value::Number(_)
        | Value::Boolean(_) => {
            let constructor = match value {
                Value::String(_) => "String",
                Value::BigInt(_) => "BigInt",
                Value::Symbol(_) => "Symbol",
                Value::Number(_) => "Number",
                Value::Boolean(_) => "Boolean",
                _ => unreachable!("matched primitive arm"),
            };
            let globals = vm.realm_globals();
            let prototype = resolve_prototype(&globals, constructor)?;
            let tag_value = vm.get_property_trap_aware(&Value::Object(prototype), &tag_key)?;
            match tag_value {
                Value::String(text) => Some(text.to_lossy_string()),
                _ => None,
            }
        }
        Value::Undefined | Value::Null => None,
    };
    let tag = tag.unwrap_or_else(|| builtin_tag.to_owned());
    Ok(Value::String(JsString::from_str(&format!(
        "[object {tag}]"
    ))))
}

/// `Object.prototype.valueOf` (§20.1.3.4): returns `ToObject(this value)`; a
/// primitive receiver is boxed against its realm intrinsic prototype.
/// @trace REQ-PURE-015 @trace REQ-BAOJS-030
fn object_value_of(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let value = this.ok_or_else(|| {
        JsError::type_error("Object.prototype.valueOf called on null or undefined")
    })?;
    vm.to_object(value)
}

/// @trace REQ-BAOJS-014 §20.1.3.2 Object.prototype.hasOwnProperty: ToObject
/// the receiver, convert the argument with ToPropertyKey, then report
/// HasOwnProperty (own properties only; no [[Prototype]] walk).
fn object_prototype_has_own_property(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let receiver = match this {
        None | Some(Value::Undefined) | Some(Value::Null) => {
            return Err(JsError::type_error(
                "Object.prototype.hasOwnProperty called on null or undefined",
            ));
        }
        Some(value) => value.clone(),
    };
    let key_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let key = vm.to_property_key(&key_value)?;
    let found = match &receiver {
        Value::Object(object) => object.borrow().has(&key),
        Value::WeakObject(weak) => weak
            .upgrade()
            .ok_or_else(|| JsError::internal("weak receiver is dead"))?
            .borrow()
            .has(&key),
        Value::Function(function) => {
            function.accessors.borrow().contains_key(&key)
                || function.properties.borrow().contains_key(&key)
        }
        // §20.1.3.2 ToObject on a String wraps it; the wrapper's own
        // properties are its indices and `length`.
        Value::String(text) => match &key {
            PropertyKey::Index(index) => (*index as usize) < text.as_utf16().len(),
            PropertyKey::Name(name) => name.as_utf16() == &[108u16, 101, 110, 103, 116, 104][..],
            PropertyKey::Symbol(_) => false,
        },
        _ => false,
    };
    Ok(Value::Boolean(found))
}

/// @trace REQ-BAOJS-014 §20.1.2.2 Object.create(O, Properties): O must be an
/// Object or null; each own enumerable property of the Properties map is read
/// as a property descriptor and defined on the new object.
fn object_create(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let prototype = match arguments.first() {
        Some(Value::Object(object)) => Some(object.clone()),
        Some(Value::WeakObject(weak)) => Some(
            weak.upgrade()
                .ok_or_else(|| JsError::internal("weak prototype is dead"))?,
        ),
        Some(Value::Null) => None,
        Some(Value::Function(_)) => {
            return Err(JsError::unsupported(
                "Object.create with a function [[Prototype]] is outside the implemented surface",
            ));
        }
        _ => {
            return Err(JsError::type_error(
                "Object prototype may only be an Object or null",
            ));
        }
    };
    let object = JsObject::new_with_prototype(prototype);
    crate::gc::register_object(&object);
    let properties = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    if !matches!(properties, Value::Undefined) {
        let properties = vm.to_object(&properties)?;
        let target = Value::Object(object.clone());
        let keys = own_property_keys_trap_aware(vm, &properties)?;
        for key in keys {
            let Some(descriptor) = get_own_property_descriptor_internal(vm, &properties, &key)?
            else {
                continue;
            };
            if !descriptor.enumerable() {
                continue;
            }
            let property_descriptor_value = vm.get_property_trap_aware(&properties, &key)?;
            let property_descriptor = to_property_descriptor_input(vm, &property_descriptor_value)?;
            if !define_own_property_value(vm, &target, &key, &property_descriptor)? {
                return Err(JsError::type_error("Cannot define property"));
            }
        }
    }
    Ok(Value::Object(object))
}

/// `Function.prototype.call`: invokes the receiver function with the first
/// argument as `this` and the rest as arguments. A user-function target is
/// invoked through the VM's deferred-call channel so its result lands in the
/// calling instruction's destination register. @trace REQ-PURE-015
fn function_call(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = this.cloned().filter(Value::is_callable).ok_or_else(|| {
        JsError::type_error("Function.prototype.call requires a callable this value")
    })?;
    let this_argument = arguments.first().cloned().unwrap_or(Value::Undefined);
    let rest = arguments.get(1..).unwrap_or(&[]).to_vec();
    vm.invoke(&target, this_argument, rest)
}

/// `Function.prototype.apply`: invokes the receiver function with the first
/// argument as `this` and an array-like second argument as the argument list.
/// A nullish second argument means an empty list; a non-array object is an
/// explicit `Unsupported` because array-like objects of the P2 surface are not
/// implemented. @trace REQ-PURE-015
fn function_apply(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = this.cloned().filter(Value::is_callable).ok_or_else(|| {
        JsError::type_error("Function.prototype.apply requires a callable this value")
    })?;
    let this_argument = arguments.first().cloned().unwrap_or(Value::Undefined);
    let arguments_list = match arguments.get(1) {
        None | Some(Value::Undefined) | Some(Value::Null) => Vec::new(),
        Some(Value::Object(_)) | Some(Value::WeakObject(_)) | Some(Value::Function(_)) => {
            let list = arguments.get(1).cloned().expect("matched Some above");
            create_list_from_array_like(vm, &list)?
        }
        Some(_) => {
            return Err(JsError::type_error(
                "Function.prototype.apply argument list must be an object",
            ));
        }
    };
    vm.invoke(&target, this_argument, arguments_list)
}

/// @trace REQ-BAOJS-028 §20.2.3.2 Function.prototype.bind: creates a bound
/// exotic function with bound this/arguments, its `length` (max(0,
/// target.length - boundArgs.len())) and `name` ("bound " + targetName)
/// properties installed with the §10.3 attributes.
fn function_bind(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = this
        .cloned()
        .ok_or_else(|| JsError::type_error("Bind must be called on a function"))?;
    if !target.is_callable() {
        return Err(JsError::type_error("Bind must be called on a function"));
    }
    let bound_this = arguments.first().cloned().unwrap_or(Value::Undefined);
    let bound_args = arguments.get(1..).unwrap_or(&[]).to_vec();
    // §10.3.1 step 2: BoundFunctionCreate takes its [[Prototype]] from the
    // target's [[GetPrototypeOf]] before any length/name property read runs.
    let prototype_value = vm.prototype_of_trap_aware(&target)?;
    let prototype = prototype_value
        .as_ref()
        .and_then(PrototypeValue::from_value);
    let length_key = PropertyKey::from_str("length");
    // §10.3.1 step 5: a target without an own `length` contributes L = 0
    // without invoking the inherited/exotic Get.
    let has_own_length = match &target {
        Value::Function(function) => {
            function.properties.borrow().contains_key(&length_key)
                || function.accessors.borrow().contains_key(&length_key)
        }
        Value::Object(object) if proxy_slots_or_none(object).is_some() => {
            let proxy = proxy_slots_or_none(object)
                .ok_or_else(|| JsError::internal("bind proxy dispatch lost its slot"))?;
            !matches!(
                proxy_get_property_descriptor(vm, &proxy, &length_key)?,
                Value::Undefined
            )
        }
        Value::Object(object) => object.borrow().has(&length_key),
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| object.borrow().has(&length_key)),
        _ => false,
    };
    let target_length = if has_own_length {
        let value = vm.get_property_trap_aware(&target, &length_key)?;
        match value {
            Value::Number(number) if number.is_nan() => 0.0,
            Value::Number(number) if number.is_infinite() => number,
            Value::Number(number) => number.trunc(),
            _ => 0.0,
        }
    } else {
        0.0
    };
    let length = if target_length == f64::INFINITY {
        f64::INFINITY
    } else if target_length <= 0.0 {
        0.0
    } else {
        (target_length - bound_args.len() as f64).max(0.0)
    };
    let name_key = PropertyKey::from_str("name");
    let target_name = vm.get_property_trap_aware(&target, &name_key)?;
    let target_name = match target_name {
        Value::String(text) => text,
        _ => JsString::from_str(""),
    };
    let bound_name = JsString::from_str(&format!("bound {}", target_name.to_lossy_string()));
    let bound = JsFunction::bound(
        target, bound_this, bound_args, bound_name, length, prototype,
    );
    Ok(Value::Function(bound))
}

/// @trace REQ-BAOJS-028 §20.2.3.2 Function.prototype[@@hasInstance]: delegates
/// to §7.3.22 OrdinaryHasInstance with the receiver as the constructor.
fn function_prototype_has_instance(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(constructor) = this else {
        return Ok(Value::Boolean(false));
    };
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    Ok(Value::Boolean(
        vm.ordinary_has_instance(constructor, &value)?,
    ))
}

/// @trace REQ-BAOJS-028 §9.1.14 OrdinaryCreateFromConstructor for native
/// constructors that allocate their own instance: the single
/// `Get(NewTarget, "prototype")` already taken by the VM construct path is
/// consumed (`constructing_new_target_prototype`), never re-read; a function
/// `prototype` keeps strict identity as the instance's shared prototype edge.
/// A non-object prototype falls back to the intrinsic `%Object.prototype%` /
/// `%Array.prototype%` of the NewTarget's fixed realm (`GetFunctionRealm`); a
/// revoked Proxy NewTarget raises TypeError instead of taking a fallback.
pub(crate) fn ordinary_create_from_constructor(
    vm: &Vm,
    realm_fallback: impl FnOnce(&RealmSnapshot) -> Result<ObjectRef, JsError>,
) -> Result<Option<PrototypeValue>, JsError> {
    let Some(new_target) = vm.constructing_new_target() else {
        return Ok(None);
    };
    let raw = vm.constructing_new_target_prototype().ok_or_else(|| {
        JsError::internal(
            "OrdinaryCreateFromConstructor reached without the native construct context",
        )
    })?;
    match PrototypeValue::from_value(&raw) {
        Some(prototype) => Ok(Some(prototype)),
        None => {
            // GetPrototypeFromConstructor §9.1.14 step 4: the intrinsic
            // prototype of GetFunctionRealm(NewTarget), never the active VM
            // realm. A revoked Proxy propagates the TypeError from
            // realm_snapshot_of_checked.
            let snapshot = vm.realm_snapshot_of_checked(&new_target)?;
            Ok(Some(PrototypeValue::Object(realm_fallback(&snapshot)?)))
        }
    }
}

/// `Object` constructor. This slice has no wrapper-object conversion surface,
/// so both `new Object()` and `Object()` yield a fresh ordinary object rooted
/// at OrdinaryCreateFromConstructor's prototype (the realm's `Object.prototype`
/// for an ordinary construction). @trace REQ-PURE-015 @trace REQ-BAOJS-028
fn object_constructor(
    vm: &mut Vm,
    _this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let prototype = match ordinary_create_from_constructor(vm, |snapshot| {
        Ok(snapshot.object_prototype.clone())
    })? {
        Some(prototype) => prototype,
        None => PrototypeValue::Object(vm.active_native_realm()?.object_prototype),
    };
    let object = JsObject::new_with_shared_prototype(Some(prototype));
    crate::gc::register_object(&object);
    Ok(Value::Object(object))
}

/// @trace REQ-PURE-015 `Object.isFrozen` (§20.1.2.12): a non-object argument
/// — every primitive, including `undefined`/`null` — is frozen (`true`);
/// an object is frozen when `[[Extensible]]` is `false` and every own
/// descriptor is non-configurable, with data properties also non-writable.
fn object_is_frozen(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    Ok(Value::Boolean(test_integrity_level(vm, &target, true)?))
}

/// @trace REQ-PURE-015 `Object.isSealed` (§20.1.2.14): the same walk as
/// `isFrozen` without the data-property `writable` condition.
fn object_is_sealed(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    Ok(Value::Boolean(test_integrity_level(vm, &target, false)?))
}

/// @trace REQ-BAOJS-014 the `Function` constructor (§20.2.1.1 / §10.2.3):
/// `Function(p1, ..., pn, body)` parses the parameter and body strings in a
/// fresh global scope and returns a callable function object whose [[Prototype]]
/// is the realm's `Function.prototype`. The constructed function's closure
/// scope is the global environment (no captured bindings); strictness comes
/// solely from the body's own directive prologue, never from the caller.
fn function_constructor(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let texts: Vec<String> = arguments
        .iter()
        .map(|value| Ok(vm.to_string(value)?.to_lossy_string()))
        .collect::<Result<Vec<_>, JsError>>()?;
    let (parameters, body) = match texts.len() {
        0 => (String::new(), String::new()),
        1 => (String::new(), texts[0].clone()),
        count => (texts[..count - 1].join(","), texts[count - 1].clone()),
    };
    vm.construct_function(&parameters, &body)
}

/// `Array` constructor: `new Array(n)` creates a length-n array; otherwise the
/// arguments become elements. @trace REQ-PURE-015
fn array_constructor(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let prototype = match ordinary_create_from_constructor(vm, |snapshot| {
        Ok(snapshot.array_prototype.clone())
    })? {
        Some(prototype) => prototype,
        None => PrototypeValue::Object(vm.active_native_realm()?.array_prototype),
    };
    let object = if arguments.len() == 1 {
        if let Value::Number(requested) = arguments[0] {
            let length = number::to_uint32(requested);
            if f64::from(length) != requested {
                return Err(JsError::range("invalid array length"));
            }
            JsObject::try_new_array(length)?
        } else {
            let object = JsObject::try_new_array(1)?;
            object
                .borrow_mut()
                .set(PropertyKey::Index(0), arguments[0].clone())?;
            object
        }
    } else {
        let object = JsObject::try_new_array(
            u32::try_from(arguments.len())
                .map_err(|_| JsError::range("array length exceeds P1 capacity"))?,
        )?;
        for (index, argument) in arguments.iter().enumerate() {
            object.borrow_mut().set(
                PropertyKey::Index(
                    u32::try_from(index).map_err(|_| JsError::range("array index overflow"))?,
                ),
                argument.clone(),
            )?;
        }
        object
    };
    JsObject::assign_prototype(&object, Some(prototype));
    crate::gc::register_object(&object);
    Ok(Value::Object(object))
}

fn error_constructor_impl(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    family: &str,
) -> Result<Value, JsError> {
    let message = match arguments.first() {
        None | Some(Value::Undefined) => None,
        Some(value) => Some(vm.to_string(value)?),
    };
    match this {
        Some(Value::Object(object)) => {
            if let Some(message) = message {
                object
                    .borrow_mut()
                    .set(PropertyKey::from_str("message"), Value::String(message))?;
            }
            Ok(Value::Object(object.clone()))
        }
        _ => vm.make_error(family, message),
    }
}

fn error_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    error_constructor_impl(vm, this, arguments, "Error")
}

fn type_error_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    error_constructor_impl(vm, this, arguments, "TypeError")
}

fn reference_error_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    error_constructor_impl(vm, this, arguments, "ReferenceError")
}

fn range_error_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    error_constructor_impl(vm, this, arguments, "RangeError")
}

fn syntax_error_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    error_constructor_impl(vm, this, arguments, "SyntaxError")
}

fn eval_error_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    error_constructor_impl(vm, this, arguments, "EvalError")
}

/// `Error.prototype.toString`: `Name: message`, with the empty-name and
/// empty-message special cases of the specification. @trace REQ-PURE-015
fn error_to_string(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let value =
        this.ok_or_else(|| JsError::type_error("Error.prototype.toString called without this"))?;
    if !matches!(
        value,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    ) {
        return Err(JsError::type_error(
            "Error.prototype.toString called on a non-object receiver",
        ));
    }
    let name = match value.get_property(&PropertyKey::from_str("name"))? {
        Value::Undefined => "Error".to_owned(),
        other => vm.to_string(&other)?.to_lossy_string(),
    };
    let message = match value.get_property(&PropertyKey::from_str("message"))? {
        Value::Undefined => String::new(),
        other => vm.to_string(&other)?.to_lossy_string(),
    };
    let text = if name.is_empty() {
        message
    } else if message.is_empty() {
        name
    } else {
        format!("{name}: {message}")
    };
    Ok(Value::String(JsString::from_str(&text)))
}

// ---------------------------------------------------------------------------
// JSON (minimal correct subset). @trace REQ-PURE-015
//
// `JSON.parse` accepts the JSON grammar (RFC 8259): objects, arrays, strings
// (with the documented escapes and surrogate pairs), numbers, true/false/null.
// Anything outside the grammar is a `SyntaxError` — never a guessed value.
// `JSON.stringify` serialises objects, arrays, strings, finite numbers,
// booleans and null; cyclic structures and non-serialisable values fail
// closed instead of emitting wrong JSON.
// ---------------------------------------------------------------------------

fn json_parse(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    // `ToString` of an ordinary object is its `Object.prototype.toString`
    // result, so `JSON.parse({})` legitimately reaches the grammar and fails
    // as a `SyntaxError`; host objects have no string form here and fail
    // explicitly instead of manufacturing one.
    let text = match arguments.first() {
        None | Some(Value::Undefined) => {
            return Err(JsError::syntax("JSON.parse requires a text argument"));
        }
        Some(Value::String(value)) => value.to_lossy_string(),
        Some(Value::Number(_) | Value::BigInt(_) | Value::Boolean(_) | Value::Null) => vm
            .to_string(arguments.first().expect("matched Some above"))?
            .to_lossy_string(),
        // @trace REQ-BAOJS-002 §7.1.17 ToString(Symbol) throws the specified
        // TypeError, which JSON.parse surfaces as an engine TypeError.
        Some(Value::Symbol(_)) => {
            return Err(JsError::type_error(
                "Cannot convert a Symbol value to a string",
            ));
        }
        Some(value @ (Value::Object(_) | Value::WeakObject(_))) => {
            if matches!(
                value.as_object().map(|object| object.borrow().kind.clone()),
                Some(ObjectKind::Ordinary)
            ) {
                "[object Object]".to_owned()
            } else {
                return Err(JsError::unsupported_host_api(
                    "JSON.parse cannot read a string form of this object (host object)",
                ));
            }
        }
        Some(Value::Function(_)) => {
            return Err(JsError::unsupported(
                "JSON.parse of a function value requires its ToString form (P2)",
            ));
        }
    };
    let object_prototype = vm.realm_object_prototype();
    let array_prototype = vm.realm_array_prototype();
    let outcome = (|| -> Result<Value, JsError> {
        let mut parser = JsonParser {
            units: text.encode_utf16().collect::<Vec<_>>(),
            position: 0,
            depth: 0,
            object_prototype: object_prototype.clone(),
            array_prototype: array_prototype.clone(),
        };
        parser.skip_json_whitespace();
        let value = parser.parse_value()?;
        parser.skip_json_whitespace();
        if parser.position != parser.units.len() {
            return Err(JsError::syntax(
                "JSON.parse: unexpected trailing characters",
            ));
        }
        Ok(value)
    })();
    outcome.map_err(|error| materialize_json_parse_error(vm, error))
}

fn json_stringify(
    _vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // Replacer and space change the algorithm's shape; ignoring them would
    // emit JSON that silently differs from the specified output, so an
    // applicable replacer/space fails closed.
    match arguments.get(1) {
        None | Some(Value::Undefined | Value::Null) => {}
        Some(Value::Function(_)) => {
            return Err(JsError::unsupported(
                "JSON.stringify replacer functions are not implemented (P2)",
            ));
        }
        Some(value @ (Value::Object(_) | Value::WeakObject(_))) => {
            if matches!(
                value.as_object().map(|object| object.borrow().kind.clone()),
                Some(ObjectKind::Array(_))
            ) {
                return Err(JsError::unsupported(
                    "JSON.stringify replacer arrays are not implemented (P2)",
                ));
            }
            // Any other object is not callable and not an array: ignored.
        }
        Some(_) => {}
    }
    if let Some(space) = arguments.get(2)
        && !matches!(space, Value::Undefined)
    {
        return Err(JsError::unsupported(
            "JSON.stringify space/indentation is not implemented (P2)",
        ));
    }
    let value = match arguments.first() {
        None | Some(Value::Undefined) | Some(Value::Function(_)) => Value::Undefined,
        Some(value) => value.clone(),
    };
    let mut writer = JsonWriter { parts: Vec::new() };
    match writer.write_value(&value, &mut Vec::new())? {
        JsonWrite::Emitted => {
            let text: String = writer.parts.into_iter().collect();
            Ok(Value::String(JsString::from_str(&text)))
        }
        JsonWrite::Undefined => Ok(Value::Undefined),
    }
}

struct JsonParser {
    units: Vec<u16>,
    position: usize,
    depth: usize,
    /// Realm prototypes for the values the parser builds.
    /// @trace REQ-PURE-015
    object_prototype: ObjectRef,
    array_prototype: ObjectRef,
}

impl JsonParser {
    fn peek(&self) -> Option<u16> {
        self.units.get(self.position).copied()
    }

    fn bump(&mut self) -> Option<u16> {
        let unit = self.peek();
        if unit.is_some() {
            self.position += 1;
        }
        unit
    }

    fn skip_json_whitespace(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.position += 1;
        }
    }

    fn expect(&mut self, unit: u16, what: &str) -> Result<(), JsError> {
        if self.bump() == Some(unit) {
            Ok(())
        } else {
            Err(JsError::syntax(format!("JSON.parse: expected {what}")))
        }
    }

    fn parse_value(&mut self) -> Result<Value, JsError> {
        match self.peek() {
            None => Err(JsError::syntax("JSON.parse: unexpected end of input")),
            Some(0x7b) => self.parse_object(), // {
            Some(0x5b) => self.parse_array(),  // [
            Some(0x22) => Ok(Value::String(self.parse_string()?)),
            Some(0x2d | 0x30..=0x39) => self.parse_number(),
            Some(0x74) => self.parse_keyword("true", Value::Boolean(true)),
            Some(0x66) => self.parse_keyword("false", Value::Boolean(false)),
            Some(0x6e) => self.parse_keyword("null", Value::Null),
            Some(_) => Err(JsError::syntax("JSON.parse: unexpected token")),
        }
    }

    fn parse_keyword(&mut self, keyword: &str, value: Value) -> Result<Value, JsError> {
        for expected in keyword.encode_utf16() {
            if self.bump() != Some(expected) {
                return Err(JsError::syntax(format!("JSON.parse: expected `{keyword}`")));
            }
        }
        Ok(value)
    }

    fn parse_object(&mut self) -> Result<Value, JsError> {
        if self.depth >= 256 {
            return Err(JsError::range("JSON.parse: maximum nesting depth exceeded"));
        }
        self.depth += 1;
        self.expect(0x7b, "`{`")?;
        let object = JsObject::new_with_prototype(Some(self.object_prototype.clone()));
        self.skip_json_whitespace();
        if self.peek() == Some(0x7d) {
            self.bump();
            self.depth -= 1;
            return Ok(Value::Object(object));
        }
        loop {
            self.skip_json_whitespace();
            let key = self.parse_string()?;
            self.skip_json_whitespace();
            self.expect(0x3a, "`:` after object key")?;
            self.skip_json_whitespace();
            let value = self.parse_value()?;
            object
                .borrow_mut()
                .set(PropertyKey::from_string(&key), value)?;
            self.skip_json_whitespace();
            match self.bump() {
                Some(0x2c) => continue, // ,
                Some(0x7d) => break,    // }
                _ => {
                    self.depth -= 1;
                    return Err(JsError::syntax("JSON.parse: expected `,` or `}` in object"));
                }
            }
        }
        self.depth -= 1;
        Ok(Value::Object(object))
    }

    fn parse_array(&mut self) -> Result<Value, JsError> {
        if self.depth >= 256 {
            return Err(JsError::range("JSON.parse: maximum nesting depth exceeded"));
        }
        self.depth += 1;
        self.expect(0x5b, "`[`")?;
        let mut elements: Vec<Value> = Vec::new();
        self.skip_json_whitespace();
        if self.peek() == Some(0x5d) {
            self.bump();
            self.depth -= 1;
            return array_from_elements(elements, &self.array_prototype);
        }
        loop {
            self.skip_json_whitespace();
            elements.push(self.parse_value()?);
            self.skip_json_whitespace();
            match self.bump() {
                Some(0x2c) => continue, // ,
                Some(0x5d) => break,    // ]
                _ => {
                    self.depth -= 1;
                    return Err(JsError::syntax("JSON.parse: expected `,` or `]` in array"));
                }
            }
        }
        self.depth -= 1;
        array_from_elements(elements, &self.array_prototype)
    }

    fn parse_string(&mut self) -> Result<JsString, JsError> {
        self.expect(0x22, "`\"` to start a string")?;
        let mut units: Vec<u16> = Vec::new();
        loop {
            let Some(unit) = self.bump() else {
                return Err(JsError::syntax("JSON.parse: unterminated string"));
            };
            match unit {
                0x22 => break, // closing quote
                0x5c => {
                    let escape = self
                        .bump()
                        .ok_or_else(|| JsError::syntax("JSON.parse: unterminated string escape"))?;
                    match escape {
                        0x22 => units.push(0x22), // \" (double quote)
                        0x5c => units.push(0x5c), // \\ (backslash)
                        0x2f => units.push(0x2f), // \/ (slash)
                        0x62 => units.push(0x08), // \b (backspace)
                        0x66 => units.push(0x0c), // \f (form feed)
                        0x6e => units.push(0x0a), // \n (line feed)
                        0x72 => units.push(0x0d), // \r (carriage return)
                        0x74 => units.push(0x09), // \t (tab)
                        0x75 => {
                            // RFC 8259 allows any `\uXXXX`; lone surrogates are
                            // preserved in the resulting string. @trace REQ-PURE-015
                            units.push(self.parse_hex4()?);
                        }
                        _ => {
                            return Err(JsError::syntax(
                                "JSON.parse: invalid string escape sequence",
                            ));
                        }
                    }
                }
                0x00..=0x1f => {
                    return Err(JsError::syntax(
                        "JSON.parse: unescaped control character in string",
                    ));
                }
                _ => units.push(unit),
            }
        }
        Ok(JsString::from_utf16(&units))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let Some(unit) = self.bump() else {
                return Err(JsError::syntax("JSON.parse: truncated unicode escape"));
            };
            let digit = match unit {
                0x30..=0x39 => unit - 0x30,      // 0-9
                0x41..=0x46 => unit - 0x41 + 10, // A-F
                0x61..=0x66 => unit - 0x61 + 10, // a-f
                _ => {
                    return Err(JsError::syntax("JSON.parse: invalid unicode escape digit"));
                }
            };
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<Value, JsError> {
        let start = self.position;
        if self.peek() == Some(0x2d) {
            self.bump(); // leading minus
        }
        // JSON integers have no leading zero except the literal `0`.
        match self.peek() {
            Some(0x30) => {
                self.bump();
            }
            // A lone `0` may not be followed by digits (`01` is invalid JSON).
            Some(0x31..=0x39) => {
                while matches!(self.peek(), Some(0x30..=0x39)) {
                    self.bump();
                }
            }
            _ => return Err(JsError::syntax("JSON.parse: invalid number")),
        }
        if self.peek() == Some(0x2e) {
            self.bump(); // .
            if !matches!(self.peek(), Some(0x30..=0x39)) {
                return Err(JsError::syntax("JSON.parse: digits required after `.`"));
            }
            while matches!(self.peek(), Some(0x30..=0x39)) {
                self.bump();
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.bump(); // e/E
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.bump(); // +/-
            }
            if !matches!(self.peek(), Some(0x30..=0x39)) {
                return Err(JsError::syntax("JSON.parse: digits required in exponent"));
            }
            while matches!(self.peek(), Some(0x30..=0x39)) {
                self.bump();
            }
        }
        let text: String = String::from_utf16_lossy(&self.units[start..self.position]);
        let parsed: f64 = text
            .parse()
            .map_err(|_| JsError::syntax(format!("JSON.parse: invalid number `{text}`")))?;
        Ok(Value::Number(parsed))
    }
}

fn array_from_elements(elements: Vec<Value>, prototype: &ObjectRef) -> Result<Value, JsError> {
    let length = u32::try_from(elements.len())
        .map_err(|_| JsError::range("JSON.parse: array length exceeds P1 capacity"))?;
    let object = JsObject::try_new_array(length)?;
    JsObject::assign_prototype(&object, Some(PrototypeValue::Object(prototype.clone())));
    for (index, element) in elements.into_iter().enumerate() {
        let index = u32::try_from(index)
            .map_err(|_| JsError::range("JSON.parse: array index exceeds P1 capacity"))?;
        object
            .borrow_mut()
            .set(PropertyKey::Index(index), element)?;
    }
    Ok(Value::Object(object))
}

enum JsonWrite {
    Emitted,
    Undefined,
}

struct JsonWriter {
    parts: Vec<String>,
}

impl JsonWriter {
    /// Emits one JSON value. `stack` holds the object/array ancestors for the
    /// cycle check; a cycle is a structural failure and must not produce
    /// silently wrong JSON. @trace REQ-PURE-015
    fn write_value(&mut self, value: &Value, stack: &mut Vec<usize>) -> Result<JsonWrite, JsError> {
        match value {
            Value::Undefined | Value::Function(_) => Ok(JsonWrite::Undefined),
            Value::Null => {
                self.parts.push("null".to_owned());
                Ok(JsonWrite::Emitted)
            }
            Value::Boolean(flag) => {
                self.parts
                    .push(if *flag { "true" } else { "false" }.to_owned());
                Ok(JsonWrite::Emitted)
            }
            Value::Number(number_value) => {
                // NaN and Infinity have no JSON representation: the
                // specification serialises them as `null`. @trace REQ-PURE-015
                self.parts.push(if number_value.is_finite() {
                    number::to_string(*number_value)
                } else {
                    "null".to_owned()
                });
                Ok(JsonWrite::Emitted)
            }
            // @trace REQ-PURE-015 JSON has no BigInt representation; the
            // specification throws a TypeError instead of guessing a number.
            Value::BigInt(_) => Err(JsError::type_error("Do not know how to serialize a BigInt")),
            Value::String(text) => {
                self.write_string(text.as_utf16());
                Ok(JsonWrite::Emitted)
            }
            Value::Object(object) => self.write_container(object, stack),
            Value::WeakObject(weak) => match weak.upgrade() {
                Some(object) => self.write_container(&object, stack),
                None => Err(JsError::internal(
                    "JSON.stringify found a dead global reference",
                )),
            },
            // @trace REQ-BAOJS-002 a Symbol has no JSON representation; an own
            // Symbol-valued property is skipped (SerializeJSONProperty returns
            // undefined for a Symbol, so it never reaches the output).
            Value::Symbol(_) => Ok(JsonWrite::Undefined),
        }
    }

    /// Serialises an object or array. The RefCell borrow covers only the
    /// direct key/element snapshot; every nested value is serialised after the
    /// borrow ends, so a self-referential container reaches the identity check
    /// instead of tripping the RefCell guard. @trace REQ-PURE-015
    fn write_container(
        &mut self,
        object: &ObjectRef,
        stack: &mut Vec<usize>,
    ) -> Result<JsonWrite, JsError> {
        let identity = Rc::as_ptr(object) as usize;
        if stack.contains(&identity) {
            return Err(JsError::type_error(
                "JSON.stringify cannot serialize cyclic structures",
            ));
        }
        // Snapshot the container shape (kind + direct members) first, then
        // release the borrow before recursing into child values.
        enum Container {
            Array(Vec<Option<Value>>),
            Ordinary(Vec<(PropertyKey, Value)>),
        }
        let container = {
            let borrowed = object.borrow();
            let to_json = PropertyKey::from_str("toJSON");
            if borrowed
                .data_get(&to_json)
                .is_some_and(|value| matches!(value, Value::Function(_)))
            {
                return Err(JsError::unsupported(
                    "JSON.stringify toJSON methods are not implemented (P2)",
                ));
            }
            match &borrowed.kind {
                ObjectKind::Array(elements) => Container::Array(elements.clone()),
                // @trace REQ-PURE-015 arguments serialises its enumerable
                // indices; `length` is non-enumerable and stays omitted.
                ObjectKind::Arguments { values, mapped } => {
                    let mut entries = Vec::with_capacity(values.len());
                    for (index, value) in values.iter().enumerate() {
                        let index = u32::try_from(index).map_err(|_| {
                            JsError::range("JSON.stringify arguments index overflow")
                        })?;
                        let resolved = match mapped.get(index as usize) {
                            Some(Some(cell)) => cell.borrow().value.clone(),
                            _ => value.clone(),
                        };
                        entries.push((PropertyKey::Index(index), resolved));
                    }
                    Container::Ordinary(entries)
                }
                ObjectKind::Ordinary => {
                    let mut entries: Vec<(PropertyKey, Value)> = borrowed
                        .data_pairs()
                        .iter()
                        .filter(|(key, _)| {
                            // JSON.stringify enumerates enumerable own
                            // properties only; builtin members carry the
                            // non-enumerable attribute set.
                            borrowed
                                .attributes
                                .get(key)
                                .is_none_or(|attributes| attributes.enumerable)
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                        .into_iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect();
                    // Deterministic output: integer-like keys in ascending
                    // numeric order, then named keys in UTF-16 lexicographic
                    // order; string-key creation order is not tracked (a
                    // documented slice boundary, never a value-shape change).
                    entries.sort_by(|(left, _), (right, _)| sort_property_keys(left, right));
                    Container::Ordinary(entries)
                }
                ObjectKind::HostApi => {
                    return Err(JsError::unsupported_host_api(
                        "JSON.stringify cannot serialize the test262 host object",
                    ));
                }
            }
        };
        stack.push(identity);
        let result = match container {
            Container::Array(elements) => {
                self.parts.push("[".to_owned());
                let mut emitted = false;
                for element in elements {
                    if emitted {
                        self.parts.push(",".to_owned());
                    }
                    let before = self.parts.len();
                    let written = match element {
                        Some(element) => self.write_value(&element, stack)?,
                        None => JsonWrite::Undefined,
                    };
                    match written {
                        JsonWrite::Emitted => emitted = true,
                        // Holes and unserialisable members become null.
                        JsonWrite::Undefined => {
                            self.parts.truncate(before);
                            self.parts.push("null".to_owned());
                            emitted = true;
                        }
                    }
                }
                self.parts.push("]".to_owned());
                Ok(JsonWrite::Emitted)
            }
            Container::Ordinary(entries) => {
                self.parts.push("{".to_owned());
                let mut emitted = false;
                for (key, property_value) in entries {
                    // Member syntax is `"key":value`: the key and its colon
                    // must be emitted before the value. An undefined/function
                    // value removes the whole member, key and colon included,
                    // so truncation restores the position from before the
                    // comma. @trace REQ-PURE-015
                    let before = self.parts.len();
                    if emitted {
                        self.parts.push(",".to_owned());
                    }
                    let key_text = property_key_to_string(&key);
                    let key_units: Vec<u16> = key_text.encode_utf16().collect();
                    self.write_string(&key_units);
                    self.parts.push(":".to_owned());
                    match self.write_value(&property_value, stack)? {
                        JsonWrite::Emitted => emitted = true,
                        JsonWrite::Undefined => self.parts.truncate(before),
                    }
                }
                self.parts.push("}".to_owned());
                Ok(JsonWrite::Emitted)
            }
        };
        stack.pop();
        result
    }

    fn write_string(&mut self, units: &[u16]) {
        let mut escaped = String::from("\"");
        let mut index = 0;
        while index < units.len() {
            let unit = units[index];
            match unit {
                0x22 => escaped.push_str("\\\""),
                0x5c => escaped.push_str("\\\\"),
                0x08 => escaped.push_str("\\b"),
                0x0c => escaped.push_str("\\f"),
                0x0a => escaped.push_str("\\n"),
                0x0d => escaped.push_str("\\r"),
                0x09 => escaped.push_str("\\t"),
                0x00..=0x1f => {
                    escaped.push_str(&format!("\\u{:04x}", unit));
                }
                _ => {
                    // Well-formed JSON.stringify: surrogate pairs recombine
                    // into the scalar; lone surrogates are emitted as `\uXXXX`
                    // escapes, never replaced or silently dropped.
                    if (0xd800..=0xdbff).contains(&unit)
                        && units
                            .get(index + 1)
                            .is_some_and(|next| (0xdc00..=0xdfff).contains(next))
                    {
                        let low = units[index + 1];
                        index += 1;
                        let combined = 0x1_0000
                            + ((u32::from(unit) - 0xd800) << 10)
                            + (u32::from(low) - 0xdc00);
                        let character = char::from_u32(combined).unwrap_or_else(|| {
                            panic!("valid surrogate pair failed scalar conversion")
                        });
                        escaped.push(character);
                    } else if (0xd800..=0xdfff).contains(&unit) {
                        escaped.push_str(&format!("\\u{:04x}", unit));
                    } else {
                        // Every non-surrogate UTF-16 unit maps to a scalar.
                        let character = char::from_u32(u32::from(unit)).unwrap_or_else(|| {
                            panic!("non-surrogate code unit failed scalar conversion")
                        });
                        escaped.push(character);
                    }
                }
            }
            index += 1;
        }
        escaped.push('"');
        self.parts.push(escaped);
    }
}

fn property_key_to_string(key: &PropertyKey) -> String {
    match key {
        PropertyKey::Index(index) => index.to_string(),
        PropertyKey::Name(name) => name.to_lossy_string(),
        // @trace REQ-BAOJS-002 a Symbol key has no string form; the readable
        // `Symbol(description)` text is used only where a debug string is
        // needed (JSON member keys are never Symbol-keyed properties, since a
        // Symbol-keyed own property is not string-keyed and is skipped).
        PropertyKey::Symbol(symbol) => match symbol.description() {
            Some(description) => format!("Symbol({})", description.to_lossy_string()),
            None => "Symbol()".to_owned(),
        },
    }
}

/// Materialises a `JSON.parse` grammar failure as a realm `SyntaxError`
/// object, so `catch` binds a value with `e instanceof SyntaxError === true`.
/// The realm's constructors are installed before any script runs; if the
/// prototype lookup fails the realm invariant is broken and must fail loudly.
/// @trace REQ-PURE-015
fn materialize_json_parse_error(vm: &mut Vm, error: JsError) -> JsError {
    if error.kind != ErrorKind::SyntaxError {
        return error;
    }
    match vm.make_error("SyntaxError", Some(JsString::from_str(&error.message))) {
        Ok(value) => JsError::thrown(value),
        Err(invariant) => panic!("the realm must provide SyntaxError: {invariant}"),
    }
}

/// ECMA-402 CanonicalizeLocaleList `[[InitializedLocale]]` detection: an
/// `Intl.Locale` instance contributes its internal locale record tag (read
/// directly from the internal slot, never through mutable `toString`).
/// Returns `None` for every non-Locale value.
fn locale_instance_tag(_vm: &mut Vm, value: &Value) -> Result<Option<String>, JsError> {
    Ok(crate::intl::locale_instance_tag(value))
}

/// @trace REQ-BAOJS-030 ECMA-402 §9.2.1 `CanonicalizeLocaleList`.
fn canonicalize_locale_argument_list(
    vm: &mut Vm,
    argument: Option<&Value>,
) -> Result<Vec<String>, JsError> {
    let Some(argument) = argument else {
        return Ok(Vec::new());
    };
    if matches!(argument, Value::Undefined) {
        return Ok(Vec::new());
    }
    let mut tags = Vec::new();
    if let Value::String(tag) = argument {
        push_locale_tag(&mut tags, &tag.to_lossy_string())?;
        return Ok(tags);
    }
    if let Some(tag) = locale_instance_tag(vm, argument)? {
        push_locale_tag(&mut tags, &tag)?;
        return Ok(tags);
    }
    // ToObject(null) is the specified TypeError; other primitives are boxed
    // and enumerated as array-likes via LengthOfArrayLike + HasProperty/Get.
    let object = vm.to_object(argument)?;
    let length_value = vm.get_property_trap_aware(&object, &PropertyKey::from_str("length"))?;
    let length = vm.to_length(&length_value)?;
    let length = usize::try_from(length)
        .map_err(|_| JsError::range("locale list length exceeds the supported capacity"))?;
    for index in 0..length {
        let key = PropertyKey::Index(
            u32::try_from(index).map_err(|_| JsError::range("locale index exceeds capacity"))?,
        );
        if !has_property_trap_aware(vm, &object, &key)? {
            continue;
        }
        let value = vm.get_property_trap_aware(&object, &key)?;
        let string_or_object = matches!(
            &value,
            Value::String(_) | Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
        );
        if !string_or_object {
            return Err(JsError::type_error(
                "Locale language tag must be a string or object",
            ));
        }
        let tag = if let Some(tag) = locale_instance_tag(vm, &value)? {
            tag
        } else {
            vm.to_string(&value)?.to_lossy_string()
        };
        push_locale_tag(&mut tags, &tag)?;
    }
    Ok(tags)
}

pub(crate) fn string_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    if !vm.is_construct_call()
        && let Some(Value::Symbol(symbol)) = arguments.first()
    {
        // §22.1.1.1 step 2.a call form: SymbolDescriptiveString(value).
        return Ok(Value::String(symbol_descriptive_string(symbol)));
    }
    let text = match arguments.first() {
        None => JsString::from_str(""),
        Some(value) => vm.to_string(value)?,
    };
    if vm.is_construct_call() {
        let Some(Value::Object(instance)) = this else {
            return Err(JsError::internal(
                "String constructor called through [[Construct]] without an instance",
            ));
        };
        let object = instance.clone();
        define_string_wrapper(&object, &text);
        Ok(Value::Object(object))
    } else {
        Ok(Value::String(text))
    }
}

/// @trace REQ-BAOJS-038 §6.1.5.1 SymbolDescriptiveString(sym):
/// `Symbol(` + description (if any) + `)`.
fn symbol_descriptive_string(symbol: &crate::value::JsSymbol) -> JsString {
    let text = match symbol.description() {
        Some(description) => format!("Symbol({})", description.to_lossy_string()),
        None => "Symbol()".to_owned(),
    };
    JsString::from_str(&text)
}

/// Recovers the primitive string carried by a `new String(...)` wrapper: the
/// constructor stores it as the wrapper's own `length` plus one own index
/// property per UTF-16 code unit (this slice has no dedicated boxed-string
/// object kind). `None` means the object does not carry that shape.
fn string_wrapper_data(object: &ObjectRef) -> Option<JsString> {
    if let Some(Value::String(text)) =
        crate::object::internal_property(object, crate::object::BOXED_PRIMITIVE_KEY)
    {
        return Some(text);
    }
    let borrowed = object.borrow();
    let length = match borrowed.get(&PropertyKey::from_str("length")) {
        Some(Value::Number(number)) => crate::number::to_uint32(number) as usize,
        _ => return None,
    };
    let mut units = Vec::with_capacity(length);
    for index in 0..length {
        match borrowed.get(&PropertyKey::Index(index as u32)) {
            Some(Value::String(character)) if character.len() == 1 => {
                units.push(character.as_utf16()[0]);
            }
            _ => return None,
        }
    }
    Some(JsString::from_utf16(&units))
}

/// `RequireObjectCoercible(this)` followed by `ToString(this)` — the receiver
/// rule shared by `String.prototype.charAt` and the locale/case methods
/// (§22.1.3.1). A String wrapper short-circuits to its string data; every
/// other receiver goes through the VM's `ToString` (which invokes user
/// `toString`/`valueOf` per §7.1.13).
fn string_this_to_string(vm: &mut Vm, this: Option<&Value>) -> Result<JsString, JsError> {
    match this {
        None | Some(Value::Undefined) | Some(Value::Null) => Err(JsError::type_error(
            "String.prototype method called on null or undefined",
        )),
        Some(Value::Object(object)) => {
            if let Some(text) = string_wrapper_data(object) {
                Ok(text)
            } else {
                vm.to_string(this.expect("matched Some above"))
            }
        }
        Some(other) => vm.to_string(other),
    }
}

/// `thisStringValue` (§21.1.3.8): a primitive string or a String wrapper
/// yields its string data; every other receiver is a TypeError. Shared by
/// `String.prototype.toString` and `valueOf`.
fn string_value_of(this: Option<&Value>) -> Result<JsString, JsError> {
    match this {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Object(object)) => string_wrapper_data(object).ok_or_else(|| {
            JsError::type_error("String.prototype method called on a non-string receiver")
        }),
        Some(Value::Undefined) | Some(Value::Null) | None => Err(JsError::type_error(
            "String.prototype method called on null or undefined",
        )),
        Some(_) => Err(JsError::type_error(
            "String.prototype method called on a non-string receiver",
        )),
    }
}

pub(crate) fn string_prototype_to_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::String(string_value_of(this)?))
}

pub(crate) fn string_prototype_value_of(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::String(string_value_of(this)?))
}

pub(crate) fn string_prototype_char_at(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let units = text.as_utf16();
    let position = match arguments.first() {
        None | Some(Value::Undefined) => 0.0,
        Some(value) => vm.to_number(value)?,
    };
    let position = if position.is_nan() {
        0.0
    } else {
        position.trunc()
    };
    let result = if position < 0.0 || position >= units.len() as f64 {
        JsString::from_str("")
    } else {
        JsString::from_code_unit(units[position as usize])
    };
    Ok(Value::String(result))
}

/// @trace REQ-PURE-015 `BigInt` constructor and minimal prototype face.
pub(crate) fn bigint_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    if vm.is_construct_call() {
        return Err(JsError::type_error("BigInt is not a constructor"));
    }
    let _ = this;
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let bigint = vm.to_bigint(&value)?;
    Ok(Value::BigInt(bigint))
}

pub(crate) fn bigint_as_int_n(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let bits = match arguments.first() {
        None | Some(Value::Undefined) => 0u64,
        Some(value) => {
            let number = vm.to_number(value)?;
            if number.is_nan() {
                0u64
            } else {
                let integer = number.trunc();
                if integer < 0.0 || integer > 9_007_199_254_740_991.0 {
                    return Err(JsError::range("Invalid BigInt.asIntN bits argument"));
                }
                integer as u64
            }
        }
    };
    let value = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let bigint = vm.to_bigint(&value)?;
    let reduced = number::bigint_as_int_n(bits, &bigint)
        .ok_or_else(|| JsError::range("Invalid BigInt.asIntN bits argument"))?;
    Ok(Value::BigInt(Rc::new(reduced)))
}

pub(crate) fn bigint_prototype_to_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = bigint_this_value(this)?;
    let radix = match arguments.first() {
        None | Some(Value::Undefined) => 10u32,
        Some(value) => {
            let integer = vm.to_integer_or_infinity(value)?;
            if !(2.0..=36.0).contains(&integer) {
                return Err(JsError::range(
                    "toString() radix argument must be between 2 and 36",
                ));
            }
            integer as u32
        }
    };
    Ok(Value::String(JsString::from_str(
        &value.to_str_radix(radix),
    )))
}

pub(crate) fn bigint_prototype_value_of(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let value = bigint_this_value(this)?;
    Ok(Value::BigInt(value))
}

pub(crate) fn bigint_prototype_to_locale_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = bigint_this_value(this)?;
    let text = value.to_str_radix(10);
    let locales = arguments.first();
    let options = arguments.get(1);
    let formatted = format_bigint_locale(vm, &text, locales, options)?;
    Ok(Value::String(JsString::from_str(&formatted)))
}

/// ECMAScript own-property enumeration order: integer-like keys first in
/// ascending numeric order, then string keys in creation order. The JSON
/// slice approximates the second half with lexicographic order; the observable
/// difference is key ordering only, never value shape.
fn sort_property_keys(left: &PropertyKey, right: &PropertyKey) -> std::cmp::Ordering {
    match (left, right) {
        (PropertyKey::Index(a), PropertyKey::Index(b)) => a.cmp(b),
        (PropertyKey::Index(_), PropertyKey::Name(_) | PropertyKey::Symbol(_)) => {
            std::cmp::Ordering::Less
        }
        (PropertyKey::Name(_), PropertyKey::Index(_)) => std::cmp::Ordering::Greater,
        (PropertyKey::Name(_), PropertyKey::Symbol(_)) => std::cmp::Ordering::Less,
        (PropertyKey::Symbol(_), PropertyKey::Index(_) | PropertyKey::Name(_)) => {
            std::cmp::Ordering::Greater
        }
        (PropertyKey::Name(a), PropertyKey::Name(b)) => a.as_utf16().cmp(b.as_utf16()),
        (PropertyKey::Symbol(a), PropertyKey::Symbol(b)) => a.identity().cmp(&b.identity()),
    }
}

// ---------------------------------------------------------------------------
// @trace REQ-BAOJS-030 ES2020 built-in completion: Object static methods,
// property descriptors, Array.prototype.sort/slice/find, Number/Boolean/Date,
// String locale/case methods, the toLocaleString family, and the
// ToObject/ToLength/CoerceOptionsToObject helpers.
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-030 hidden property marking a function object as
/// non-extensible (JsFunction has no dedicated [[Extensible]] storage; the
/// marker is filtered from own-key enumeration like every internal slot).
pub(crate) const FUNCTION_NOT_EXTENSIBLE_KEY: &str = "\u{0}baojs-not-extensible";

fn value_is_object_like(value: &Value) -> bool {
    matches!(
        value,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    )
}

fn intl_error_to_js_error(error: crate::intl::IntlError) -> JsError {
    use crate::intl::IntlError;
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

fn is_value_extensible(target: &Value) -> bool {
    match target {
        Value::Object(object) => object.borrow().extensible,
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| object.borrow().extensible),
        Value::Function(function) => !function
            .properties
            .borrow()
            .contains_key(&PropertyKey::from_str(FUNCTION_NOT_EXTENSIBLE_KEY)),
        _ => false,
    }
}

fn prevent_extensions_value(target: &Value) -> Result<bool, JsError> {
    match target {
        Value::Object(object) => {
            object.borrow_mut().extensible = false;
            Ok(true)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            object.borrow_mut().extensible = false;
            Ok(true)
        }
        Value::Function(function) => {
            if !function
                .properties
                .borrow()
                .contains_key(&PropertyKey::from_str(FUNCTION_NOT_EXTENSIBLE_KEY))
            {
                function.define_property_with_attributes(
                    FUNCTION_NOT_EXTENSIBLE_KEY,
                    Value::Boolean(false),
                    PropertyAttributes::fixed_builtin(),
                );
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn has_property_trap_aware(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return Ok(proxy_has(vm, Some(target), &[key_to_value(key)])?.to_boolean());
    }
    has_property(target, key)
}

pub(crate) fn own_property_keys_trap_aware(
    vm: &mut Vm,
    target: &Value,
) -> Result<Vec<PropertyKey>, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        let keys_value = proxy_own_keys(vm, Some(target), &[])?;
        let Some(array) = keys_value.as_object() else {
            return Err(JsError::internal("ownKeys trap result is not an array"));
        };
        let length_value =
            Value::Object(array.clone()).get_property(&PropertyKey::from_str("length"))?;
        let length = vm.to_number(&length_value)?;
        if !length.is_finite() || length < 0.0 {
            return Ok(Vec::new());
        }
        let length = length.trunc().min(1_000_000.0) as u32;
        let mut keys = Vec::with_capacity(length as usize);
        for index in 0..length {
            let item = vm.get_property_trap_aware(&keys_value, &PropertyKey::Index(index))?;
            keys.push(vm.to_property_key(&item)?);
        }
        return Ok(keys);
    }
    Ok(target_own_keys(target))
}

#[derive(Clone, Debug)]
enum OwnDescriptor {
    Data {
        value: Value,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    },
    Accessor {
        get: Option<Value>,
        set: Option<Value>,
        enumerable: bool,
        configurable: bool,
    },
}

impl OwnDescriptor {
    fn is_accessor(&self) -> bool {
        matches!(self, Self::Accessor { .. })
    }

    fn configurable(&self) -> bool {
        match self {
            Self::Data { configurable, .. } | Self::Accessor { configurable, .. } => *configurable,
        }
    }

    fn enumerable(&self) -> bool {
        match self {
            Self::Data { enumerable, .. } | Self::Accessor { enumerable, .. } => *enumerable,
        }
    }
}

fn same_optional_value(left: &Option<Value>, right: &Option<Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => left.same_value(right),
        _ => false,
    }
}

fn same_accessor_value(left: &Option<Value>, right: &Option<Value>) -> bool {
    same_optional_value(left, right)
}

/// ECMA-262 `IsCompatiblePropertyDescriptor` for a complete descriptor
/// (`Proxy [[GetOwnProperty]]` validates the completed trap result).
fn is_compatible_complete_descriptor(
    extensible: bool,
    desc: &OwnDescriptor,
    current: Option<&OwnDescriptor>,
) -> bool {
    let Some(current) = current else {
        return extensible;
    };
    if current.configurable() {
        return true;
    }
    if desc.configurable() || desc.enumerable() != current.enumerable() {
        return false;
    }
    match (desc, current) {
        (
            OwnDescriptor::Data {
                value, writable, ..
            },
            OwnDescriptor::Data {
                value: current_value,
                writable: current_writable,
                ..
            },
        ) => {
            if !*current_writable {
                if *writable || !value.same_value(current_value) {
                    return false;
                }
            }
            true
        }
        (
            OwnDescriptor::Accessor { get, set, .. },
            OwnDescriptor::Accessor {
                get: current_get,
                set: current_set,
                ..
            },
        ) => same_accessor_value(get, current_get) && same_accessor_value(set, current_set),
        _ => false,
    }
}

/// ECMA-262 `IsCompatiblePropertyDescriptor` for a partial descriptor
/// (`Proxy [[DefineOwnProperty]]` checks the trap's present fields only).
fn is_compatible_partial_descriptor(
    extensible: bool,
    desc: &DescriptorInput,
    current: Option<&OwnDescriptor>,
) -> bool {
    let Some(current) = current else {
        return extensible;
    };
    if current.configurable() {
        return true;
    }
    if desc.configurable == Some(true) {
        return false;
    }
    if let Some(enumerable) = desc.enumerable
        && enumerable != current.enumerable()
    {
        return false;
    }
    match current {
        OwnDescriptor::Data {
            value: current_value,
            writable: current_writable,
            ..
        } => {
            if desc.has_accessor_fields() {
                return false;
            }
            if !*current_writable {
                if desc.writable == Some(true) {
                    return false;
                }
                if let Some(value) = &desc.value
                    && !value.same_value(current_value)
                {
                    return false;
                }
            }
            true
        }
        OwnDescriptor::Accessor {
            get: current_get,
            set: current_set,
            ..
        } => {
            if desc.has_data_fields() {
                return false;
            }
            if let Some(get) = &desc.get
                && !same_accessor_value(get, current_get)
            {
                return false;
            }
            if let Some(set) = &desc.set
                && !same_accessor_value(set, current_set)
            {
                return false;
            }
            true
        }
    }
}

fn function_default_attributes(function: &JsFunction, key: &PropertyKey) -> PropertyAttributes {
    if let PropertyKey::Name(name) = key {
        let units = name.as_utf16();
        if units == &[112u16, 114, 111, 116, 111, 116, 121, 112, 101][..] {
            return PropertyAttributes {
                writable: !function.is_class_constructor,
                configurable: false,
                enumerable: false,
            };
        }
        if units == &[108u16, 101, 110, 103, 116, 104][..] || units == &[110u16, 97, 109, 101][..] {
            return PropertyAttributes::function_length_name();
        }
    }
    PropertyAttributes::ordinary()
}

fn object_own_descriptor(
    object: &ObjectRef,
    key: &PropertyKey,
) -> Result<Option<OwnDescriptor>, JsError> {
    let borrowed = object.borrow();
    if let Some(accessor) = borrowed.accessors.get(key) {
        let attributes = borrowed
            .attributes
            .get(key)
            .copied()
            .unwrap_or(PropertyAttributes {
                writable: false,
                configurable: true,
                enumerable: true,
            });
        return Ok(Some(OwnDescriptor::Accessor {
            get: accessor.get.clone(),
            set: accessor.set.clone(),
            enumerable: attributes.enumerable,
            configurable: attributes.configurable,
        }));
    }
    if crate::object::is_internal_property_key(key) {
        return Ok(None);
    }
    match &borrowed.kind {
        ObjectKind::Arguments { values, mapped } => {
            if let PropertyKey::Index(index) = key {
                let position = *index as usize;
                let present = mapped.get(position).is_some_and(|entry| entry.is_some())
                    || position < values.len();
                if present {
                    let value = borrowed.get(key).unwrap_or(Value::Undefined);
                    let attributes = borrowed
                        .attributes
                        .get(key)
                        .copied()
                        .unwrap_or(PropertyAttributes::ordinary());
                    return Ok(Some(OwnDescriptor::Data {
                        value,
                        writable: attributes.writable,
                        enumerable: attributes.enumerable,
                        configurable: attributes.configurable,
                    }));
                }
            }
            if matches!(key, PropertyKey::Name(name) if is_length(name)) {
                let attributes =
                    borrowed
                        .attributes
                        .get(key)
                        .copied()
                        .unwrap_or(PropertyAttributes {
                            writable: true,
                            configurable: true,
                            enumerable: false,
                        });
                return Ok(Some(OwnDescriptor::Data {
                    value: Value::Number(values.len() as f64),
                    writable: attributes.writable,
                    enumerable: attributes.enumerable,
                    configurable: attributes.configurable,
                }));
            }
        }
        ObjectKind::Array(elements) => {
            if let PropertyKey::Index(index) = key {
                if let Some(Some(value)) = elements.get(*index as usize) {
                    let attributes = borrowed
                        .attributes
                        .get(key)
                        .copied()
                        .unwrap_or(PropertyAttributes::ordinary());
                    return Ok(Some(OwnDescriptor::Data {
                        value: value.clone(),
                        writable: attributes.writable,
                        enumerable: attributes.enumerable,
                        configurable: attributes.configurable,
                    }));
                }
            }
            if matches!(key, PropertyKey::Name(name) if is_length(name)) {
                let attributes =
                    borrowed
                        .attributes
                        .get(key)
                        .copied()
                        .unwrap_or(PropertyAttributes {
                            writable: true,
                            configurable: false,
                            enumerable: false,
                        });
                return Ok(Some(OwnDescriptor::Data {
                    value: Value::Number(elements.len() as f64),
                    writable: attributes.writable,
                    enumerable: attributes.enumerable,
                    configurable: attributes.configurable,
                }));
            }
        }
        ObjectKind::Ordinary | ObjectKind::HostApi => {}
    }
    if let Some(value) = borrowed.data_get(key) {
        let attributes = borrowed
            .attributes
            .get(key)
            .copied()
            .unwrap_or(PropertyAttributes::ordinary());
        return Ok(Some(OwnDescriptor::Data {
            value: value.clone(),
            writable: attributes.writable,
            enumerable: attributes.enumerable,
            configurable: attributes.configurable,
        }));
    }
    Ok(None)
}

fn function_own_descriptor(
    function: &JsFunction,
    key: &PropertyKey,
) -> Result<Option<OwnDescriptor>, JsError> {
    if let Some(accessor) = function.accessors.borrow().get(key).cloned() {
        let attributes = function
            .attributes
            .borrow()
            .get(key)
            .copied()
            .unwrap_or(PropertyAttributes::ordinary());
        return Ok(Some(OwnDescriptor::Accessor {
            get: accessor.get,
            set: accessor.set,
            enumerable: attributes.enumerable,
            configurable: attributes.configurable,
        }));
    }
    if crate::object::is_internal_property_key(key) {
        return Ok(None);
    }
    let value = function.properties.borrow().get(key).cloned();
    if let Some(value) = value {
        let attributes = function
            .attributes
            .borrow()
            .get(key)
            .copied()
            .unwrap_or_else(|| function_default_attributes(function, key));
        return Ok(Some(OwnDescriptor::Data {
            value,
            writable: attributes.writable,
            enumerable: attributes.enumerable,
            configurable: attributes.configurable,
        }));
    }
    Ok(None)
}

fn ordinary_own_descriptor(
    target: &Value,
    key: &PropertyKey,
) -> Result<Option<OwnDescriptor>, JsError> {
    match target {
        Value::Object(object) => object_own_descriptor(object, key),
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            object_own_descriptor(&object, key)
        }
        Value::Function(function) => function_own_descriptor(function, key),
        _ => Err(JsError::type_error("target is not an object")),
    }
}

fn descriptor_to_js_object(vm: &mut Vm, descriptor: OwnDescriptor) -> Result<Value, JsError> {
    let object = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        match descriptor {
            OwnDescriptor::Data {
                value,
                writable,
                enumerable,
                configurable,
            } => {
                borrowed.set(PropertyKey::from_str("value"), value)?;
                borrowed.set(PropertyKey::from_str("writable"), Value::Boolean(writable))?;
                borrowed.set(
                    PropertyKey::from_str("enumerable"),
                    Value::Boolean(enumerable),
                )?;
                borrowed.set(
                    PropertyKey::from_str("configurable"),
                    Value::Boolean(configurable),
                )?;
            }
            OwnDescriptor::Accessor {
                get,
                set,
                enumerable,
                configurable,
            } => {
                borrowed.set(
                    PropertyKey::from_str("get"),
                    get.unwrap_or(Value::Undefined),
                )?;
                borrowed.set(
                    PropertyKey::from_str("set"),
                    set.unwrap_or(Value::Undefined),
                )?;
                borrowed.set(
                    PropertyKey::from_str("enumerable"),
                    Value::Boolean(enumerable),
                )?;
                borrowed.set(
                    PropertyKey::from_str("configurable"),
                    Value::Boolean(configurable),
                )?;
            }
        }
    }
    Ok(Value::Object(object))
}

fn get_own_property_descriptor_value(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
) -> Result<Value, JsError> {
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return proxy_get_property_descriptor(vm, &proxy, key);
    }
    match ordinary_own_descriptor(target, key)? {
        Some(descriptor) => descriptor_to_js_object(vm, descriptor),
        None => Ok(Value::Undefined),
    }
}

#[derive(Clone, Default)]
pub(crate) struct DescriptorInput {
    pub(crate) value: Option<Value>,
    pub(crate) writable: Option<bool>,
    pub(crate) get: Option<Option<Value>>,
    pub(crate) set: Option<Option<Value>>,
    pub(crate) enumerable: Option<bool>,
    pub(crate) configurable: Option<bool>,
}

impl DescriptorInput {
    fn has_data_fields(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }

    fn has_accessor_fields(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    /// @trace REQ-BAOJS-006 §6.2.6.4 CompletePropertyDescriptor: fills the
    /// omitted fields with their descriptor defaults so a partial trap result
    /// becomes the full descriptor the internal method returns.
    fn complete_own_descriptor(&self) -> OwnDescriptor {
        if self.has_accessor_fields() {
            OwnDescriptor::Accessor {
                get: self.get.clone().flatten(),
                set: self.set.clone().flatten(),
                enumerable: self.enumerable.unwrap_or(false),
                configurable: self.configurable.unwrap_or(false),
            }
        } else {
            OwnDescriptor::Data {
                value: self.value.clone().unwrap_or(Value::Undefined),
                writable: self.writable.unwrap_or(false),
                enumerable: self.enumerable.unwrap_or(false),
                configurable: self.configurable.unwrap_or(false),
            }
        }
    }
}

fn descriptor_property_present(vm: &mut Vm, target: &Value, name: &str) -> Result<bool, JsError> {
    has_property_trap_aware(vm, target, &PropertyKey::from_str(name))
}

fn descriptor_property_get(vm: &mut Vm, target: &Value, name: &str) -> Result<Value, JsError> {
    vm.get_property_trap_aware(target, &PropertyKey::from_str(name))
}

fn descriptor_accessor_value(value: Value, name: &str) -> Result<Option<Value>, JsError> {
    match value {
        Value::Undefined => Ok(None),
        other if other.is_callable() => Ok(Some(other)),
        _ => Err(JsError::type_error(format!(
            "{name} field of a property descriptor must be a function or undefined"
        ))),
    }
}

fn to_property_descriptor_input(vm: &mut Vm, value: &Value) -> Result<DescriptorInput, JsError> {
    if !value_is_object_like(value) {
        return Err(JsError::type_error(
            "Property description must be an object",
        ));
    }
    let mut descriptor = DescriptorInput::default();
    if descriptor_property_present(vm, value, "enumerable")? {
        descriptor.enumerable =
            Some(descriptor_property_get(vm, value, "enumerable")?.to_boolean());
    }
    if descriptor_property_present(vm, value, "configurable")? {
        descriptor.configurable =
            Some(descriptor_property_get(vm, value, "configurable")?.to_boolean());
    }
    if descriptor_property_present(vm, value, "value")? {
        descriptor.value = Some(descriptor_property_get(vm, value, "value")?);
    }
    if descriptor_property_present(vm, value, "writable")? {
        descriptor.writable = Some(descriptor_property_get(vm, value, "writable")?.to_boolean());
    }
    if descriptor_property_present(vm, value, "get")? {
        descriptor.get = Some(descriptor_accessor_value(
            descriptor_property_get(vm, value, "get")?,
            "get",
        )?);
    }
    if descriptor_property_present(vm, value, "set")? {
        descriptor.set = Some(descriptor_accessor_value(
            descriptor_property_get(vm, value, "set")?,
            "set",
        )?);
    }
    if descriptor.has_data_fields() && descriptor.has_accessor_fields() {
        return Err(JsError::type_error(
            "Invalid property descriptor: cannot specify both accessors and a value or writable",
        ));
    }
    Ok(descriptor)
}

fn descriptor_input_to_js_object(
    vm: &mut Vm,
    descriptor: &DescriptorInput,
) -> Result<Value, JsError> {
    let object = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        if let Some(value) = &descriptor.value {
            borrowed.set(PropertyKey::from_str("value"), value.clone())?;
        }
        if let Some(writable) = descriptor.writable {
            borrowed.set(PropertyKey::from_str("writable"), Value::Boolean(writable))?;
        }
        if let Some(get) = &descriptor.get {
            borrowed.set(
                PropertyKey::from_str("get"),
                get.clone().unwrap_or(Value::Undefined),
            )?;
        }
        if let Some(set) = &descriptor.set {
            borrowed.set(
                PropertyKey::from_str("set"),
                set.clone().unwrap_or(Value::Undefined),
            )?;
        }
        if let Some(enumerable) = descriptor.enumerable {
            borrowed.set(
                PropertyKey::from_str("enumerable"),
                Value::Boolean(enumerable),
            )?;
        }
        if let Some(configurable) = descriptor.configurable {
            borrowed.set(
                PropertyKey::from_str("configurable"),
                Value::Boolean(configurable),
            )?;
        }
    }
    Ok(Value::Object(object))
}

fn set_own_data_descriptor(
    target: &Value,
    key: PropertyKey,
    value: Value,
    attributes: PropertyAttributes,
) -> Result<bool, JsError> {
    match target {
        Value::Object(object) => {
            crate::gc::note_value(&value);
            let mut borrowed = object.borrow_mut();
            borrowed.accessors.remove(&key);
            borrowed.set(key.clone(), value)?;
            borrowed.attributes.insert(key, attributes);
            Ok(true)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            set_own_data_descriptor(&Value::Object(object), key, value, attributes)
        }
        Value::Function(function) => {
            crate::gc::note_value(&value);
            function.accessors.borrow_mut().remove(&key);
            function.properties.borrow_mut().insert(key.clone(), value);
            function.attributes.borrow_mut().insert(key, attributes);
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn set_own_accessor_descriptor(
    target: &Value,
    key: PropertyKey,
    get: Option<Value>,
    set: Option<Value>,
    attributes: PropertyAttributes,
) -> Result<bool, JsError> {
    match target {
        Value::Object(object) => {
            let is_array = matches!(object.borrow().kind, ObjectKind::Array(_));
            if is_array && let PropertyKey::Index(index) = &key {
                let requested = *index as usize + 1;
                if requested > 1_000_000 {
                    return Err(JsError::range("array length exceeds P1 capacity"));
                }
                let mut borrowed = object.borrow_mut();
                if let ObjectKind::Array(elements) = &mut borrowed.kind
                    && elements.len() < requested
                {
                    elements.resize(requested, None);
                }
            }
            if let Some(getter) = &get {
                crate::gc::note_value(getter);
            }
            if let Some(setter) = &set {
                crate::gc::note_value(setter);
            }
            object.borrow_mut().set_accessor(
                key,
                crate::object::PropertyAccessor { get, set },
                attributes,
            );
            Ok(true)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            set_own_accessor_descriptor(&Value::Object(object), key, get, set, attributes)
        }
        Value::Function(function) => {
            if let Some(getter) = &get {
                crate::gc::note_value(getter);
            }
            if let Some(setter) = &set {
                crate::gc::note_value(setter);
            }
            function.properties.borrow_mut().remove(&key);
            function
                .accessors
                .borrow_mut()
                .insert(key.clone(), crate::object::PropertyAccessor { get, set });
            function.attributes.borrow_mut().insert(key, attributes);
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn define_array_length_descriptor(
    vm: &mut Vm,
    object: &ObjectRef,
    key: &PropertyKey,
    descriptor: &DescriptorInput,
) -> Result<bool, JsError> {
    if descriptor.has_accessor_fields() {
        return Ok(false);
    }
    let (current_length, current_writable) = {
        let borrowed = object.borrow();
        let length = match &borrowed.kind {
            ObjectKind::Array(elements) => elements.len() as f64,
            _ => return Err(JsError::internal("array length descriptor on a non-array")),
        };
        let writable = borrowed
            .attributes
            .get(key)
            .map_or(true, |attributes| attributes.writable);
        (length, writable)
    };
    if descriptor.configurable == Some(true) || descriptor.enumerable == Some(true) {
        return Ok(false);
    }
    if descriptor.writable == Some(true) && !current_writable {
        return Ok(false);
    }
    if let Some(value) = &descriptor.value {
        let number = vm.to_number(value)?;
        let length = number::to_uint32(number);
        if f64::from(length) != number {
            return Err(JsError::range("Invalid array length"));
        }
        if !current_writable && f64::from(length) != current_length {
            return Ok(false);
        }
        object
            .borrow_mut()
            .set(key.clone(), Value::Number(f64::from(length)))?;
    }
    let writable = descriptor.writable.unwrap_or(current_writable);
    object.borrow_mut().attributes.insert(
        key.clone(),
        PropertyAttributes {
            writable,
            configurable: false,
            enumerable: false,
        },
    );
    Ok(true)
}

pub(crate) fn define_own_property_value(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
    descriptor: &DescriptorInput,
) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return proxy_define_property(vm, &proxy, key, descriptor);
    }
    if !value_is_object_like(target) {
        return Err(JsError::type_error("target must be an object"));
    }
    let is_array = require_object_target(target)
        .is_some_and(|object| matches!(object.borrow().kind, ObjectKind::Array(_)));
    if is_array
        && let Some(object) = require_object_target(target)
        && matches!(key, PropertyKey::Name(name) if is_length(name))
    {
        return define_array_length_descriptor(vm, &object, key, descriptor);
    }
    let descriptor_is_accessor = descriptor.has_accessor_fields();
    let descriptor_is_data = descriptor.has_data_fields();
    let current = ordinary_own_descriptor(target, key)?;
    if current.is_none() {
        if !is_value_extensible(target) {
            return Ok(false);
        }
        if let Some(object) = require_object_target(target)
            && let PropertyKey::Index(index) = key
        {
            let current_len = match &object.borrow().kind {
                ObjectKind::Array(elements) => Some(elements.len()),
                _ => None,
            };
            if let Some(current_len) = current_len {
                let length_key = PropertyKey::from_str("length");
                if *index as usize >= current_len {
                    let length_writable = object
                        .borrow()
                        .attributes
                        .get(&length_key)
                        .map_or(true, |attributes| attributes.writable);
                    if !length_writable {
                        return Ok(false);
                    }
                }
            }
        }
        if descriptor_is_accessor {
            let get = descriptor.get.clone().flatten();
            let set = descriptor.set.clone().flatten();
            let attributes = PropertyAttributes {
                writable: false,
                configurable: descriptor.configurable.unwrap_or(false),
                enumerable: descriptor.enumerable.unwrap_or(false),
            };
            return set_own_accessor_descriptor(target, key.clone(), get, set, attributes);
        }
        let value = descriptor.value.clone().unwrap_or(Value::Undefined);
        let attributes = PropertyAttributes {
            writable: descriptor.writable.unwrap_or(false),
            configurable: descriptor.configurable.unwrap_or(false),
            enumerable: descriptor.enumerable.unwrap_or(false),
        };
        return set_own_data_descriptor(target, key.clone(), value, attributes);
    }
    match current.expect("current descriptor checked present") {
        OwnDescriptor::Data {
            value: current_value,
            writable: current_writable,
            enumerable: current_enumerable,
            configurable: current_configurable,
        } => {
            if descriptor_is_accessor {
                if !current_configurable {
                    return Ok(false);
                }
                let get = descriptor.get.clone().flatten();
                let set = descriptor.set.clone().flatten();
                let attributes = PropertyAttributes {
                    writable: false,
                    configurable: descriptor.configurable.unwrap_or(current_configurable),
                    enumerable: descriptor.enumerable.unwrap_or(current_enumerable),
                };
                return set_own_accessor_descriptor(target, key.clone(), get, set, attributes);
            }
            if !current_configurable {
                if descriptor.configurable == Some(true) {
                    return Ok(false);
                }
                if let Some(enumerable) = descriptor.enumerable
                    && enumerable != current_enumerable
                {
                    return Ok(false);
                }
                if descriptor_is_data && !current_writable {
                    if descriptor.writable == Some(true) {
                        return Ok(false);
                    }
                    if let Some(value) = &descriptor.value
                        && !value.same_value(&current_value)
                    {
                        return Ok(false);
                    }
                }
            }
            let new_value = descriptor.value.clone().unwrap_or(current_value);
            let new_writable = descriptor.writable.unwrap_or(current_writable);
            let new_enumerable = descriptor.enumerable.unwrap_or(current_enumerable);
            let new_configurable = descriptor.configurable.unwrap_or(current_configurable);
            let attributes = PropertyAttributes {
                writable: new_writable,
                configurable: new_configurable,
                enumerable: new_enumerable,
            };
            set_own_data_descriptor(target, key.clone(), new_value, attributes)
        }
        OwnDescriptor::Accessor {
            get: current_get,
            set: current_set,
            enumerable: current_enumerable,
            configurable: current_configurable,
        } => {
            if descriptor_is_data {
                if !current_configurable {
                    return Ok(false);
                }
                let value = descriptor.value.clone().unwrap_or(Value::Undefined);
                let attributes = PropertyAttributes {
                    writable: descriptor.writable.unwrap_or(false),
                    configurable: descriptor.configurable.unwrap_or(current_configurable),
                    enumerable: descriptor.enumerable.unwrap_or(current_enumerable),
                };
                return set_own_data_descriptor(target, key.clone(), value, attributes);
            }
            if !current_configurable {
                if descriptor.configurable == Some(true) {
                    return Ok(false);
                }
                if let Some(enumerable) = descriptor.enumerable
                    && enumerable != current_enumerable
                {
                    return Ok(false);
                }
                if descriptor_is_accessor {
                    if let Some(get) = &descriptor.get {
                        let new_get = get.clone().unwrap_or(Value::Undefined);
                        let old_get = current_get.clone().unwrap_or(Value::Undefined);
                        if !new_get.same_value(&old_get) {
                            return Ok(false);
                        }
                    }
                    if let Some(set) = &descriptor.set {
                        let new_set = set.clone().unwrap_or(Value::Undefined);
                        let old_set = current_set.clone().unwrap_or(Value::Undefined);
                        if !new_set.same_value(&old_set) {
                            return Ok(false);
                        }
                    }
                }
            }
            let new_get = match &descriptor.get {
                Some(get) => get.clone(),
                None => current_get,
            };
            let new_set = match &descriptor.set {
                Some(set) => set.clone(),
                None => current_set,
            };
            let new_enumerable = descriptor.enumerable.unwrap_or(current_enumerable);
            let new_configurable = descriptor.configurable.unwrap_or(current_configurable);
            let attributes = PropertyAttributes {
                writable: false,
                configurable: new_configurable,
                enumerable: new_enumerable,
            };
            set_own_accessor_descriptor(target, key.clone(), new_get, new_set, attributes)
        }
    }
}

fn install_object_es2020_methods(object_constructor: &FunctionRef, function_prototype: &ObjectRef) {
    define_function_builtin(
        object_constructor,
        "getOwnPropertyDescriptor",
        builtin_native_with_length(
            function_prototype,
            "getOwnPropertyDescriptor",
            2,
            object_get_own_property_descriptor,
        ),
    );
    define_function_builtin(
        object_constructor,
        "defineProperty",
        builtin_native_with_length(
            function_prototype,
            "defineProperty",
            3,
            object_define_property,
        ),
    );
    define_function_builtin(
        object_constructor,
        "getPrototypeOf",
        builtin_native_with_length(
            function_prototype,
            "getPrototypeOf",
            1,
            object_get_prototype_of,
        ),
    );
    define_function_builtin(
        object_constructor,
        "setPrototypeOf",
        builtin_native_with_length(
            function_prototype,
            "setPrototypeOf",
            2,
            object_set_prototype_of,
        ),
    );
    define_function_builtin(
        object_constructor,
        "getOwnPropertyNames",
        builtin_native_with_length(
            function_prototype,
            "getOwnPropertyNames",
            1,
            object_get_own_property_names,
        ),
    );
    // @trace REQ-BAOJS-038 §20.1.2.1 Object.getOwnPropertySymbols (test262
    // propertyHelper / testIntl harness dependency).
    define_function_builtin(
        object_constructor,
        "getOwnPropertySymbols",
        builtin_native_with_length(
            function_prototype,
            "getOwnPropertySymbols",
            1,
            object_get_own_property_symbols,
        ),
    );
    // @trace REQ-BAOJS-038 §20.1.2.14 Object.getOwnPropertyDescriptors.
    define_function_builtin(
        object_constructor,
        "getOwnPropertyDescriptors",
        builtin_native_with_length(
            function_prototype,
            "getOwnPropertyDescriptors",
            1,
            object_get_own_property_descriptors,
        ),
    );
    // @trace REQ-BAOJS-038 §20.1.2.3 Object.defineProperties.
    define_function_builtin(
        object_constructor,
        "defineProperties",
        builtin_native_with_length(
            function_prototype,
            "defineProperties",
            2,
            object_define_properties,
        ),
    );
    // @trace REQ-BAOJS-038 §20.1.2.7 Object.fromEntries.
    define_function_builtin(
        object_constructor,
        "fromEntries",
        builtin_native_with_length(function_prototype, "fromEntries", 1, object_from_entries),
    );
    // @trace REQ-BAOJS-038 §20.1.2.12 Object.hasOwn.
    define_function_builtin(
        object_constructor,
        "hasOwn",
        builtin_native_with_length(function_prototype, "hasOwn", 2, object_has_own),
    );
    define_function_builtin(
        object_constructor,
        "keys",
        builtin_native_with_length(function_prototype, "keys", 1, object_keys),
    );
    define_function_builtin(
        object_constructor,
        "values",
        builtin_native_with_length(function_prototype, "values", 1, object_values),
    );
    define_function_builtin(
        object_constructor,
        "entries",
        builtin_native_with_length(function_prototype, "entries", 1, object_entries),
    );
    define_function_builtin(
        object_constructor,
        "assign",
        builtin_native_with_length(function_prototype, "assign", 2, object_assign),
    );
    define_function_builtin(
        object_constructor,
        "isExtensible",
        builtin_native_with_length(function_prototype, "isExtensible", 1, object_is_extensible),
    );
    define_function_builtin(
        object_constructor,
        "preventExtensions",
        builtin_native_with_length(
            function_prototype,
            "preventExtensions",
            1,
            object_prevent_extensions,
        ),
    );
    define_function_builtin(
        object_constructor,
        "freeze",
        builtin_native_with_length(function_prototype, "freeze", 1, object_freeze),
    );
    define_function_builtin(
        object_constructor,
        "seal",
        builtin_native_with_length(function_prototype, "seal", 1, object_seal),
    );
    define_function_builtin(
        object_constructor,
        "is",
        builtin_native_with_length(function_prototype, "is", 2, object_is),
    );
}

/// @trace REQ-BAOJS-038 §20.1.3.3 Object.prototype.propertyIsEnumerable(V):
/// ToObject(this), ToPropertyKey(V), then `IsEnumerable`: true iff `this` has
/// an own property named by the key whose [[Enumerable]] attribute is true.
/// Primitives (including strings, whose index properties are enumerable) are
/// first coerced with ToObject per the step-1 receiver rule.
fn object_prototype_property_is_enumerable(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(receiver_value) = this else {
        return Err(JsError::type_error(
            "Object.prototype.propertyIsEnumerable called on null or undefined",
        ));
    };
    if receiver_value.is_nullish() {
        return Err(JsError::type_error(
            "Object.prototype.propertyIsEnumerable called on null or undefined",
        ));
    }
    let object = vm.to_object(receiver_value)?;
    let key = vm.to_property_key(arguments.first().unwrap_or(&Value::Undefined))?;
    let descriptor = get_own_property_descriptor_value(vm, &object, &key)?;
    if matches!(descriptor, Value::Undefined) {
        return Ok(Value::Boolean(false));
    }
    let descriptor = to_property_descriptor_input(vm, &descriptor)?;
    Ok(Value::Boolean(descriptor.enumerable.unwrap_or(false)))
}

/// @trace REQ-BAOJS-038 §20.1.2.1 Object.getOwnPropertySymbols(O):
/// ToObject(O), then a new Array holding, in key order, every Symbol-valued
/// own key returned by OrdinaryOwnPropertyKeys(O). String keys and array
/// indices are skipped.
fn object_get_own_property_symbols(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    let keys = own_property_keys_trap_aware(vm, &target)?;
    let mut symbols = Vec::new();
    for key in keys {
        if let PropertyKey::Symbol(symbol) = key {
            symbols.push(Value::Symbol(symbol));
        }
    }
    let prototype = vm.realm_array_prototype();
    array_from_elements(symbols, &prototype)
}

/// @trace REQ-BAOJS-038 §20.1.2.14 Object.getOwnPropertyDescriptors(O):
/// ToObject(O), then a fresh ordinary object (realm Object.prototype) whose
/// own keys are `OwnPropertyKeys(O)`, each value being
/// `GetOwnPropertyDescriptor(O, key)` and each property enumerable.
fn object_get_own_property_descriptors(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    let keys = own_property_keys_trap_aware(vm, &target)?;
    let result = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&result);
    for key in keys {
        let descriptor_value = get_own_property_descriptor_value(vm, &target, &key)?;
        if matches!(descriptor_value, Value::Undefined) {
            continue;
        }
        define_with_attributes_keyed(
            &result,
            key,
            descriptor_value,
            PropertyAttributes::ordinary(),
        );
    }
    Ok(Value::Object(result))
}

/// @trace REQ-BAOJS-038 §20.1.2.3 Object.defineProperties(O, Properties):
/// all property descriptors are collected from the enumerable own properties
/// of `ToObject(Properties)` before any DefineProperty runs on `O`, so a
/// mid-way coercion error cannot leave a half-applied object.
fn object_define_properties(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Object.defineProperties called on non-object",
        ));
    }
    let properties_value = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let properties = vm.to_object(&properties_value)?;
    let keys = own_property_keys_trap_aware(vm, &properties)?;
    let mut descriptors = Vec::with_capacity(keys.len());
    for key in keys {
        let Some(descriptor) = get_own_property_descriptor_internal(vm, &properties, &key)? else {
            continue;
        };
        if !descriptor.enumerable() {
            continue;
        }
        let source = vm.get_property_trap_aware(&properties, &key)?;
        let property_descriptor = to_property_descriptor_input(vm, &source)?;
        descriptors.push((key, property_descriptor));
    }
    for (key, descriptor) in descriptors {
        if !define_own_property_value(vm, &target, &key, &descriptor)? {
            return Err(JsError::type_error("Cannot define property"));
        }
    }
    Ok(target)
}

/// @trace REQ-BAOJS-038 §20.1.2.12 Object.hasOwn(O, P):
/// ToObject(O), ToPropertyKey(P), HasOwnProperty.
fn object_has_own(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    Ok(Value::Boolean(
        get_own_property_descriptor_internal(vm, &target, &key)?.is_some(),
    ))
}

/// @trace REQ-BAOJS-038 §20.1.2.7 Object.fromEntries(iterable): consume the
/// iterable protocol, require every entry to be an Object, and create an
/// own enumerable data property per entry with `ToPropertyKey(entry[0])` and
/// `entry[1]` through CreateDataPropertyOrThrow.
fn object_from_entries(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let iterable = arguments.first().cloned().unwrap_or(Value::Undefined);
    if iterable.is_nullish() {
        return Err(JsError::type_error(
            "Object.fromEntries requires an iterable",
        ));
    }
    let result = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&result);
    let values = consume_iterable(vm, &iterable)?;
    for entry in values {
        if entry.is_primitive() {
            return Err(JsError::type_error("Iterator value is not an entry object"));
        }
        let key_value = vm.get_property_trap_aware(&entry, &PropertyKey::Index(0))?;
        let value_value = vm.get_property_trap_aware(&entry, &PropertyKey::Index(1))?;
        let key = vm.to_property_key(&key_value)?;
        define_with_attributes_keyed(&result, key, value_value, PropertyAttributes::ordinary());
    }
    Ok(Value::Object(result))
}

fn object_prototype_to_locale_string(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let receiver = vm.to_object(this.unwrap_or(&Value::Undefined))?;
    let method = vm.get_property_trap_aware(&receiver, &PropertyKey::from_str("toString"))?;
    if !method.is_callable() {
        return Err(JsError::type_error(
            "Object.prototype.toLocaleString: toString is not callable",
        ));
    }
    vm.call_sync(&method, receiver, Vec::new())
}

fn object_get_own_property_descriptor(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    get_own_property_descriptor_value(vm, &target, &key)
}

fn object_define_property(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Object.defineProperty called on non-object",
        ));
    }
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    let descriptor_value = arguments.get(2).cloned().unwrap_or(Value::Undefined);
    let descriptor = to_property_descriptor_input(vm, &descriptor_value)?;
    if !define_own_property_value(vm, &target, &key, &descriptor)? {
        return Err(JsError::type_error("Cannot redefine property"));
    }
    Ok(target)
}

fn object_get_prototype_of(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_get_prototype_of(vm, Some(&target), &[]);
    }
    Ok(target.prototype_of_value())
}

fn set_prototype_of_value(vm: &mut Vm, target: &Value, prototype: &Value) -> Result<bool, JsError> {
    let prototype_value = match prototype {
        Value::Null => None,
        Value::Object(object) => Some(PrototypeValue::Object(object.clone())),
        Value::WeakObject(weak) => {
            Some(PrototypeValue::Object(weak.upgrade().ok_or_else(|| {
                JsError::internal("weak reference is dead")
            })?))
        }
        Value::Function(function) => Some(PrototypeValue::Function(function.clone())),
        _ => {
            return Err(JsError::type_error("prototype must be an object or null"));
        }
    };
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return Ok(proxy_set_prototype_of(vm, Some(target), &[prototype.clone()])?.to_boolean());
    }
    match target {
        Value::Object(object) => {
            let same = match (&prototype_value, &object.borrow().prototype) {
                (None, None) => true,
                (Some(left), Some(right)) => left.same(right),
                _ => false,
            };
            if same {
                return Ok(true);
            }
            if !object.borrow().extensible {
                return Ok(false);
            }
            if let Some(candidate) = &prototype_value
                && prototype_chain_contains(vm, candidate, target)?
            {
                return Ok(false);
            }
            JsObject::assign_prototype(&object, prototype_value);
            Ok(true)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            set_prototype_of_value(vm, &Value::Object(object), prototype)
        }
        Value::Function(function) => {
            let same = match (&prototype_value, &function.proto.borrow().clone()) {
                (None, None) => true,
                (Some(left), Some(right)) => left.same(right),
                _ => false,
            };
            if same {
                return Ok(true);
            }
            if !is_value_extensible(target) {
                return Ok(false);
            }
            if let Some(candidate) = &prototype_value
                && prototype_chain_contains(vm, candidate, target)?
            {
                return Ok(false);
            }
            function.set_proto_value(prototype_value);
            Ok(true)
        }
        _ => Err(JsError::type_error("target must be an object")),
    }
}

fn prototype_chain_contains(
    vm: &mut Vm,
    start: &PrototypeValue,
    needle: &Value,
) -> Result<bool, JsError> {
    let mut current = Some(start.to_value());
    let mut depth = 0usize;
    while let Some(holder) = current {
        if let Some(expected) = PrototypeValue::from_value(needle)
            && PrototypeValue::from_value(&holder).is_some_and(|actual| actual.same(&expected))
        {
            return Ok(true);
        }
        current = vm.prototype_of_trap_aware(&holder)?;
        depth += 1;
        if depth > 100 {
            return Err(JsError::internal(
                "prototype chain exceeds the implemented depth limit",
            ));
        }
    }
    Ok(false)
}

fn object_set_prototype_of(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if target.is_nullish() {
        return Err(JsError::type_error(
            "Object.setPrototypeOf called on null or undefined",
        ));
    }
    let prototype = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    if !matches!(prototype, Value::Null) && !value_is_object_like(&prototype) {
        return Err(JsError::type_error(
            "Object.setPrototypeOf prototype must be an object or null",
        ));
    }
    if !value_is_object_like(&target) {
        return Ok(target);
    }
    if !set_prototype_of_value(vm, &target, &prototype)? {
        return Err(JsError::type_error("Cannot set prototype of object"));
    }
    Ok(target)
}

fn object_get_own_property_names(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    let keys = own_property_keys_trap_aware(vm, &target)?;
    let mut names = Vec::new();
    for key in keys {
        if matches!(key, PropertyKey::Symbol(_)) {
            continue;
        }
        names.push(key_to_value(&key));
    }
    let prototype = vm.realm_array_prototype();
    array_from_elements(names, &prototype)
}

#[derive(Clone, Copy)]
enum OwnEnumerableKind {
    Keys,
    Values,
    Entries,
}

fn object_enumerable_own(
    vm: &mut Vm,
    target: &Value,
    kind: OwnEnumerableKind,
) -> Result<Value, JsError> {
    let keys = own_property_keys_trap_aware(vm, target)?;
    let mut values = Vec::new();
    for key in keys {
        if matches!(key, PropertyKey::Symbol(_)) {
            continue;
        }
        let descriptor_value = get_own_property_descriptor_value(vm, target, &key)?;
        if matches!(descriptor_value, Value::Undefined) {
            continue;
        }
        let descriptor = to_property_descriptor_input(vm, &descriptor_value)?;
        if !descriptor.enumerable.unwrap_or(false) {
            continue;
        }
        match kind {
            OwnEnumerableKind::Keys => values.push(key_to_value(&key)),
            OwnEnumerableKind::Values => {
                values.push(vm.get_property_trap_aware(target, &key)?);
            }
            OwnEnumerableKind::Entries => {
                let value = vm.get_property_trap_aware(target, &key)?;
                let pair = array_from_elements(
                    vec![key_to_value(&key), value],
                    &vm.realm_array_prototype(),
                )?;
                values.push(pair);
            }
        }
    }
    let prototype = vm.realm_array_prototype();
    array_from_elements(values, &prototype)
}

fn object_keys(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    object_enumerable_own(vm, &target, OwnEnumerableKind::Keys)
}

fn object_values(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    object_enumerable_own(vm, &target, OwnEnumerableKind::Values)
}

fn object_entries(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    object_enumerable_own(vm, &target, OwnEnumerableKind::Entries)
}

fn object_assign(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(arguments.first().unwrap_or(&Value::Undefined))?;
    for source in arguments.iter().skip(1) {
        if source.is_nullish() {
            continue;
        }
        let from = vm.to_object(source)?;
        let keys = own_property_keys_trap_aware(vm, &from)?;
        for key in keys {
            let descriptor_value = get_own_property_descriptor_value(vm, &from, &key)?;
            if matches!(descriptor_value, Value::Undefined) {
                continue;
            }
            let descriptor = to_property_descriptor_input(vm, &descriptor_value)?;
            if !descriptor.enumerable.unwrap_or(false) {
                continue;
            }
            let value = vm.get_property_trap_aware(&from, &key)?;
            if !set_property_trap_aware(vm, &target, &key, value, &target)? {
                return Err(JsError::type_error(
                    "Object.assign cannot assign to a read-only property",
                ));
            }
        }
    }
    Ok(target)
}

fn object_is_extensible(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Ok(Value::Boolean(false));
    }
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        return Ok(Value::Boolean(
            proxy_is_extensible(vm, Some(&target), &[])?.to_boolean(),
        ));
    }
    Ok(Value::Boolean(is_value_extensible(&target)))
}

fn object_prevent_extensions(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Ok(target);
    }
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        if !proxy_prevent_extensions(vm, Some(&target), &[])?.to_boolean() {
            return Err(JsError::type_error("Cannot prevent extensions"));
        }
        return Ok(target);
    }
    prevent_extensions_value(&target)?;
    Ok(target)
}

fn set_integrity_level(vm: &mut Vm, target: &Value, frozen: bool) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        if !proxy_prevent_extensions(vm, Some(target), &[])?.to_boolean() {
            return Ok(false);
        }
        let keys = own_property_keys_trap_aware(vm, target)?;
        for key in keys {
            let descriptor_value = get_own_property_descriptor_value(vm, target, &key)?;
            if matches!(descriptor_value, Value::Undefined) {
                continue;
            }
            let mut descriptor = to_property_descriptor_input(vm, &descriptor_value)?;
            descriptor.configurable = Some(false);
            if frozen && !descriptor.has_accessor_fields() {
                descriptor.writable = Some(false);
            }
            if !define_own_property_value(vm, target, &key, &descriptor)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    prevent_extensions_value(target)?;
    let keys = own_property_keys_trap_aware(vm, target)?;
    for key in keys {
        let Some(current) = ordinary_own_descriptor(target, &key)? else {
            continue;
        };
        let descriptor = match current {
            OwnDescriptor::Data {
                value,
                writable,
                enumerable,
                ..
            } => DescriptorInput {
                value: Some(value),
                writable: Some(if frozen { false } else { writable }),
                get: None,
                set: None,
                enumerable: Some(enumerable),
                configurable: Some(false),
            },
            OwnDescriptor::Accessor {
                get,
                set,
                enumerable,
                ..
            } => DescriptorInput {
                value: None,
                writable: None,
                get: Some(get),
                set: Some(set),
                enumerable: Some(enumerable),
                configurable: Some(false),
            },
        };
        if !define_own_property_value(vm, target, &key, &descriptor)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn test_integrity_level(vm: &mut Vm, target: &Value, frozen: bool) -> Result<bool, JsError> {
    if !value_is_object_like(target) {
        return Ok(true);
    }
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        if proxy_is_extensible(vm, Some(target), &[])?.to_boolean() {
            return Ok(false);
        }
        let keys = own_property_keys_trap_aware(vm, target)?;
        for key in keys {
            let descriptor_value = get_own_property_descriptor_value(vm, target, &key)?;
            if matches!(descriptor_value, Value::Undefined) {
                continue;
            }
            let descriptor = to_property_descriptor_input(vm, &descriptor_value)?;
            if descriptor.configurable == Some(true) {
                return Ok(false);
            }
            if frozen && descriptor.has_data_fields() && descriptor.writable == Some(true) {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if is_value_extensible(target) {
        return Ok(false);
    }
    for key in own_property_keys_trap_aware(vm, target)? {
        let Some(current) = ordinary_own_descriptor(target, &key)? else {
            continue;
        };
        match current {
            OwnDescriptor::Data {
                writable,
                configurable,
                ..
            } => {
                if configurable {
                    return Ok(false);
                }
                if frozen && writable {
                    return Ok(false);
                }
            }
            OwnDescriptor::Accessor { configurable, .. } => {
                if configurable {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

fn object_freeze(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Ok(target);
    }
    if !set_integrity_level(vm, &target, true)? {
        return Err(JsError::type_error("Cannot freeze object"));
    }
    Ok(target)
}

fn object_seal(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Ok(target);
    }
    if !set_integrity_level(vm, &target, false)? {
        return Err(JsError::type_error("Cannot seal object"));
    }
    Ok(target)
}

fn object_is(_vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let left = arguments.first().unwrap_or(&Value::Undefined);
    let right = arguments.get(1).unwrap_or(&Value::Undefined);
    Ok(Value::Boolean(left.same_value(right)))
}

fn array_index_key(index: u64) -> PropertyKey {
    PropertyKey::from_str(&index.to_string())
}

fn array_like_length_value(vm: &mut Vm, target: &Value) -> Result<u64, JsError> {
    let length = vm.get_property_trap_aware(target, &PropertyKey::from_str("length"))?;
    vm.to_length(&length)
}

fn delete_property_or_throw(vm: &mut Vm, target: &Value, key: &PropertyKey) -> Result<(), JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        let deleted = proxy_delete(vm, Some(target), &[key_to_value(key)])?;
        if !deleted.to_boolean() {
            return Err(JsError::type_error("Cannot delete property"));
        }
        return Ok(());
    }
    if let Value::Function(function) = target {
        if function
            .attributes
            .borrow()
            .get(key)
            .is_some_and(|attributes| !attributes.configurable)
        {
            return Err(JsError::type_error("Cannot delete property"));
        }
        function.accessors.borrow_mut().remove(key);
        function.properties.borrow_mut().remove(key);
        function.attributes.borrow_mut().remove(key);
        return Ok(());
    }
    let Some(object) = require_object_target(target) else {
        return Err(JsError::internal("delete target is not an object"));
    };
    let (present, non_configurable) = {
        let borrowed = object.borrow();
        (
            borrowed.has(key),
            borrowed
                .attributes
                .get(key)
                .is_some_and(|attributes| !attributes.configurable),
        )
    };
    if !present {
        return Ok(());
    }
    if non_configurable {
        return Err(JsError::type_error("Cannot delete property"));
    }
    crate::value::ordinary_delete_own(&object, key);
    Ok(())
}

fn array_sort_compare(
    vm: &mut Vm,
    left: &Value,
    right: &Value,
    comparefn: Option<&Value>,
) -> Result<std::cmp::Ordering, JsError> {
    match (left, right) {
        (Value::Undefined, Value::Undefined) => return Ok(std::cmp::Ordering::Equal),
        (Value::Undefined, _) => return Ok(std::cmp::Ordering::Greater),
        (_, Value::Undefined) => return Ok(std::cmp::Ordering::Less),
        _ => {}
    }
    if let Some(comparefn) = comparefn {
        let result = vm.call_sync(
            comparefn,
            Value::Undefined,
            vec![left.clone(), right.clone()],
        )?;
        let number = vm.to_number(&result)?;
        if number.is_nan() {
            return Ok(std::cmp::Ordering::Equal);
        }
        return Ok(if number < 0.0 {
            std::cmp::Ordering::Less
        } else if number > 0.0 {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        });
    }
    let left_text = vm.to_string(left)?;
    let right_text = vm.to_string(right)?;
    Ok(left_text.as_utf16().cmp(right_text.as_utf16()))
}

fn stable_sort_values(
    vm: &mut Vm,
    items: Vec<Value>,
    comparefn: Option<&Value>,
) -> Result<Vec<Value>, JsError> {
    let length = items.len();
    let mut source = items;
    let mut buffer = vec![Value::Undefined; length];
    let mut width = 1usize;
    while width < length {
        let mut start = 0usize;
        while start < length {
            let middle = (start + width).min(length);
            let end = (start + width.saturating_mul(2)).min(length);
            let mut left = start;
            let mut right = middle;
            let mut out = start;
            while left < middle && right < end {
                let ordering = array_sort_compare(vm, &source[left], &source[right], comparefn)?;
                if ordering == std::cmp::Ordering::Greater {
                    buffer[out] = source[right].clone();
                    right += 1;
                } else {
                    buffer[out] = source[left].clone();
                    left += 1;
                }
                out += 1;
            }
            while left < middle {
                buffer[out] = source[left].clone();
                left += 1;
                out += 1;
            }
            while right < end {
                buffer[out] = source[right].clone();
                right += 1;
                out += 1;
            }
            start += width.saturating_mul(2);
        }
        std::mem::swap(&mut source, &mut buffer);
        width = width.saturating_mul(2);
    }
    Ok(source)
}

fn array_prototype_sort(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // §23.1.3.30 step 1: the comparefn callability check runs BEFORE
    // ToObject(this value) and the length read (test262
    // comparefn-nonfunction-call-throws uses a poisoned `length` getter to
    // observe this order).
    let compare_argument = arguments.first().cloned().unwrap_or(Value::Undefined);
    let comparefn = if matches!(compare_argument, Value::Undefined) {
        None
    } else if compare_argument.is_callable() {
        Some(compare_argument)
    } else {
        return Err(JsError::type_error(
            "The comparison function must be callable",
        ));
    };
    let target = vm.to_object(this.unwrap_or(&Value::Undefined))?;
    let length = array_like_length_value(vm, &target)?;
    let length = usize::try_from(length)
        .map_err(|_| JsError::range("array-like length exceeds the supported capacity"))?;
    let mut items = Vec::new();
    for index in 0..length {
        let key = array_index_key(index as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            items.push(vm.get_property_trap_aware(&target, &key)?);
        }
    }
    let item_count = items.len();
    let sorted = stable_sort_values(vm, items, comparefn.as_ref())?;
    for (index, value) in sorted.into_iter().enumerate() {
        let key = array_index_key(index as u64);
        if !set_property_trap_aware(vm, &target, &key, value, &target)? {
            return Err(JsError::type_error(
                "Array.prototype.sort cannot assign an element",
            ));
        }
    }
    for index in item_count..length {
        let key = array_index_key(index as u64);
        delete_property_or_throw(vm, &target, &key)?;
    }
    Ok(target)
}

fn array_prototype_slice(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(this.unwrap_or(&Value::Undefined))?;
    let length = array_like_length_value(vm, &target)? as f64;
    let relative_start = match arguments.first() {
        None | Some(Value::Undefined) => 0.0,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    let start = if relative_start == f64::NEG_INFINITY {
        0.0
    } else if relative_start < 0.0 {
        (length + relative_start).max(0.0)
    } else {
        relative_start.min(length)
    };
    let relative_end = match arguments.get(1) {
        None | Some(Value::Undefined) => length,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    let end = if relative_end == f64::NEG_INFINITY {
        0.0
    } else if relative_end < 0.0 {
        (length + relative_end).max(0.0)
    } else {
        relative_end.min(length)
    };
    let count = (end - start).max(0.0);
    let count = u32::try_from(count as u64)
        .map_err(|_| JsError::range("slice result length exceeds the supported capacity"))?;
    let result = JsObject::try_new_array(count)?;
    JsObject::assign_prototype(
        &result,
        Some(PrototypeValue::Object(vm.realm_array_prototype())),
    );
    crate::gc::register_object(&result);
    for offset in 0..count {
        let from_key = array_index_key(start as u64 + u64::from(offset));
        if has_property_trap_aware(vm, &target, &from_key)? {
            let value = vm.get_property_trap_aware(&target, &from_key)?;
            result.borrow_mut().set(PropertyKey::Index(offset), value)?;
        }
    }
    Ok(Value::Object(result))
}

fn array_prototype_find(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(this.unwrap_or(&Value::Undefined))?;
    let length = array_like_length_value(vm, &target)?;
    let length = usize::try_from(length)
        .map_err(|_| JsError::range("array-like length exceeds the supported capacity"))?;
    let predicate = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !predicate.is_callable() {
        return Err(JsError::type_error(
            "Array.prototype.find predicate is not a function",
        ));
    }
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    for index in 0..length {
        let key = array_index_key(index as u64);
        let value = vm.get_property_trap_aware(&target, &key)?;
        let selected = vm.call_sync(
            &predicate,
            this_arg.clone(),
            vec![value.clone(), Value::Number(index as f64), target.clone()],
        )?;
        if selected.to_boolean() {
            return Ok(value);
        }
    }
    Ok(Value::Undefined)
}

fn array_prototype_to_locale_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = vm.to_object(this.unwrap_or(&Value::Undefined))?;
    let length = array_like_length_value(vm, &target)?;
    let length = usize::try_from(length)
        .map_err(|_| JsError::range("array-like length exceeds the supported capacity"))?;
    let separator = JsString::from_str(",");
    let locales_argument = arguments.first().cloned().unwrap_or(Value::Undefined);
    let options_argument = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let mut result = JsString::from_str("");
    for index in 0..length {
        if index > 0 {
            result = result.concat(&separator);
        }
        let key = array_index_key(index as u64);
        let element = vm.get_property_trap_aware(&target, &key)?;
        if element.is_nullish() {
            continue;
        }
        let method =
            vm.get_property_trap_aware(&element, &PropertyKey::from_str("toLocaleString"))?;
        if !method.is_callable() {
            return Err(JsError::type_error(
                "Array.prototype.toLocaleString: element toLocaleString is not callable",
            ));
        }
        let value = vm.call_sync(
            &method,
            element,
            vec![locales_argument.clone(), options_argument.clone()],
        )?;
        let text = vm.to_string(&value)?;
        result = result.concat(&text);
    }
    Ok(Value::String(result))
}

/// @trace REQ-BAOJS-030 ECMA-262 §23.1.2.2 `Array.isArray(argument)` /
/// §7.2.2 IsArray: genuine Array exotic objects (including `Array.prototype`,
/// which is initialised as a length-0 Array exotic object) are true; ordinary
/// objects, array-like objects and primitives are false. A Proxy exotic object
/// unwraps its `[[ProxyTarget]]` recursively; a revoked proxy
/// (`[[ProxyHandler]]` is null) throws the specified TypeError.
fn value_is_array(value: &Value) -> Result<bool, JsError> {
    match value {
        Value::Object(object) => {
            if let Some(proxy) = proxy_slots_or_none(object) {
                if proxy.revoked || proxy.handler.is_none() {
                    return Err(JsError::type_error(
                        "Cannot perform 'IsArray' on a proxy that has been revoked",
                    ));
                }
                let target = proxy_target_value(&proxy)?;
                return value_is_array(&target);
            }
            Ok(matches!(object.borrow().kind, ObjectKind::Array(_)))
        }
        Value::WeakObject(weak) => match weak.upgrade() {
            Some(object) => value_is_array(&Value::Object(object)),
            None => Ok(false),
        },
        Value::Function(_)
        | Value::String(_)
        | Value::Number(_)
        | Value::Boolean(_)
        | Value::BigInt(_)
        | Value::Symbol(_)
        | Value::Undefined
        | Value::Null => Ok(false),
    }
}

fn array_is_array(
    _vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let argument = arguments.first().unwrap_or(&Value::Undefined);
    Ok(Value::Boolean(value_is_array(argument)?))
}

/// @trace REQ-BAOJS-038 §23.1.3 ToObject(this value) receiver for the
/// generic Array.prototype methods: null/undefined raise the specified
/// TypeError, primitives are boxed so string receivers see index properties.
fn array_to_object(vm: &mut Vm, this: Option<&Value>, method: &str) -> Result<Value, JsError> {
    let Some(value) = this else {
        return Err(JsError::type_error(format!(
            "Array.prototype.{method} called on null or undefined"
        )));
    };
    if value.is_nullish() {
        return Err(JsError::type_error(format!(
            "Array.prototype.{method} called on null or undefined"
        )));
    }
    vm.to_object(value)
}

/// LengthOfArrayLike for the generic Array.prototype methods (the trap-aware
/// length Get plus ToLength, as usize for the index loops).
fn array_object_length(vm: &mut Vm, target: &Value) -> Result<usize, JsError> {
    let length = array_like_length_value(vm, target)?;
    usize::try_from(length)
        .map_err(|_| JsError::range("array-like length exceeds the supported capacity"))
}

/// @trace REQ-BAOJS-038 §7.1.20 ToIntegerOrInfinity relative index clamped
/// into `[0, len]` with negative values counted from the end (the shared
/// position rule of indexOf/includes/fill/copyWithin/splice).
fn array_relative_index(
    vm: &mut Vm,
    argument: Option<&Value>,
    len: usize,
) -> Result<usize, JsError> {
    let number = match argument {
        None | Some(Value::Undefined) => 0.0,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    let len_i = len as i64;
    let index = if number == f64::NEG_INFINITY {
        0
    } else if number < 0.0 {
        len_i.saturating_add(number as i64).max(0)
    } else if number == f64::INFINITY {
        len_i
    } else {
        (number as i64).min(len_i)
    };
    Ok(index as usize)
}

/// Sets an array-like `length` through the trap-aware Set pipeline.
fn array_set_length(
    vm: &mut Vm,
    target: &Value,
    length: usize,
    method: &str,
) -> Result<(), JsError> {
    if !set_property_trap_aware(
        vm,
        target,
        &PropertyKey::from_str("length"),
        Value::Number(length as f64),
        target,
    )? {
        return Err(JsError::type_error(format!(
            "Array.prototype.{method} cannot set length"
        )));
    }
    Ok(())
}

/// @trace REQ-BAOJS-038 §23.1.3.19 Array.prototype.pop.
fn array_prototype_pop(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "pop")?;
    let len = array_object_length(vm, &target)?;
    if len == 0 {
        array_set_length(vm, &target, 0, "pop")?;
        return Ok(Value::Undefined);
    }
    let index = len - 1;
    let key = array_index_key(index as u64);
    // §23.1.3.19 step 4.b: a plain Get (holes read undefined through the
    // prototype chain); no HasProperty gate.
    let element = vm.get_property_trap_aware(&target, &key)?;
    delete_property_or_throw(vm, &target, &key)?;
    array_set_length(vm, &target, index, "pop")?;
    Ok(element)
}

/// @trace REQ-BAOJS-038 §23.1.3.31 Array.prototype.shift.
fn array_prototype_shift(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "shift")?;
    let len = array_object_length(vm, &target)?;
    if len == 0 {
        array_set_length(vm, &target, 0, "shift")?;
        return Ok(Value::Undefined);
    }
    // §23.1.3.31 step 4: a plain Get of "0" (a hole reads undefined through
    // the prototype chain).
    let first = vm.get_property_trap_aware(&target, &PropertyKey::Index(0))?;
    for k in 1..len {
        let from = array_index_key(k as u64);
        let to = array_index_key((k - 1) as u64);
        if has_property_trap_aware(vm, &target, &from)? {
            let value = vm.get_property_trap_aware(&target, &from)?;
            if !set_property_trap_aware(vm, &target, &to, value, &target)? {
                return Err(JsError::type_error(
                    "Array.prototype.shift cannot move element",
                ));
            }
        } else {
            delete_property_or_throw(vm, &target, &to)?;
        }
    }
    delete_property_or_throw(vm, &target, &array_index_key((len - 1) as u64))?;
    array_set_length(vm, &target, len - 1, "shift")?;
    Ok(first)
}

/// @trace REQ-BAOJS-038 §23.1.3.36 Array.prototype.unshift.
fn array_prototype_unshift(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "unshift")?;
    let len = array_object_length(vm, &target)?;
    let arg_count = arguments.len();
    // §23.1.3.36 step 4: the shift loop only runs when items are present;
    // with zero arguments only the Set length step runs.
    if arg_count > 0 {
        if arg_count > 9_007_199_254_740_991usize.saturating_sub(len) {
            return Err(JsError::type_error(
                "Array.prototype.unshift exceeds the maximum array length",
            ));
        }
        for k in (0..len).rev() {
            let from = array_index_key(k as u64);
            let to = array_index_key((k + arg_count) as u64);
            if has_property_trap_aware(vm, &target, &from)? {
                let value = vm.get_property_trap_aware(&target, &from)?;
                if !set_property_trap_aware(vm, &target, &to, value, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.unshift cannot move element",
                    ));
                }
            } else {
                delete_property_or_throw(vm, &target, &to)?;
            }
        }
        for (offset, argument) in arguments.iter().enumerate() {
            if !set_property_trap_aware(
                vm,
                &target,
                &array_index_key(offset as u64),
                argument.clone(),
                &target,
            )? {
                return Err(JsError::type_error(
                    "Array.prototype.unshift cannot set element",
                ));
            }
        }
    }
    let new_len = len + arg_count;
    array_set_length(vm, &target, new_len, "unshift")?;
    Ok(Value::Number(new_len as f64))
}

/// @trace REQ-BAOJS-038 §23.1.3.21/§23.1.3.32 Array.prototype
/// indexOf / lastIndexOf: strict equality, holes skipped via HasProperty.
fn array_index_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    last: bool,
) -> Result<Value, JsError> {
    let method = if last { "lastIndexOf" } else { "indexOf" };
    let target = array_to_object(vm, this, method)?;
    let len = array_object_length(vm, &target)?;
    if len == 0 {
        return Ok(Value::Number(-1.0));
    }
    let search = arguments.first().cloned().unwrap_or(Value::Undefined);
    let len_f = len as f64;
    let mut k: i64;
    if last {
        // §23.1.3.32 steps 5-8: an absent fromIndex starts at len - 1; an
        // explicit `undefined` runs ToIntegerOrInfinity (step 6: n ≥ 0 ->
        // k = min(n, len - 1), so explicit undefined examines index 0 only).
        let n = match arguments.get(1) {
            None => len_f - 1.0,
            Some(value) => vm.to_integer_or_infinity(value)?,
        };
        if n >= 0.0 {
            k = n.min(len_f - 1.0) as i64;
        } else {
            let candidate = len_f + n;
            if candidate < 0.0 {
                return Ok(Value::Number(-1.0));
            }
            k = candidate as i64;
        }
    } else {
        // §23.1.3.21 steps 5-8: +∞ returns -1 without touching the elements;
        // negative n counts from the end clamped at 0.
        let n = match arguments.get(1) {
            None => 0.0,
            Some(value) => vm.to_integer_or_infinity(value)?,
        };
        if n == f64::INFINITY || n >= len_f {
            return Ok(Value::Number(-1.0));
        }
        if n >= 0.0 {
            k = n as i64;
        } else {
            k = (len_f + n).max(0.0) as i64;
        }
    }
    loop {
        if (last && k < 0) || (!last && k >= len as i64) {
            break;
        }
        let key = array_index_key(k as u64);
        // indexOf/lastIndexOf skip holes via HasProperty, unlike includes
        // which reads a hole as undefined.
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            if value.strict_equals(&search) {
                return Ok(Value::Number(k as f64));
            }
        }
        if last {
            k -= 1;
        } else {
            k += 1;
        }
    }
    Ok(Value::Number(-1.0))
}

fn array_prototype_index_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_index_of(vm, this, arguments, false)
}
fn array_prototype_last_index_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_index_of(vm, this, arguments, true)
}

/// @trace REQ-BAOJS-038 §23.1.3.14 Array.prototype.includes:
/// SameValueZero comparison, holes visited as `undefined`.
fn array_prototype_includes(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "includes")?;
    let len = array_object_length(vm, &target)?;
    if len == 0 {
        return Ok(Value::Boolean(false));
    }
    let search = arguments.first().cloned().unwrap_or(Value::Undefined);
    let start = array_relative_index(vm, arguments.get(1), len)?;
    for k in start..len {
        let value = vm.get_property_trap_aware(&target, &array_index_key(k as u64))?;
        if crate::object::same_value_zero(&value, &search) {
            return Ok(Value::Boolean(true));
        }
    }
    Ok(Value::Boolean(false))
}

/// @trace REQ-BAOJS-038 §23.1.3.25/§23.1.3.6 Array.prototype
/// every / some. Holes are skipped (HasProperty gate).
fn array_every_some(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    every: bool,
) -> Result<Value, JsError> {
    let method = if every { "every" } else { "some" };
    let target = array_to_object(vm, this, method)?;
    let len = array_object_length(vm, &target)?;
    // §23.1.3.25/§23.1.3.6 step order: LengthOfArrayLike before IsCallable.
    let callback = array_method_callback(arguments, method)?;
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    for k in 0..len {
        let key = array_index_key(k as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            let selected = vm.call_sync(
                &callback,
                this_arg.clone(),
                vec![value, Value::Number(k as f64), target.clone()],
            )?;
            if every && !selected.to_boolean() {
                return Ok(Value::Boolean(false));
            }
            if !every && selected.to_boolean() {
                return Ok(Value::Boolean(true));
            }
        }
    }
    Ok(Value::Boolean(every))
}

fn array_prototype_every(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_every_some(vm, this, arguments, true)
}
fn array_prototype_some(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_every_some(vm, this, arguments, false)
}

/// @trace REQ-BAOJS-038 §23.1.3.27/§23.1.3.28 Array.prototype
/// reduce / reduceRight. Holes are skipped; a missing initial value on an
/// empty array raises TypeError.
fn array_reduce(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    right: bool,
) -> Result<Value, JsError> {
    let method = if right { "reduceRight" } else { "reduce" };
    let target = array_to_object(vm, this, method)?;
    let len = array_object_length(vm, &target)?;
    // §23.1.3.20/§23.1.3.22 step order: LengthOfArrayLike before IsCallable.
    let callback = array_method_callback(arguments, method)?;
    let has_initial = arguments.len() > 1;
    if !has_initial && len == 0 {
        return Err(JsError::type_error(
            "Reduce of empty array with no initial value",
        ));
    }
    let mut accumulator = if has_initial {
        arguments[1].clone()
    } else {
        Value::Undefined
    };
    let mut initialized = has_initial;
    let mut k: i64 = if right { len as i64 - 1 } else { 0 };
    loop {
        if (right && k < 0) || (!right && k >= len as i64) {
            break;
        }
        let key = array_index_key(k as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            if !initialized {
                accumulator = value;
                initialized = true;
            } else {
                accumulator = vm.call_sync(
                    &callback,
                    Value::Undefined,
                    vec![accumulator, value, Value::Number(k as f64), target.clone()],
                )?;
            }
        }
        if right {
            k -= 1;
        } else {
            k += 1;
        }
    }
    if !initialized {
        return Err(JsError::type_error(
            "Reduce of empty array with no initial value",
        ));
    }
    Ok(accumulator)
}

fn array_prototype_reduce(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_reduce(vm, this, arguments, false)
}
fn array_prototype_reduce_right(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_reduce(vm, this, arguments, true)
}

/// @trace REQ-BAOJS-038 §23.1.3.1 Array.prototype.concat: IsConcatSpreadable
/// honours @@isConcatSpreadable for objects (defaulting to IsArray), and
/// array-like spreads preserve holes via HasProperty.
fn concat_spread(
    vm: &mut Vm,
    value: &Value,
    result: &ObjectRef,
    index: &mut usize,
) -> Result<(), JsError> {
    let spreadable = if !value.is_primitive() {
        let spread_key =
            PropertyKey::Symbol(crate::value::JsSymbol::well_known_is_concat_spreadable());
        let flag = vm.get_property_trap_aware(value, &spread_key)?;
        if matches!(flag, Value::Undefined) {
            value_is_array(value)?
        } else {
            flag.to_boolean()
        }
    } else {
        false
    };
    if spreadable {
        let len = array_like_length_value(vm, value)?;
        // §23.1.3.1 step 5.c.iii: extending the result past 2^53-1 is the
        // specified TypeError, raised before any element is read.
        if (*index as u128).saturating_add(len as u128) > 9_007_199_254_740_991u128 {
            return Err(JsError::type_error(
                "Array.prototype.concat exceeds the maximum array length",
            ));
        }
        for k in 0..len {
            let key = array_index_key(k);
            if has_property_trap_aware(vm, value, &key)? {
                let item = vm.get_property_trap_aware(value, &key)?;
                result
                    .borrow_mut()
                    .set(array_index_key(*index as u64), item)?;
            }
            *index += 1;
        }
    } else {
        result
            .borrow_mut()
            .set(array_index_key(*index as u64), value.clone())?;
        *index += 1;
    }
    Ok(())
}

fn array_prototype_concat(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let receiver = this.cloned().unwrap_or(Value::Undefined);
    let target = vm.to_object(&receiver)?;
    let result = JsObject::try_new_array(0)?;
    JsObject::assign_prototype(
        &result,
        Some(PrototypeValue::Object(vm.realm_array_prototype())),
    );
    crate::gc::register_object(&result);
    let mut index = 0usize;
    concat_spread(vm, &target, &result, &mut index)?;
    for argument in arguments {
        concat_spread(vm, argument, &result, &mut index)?;
    }
    // §23.1.3.1 step 7: Set(A, "length", n, true) — the trailing hole count
    // produced by spread holes is reflected in the result length.
    let result_value = Value::Object(result.clone());
    if !set_property_trap_aware(
        vm,
        &result_value,
        &PropertyKey::from_str("length"),
        Value::Number(index as f64),
        &result_value,
    )? {
        return Err(JsError::type_error(
            "Array.prototype.concat cannot set the result length",
        ));
    }
    Ok(result_value)
}

/// @trace REQ-BAOJS-038 §23.1.3.24 Array.prototype.reverse: an in-place
/// symmetric swap that preserves holes on both sides. Step 5.d-6.b interleaves
/// HasProperty/Get for the lower index and then the upper index; steps 6.h-j
/// set in the specified order and throw the specified TypeError when Set
/// reports failure.
fn array_prototype_reverse(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "reverse")?;
    let len = array_object_length(vm, &target)?;
    let middle = len / 2;
    for lower in 0..middle {
        let upper = len - lower - 1;
        let lower_key = array_index_key(lower as u64);
        let upper_key = array_index_key(upper as u64);
        // §23.1.3.24 step 5.d-e: lowerExists, then the lower Get.
        let lower_exists = has_property_trap_aware(vm, &target, &lower_key)?;
        let lower_value = if lower_exists {
            Some(vm.get_property_trap_aware(&target, &lower_key)?)
        } else {
            None
        };
        // §23.1.3.24 step 6.f-g: upperExists, then the upper Get.
        let upper_exists = has_property_trap_aware(vm, &target, &upper_key)?;
        let upper_value = if upper_exists {
            Some(vm.get_property_trap_aware(&target, &upper_key)?)
        } else {
            None
        };
        match (lower_value, upper_value) {
            (Some(low), Some(high)) => {
                // §23.1.3.24 step 6.h: lower write, then upper write.
                if !set_property_trap_aware(vm, &target, &lower_key, high, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.reverse cannot assign an element",
                    ));
                }
                if !set_property_trap_aware(vm, &target, &upper_key, low, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.reverse cannot assign an element",
                    ));
                }
            }
            (None, Some(high)) => {
                // §23.1.3.24 step 6.i: set lower from upper, then delete upper.
                if !set_property_trap_aware(vm, &target, &lower_key, high, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.reverse cannot assign an element",
                    ));
                }
                delete_property_or_throw(vm, &target, &upper_key)?;
            }
            (Some(low), None) => {
                // §23.1.3.24 step 6.j: delete lower, then set upper from lower.
                delete_property_or_throw(vm, &target, &lower_key)?;
                if !set_property_trap_aware(vm, &target, &upper_key, low, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.reverse cannot assign an element",
                    ));
                }
            }
            (None, None) => {}
        }
    }
    Ok(target)
}

/// @trace REQ-BAOJS-038 §23.1.3.12 Array.prototype.fill.
fn array_prototype_fill(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "fill")?;
    let len = array_object_length(vm, &target)?;
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let start = array_relative_index(vm, arguments.get(1), len)?;
    let end = match arguments.get(2) {
        None | Some(Value::Undefined) => len,
        Some(argument) => {
            let number = vm.to_integer_or_infinity(argument)?;
            let len_i = len as i64;
            if number == f64::NEG_INFINITY {
                0
            } else if number < 0.0 {
                len_i.saturating_add(number as i64).max(0) as usize
            } else if number == f64::INFINITY {
                len
            } else {
                (number as i64).min(len_i) as usize
            }
        }
    };
    for k in start..end.max(start) {
        if !set_property_trap_aware(
            vm,
            &target,
            &array_index_key(k as u64),
            value.clone(),
            &target,
        )? {
            return Err(JsError::type_error(
                "Array.prototype.fill cannot set element",
            ));
        }
    }
    Ok(target)
}

/// @trace REQ-BAOJS-038 §23.1.3.13 Array.prototype.copyWithin: forward or
/// backward copy depending on the relative position of target and start so
/// overlapping ranges behave per spec.
fn array_prototype_copy_within(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "copyWithin")?;
    let len = array_object_length(vm, &target)?;
    let to = array_relative_index(vm, arguments.first(), len)?;
    let from = array_relative_index(vm, arguments.get(1), len)?;
    let end = match arguments.get(2) {
        None | Some(Value::Undefined) => len,
        Some(argument) => array_relative_index(vm, Some(argument), len)?,
    };
    let count = (end.saturating_sub(from)).min(len.saturating_sub(to));
    if count == 0 {
        return Ok(target);
    }
    let assign = |vm: &mut Vm, src: &PropertyKey, dst: &PropertyKey| -> Result<(), JsError> {
        if has_property_trap_aware(vm, &target, src)? {
            let value = vm.get_property_trap_aware(&target, src)?;
            if !set_property_trap_aware(vm, &target, dst, value, &target)? {
                return Err(JsError::type_error(
                    "Array.prototype.copyWithin cannot assign an element",
                ));
            }
        } else {
            delete_property_or_throw(vm, &target, dst)?;
        }
        Ok(())
    };
    // §23.1.3.13 step 8.a: only an overlapping forward location (from < to and
    // to < from + count) requires a backwards visit; every other layout
    // copies forwards.
    if from < to && to < from + count {
        for n in (0..count).rev() {
            let src = array_index_key((from + n) as u64);
            let dst = array_index_key((to + n) as u64);
            assign(vm, &src, &dst)?;
        }
    } else {
        for n in 0..count {
            let src = array_index_key((from + n) as u64);
            let dst = array_index_key((to + n) as u64);
            assign(vm, &src, &dst)?;
        }
    }
    Ok(target)
}

/// @trace REQ-BAOJS-038 §23.1.3.35 Array.prototype.splice.
/// Step order is the specification's: LengthOfArrayLike -> actualStart ->
/// actualDeleteCount (0 args -> 0, 1 arg -> len - actualStart, else clamped
/// ToIntegerOrInfinity) -> result array of length actualDeleteCount (holes
/// preserved) -> shift (forward or backward) -> item insertion -> Set length.
fn array_prototype_splice(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "splice")?;
    let len = array_object_length(vm, &target)?;
    let actual_start = array_relative_index(vm, arguments.first(), len)?;
    let delete_count = if arguments.is_empty() {
        0
    } else if arguments.len() == 1 {
        len - actual_start
    } else {
        let number = vm.to_integer_or_infinity(&arguments[1])?;
        let remaining = len - actual_start;
        if number == f64::INFINITY {
            remaining
        } else if number <= 0.0 {
            0
        } else {
            (number as usize).min(remaining)
        }
    };
    let item_count = arguments.len().saturating_sub(2);
    // §23.1.3.35 step 8: a new length above 2^53-1 is the specified TypeError.
    let new_len = len.saturating_sub(delete_count).saturating_add(item_count);
    if new_len > 9_007_199_254_740_991usize {
        return Err(JsError::type_error(
            "Array.prototype.splice exceeds the maximum array length",
        ));
    }
    let deleted_len = u32::try_from(delete_count)
        .map_err(|_| JsError::range("splice result length exceeds capacity"))?;
    let deleted = JsObject::try_new_array(deleted_len)?;
    JsObject::assign_prototype(
        &deleted,
        Some(PrototypeValue::Object(vm.realm_array_prototype())),
    );
    crate::gc::register_object(&deleted);
    for i in 0..delete_count {
        let key = array_index_key((actual_start + i) as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            // CreateDataPropertyOrThrow on the fresh array: only present
            // source slots are materialised, leaving holes in place.
            deleted.borrow_mut().set(array_index_key(i as u64), value)?;
        }
    }
    if item_count < delete_count {
        for k in actual_start..(len - delete_count) {
            let from = array_index_key((k + delete_count) as u64);
            let to = array_index_key((k + item_count) as u64);
            if has_property_trap_aware(vm, &target, &from)? {
                let value = vm.get_property_trap_aware(&target, &from)?;
                if !set_property_trap_aware(vm, &target, &to, value, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.splice cannot assign an element",
                    ));
                }
            } else {
                delete_property_or_throw(vm, &target, &to)?;
            }
        }
        // Step 13.c-d: the trailing tail is deleted from the highest index
        // downwards.
        let mut k = len;
        let floor = len - delete_count + item_count;
        while k > floor {
            delete_property_or_throw(vm, &target, &array_index_key((k - 1) as u64))?;
            k -= 1;
        }
    } else if item_count > delete_count {
        let mut k = len - delete_count;
        while k > actual_start {
            let from = array_index_key((k + delete_count - 1) as u64);
            let to = array_index_key((k + item_count - 1) as u64);
            if has_property_trap_aware(vm, &target, &from)? {
                let value = vm.get_property_trap_aware(&target, &from)?;
                if !set_property_trap_aware(vm, &target, &to, value, &target)? {
                    return Err(JsError::type_error(
                        "Array.prototype.splice cannot assign an element",
                    ));
                }
            } else {
                delete_property_or_throw(vm, &target, &to)?;
            }
            k -= 1;
        }
    }
    for (offset, argument) in arguments.iter().skip(2).enumerate() {
        if !set_property_trap_aware(
            vm,
            &target,
            &array_index_key((actual_start + offset) as u64),
            argument.clone(),
            &target,
        )? {
            return Err(JsError::type_error(
                "Array.prototype.splice cannot insert an item",
            ));
        }
    }
    array_set_length(vm, &target, new_len, "splice")?;
    Ok(Value::Object(deleted))
}

/// @trace REQ-BAOJS-038 §23.1.3.18 Array.prototype.findIndex.
/// The predicate is called for every index (no HasProperty gate; a hole is
/// read as `undefined` through the ordinary Get path).
fn array_prototype_find_index(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "findIndex")?;
    let len = array_object_length(vm, &target)?;
    let predicate = array_method_callback(arguments, "findIndex")?;
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    for k in 0..len {
        let key = array_index_key(k as u64);
        let value = vm.get_property_trap_aware(&target, &key)?;
        let selected = vm.call_sync(
            &predicate,
            this_arg.clone(),
            vec![value, Value::Number(k as f64), target.clone()],
        )?;
        if selected.to_boolean() {
            return Ok(Value::Number(k as f64));
        }
    }
    Ok(Value::Number(-1.0))
}

/// @trace REQ-BAOJS-038 §23.1.3.16.1 FlattenIntoArray: for each existing
/// source slot, recursively flatten arrays while depth remains, otherwise
/// append to the target at `index` (§23.1.3.16 FlattenIntoArray steps 5.c-d).
/// Holes (`exists` false) neither append nor advance `index`.
fn array_flatten_into(
    vm: &mut Vm,
    source: &Value,
    depth: i64,
    result: &ObjectRef,
    index: &mut usize,
) -> Result<(), JsError> {
    let len = array_like_length_value(vm, source)?;
    for k in 0..len {
        let key = array_index_key(k);
        if !has_property_trap_aware(vm, source, &key)? {
            continue;
        }
        let value = vm.get_property_trap_aware(source, &key)?;
        if depth > 0 && value_is_array(&value)? {
            array_flatten_into(vm, &value, depth - 1, result, index)?;
        } else {
            result
                .borrow_mut()
                .set(array_index_key(*index as u64), value)?;
            *index += 1;
        }
    }
    Ok(())
}

/// @trace REQ-BAOJS-038 §23.1.3.16/§23.1.3.17 Array.prototype flat / flatMap.
/// ToObject(this) -> LengthOfArrayLike -> (flatMap: IsCallable check) ->
/// FlattenIntoArray over source slots; holes do not contribute elements.
fn array_flat(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    flat_map: bool,
) -> Result<Value, JsError> {
    let method = if flat_map { "flatMap" } else { "flat" };
    let target = array_to_object(vm, this, method)?;
    let len = array_object_length(vm, &target)?;
    let callback = if flat_map {
        Some(array_method_callback(arguments, "flatMap")?)
    } else {
        None
    };
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    // flatMap always flattens exactly one level; only `flat` reads the depth
    // argument (flatMap's first argument is the callback, not a depth).
    let depth = if flat_map {
        1
    } else {
        match arguments.first() {
            None | Some(Value::Undefined) => 1,
            Some(argument) => {
                let number = vm.to_integer_or_infinity(argument)?;
                if number < 0.0 {
                    0
                } else if number == f64::INFINITY {
                    i64::MAX
                } else {
                    number as i64
                }
            }
        }
    };
    let result = JsObject::try_new_array(0)?;
    JsObject::assign_prototype(
        &result,
        Some(PrototypeValue::Object(vm.realm_array_prototype())),
    );
    crate::gc::register_object(&result);
    let mut index = 0usize;
    for k in 0..len {
        let key = array_index_key(k as u64);
        if !has_property_trap_aware(vm, &target, &key)? {
            continue;
        }
        let value = vm.get_property_trap_aware(&target, &key)?;
        let mapped = match &callback {
            Some(cb) => vm.call_sync(
                cb,
                this_arg.clone(),
                vec![value, Value::Number(k as f64), target.clone()],
            )?,
            None => value,
        };
        if depth > 0 && value_is_array(&mapped)? {
            array_flatten_into(vm, &mapped, depth - 1, &result, &mut index)?;
        } else {
            result
                .borrow_mut()
                .set(array_index_key(index as u64), mapped)?;
            index += 1;
        }
    }
    Ok(Value::Object(result))
}

fn array_prototype_flat(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_flat(vm, this, arguments, false)
}
fn array_prototype_flat_map(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    array_flat(vm, this, arguments, true)
}

fn install_array_es2020_methods(
    array_prototype: &ObjectRef,
    array_constructor: &FunctionRef,
    function_prototype: &ObjectRef,
) {
    define_function_builtin(
        array_constructor,
        "isArray",
        builtin_native_with_length(function_prototype, "isArray", 1, array_is_array),
    );
    define_builtin(
        array_prototype,
        "sort",
        builtin_native_with_length(function_prototype, "sort", 1, array_prototype_sort),
    );
    define_builtin(
        array_prototype,
        "slice",
        builtin_native_with_length(function_prototype, "slice", 2, array_prototype_slice),
    );
    define_builtin(
        array_prototype,
        "find",
        builtin_native_with_length(function_prototype, "find", 1, array_prototype_find),
    );
    define_builtin(
        array_prototype,
        "toLocaleString",
        builtin_native_with_length(
            function_prototype,
            "toLocaleString",
            0,
            array_prototype_to_locale_string,
        ),
    );
    // @trace REQ-BAOJS-038 AC3: the remaining ES2020 Array.prototype core.
    macro_rules! array_method {
        ($name:expr, $length:expr, $function:expr) => {
            define_builtin(
                array_prototype,
                $name,
                builtin_native_with_length(function_prototype, $name, $length, $function),
            );
        };
    }
    array_method!("pop", 0, array_prototype_pop);
    array_method!("shift", 0, array_prototype_shift);
    array_method!("unshift", 1, array_prototype_unshift);
    array_method!("indexOf", 1, array_prototype_index_of);
    array_method!("lastIndexOf", 1, array_prototype_last_index_of);
    array_method!("includes", 1, array_prototype_includes);
    array_method!("some", 1, array_prototype_some);
    array_method!("every", 1, array_prototype_every);
    array_method!("reduce", 1, array_prototype_reduce);
    array_method!("reduceRight", 1, array_prototype_reduce_right);
    array_method!("concat", 1, array_prototype_concat);
    array_method!("reverse", 0, array_prototype_reverse);
    array_method!("fill", 1, array_prototype_fill);
    array_method!("flat", 0, array_prototype_flat);
    array_method!("flatMap", 1, array_prototype_flat_map);
    array_method!("splice", 2, array_prototype_splice);
    array_method!("findIndex", 1, array_prototype_find_index);
    array_method!("copyWithin", 2, array_prototype_copy_within);
    // `values`, `keys` and `entries` are distinct function objects; @@iterator
    // is installed in install() with the `values` function's own native body.
    array_method!("keys", 0, array_prototype_keys);
    array_method!("entries", 0, array_prototype_entries);
    // §22.1.5.2.1: `values` and `@@iterator` are the same function object.
    let values_fn =
        builtin_native_with_length(function_prototype, "values", 0, array_prototype_values);
    define_builtin(array_prototype, "values", values_fn.clone());
    define_builtin_symbol(
        array_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        values_fn,
    );
}

fn boxed_primitive_value(this: Option<&Value>) -> Option<Value> {
    match this {
        Some(Value::Object(object)) => {
            crate::object::internal_property(object, crate::object::BOXED_PRIMITIVE_KEY)
        }
        Some(Value::WeakObject(weak)) => weak.upgrade().and_then(|object| {
            crate::object::internal_property(&object, crate::object::BOXED_PRIMITIVE_KEY)
        }),
        _ => None,
    }
}

fn number_this_value(this: Option<&Value>) -> Result<f64, JsError> {
    match this {
        Some(Value::Number(number)) => Ok(*number),
        _ => match boxed_primitive_value(this) {
            Some(Value::Number(number)) => Ok(number),
            _ => Err(JsError::type_error(
                "Number.prototype method called on incompatible receiver",
            )),
        },
    }
}

fn boolean_this_value(this: Option<&Value>) -> Result<bool, JsError> {
    match this {
        Some(Value::Boolean(flag)) => Ok(*flag),
        _ => match boxed_primitive_value(this) {
            Some(Value::Boolean(flag)) => Ok(flag),
            _ => Err(JsError::type_error(
                "Boolean.prototype method called on incompatible receiver",
            )),
        },
    }
}

fn bigint_this_value(this: Option<&Value>) -> Result<crate::value::BigIntRef, JsError> {
    match this {
        Some(Value::BigInt(value)) => Ok(Rc::clone(value)),
        _ => match boxed_primitive_value(this) {
            Some(Value::BigInt(value)) => Ok(value),
            _ => Err(JsError::type_error(
                "BigInt.prototype method called on incompatible receiver",
            )),
        },
    }
}

fn symbol_this_value(this: Option<&Value>) -> Result<crate::value::JsSymbol, JsError> {
    match this {
        Some(Value::Symbol(symbol)) => Ok(symbol.clone()),
        _ => match boxed_primitive_value(this) {
            Some(Value::Symbol(symbol)) => Ok(symbol),
            _ => Err(JsError::type_error(
                "Symbol.prototype method called on incompatible receiver",
            )),
        },
    }
}

fn bigint_to_number(value: &num_bigint::BigInt) -> f64 {
    let negative = value.sign() == num_bigint::Sign::Minus;
    let text = value.to_str_radix(10);
    match text.parse::<f64>() {
        Ok(parsed) => parsed,
        Err(_) => {
            if negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }
        }
    }
}

fn number_to_string_radix(value: f64, radix: u32) -> String {
    if radix == 10 {
        return number::to_string(value);
    }
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let negative = value < 0.0;
    let magnitude = value.abs();
    let integer = magnitude.trunc();
    let mut fraction = magnitude - integer;
    let mut digits = if integer == 0.0 {
        "0".to_owned()
    } else {
        let exact = number::bigint_from_f64(integer)
            .expect("the truncated integer part of a finite f64 is integral");
        exact.to_str_radix(radix)
    };
    if fraction > 0.0 {
        digits.push('.');
        let mut emitted = 0usize;
        while fraction > 0.0 && emitted < 1100 {
            fraction *= f64::from(radix);
            let mut digit = fraction.floor();
            if digit >= f64::from(radix) {
                digit = f64::from(radix - 1);
            }
            let digit_value = digit as u32;
            digits.push(std::char::from_digit(digit_value, radix).expect("radix is within 2..=36"));
            fraction -= digit;
            emitted += 1;
        }
    }
    if negative {
        format!("-{digits}")
    } else {
        digits
    }
}

fn number_to_fixed_text(value: f64, fraction_digits: u32) -> String {
    if value.is_nan() || value.is_infinite() || value.abs() >= 1e21 {
        return number::to_string(value);
    }
    let fraction_digits = fraction_digits as usize;
    let negative = value < 0.0;
    let magnitude = value.abs();
    let precision = fraction_digits + 40;
    let precise = format!("{:.*}", precision, magnitude);
    let (int_part, frac_part) = precise.split_once('.').unwrap_or((precise.as_str(), ""));
    let mut digits: Vec<u8> = int_part.bytes().chain(frac_part.bytes()).collect();
    let round_index = int_part.len() + fraction_digits;
    let round_up = digits.get(round_index).is_some_and(|&byte| byte >= b'5');
    digits.truncate(round_index);
    if round_up {
        let mut index = digits.len();
        loop {
            if index == 0 {
                digits.insert(0, b'1');
                break;
            }
            index -= 1;
            if digits[index] == b'9' {
                digits[index] = b'0';
            } else {
                digits[index] += 1;
                break;
            }
        }
    }
    let int_len = digits.len().saturating_sub(fraction_digits);
    let integer_text = if int_len == 0 {
        "0".to_owned()
    } else {
        String::from_utf8(digits[..int_len].to_vec()).expect("decimal digits are valid UTF-8")
    };
    let fraction_text = if fraction_digits == 0 {
        String::new()
    } else {
        String::from_utf8(digits[int_len..].to_vec()).expect("decimal digits are valid UTF-8")
    };
    let mut output = String::new();
    if negative {
        output.push('-');
    }
    output.push_str(&integer_text);
    if fraction_digits > 0 {
        output.push('.');
        output.push_str(&fraction_text);
    }
    output
}

/// Computes `significant_digits` decimal digits of a non-negative finite f64,
/// rounded half away from zero, plus the base-10 exponent of the first digit.
fn number_significant_digits(value: f64, significant_digits: usize) -> (String, i32) {
    if value == 0.0 {
        return ("0".repeat(significant_digits), 0);
    }
    let extra = 40usize;
    let raw = format!(
        "{:.*e}",
        significant_digits.saturating_sub(1) + extra,
        value
    );
    let Some((mantissa, exponent)) = raw.split_once('e') else {
        panic!("significant-digit formatter lost its exponent separator: {raw}");
    };
    let exponent_value = exponent
        .parse::<i32>()
        .unwrap_or_else(|error| panic!("significant-digit exponent is not an i32: {error}"));
    let digits: Vec<u8> = mantissa.bytes().filter(|byte| *byte != b'.').collect();
    let mut kept = digits[..significant_digits.min(digits.len())].to_vec();
    let round_up = digits
        .get(significant_digits)
        .is_some_and(|digit| *digit >= b'5');
    let mut exponent = exponent_value;
    if round_up {
        let mut index = kept.len();
        loop {
            if index == 0 {
                kept.insert(0, b'1');
                kept.pop();
                exponent += 1;
                break;
            }
            index -= 1;
            if kept[index] == b'9' {
                kept[index] = b'0';
            } else {
                kept[index] += 1;
                break;
            }
        }
    }
    let text = String::from_utf8(kept).expect("decimal digits are valid UTF-8");
    (text, exponent)
}

fn number_to_exponential_text(value: f64, fraction_digits: Option<u32>) -> String {
    if value.is_nan() || value.is_infinite() {
        return number::to_string(value);
    }
    let Some(fraction_digits) = fraction_digits else {
        let value = if value == 0.0 { 0.0 } else { value };
        let normalized = format!("{value:e}");
        let Some((mantissa, exponent)) = normalized.split_once('e') else {
            panic!("exponential formatter lost its exponent separator: {normalized}");
        };
        let exponent_value = exponent
            .parse::<i32>()
            .unwrap_or_else(|error| panic!("exponential exponent is not an i32: {error}"));
        let sign = if exponent_value >= 0 { '+' } else { '-' };
        return format!("{mantissa}e{sign}{}", exponent_value.abs());
    };
    let negative = value < 0.0;
    let magnitude = if negative { -value } else { value };
    let (digits, exponent) = number_significant_digits(magnitude, fraction_digits as usize + 1);
    let mut mantissa = String::new();
    mantissa.push_str(&digits[..1]);
    if fraction_digits > 0 {
        mantissa.push('.');
        mantissa.push_str(&digits[1..]);
    }
    let sign_prefix = if negative { "-" } else { "" };
    let exponent_sign = if exponent >= 0 { '+' } else { '-' };
    format!("{sign_prefix}{mantissa}e{exponent_sign}{}", exponent.abs())
}

fn number_to_precision_text(value: f64, precision: u32) -> String {
    if value.is_nan() || value.is_infinite() {
        return number::to_string(value);
    }
    let negative = value < 0.0;
    let magnitude = if negative { -value } else { value };
    let precision = precision as usize;
    let (digits, exponent_value) = number_significant_digits(magnitude, precision);
    let sign_prefix = if negative { "-" } else { "" };
    if exponent_value < -6 || exponent_value >= precision as i32 {
        let mut mantissa_out = String::new();
        mantissa_out.push_str(&digits[..1]);
        if digits.len() > 1 {
            mantissa_out.push('.');
            mantissa_out.push_str(&digits[1..]);
        }
        let exponent_sign = if exponent_value >= 0 { '+' } else { '-' };
        return format!(
            "{sign_prefix}{mantissa_out}e{exponent_sign}{}",
            exponent_value.abs()
        );
    }
    if exponent_value >= 0 {
        let integer_len = exponent_value as usize + 1;
        let mut output = String::from(sign_prefix);
        if integer_len >= precision {
            output.push_str(&digits);
            for _ in 0..(integer_len - precision) {
                output.push('0');
            }
        } else {
            output.push_str(&digits[..integer_len]);
            output.push('.');
            output.push_str(&digits[integer_len..]);
        }
        return output;
    }
    let zeros = (-exponent_value - 1) as usize;
    let mut output = String::from(sign_prefix);
    output.push_str("0.");
    for _ in 0..zeros {
        output.push('0');
    }
    output.push_str(&digits);
    output
}

fn parse_float_text(text: &str) -> f64 {
    let trimmed = text.trim_start_matches(number::is_js_whitespace);
    let bytes = trimmed.as_bytes();
    let mut index = 0usize;
    let mut negative = false;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        negative = bytes[index] == b'-';
        index += 1;
    }
    if trimmed[index..].starts_with("Infinity") {
        return if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let start = index;
    let mut digit_count = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digit_count += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digit_count += 1;
        }
    }
    if digit_count == 0 {
        return f64::NAN;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        let exponent_start = index;
        let mut probe = index + 1;
        if probe < bytes.len() && (bytes[probe] == b'+' || bytes[probe] == b'-') {
            probe += 1;
        }
        let digit_start = probe;
        while probe < bytes.len() && bytes[probe].is_ascii_digit() {
            probe += 1;
        }
        if probe > digit_start {
            index = probe;
        } else {
            index = exponent_start;
        }
    }
    let mut candidate = trimmed[start..index].to_owned();
    if candidate.starts_with('.') {
        candidate.insert(0, '0');
    }
    if candidate.ends_with('.') {
        candidate.push('0');
    }
    let parsed = candidate.parse::<f64>().unwrap_or(f64::NAN);
    if negative { -parsed } else { parsed }
}

fn parse_int_text(text: &str, radix: i32) -> f64 {
    let trimmed = text.trim_start_matches(number::is_js_whitespace);
    let bytes = trimmed.as_bytes();
    let mut index = 0usize;
    let mut negative = false;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        negative = bytes[index] == b'-';
        index += 1;
    }
    let mut radix_value = radix;
    let mut strip_prefix = true;
    if radix_value != 0 {
        if !(2..=36).contains(&radix_value) {
            return f64::NAN;
        }
        if radix_value != 16 {
            strip_prefix = false;
        }
    } else {
        radix_value = 10;
    }
    if strip_prefix
        && index + 1 < bytes.len()
        && bytes[index] == b'0'
        && (bytes[index + 1] == b'x' || bytes[index + 1] == b'X')
    {
        index += 2;
        radix_value = 16;
    }
    let radix_u32 = radix_value as u32;
    let start = index;
    while index < bytes.len() {
        let byte = bytes[index];
        let is_digit = match byte {
            b'0'..=b'9' => true,
            b'a'..=b'z' => u32::from(byte - b'a') + 10 < radix_u32,
            b'A'..=b'Z' => u32::from(byte - b'A') + 10 < radix_u32,
            _ => false,
        };
        if !is_digit {
            break;
        }
        index += 1;
    }
    if index == start {
        return f64::NAN;
    }
    let digits = &trimmed[start..index];
    let parsed = num_bigint::BigInt::parse_bytes(digits.as_bytes(), radix_u32)
        .expect("validated radix digits parse as a BigInt");
    let magnitude = bigint_to_number(&parsed);
    if negative { -magnitude } else { magnitude }
}

fn number_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = match arguments.first() {
        None => 0.0,
        Some(argument) => match vm.to_numeric(argument)? {
            crate::vm::Numeric::Number(number) => number,
            crate::vm::Numeric::BigInt(bigint) => bigint_to_number(&bigint),
        },
    };
    if vm.is_construct_call() {
        let Some(Value::Object(instance)) = this else {
            return Err(JsError::internal(
                "Number constructor called through [[Construct]] without an instance",
            ));
        };
        crate::object::set_internal_property(
            instance,
            crate::object::BOXED_PRIMITIVE_KEY,
            Value::Number(value),
        );
        Ok(Value::Object(instance.clone()))
    } else {
        Ok(Value::Number(value))
    }
}

fn number_prototype_to_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = number_this_value(this)?;
    let radix = match arguments.first() {
        None | Some(Value::Undefined) => 10u32,
        Some(argument) => {
            let integer = vm.to_integer_or_infinity(argument)?;
            if !(2.0..=36.0).contains(&integer) {
                return Err(JsError::range(
                    "toString() radix argument must be between 2 and 36",
                ));
            }
            integer as u32
        }
    };
    Ok(Value::String(JsString::from_str(&number_to_string_radix(
        value, radix,
    ))))
}

fn number_prototype_value_of(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Number(number_this_value(this)?))
}

fn number_prototype_to_fixed(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = number_this_value(this)?;
    let digits = match arguments.first() {
        None | Some(Value::Undefined) => 0.0,
        Some(argument) => vm.to_integer_or_infinity(argument)?,
    };
    if !(0.0..=100.0).contains(&digits) {
        return Err(JsError::range(
            "toFixed() digits argument must be between 0 and 100",
        ));
    }
    Ok(Value::String(JsString::from_str(&number_to_fixed_text(
        value,
        digits as u32,
    ))))
}

fn number_prototype_to_exponential(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = number_this_value(this)?;
    let fraction_digits = match arguments.first() {
        None | Some(Value::Undefined) => None,
        Some(argument) => {
            let integer = vm.to_integer_or_infinity(argument)?;
            if !(0.0..=100.0).contains(&integer) {
                return Err(JsError::range(
                    "toExponential() argument must be between 0 and 100",
                ));
            }
            Some(integer as u32)
        }
    };
    Ok(Value::String(JsString::from_str(
        &number_to_exponential_text(value, fraction_digits),
    )))
}

fn number_prototype_to_precision(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = number_this_value(this)?;
    match arguments.first() {
        None | Some(Value::Undefined) => {
            Ok(Value::String(JsString::from_str(&number::to_string(value))))
        }
        Some(argument) => {
            let precision = vm.to_integer_or_infinity(argument)?;
            if !(1.0..=100.0).contains(&precision) {
                return Err(JsError::range(
                    "toPrecision() argument must be between 1 and 100",
                ));
            }
            Ok(Value::String(JsString::from_str(
                &number_to_precision_text(value, precision as u32),
            )))
        }
    }
}

fn number_prototype_to_locale_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = number_this_value(this)?;
    let formatted = format_number_locale(vm, value, arguments.first(), arguments.get(1))?;
    Ok(Value::String(JsString::from_str(&formatted)))
}

fn number_is_finite(
    _vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Boolean(match arguments.first() {
        Some(Value::Number(number)) => number.is_finite(),
        _ => false,
    }))
}

fn number_is_integer(
    _vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Boolean(match arguments.first() {
        Some(Value::Number(number)) => number.is_finite() && number.fract() == 0.0,
        _ => false,
    }))
}

fn number_is_nan(
    _vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Boolean(match arguments.first() {
        Some(Value::Number(number)) => number.is_nan(),
        _ => false,
    }))
}

fn number_is_safe_integer(
    _vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Boolean(match arguments.first() {
        Some(Value::Number(number)) => {
            number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0
        }
        _ => false,
    }))
}

fn number_parse_float(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let argument = arguments.first().unwrap_or(&Value::Undefined);
    let text = vm.to_string(argument)?;
    Ok(Value::Number(parse_float_text(&text.to_lossy_string())))
}

fn number_parse_int(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let argument = arguments.first().unwrap_or(&Value::Undefined);
    let text = vm.to_string(argument)?;
    let radix = match arguments.get(1) {
        None | Some(Value::Undefined) => 0,
        Some(radix_argument) => number::to_int32(vm.to_number(radix_argument)?),
    };
    Ok(Value::Number(parse_int_text(
        &text.to_lossy_string(),
        radix,
    )))
}

fn install_number_builtins(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&prototype);
    crate::object::set_internal_property(
        &prototype,
        crate::object::BOXED_PRIMITIVE_KEY,
        Value::Number(0.0),
    );
    define_builtin(
        &prototype,
        "toString",
        builtin_native_with_length(
            function_prototype,
            "toString",
            1,
            number_prototype_to_string,
        ),
    );
    define_builtin(
        &prototype,
        "valueOf",
        builtin_native_with_length(function_prototype, "valueOf", 0, number_prototype_value_of),
    );
    define_builtin(
        &prototype,
        "toFixed",
        builtin_native_with_length(function_prototype, "toFixed", 1, number_prototype_to_fixed),
    );
    define_builtin(
        &prototype,
        "toExponential",
        builtin_native_with_length(
            function_prototype,
            "toExponential",
            1,
            number_prototype_to_exponential,
        ),
    );
    define_builtin(
        &prototype,
        "toPrecision",
        builtin_native_with_length(
            function_prototype,
            "toPrecision",
            1,
            number_prototype_to_precision,
        ),
    );
    define_builtin(
        &prototype,
        "toLocaleString",
        builtin_native_with_length(
            function_prototype,
            "toLocaleString",
            0,
            number_prototype_to_locale_string,
        ),
    );
    let constructor = builtin_constructor_function("Number", 1, number_constructor);
    constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &prototype,
        "constructor",
        Value::Function(constructor.clone()),
    );
    constructor.define("prototype", Value::Object(prototype));
    define_function_fixed(&constructor, "EPSILON", Value::Number(f64::EPSILON));
    define_function_fixed(
        &constructor,
        "MAX_SAFE_INTEGER",
        Value::Number(9_007_199_254_740_991.0),
    );
    define_function_fixed(&constructor, "MAX_VALUE", Value::Number(f64::MAX));
    define_function_fixed(
        &constructor,
        "MIN_SAFE_INTEGER",
        Value::Number(-9_007_199_254_740_991.0),
    );
    define_function_fixed(&constructor, "MIN_VALUE", Value::Number(f64::from_bits(1)));
    define_function_fixed(&constructor, "NaN", Value::Number(f64::NAN));
    define_function_fixed(
        &constructor,
        "NEGATIVE_INFINITY",
        Value::Number(f64::NEG_INFINITY),
    );
    define_function_fixed(
        &constructor,
        "POSITIVE_INFINITY",
        Value::Number(f64::INFINITY),
    );
    define_function_builtin(
        &constructor,
        "isFinite",
        builtin_native_with_length(function_prototype, "isFinite", 1, number_is_finite),
    );
    define_function_builtin(
        &constructor,
        "isInteger",
        builtin_native_with_length(function_prototype, "isInteger", 1, number_is_integer),
    );
    define_function_builtin(
        &constructor,
        "isNaN",
        builtin_native_with_length(function_prototype, "isNaN", 1, number_is_nan),
    );
    define_function_builtin(
        &constructor,
        "isSafeInteger",
        builtin_native_with_length(
            function_prototype,
            "isSafeInteger",
            1,
            number_is_safe_integer,
        ),
    );
    define_function_builtin(
        &constructor,
        "parseFloat",
        builtin_native_with_length(function_prototype, "parseFloat", 1, number_parse_float),
    );
    define_function_builtin(
        &constructor,
        "parseInt",
        builtin_native_with_length(function_prototype, "parseInt", 2, number_parse_int),
    );
    define_builtin(global, "Number", Value::Function(constructor));
}

fn boolean_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = arguments.first().is_some_and(Value::to_boolean);
    if vm.is_construct_call() {
        let Some(Value::Object(instance)) = this else {
            return Err(JsError::internal(
                "Boolean constructor called through [[Construct]] without an instance",
            ));
        };
        crate::object::set_internal_property(
            instance,
            crate::object::BOXED_PRIMITIVE_KEY,
            Value::Boolean(value),
        );
        Ok(Value::Object(instance.clone()))
    } else {
        Ok(Value::Boolean(value))
    }
}

fn boolean_prototype_to_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let value = boolean_this_value(this)?;
    Ok(Value::String(JsString::from_str(if value {
        "true"
    } else {
        "false"
    })))
}

fn boolean_prototype_value_of(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Boolean(boolean_this_value(this)?))
}

fn install_boolean_builtins(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&prototype);
    crate::object::set_internal_property(
        &prototype,
        crate::object::BOXED_PRIMITIVE_KEY,
        Value::Boolean(false),
    );
    define_builtin(
        &prototype,
        "toString",
        builtin_native_with_length(
            function_prototype,
            "toString",
            0,
            boolean_prototype_to_string,
        ),
    );
    define_builtin(
        &prototype,
        "valueOf",
        builtin_native_with_length(function_prototype, "valueOf", 0, boolean_prototype_value_of),
    );
    let constructor = builtin_constructor_function("Boolean", 1, boolean_constructor);
    constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &prototype,
        "constructor",
        Value::Function(constructor.clone()),
    );
    constructor.define("prototype", Value::Object(prototype));
    define_builtin(global, "Boolean", Value::Function(constructor));
}

fn push_locale_tag(tags: &mut Vec<String>, tag: &str) -> Result<(), JsError> {
    let canonical = crate::intl::canonicalize(tag).map_err(intl_error_to_js_error)?;
    if !tags.contains(&canonical) {
        tags.push(canonical);
    }
    Ok(())
}

fn select_locale_tag(tags: &[String]) -> String {
    tags.first().cloned().unwrap_or_else(|| "en-US".to_owned())
}

fn option_value(vm: &mut Vm, options: &Value, name: &str) -> Result<Option<Value>, JsError> {
    let value = vm.get_property_trap_aware(options, &PropertyKey::from_str(name))?;
    if matches!(value, Value::Undefined) {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

fn option_string_value(
    vm: &mut Vm,
    options: &Value,
    name: &str,
) -> Result<Option<String>, JsError> {
    match option_value(vm, options, name)? {
        None => Ok(None),
        Some(value) => Ok(Some(vm.to_string(&value)?.to_lossy_string())),
    }
}

fn option_boolean_value(vm: &mut Vm, options: &Value, name: &str) -> Result<Option<bool>, JsError> {
    Ok(option_value(vm, options, name)?.map(|value| value.to_boolean()))
}

fn option_number_value(vm: &mut Vm, options: &Value, name: &str) -> Result<Option<f64>, JsError> {
    match option_value(vm, options, name)? {
        None => Ok(None),
        Some(value) => Ok(Some(vm.to_number(&value)?)),
    }
}

fn invalid_intl_option(message: String) -> JsError {
    intl_error_to_js_error(crate::intl::IntlError::InvalidValue(message))
}

fn validate_locale_matcher(vm: &mut Vm, bag: &Value) -> Result<(), JsError> {
    if let Some(text) = option_string_value(vm, bag, "localeMatcher")?
        && text != "lookup"
        && text != "best fit"
    {
        return Err(invalid_intl_option(format!("localeMatcher `{text}`")));
    }
    Ok(())
}

fn read_collator_options(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<crate::intl::CollatorOptionsIn, JsError> {
    use crate::intl::{CollatorCaseFirst, CollatorOptionsIn, CollatorSensitivity, CollatorUsage};
    let bag = vm.coerce_options_to_object(options)?;
    let mut result = CollatorOptionsIn::default();
    // ECMA-402 §10.1.1 observable option-read order (node v26.13.1 getter
    // order): usage, localeMatcher, collation, numeric, caseFirst, sensitivity,
    // ignorePunctuation.
    if let Some(text) = option_string_value(vm, &bag, "usage")? {
        result.usage = match text.as_str() {
            "sort" => CollatorUsage::Sort,
            "search" => CollatorUsage::Search,
            other => return Err(invalid_intl_option(format!("usage `{other}`"))),
        };
    }
    validate_locale_matcher(vm, &bag)?;
    if let Some(text) = option_string_value(vm, &bag, "collation")? {
        validate_unicode_value_option("collation", &text)?;
        result.collation = Some(text);
    }
    if let Some(value) = option_boolean_value(vm, &bag, "numeric")? {
        result.numeric = value;
    }
    if let Some(text) = option_string_value(vm, &bag, "caseFirst")? {
        result.case_first = match text.as_str() {
            "upper" => CollatorCaseFirst::Upper,
            "lower" => CollatorCaseFirst::Lower,
            "false" => CollatorCaseFirst::False,
            other => return Err(invalid_intl_option(format!("caseFirst `{other}`"))),
        };
    }
    if let Some(text) = option_string_value(vm, &bag, "sensitivity")? {
        result.sensitivity = match text.as_str() {
            "base" => CollatorSensitivity::Base,
            "accent" => CollatorSensitivity::Accent,
            "case" => CollatorSensitivity::Case,
            "variant" => CollatorSensitivity::Variant,
            other => return Err(invalid_intl_option(format!("sensitivity `{other}`"))),
        };
    }
    if let Some(value) = option_boolean_value(vm, &bag, "ignorePunctuation")? {
        result.ignore_punctuation = value;
    }
    Ok(result)
}

fn read_number_format_options(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<crate::intl::NumberFormatOptions, JsError> {
    use crate::intl::{
        CurrencyDisplay, CurrencySign, NumberFormatOptions, NumberFormatStyle, NumberNotation,
        NumberUseGrouping, RoundingMode, SignDisplay, UnitDisplay,
    };
    let bag = vm.coerce_options_to_object(options)?;
    let mut result = NumberFormatOptions::default();
    // ECMA-402 §16.1.1 observable option-read order (node v26.13.1 getter
    // order): localeMatcher, numberingSystem, style, currency,
    // currencyDisplay, currencySign, unit, unitDisplay, notation, digit
    // options, rounding/compactDisplay/useGrouping/signDisplay.
    validate_locale_matcher(vm, &bag)?;
    let numbering_system = option_string_value(vm, &bag, "numberingSystem")?;
    if let Some(text) = &numbering_system {
        validate_unicode_value_option("numberingSystem", text)?;
    }
    if let Some(text) = option_string_value(vm, &bag, "style")? {
        result.style = match text.as_str() {
            "decimal" => NumberFormatStyle::Decimal,
            "percent" => NumberFormatStyle::Percent,
            "currency" => NumberFormatStyle::Currency,
            "unit" => NumberFormatStyle::Unit,
            other => return Err(invalid_intl_option(format!("style `{other}`"))),
        };
    }
    let currency = option_string_value(vm, &bag, "currency")?;
    if let Some(code) = &currency {
        if code.len() != 3 || !code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(JsError::range(format!("Invalid currency code : {code}")));
        }
    } else if result.style == NumberFormatStyle::Currency {
        return Err(JsError::type_error(
            "Currency code is required with currency style.",
        ));
    }
    result.currency = currency.map(|code| code.to_ascii_lowercase());
    if let Some(text) = option_string_value(vm, &bag, "currencyDisplay")? {
        result.currency_display = match text.as_str() {
            "symbol" => CurrencyDisplay::Symbol,
            "narrowSymbol" => CurrencyDisplay::NarrowSymbol,
            "code" => CurrencyDisplay::Code,
            "name" => CurrencyDisplay::Name,
            other => return Err(invalid_intl_option(format!("currencyDisplay `{other}`"))),
        };
    }
    if let Some(text) = option_string_value(vm, &bag, "currencySign")? {
        result.currency_sign = match text.as_str() {
            "standard" => CurrencySign::Standard,
            "accounting" => CurrencySign::Accounting,
            other => return Err(invalid_intl_option(format!("currencySign `{other}`"))),
        };
    }
    result.unit = option_string_value(vm, &bag, "unit")?;
    if let Some(text) = option_string_value(vm, &bag, "unitDisplay")? {
        result.unit_display = match text.as_str() {
            "short" => UnitDisplay::Short,
            "narrow" => UnitDisplay::Narrow,
            "long" => UnitDisplay::Long,
            other => return Err(invalid_intl_option(format!("unitDisplay `{other}`"))),
        };
    }
    let notation_compact = match option_string_value(vm, &bag, "notation")? {
        Some(text) => match text.as_str() {
            "standard" => {
                result.notation = NumberNotation::Standard;
                false
            }
            "scientific" => {
                result.notation = NumberNotation::Scientific;
                false
            }
            "engineering" => {
                result.notation = NumberNotation::Engineering;
                false
            }
            "compact" => {
                result.notation = NumberNotation::CompactShort;
                true
            }
            other => return Err(invalid_intl_option(format!("notation `{other}`"))),
        },
        None => false,
    };
    // Digit options in ECMA-402 SetNumberFormatDigitOptions read order, with
    // RangeError bounds (0..=100 for fraction digits, 1..=21 for integer and
    // significant digits, the 15 allowed roundingIncrement values).
    let read_integer =
        |vm: &mut Vm, name: &str, min: f64, max: f64| -> Result<Option<u8>, JsError> {
            let Some(value) = option_number_value(vm, &bag, name)? else {
                return Ok(None);
            };
            if !value.is_finite() || value < min || value > max {
                return Err(JsError::range(format!("{name} value is out of range.")));
            }
            Ok(Some(value.floor() as u8))
        };
    result.minimum_integer_digits = read_integer(vm, "minimumIntegerDigits", 1.0, 21.0)?;
    let min_fd = read_integer(vm, "minimumFractionDigits", 0.0, 100.0)?;
    let max_fd = read_integer(vm, "maximumFractionDigits", 0.0, 100.0)?;
    let min_sd = read_integer(vm, "minimumSignificantDigits", 1.0, 21.0)?;
    let max_sd = read_integer(vm, "maximumSignificantDigits", 1.0, 21.0)?;
    let rounding_increment = match option_number_value(vm, &bag, "roundingIncrement")? {
        None => 1.0,
        Some(value) => {
            if !value.is_finite() || value < 1.0 || value > 5000.0 {
                return Err(JsError::range("roundingIncrement value is out of range."));
            }
            value.floor()
        }
    };
    let increment = rounding_increment as u16;
    if !matches!(
        increment,
        1 | 2 | 5 | 10 | 20 | 25 | 50 | 100 | 200 | 250 | 500 | 1000 | 2000 | 2500 | 5000
    ) {
        return Err(JsError::range("roundingIncrement value is out of range."));
    }
    result.rounding_increment = increment;
    if let Some(text) = option_string_value(vm, &bag, "roundingMode")? {
        result.rounding_mode = match text.as_str() {
            "ceil" => RoundingMode::Ceil,
            "floor" => RoundingMode::Floor,
            "expand" => RoundingMode::Expand,
            "trunc" => RoundingMode::Trunc,
            "halfCeil" => RoundingMode::HalfCeil,
            "halfFloor" => RoundingMode::HalfFloor,
            "halfExpand" => RoundingMode::HalfExpand,
            "halfTrunc" => RoundingMode::HalfTrunc,
            "halfEven" => RoundingMode::HalfEven,
            other => return Err(invalid_intl_option(format!("roundingMode `{other}`"))),
        };
    }
    if let Some(text) = option_string_value(vm, &bag, "roundingPriority")? {
        if !matches!(text.as_str(), "auto" | "morePrecision" | "lessPrecision") {
            return Err(invalid_intl_option(format!("roundingPriority `{text}`")));
        }
        result.rounding_priority = text;
    }
    if let Some(text) = option_string_value(vm, &bag, "trailingZeroDisplay")? {
        if !matches!(text.as_str(), "auto" | "stripIfInteger") {
            return Err(invalid_intl_option(format!("trailingZeroDisplay `{text}`")));
        }
        result.trailing_zero_display = text;
    }
    if let Some(text) = option_string_value(vm, &bag, "compactDisplay")? {
        if text != "short" && text != "long" {
            return Err(invalid_intl_option(format!("compactDisplay `{text}`")));
        }
        result.compact_display = text.clone();
        if notation_compact {
            result.notation = if text == "long" {
                NumberNotation::CompactLong
            } else {
                NumberNotation::CompactShort
            };
        }
    } else if notation_compact {
        result.compact_display = "short".to_owned();
    }
    let raw_grouping = option_value(vm, &bag, "useGrouping")?;
    result.use_grouping_is_false = false;
    if notation_compact {
        result.use_grouping = NumberUseGrouping::Min2;
    }
    match raw_grouping {
        None => {}
        Some(Value::Boolean(true)) => result.use_grouping = NumberUseGrouping::Auto,
        Some(Value::Boolean(false)) => {
            result.use_grouping = NumberUseGrouping::Never;
            result.use_grouping_is_false = true;
        }
        Some(Value::Null) => {
            result.use_grouping = NumberUseGrouping::Never;
            result.use_grouping_is_false = true;
        }
        Some(Value::Number(value)) if value == 0.0 || value.is_nan() => {
            result.use_grouping = NumberUseGrouping::Never;
            result.use_grouping_is_false = true;
        }
        Some(Value::Number(_)) => {
            return Err(JsError::range("useGrouping value is out of range."));
        }
        Some(value) => {
            let text = vm.to_string(&value)?.to_lossy_string();
            match text.as_str() {
                "auto" => result.use_grouping = NumberUseGrouping::Auto,
                "always" => result.use_grouping = NumberUseGrouping::Always,
                "min2" => result.use_grouping = NumberUseGrouping::Min2,
                "true" => {
                    result.use_grouping = if notation_compact {
                        NumberUseGrouping::Min2
                    } else {
                        NumberUseGrouping::Auto
                    };
                }
                "false" => result.use_grouping = NumberUseGrouping::Never,
                "" => {
                    result.use_grouping = NumberUseGrouping::Never;
                    result.use_grouping_is_false = true;
                }
                _ => return Err(JsError::range("useGrouping value is out of range.")),
            }
        }
    }
    if let Some(text) = option_string_value(vm, &bag, "signDisplay")? {
        result.sign_display = match text.as_str() {
            "auto" => SignDisplay::Auto,
            "never" => SignDisplay::Never,
            "always" => SignDisplay::Always,
            "exceptZero" => SignDisplay::ExceptZero,
            "negative" => SignDisplay::Negative,
            other => return Err(invalid_intl_option(format!("signDisplay `{other}`"))),
        };
    }
    result.minimum_fraction_digits = min_fd;
    result.maximum_fraction_digits = max_fd;
    result.minimum_significant_digits = min_sd;
    result.maximum_significant_digits = max_sd;
    result.numbering_system = numbering_system.unwrap_or_default();
    Ok(result)
}

fn read_datetime_format_options(
    vm: &mut Vm,
    options: Option<&Value>,
) -> Result<crate::intl::DateTimeFormatOptions, JsError> {
    use crate::intl::{ComponentLength, DateTimeFormatOptions, Style, TimeZoneName};
    let bag = vm.coerce_options_to_object(options)?;
    validate_locale_matcher(vm, &bag)?;
    let mut result = DateTimeFormatOptions::default();
    if let Some(text) = option_string_value(vm, &bag, "calendar")? {
        validate_unicode_value_option("calendar", &text)?;
        let canonical = crate::intl::canonicalize(&format!("und-u-ca-{text}"))
            .map_err(intl_error_to_js_error)?;
        let canonical_value = canonical
            .strip_prefix("und-u-ca-")
            .map(str::to_owned)
            .unwrap_or_else(|| text.to_ascii_lowercase());
        result.calendar = Some(canonical_value);
    }
    if let Some(text) = option_string_value(vm, &bag, "numberingSystem")? {
        validate_unicode_value_option("numberingSystem", &text)?;
        result.numbering_system = Some(text.to_ascii_lowercase());
    }
    result.hour12 = option_boolean_value(vm, &bag, "hour12")?;
    let hour_cycle = match option_string_value(vm, &bag, "hourCycle")? {
        Some(text) if matches!(text.as_str(), "h11" | "h12" | "h23" | "h24") => Some(text),
        Some(other) => return Err(invalid_intl_option(format!("hourCycle `{other}`"))),
        None => None,
    };
    result.time_zone = option_string_value(vm, &bag, "timeZone")?;
    let parse_component =
        |text: &str, name: &str, allowed: &[&str]| -> Result<ComponentLength, JsError> {
            if !allowed.contains(&text) {
                return Err(invalid_intl_option(format!("{name} `{text}`")));
            }
            Ok(match text {
                "numeric" => ComponentLength::Numeric,
                "2-digit" => ComponentLength::TwoDigit,
                "long" => ComponentLength::Long,
                "short" => ComponentLength::Short,
                "narrow" => ComponentLength::Narrow,
                _ => unreachable!("component value was validated above"),
            })
        };
    if let Some(text) = option_string_value(vm, &bag, "weekday")? {
        result.weekday = Some(parse_component(
            &text,
            "weekday",
            &["narrow", "short", "long"],
        )?);
    }
    if let Some(text) = option_string_value(vm, &bag, "era")? {
        result.era = Some(parse_component(&text, "era", &["narrow", "short", "long"])?);
    }
    if let Some(text) = option_string_value(vm, &bag, "year")? {
        result.year = Some(parse_component(&text, "year", &["2-digit", "numeric"])?);
    }
    if let Some(text) = option_string_value(vm, &bag, "month")? {
        result.month = Some(parse_component(
            &text,
            "month",
            &["2-digit", "numeric", "narrow", "short", "long"],
        )?);
    }
    if let Some(text) = option_string_value(vm, &bag, "day")? {
        result.day = Some(parse_component(&text, "day", &["2-digit", "numeric"])?);
    }
    if let Some(text) = option_string_value(vm, &bag, "dayPeriod")? {
        result.day_period = Some(parse_component(
            &text,
            "dayPeriod",
            &["narrow", "short", "long"],
        )?);
    }
    if let Some(text) = option_string_value(vm, &bag, "hour")? {
        result.hour = Some(parse_component(&text, "hour", &["2-digit", "numeric"])?);
    }
    if let Some(text) = option_string_value(vm, &bag, "minute")? {
        result.minute = Some(parse_component(&text, "minute", &["2-digit", "numeric"])?);
    }
    if let Some(text) = option_string_value(vm, &bag, "second")? {
        result.second = Some(parse_component(&text, "second", &["2-digit", "numeric"])?);
    }
    if let Some(value) = option_number_value(vm, &bag, "fractionalSecondDigits")? {
        if !value.is_finite() || !(1.0..=3.0).contains(&value) {
            return Err(invalid_intl_option(
                "fractionalSecondDigits must be 1, 2, or 3".to_owned(),
            ));
        }
        result.fractional_second_digits = Some(value.floor() as u8);
    }
    if let Some(text) = option_string_value(vm, &bag, "timeZoneName")? {
        result.time_zone_name = Some(match text.as_str() {
            "long" => TimeZoneName::Long,
            "short" => TimeZoneName::Short,
            "shortOffset" => TimeZoneName::ShortOffset,
            "longOffset" => TimeZoneName::LongOffset,
            "shortGeneric" => TimeZoneName::ShortGeneric,
            "longGeneric" => TimeZoneName::LongGeneric,
            other => return Err(invalid_intl_option(format!("timeZoneName `{other}`"))),
        });
    }
    if let Some(text) = option_string_value(vm, &bag, "formatMatcher")? {
        if !matches!(text.as_str(), "basic" | "best fit") {
            return Err(invalid_intl_option(format!("formatMatcher `{text}`")));
        }
    }
    if let Some(text) = option_string_value(vm, &bag, "dateStyle")? {
        result.date_style = Some(match text.as_str() {
            "full" => Style::Full,
            "long" => Style::Long,
            "medium" => Style::Medium,
            "short" => Style::Short,
            other => return Err(invalid_intl_option(format!("dateStyle `{other}`"))),
        });
    }
    if let Some(text) = option_string_value(vm, &bag, "timeStyle")? {
        result.time_style = Some(match text.as_str() {
            "full" => Style::Full,
            "long" => Style::Long,
            "medium" => Style::Medium,
            "short" => Style::Short,
            other => return Err(invalid_intl_option(format!("timeStyle `{other}`"))),
        });
    }
    let has_components = result.weekday.is_some()
        || result.era.is_some()
        || result.year.is_some()
        || result.month.is_some()
        || result.day.is_some()
        || result.hour.is_some()
        || result.minute.is_some()
        || result.second.is_some()
        || result.day_period.is_some()
        || result.fractional_second_digits.is_some()
        || result.time_zone_name.is_some();
    if (result.date_style.is_some() || result.time_style.is_some()) && has_components {
        return Err(JsError::type_error("Invalid option : option"));
    }
    result.hour_cycle = match hour_cycle.as_deref() {
        Some("h11") => Some(crate::intl::HourCycleOption::H11),
        Some("h12") => Some(crate::intl::HourCycleOption::H12),
        Some("h23") => Some(crate::intl::HourCycleOption::H23),
        Some("h24") => Some(crate::intl::HourCycleOption::H24),
        Some(_) | None => None,
    };
    // Component values were validated against CreateDateTimeFormat's allowed
    // sets at each read position; timeZone validation and the remaining
    // locale resolution happen when DateTimeFormat::new builds the formatter.
    Ok(result)
}

fn validate_unicode_value_option(name: &str, raw: &str) -> Result<(), JsError> {
    if raw.is_empty()
        || !raw.split('-').all(|part| {
            (3..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    {
        return Err(JsError::range(format!("Invalid {name} : {raw}")));
    }
    Ok(())
}

fn system_time_zone_iana_name() -> Option<String> {
    let zone = jiff::tz::TimeZone::system();
    zone.primary_iana_name()
        .or_else(|| zone.iana_name())
        .map(str::to_owned)
}

fn format_number_locale(
    vm: &mut Vm,
    value: f64,
    locales: Option<&Value>,
    options: Option<&Value>,
) -> Result<String, JsError> {
    let tags = canonicalize_locale_argument_list(vm, locales)?;
    let locale = select_locale_tag(&tags);
    let options = read_number_format_options(vm, options)?;
    let formatter =
        crate::intl::NumberFormat::new(&locale, &options).map_err(intl_error_to_js_error)?;
    // Non-finite values delegate to the formatter too: the percent/currency
    // patterns wrap NaN/Infinity with their affixes (∞%, €∞), so a builtin
    // short-circuit would diverge from Intl.NumberFormat.format.
    formatter.format(value).map_err(intl_error_to_js_error)
}

fn format_bigint_locale(
    vm: &mut Vm,
    text: &str,
    locales: Option<&Value>,
    options: Option<&Value>,
) -> Result<String, JsError> {
    let tags = canonicalize_locale_argument_list(vm, locales)?;
    let locale = select_locale_tag(&tags);
    let options = read_number_format_options(vm, options)?;
    let formatter =
        crate::intl::NumberFormat::new(&locale, &options).map_err(intl_error_to_js_error)?;
    formatter.format_str(text).map_err(intl_error_to_js_error)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DateLocaleStyle {
    DateTime,
    Date,
    Time,
}

fn has_datetime_date_components(options: &crate::intl::DateTimeFormatOptions) -> bool {
    options.weekday.is_some()
        || options.year.is_some()
        || options.month.is_some()
        || options.day.is_some()
}

fn has_datetime_time_components(options: &crate::intl::DateTimeFormatOptions) -> bool {
    options.hour.is_some()
        || options.minute.is_some()
        || options.second.is_some()
        || options.day_period.is_some()
        || options.fractional_second_digits.is_some()
}

fn format_date_locale(
    vm: &mut Vm,
    milliseconds: f64,
    locales: Option<&Value>,
    options: Option<&Value>,
    style: DateLocaleStyle,
) -> Result<String, JsError> {
    use crate::intl::ComponentLength;
    if milliseconds.is_nan() {
        return Ok("Invalid Date".to_owned());
    }
    let tags = canonicalize_locale_argument_list(vm, locales)?;
    let locale = select_locale_tag(&tags);
    let mut options = read_datetime_format_options(vm, options)?;
    match style {
        DateLocaleStyle::Date => {
            if options.time_style.is_some() {
                return Err(JsError::type_error("Invalid option : timeStyle"));
            }
            if options.date_style.is_none() && !has_datetime_date_components(&options) {
                options.year = Some(ComponentLength::Numeric);
                options.month = Some(ComponentLength::Numeric);
                options.day = Some(ComponentLength::Numeric);
            }
        }
        DateLocaleStyle::Time => {
            if options.date_style.is_some() {
                return Err(JsError::type_error("Invalid option : dateStyle"));
            }
            if options.time_style.is_none() && !has_datetime_time_components(&options) {
                options.hour = Some(ComponentLength::Numeric);
                options.minute = Some(ComponentLength::Numeric);
                options.second = Some(ComponentLength::Numeric);
            }
        }
        DateLocaleStyle::DateTime => {
            if options.date_style.is_none()
                && options.time_style.is_none()
                && !has_datetime_date_components(&options)
                && !has_datetime_time_components(&options)
            {
                options.year = Some(ComponentLength::Numeric);
                options.month = Some(ComponentLength::Numeric);
                options.day = Some(ComponentLength::Numeric);
                options.hour = Some(ComponentLength::Numeric);
                options.minute = Some(ComponentLength::Numeric);
                options.second = Some(ComponentLength::Numeric);
            }
        }
    }
    if options.time_zone.is_none() {
        options.time_zone = system_time_zone_iana_name();
    }
    let formatter =
        crate::intl::DateTimeFormat::new(&locale, &options).map_err(intl_error_to_js_error)?;
    formatter
        .format_millis(milliseconds)
        .map_err(intl_error_to_js_error)
}

fn flush_case_segment(
    segment: &mut String,
    mapper: icu::casemap::CaseMapperBorrowed<'static>,
    language: &icu::locale::LanguageIdentifier,
    upper: bool,
    out: &mut Vec<u16>,
) {
    if segment.is_empty() {
        return;
    }
    let source: &str = segment.as_str();
    {
        let mapped = if upper {
            mapper.uppercase_to_string(source, language)
        } else {
            mapper.lowercase_to_string(source, language)
        };
        out.extend(mapped.encode_utf16());
    }
    segment.clear();
}

/// ECMA-402 §21.1.3.20–21 TransformCase delegates to Unicode's default and
/// language-sensitive SpecialCasing mappings (Turkish/Azeri and Lithuanian
/// conditional rules, Greek final sigma, full case expansions), sourced from
/// ICU4X's compiled case-map data. A lone surrogate is a combining-class-0
/// boundary, so valid-scalar segments are mapped independently around it.
fn string_case_convert(text: &JsString, upper: bool, locale: Option<&str>) -> JsString {
    let mapper = icu::casemap::CaseMapper::new();
    let language_subtag = locale
        .and_then(|tag| tag.split(['-', '_']).next())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "und".to_owned());
    let root_language = || {
        icu::locale::LanguageIdentifier::try_from_str("und")
            .expect("root language identifier `und` is always valid")
    };
    // ECMA-402 TransformCase delegates to Unicode default + conditional
    // SpecialCasing mappings. ICU4X activates language-sensitive rules for
    // tr/az/lt/el and its non-ECMA Armenian (`hy`) ligature extension; the
    // Node oracle applies the Greek `el` rules but not the Armenian one, so
    // `hy` uses the default root mappings while every other tag passes its
    // own language identifier.
    let language = if language_subtag == "hy" {
        root_language()
    } else {
        icu::locale::LanguageIdentifier::try_from_str(&language_subtag)
            .unwrap_or_else(|_| root_language())
    };
    let units = text.as_utf16();
    let mut out = Vec::with_capacity(units.len());
    let mut segment = String::new();
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        if (0xd800..=0xdbff).contains(&unit)
            && units
                .get(index + 1)
                .is_some_and(|next| (0xdc00..=0xdfff).contains(next))
        {
            let low = units[index + 1];
            let scalar = 0x1_0000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
            let character = char::from_u32(scalar).expect("valid surrogate pair is a scalar");
            segment.push(character);
            index += 2;
        } else if (0xd800..=0xdfff).contains(&unit) {
            flush_case_segment(&mut segment, mapper, &language, upper, &mut out);
            out.push(unit);
            index += 1;
        } else {
            let character =
                char::from_u32(u32::from(unit)).expect("non-surrogate code unit is a scalar");
            segment.push(character);
            index += 1;
        }
    }
    flush_case_segment(&mut segment, mapper, &language, upper, &mut out);
    JsString::from_utf16(&out)
}

fn string_prototype_to_lower_case(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    Ok(Value::String(string_case_convert(&text, false, None)))
}

fn string_prototype_to_upper_case(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    Ok(Value::String(string_case_convert(&text, true, None)))
}

fn locale_case_convert(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    upper: bool,
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let tags = canonicalize_locale_argument_list(vm, arguments.first())?;
    let locale = tags.first().map(String::as_str);
    Ok(Value::String(string_case_convert(&text, upper, locale)))
}

fn string_prototype_to_locale_lower_case(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    locale_case_convert(vm, this, arguments, false)
}

fn string_prototype_to_locale_upper_case(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    locale_case_convert(vm, this, arguments, true)
}

fn string_prototype_locale_compare(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let that_argument = arguments.first().cloned().unwrap_or(Value::Undefined);
    let that = vm.to_string(&that_argument)?;
    let tags = canonicalize_locale_argument_list(vm, arguments.get(1))?;
    let locale = select_locale_tag(&tags);
    let options = read_collator_options(vm, arguments.get(2))?;
    let collator =
        crate::intl::IntlCollator::new(&locale, &options).map_err(intl_error_to_js_error)?;
    let result = match collator.compare_utf16(text.as_utf16(), that.as_utf16()) {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    };
    Ok(Value::Number(result))
}

fn string_prototype_to_locale_string(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    Ok(Value::String(text))
}

/// @trace REQ-BAOJS-030 implementation limit for the string-building methods
/// (concat/repeat/pad*), reported as the specified RangeError instead of an
/// unbounded host allocation.
const ES_STRING_MAX_CODE_UNITS: usize = 16 * 1024 * 1024;

fn string_clamp_index(position: f64, length: usize) -> usize {
    if position.is_nan() || position <= 0.0 {
        0
    } else if position >= length as f64 {
        length
    } else {
        position as usize
    }
}

fn string_reject_regexp_argument(vm: &mut Vm, value: &Value) -> Result<(), JsError> {
    if !value_is_object_like(value) {
        return Ok(());
    }
    let match_key = PropertyKey::Symbol(crate::value::JsSymbol::well_known_match());
    let matcher = vm.get_property_trap_aware(value, &match_key)?;
    if !matches!(matcher, Value::Undefined) {
        if matcher.to_boolean() {
            return Err(JsError::type_error(
                "First argument to String.prototype method must not be a regular expression",
            ));
        }
        return Ok(());
    }
    if let Some(object) = require_object_target(value)
        && matches!(
            object.borrow().collection.as_ref(),
            Some(CollectionSlot::RegExp(_))
        )
    {
        return Err(JsError::type_error(
            "First argument to String.prototype method must not be a regular expression",
        ));
    }
    Ok(())
}

fn string_position_argument(
    vm: &mut Vm,
    arguments: &[Value],
    index: usize,
) -> Result<f64, JsError> {
    match arguments.get(index) {
        None | Some(Value::Undefined) => Ok(0.0),
        Some(value) => vm.to_integer_or_infinity(value),
    }
}

fn string_find_from(units: &[u16], search: &[u16], start: usize) -> Option<usize> {
    if search.is_empty() {
        return Some(start.min(units.len()));
    }
    let last_start = units.len().checked_sub(search.len())?;
    if start > last_start {
        return None;
    }
    let mut position = start;
    while position <= last_start {
        if units.get(position..position + search.len()) == Some(search) {
            return Some(position);
        }
        position += 1;
    }
    None
}

fn string_relative_index(
    vm: &mut Vm,
    argument: Option<&Value>,
    length: usize,
    default_to_length: bool,
) -> Result<f64, JsError> {
    let raw = match argument {
        None | Some(Value::Undefined) => {
            if default_to_length {
                length as f64
            } else {
                0.0
            }
        }
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    Ok(if raw == f64::NEG_INFINITY {
        0.0
    } else if raw < 0.0 {
        (length as f64 + raw).max(0.0)
    } else {
        raw.min(length as f64)
    })
}

fn is_string_trim_whitespace(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(number::is_js_whitespace)
}

fn string_prototype_char_code_at(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let position = string_position_argument(vm, arguments, 0)?;
    let units = text.as_utf16();
    if position < 0.0 || position >= units.len() as f64 {
        return Ok(Value::Number(f64::NAN));
    }
    Ok(Value::Number(f64::from(units[position as usize])))
}

fn string_prototype_code_point_at(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let position = string_position_argument(vm, arguments, 0)?;
    let units = text.as_utf16();
    if position < 0.0 || position >= units.len() as f64 {
        return Ok(Value::Undefined);
    }
    let index = position as usize;
    let first = units[index];
    if (0xd800..=0xdbff).contains(&first)
        && let Some(&second) = units.get(index + 1)
        && (0xdc00..=0xdfff).contains(&second)
    {
        let scalar = 0x1_0000 + ((u32::from(first) - 0xd800) << 10) + (u32::from(second) - 0xdc00);
        return Ok(Value::Number(f64::from(scalar)));
    }
    Ok(Value::Number(f64::from(first)))
}

fn string_prototype_concat(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let mut units = text.as_utf16().to_vec();
    for argument in arguments {
        let part = vm.to_string(argument)?;
        let part_units = part.as_utf16();
        if units.len().saturating_add(part_units.len()) > ES_STRING_MAX_CODE_UNITS {
            return Err(JsError::range(
                "string length exceeds the supported capacity",
            ));
        }
        units.extend_from_slice(part_units);
    }
    Ok(Value::String(JsString::from_utf16(&units)))
}

fn string_prototype_ends_with(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let search_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    string_reject_regexp_argument(vm, &search_value)?;
    let search = vm.to_string(&search_value)?;
    let length = text.as_utf16().len();
    let end_position = match arguments.get(1) {
        None | Some(Value::Undefined) => length as f64,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    let end = string_clamp_index(end_position, length);
    let units = text.as_utf16();
    let search_units = search.as_utf16();
    if search_units.is_empty() {
        return Ok(Value::Boolean(true));
    }
    if search_units.len() > end {
        return Ok(Value::Boolean(false));
    }
    let start = end - search_units.len();
    Ok(Value::Boolean(units.get(start..end) == Some(search_units)))
}

fn string_prototype_includes(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let search_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    string_reject_regexp_argument(vm, &search_value)?;
    let search = vm.to_string(&search_value)?;
    let position = string_position_argument(vm, arguments, 1)?;
    let units = text.as_utf16();
    let start = string_clamp_index(position, units.len());
    let search_units = search.as_utf16();
    if search_units.is_empty() {
        return Ok(Value::Boolean(true));
    }
    Ok(Value::Boolean(
        string_find_from(units, search_units, start).is_some(),
    ))
}

fn string_prototype_index_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let search_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let search = vm.to_string(&search_value)?;
    let position = string_position_argument(vm, arguments, 1)?;
    let units = text.as_utf16();
    let start = string_clamp_index(position, units.len());
    let search_units = search.as_utf16();
    Ok(Value::Number(
        match string_find_from(units, search_units, start) {
            Some(index) => index as f64,
            None => -1.0,
        },
    ))
}

fn string_prototype_last_index_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let search_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let search = vm.to_string(&search_value)?;
    let number_position = match arguments.get(1) {
        None | Some(Value::Undefined) => f64::INFINITY,
        Some(value) => vm.to_number(value)?,
    };
    let position = if number_position.is_nan() {
        f64::INFINITY
    } else {
        number::to_integer_or_infinity(number_position)
    };
    let units = text.as_utf16();
    let start = string_clamp_index(position, units.len());
    let search_units = search.as_utf16();
    if search_units.is_empty() {
        return Ok(Value::Number(start as f64));
    }
    if search_units.len() > units.len() {
        return Ok(Value::Number(-1.0));
    }
    let max_start = units.len() - search_units.len();
    let mut candidate = start.min(max_start);
    loop {
        if units.get(candidate..candidate + search_units.len()) == Some(search_units) {
            return Ok(Value::Number(candidate as f64));
        }
        if candidate == 0 {
            return Ok(Value::Number(-1.0));
        }
        candidate -= 1;
    }
}

fn string_prototype_slice(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let length = text.as_utf16().len();
    let relative_start = string_relative_index(vm, arguments.first(), length, false)?;
    let relative_end = string_relative_index(vm, arguments.get(1), length, true)?;
    let units = text.as_utf16();
    if relative_end <= relative_start {
        return Ok(Value::String(JsString::from_str("")));
    }
    let start = relative_start as usize;
    let end = relative_end as usize;
    Ok(Value::String(JsString::from_utf16(&units[start..end])))
}

fn string_prototype_substring(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let length = text.as_utf16().len();
    let relative_start = match arguments.first() {
        None | Some(Value::Undefined) => 0.0,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    let relative_end = match arguments.get(1) {
        None | Some(Value::Undefined) => length as f64,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    let start = string_clamp_index(relative_start, length);
    let end = string_clamp_index(relative_end, length);
    let (from, to) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let units = text.as_utf16();
    Ok(Value::String(JsString::from_utf16(&units[from..to])))
}

fn string_prototype_starts_with(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let search_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    string_reject_regexp_argument(vm, &search_value)?;
    let search = vm.to_string(&search_value)?;
    let position = string_position_argument(vm, arguments, 1)?;
    let units = text.as_utf16();
    let start = string_clamp_index(position, units.len());
    let search_units = search.as_utf16();
    if search_units.is_empty() {
        return Ok(Value::Boolean(true));
    }
    if search_units.len() > units.len() - start {
        return Ok(Value::Boolean(false));
    }
    Ok(Value::Boolean(
        units.get(start..start + search_units.len()) == Some(search_units),
    ))
}

fn string_prototype_repeat(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let count = match arguments.first() {
        None | Some(Value::Undefined) => 0.0,
        Some(value) => vm.to_integer_or_infinity(value)?,
    };
    if count < 0.0 || count == f64::INFINITY {
        return Err(JsError::range("Invalid count value"));
    }
    let count = count as usize;
    let units = text.as_utf16();
    if count == 0 || units.is_empty() {
        return Ok(Value::String(JsString::from_str("")));
    }
    let total = units
        .len()
        .checked_mul(count)
        .ok_or_else(|| JsError::range("Invalid string length"))?;
    if total > ES_STRING_MAX_CODE_UNITS {
        return Err(JsError::range("Invalid string length"));
    }
    let mut output = Vec::with_capacity(total);
    for _ in 0..count {
        output.extend_from_slice(units);
    }
    Ok(Value::String(JsString::from_utf16(&output)))
}

fn string_pad(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
    pad_start: bool,
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let max_length_argument = arguments.first().cloned().unwrap_or(Value::Undefined);
    let max_length = vm.to_length(&max_length_argument)?;
    let source_length = text.as_utf16().len();
    if max_length <= source_length as u64 {
        return Ok(Value::String(text));
    }
    let fill_argument = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let fill = if matches!(fill_argument, Value::Undefined) {
        JsString::from_str(" ")
    } else {
        vm.to_string(&fill_argument)?
    };
    let fill_units = fill.as_utf16();
    if fill_units.is_empty() {
        return Ok(Value::String(text));
    }
    if max_length > ES_STRING_MAX_CODE_UNITS as u64 {
        return Err(JsError::range(
            "string length exceeds the supported capacity",
        ));
    }
    let target = max_length as usize;
    let fill_length = target - source_length;
    let source_units = text.as_utf16();
    let mut output = Vec::with_capacity(target);
    if pad_start {
        for index in 0..fill_length {
            output.push(fill_units[index % fill_units.len()]);
        }
        output.extend_from_slice(source_units);
    } else {
        output.extend_from_slice(source_units);
        for index in 0..fill_length {
            output.push(fill_units[index % fill_units.len()]);
        }
    }
    Ok(Value::String(JsString::from_utf16(&output)))
}

fn string_prototype_pad_start(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    string_pad(vm, this, arguments, true)
}

fn string_prototype_pad_end(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    string_pad(vm, this, arguments, false)
}

fn string_trim(
    vm: &mut Vm,
    this: Option<&Value>,
    trim_start: bool,
    trim_end: bool,
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let units = text.as_utf16();
    let mut start = 0usize;
    let mut end = units.len();
    if trim_start {
        while start < end && is_string_trim_whitespace(units[start]) {
            start += 1;
        }
    }
    if trim_end {
        while end > start && is_string_trim_whitespace(units[end - 1]) {
            end -= 1;
        }
    }
    Ok(Value::String(JsString::from_utf16(&units[start..end])))
}

fn string_prototype_trim(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    string_trim(vm, this, true, true)
}

fn string_prototype_trim_start(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    string_trim(vm, this, true, false)
}

fn string_prototype_trim_end(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    string_trim(vm, this, false, true)
}

// ---------------------------------------------------------------------------
// String.prototype split/replace/match/search and String.fromCharCode.
// @trace REQ-BAOJS-030 @trace REQ-BAOJS-004
//
// The four prototype methods follow the ES2020 abstract operations
// (§22.1.3.23 split, §22.1.3.17 replace, §22.1.3.13 match, §22.1.3.18 search).
// Each starts with GetMethod(regexp, @@sym); a RegExp first argument takes the
// built-in RegExp.prototype[@@split] / [@@replace] / [@@match] / [@@search]
// algorithm (§21.2.5.8, §21.2.5.11, §21.2.5.6, §21.2.5.10), and any other
// value takes the plain-string path. The built-in RegExp algorithms are
// transcribed directly here because this engine does not install the
// RegExp.prototype symbol methods.
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-030 §21.1.2.2 `ToUint16(argument)`: NaN, ±0 and ±Infinity
/// map to +0, any other value is truncated and reduced modulo 2^16.
fn to_uint16(value: f64) -> u16 {
    (number::to_uint32(value) & 0xFFFF) as u16
}

/// §21.1.2.2 String.fromCharCode: no arguments yields the empty string; each
/// argument goes through ToNumber then ToUint16 and the UTF-16 code units are
/// joined into a fresh string.
fn string_from_char_code(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    if arguments.is_empty() {
        return Ok(Value::String(JsString::from_str("")));
    }
    let mut units = Vec::with_capacity(arguments.len());
    for argument in arguments {
        let number = vm.to_number(argument)?;
        units.push(to_uint16(number));
    }
    Ok(Value::String(JsString::from_utf16(&units)))
}

/// `GetMethod(O, @@sym)` (§7.3.9): `undefined` and `null` yield `None`;
/// anything else must be callable (TypeError otherwise). The method value is
/// returned unbound so the caller supplies the `thisArgument`.
fn get_well_known_method(
    vm: &mut Vm,
    target: &Value,
    symbol: crate::value::JsSymbol,
) -> Result<Option<Value>, JsError> {
    let key = PropertyKey::Symbol(symbol);
    let value = vm.get_property_trap_aware(target, &key)?;
    match &value {
        Value::Undefined | Value::Null => Ok(None),
        other if other.is_callable() => Ok(Some(other.clone())),
        _ => Err(JsError::type_error(
            "well-known symbol method is not callable",
        )),
    }
}

/// §7.2.8 IsRegExp: a non-undefined `match` property is coerced to a boolean
/// and decides; when it is undefined, a real RegExp internal slot decides.
fn is_regexp_value(vm: &mut Vm, value: &Value) -> Result<bool, JsError> {
    if value_is_object_like(value) {
        let matcher = vm.get_property_trap_aware(
            value,
            &PropertyKey::Symbol(crate::value::JsSymbol::well_known_match()),
        )?;
        if !matches!(matcher, Value::Undefined) {
            return Ok(matcher.to_boolean());
        }
    }
    Ok(require_object_target(value).is_some_and(|object| {
        matches!(
            object.borrow().collection.as_ref(),
            Some(CollectionSlot::RegExp(_))
        )
    }))
}

fn string_units_to_array(vm: &Vm, items: Vec<Value>) -> Result<Value, JsError> {
    let prototype = vm.realm_array_prototype();
    array_from_elements(items, &prototype)
}

fn span_value(units: &[u16], span: &std::ops::Range<usize>) -> Value {
    Value::String(JsString::from_utf16(&units[span.clone()]))
}

fn string_append_bounded(output: &mut Vec<u16>, units: &[u16]) -> Result<(), JsError> {
    if output.len().saturating_add(units.len()) > ES_STRING_MAX_CODE_UNITS {
        return Err(JsError::range(
            "string length exceeds the supported capacity",
        ));
    }
    output.extend_from_slice(units);
    Ok(())
}

/// `AdvanceStringIndex(S, index, unicode)` (§21.2.5.8/§21.2.5.11/§21.2.5.6):
/// advance one code unit, or a whole surrogate pair in full-Unicode mode.
fn advance_string_index(input: &[u16], index: usize, unicode: bool) -> usize {
    if !unicode || index + 1 >= input.len() {
        return index + 1;
    }
    let first = input[index];
    let second = input[index + 1];
    if (0xD800..=0xDBFF).contains(&first) && (0xDC00..=0xDFFF).contains(&second) {
        index + 2
    } else {
        index + 1
    }
}

fn regexp_full_unicode(regexp: &crate::regexp::RegExp) -> bool {
    let flags = regexp.flags();
    flags.unicode || flags.unicode_sets
}

/// Reads `ToLength(Get(regexp, "lastIndex"))` through the property model so
/// user-defined accessors observe the loop (§21.2.5.11 step 12.a etc.).
fn regexp_read_last_index(vm: &mut Vm, regexp_object: &ObjectRef) -> Result<usize, JsError> {
    let key = PropertyKey::from_str("lastIndex");
    let value = Value::Object(regexp_object.clone()).get_property(&key)?;
    let number = vm.to_number(&value)?;
    let length = number::to_length(number);
    usize::try_from(length)
        .map_err(|_| JsError::range("regexp lastIndex exceeds the supported capacity"))
}

fn regexp_write_last_index(regexp_object: &ObjectRef, value: usize) -> Result<(), JsError> {
    let key = PropertyKey::from_str("lastIndex");
    Value::Object(regexp_object.clone()).set_property(key, Value::Number(value as f64))
}

/// §21.2.5.8 RegExp.prototype[ @@split ] ( string, limit ) on a real RegExp
/// receiver. The splitter is the same pattern recompiled with `y` appended to
/// the original flags; every sticky match yields the span before it plus each
/// capture (unmatched ones as `undefined`), empty matches advance by
/// AdvanceStringIndex, and the trailing span is appended while `lim` allows.
fn regexp_split(
    vm: &mut Vm,
    separator: &Value,
    input: &JsString,
    limit: u32,
) -> Result<Value, JsError> {
    let (object, regexp) = require_regexp_object(Some(separator))?;
    // §21.2.5.8 step 5: lim = ToUint32(limit) (u32::MAX represents 2^32-1).
    let size = limit.min(1 << 26) as usize;
    // §21.2.5.8 step 6: splitter = species instance with source R.source and
    // flags = R.flags + "y" (the canonical flag order already places y last).
    let splitter_flags = format!("{}y", regexp.flags().canonical_string());
    let splitter = crate::regexp::RegExp::new(regexp.pattern().clone(), &splitter_flags)?;
    let full_unicode = regexp_full_unicode(&splitter);
    let input_units = input.as_utf16();
    let length = input_units.len();
    let mut result: Vec<Value> = Vec::new();
    if size == 0 {
        return string_units_to_array(vm, result);
    }
    if length == 0 {
        // §21.2.5.8 step 13.h: a single sticky attempt at 0 decides whether
        // the empty input survives.
        if splitter.exec_at(input_units, 0).is_none() {
            result.push(Value::String(input.clone()));
        }
        return string_units_to_array(vm, result);
    }
    let mut p = 0usize;
    let mut q = 0usize;
    while q < length {
        // §21.2.5.8 step 13.i: sticky RegExpBuiltinExec at q.
        regexp_write_last_index(&object, q)?;
        let Some(z) = splitter.exec_at(input_units, q) else {
            q = advance_string_index(input_units, q, full_unicode);
            continue;
        };
        let end = z.range.end.min(length);
        if end == p {
            q = advance_string_index(input_units, q, full_unicode);
            continue;
        }
        // §21.2.5.8 step 13.i.iii.3.k: push [q,p) then every capture group.
        result.push(span_value(input_units, &(p..q)));
        for capture in &z.captures {
            result.push(match capture {
                Some(range) => span_value(input_units, range),
                None => Value::Undefined,
            });
            if result.len() >= size {
                break;
            }
        }
        if result.len() >= size {
            break;
        }
        p = end;
        q = p;
    }
    if result.len() < size {
        result.push(span_value(input_units, &(p..length)));
    }
    string_units_to_array(vm, result)
}

/// §22.1.3.23 String.prototype.split ( separator, limit ) (ES2020).
fn string_prototype_split(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // §22.1.3.23 step 3: RequireObjectCoercible(this), then ToString(this).
    let text = string_this_to_string(vm, this)?;
    let separator = arguments.first().cloned().unwrap_or(Value::Undefined);
    let limit_value = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    // Step 4: GetMethod(separator, @@split).
    if !matches!(separator, Value::Undefined | Value::Null) {
        if let Some(splitter) =
            get_well_known_method(vm, &separator, crate::value::JsSymbol::well_known_split())?
        {
            return vm.call_sync(
                &splitter,
                separator.clone(),
                vec![Value::String(text), limit_value],
            );
        }
    }
    // Step 5: lim = ToUint32(limit) (undefined => 2^32 - 1).
    let limit = if matches!(limit_value, Value::Undefined) {
        u32::MAX
    } else {
        let number = vm.to_number(&limit_value)?;
        number::to_uint32(number)
    };
    // Step 6: isRegExp(separator) → RegExpSplit(separator, S).
    if is_regexp_value(vm, &separator)? {
        return regexp_split(vm, &separator, &text, limit);
    }
    // Step 7: R = ToString(separator).
    let separator_text = if matches!(separator, Value::Undefined) {
        None
    } else {
        Some(vm.to_string(&separator)?)
    };
    // Step 8: if lim = 0, return []. (The check sits before the split loop.)
    if limit == 0 {
        return string_units_to_array(vm, Vec::new());
    }
    let text_units = text.as_utf16();
    let Some(separator_text) = separator_text else {
        // Step 10: separator is undefined => [S].
        return string_units_to_array(vm, vec![Value::String(text)]);
    };
    let separator_units = separator_text.as_utf16();
    if separator_units.is_empty() {
        // Step 11: empty R splits S into single UTF-16 code units. An empty S
        // yields [] (the q < length loop never runs).
        let count = text_units.len().min(limit as usize);
        let mut result: Vec<Value> = Vec::with_capacity(count);
        for &unit in &text_units[..count] {
            result.push(Value::String(JsString::from_code_unit(unit)));
        }
        return string_units_to_array(vm, result);
    }
    // Steps 12-25: left-to-right scan of S for R.
    let mut result: Vec<Value> = Vec::new();
    let mut position = 0usize;
    let mut next_search = 0usize;
    loop {
        let Some(found) = string_find_from(text_units, separator_units, next_search) else {
            break;
        };
        if result.len() >= limit as usize {
            break;
        }
        result.push(span_value(text_units, &(position..found)));
        position = found + separator_units.len();
        next_search = position;
    }
    if result.len() < limit as usize {
        result.push(span_value(text_units, &(position..text_units.len())));
    }
    string_units_to_array(vm, result)
}

/// One matched occurrence plus its capture spans in UTF-16 code units.
/// `named` lists the named groups (`None` when the pattern has no named
/// groups); both the match-result `groups` object and the replacer's final
/// named-captures argument are built from it.
struct MatchSpans {
    matched: std::ops::Range<usize>,
    captures: Vec<Option<std::ops::Range<usize>>>,
    named: Vec<(String, Option<std::ops::Range<usize>>)>,
    empty: bool,
}

impl MatchSpans {
    fn from_info(info: &crate::regexp::MatchInfo) -> Self {
        Self {
            matched: info.range.clone(),
            captures: info.captures.clone(),
            named: info.named_groups.clone(),
            empty: info.named_groups.is_empty(),
        }
    }
}

/// Builds the `groups` object from the named-group spans, or `None` when the
/// pattern has no named groups (§21.2.3.2.2 step 10 returns undefined for
/// `groups` when the pattern has none).
fn named_groups_value(
    vm: &Vm,
    input: &[u16],
    spans: &MatchSpans,
) -> Result<Option<Value>, JsError> {
    if spans.named.is_empty() {
        return Ok(None);
    }
    let groups = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&groups);
    for (name, range) in &spans.named {
        let value = match range {
            Some(range) => span_value(input, range),
            None => Value::Undefined,
        };
        groups
            .borrow_mut()
            .set(PropertyKey::from_str(name), value)?;
    }
    Ok(Some(Value::Object(groups)))
}

/// §21.1.3.18 GetSubstitution( matched, str, position, captures,
/// namedCaptures, replacementTemplate ). `named_captures` is `Some` only when
/// the pattern has named groups; `$<name>` is then resolved against the groups
/// object (a missing name yields `undefined` and therefore the empty string,
/// per step 10).
fn get_substitution(
    vm: &mut Vm,
    input: &[u16],
    spans: &MatchSpans,
    named_captures: Option<&Value>,
    replacement: &JsString,
) -> Result<JsString, JsError> {
    let template = replacement.as_utf16();
    let mut out: Vec<u16> = Vec::with_capacity(template.len());
    let capture_count = spans.captures.len();
    let is_digit = |unit: u16| (u16::from(b'0')..=u16::from(b'9')).contains(&unit);
    let digit_value = |unit: u16| u32::from(unit - u16::from(b'0'));
    let mut cursor = 0usize;
    while cursor < template.len() {
        let unit = template[cursor];
        if unit != u16::from(b'$') || cursor + 1 >= template.len() {
            out.push(unit);
            cursor += 1;
            continue;
        }
        let next = template[cursor + 1];
        if next == u16::from(b'$') {
            out.push(u16::from(b'$'));
            cursor += 2;
        } else if next == u16::from(b'&') {
            out.extend_from_slice(&input[spans.matched.clone()]);
            cursor += 2;
        } else if next == u16::from(b'`') {
            out.extend_from_slice(&input[..spans.matched.start]);
            cursor += 2;
        } else if next == u16::from(b'\'') {
            out.extend_from_slice(&input[spans.matched.end..]);
            cursor += 2;
        } else if is_digit(next) {
            let first = digit_value(next);
            // §21.1.3.18 step 5: prefer the two-digit group reference when a
            // second digit is present and 1 <= nn <= capture_count.
            let second = template.get(cursor + 2).copied().filter(|&u| is_digit(u));
            if let Some(second_unit) = second {
                let two = first * 10 + digit_value(second_unit);
                if two >= 1 && two as usize <= capture_count {
                    if let Some(range) = &spans.captures[two as usize - 1] {
                        out.extend_from_slice(&input[range.clone()]);
                    }
                    cursor += 3;
                    continue;
                }
            }
            // Fall back to the single-digit reference.
            if first >= 1 && first as usize <= capture_count {
                if let Some(range) = &spans.captures[first as usize - 1] {
                    out.extend_from_slice(&input[range.clone()]);
                }
                cursor += 2;
                continue;
            }
            // Neither form matches: `$` is emitted literally (step 14.g).
            out.push(unit);
            cursor += 1;
        } else if next == u16::from(b'<') {
            let Some(named) = named_captures else {
                // §21.1.3.18 step 10: `$<` starts a named reference only when
                // namedCaptures is defined; otherwise `$` is literal.
                out.push(unit);
                cursor += 1;
                continue;
            };
            let Some(close) = template[cursor + 2..]
                .iter()
                .position(|&unit| unit == u16::from(b'>'))
                .map(|offset| cursor + 2 + offset)
            else {
                // Step 8: no closing `>` is a literal `$`.
                out.push(unit);
                cursor += 1;
                continue;
            };
            let name = JsString::from_utf16(&template[cursor + 2..close]);
            let key = PropertyKey::from_string(&name);
            let value = vm.get_property_trap_aware(named, &key)?;
            if !matches!(value, Value::Undefined) {
                let text = vm.to_string(&value)?;
                out.extend_from_slice(text.as_utf16());
            }
            cursor = close + 1;
        } else {
            out.push(unit);
            cursor += 1;
        }
    }
    Ok(JsString::from_utf16(&out))
}

/// One replacement step shared by the RegExp and plain-string replace paths:
/// builds the replacement text (function call or GetSubstitution), copies the
/// untouched span [*next_source_position, position) and the replacement into
/// `output`, and advances the cursor past the match.
#[allow(clippy::too_many_arguments)]
fn emit_replacement(
    vm: &mut Vm,
    input: &[u16],
    spans: &MatchSpans,
    replace_value: &Value,
    functional: bool,
    replace_template: Option<&JsString>,
    output: &mut Vec<u16>,
    next_source_position: &mut usize,
) -> Result<(), JsError> {
    let position = spans.matched.start;
    let named = named_groups_value(vm, input, spans)?;
    let replacement = if functional {
        // §21.2.5.11 step 14.g.ii: replacer(matched, ...captures, position,
        // str, namedCaptures).
        let mut args = Vec::with_capacity(spans.captures.len() + 4);
        args.push(span_value(input, &spans.matched));
        for capture in &spans.captures {
            args.push(match capture {
                Some(range) => span_value(input, range),
                None => Value::Undefined,
            });
        }
        args.push(Value::Number(position as f64));
        args.push(Value::String(JsString::from_utf16(input)));
        if let Some(groups) = &named {
            args.push(groups.clone());
        }
        let result = vm.call_sync(replace_value, Value::Undefined, args)?;
        vm.to_string(&result)?
    } else {
        let template = replace_template.expect("non-callable replacement has a template");
        get_substitution(vm, input, spans, named.as_ref(), template)?
    };
    let replacement_units = replacement.as_utf16();
    let untouched = position.saturating_sub(*next_source_position);
    if output.len() + untouched + replacement_units.len() > ES_STRING_MAX_CODE_UNITS {
        return Err(JsError::range(
            "string length exceeds the supported capacity",
        ));
    }
    output.extend_from_slice(&input[*next_source_position..position]);
    output.extend_from_slice(replacement_units);
    *next_source_position = spans.matched.end;
    Ok(())
}

/// §21.2.5.11 RegExp.prototype[ @@replace ] ( string, replaceValue ) for a real
/// RegExp receiver: a non-global pattern replaces the first match (lastIndex
/// untouched); a global pattern loops through lastIndex via the property model
/// and resets it to 0 when the loop ends.
fn regexp_replace(
    vm: &mut Vm,
    regexp_value: &Value,
    replace_value: &Value,
    text: &JsString,
) -> Result<Value, JsError> {
    let functional = replace_value.is_callable();
    let replace_template = if functional {
        None
    } else {
        Some(vm.to_string(replace_value)?)
    };
    let (object, regexp) = require_regexp_object(Some(regexp_value))?;
    let flags = regexp.flags();
    let global = flags.global;
    let full_unicode = flags.unicode || flags.unicode_sets;
    let input = text.as_utf16();
    let length = input.len();
    let mut output: Vec<u16> = Vec::new();
    let mut next_source_position = 0usize;
    if !global {
        // §21.2.5.11 step 10-11: search from the beginning; lastIndex is not
        // consulted and not written.
        if let Some(info) = regexp.exec_at(input, 0) {
            let spans = MatchSpans::from_info(&info);
            emit_replacement(
                vm,
                input,
                &spans,
                replace_value,
                functional,
                replace_template.as_ref(),
                &mut output,
                &mut next_source_position,
            )?;
        }
    } else {
        // §21.2.5.11 step 12: global loop over lastIndex.
        regexp_write_last_index(&object, 0)?;
        loop {
            let last_index = regexp_read_last_index(vm, &object)?;
            if last_index > length {
                regexp_write_last_index(&object, 0)?;
                break;
            }
            let Some(info) = regexp.exec_at(input, last_index) else {
                regexp_write_last_index(&object, 0)?;
                break;
            };
            let spans = MatchSpans::from_info(&info);
            emit_replacement(
                vm,
                input,
                &spans,
                replace_value,
                functional,
                replace_template.as_ref(),
                &mut output,
                &mut next_source_position,
            )?;
            let next = if spans.matched.is_empty() {
                advance_string_index(input, spans.matched.end, full_unicode)
            } else {
                spans.matched.end
            };
            regexp_write_last_index(&object, next)?;
            if next > length {
                break;
            }
        }
    }
    string_append_bounded(&mut output, &input[next_source_position..])?;
    Ok(Value::String(JsString::from_utf16(&output)))
}

/// §22.1.3.17 String.prototype.replace ( searchValue, replaceValue ) (ES2020).
fn string_prototype_replace(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let search_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let replace_value = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    // Step 3: GetMethod(searchValue, @@replace).
    if !matches!(search_value, Value::Undefined | Value::Null) {
        if let Some(replacer) = get_well_known_method(
            vm,
            &search_value,
            crate::value::JsSymbol::well_known_replace(),
        )? {
            return vm.call_sync(
                &replacer,
                search_value,
                vec![Value::String(text), replace_value],
            );
        }
    }
    // Step 4: isRegExp(searchValue) → RegExpReplace(searchValue, S, replaceValue).
    if is_regexp_value(vm, &search_value)? {
        return regexp_replace(vm, &search_value, &replace_value, &text);
    }
    // Step 5: searchString = ToString(searchValue) precedes step 6/7
    // (IsCallable(replaceValue) / ToString(replaceValue)).
    let search_text = vm.to_string(&search_value)?;
    let functional = replace_value.is_callable();
    let replace_template = if functional {
        None
    } else {
        Some(vm.to_string(&replace_value)?)
    };
    let input = text.as_utf16();
    let search = search_text.as_utf16();
    let Some(index) = string_find_from(input, search, 0) else {
        return Ok(Value::String(text));
    };
    let found_end = index + search.len();
    let spans = MatchSpans {
        matched: index..found_end,
        captures: Vec::new(),
        named: Vec::new(),
        empty: true,
    };
    let mut output = Vec::new();
    let mut next_source_position = 0usize;
    emit_replacement(
        vm,
        input,
        &spans,
        &replace_value,
        functional,
        replace_template.as_ref(),
        &mut output,
        &mut next_source_position,
    )?;
    string_append_bounded(&mut output, &input[found_end..])?;
    Ok(Value::String(JsString::from_utf16(&output)))
}

/// §21.2.5.6 RegExp.prototype[ @@match ] with the global flag: every match's
/// [0] is collected (empty matches advance by AdvanceStringIndex), lastIndex
/// is written through the property model, and a null result resets lastIndex
/// to 0.
fn regexp_match_global(
    vm: &mut Vm,
    regexp_value: &Value,
    regexp: &crate::regexp::RegExp,
    text: &JsString,
) -> Result<Value, JsError> {
    let (object, _) = require_regexp_object(Some(regexp_value))?;
    let full_unicode = regexp_full_unicode(regexp);
    let input = text.as_utf16();
    let length = input.len();
    regexp_write_last_index(&object, 0)?;
    let mut matches: Vec<Value> = Vec::new();
    loop {
        let last_index = regexp_read_last_index(vm, &object)?;
        if last_index > length {
            regexp_write_last_index(&object, 0)?;
            if matches.is_empty() {
                return Ok(Value::Null);
            }
            return string_units_to_array(vm, matches);
        }
        let Some(info) = regexp.exec_at(input, last_index) else {
            regexp_write_last_index(&object, 0)?;
            if matches.is_empty() {
                return Ok(Value::Null);
            }
            return string_units_to_array(vm, matches);
        };
        matches.push(span_value(input, &info.range));
        let next = if info.range.is_empty() {
            advance_string_index(input, info.range.end, full_unicode)
        } else {
            info.range.end
        };
        regexp_write_last_index(&object, next)?;
        if next > length {
            break;
        }
    }
    string_units_to_array(vm, matches)
}

/// §22.1.3.13 String.prototype.match ( regexp ) (ES2020).
fn string_prototype_match(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let regexp = arguments.first().cloned().unwrap_or(Value::Undefined);
    // Step 3: GetMethod(regexp, @@match).
    if !matches!(regexp, Value::Undefined | Value::Null) {
        if let Some(matcher) =
            get_well_known_method(vm, &regexp, crate::value::JsSymbol::well_known_match())?
        {
            return vm.call_sync(&matcher, regexp, vec![Value::String(text)]);
        }
    }
    // Step 4: rx = RegExpCreate(regexp, undefined).
    let constructed = create_regexp(vm, &regexp, None)?;
    let (object, pattern) = require_regexp_object(Some(&constructed))?;
    if !pattern.flags().global {
        // Step 5.a: RegExpExec(rx, S) — non-global never reads lastIndex.
        return regexp_builtin_exec(vm, &object, &pattern, &text);
    }
    regexp_match_global(vm, &constructed, &pattern, &text)
}

/// §22.1.3.18 String.prototype.search ( regexp ) (ES2020).
fn string_prototype_search(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let regexp = arguments.first().cloned().unwrap_or(Value::Undefined);
    // Step 3: GetMethod(regexp, @@search).
    if !matches!(regexp, Value::Undefined | Value::Null) {
        if let Some(searcher) =
            get_well_known_method(vm, &regexp, crate::value::JsSymbol::well_known_search())?
        {
            return vm.call_sync(&searcher, regexp, vec![Value::String(text)]);
        }
    }
    // Step 4: rx = RegExpCreate(regexp, undefined).
    let constructed = create_regexp(vm, &regexp, None)?;
    // §21.2.5.10 RegExp.prototype[@@search]: save lastIndex (when global or
    // sticky), set it to 0, attempt one match from the original starting
    // position, and restore the saved value on every exit path.
    let (object, pattern) = require_regexp_object(Some(&constructed))?;
    let last_index_key = PropertyKey::from_str("lastIndex");
    let previous = if pattern.global_or_sticky() {
        let value = Value::Object(object.clone()).get_property(&last_index_key)?;
        Value::Object(object.clone()).set_property(last_index_key.clone(), Value::Number(0.0))?;
        Some(value)
    } else {
        None
    };
    let matched = pattern.exec_at(text.as_utf16(), 0);
    if let Some(previous) = previous {
        Value::Object(object.clone()).set_property(last_index_key, previous)?;
    }
    Ok(Value::Number(match matched {
        Some(info) => info.range.start as f64,
        None => -1.0,
    }))
}

fn install_string_es2020_methods(string_prototype: &ObjectRef, function_prototype: &ObjectRef) {
    define_builtin(
        string_prototype,
        "toLowerCase",
        builtin_native_with_length(
            function_prototype,
            "toLowerCase",
            0,
            string_prototype_to_lower_case,
        ),
    );
    define_builtin(
        string_prototype,
        "toUpperCase",
        builtin_native_with_length(
            function_prototype,
            "toUpperCase",
            0,
            string_prototype_to_upper_case,
        ),
    );
    define_builtin(
        string_prototype,
        "localeCompare",
        builtin_native_with_length(
            function_prototype,
            "localeCompare",
            1,
            string_prototype_locale_compare,
        ),
    );
    define_builtin(
        string_prototype,
        "toLocaleLowerCase",
        builtin_native_with_length(
            function_prototype,
            "toLocaleLowerCase",
            0,
            string_prototype_to_locale_lower_case,
        ),
    );
    define_builtin(
        string_prototype,
        "toLocaleUpperCase",
        builtin_native_with_length(
            function_prototype,
            "toLocaleUpperCase",
            0,
            string_prototype_to_locale_upper_case,
        ),
    );
    define_builtin(
        string_prototype,
        "toLocaleString",
        builtin_native_with_length(
            function_prototype,
            "toLocaleString",
            0,
            string_prototype_to_locale_string,
        ),
    );
    define_builtin(
        string_prototype,
        "charCodeAt",
        builtin_native_with_length(
            function_prototype,
            "charCodeAt",
            1,
            string_prototype_char_code_at,
        ),
    );
    define_builtin(
        string_prototype,
        "codePointAt",
        builtin_native_with_length(
            function_prototype,
            "codePointAt",
            1,
            string_prototype_code_point_at,
        ),
    );
    define_builtin(
        string_prototype,
        "concat",
        builtin_native_with_length(function_prototype, "concat", 1, string_prototype_concat),
    );
    define_builtin(
        string_prototype,
        "endsWith",
        builtin_native_with_length(
            function_prototype,
            "endsWith",
            1,
            string_prototype_ends_with,
        ),
    );
    define_builtin(
        string_prototype,
        "includes",
        builtin_native_with_length(function_prototype, "includes", 1, string_prototype_includes),
    );
    define_builtin(
        string_prototype,
        "indexOf",
        builtin_native_with_length(function_prototype, "indexOf", 1, string_prototype_index_of),
    );
    define_builtin(
        string_prototype,
        "lastIndexOf",
        builtin_native_with_length(
            function_prototype,
            "lastIndexOf",
            1,
            string_prototype_last_index_of,
        ),
    );
    define_builtin(
        string_prototype,
        "padEnd",
        builtin_native_with_length(function_prototype, "padEnd", 1, string_prototype_pad_end),
    );
    define_builtin(
        string_prototype,
        "padStart",
        builtin_native_with_length(
            function_prototype,
            "padStart",
            1,
            string_prototype_pad_start,
        ),
    );
    define_builtin(
        string_prototype,
        "repeat",
        builtin_native_with_length(function_prototype, "repeat", 1, string_prototype_repeat),
    );
    define_builtin(
        string_prototype,
        "slice",
        builtin_native_with_length(function_prototype, "slice", 2, string_prototype_slice),
    );
    define_builtin(
        string_prototype,
        "startsWith",
        builtin_native_with_length(
            function_prototype,
            "startsWith",
            1,
            string_prototype_starts_with,
        ),
    );
    define_builtin(
        string_prototype,
        "substring",
        builtin_native_with_length(
            function_prototype,
            "substring",
            2,
            string_prototype_substring,
        ),
    );
    define_builtin(
        string_prototype,
        "trim",
        builtin_native_with_length(function_prototype, "trim", 0, string_prototype_trim),
    );
    let trim_start = builtin_native_with_length(
        function_prototype,
        "trimStart",
        0,
        string_prototype_trim_start,
    );
    define_builtin(string_prototype, "trimStart", trim_start.clone());
    define_builtin(string_prototype, "trimLeft", trim_start);
    let trim_end =
        builtin_native_with_length(function_prototype, "trimEnd", 0, string_prototype_trim_end);
    define_builtin(string_prototype, "trimEnd", trim_end.clone());
    define_builtin(string_prototype, "trimRight", trim_end);
    // @trace REQ-BAOJS-030 §22.1.3.23 split, §22.1.3.17 replace, §22.1.3.13
    // match and §22.1.3.18 search (ES2020 String.prototype methods).
    define_builtin(
        string_prototype,
        "split",
        builtin_native_with_length(function_prototype, "split", 2, string_prototype_split),
    );
    define_builtin(
        string_prototype,
        "replace",
        builtin_native_with_length(function_prototype, "replace", 2, string_prototype_replace),
    );
    define_builtin(
        string_prototype,
        "match",
        builtin_native_with_length(function_prototype, "match", 1, string_prototype_match),
    );
    define_builtin(
        string_prototype,
        "search",
        builtin_native_with_length(function_prototype, "search", 1, string_prototype_search),
    );
}

// ---------------------------------------------------------------------------
// Date (ECMA-262 §21.4). The [[DateValue]] internal slot lives in the hidden
// own-property slot installed by object.rs; local-time conversions consult the
// system time zone through jiff.
// ---------------------------------------------------------------------------

const DATE_MAX_MILLISECONDS: f64 = 8.64e15;
const DATE_MS_PER_DAY: f64 = 86_400_000.0;
const DATE_MS_PER_HOUR: f64 = 3_600_000.0;
const DATE_MS_PER_MINUTE: f64 = 60_000.0;
const DATE_MS_PER_SECOND: f64 = 1000.0;

#[derive(Clone, Copy)]
struct DateParts {
    year: i64,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
    millisecond: i32,
    weekday: i32,
}

fn date_object_ref(value: &Value) -> Option<ObjectRef> {
    match value {
        Value::Object(object) => Some(object.clone()),
        Value::WeakObject(weak) => weak.upgrade(),
        _ => None,
    }
}

fn date_time_value(this: Option<&Value>) -> Result<f64, JsError> {
    let Some(value) = this else {
        return Err(JsError::type_error("this is not a Date object"));
    };
    let Some(object) = date_object_ref(value) else {
        return Err(JsError::type_error("this is not a Date object"));
    };
    match crate::object::internal_property(&object, crate::object::DATE_VALUE_KEY) {
        Some(Value::Number(time)) => Ok(time),
        _ => Err(JsError::type_error("this is not a Date object")),
    }
}

fn set_date_time_value(this: Option<&Value>, time: f64) -> Result<Value, JsError> {
    let Some(value) = this else {
        return Err(JsError::type_error("this is not a Date object"));
    };
    let Some(object) = date_object_ref(value) else {
        return Err(JsError::type_error("this is not a Date object"));
    };
    crate::object::set_internal_property(
        &object,
        crate::object::DATE_VALUE_KEY,
        Value::Number(time),
    );
    Ok(Value::Number(time))
}

/// ECMA-262 §21.4.1.31 `TimeClip`: non-finite or out-of-bound values become
/// NaN; finite values truncate toward zero with -0 normalized to +0.
fn date_time_clip(time: f64) -> f64 {
    if !time.is_finite() || time.abs() > DATE_MAX_MILLISECONDS {
        return f64::NAN;
    }
    let clipped = time.trunc();
    if clipped == 0.0 { 0.0 } else { clipped }
}

fn date_civil_from_days(days: i64) -> (i64, i32, i32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year, month as i32, day as i32)
}

fn date_days_from_civil(year: i64, month: i32, day: i32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn date_decompose_milliseconds(milliseconds: f64) -> Option<DateParts> {
    if !milliseconds.is_finite() {
        return None;
    }
    let total = milliseconds.trunc() as i64;
    let days = total.div_euclid(86_400_000);
    let day_milliseconds = total.rem_euclid(86_400_000);
    let (year, month, day) = date_civil_from_days(days);
    let hour = (day_milliseconds / 3_600_000) as i32;
    let minute = ((day_milliseconds % 3_600_000) / 60_000) as i32;
    let second = ((day_milliseconds % 60_000) / 1_000) as i32;
    let millisecond = (day_milliseconds % 1_000) as i32;
    let weekday = (days + 4).rem_euclid(7) as i32;
    Some(DateParts {
        year,
        month,
        day,
        hour,
        minute,
        second,
        millisecond,
        weekday,
    })
}

/// ECMA-262 §21.4.1.2 `MakeDay`: arguments are year, zero-based month, day.
fn date_make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let y = year.trunc();
    let m = month.trunc();
    let dt = date.trunc();
    let total_months = y * 12.0 + m;
    if !total_months.is_finite() {
        return f64::NAN;
    }
    let year_floor = (total_months / 12.0).floor();
    if !year_floor.is_finite() || year_floor.abs() > 1_000_000.0 {
        return f64::NAN;
    }
    let month_index = (total_months - year_floor * 12.0) as i32;
    let first_day = date_days_from_civil(year_floor as i64, month_index + 1, 1);
    first_day as f64 + (dt - 1.0)
}

/// ECMA-262 §21.4.1.3 `MakeTime`.
fn date_make_time(hour: f64, minute: f64, second: f64, millisecond: f64) -> f64 {
    if !hour.is_finite() || !minute.is_finite() || !second.is_finite() || !millisecond.is_finite() {
        return f64::NAN;
    }
    let h = hour.trunc();
    let m = minute.trunc();
    let s = second.trunc();
    let ms = millisecond.trunc();
    let time = h * DATE_MS_PER_HOUR + m * DATE_MS_PER_MINUTE + s * DATE_MS_PER_SECOND + ms;
    if time.is_finite() { time } else { f64::NAN }
}

/// ECMA-262 §21.4.1.1 `MakeDate`.
fn date_make_date(day: f64, time: f64) -> f64 {
    if !day.is_finite() || !time.is_finite() {
        return f64::NAN;
    }
    let result = day * DATE_MS_PER_DAY + time;
    if result.is_finite() { result } else { f64::NAN }
}

/// Offset of the system time zone at a UTC instant, in milliseconds east of
/// UTC. Instants outside jiff's ±9999-year timestamp range clamp to the
/// nearest representable boundary so the zone's rules still supply its
/// standard offset; UTC-observable Date fields use the exact arithmetic.
fn date_local_offset_milliseconds(time_milliseconds: f64) -> f64 {
    if time_milliseconds.is_nan() {
        return f64::NAN;
    }
    let raw = time_milliseconds.trunc() as i64;
    let timestamp = match jiff::Timestamp::from_millisecond(raw) {
        Ok(timestamp) => timestamp,
        Err(_) => {
            if raw < 0 {
                jiff::Timestamp::MIN
            } else {
                jiff::Timestamp::MAX
            }
        }
    };
    let zoned = timestamp.to_zoned(jiff::tz::TimeZone::system());
    zoned.offset().seconds() as f64 * 1000.0
}

fn date_local_time(time_milliseconds: f64) -> f64 {
    if time_milliseconds.is_nan() {
        return f64::NAN;
    }
    time_milliseconds + date_local_offset_milliseconds(time_milliseconds)
}

/// Inverts `LocalTime` for a local wall-clock time value. The first offset
/// guess uses the wall time as a UTC instant; a second pass resolves DST
/// transitions with the ECMA-262 "compatible" rule (gap -> later instant,
/// fold -> earlier instant).
fn date_utc_from_local(local_milliseconds: f64) -> f64 {
    if local_milliseconds.is_nan() {
        return f64::NAN;
    }
    let initial = date_local_offset_milliseconds(local_milliseconds);
    let candidate = local_milliseconds - initial;
    let candidate_offset = date_local_offset_milliseconds(candidate);
    if candidate_offset == initial {
        return candidate;
    }
    let alternate = local_milliseconds - candidate_offset;
    if date_local_offset_milliseconds(alternate) == candidate_offset {
        return alternate;
    }
    candidate
}

fn date_day_index_from_time(time: f64) -> f64 {
    if time.is_nan() {
        f64::NAN
    } else {
        (time / DATE_MS_PER_DAY).floor()
    }
}

fn date_time_within_day(time: f64) -> f64 {
    if time.is_nan() {
        return f64::NAN;
    }
    time - date_day_index_from_time(time) * DATE_MS_PER_DAY
}

fn date_hour_from_time(time: f64) -> f64 {
    let within = date_time_within_day(time);
    if within.is_nan() {
        f64::NAN
    } else {
        (within / DATE_MS_PER_HOUR).floor()
    }
}

fn date_minute_from_time(time: f64) -> f64 {
    let within = date_time_within_day(time);
    if within.is_nan() {
        f64::NAN
    } else {
        ((within % DATE_MS_PER_HOUR) / DATE_MS_PER_MINUTE).floor()
    }
}

fn date_second_from_time(time: f64) -> f64 {
    let within = date_time_within_day(time);
    if within.is_nan() {
        f64::NAN
    } else {
        ((within % DATE_MS_PER_MINUTE) / DATE_MS_PER_SECOND).floor()
    }
}

fn date_millisecond_from_time(time: f64) -> f64 {
    let within = date_time_within_day(time);
    if within.is_nan() {
        f64::NAN
    } else {
        within % DATE_MS_PER_SECOND
    }
}

fn date_parts_from_time(time: f64) -> Option<DateParts> {
    date_decompose_milliseconds(time)
}

fn date_year_from_time(time: f64) -> f64 {
    date_parts_from_time(time).map_or(f64::NAN, |parts| parts.year as f64)
}

fn date_month_from_time(time: f64) -> f64 {
    date_parts_from_time(time).map_or(f64::NAN, |parts| f64::from(parts.month - 1))
}

fn date_utc_date_from_time(time: f64) -> f64 {
    date_parts_from_time(time).map_or(f64::NAN, |parts| f64::from(parts.day))
}

fn date_year_format(year: i64) -> String {
    if year < 0 {
        format!("-{:04}", -year)
    } else {
        format!("{:04}", year)
    }
}

fn date_iso_year_format(year: i64) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{:06}", year)
    }
}

const DATE_WEEKDAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DATE_MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn date_weekday_name(weekday: i32) -> &'static str {
    DATE_WEEKDAY_NAMES
        .get(weekday.rem_euclid(7) as usize)
        .copied()
        .expect("weekday index is within 0..6")
}

fn date_month_name(month: i32) -> &'static str {
    DATE_MONTH_NAMES
        .get((month - 1).rem_euclid(12) as usize)
        .copied()
        .expect("month index is within 1..12")
}

fn date_offset_suffix(offset_milliseconds: f64) -> String {
    let total_minutes = (offset_milliseconds / DATE_MS_PER_MINUTE).round() as i64;
    let sign = if total_minutes < 0 { '-' } else { '+' };
    let absolute = total_minutes.abs();
    let hours = absolute / 60;
    let minutes = absolute % 60;
    let zone_name = system_time_zone_iana_name().unwrap_or_else(|| "UTC".to_owned());
    format!("GMT{sign}{hours:02}{minutes:02} ({zone_name})")
}

fn date_to_date_string_text(time: f64) -> String {
    if time.is_nan() {
        return "Invalid Date".to_owned();
    }
    let local = date_local_time(time);
    let Some(parts) = date_decompose_milliseconds(local) else {
        return "Invalid Date".to_owned();
    };
    format!(
        "{} {} {:02} {}",
        date_weekday_name(parts.weekday),
        date_month_name(parts.month),
        parts.day,
        date_year_format(parts.year)
    )
}

fn date_to_time_string_text(time: f64) -> String {
    if time.is_nan() {
        return "Invalid Date".to_owned();
    }
    let local = date_local_time(time);
    let Some(parts) = date_decompose_milliseconds(local) else {
        return "Invalid Date".to_owned();
    };
    let offset = date_local_offset_milliseconds(time);
    format!(
        "{:02}:{:02}:{:02} {}",
        parts.hour,
        parts.minute,
        parts.second,
        date_offset_suffix(offset)
    )
}

fn date_to_string_text(time: f64) -> String {
    if time.is_nan() {
        return "Invalid Date".to_owned();
    }
    format!(
        "{} {}",
        date_to_date_string_text(time),
        date_to_time_string_text(time)
    )
}

fn date_to_utc_string_text(time: f64) -> String {
    if time.is_nan() {
        return "Invalid Date".to_owned();
    }
    let Some(parts) = date_decompose_milliseconds(time) else {
        return "Invalid Date".to_owned();
    };
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        date_weekday_name(parts.weekday),
        parts.day,
        date_month_name(parts.month),
        date_year_format(parts.year),
        parts.hour,
        parts.minute,
        parts.second
    )
}

fn date_to_iso_string_text(time: f64) -> Option<String> {
    let parts = date_decompose_milliseconds(time)?;
    Some(format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        date_iso_year_format(parts.year),
        parts.month,
        parts.day,
        parts.hour,
        parts.minute,
        parts.second,
        parts.millisecond
    ))
}

fn date_parse_digits(bytes: &[u8], start: usize, count: usize) -> Option<i64> {
    if start + count > bytes.len() {
        return None;
    }
    let mut value = 0i64;
    for index in start..start + count {
        let byte = bytes[index];
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some(value)
}

/// ES2020 §21.4.1.32 Date Time String Format parser.
fn parse_iso_date_text(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let length = bytes.len();
    if length == 0 {
        return None;
    }
    let mut index = 0usize;
    let year = match bytes[0] {
        b'+' | b'-' => {
            let negative = bytes[0] == b'-';
            index = 1;
            let magnitude = date_parse_digits(bytes, index, 6)?;
            index += 6;
            if negative { -magnitude } else { magnitude }
        }
        _ => {
            let year = date_parse_digits(bytes, 0, 4)?;
            index = 4;
            year
        }
    };
    let mut month = 1i64;
    let mut day = 1i64;
    if bytes.get(index) == Some(&b'-') {
        index += 1;
        month = date_parse_digits(bytes, index, 2)?;
        index += 2;
        if !(1..=12).contains(&month) {
            return None;
        }
        if bytes.get(index) == Some(&b'-') {
            index += 1;
            day = date_parse_digits(bytes, index, 2)?;
            index += 2;
            if !(1..=31).contains(&day) {
                return None;
            }
        }
    }
    let mut hour = 0i64;
    let mut minute = 0i64;
    let mut second = 0i64;
    let mut millisecond = 0i64;
    let mut has_time = false;
    let mut offset_minutes: Option<i64> = None;
    if matches!(bytes.get(index), Some(&b'T') | Some(&b't')) {
        has_time = true;
        index += 1;
        hour = date_parse_digits(bytes, index, 2)?;
        index += 2;
        if bytes.get(index) != Some(&b':') {
            return None;
        }
        index += 1;
        minute = date_parse_digits(bytes, index, 2)?;
        index += 2;
        if bytes.get(index) == Some(&b':') {
            index += 1;
            second = date_parse_digits(bytes, index, 2)?;
            index += 2;
            if bytes.get(index) == Some(&b'.') {
                index += 1;
                let mut count = 0usize;
                let mut fraction = 0i64;
                while index < length && bytes[index].is_ascii_digit() {
                    if count < 3 {
                        fraction = fraction * 10 + i64::from(bytes[index] - b'0');
                    }
                    index += 1;
                    count += 1;
                }
                if count == 0 {
                    return None;
                }
                millisecond = match count {
                    1 => fraction * 100,
                    2 => fraction * 10,
                    _ => fraction,
                };
            }
        }
        if !(0..=24).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
            return None;
        }
        if hour == 24 && (minute != 0 || second != 0 || millisecond != 0) {
            return None;
        }
        match bytes.get(index) {
            Some(&b'Z') | Some(&b'z') => {
                offset_minutes = Some(0);
                index += 1;
            }
            Some(&b'+') | Some(&b'-') => {
                let sign = if bytes[index] == b'-' { -1i64 } else { 1i64 };
                index += 1;
                let offset_hour = date_parse_digits(bytes, index, 2)?;
                index += 2;
                if bytes.get(index) == Some(&b':') {
                    index += 1;
                }
                let offset_minute = date_parse_digits(bytes, index, 2)?;
                index += 2;
                if offset_hour > 23 || offset_minute > 59 {
                    return None;
                }
                offset_minutes = Some(sign * (offset_hour * 60 + offset_minute));
            }
            None => {}
            _ => return None,
        }
    } else if matches!(bytes.get(index), Some(&b'Z') | Some(&b'z')) {
        offset_minutes = Some(0);
        index += 1;
    }
    if index != length {
        return None;
    }
    let local = date_make_date(
        date_make_day(year as f64, (month - 1) as f64, day as f64),
        date_make_time(
            hour as f64,
            minute as f64,
            second as f64,
            millisecond as f64,
        ),
    );
    let utc = if let Some(offset) = offset_minutes {
        local - offset as f64 * DATE_MS_PER_MINUTE
    } else if has_time {
        date_utc_from_local(local)
    } else {
        local
    };
    Some(date_time_clip(utc))
}

fn date_parse_month_name(token: &str) -> Option<i64> {
    let cleaned = token.trim_end_matches(',');
    let lower = cleaned.to_ascii_lowercase();
    let prefix = lower.get(..3)?;
    let month = match prefix {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    Some(month)
}

fn date_parse_legacy_integer(token: &str) -> Option<i64> {
    token.trim_end_matches(',').parse::<i64>().ok()
}

fn date_parse_legacy_time(token: &str) -> Option<(i64, i64, i64, i64)> {
    let mut parts = token.split(':');
    let hour = date_parse_legacy_integer(parts.next()?)?;
    let minute = date_parse_legacy_integer(parts.next()?)?;
    let (second, millisecond) = match parts.next() {
        None => (0, 0),
        Some(part) => match part.split_once('.') {
            Some((whole, fraction)) => {
                let second = whole.parse::<i64>().ok()?;
                if fraction.is_empty() || fraction.len() > 3 {
                    return None;
                }
                let digits = fraction.parse::<i64>().ok()?;
                let millisecond = match fraction.len() {
                    1 => digits * 100,
                    2 => digits * 10,
                    _ => digits,
                };
                (second, millisecond)
            }
            None => (part.parse::<i64>().ok()?, 0),
        },
    };
    if parts.next().is_some() {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    Some((hour, minute, second, millisecond))
}

fn date_parse_legacy_offset(offset: &str) -> Option<i64> {
    let (sign, digits) = match offset.as_bytes().first() {
        Some(&b'+') => (1i64, &offset[1..]),
        Some(&b'-') => (-1i64, &offset[1..]),
        _ => return None,
    };
    let (hours, minutes) = if let Some((hours, minutes)) = digits.split_once(':') {
        (hours.parse::<i64>().ok()?, minutes.parse::<i64>().ok()?)
    } else if digits.len() == 4 {
        (
            digits[..2].parse::<i64>().ok()?,
            digits[2..].parse::<i64>().ok()?,
        )
    } else {
        return None;
    };
    if !(0..=23).contains(&hours) || !(0..=59).contains(&minutes) {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

/// Parser for the RFC 2822 / ECMAScript `toString`/`toUTCString` shapes.
fn parse_legacy_date_text(text: &str) -> Option<f64> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() < 4 {
        return None;
    }
    let mut index = 0usize;
    if date_parse_month_name(tokens[0]).is_none() {
        let lower = tokens[0].trim_end_matches(',').to_ascii_lowercase();
        let is_weekday = matches!(
            lower.as_str(),
            "sun" | "mon" | "tue" | "wed" | "thu" | "fri" | "sat"
        );
        if !is_weekday {
            return None;
        }
        index += 1;
    }
    let (month, day, year) = if let Some(month) = date_parse_month_name(tokens.get(index)?) {
        index += 1;
        let day = date_parse_legacy_integer(tokens.get(index)?)?;
        index += 1;
        let year = date_parse_legacy_integer(tokens.get(index)?)?;
        index += 1;
        (month, day, year)
    } else {
        let day = date_parse_legacy_integer(tokens.get(index)?)?;
        index += 1;
        let month = date_parse_month_name(tokens.get(index)?)?;
        index += 1;
        let year = date_parse_legacy_integer(tokens.get(index)?)?;
        index += 1;
        (month, day, year)
    };
    if !(1..=31).contains(&day) {
        return None;
    }
    let (hour, minute, second, millisecond) = date_parse_legacy_time(tokens.get(index)?)?;
    index += 1;
    let mut offset_minutes: Option<i64> = None;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if token.starts_with('(') {
            break;
        }
        if offset_minutes.is_some() {
            continue;
        }
        let upper = token.to_ascii_uppercase();
        if matches!(upper.as_str(), "GMT" | "UTC" | "UT") {
            offset_minutes = Some(0);
        } else if let Some(rest) = upper.strip_prefix("GMT") {
            offset_minutes = Some(date_parse_legacy_offset(rest)?);
        } else if let Some(rest) = upper.strip_prefix("UTC") {
            offset_minutes = Some(date_parse_legacy_offset(rest)?);
        } else {
            offset_minutes = Some(date_parse_legacy_offset(&upper)?);
        }
    }
    let local = date_make_date(
        date_make_day(year as f64, (month - 1) as f64, day as f64),
        date_make_time(
            hour as f64,
            minute as f64,
            second as f64,
            millisecond as f64,
        ),
    );
    let utc = if let Some(offset) = offset_minutes {
        local - offset as f64 * DATE_MS_PER_MINUTE
    } else {
        date_utc_from_local(local)
    };
    Some(date_time_clip(utc))
}

fn parse_date_string(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return f64::NAN;
    }
    if let Some(value) = parse_iso_date_text(text) {
        return value;
    }
    if let Some(value) = parse_iso_date_text(trimmed) {
        return value;
    }
    if let Some(value) = parse_legacy_date_text(trimmed) {
        return value;
    }
    f64::NAN
}

fn current_date_time_milliseconds() -> f64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as f64,
        Err(error) => -(error.duration().as_millis() as f64),
    }
}

#[derive(Clone, Copy)]
enum DateGetterField {
    Year,
    Month,
    Date,
    Day,
    Hours,
    Minutes,
    Seconds,
    Milliseconds,
}

fn date_get_field(
    this: Option<&Value>,
    utc: bool,
    field: DateGetterField,
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    if time.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    let source = if utc { time } else { date_local_time(time) };
    let Some(parts) = date_decompose_milliseconds(source) else {
        return Ok(Value::Number(f64::NAN));
    };
    let value = match field {
        DateGetterField::Year => parts.year as f64,
        DateGetterField::Month => f64::from(parts.month - 1),
        DateGetterField::Date => f64::from(parts.day),
        DateGetterField::Day => f64::from(parts.weekday),
        DateGetterField::Hours => f64::from(parts.hour),
        DateGetterField::Minutes => f64::from(parts.minute),
        DateGetterField::Seconds => f64::from(parts.second),
        DateGetterField::Milliseconds => f64::from(parts.millisecond),
    };
    Ok(Value::Number(value))
}

fn date_prototype_get_time(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Number(date_time_value(this)?))
}

fn date_prototype_value_of(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Ok(Value::Number(date_time_value(this)?))
}

fn date_prototype_get_full_year(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Year)
}

fn date_prototype_get_utc_full_year(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Year)
}

fn date_prototype_get_month(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Month)
}

fn date_prototype_get_utc_month(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Month)
}

fn date_prototype_get_date(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Date)
}

fn date_prototype_get_utc_date(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Date)
}

fn date_prototype_get_day(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Day)
}

fn date_prototype_get_utc_day(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Day)
}

fn date_prototype_get_hours(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Hours)
}

fn date_prototype_get_utc_hours(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Hours)
}

fn date_prototype_get_minutes(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Minutes)
}

fn date_prototype_get_utc_minutes(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Minutes)
}

fn date_prototype_get_seconds(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Seconds)
}

fn date_prototype_get_utc_seconds(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Seconds)
}

fn date_prototype_get_milliseconds(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, false, DateGetterField::Milliseconds)
}

fn date_prototype_get_utc_milliseconds(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    date_get_field(this, true, DateGetterField::Milliseconds)
}

fn date_prototype_get_timezone_offset(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    if time.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    let local = date_local_time(time);
    Ok(Value::Number((time - local) / DATE_MS_PER_MINUTE))
}

fn date_prototype_get_year(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    if time.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    let local = date_local_time(time);
    let Some(parts) = date_decompose_milliseconds(local) else {
        return Ok(Value::Number(f64::NAN));
    };
    Ok(Value::Number(parts.year as f64 - 1900.0))
}

fn date_finish_set(this: Option<&Value>, new_date: f64, local: bool) -> Result<Value, JsError> {
    let result = if local {
        date_time_clip(date_utc_from_local(new_date))
    } else {
        date_time_clip(new_date)
    };
    set_date_time_value(this, result)
}

fn date_prototype_set_time(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let _ = date_time_value(this)?;
    let value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    set_date_time_value(this, date_time_clip(value))
}

fn date_prototype_set_milliseconds(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let milliseconds = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let local = date_local_time(time);
    let time_value = date_make_time(
        date_hour_from_time(local),
        date_minute_from_time(local),
        date_second_from_time(local),
        milliseconds,
    );
    let new_date = date_make_date(date_day_index_from_time(local), time_value);
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_milliseconds(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let milliseconds = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let time_value = date_make_time(
        date_hour_from_time(time),
        date_minute_from_time(time),
        date_second_from_time(time),
        milliseconds,
    );
    let new_date = date_make_date(date_day_index_from_time(time), time_value);
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_seconds(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let seconds = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let local = date_local_time(time);
    let milliseconds = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_millisecond_from_time(local)
    };
    let time_value = date_make_time(
        date_hour_from_time(local),
        date_minute_from_time(local),
        seconds,
        milliseconds,
    );
    let new_date = date_make_date(date_day_index_from_time(local), time_value);
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_seconds(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let seconds = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let milliseconds = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_millisecond_from_time(time)
    };
    let time_value = date_make_time(
        date_hour_from_time(time),
        date_minute_from_time(time),
        seconds,
        milliseconds,
    );
    let new_date = date_make_date(date_day_index_from_time(time), time_value);
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_minutes(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let minutes = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let local = date_local_time(time);
    let seconds = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_second_from_time(local)
    };
    let milliseconds = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        date_millisecond_from_time(local)
    };
    let time_value = date_make_time(date_hour_from_time(local), minutes, seconds, milliseconds);
    let new_date = date_make_date(date_day_index_from_time(local), time_value);
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_minutes(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let minutes = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let seconds = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_second_from_time(time)
    };
    let milliseconds = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        date_millisecond_from_time(time)
    };
    let time_value = date_make_time(date_hour_from_time(time), minutes, seconds, milliseconds);
    let new_date = date_make_date(date_day_index_from_time(time), time_value);
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_hours(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let hours = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let local = date_local_time(time);
    let minutes = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_minute_from_time(local)
    };
    let seconds = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        date_second_from_time(local)
    };
    let milliseconds = if arguments.len() > 3 {
        vm.to_number(&arguments[3])?
    } else {
        date_millisecond_from_time(local)
    };
    let time_value = date_make_time(hours, minutes, seconds, milliseconds);
    let new_date = date_make_date(date_day_index_from_time(local), time_value);
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_hours(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let hours = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let minutes = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_minute_from_time(time)
    };
    let seconds = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        date_second_from_time(time)
    };
    let milliseconds = if arguments.len() > 3 {
        vm.to_number(&arguments[3])?
    } else {
        date_millisecond_from_time(time)
    };
    let time_value = date_make_time(hours, minutes, seconds, milliseconds);
    let new_date = date_make_date(date_day_index_from_time(time), time_value);
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_date(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let date_argument = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let local = date_local_time(time);
    let day = date_make_day(
        date_year_from_time(local),
        date_month_from_time(local),
        date_argument,
    );
    let new_date = date_make_date(day, date_time_within_day(local));
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_date(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let date_argument = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let day = date_make_day(
        date_year_from_time(time),
        date_month_from_time(time),
        date_argument,
    );
    let new_date = date_make_date(day, date_time_within_day(time));
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_month(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let month = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let local = date_local_time(time);
    let date_argument = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_utc_date_from_time(local)
    };
    let day = date_make_day(date_year_from_time(local), month, date_argument);
    let new_date = date_make_date(day, date_time_within_day(local));
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_month(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let month = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let date_argument = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_utc_date_from_time(time)
    };
    let day = date_make_day(date_year_from_time(time), month, date_argument);
    let new_date = date_make_date(day, date_time_within_day(time));
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_full_year(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let year = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let base = if time.is_nan() {
        0.0
    } else {
        date_local_time(time)
    };
    let month = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_month_from_time(base)
    };
    let date_argument = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        date_utc_date_from_time(base)
    };
    let day = date_make_day(year, month, date_argument);
    let new_date = date_make_date(day, date_time_within_day(base));
    date_finish_set(this, new_date, true)
}

fn date_prototype_set_utc_full_year(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let year = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let base = if time.is_nan() { 0.0 } else { time };
    let month = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        date_month_from_time(base)
    };
    let date_argument = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        date_utc_date_from_time(base)
    };
    let day = date_make_day(year, month, date_argument);
    let new_date = date_make_date(day, date_time_within_day(base));
    date_finish_set(this, new_date, false)
}

fn date_prototype_set_year(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let year_value = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    if year_value.is_nan() {
        return set_date_time_value(this, f64::NAN);
    }
    let base = if time.is_nan() {
        0.0
    } else {
        date_local_time(time)
    };
    let integer_year = year_value.trunc();
    let year = if (0.0..=99.0).contains(&integer_year) {
        integer_year + 1900.0
    } else {
        year_value
    };
    let day = date_make_day(
        year,
        date_month_from_time(base),
        date_utc_date_from_time(base),
    );
    let new_date = date_make_date(day, date_time_within_day(base));
    date_finish_set(this, new_date, true)
}

fn date_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    if !vm.is_construct_call() {
        let now = date_time_clip(current_date_time_milliseconds());
        return Ok(Value::String(JsString::from_str(&date_to_string_text(now))));
    }
    let Some(Value::Object(instance)) = this else {
        return Err(JsError::internal(
            "Date constructor called through [[Construct]] without an instance",
        ));
    };
    let time = if arguments.is_empty() {
        date_time_clip(current_date_time_milliseconds())
    } else if arguments.len() == 1 {
        let value = &arguments[0];
        let date_slot = date_object_ref(value).and_then(|object| {
            crate::object::internal_property(&object, crate::object::DATE_VALUE_KEY)
        });
        if let Some(slot) = date_slot {
            match slot {
                Value::Number(number) => date_time_clip(number),
                _ => {
                    return Err(JsError::internal(
                        "Date internal slot is not a numeric time value",
                    ));
                }
            }
        } else {
            let primitive = vm.to_primitive(value, crate::value::PrimitiveHint::Default)?;
            match primitive {
                Value::String(text) => parse_date_string(&text.to_lossy_string()),
                other => date_time_clip(other.to_number()?),
            }
        }
    } else {
        let year = vm.to_number(&arguments[0])?;
        let month = vm.to_number(&arguments[1])?;
        let date = if arguments.len() > 2 {
            vm.to_number(&arguments[2])?
        } else {
            1.0
        };
        let hours = if arguments.len() > 3 {
            vm.to_number(&arguments[3])?
        } else {
            0.0
        };
        let minutes = if arguments.len() > 4 {
            vm.to_number(&arguments[4])?
        } else {
            0.0
        };
        let seconds = if arguments.len() > 5 {
            vm.to_number(&arguments[5])?
        } else {
            0.0
        };
        let milliseconds = if arguments.len() > 6 {
            vm.to_number(&arguments[6])?
        } else {
            0.0
        };
        let adjusted_year = if year.is_finite() {
            let integer = year.trunc();
            if (0.0..=99.0).contains(&integer) {
                integer + 1900.0
            } else {
                year
            }
        } else {
            year
        };
        let day = date_make_day(adjusted_year, month, date);
        let time_value = date_make_time(hours, minutes, seconds, milliseconds);
        date_time_clip(date_utc_from_local(date_make_date(day, time_value)))
    };
    crate::gc::register_object(instance);
    crate::object::set_internal_property(
        instance,
        crate::object::DATE_VALUE_KEY,
        Value::Number(time),
    );
    Ok(Value::Object(instance.clone()))
}

fn date_now(_vm: &mut Vm, _this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    Ok(Value::Number(date_time_clip(
        current_date_time_milliseconds(),
    )))
}

fn date_parse(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let argument = arguments.first().unwrap_or(&Value::Undefined);
    let text = vm.to_string(argument)?;
    Ok(Value::Number(parse_date_string(&text.to_lossy_string())))
}

fn date_utc(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    if arguments.is_empty() {
        return Ok(Value::Number(f64::NAN));
    }
    let year = vm.to_number(&arguments[0])?;
    let month = if arguments.len() > 1 {
        vm.to_number(&arguments[1])?
    } else {
        0.0
    };
    let date = if arguments.len() > 2 {
        vm.to_number(&arguments[2])?
    } else {
        1.0
    };
    let hours = if arguments.len() > 3 {
        vm.to_number(&arguments[3])?
    } else {
        0.0
    };
    let minutes = if arguments.len() > 4 {
        vm.to_number(&arguments[4])?
    } else {
        0.0
    };
    let seconds = if arguments.len() > 5 {
        vm.to_number(&arguments[5])?
    } else {
        0.0
    };
    let milliseconds = if arguments.len() > 6 {
        vm.to_number(&arguments[6])?
    } else {
        0.0
    };
    let adjusted_year = if year.is_finite() {
        let integer = year.trunc();
        if (0.0..=99.0).contains(&integer) {
            integer + 1900.0
        } else {
            year
        }
    } else {
        year
    };
    let day = date_make_day(adjusted_year, month, date);
    let time_value = date_make_time(hours, minutes, seconds, milliseconds);
    Ok(Value::Number(date_time_clip(date_make_date(
        day, time_value,
    ))))
}

fn date_prototype_to_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    Ok(Value::String(JsString::from_str(&date_to_string_text(
        time,
    ))))
}

fn date_prototype_to_date_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    Ok(Value::String(JsString::from_str(
        &date_to_date_string_text(time),
    )))
}

fn date_prototype_to_time_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    Ok(Value::String(JsString::from_str(
        &date_to_time_string_text(time),
    )))
}

fn date_prototype_to_utc_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    Ok(Value::String(JsString::from_str(&date_to_utc_string_text(
        time,
    ))))
}

fn date_prototype_to_iso_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    if time.is_nan() {
        return Err(JsError::range("Invalid time value"));
    }
    let text = date_to_iso_string_text(time).ok_or_else(|| JsError::range("Invalid time value"))?;
    Ok(Value::String(JsString::from_str(&text)))
}

fn date_prototype_to_json(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let this_value = this.cloned().unwrap_or(Value::Undefined);
    let object_value = vm.to_object(&this_value)?;
    let primitive = vm.to_primitive(&object_value, crate::value::PrimitiveHint::Number)?;
    if let Value::Number(number) = &primitive
        && !number.is_finite()
    {
        return Ok(Value::Null);
    }
    let to_iso =
        vm.get_property_trap_aware(&object_value, &PropertyKey::from_str("toISOString"))?;
    if !to_iso.is_callable() {
        return Err(JsError::type_error("toISOString is not a function"));
    }
    vm.call_sync(&to_iso, object_value, Vec::new())
}

fn date_prototype_to_locale_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let text = format_date_locale(
        vm,
        time,
        arguments.first(),
        arguments.get(1),
        DateLocaleStyle::DateTime,
    )?;
    Ok(Value::String(JsString::from_str(&text)))
}

fn date_prototype_to_locale_date_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let text = format_date_locale(
        vm,
        time,
        arguments.first(),
        arguments.get(1),
        DateLocaleStyle::Date,
    )?;
    Ok(Value::String(JsString::from_str(&text)))
}

fn date_prototype_to_locale_time_string(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let time = date_time_value(this)?;
    let text = format_date_locale(
        vm,
        time,
        arguments.first(),
        arguments.get(1),
        DateLocaleStyle::Time,
    )?;
    Ok(Value::String(JsString::from_str(&text)))
}

fn date_prototype_to_primitive(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let this_value = this.cloned().ok_or_else(|| {
        JsError::type_error("Date.prototype[Symbol.toPrimitive] called on non-object")
    })?;
    if this_value.is_primitive() {
        return Err(JsError::type_error(
            "Date.prototype[Symbol.toPrimitive] called on non-object",
        ));
    }
    let hint_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let hint = if matches!(hint_value, Value::Undefined) {
        "default".to_owned()
    } else {
        vm.to_string(&hint_value)?.to_lossy_string()
    };
    let order: [&str; 2] = match hint.as_str() {
        "string" | "default" => ["toString", "valueOf"],
        "number" => ["valueOf", "toString"],
        other => {
            return Err(JsError::type_error(format!(
                "Invalid hint `{other}` for Date.prototype[Symbol.toPrimitive]"
            )));
        }
    };
    for name in order {
        let method = vm.get_property_trap_aware(&this_value, &PropertyKey::from_str(name))?;
        if !method.is_callable() {
            continue;
        }
        let result = vm.call_sync(&method, this_value.clone(), Vec::new())?;
        if result.is_primitive() {
            return Ok(result);
        }
    }
    Err(JsError::type_error(
        "Cannot convert object to primitive value",
    ))
}

fn install_date_builtins(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&prototype);
    define_builtin(
        &prototype,
        "getTime",
        builtin_native_with_length(function_prototype, "getTime", 0, date_prototype_get_time),
    );
    define_builtin(
        &prototype,
        "valueOf",
        builtin_native_with_length(function_prototype, "valueOf", 0, date_prototype_value_of),
    );
    define_builtin(
        &prototype,
        "getFullYear",
        builtin_native_with_length(
            function_prototype,
            "getFullYear",
            0,
            date_prototype_get_full_year,
        ),
    );
    define_builtin(
        &prototype,
        "getUTCFullYear",
        builtin_native_with_length(
            function_prototype,
            "getUTCFullYear",
            0,
            date_prototype_get_utc_full_year,
        ),
    );
    define_builtin(
        &prototype,
        "getMonth",
        builtin_native_with_length(function_prototype, "getMonth", 0, date_prototype_get_month),
    );
    define_builtin(
        &prototype,
        "getUTCMonth",
        builtin_native_with_length(
            function_prototype,
            "getUTCMonth",
            0,
            date_prototype_get_utc_month,
        ),
    );
    define_builtin(
        &prototype,
        "getDate",
        builtin_native_with_length(function_prototype, "getDate", 0, date_prototype_get_date),
    );
    define_builtin(
        &prototype,
        "getUTCDate",
        builtin_native_with_length(
            function_prototype,
            "getUTCDate",
            0,
            date_prototype_get_utc_date,
        ),
    );
    define_builtin(
        &prototype,
        "getDay",
        builtin_native_with_length(function_prototype, "getDay", 0, date_prototype_get_day),
    );
    define_builtin(
        &prototype,
        "getUTCDay",
        builtin_native_with_length(
            function_prototype,
            "getUTCDay",
            0,
            date_prototype_get_utc_day,
        ),
    );
    define_builtin(
        &prototype,
        "getHours",
        builtin_native_with_length(function_prototype, "getHours", 0, date_prototype_get_hours),
    );
    define_builtin(
        &prototype,
        "getUTCHours",
        builtin_native_with_length(
            function_prototype,
            "getUTCHours",
            0,
            date_prototype_get_utc_hours,
        ),
    );
    define_builtin(
        &prototype,
        "getMinutes",
        builtin_native_with_length(
            function_prototype,
            "getMinutes",
            0,
            date_prototype_get_minutes,
        ),
    );
    define_builtin(
        &prototype,
        "getUTCMinutes",
        builtin_native_with_length(
            function_prototype,
            "getUTCMinutes",
            0,
            date_prototype_get_utc_minutes,
        ),
    );
    define_builtin(
        &prototype,
        "getSeconds",
        builtin_native_with_length(
            function_prototype,
            "getSeconds",
            0,
            date_prototype_get_seconds,
        ),
    );
    define_builtin(
        &prototype,
        "getUTCSeconds",
        builtin_native_with_length(
            function_prototype,
            "getUTCSeconds",
            0,
            date_prototype_get_utc_seconds,
        ),
    );
    define_builtin(
        &prototype,
        "getMilliseconds",
        builtin_native_with_length(
            function_prototype,
            "getMilliseconds",
            0,
            date_prototype_get_milliseconds,
        ),
    );
    define_builtin(
        &prototype,
        "getUTCMilliseconds",
        builtin_native_with_length(
            function_prototype,
            "getUTCMilliseconds",
            0,
            date_prototype_get_utc_milliseconds,
        ),
    );
    define_builtin(
        &prototype,
        "getTimezoneOffset",
        builtin_native_with_length(
            function_prototype,
            "getTimezoneOffset",
            0,
            date_prototype_get_timezone_offset,
        ),
    );
    define_builtin(
        &prototype,
        "getYear",
        builtin_native_with_length(function_prototype, "getYear", 0, date_prototype_get_year),
    );
    define_builtin(
        &prototype,
        "setTime",
        builtin_native_with_length(function_prototype, "setTime", 1, date_prototype_set_time),
    );
    define_builtin(
        &prototype,
        "setMilliseconds",
        builtin_native_with_length(
            function_prototype,
            "setMilliseconds",
            1,
            date_prototype_set_milliseconds,
        ),
    );
    define_builtin(
        &prototype,
        "setUTCMilliseconds",
        builtin_native_with_length(
            function_prototype,
            "setUTCMilliseconds",
            1,
            date_prototype_set_utc_milliseconds,
        ),
    );
    define_builtin(
        &prototype,
        "setSeconds",
        builtin_native_with_length(
            function_prototype,
            "setSeconds",
            2,
            date_prototype_set_seconds,
        ),
    );
    define_builtin(
        &prototype,
        "setUTCSeconds",
        builtin_native_with_length(
            function_prototype,
            "setUTCSeconds",
            2,
            date_prototype_set_utc_seconds,
        ),
    );
    define_builtin(
        &prototype,
        "setMinutes",
        builtin_native_with_length(
            function_prototype,
            "setMinutes",
            3,
            date_prototype_set_minutes,
        ),
    );
    define_builtin(
        &prototype,
        "setUTCMinutes",
        builtin_native_with_length(
            function_prototype,
            "setUTCMinutes",
            3,
            date_prototype_set_utc_minutes,
        ),
    );
    define_builtin(
        &prototype,
        "setHours",
        builtin_native_with_length(function_prototype, "setHours", 4, date_prototype_set_hours),
    );
    define_builtin(
        &prototype,
        "setUTCHours",
        builtin_native_with_length(
            function_prototype,
            "setUTCHours",
            4,
            date_prototype_set_utc_hours,
        ),
    );
    define_builtin(
        &prototype,
        "setDate",
        builtin_native_with_length(function_prototype, "setDate", 1, date_prototype_set_date),
    );
    define_builtin(
        &prototype,
        "setUTCDate",
        builtin_native_with_length(
            function_prototype,
            "setUTCDate",
            1,
            date_prototype_set_utc_date,
        ),
    );
    define_builtin(
        &prototype,
        "setMonth",
        builtin_native_with_length(function_prototype, "setMonth", 2, date_prototype_set_month),
    );
    define_builtin(
        &prototype,
        "setUTCMonth",
        builtin_native_with_length(
            function_prototype,
            "setUTCMonth",
            2,
            date_prototype_set_utc_month,
        ),
    );
    define_builtin(
        &prototype,
        "setFullYear",
        builtin_native_with_length(
            function_prototype,
            "setFullYear",
            3,
            date_prototype_set_full_year,
        ),
    );
    define_builtin(
        &prototype,
        "setUTCFullYear",
        builtin_native_with_length(
            function_prototype,
            "setUTCFullYear",
            3,
            date_prototype_set_utc_full_year,
        ),
    );
    define_builtin(
        &prototype,
        "setYear",
        builtin_native_with_length(function_prototype, "setYear", 1, date_prototype_set_year),
    );
    define_builtin(
        &prototype,
        "toString",
        builtin_native_with_length(function_prototype, "toString", 0, date_prototype_to_string),
    );
    define_builtin(
        &prototype,
        "toDateString",
        builtin_native_with_length(
            function_prototype,
            "toDateString",
            0,
            date_prototype_to_date_string,
        ),
    );
    define_builtin(
        &prototype,
        "toTimeString",
        builtin_native_with_length(
            function_prototype,
            "toTimeString",
            0,
            date_prototype_to_time_string,
        ),
    );
    let utc_string = builtin_native_with_length(
        function_prototype,
        "toUTCString",
        0,
        date_prototype_to_utc_string,
    );
    define_builtin(&prototype, "toUTCString", utc_string.clone());
    define_builtin(&prototype, "toGMTString", utc_string);
    define_builtin(
        &prototype,
        "toISOString",
        builtin_native_with_length(
            function_prototype,
            "toISOString",
            0,
            date_prototype_to_iso_string,
        ),
    );
    define_builtin(
        &prototype,
        "toJSON",
        builtin_native_with_length(function_prototype, "toJSON", 1, date_prototype_to_json),
    );
    define_builtin(
        &prototype,
        "toLocaleString",
        builtin_native_with_length(
            function_prototype,
            "toLocaleString",
            0,
            date_prototype_to_locale_string,
        ),
    );
    define_builtin(
        &prototype,
        "toLocaleDateString",
        builtin_native_with_length(
            function_prototype,
            "toLocaleDateString",
            0,
            date_prototype_to_locale_date_string,
        ),
    );
    define_builtin(
        &prototype,
        "toLocaleTimeString",
        builtin_native_with_length(
            function_prototype,
            "toLocaleTimeString",
            0,
            date_prototype_to_locale_time_string,
        ),
    );
    define_with_attributes_keyed(
        &prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_to_primitive()),
        builtin_native_with_length(
            function_prototype,
            "[Symbol.toPrimitive]",
            1,
            date_prototype_to_primitive,
        ),
        PropertyAttributes {
            writable: false,
            enumerable: false,
            configurable: true,
        },
    );
    let constructor = builtin_constructor_function("Date", 7, date_constructor);
    constructor.set_proto(Some(function_prototype.clone()));
    define_builtin(
        &prototype,
        "constructor",
        Value::Function(constructor.clone()),
    );
    constructor.define("prototype", Value::Object(prototype));
    define_function_builtin(
        &constructor,
        "now",
        builtin_native_with_length(function_prototype, "now", 0, date_now),
    );
    define_function_builtin(
        &constructor,
        "parse",
        builtin_native_with_length(function_prototype, "parse", 1, date_parse),
    );
    define_function_builtin(
        &constructor,
        "UTC",
        builtin_native_with_length(function_prototype, "UTC", 7, date_utc),
    );
    define_builtin(global, "Date", Value::Function(constructor));
}

#[cfg(test)]
mod string_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{Error, HostHooks, execute_with_host};

    struct Recording(Rc<RefCell<Vec<String>>>);
    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, Error> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        execute_with_host(source, Box::new(Recording(lines.clone())))?;
        Ok(lines.borrow().clone())
    }

    fn expect(source: &str, expected: &[&str]) {
        match run(source) {
            Ok(lines) => {
                let expected: Vec<String> =
                    expected.iter().map(|line| (*line).to_owned()).collect();
                assert_eq!(lines, expected);
            }
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    #[test]
    fn string_constructor_and_prototype() {
        expect("console.log(String(123));", &["123"]);
        expect("console.log(String());", &[""]);
        expect(
            "var s = new String(\"abc\"); console.log(s.length); console.log(s.toString());",
            &["3", "abc"],
        );
        expect("console.log(\"abc\".charAt(1));", &["b"]);
        expect("console.log(typeof String('x'));", &["string"]);
    }
}

// ---------------------------------------------------------------------------
// ES2020 collections, weak references, Proxy and Reflect.
// @trace REQ-BAOJS-003 @trace REQ-BAOJS-006
//
// Normative sources: ECMA-262 (ES2020) §23.1 Map, §23.2 Set, §23.3 WeakMap,
// §23.4 WeakSet, §9.5 Proxy internal methods, §26.1 Reflect, §26.2 Proxy
// objects; WeakRef per the current living standard §26.1 (an ES2021 feature
// whose normative text is the living standard). Algorithms below cite their
// clause; proxy invariant checks are transcribed from the §9.5 Note blocks.
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-003 the realm-internal prototypes of the Map/Set iterators,
/// installed under keys no source identifier can spell (the same mechanism the
/// generator intrinsics use).
pub(crate) const MAP_ITERATOR_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-map-iterator-prototype";
pub(crate) const SET_ITERATOR_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-set-iterator-prototype";

/// @trace REQ-BAOJS-003 §23.1.1.1 / §23.2.1.1 / §23.3.1.1 / §23.4.1.1
/// installs the four collection constructors, their prototypes and the two
/// iterator intrinsics.
fn install_collection_builtins(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    // %MapIteratorPrototype%: §23.1.5.2 (an ordinary object whose `next` is
    // the shared native; it links to %IteratorPrototype%, which the generator
    // slice installs ahead of the collections).
    let iterator_prototype = resolve_intrinsic(global, ITERATOR_PROTOTYPE_INTERNAL)
        .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
    let map_iterator_prototype = JsObject::new_with_prototype(Some(iterator_prototype.clone()));
    crate::gc::register_object(&map_iterator_prototype);
    define_builtin(
        &map_iterator_prototype,
        "next",
        builtin_native_with_length(function_prototype, "next", 0, map_iterator_next),
    );
    define_builtin_symbol(
        &map_iterator_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(function_prototype, "[Symbol.iterator]", 0, iterator_self),
    );
    define_builtin_to_string_tag(&map_iterator_prototype, "Map Iterator");
    define_with_attributes(
        global,
        MAP_ITERATOR_PROTOTYPE_INTERNAL,
        Value::Object(map_iterator_prototype),
        PropertyAttributes::builtin(),
    );

    let set_iterator_prototype = JsObject::new_with_prototype(Some(iterator_prototype.clone()));
    crate::gc::register_object(&set_iterator_prototype);
    define_builtin(
        &set_iterator_prototype,
        "next",
        builtin_native_with_length(function_prototype, "next", 0, set_iterator_next),
    );
    define_builtin_symbol(
        &set_iterator_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(function_prototype, "[Symbol.iterator]", 0, iterator_self),
    );
    define_builtin_to_string_tag(&set_iterator_prototype, "Set Iterator");
    define_with_attributes(
        global,
        SET_ITERATOR_PROTOTYPE_INTERNAL,
        Value::Object(set_iterator_prototype),
        PropertyAttributes::builtin(),
    );

    // ---------------------------------------------------------------------
    // Map (§23.1)
    // ---------------------------------------------------------------------
    let map_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&map_prototype);
    define_builtin(
        &map_prototype,
        "clear",
        builtin_native_with_length(function_prototype, "clear", 0, map_clear),
    );
    define_builtin(
        &map_prototype,
        "delete",
        builtin_native_with_length(function_prototype, "delete", 1, map_delete),
    );
    let map_entries_fn = builtin_native_with_length(function_prototype, "entries", 0, map_entries);
    define_builtin(&map_prototype, "entries", map_entries_fn.clone());
    define_builtin(
        &map_prototype,
        "forEach",
        builtin_native_with_length(function_prototype, "forEach", 1, map_foreach),
    );
    define_builtin(
        &map_prototype,
        "get",
        builtin_native_with_length(function_prototype, "get", 1, map_get),
    );
    define_builtin(
        &map_prototype,
        "has",
        builtin_native_with_length(function_prototype, "has", 1, map_has),
    );
    define_builtin(
        &map_prototype,
        "keys",
        builtin_native_with_length(function_prototype, "keys", 0, map_keys),
    );
    define_builtin(
        &map_prototype,
        "set",
        builtin_native_with_length(function_prototype, "set", 2, map_set),
    );
    define_builtin(
        &map_prototype,
        "values",
        builtin_native_with_length(function_prototype, "values", 0, map_values),
    );
    // §23.1.3.12: the @@iterator property is the same function object as
    // the initial value of "entries".
    define_builtin_symbol(
        &map_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        map_entries_fn,
    );
    define_builtin_to_string_tag(&map_prototype, "Map");
    let map_constructor = builtin_constructor_function("Map", 0, map_constructor);
    map_constructor.set_proto(Some(function_prototype.clone()));
    map_constructor.define("prototype", Value::Object(map_prototype.clone()));
    define_builtin(
        &map_prototype,
        "constructor",
        Value::Function(map_constructor.clone()),
    );
    define_builtin(global, "Map", Value::Function(map_constructor));

    // ---------------------------------------------------------------------
    // Set (§23.2)
    // ---------------------------------------------------------------------
    let set_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&set_prototype);
    define_builtin(
        &set_prototype,
        "add",
        builtin_native_with_length(function_prototype, "add", 1, set_add),
    );
    define_builtin(
        &set_prototype,
        "clear",
        builtin_native_with_length(function_prototype, "clear", 0, set_clear),
    );
    define_builtin(
        &set_prototype,
        "delete",
        builtin_native_with_length(function_prototype, "delete", 1, set_delete),
    );
    let set_entries_fn = builtin_native_with_length(function_prototype, "entries", 0, set_entries);
    define_builtin(&set_prototype, "entries", set_entries_fn);
    define_builtin(
        &set_prototype,
        "forEach",
        builtin_native_with_length(function_prototype, "forEach", 1, set_foreach),
    );
    define_builtin(
        &set_prototype,
        "has",
        builtin_native_with_length(function_prototype, "has", 1, set_has),
    );
    let set_values_fn = builtin_native_with_length(function_prototype, "values", 0, set_values);
    define_builtin(&set_prototype, "values", set_values_fn.clone());
    // §23.2.3.8: `keys` is the same function object as `values`.
    define_builtin(&set_prototype, "keys", set_values_fn.clone());
    // §23.2.3.10: `@@iterator` is the same function object as `values`.
    define_builtin_symbol(
        &set_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        set_values_fn,
    );
    define_builtin_to_string_tag(&set_prototype, "Set");
    let set_constructor = builtin_constructor_function("Set", 0, set_constructor);
    set_constructor.set_proto(Some(function_prototype.clone()));
    set_constructor.define("prototype", Value::Object(set_prototype.clone()));
    define_builtin(
        &set_prototype,
        "constructor",
        Value::Function(set_constructor.clone()),
    );
    define_builtin(global, "Set", Value::Function(set_constructor));

    // ---------------------------------------------------------------------
    // WeakMap (§23.3), WeakSet (§23.4), WeakRef (living §26.1)
    // ---------------------------------------------------------------------
    let weakmap_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&weakmap_prototype);
    define_builtin(
        &weakmap_prototype,
        "delete",
        builtin_native_with_length(function_prototype, "delete", 1, weakmap_delete),
    );
    define_builtin(
        &weakmap_prototype,
        "get",
        builtin_native_with_length(function_prototype, "get", 1, weakmap_get),
    );
    define_builtin(
        &weakmap_prototype,
        "has",
        builtin_native_with_length(function_prototype, "has", 1, weakmap_has),
    );
    define_builtin(
        &weakmap_prototype,
        "set",
        builtin_native_with_length(function_prototype, "set", 2, weakmap_set),
    );
    define_builtin_to_string_tag(&weakmap_prototype, "WeakMap");
    let weakmap_constructor = builtin_constructor_function("WeakMap", 0, weakmap_constructor);
    weakmap_constructor.set_proto(Some(function_prototype.clone()));
    weakmap_constructor.define("prototype", Value::Object(weakmap_prototype.clone()));
    define_builtin(
        &weakmap_prototype,
        "constructor",
        Value::Function(weakmap_constructor.clone()),
    );
    define_builtin(global, "WeakMap", Value::Function(weakmap_constructor));

    let weakset_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&weakset_prototype);
    define_builtin(
        &weakset_prototype,
        "add",
        builtin_native_with_length(function_prototype, "add", 1, weakset_add),
    );
    define_builtin(
        &weakset_prototype,
        "delete",
        builtin_native_with_length(function_prototype, "delete", 1, weakset_delete),
    );
    define_builtin(
        &weakset_prototype,
        "has",
        builtin_native_with_length(function_prototype, "has", 1, weakset_has),
    );
    define_builtin_to_string_tag(&weakset_prototype, "WeakSet");
    let weakset_constructor = builtin_constructor_function("WeakSet", 0, weakset_constructor);
    weakset_constructor.set_proto(Some(function_prototype.clone()));
    weakset_constructor.define("prototype", Value::Object(weakset_prototype.clone()));
    define_builtin(
        &weakset_prototype,
        "constructor",
        Value::Function(weakset_constructor.clone()),
    );
    define_builtin(global, "WeakSet", Value::Function(weakset_constructor));

    let weakref_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&weakref_prototype);
    define_builtin(
        &weakref_prototype,
        "deref",
        builtin_native_with_length(function_prototype, "deref", 0, weakref_deref),
    );
    define_builtin_to_string_tag(&weakref_prototype, "WeakRef");
    let weakref_constructor = builtin_constructor_function("WeakRef", 1, weakref_constructor);
    weakref_constructor.set_proto(Some(function_prototype.clone()));
    weakref_constructor.define("prototype", Value::Object(weakref_prototype.clone()));
    define_builtin(
        &weakref_prototype,
        "constructor",
        Value::Function(weakref_constructor.clone()),
    );
    define_builtin(global, "WeakRef", Value::Function(weakref_constructor));

    // ---------------------------------------------------------------------
    // Proxy (§26.2, §9.5) and Reflect (§26.1)
    // ---------------------------------------------------------------------
    let proxy_constructor =
        builtin_constructor_function_skipping_prototype_read("Proxy", 2, proxy_constructor);
    proxy_constructor.set_proto(Some(function_prototype.clone()));
    // §26.2.2: Proxy deliberately has no "prototype" property; `revocable` is
    // a static method on the constructor function itself.
    define_function_builtin(
        &proxy_constructor,
        "revocable",
        builtin_native_with_length(function_prototype, "revocable", 2, proxy_revocable),
    );
    define_builtin(global, "Proxy", Value::Function(proxy_constructor));

    let reflect = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&reflect);
    define_builtin(
        &reflect,
        "apply",
        builtin_native_with_length(function_prototype, "apply", 3, reflect_apply),
    );
    define_builtin(
        &reflect,
        "construct",
        builtin_native_with_length(function_prototype, "construct", 2, reflect_construct),
    );
    define_builtin(
        &reflect,
        "defineProperty",
        builtin_native_with_length(
            function_prototype,
            "defineProperty",
            3,
            reflect_define_property,
        ),
    );
    define_builtin(
        &reflect,
        "deleteProperty",
        builtin_native_with_length(
            function_prototype,
            "deleteProperty",
            2,
            reflect_delete_property,
        ),
    );
    define_builtin(
        &reflect,
        "get",
        builtin_native_with_length(function_prototype, "get", 2, reflect_get),
    );
    define_builtin(
        &reflect,
        "getOwnPropertyDescriptor",
        builtin_native_with_length(
            function_prototype,
            "getOwnPropertyDescriptor",
            2,
            reflect_get_own_property_descriptor,
        ),
    );
    define_builtin(
        &reflect,
        "getPrototypeOf",
        builtin_native_with_length(
            function_prototype,
            "getPrototypeOf",
            1,
            reflect_get_prototype_of,
        ),
    );
    define_builtin(
        &reflect,
        "has",
        builtin_native_with_length(function_prototype, "has", 2, reflect_has),
    );
    define_builtin(
        &reflect,
        "isExtensible",
        builtin_native_with_length(function_prototype, "isExtensible", 1, reflect_is_extensible),
    );
    define_builtin(
        &reflect,
        "ownKeys",
        builtin_native_with_length(function_prototype, "ownKeys", 1, reflect_own_keys),
    );
    define_builtin(
        &reflect,
        "preventExtensions",
        builtin_native_with_length(
            function_prototype,
            "preventExtensions",
            1,
            reflect_prevent_extensions,
        ),
    );
    define_builtin(
        &reflect,
        "set",
        builtin_native_with_length(function_prototype, "set", 3, reflect_set),
    );
    define_builtin(
        &reflect,
        "setPrototypeOf",
        builtin_native_with_length(
            function_prototype,
            "setPrototypeOf",
            2,
            reflect_set_prototype_of,
        ),
    );
    define_builtin_to_string_tag(&reflect, "Reflect");
    define_builtin(global, "Reflect", Value::Object(reflect));

    // @trace REQ-BAOJS-002 §20.4 Symbol constructor and well-known symbols.
    // Symbol is callable but not constructible (§20.4.1.1; IsConstructor is
    // false), and exposes the full ES2020 §6.1.5.1 well-known symbol set.
    let symbol_constructor = JsFunction::builtin_method("Symbol", 0.0, symbol_constructor);
    symbol_constructor.set_proto(Some(function_prototype.clone()));
    let symbol_prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&symbol_prototype);
    define_builtin(
        &symbol_prototype,
        "toString",
        builtin_native_with_length(
            &function_prototype,
            "toString",
            0,
            symbol_prototype_to_string,
        ),
    );
    define_builtin(
        &symbol_prototype,
        "valueOf",
        builtin_native_with_length(&function_prototype, "valueOf", 0, symbol_prototype_value_of),
    );
    // §20.4.3.2 Symbol.prototype.description accessor.
    let description_getter = builtin_native_with_length(
        &function_prototype,
        "get description",
        0,
        symbol_prototype_description,
    );
    symbol_prototype.borrow_mut().set_accessor(
        PropertyKey::from_str("description"),
        crate::object::PropertyAccessor {
            get: Some(description_getter),
            set: None,
        },
        PropertyAttributes::builtin_tag(),
    );
    // §20.4.3.5 Symbol.prototype[@@toPrimitive].
    define_with_attributes_keyed(
        &symbol_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_to_primitive()),
        builtin_native_with_length(
            &function_prototype,
            "[Symbol.toPrimitive]",
            1,
            symbol_prototype_to_primitive,
        ),
        PropertyAttributes::builtin_tag(),
    );
    define_builtin_to_string_tag(&symbol_prototype, "Symbol");
    define_builtin(
        &symbol_prototype,
        "constructor",
        Value::Function(symbol_constructor.clone()),
    );
    symbol_constructor.define("prototype", Value::Object(symbol_prototype.clone()));

    // @trace REQ-BAOJS-002 §20.4.2.2 Symbol.for / §20.4.2.4 Symbol.keyFor:
    // a realm-global registry keyed by string. The registry lives under a
    // sentinel key on the realm's global object so that `Symbol.for` results
    // are stable across calls within the same agent.
    define_function_builtin(
        &symbol_constructor,
        "for",
        builtin_native_with_length(&function_prototype, "for", 1, symbol_for),
    );
    define_function_builtin(
        &symbol_constructor,
        "keyFor",
        builtin_native_with_length(&function_prototype, "keyFor", 1, symbol_key_for),
    );

    // @trace REQ-BAOJS-028 §6.1.5.1 / §20.4.2.1 every ES2020 well-known symbol
    // is installed as a non-writable, non-enumerable, non-configurable own
    // property of the Symbol constructor. The fixed identities come from
    // `JsSymbol::well_known_*`, so user code and the VM resolve the same
    // primitives across the whole agent.
    define_function_fixed(
        &symbol_constructor,
        "asyncIterator",
        Value::Symbol(crate::value::JsSymbol::well_known_async_iterator()),
    );
    define_function_fixed(
        &symbol_constructor,
        "hasInstance",
        Value::Symbol(crate::value::JsSymbol::well_known_has_instance()),
    );
    define_function_fixed(
        &symbol_constructor,
        "isConcatSpreadable",
        Value::Symbol(crate::value::JsSymbol::well_known_is_concat_spreadable()),
    );
    define_function_fixed(
        &symbol_constructor,
        "iterator",
        Value::Symbol(crate::value::JsSymbol::well_known_iterator()),
    );
    define_function_fixed(
        &symbol_constructor,
        "match",
        Value::Symbol(crate::value::JsSymbol::well_known_match()),
    );
    define_function_fixed(
        &symbol_constructor,
        "matchAll",
        Value::Symbol(crate::value::JsSymbol::well_known_match_all()),
    );
    define_function_fixed(
        &symbol_constructor,
        "replace",
        Value::Symbol(crate::value::JsSymbol::well_known_replace()),
    );
    define_function_fixed(
        &symbol_constructor,
        "search",
        Value::Symbol(crate::value::JsSymbol::well_known_search()),
    );
    define_function_fixed(
        &symbol_constructor,
        "species",
        Value::Symbol(crate::value::JsSymbol::well_known_species()),
    );
    define_function_fixed(
        &symbol_constructor,
        "split",
        Value::Symbol(crate::value::JsSymbol::well_known_split()),
    );
    define_function_fixed(
        &symbol_constructor,
        "toPrimitive",
        Value::Symbol(crate::value::JsSymbol::well_known_to_primitive()),
    );
    define_function_fixed(
        &symbol_constructor,
        "toStringTag",
        Value::Symbol(crate::value::JsSymbol::well_known_to_string_tag()),
    );
    define_function_fixed(
        &symbol_constructor,
        "unscopables",
        Value::Symbol(crate::value::JsSymbol::well_known_unscopables()),
    );
    define_builtin(global, "Symbol", Value::Function(symbol_constructor));
}

/// @trace REQ-BAOJS-002 §20.4.1.1 Symbol ( [ description ] ). The constructor
/// is callable but never constructible (`new Symbol()` throws a TypeError).
/// A description argument is stringified through the full VM conversion and
/// stored on the fresh symbol; no argument (or `undefined`) leaves it unset.
fn symbol_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    if matches!(this, Some(Value::Object(_))) {
        return Err(JsError::type_error("Symbol is not a constructor"));
    }
    let description = match arguments.first() {
        None | Some(Value::Undefined) => None,
        Some(value) => Some(vm.to_string(value)?),
    };
    Ok(Value::Symbol(crate::value::JsSymbol::new(description)))
}

/// @trace REQ-BAOJS-002 §20.4.2.2 Symbol.for(key): a realm-global registry
/// keyed by the string conversion of `key`; repeated calls return the same
/// symbol, so `Symbol.for("x") === Symbol.for("x")`.
fn symbol_for(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let key = arguments.first().cloned().unwrap_or(Value::Undefined);
    let key_string = vm.to_string(&key)?;
    let global = vm.realm_globals();
    let registry_key = PropertyKey::from_str("\u{0}baojs-symbol-registry");
    if global.borrow().get(&registry_key).is_none() {
        let object = JsObject::new_with_shared_prototype(global.borrow().prototype.clone());
        object.borrow_mut().collection = Some(CollectionSlot::Map(MapObject::default()));
        crate::gc::register_object(&object);
        global
            .borrow_mut()
            .set(registry_key.clone(), Value::Object(object))?;
    }
    let registry_value = global
        .borrow()
        .get(&registry_key)
        .expect("registry just installed");
    let Value::Object(registry_object) = registry_value else {
        return Err(JsError::internal("symbol registry is not an object"));
    };
    let existing = {
        let borrowed = registry_object.borrow();
        let Some(CollectionSlot::Map(map)) = borrowed.collection.as_ref() else {
            return Err(JsError::internal("symbol registry lost its map"));
        };
        map.get(&Value::String(key_string.clone())).cloned()
    };
    if let Some(symbol) = existing {
        return Ok(symbol);
    }
    let new_symbol = Value::Symbol(crate::value::JsSymbol::new(Some(key_string.clone())));
    let mut registry = registry_object.borrow_mut();
    if let Some(CollectionSlot::Map(map)) = registry.collection.as_mut() {
        map.set(&Value::String(key_string), new_symbol.clone());
    }
    Ok(new_symbol)
}

/// @trace REQ-BAOJS-002 §20.4.2.4 Symbol.keyFor(sym): returns the registry
/// key for a symbol created by `Symbol.for`, otherwise `undefined`.
fn symbol_key_for(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Symbol(symbol)) = arguments.first() else {
        return Err(JsError::type_error(
            "Symbol.keyFor requires a Symbol argument",
        ));
    };
    let global = vm.realm_globals();
    let registry_key = PropertyKey::from_str("\u{0}baojs-symbol-registry");
    let Some(registry_value) = global.borrow().get(&registry_key) else {
        return Ok(Value::Undefined);
    };
    let Value::Object(registry_object) = registry_value else {
        return Ok(Value::Undefined);
    };
    let borrowed = registry_object.borrow();
    let Some(CollectionSlot::Map(map)) = borrowed.collection.as_ref() else {
        return Ok(Value::Undefined);
    };
    for entry in map.entries.iter().flatten() {
        if let (Value::String(key), Value::Symbol(candidate)) = entry
            && candidate.identity() == symbol.identity()
        {
            return Ok(Value::String(key.clone()));
        }
    }
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-002 §20.4.3.3 Symbol.prototype.toString: the readable
/// `Symbol(description)` form. A non-Symbol receiver is the specified TypeError.
pub(crate) fn symbol_prototype_to_string(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let symbol = symbol_this_value(this)?;
    let text = match symbol.description() {
        Some(description) => format!("Symbol({})", description.to_lossy_string()),
        None => "Symbol()".to_owned(),
    };
    Ok(Value::String(JsString::from_str(&text)))
}

/// @trace REQ-BAOJS-002 §20.4.3.4 Symbol.prototype.valueOf: returns the
/// receiver Symbol primitive unchanged.
pub(crate) fn symbol_prototype_value_of(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let symbol = symbol_this_value(this)?;
    Ok(Value::Symbol(symbol))
}

/// @trace REQ-BAOJS-028 §20.4.3.2 Symbol.prototype.description getter: the
/// receiver Symbol's description, or `undefined` when it has none. A receiver
/// that is not a Symbol (including the ordinary `Symbol.prototype` object,
/// which has no [[SymbolData]] slot) is the specified `thisSymbolValue`
/// TypeError.
fn symbol_prototype_description(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let symbol = symbol_this_value(this)?;
    Ok(symbol
        .description()
        .map_or(Value::Undefined, |text| Value::String(text.clone())))
}

/// @trace REQ-BAOJS-028 §20.4.3.5 Symbol.prototype[@@toPrimitive]: returns the
/// receiver Symbol primitive unchanged.
pub(crate) fn symbol_prototype_to_primitive(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let symbol = symbol_this_value(this)?;
    Ok(Value::Symbol(symbol))
}

/// @trace REQ-BAOJS-038 internal own-property key holding the actual iterated
/// value when the ToObject receiver is a callable (`Value::Function` has no
/// `ObjectRef` allocation). The property starts with U+0000 so reflection
/// never sees it, and `JsObject::trace` traces it with the ordinary property
/// table (the callable stays alive while the iterator is reachable).
const ARRAY_ITERATED_VALUE_KEY: &str = "\u{0}baojs-array-iterator-target";

/// @trace REQ-BAOJS-038 §22.1.5.2.1 Array.prototype[@@iterator] and
/// `Array.prototype.values` are the same function object (both create a
/// `Values` iterator), so @@iterator is installed with the `values` function.
/// §23.1.3.29 step 1: ToObject(this value) — every non-nullish receiver is
/// accepted (functions and boxed primitives included), and null/undefined
/// raises the specified TypeError.
fn create_array_iterator(
    vm: &mut Vm,
    receiver: Option<&Value>,
    kind: IterationKind,
    method: &str,
) -> Result<Value, JsError> {
    let target = array_to_object(vm, receiver, method)?;
    let prototype = vm.realm_array_iterator_prototype();
    let iterator = JsObject::new_with_prototype(Some(prototype));
    let object_target = match target.as_object() {
        Some(object) => object,
        None => {
            // A callable receiver is a Value::Function (no ObjectRef): keep
            // the callable in the iterator's own internal property, traced by
            // JsObject::trace, and satisfy the ObjectRef [[IteratedObject]]
            // slot with a rooted placeholder.
            define_with_attributes(
                &iterator,
                ARRAY_ITERATED_VALUE_KEY,
                target,
                PropertyAttributes::fixed_builtin(),
            );
            vm.realm_object_prototype()
        }
    };
    iterator.borrow_mut().collection = Some(CollectionSlot::ArrayIterator(ArrayIteratorObject {
        target: object_target,
        next_index: 0,
        kind,
    }));
    crate::gc::register_object(&iterator);
    Ok(Value::Object(iterator))
}

fn array_prototype_values(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    create_array_iterator(vm, this, IterationKind::Values, "values")
}

fn array_prototype_keys(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    create_array_iterator(vm, this, IterationKind::Keys, "keys")
}

fn array_prototype_entries(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    create_array_iterator(vm, this, IterationKind::KeyAndValue, "entries")
}

/// @trace REQ-BAOJS-014 the callback argument of an Array.prototype iteration
/// method must be callable (§23.1.3 step 3).
fn array_method_callback(arguments: &[Value], method: &str) -> Result<Value, JsError> {
    let callback = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !callback.is_callable() {
        return Err(JsError::type_error(format!(
            "Array.prototype.{method} callback is not a function"
        )));
    }
    Ok(callback)
}

/// @trace REQ-BAOJS-003 §23.1.3.18 Array.prototype.push: each argument is
/// written at the next index through the trap-aware Set pipeline, then
/// `length` is updated to the final count and returned.
fn array_prototype_push(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "push")?;
    let length = array_object_length(vm, &target)?;
    let argument_count = arguments.len();
    if argument_count > 9_007_199_254_740_991usize.saturating_sub(length) {
        return Err(JsError::type_error(
            "Array.prototype.push exceeds the maximum array length",
        ));
    }
    let new_length = length + argument_count;
    for (offset, argument) in arguments.iter().enumerate() {
        let key = array_index_key((length + offset) as u64);
        if !set_property_trap_aware(vm, &target, &key, argument.clone(), &target)? {
            return Err(JsError::type_error(
                "Array.prototype.push cannot set an element",
            ));
        }
    }
    array_set_length(vm, &target, new_length, "push")?;
    Ok(Value::Number(new_length as f64))
}

/// @trace REQ-BAOJS-003 §23.1.3.17 Array.prototype.join: holes, `undefined`
/// and `null` elements become the empty string; every other element is
/// stringified through the VM and concatenated with the separator.
fn array_prototype_join(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "join")?;
    let length = array_object_length(vm, &target)?;
    let separator = match arguments.first() {
        None | Some(Value::Undefined) => JsString::from_str(","),
        Some(separator) => vm.to_string(separator)?,
    };
    let mut joined = JsString::from_str("");
    for index in 0..length {
        if index > 0 {
            joined = joined.concat(&separator);
        }
        let key = array_index_key(index as u64);
        let element = vm.get_property_trap_aware(&target, &key)?;
        let text = match element {
            Value::Undefined | Value::Null => JsString::from_str(""),
            other => vm.to_string(&other)?,
        };
        joined = joined.concat(&text);
    }
    Ok(Value::String(joined))
}

/// @trace REQ-BAOJS-014 §23.1.3.30 Array.prototype.toString: step 2
/// Get(O, "join"); when it is callable, Call(join, O) unconditionally — for
/// arrays and generic receivers alike (a user-installed `join` wins, and a
/// non-callable `join` falls through to Object.prototype.toString). An array
/// with no callable `join` also answers through Object.prototype.toString.
fn array_prototype_to_string(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "toString")?;
    let join = vm.get_property_trap_aware(&target, &PropertyKey::from_str("join"))?;
    if join.is_callable() {
        return vm.call_sync(&join, target, Vec::new());
    }
    object_to_string(vm, Some(&target), &[])
}

/// @trace REQ-BAOJS-014 §23.1.3.12 Array.prototype.forEach: step 7.b.i
/// performs HasProperty(k, O) before visiting, so holes are skipped.
fn array_prototype_for_each(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "forEach")?;
    let len = array_object_length(vm, &target)?;
    let callback = array_method_callback(arguments, "forEach")?;
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let mut index = 0usize;
    while index < len {
        let key = array_index_key(index as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            vm.call_sync(
                &callback,
                this_arg.clone(),
                vec![value, Value::Number(index as f64), target.clone()],
            )?;
        }
        index += 1;
    }
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-014 §23.1.3.16 Array.prototype.map: holes are skipped and
/// preserved in the result array (result indices mirror only the visited,
/// HasProperty-true slots).
fn array_prototype_map(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "map")?;
    let len = array_object_length(vm, &target)?;
    let callback = array_method_callback(arguments, "map")?;
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let len_u32 =
        u32::try_from(len).map_err(|_| JsError::range("array length exceeds P1 capacity"))?;
    let result = JsObject::try_new_array(len_u32)?;
    JsObject::assign_prototype(
        &result,
        Some(PrototypeValue::Object(vm.realm_array_prototype())),
    );
    crate::gc::register_object(&result);
    let mut index = 0usize;
    while index < len {
        let key = array_index_key(index as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            let mapped = vm.call_sync(
                &callback,
                this_arg.clone(),
                vec![value, Value::Number(index as f64), target.clone()],
            )?;
            result.borrow_mut().set(key, mapped)?;
        }
        index += 1;
    }
    Ok(Value::Object(result))
}

/// @trace REQ-BAOJS-014 §23.1.3.10 Array.prototype.filter: holes are skipped
/// (HasProperty gate) and the selected values are compacted densely into the
/// result array.
fn array_prototype_filter(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = array_to_object(vm, this, "filter")?;
    let len = array_object_length(vm, &target)?;
    let callback = array_method_callback(arguments, "filter")?;
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let result = JsObject::try_new_array(0)?;
    JsObject::assign_prototype(
        &result,
        Some(PrototypeValue::Object(vm.realm_array_prototype())),
    );
    crate::gc::register_object(&result);
    let mut to = 0usize;
    let mut index = 0usize;
    while index < len {
        let key = array_index_key(index as u64);
        if has_property_trap_aware(vm, &target, &key)? {
            let value = vm.get_property_trap_aware(&target, &key)?;
            let selected = vm.call_sync(
                &callback,
                this_arg.clone(),
                vec![value.clone(), Value::Number(index as f64), target.clone()],
            )?;
            if selected.to_boolean() {
                result.borrow_mut().set(array_index_key(to as u64), value)?;
                to += 1;
            }
        }
        index += 1;
    }
    Ok(Value::Object(result))
}

/// @trace REQ-BAOJS-038 §22.1.5.2.1 %ArrayIteratorPrototype%.next.
/// The stored `IterationKind` selects the yielded value: Keys yields the
/// index, Values yields the element, KeyAndValue yields a two-element
/// [index, value] array (the form used by `entries()`).
/// Step order (§22.1.5.2.1): LengthOfArrayLike is read, `index >= len` latches
/// the iterator at the terminal index 2^53-1 and returns done, and the index
/// advances (step 10) BEFORE the element Get (step 13), so a throwing getter
/// leaves the iterator advanced exactly as the specification prescribes.
fn array_iterator_next(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    // §22.1.5.1 [[ArrayIteratorNextIndex]] terminal value (2^53-1): once the
    // iterator reaches done, a later length growth never revives it.
    const EXHAUSTED_INDEX: u64 = 9_007_199_254_740_991;
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Array Iterator next called on incompatible receiver",
        ));
    };
    let Some(CollectionSlot::ArrayIterator(iterator)) = object.borrow().collection.clone() else {
        return Err(JsError::type_error(
            "Array Iterator next called on incompatible receiver",
        ));
    };
    let index = iterator.next_index;
    if index >= EXHAUSTED_INDEX {
        // Step 5 once the terminal latch is installed: no receiver read at all.
        return make_iter_result(vm, Value::Undefined, true);
    }
    // Object receivers iterate the ObjectRef target directly; a callable
    // receiver carries its Value in the iterator's internal property.
    let target = crate::object::internal_property(&object, ARRAY_ITERATED_VALUE_KEY)
        .unwrap_or_else(|| Value::Object(iterator.target.clone()));
    let length_value = vm.get_property_trap_aware(&target, &PropertyKey::from_str("length"))?;
    let length = vm.to_length(&length_value)?;
    if index >= length {
        // §22.1.5.2.1 step 8.a: done latches the terminal index permanently.
        if let Some(CollectionSlot::ArrayIterator(stored)) = object.borrow_mut().collection.as_mut()
        {
            stored.next_index = EXHAUSTED_INDEX;
        }
        return make_iter_result(vm, Value::Undefined, true);
    }
    // §22.1.5.2.1 step 9: advance before the kind/element Get work.
    if let Some(CollectionSlot::ArrayIterator(stored)) = object.borrow_mut().collection.as_mut() {
        stored.next_index = index + 1;
    }
    let result_value = match iterator.kind {
        IterationKind::Keys => Value::Number(index as f64),
        IterationKind::Values => vm.get_property_trap_aware(&target, &array_index_key(index))?,
        IterationKind::KeyAndValue => {
            let value = vm.get_property_trap_aware(&target, &array_index_key(index))?;
            array_from_elements(
                vec![Value::Number(index as f64), value],
                &vm.realm_array_prototype(),
            )?
        }
    };
    make_iter_result(vm, result_value, false)
}

/// @trace REQ-BAOJS-002 §21.1.5.3.1 String.prototype[@@iterator]: a fresh
/// String Iterator over the receiver's code units.
pub(crate) fn string_prototype_iterator(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let text = string_this_to_string(vm, this)?;
    let prototype = vm.realm_string_iterator_prototype();
    let iterator = JsObject::new_with_prototype(Some(prototype));
    iterator.borrow_mut().collection = Some(CollectionSlot::StringIterator(StringIteratorObject {
        units: text,
        next_index: 0,
    }));
    crate::gc::register_object(&iterator);
    Ok(Value::Object(iterator))
}

/// @trace REQ-BAOJS-002 §21.1.5.2.1 %StringIteratorPrototype%.next: one code
/// point per step (a surrogate pair is produced together).
fn string_iterator_next(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "String Iterator next called on incompatible receiver",
        ));
    };
    let Some(CollectionSlot::StringIterator(iterator)) = object.borrow().collection.clone() else {
        return Err(JsError::type_error(
            "String Iterator next called on incompatible receiver",
        ));
    };
    let units = iterator.units.as_utf16();
    let index = iterator.next_index;
    if index >= units.len() {
        return make_iter_result(vm, Value::Undefined, true);
    }
    let first = units[index];
    let is_pair = (0xd800..=0xdbff).contains(&first)
        && units
            .get(index + 1)
            .is_some_and(|second| (0xdc00..=0xdfff).contains(second));
    let (value, step) = if is_pair {
        (
            Value::String(JsString::from_utf16(&units[index..index + 2])),
            2,
        )
    } else {
        (Value::String(JsString::from_code_unit(first)), 1)
    };
    if let Some(CollectionSlot::StringIterator(stored)) = object.borrow_mut().collection.as_mut() {
        stored.next_index = index + step;
    }
    make_iter_result(vm, value, false)
}

/// @trace REQ-BAOJS-003 iterator `[Symbol.iterator]` (§23.1.5.2.2 /
/// §23.2.5.2.2): returns the receiver.
fn iterator_self(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    this.cloned()
        .ok_or_else(|| JsError::type_error("iterator reached without a receiver"))
}

/// @trace REQ-BAOJS-003 §7.4.9 CreateIterResultObject.
fn make_iter_result(vm: &mut Vm, value: Value, done: bool) -> Result<Value, JsError> {
    let object = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(PropertyKey::from_str("value"), value)?;
        borrowed.set(PropertyKey::from_str("done"), Value::Boolean(done))?;
    }
    Ok(Value::Object(object))
}

/// @trace REQ-BAOJS-003 RequireInternalSlot for the Map prototype methods.
fn require_map(this: Option<&Value>) -> Result<(ObjectRef, MapObject), JsError> {
    if let Some(Value::Object(object)) = this
        && let Some(CollectionSlot::Map(map)) = object.borrow().collection.clone()
    {
        return Ok((object.clone(), map));
    }
    Err(JsError::type_error(
        "Method Map.prototype called on incompatible receiver",
    ))
}

/// @trace REQ-BAOJS-003 the engine's iteration surface for constructor
/// arguments (arrays, `arguments`, strings and collection instances — the same
/// shapes the VM's `IterValues` consumes). A user-defined @@iterator is not
/// part of the engine's iteration model; anything else is the specified
/// TypeError.
fn collection_source_values(vm: &mut Vm, value: &Value) -> Result<Vec<Value>, JsError> {
    // @trace REQ-BAOJS-003 §23.1.1.2 step 3 / §23.2.1.2 / §23.4.1.1: the
    // constructor consumes the iterator protocol, not an engine-internal
    // enumeration. A user-supplied `Symbol.iterator` is honoured first.
    let iterator_key = PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator());
    match value {
        Value::Object(object) => {
            let has_custom_iterator = {
                let borrowed = object.borrow();
                borrowed.attributes.contains_key(&iterator_key)
                    || borrowed.properties.contains_key(&iterator_key)
            };
            let is_intrinsic = {
                let borrowed = object.borrow();
                matches!(
                    borrowed.kind,
                    ObjectKind::Array(_) | ObjectKind::Arguments { .. }
                ) || matches!(
                    borrowed.collection,
                    Some(CollectionSlot::Map(_))
                        | Some(CollectionSlot::Set(_))
                        | Some(CollectionSlot::MapIterator(_))
                        | Some(CollectionSlot::SetIterator(_))
                        | Some(CollectionSlot::ArrayIterator(_))
                        | Some(CollectionSlot::StringIterator(_))
                )
            };
            if has_custom_iterator && !is_intrinsic {
                return consume_iterable(vm, value);
            }
            let kind = object.borrow().kind.clone();
            match kind {
                ObjectKind::Array(elements) => {
                    return Ok(elements
                        .into_iter()
                        .map(|element| element.unwrap_or(Value::Undefined))
                        .collect());
                }
                ObjectKind::Arguments { values, .. } => return Ok(values),
                _ => {}
            }
            let slot = object.borrow().collection.clone();
            match slot {
                Some(CollectionSlot::Map(map)) => {
                    let prototype = vm.realm_array_prototype();
                    let mut entries = Vec::new();
                    for (key, item) in map.entries.iter().flatten() {
                        let pair =
                            array_from_elements(vec![key.clone(), item.clone()], &prototype)?;
                        entries.push(pair);
                    }
                    Ok(entries)
                }
                Some(CollectionSlot::Set(set)) => {
                    Ok(set.entries.iter().flatten().cloned().collect())
                }
                _ => consume_iterable(vm, value),
            }
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            collection_source_values(vm, &Value::Object(object))
        }
        Value::String(text) => Ok(text
            .as_utf16()
            .iter()
            .map(|unit| Value::String(JsString::from_code_unit(*unit)))
            .collect()),
        _ => Err(JsError::type_error("value is not iterable")),
    }
}

/// @trace REQ-BAOJS-003 §7.4.2 GetIterator + IteratorStep loop: the
/// iteration protocol consumption the collection constructors use for a
/// user-defined iterable.
fn consume_iterable(vm: &mut Vm, source: &Value) -> Result<Vec<Value>, JsError> {
    let iterator_key = PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator());
    let method = vm.get_property_trap_aware(source, &iterator_key)?;
    if !method.is_callable() {
        return Err(JsError::type_error(format!(
            "{} is not iterable",
            source.type_of()
        )));
    }
    let iterator = vm.call_sync(&method, source.clone(), Vec::new())?;
    let mut values = Vec::new();
    loop {
        let next = vm.get_property_trap_aware(&iterator, &PropertyKey::from_str("next"))?;
        if !next.is_callable() {
            return Err(JsError::type_error("iterator.next is not callable"));
        }
        let result = vm.call_sync(&next, iterator.clone(), Vec::new())?;
        let done = vm
            .get_property_trap_aware(&result, &PropertyKey::from_str("done"))?
            .to_boolean();
        if done {
            return Ok(values);
        }
        values.push(vm.get_property_trap_aware(&result, &PropertyKey::from_str("value"))?);
    }
}

/// @trace REQ-BAOJS-003 §23.1.1.2 AddEntriesFromIterable: every entry must be
/// an object whose "0"/"1" properties supply the key and value; the adder is
/// invoked with `target` as the receiver.
fn add_entries_from_iterable(
    vm: &mut Vm,
    target: &ObjectRef,
    iterable: &Value,
    adder: &Value,
) -> Result<Value, JsError> {
    if !adder.is_callable() {
        return Err(JsError::type_error("adder is not callable"));
    }
    for entry in collection_source_values(vm, iterable)? {
        if entry.is_primitive() {
            return Err(JsError::type_error("Iterator value is not an entry object"));
        }
        let pair = entry.clone();
        let key = vm.get_property_trap_aware(&pair, &PropertyKey::from_str("0"))?;
        let value = vm.get_property_trap_aware(&pair, &PropertyKey::from_str("1"))?;
        vm.call_sync(adder, Value::Object(target.clone()), vec![key, value])?;
    }
    Ok(Value::Object(target.clone()))
}

/// @trace REQ-BAOJS-003 §23.1.1.1 Map ( [ iterable ] ).
fn map_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(instance)) = this else {
        return Err(JsError::type_error("Constructor Map requires 'new'"));
    };
    let instance = instance.clone();
    instance.borrow_mut().collection = Some(CollectionSlot::Map(MapObject::default()));
    crate::gc::register_object(&instance);
    let iterable = arguments.first().cloned().unwrap_or(Value::Undefined);
    if iterable.is_nullish() {
        return Ok(Value::Object(instance));
    }
    let adder = Value::Object(instance.clone()).get_property(&PropertyKey::from_str("set"))?;
    add_entries_from_iterable(vm, &instance, &iterable, &adder)
}

/// @trace REQ-BAOJS-003 §23.1.3.9 Map.prototype.set.
fn map_set(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut map) = require_map(this)?;
    let key = arguments.first().cloned().unwrap_or(Value::Undefined);
    let value = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    crate::gc::note_value(&key);
    crate::gc::note_value(&value);
    map.set(&key, value);
    object.borrow_mut().collection = Some(CollectionSlot::Map(map));
    Ok(Value::Object(object))
}

/// @trace REQ-BAOJS-003 §23.1.3.6 Map.prototype.get.
fn map_get(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (_object, map) = require_map(this)?;
    let key = arguments.first().cloned().unwrap_or(Value::Undefined);
    Ok(map.get(&key).cloned().unwrap_or(Value::Undefined))
}

/// @trace REQ-BAOJS-003 §23.1.3.7 Map.prototype.has.
fn map_has(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (_object, map) = require_map(this)?;
    let key = arguments.first().cloned().unwrap_or(Value::Undefined);
    Ok(Value::Boolean(map.has(&key)))
}

/// @trace REQ-BAOJS-003 §23.1.3.3 Map.prototype.delete.
fn map_delete(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut map) = require_map(this)?;
    let key = arguments.first().cloned().unwrap_or(Value::Undefined);
    let deleted = map.delete(&key);
    object.borrow_mut().collection = Some(CollectionSlot::Map(map));
    Ok(Value::Boolean(deleted))
}

/// @trace REQ-BAOJS-003 §23.1.3.1 Map.prototype.clear.
fn map_clear(_vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut map) = require_map(this)?;
    map.clear();
    object.borrow_mut().collection = Some(CollectionSlot::Map(map));
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-003 §23.1.3.5 Map.prototype.forEach. The entry list is
/// re-read every step, so entries added during the walk are visited and
/// entries cleared before their turn are skipped (the §23.1.3.5 Note).
fn map_foreach(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _map) = require_map(this)?;
    let callback = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !callback.is_callable() {
        return Err(JsError::type_error(
            "Map.prototype.forEach callback is not callable",
        ));
    }
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let mut index = 0usize;
    loop {
        let entry = {
            let borrowed = object.borrow();
            match &borrowed.collection {
                Some(CollectionSlot::Map(map)) => map.entries.get(index).cloned(),
                _ => None,
            }
        };
        let Some(entry) = entry else { break };
        index += 1;
        if let Some((key, value)) = entry {
            vm.call_sync(
                &callback,
                this_arg.clone(),
                vec![value, key, Value::Object(object.clone())],
            )?;
        }
    }
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-003 §23.1.5.1 CreateMapIterator.
fn create_map_iterator(
    vm: &mut Vm,
    map: &ObjectRef,
    kind: IterationKind,
) -> Result<Value, JsError> {
    let prototype = resolve_intrinsic(&vm.realm_globals(), MAP_ITERATOR_PROTOTYPE_INTERNAL)?;
    let iterator = JsObject::new_with_collection(
        Some(prototype),
        CollectionSlot::MapIterator(MapIteratorObject {
            map: map.clone(),
            next_index: 0,
            kind,
        }),
    );
    crate::gc::register_object(&iterator);
    Ok(Value::Object(iterator))
}

/// @trace REQ-BAOJS-003 §23.1.3.4 Map.prototype.entries.
fn map_entries(vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _map) = require_map(this)?;
    create_map_iterator(vm, &object, IterationKind::KeyAndValue)
}

/// @trace REQ-BAOJS-003 §23.1.3.8 Map.prototype.keys.
fn map_keys(vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _map) = require_map(this)?;
    create_map_iterator(vm, &object, IterationKind::Keys)
}

/// @trace REQ-BAOJS-003 §23.1.3.11 Map.prototype.values.
fn map_values(vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _map) = require_map(this)?;
    create_map_iterator(vm, &object, IterationKind::Values)
}

/// @trace REQ-BAOJS-003 §23.1.5.2.1 %MapIteratorPrototype%.next. Cleared
/// records are skipped; the stored index advances past every visited slot so
/// a delete during iteration is observed exactly once.
fn map_iterator_next(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Map Iterator next called on incompatible receiver",
        ));
    };
    let Some(CollectionSlot::MapIterator(iterator)) = object.borrow().collection.clone() else {
        return Err(JsError::type_error(
            "Map Iterator next called on incompatible receiver",
        ));
    };
    let mut index = iterator.next_index;
    let mut found: Option<Value> = None;
    {
        let borrowed = iterator.map.borrow();
        let Some(CollectionSlot::Map(map)) = &borrowed.collection else {
            return Err(JsError::internal("Map iterator lost its map"));
        };
        while index < map.entries.len() {
            let entry = map.entries[index].clone();
            index += 1;
            if let Some((key, value)) = entry {
                found = Some(match iterator.kind {
                    IterationKind::Keys => key,
                    IterationKind::Values => value,
                    IterationKind::KeyAndValue => {
                        let prototype = vm.realm_array_prototype();
                        array_from_elements(vec![key, value], &prototype)?
                    }
                });
                break;
            }
        }
    }
    if let Some(CollectionSlot::MapIterator(stored)) = object.borrow_mut().collection.as_mut() {
        stored.next_index = index;
    }
    match found {
        Some(value) => make_iter_result(vm, value, false),
        None => make_iter_result(vm, Value::Undefined, true),
    }
}

/// @trace REQ-BAOJS-003 RequireInternalSlot for the Set prototype methods.
fn require_set(this: Option<&Value>) -> Result<(ObjectRef, SetObject), JsError> {
    if let Some(Value::Object(object)) = this
        && let Some(CollectionSlot::Set(set)) = object.borrow().collection.clone()
    {
        return Ok((object.clone(), set));
    }
    Err(JsError::type_error(
        "Method Set.prototype called on incompatible receiver",
    ))
}

/// @trace REQ-BAOJS-003 §23.2.1.1 Set ( [ iterable ] ).
fn set_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(instance)) = this else {
        return Err(JsError::type_error("Constructor Set requires 'new'"));
    };
    let instance = instance.clone();
    instance.borrow_mut().collection = Some(CollectionSlot::Set(SetObject::default()));
    crate::gc::register_object(&instance);
    let iterable = arguments.first().cloned().unwrap_or(Value::Undefined);
    if iterable.is_nullish() {
        return Ok(Value::Object(instance));
    }
    let adder = Value::Object(instance.clone()).get_property(&PropertyKey::from_str("add"))?;
    if !adder.is_callable() {
        return Err(JsError::type_error("adder is not callable"));
    }
    for value in collection_source_values(vm, &iterable)? {
        vm.call_sync(&adder, Value::Object(instance.clone()), vec![value])?;
    }
    Ok(Value::Object(instance))
}

/// @trace REQ-BAOJS-003 §23.2.3.1 Set.prototype.add.
fn set_add(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut set) = require_set(this)?;
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    crate::gc::note_value(&value);
    set.add(value);
    object.borrow_mut().collection = Some(CollectionSlot::Set(set));
    Ok(Value::Object(object))
}

/// @trace REQ-BAOJS-003 §23.2.3.7 Set.prototype.has.
fn set_has(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (_object, set) = require_set(this)?;
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    Ok(Value::Boolean(set.has(&value)))
}

/// @trace REQ-BAOJS-003 §23.2.3.4 Set.prototype.delete.
fn set_delete(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut set) = require_set(this)?;
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let deleted = set.delete(&value);
    object.borrow_mut().collection = Some(CollectionSlot::Set(set));
    Ok(Value::Boolean(deleted))
}

/// @trace REQ-BAOJS-003 §23.2.3.2 Set.prototype.clear.
fn set_clear(_vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut set) = require_set(this)?;
    set.clear();
    object.borrow_mut().collection = Some(CollectionSlot::Set(set));
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-003 §23.2.3.6 Set.prototype.forEach.
fn set_foreach(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _set) = require_set(this)?;
    let callback = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !callback.is_callable() {
        return Err(JsError::type_error(
            "Set.prototype.forEach callback is not callable",
        ));
    }
    let this_arg = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let mut index = 0usize;
    loop {
        let entry = {
            let borrowed = object.borrow();
            match &borrowed.collection {
                Some(CollectionSlot::Set(set)) => set.entries.get(index).cloned(),
                _ => None,
            }
        };
        let Some(entry) = entry else { break };
        index += 1;
        if let Some(value) = entry {
            vm.call_sync(
                &callback,
                this_arg.clone(),
                vec![value.clone(), value, Value::Object(object.clone())],
            )?;
        }
    }
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-003 §23.2.5.1 CreateSetIterator.
fn create_set_iterator(
    vm: &mut Vm,
    set: &ObjectRef,
    kind: IterationKind,
) -> Result<Value, JsError> {
    let prototype = resolve_intrinsic(&vm.realm_globals(), SET_ITERATOR_PROTOTYPE_INTERNAL)?;
    let iterator = JsObject::new_with_collection(
        Some(prototype),
        CollectionSlot::SetIterator(SetIteratorObject {
            set: set.clone(),
            next_index: 0,
            kind,
        }),
    );
    crate::gc::register_object(&iterator);
    Ok(Value::Object(iterator))
}

/// @trace REQ-BAOJS-003 §23.2.3.5 Set.prototype.entries.
fn set_entries(vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _set) = require_set(this)?;
    create_set_iterator(vm, &object, IterationKind::KeyAndValue)
}

/// @trace REQ-BAOJS-003 §23.2.3.9 Set.prototype.values (also `keys` and
/// `@@iterator`).
fn set_values(vm: &mut Vm, this: Option<&Value>, _arguments: &[Value]) -> Result<Value, JsError> {
    let (object, _set) = require_set(this)?;
    create_set_iterator(vm, &object, IterationKind::Values)
}

/// @trace REQ-BAOJS-003 §23.2.5.2.1 %SetIteratorPrototype%.next.
fn set_iterator_next(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Set Iterator next called on incompatible receiver",
        ));
    };
    let Some(CollectionSlot::SetIterator(iterator)) = object.borrow().collection.clone() else {
        return Err(JsError::type_error(
            "Set Iterator next called on incompatible receiver",
        ));
    };
    let mut index = iterator.next_index;
    let mut found: Option<Value> = None;
    {
        let borrowed = iterator.set.borrow();
        let Some(CollectionSlot::Set(set)) = &borrowed.collection else {
            return Err(JsError::internal("Set iterator lost its set"));
        };
        while index < set.entries.len() {
            let entry = set.entries[index].clone();
            index += 1;
            if let Some(value) = entry {
                found = Some(match iterator.kind {
                    IterationKind::Keys | IterationKind::Values => value,
                    IterationKind::KeyAndValue => {
                        let prototype = vm.realm_array_prototype();
                        array_from_elements(vec![value.clone(), value], &prototype)?
                    }
                });
                break;
            }
        }
    }
    if let Some(CollectionSlot::SetIterator(stored)) = object.borrow_mut().collection.as_mut() {
        stored.next_index = index;
    }
    match found {
        Some(value) => make_iter_result(vm, value, false),
        None => make_iter_result(vm, Value::Undefined, true),
    }
}

// ---------------------------------------------------------------------------
// Weak collections and WeakRef. @trace REQ-BAOJS-003
//
// §23.3.1.1 / §23.4.1.1: the constructor's argument must be an iterable of
// entries (WeakMap) or values (WeakSet); both kinds are weak (the collection
// never keeps a key/member alive, which is exactly the REQ-BAOJS-003
// criterion "弱引用不强持有目标").
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-003 RequireInternalSlot for WeakMap.prototype.
fn require_weakmap(this: Option<&Value>) -> Result<(ObjectRef, WeakMapObject), JsError> {
    if let Some(Value::Object(object)) = this
        && let Some(CollectionSlot::WeakMap(map)) = object.borrow().collection.clone()
    {
        return Ok((object.clone(), map));
    }
    Err(JsError::type_error(
        "Method WeakMap.prototype called on incompatible receiver",
    ))
}

/// @trace REQ-BAOJS-003 §23.3.3.5 WeakMap.prototype.set. Step 4: a
/// non-object key is the specified TypeError; a function is an object
/// (callable) and is accepted.
fn weakmap_set(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut map) = require_weakmap(this)?;
    let key = arguments.first().cloned().unwrap_or(Value::Undefined);
    let value = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let Some(key) = WeakKey::from_value(&key) else {
        return Err(JsError::type_error("Invalid value used as weak map key"));
    };
    crate::gc::note_value(&value);
    map.entries
        .retain(|(existing, _)| !existing.same_target(&key));
    map.entries.push((key, value));
    object.borrow_mut().collection = Some(CollectionSlot::WeakMap(map));
    Ok(Value::Object(object))
}

/// @trace REQ-BAOJS-003 §23.3.3.3 WeakMap.prototype.get. Step 4: a
/// non-object key yields undefined (never a TypeError).
fn weakmap_get(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut map) = require_weakmap(this)?;
    let Some(key) = arguments.first().and_then(WeakKey::from_value) else {
        return Ok(Value::Undefined);
    };
    map.purge_dead();
    let found = map
        .entries
        .iter()
        .find(|(existing, _)| existing.same_target(&key))
        .map(|(_, value)| value.clone());
    // Persist the purge so a dead key's strong value edge is dropped for good
    // (the GC traces only live records; the stale edge is what `purge_dead`
    // removes).
    object.borrow_mut().collection = Some(CollectionSlot::WeakMap(map));
    Ok(found.unwrap_or(Value::Undefined))
}

/// @trace REQ-BAOJS-003 §23.3.3.4 WeakMap.prototype.has.
fn weakmap_has(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut map) = require_weakmap(this)?;
    let Some(key) = arguments.first().and_then(WeakKey::from_value) else {
        return Ok(Value::Boolean(false));
    };
    map.purge_dead();
    let present = map
        .entries
        .iter()
        .any(|(existing, _)| existing.same_target(&key));
    object.borrow_mut().collection = Some(CollectionSlot::WeakMap(map));
    Ok(Value::Boolean(present))
}

/// @trace REQ-BAOJS-003 §23.3.3.2 WeakMap.prototype.delete.
fn weakmap_delete(
    _vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let (object, mut map) = require_weakmap(this)?;
    let Some(key) = arguments.first().and_then(WeakKey::from_value) else {
        return Ok(Value::Boolean(false));
    };
    let mut deleted = false;
    map.entries.retain(|(existing, _)| {
        let matches = existing.same_target(&key);
        deleted |= matches;
        !matches
    });
    object.borrow_mut().collection = Some(CollectionSlot::WeakMap(map));
    Ok(Value::Boolean(deleted))
}

/// @trace REQ-BAOJS-003 §23.3.1.1 WeakMap ( [ iterable ] ).
fn weakmap_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(instance)) = this else {
        return Err(JsError::type_error("Constructor WeakMap requires 'new'"));
    };
    let instance = instance.clone();
    instance.borrow_mut().collection = Some(CollectionSlot::WeakMap(WeakMapObject::default()));
    crate::gc::register_object(&instance);
    let iterable = arguments.first().cloned().unwrap_or(Value::Undefined);
    if iterable.is_nullish() {
        return Ok(Value::Object(instance));
    }
    let adder = Value::Object(instance.clone()).get_property(&PropertyKey::from_str("set"))?;
    add_entries_from_iterable(vm, &instance, &iterable, &adder)
}

/// @trace REQ-BAOJS-003 RequireInternalSlot for WeakSet.prototype.
fn require_weakset(this: Option<&Value>) -> Result<(ObjectRef, WeakSetObject), JsError> {
    if let Some(Value::Object(object)) = this
        && let Some(CollectionSlot::WeakSet(set)) = object.borrow().collection.clone()
    {
        return Ok((object.clone(), set));
    }
    Err(JsError::type_error(
        "Method WeakSet.prototype called on incompatible receiver",
    ))
}

/// @trace REQ-BAOJS-003 §23.4.3.1 WeakSet.prototype.add. Step 4: a non-object
/// value is the specified TypeError.
fn weakset_add(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut set) = require_weakset(this)?;
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let Some(key) = WeakKey::from_value(&value) else {
        return Err(JsError::type_error("Invalid value used in weak set"));
    };
    set.entries.retain(|existing| !existing.same_target(&key));
    set.entries.push(key);
    object.borrow_mut().collection = Some(CollectionSlot::WeakSet(set));
    Ok(Value::Object(object))
}

/// @trace REQ-BAOJS-003 §23.4.3.4 WeakSet.prototype.has.
fn weakset_has(_vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let (object, mut set) = require_weakset(this)?;
    let Some(key) = arguments.first().and_then(WeakKey::from_value) else {
        return Ok(Value::Boolean(false));
    };
    set.purge_dead();
    let present = set
        .entries
        .iter()
        .any(|existing| existing.same_target(&key));
    object.borrow_mut().collection = Some(CollectionSlot::WeakSet(set));
    Ok(Value::Boolean(present))
}

/// @trace REQ-BAOJS-003 §23.4.3.3 WeakSet.prototype.delete.
fn weakset_delete(
    _vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let (object, mut set) = require_weakset(this)?;
    let Some(key) = arguments.first().and_then(WeakKey::from_value) else {
        return Ok(Value::Boolean(false));
    };
    let mut deleted = false;
    set.entries.retain(|existing| {
        let matches = existing.same_target(&key);
        deleted |= matches;
        !matches
    });
    object.borrow_mut().collection = Some(CollectionSlot::WeakSet(set));
    Ok(Value::Boolean(deleted))
}

/// @trace REQ-BAOJS-003 §23.4.1.1 WeakSet ( [ iterable ] ).
fn weakset_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(instance)) = this else {
        return Err(JsError::type_error("Constructor WeakSet requires 'new'"));
    };
    let instance = instance.clone();
    instance.borrow_mut().collection = Some(CollectionSlot::WeakSet(WeakSetObject::default()));
    crate::gc::register_object(&instance);
    let iterable = arguments.first().cloned().unwrap_or(Value::Undefined);
    if iterable.is_nullish() {
        return Ok(Value::Object(instance));
    }
    let adder = Value::Object(instance.clone()).get_property(&PropertyKey::from_str("add"))?;
    if !adder.is_callable() {
        return Err(JsError::type_error("adder is not callable"));
    }
    for value in collection_source_values(vm, &iterable)? {
        vm.call_sync(&adder, Value::Object(instance.clone()), vec![value])?;
    }
    Ok(Value::Object(instance))
}

/// @trace REQ-BAOJS-003 WeakRef (living §26.1.1.1). Step 2 requires the
/// target to be a weakly holdable object; step 5 stores it in
/// [[WeakRefTarget]]. The kept-objects list (step 4) only affects when the
/// target may be reclaimed, which this engine's Rc-based collector decides by
/// reachability; `deref` therefore observes exactly whether the target still
/// exists.
fn weakref_constructor(
    _vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(instance)) = this else {
        return Err(JsError::type_error("Constructor WeakRef requires 'new'"));
    };
    let instance = instance.clone();
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    let Some(target) = WeakKey::from_value(&target) else {
        return Err(JsError::type_error("WeakRef: target must be an object"));
    };
    instance.borrow_mut().collection = Some(CollectionSlot::WeakRef(WeakRefObject {
        target: Some(target),
    }));
    crate::gc::register_object(&instance);
    Ok(Value::Object(instance))
}

/// @trace REQ-BAOJS-003 WeakRef.prototype.deref (living §26.1.3.2 +
/// §26.1.4.1 WeakRefDeref): an empty [[WeakRefTarget]] yields undefined.
fn weakref_deref(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "WeakRef.prototype.deref called on incompatible receiver",
        ));
    };
    let target = {
        let borrowed = object.borrow();
        match &borrowed.collection {
            Some(CollectionSlot::WeakRef(weak)) => weak.target.clone(),
            _ => {
                return Err(JsError::type_error(
                    "WeakRef.prototype.deref called on incompatible receiver",
                ));
            }
        }
    };
    Ok(match target {
        Some(target) => target.upgrade().unwrap_or(Value::Undefined),
        None => Value::Undefined,
    })
}

// ---------------------------------------------------------------------------
// Proxy and Reflect. @trace REQ-BAOJS-006
//
// Normative source: ES2020 §9.5 (internal methods, invariants), §26.2 (Proxy
// objects), §26.1 (Reflect). Each trap dispatch is a transcription of the
// corresponding §9.5 algorithm, including its invariant checks. Trap-absent
// paths call the target's internal method, exactly as the specification
// states.
// ---------------------------------------------------------------------------

/// §9.5.14 ProxyCreate target/handler validation. Returns the freshly built
/// Proxy object.
fn proxy_create(target: &Value, handler: &Value) -> Result<ObjectRef, JsError> {
    // §9.5.14 step 1: Type(target) must be Object. Functions are Objects
    // (§6.1.7) and keep their property bag/callability as proxy targets.
    let target_is_object = matches!(
        target,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    );
    if !target_is_object {
        return Err(JsError::type_error(
            "Cannot create proxy with a non-object as target",
        ));
    }
    // §9.5.14 step 2: a revoked proxy cannot be a target. Functions carry no
    // Proxy slot, so `as_object` is sufficient here.
    if let Some(object) = target.as_object()
        && let Some(CollectionSlot::Proxy(proxy)) = object.borrow().collection.as_ref()
        && proxy.revoked
    {
        return Err(JsError::type_error(
            "Cannot create proxy with a revoked proxy as target",
        ));
    }
    // §9.5.14 step 3: Type(handler) must be Object. A function is an Object
    // (§6.1.7) and its property bag serves GetMethod, so both shapes are
    // accepted.
    let handler_value = match handler {
        Value::Object(object) => Value::Object(object.clone()),
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            Value::Object(object)
        }
        Value::Function(function) => Value::Function(function.clone()),
        _ => {
            return Err(JsError::type_error(
                "Cannot create proxy with a non-object as handler",
            ));
        }
    };
    // §9.5.14 step 4: a revoked proxy cannot be a handler.
    if let Some(object) = handler_value.as_object()
        && let Some(CollectionSlot::Proxy(proxy)) = object.borrow().collection.as_ref()
        && proxy.revoked
    {
        return Err(JsError::type_error(
            "Cannot create proxy with a revoked proxy as handler",
        ));
    }
    // §9.5.14 step 5: MakeBasicObject(« [[ProxyHandler]], [[ProxyTarget]] »).
    // The proxy's [[Prototype]] is null (MakeBasicObject §10.1.3) until a
    // getPrototypeOf trap or the target supplies one; this engine keeps the
    // target-derived behaviour in `proxy_get_prototype_of`.
    let object = JsObject::new_with_collection(
        None,
        CollectionSlot::Proxy(ProxyObject {
            target: target.clone(),
            handler: Some(handler_value),
            revoked: false,
        }),
    );
    crate::gc::register_object(&object);
    Ok(object)
}

/// §9.5.2/§9.5.3…: the proxy slot pair, `None` when `object` is not a proxy.
fn proxy_slots_or_none(object: &ObjectRef) -> Option<ProxyObject> {
    match object.borrow().collection.as_ref() {
        Some(CollectionSlot::Proxy(proxy)) => Some(proxy.clone()),
        _ => None,
    }
}

/// @trace REQ-BAOJS-006 resolves a proxy target into an object-like Value.
/// Functions are Objects (§6.1.7); their property bag lives on `JsFunction`,
/// so proxy internal methods never narrow a function target through
/// `Value::as_object` (which would turn it into a pseudo-object error).
fn proxy_target_value(proxy: &ProxyObject) -> Result<Value, JsError> {
    match &proxy.target {
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Ok(proxy.target.clone()),
        _ => Err(JsError::internal("proxy target is not an object")),
    }
}

fn target_has_own(target: &Value, key: &PropertyKey) -> bool {
    match target {
        Value::Object(object) => object.borrow().has(key),
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| object.borrow().has(key)),
        Value::Function(function) => {
            function.accessors.borrow().contains_key(key)
                || function.properties.borrow().contains_key(key)
        }
        _ => false,
    }
}

fn target_own_value(target: &Value, key: &PropertyKey) -> Option<Value> {
    match target {
        Value::Object(object) => object.borrow().get(key),
        Value::WeakObject(weak) => weak.upgrade().and_then(|object| object.borrow().get(key)),
        Value::Function(function) => function.properties.borrow().get(key).cloned(),
        _ => None,
    }
}

fn target_attributes(target: &Value, key: &PropertyKey) -> Option<PropertyAttributes> {
    match target {
        Value::Object(object) => {
            let borrowed = object.borrow();
            borrowed.has(key).then(|| {
                borrowed
                    .attributes
                    .get(key)
                    .copied()
                    .unwrap_or(PropertyAttributes::ordinary())
            })
        }
        Value::WeakObject(weak) => weak
            .upgrade()
            .and_then(|object| target_attributes(&Value::Object(object), key)),
        Value::Function(function) => (function.accessors.borrow().contains_key(key)
            || function.properties.borrow().contains_key(key))
        .then(|| {
            function
                .attributes
                .borrow()
                .get(key)
                .copied()
                .unwrap_or(PropertyAttributes::ordinary())
        }),
        _ => None,
    }
}

fn target_is_extensible(vm: &mut Vm, target: &Value) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return Ok(proxy_is_extensible(vm, Some(target), &[])?.to_boolean());
    }
    Ok(is_value_extensible(target))
}

fn target_set_extensible(target: &Value, extensible: bool) {
    if extensible {
        match target {
            Value::Object(object) => object.borrow_mut().extensible = true,
            Value::WeakObject(weak) => {
                if let Some(object) = weak.upgrade() {
                    object.borrow_mut().extensible = true;
                }
            }
            Value::Function(function) => {
                function
                    .properties
                    .borrow_mut()
                    .remove(&PropertyKey::from_str(FUNCTION_NOT_EXTENSIBLE_KEY));
            }
            _ => {}
        }
    } else {
        let _ = prevent_extensions_value(target);
    }
}

fn target_set_own(target: &Value, key: PropertyKey, value: Value) -> Result<(), JsError> {
    match target {
        Value::Object(object) => object.borrow_mut().set(key, value),
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            object.borrow_mut().set(key, value)
        }
        Value::Function(function) => {
            crate::gc::note_value(&value);
            function.accessors.borrow_mut().remove(&key);
            function.properties.borrow_mut().insert(key, value);
            Ok(())
        }
        _ => Err(JsError::internal("proxy target is not an object")),
    }
}

fn target_prototype(target: &Value) -> Option<PrototypeValue> {
    match target {
        Value::Object(object) => object.borrow().prototype.clone(),
        Value::WeakObject(weak) => weak
            .upgrade()
            .and_then(|object| object.borrow().prototype.clone()),
        Value::Function(function) => function.proto.borrow().clone(),
        _ => None,
    }
}

fn target_set_prototype(target: &Value, prototype: Option<PrototypeValue>) -> Result<(), JsError> {
    match target {
        Value::Object(object) => {
            JsObject::assign_prototype(object, prototype);
            Ok(())
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            target_set_prototype(&Value::Object(object), prototype)
        }
        Value::Function(function) => {
            function.set_proto_value(prototype);
            Ok(())
        }
        _ => Err(JsError::internal("proxy target is not an object")),
    }
}

fn target_delete_own(target: &Value, key: &PropertyKey) -> bool {
    match target {
        Value::Object(object) => {
            let borrowed = object.borrow();
            if !borrowed.has(key) {
                return true;
            }
            if borrowed
                .attributes
                .get(key)
                .is_some_and(|attributes| !attributes.configurable)
            {
                return false;
            }
            drop(borrowed);
            crate::value::ordinary_delete_own(object, key)
        }
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| target_delete_own(&Value::Object(object), key)),
        Value::Function(function) => {
            if function
                .attributes
                .borrow()
                .get(key)
                .is_some_and(|attributes| !attributes.configurable)
            {
                return false;
            }
            function.accessors.borrow_mut().remove(key);
            function.properties.borrow_mut().remove(key);
            function.attributes.borrow_mut().remove(key);
            true
        }
        _ => false,
    }
}

fn target_own_keys(target: &Value) -> Vec<PropertyKey> {
    match target {
        Value::Object(object) => own_keys_of(object),
        Value::WeakObject(weak) => weak
            .upgrade()
            .map_or_else(Vec::new, |object| own_keys_of(&object)),
        Value::Function(function) => {
            let properties = function.properties.borrow();
            let accessors = function.accessors.borrow();
            let mut indices = Vec::new();
            let mut names = Vec::new();
            let mut symbols = Vec::new();
            for key in properties.keys().chain(accessors.keys()) {
                if crate::object::is_internal_property_key(key) {
                    continue;
                }
                match key {
                    PropertyKey::Index(index) => indices.push(*index),
                    PropertyKey::Name(name) => names.push(name.clone()),
                    PropertyKey::Symbol(symbol) => symbols.push(symbol.clone()),
                }
            }
            indices.sort_unstable();
            indices.dedup();
            names.sort_by(|left, right| left.as_utf16().cmp(right.as_utf16()));
            let mut keys = Vec::with_capacity(indices.len() + names.len() + symbols.len());
            keys.extend(indices.into_iter().map(PropertyKey::Index));
            keys.extend(names.into_iter().map(PropertyKey::Name));
            keys.extend(symbols.into_iter().map(PropertyKey::Symbol));
            keys
        }
        _ => Vec::new(),
    }
}

/// §9.5.8 step 6: GetMethod(handler, name). `Ok(None)` means the trap is
/// absent (`undefined`); `Ok(Some(_))` must be callable or the specified
/// TypeError is raised at the call site.
fn proxy_trap(vm: &mut Vm, handler: &Option<Value>, name: &str) -> Result<Option<Value>, JsError> {
    let Some(handler) = handler else {
        return Ok(None);
    };
    let value = vm.get_property_trap_aware(handler, &PropertyKey::from_str(name))?;
    match value {
        Value::Undefined => Ok(None),
        other if other.is_callable() => Ok(Some(other)),
        _ => Err(JsError::type_error(format!(
            "proxy handler's '{name}' trap is not callable"
        ))),
    }
}

/// @trace REQ-BAOJS-006 the Proxy constructor (§26.2.1.1): ProxyCreate with
/// the given target and handler.
fn proxy_constructor(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // §26.2.1.1 step 1: NewTarget must be present, i.e. `new Proxy(...)`.
    // The Proxy constructor never allocates an instance from NewTarget.
    if !vm.is_construct_call() {
        return Err(JsError::type_error("Constructor Proxy requires 'new'"));
    }
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    let handler = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let proxy = proxy_create(&target, &handler)?;
    Ok(Value::Object(proxy))
}

/// @trace REQ-BAOJS-006 §26.2.2.1 Proxy.revocable: returns
/// `{ proxy, revoke }`; the revoker is a native closure over the proxy.
fn proxy_revocable(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    let handler = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let proxy = proxy_create(&target, &handler)?;
    // §26.2.2.1 steps 2-3: the revoker carries [[RevocableProxy]]. The slot is
    // held in the native function's own (non-enumerable, unspellable-name)
    // property bag — no user code can reach it.
    let revoker = JsFunction::builtin_method("revoke", 0.0, proxy_revoke);
    revoker.set_proto(Some(vm.realm_function_prototype()));
    revoker.define("\u{0}baojs-revocable-proxy", Value::Object(proxy.clone()));
    let result = JsObject::new_with_prototype(None);
    crate::gc::register_object(&result);
    {
        let mut borrowed = result.borrow_mut();
        borrowed.set(PropertyKey::from_str("proxy"), Value::Object(proxy))?;
        borrowed.set(PropertyKey::from_str("revoke"), Value::Function(revoker))?;
    }
    Ok(Value::Object(result))
}

/// @trace REQ-BAOJS-006 the Proxy revocation function (§26.2.2.1.1): clears
/// both internal slots of the proxied object.
///
/// The slot lives on the revoker function's property bag. `r.revoke()` is a
/// method call, so the receiver the VM binds is the result object `r`, not the
/// revoker; the revoker is recovered through `r.revoke` (§26.2.2.1.1 step 1
/// reads the *function's* [[RevocableProxy]], and the function is the callee).
fn proxy_revoke(
    _vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    // §26.2.2.1.1 step 2: the revoker is its own `[[RevocableProxy]]`
    // carrier, so the revoker bypasses the receiver channel and reads the slot
    // off itself. `r.revoke()` (the documented call shape) binds the result
    // object as the receiver; the revoker is then recovered through
    // `r.revoke`. Any other receiver shape is a TypeError — the revocation
    // function has no meaning for a foreign receiver.
    let revoker = match this {
        Some(Value::Object(result)) => {
            match result.borrow().get(&PropertyKey::from_str("revoke")) {
                Some(Value::Function(revoker)) => revoker,
                _ => {
                    return Err(JsError::type_error(
                        "Proxy revocation function called on an incompatible receiver",
                    ));
                }
            }
        }
        Some(Value::Function(revoker)) => revoker.clone(),
        _ => {
            return Err(JsError::type_error(
                "Proxy revocation function called on an incompatible receiver",
            ));
        }
    };
    let proxy_key = PropertyKey::from_str("\u{0}baojs-revocable-proxy");
    let Some(Value::Object(proxy_object)) = revoker.properties.borrow().get(&proxy_key).cloned()
    else {
        // §26.2.2.1.1 step 3: [[RevocableProxy]] already null — idempotent.
        return Ok(Value::Undefined);
    };
    revoker.properties.borrow_mut().remove(&proxy_key);
    if let Some(CollectionSlot::Proxy(proxy)) = proxy_object.borrow_mut().collection.as_mut() {
        proxy.target = Value::Undefined;
        proxy.handler = None;
        proxy.revoked = true;
    }
    Ok(Value::Undefined)
}

/// @trace REQ-BAOJS-006 §9.5.1 [[GetPrototypeOf]] with its invariant: a
/// trap result must be Object|null, and a non-extensible target forces the
/// target's prototype.
pub(crate) fn proxy_get_prototype_of(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[GetPrototypeOf]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(object).ok_or_else(|| {
        JsError::type_error("Proxy [[GetPrototypeOf]] called on incompatible receiver")
    })?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'getPrototypeOf' on a revoked proxy",
        ));
    }
    let trap = proxy_trap(vm, &proxy.handler, "getPrototypeOf")?;
    let target = proxy_target_value(&proxy)?;
    let Some(trap) = trap else {
        // §9.5.1 step 6.1: no trap => target.[[GetPrototypeOf]](), via the
        // shared internal method for a nested Proxy target.
        return get_prototype_of_trap_aware(vm, &target);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let handler_proto = vm.call_sync(&trap, handler, vec![target.clone()])?;
    // §9.5.1 step 8: result must be Object or null.
    let result_is_object = matches!(
        handler_proto,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_) | Value::Null
    );
    if !result_is_object {
        return Err(JsError::type_error(
            "'getPrototypeOf' trap must return an object or null",
        ));
    }
    // §9.5.1 steps 9-11: target extensibility is checked first; only a
    // non-extensible target compares against its [[GetPrototypeOf]].
    if !target_is_extensible(vm, &target)? {
        let target_proto = get_prototype_of_trap_aware(vm, &target)?;
        let same = match (
            PrototypeValue::from_value(&handler_proto),
            PrototypeValue::from_value(&target_proto),
        ) {
            (None, None) => {
                matches!(handler_proto, Value::Null) && matches!(target_proto, Value::Null)
            }
            (Some(left), Some(right)) => left.same(&right),
            _ => false,
        };
        if !same {
            return Err(JsError::type_error(
                "'getPrototypeOf' trap result must match the target's prototype for a non-extensible target",
            ));
        }
    }
    Ok(handler_proto)
}

fn get_prototype_of_trap_aware(vm: &mut Vm, target: &Value) -> Result<Value, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_get_prototype_of(vm, Some(target), &[]);
    }
    Ok(target.prototype_of_value())
}

/// @trace REQ-BAOJS-006 §9.5.3 [[IsExtensible]]: the trap result must equal
/// the target's `[[Extensible]]`.
fn proxy_is_extensible(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[IsExtensible]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(object).ok_or_else(|| {
        JsError::type_error("Proxy [[IsExtensible]] called on incompatible receiver")
    })?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'isExtensible' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(&proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "isExtensible")? else {
        return Ok(Value::Boolean(target_is_extensible(vm, &target)?));
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(&trap, handler, vec![target.clone()])?;
    let boolean_trap_result = trap_result.to_boolean();
    // §9.5.3 steps 8-10: the trap result is compared with the target's
    // [[IsExtensible]] (a nested Proxy target runs its own isExtensible trap
    // after the outer trap, matching the Node order).
    let target_extensible = target_is_extensible(vm, &target)?;
    if boolean_trap_result != target_extensible {
        return Err(JsError::type_error(
            "'isExtensible' trap result must match the target's extensibility",
        ));
    }
    Ok(Value::Boolean(boolean_trap_result))
}

/// @trace REQ-BAOJS-006 §9.5.4 [[PreventExtensions]]: returning true forces
/// the target to be non-extensible.
fn proxy_prevent_extensions(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[PreventExtensions]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(object).ok_or_else(|| {
        JsError::type_error("Proxy [[PreventExtensions]] called on incompatible receiver")
    })?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'preventExtensions' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(&proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "preventExtensions")? else {
        return prevent_extensions_trap_aware(vm, &target);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(&trap, handler, vec![target.clone()])?;
    let boolean_trap_result = trap_result.to_boolean();
    // §9.5.4 steps 9-11: a true result requires targetIsExtensible false.
    if boolean_trap_result && target_is_extensible(vm, &target)? {
        return Err(JsError::type_error(
            "'preventExtensions' trap returned true but the proxy target is extensible",
        ));
    }
    Ok(Value::Boolean(boolean_trap_result))
}

fn prevent_extensions_trap_aware(vm: &mut Vm, target: &Value) -> Result<Value, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_prevent_extensions(vm, Some(target), &[]);
    }
    target_set_extensible(target, false);
    Ok(Value::Boolean(true))
}

/// @trace REQ-BAOJS-006 §9.5.7 [[HasProperty]] with its invariant: a
/// non-existent report is rejected when the target has a non-configurable own
/// property or is non-extensible.
fn proxy_has(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[HasProperty]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(object).ok_or_else(|| {
        JsError::type_error("Proxy [[HasProperty]] called on incompatible receiver")
    })?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'has' on a revoked proxy",
        ));
    }
    let key = vm.to_property_key(arguments.first().unwrap_or(&Value::Undefined))?;
    let target = proxy_target_value(&proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "has")? else {
        return Ok(Value::Boolean(value_has_property(vm, &target, &key)?));
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(&trap, handler, vec![target.clone(), key_to_value(&key)])?;
    let boolean_trap_result = trap_result.to_boolean();
    if !boolean_trap_result {
        // §9.5.7 step 9: targetDesc = target.[[GetOwnProperty]](P); only an
        // existing non-configurable descriptor or an existing property on a
        // non-extensible target rejects a false trap result.
        let target_desc = get_own_property_descriptor_internal(vm, &target, &key)?;
        if let Some(target_desc) = &target_desc {
            if !target_desc.configurable() {
                return Err(JsError::type_error(
                    "'has' trap cannot report a non-configurable target property as absent",
                ));
            }
            if !target_is_extensible(vm, &target)? {
                return Err(JsError::type_error(
                    "'has' trap cannot report an own target property as absent when the target is non-extensible",
                ));
            }
        }
    }
    Ok(Value::Boolean(boolean_trap_result))
}

/// @trace REQ-BAOJS-006 §9.5.10 [[Delete]] with its invariant.
pub(crate) fn proxy_delete(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[Delete]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(object)
        .ok_or_else(|| JsError::type_error("Proxy [[Delete]] called on incompatible receiver"))?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'deleteProperty' on a revoked proxy",
        ));
    }
    let key = vm.to_property_key(arguments.first().unwrap_or(&Value::Undefined))?;
    let target = proxy_target_value(&proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "deleteProperty")? else {
        // §9.5.10 step 6.1: no trap => target.[[Delete]](P).
        return Ok(Value::Boolean(delete_property_internal(vm, &target, &key)?));
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(
        &trap,
        handler,
        vec![target.clone(), Value::String(key_to_string(&key))],
    )?;
    let boolean_trap_result = trap_result.to_boolean();
    if !boolean_trap_result {
        return Ok(Value::Boolean(false));
    }
    // §9.5.10 steps 10-14: targetDesc is read through the shared internal
    // [[GetOwnProperty]] (nested Proxy target traps run). A missing target
    // property is permitted; an existing non-configurable property or any own
    // property of a non-extensible target rejects a true result.
    let target_desc = get_own_property_descriptor_internal(vm, &target, &key)?;
    let Some(target_desc) = target_desc else {
        return Ok(Value::Boolean(true));
    };
    if !target_desc.configurable() {
        return Err(JsError::type_error(
            "'deleteProperty' trap cannot delete a non-configurable target property",
        ));
    }
    if !target_is_extensible(vm, &target)? {
        return Err(JsError::type_error(
            "'deleteProperty' trap cannot delete an own target property of a non-extensible target",
        ));
    }
    Ok(Value::Boolean(true))
}

fn delete_property_internal(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return Ok(proxy_delete(vm, Some(target), &[key_to_value(key)])?.to_boolean());
    }
    Ok(target_delete_own(target, key))
}

/// @trace REQ-BAOJS-006 §9.5.11 [[OwnPropertyKeys]] with the duplicate and
/// non-configurable-key invariants. String and Symbol keys are both property
/// keys (§6.1.7); the trap result is checked as a key list, never coalesced
/// into strings.
pub(crate) fn proxy_own_keys(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[OwnPropertyKeys]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(object).ok_or_else(|| {
        JsError::type_error("Proxy [[OwnPropertyKeys]] called on incompatible receiver")
    })?;
    let keys = proxy_own_keys_internal(vm, &proxy)?;
    array_from_keys(vm, keys)
}

fn proxy_own_keys_internal(vm: &mut Vm, proxy: &ProxyObject) -> Result<Vec<PropertyKey>, JsError> {
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'ownKeys' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "ownKeys")? else {
        // §9.5.11 step 6.1: no trap => target.[[OwnPropertyKeys]]().
        return own_keys_internal(vm, &target);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(&trap, handler, vec![target.clone()])?;
    // §9.5.11 step 8: CreateListFromArrayLike(trapResultArray, « String,
    // Symbol ») followed by ToPropertyKey on each element.
    let mut result_keys: Vec<PropertyKey> = Vec::new();
    if let Some(array_object) = trap_result.as_object() {
        let length =
            Value::Object(array_object.clone()).get_property(&PropertyKey::from_str("length"))?;
        let length = vm.to_number(&length)?;
        let length = if length.is_finite() && length > 0.0 {
            length as usize
        } else {
            0
        };
        for index in 0..length {
            let key = Value::Object(array_object.clone())
                .get_property(&PropertyKey::Index(index as u32))?;
            match key {
                Value::String(_) | Value::Symbol(_) => {
                    result_keys.push(vm.to_property_key(&key)?);
                }
                _ => {
                    return Err(JsError::type_error(
                        "'ownKeys' trap result must contain only strings and symbols",
                    ));
                }
            }
        }
    } else {
        return Err(JsError::type_error(
            "'ownKeys' trap result must be an object",
        ));
    }
    // §9.5.11 step 9: duplicate entries are rejected.
    let mut seen: Vec<&PropertyKey> = Vec::new();
    for key in &result_keys {
        if seen.contains(&key) {
            return Err(JsError::type_error(
                "'ownKeys' trap result contains duplicate keys",
            ));
        }
        seen.push(key);
    }
    // §9.5.11 steps 10-14: targetIsExtensible first (outer trap -> inner
    // isExtensible -> inner ownKeys -> inner getOwnPropertyDescriptor order),
    // then the target's own keys and each target descriptor through the
    // shared internal methods.
    let extensible = target_is_extensible(vm, &target)?;
    let target_properties = own_keys_internal(vm, &target)?;
    let mut target_nonconfigurable = Vec::new();
    for key in &target_properties {
        if let Some(descriptor) = get_own_property_descriptor_internal(vm, &target, key)?
            && !descriptor.configurable()
        {
            target_nonconfigurable.push(key.clone());
        }
    }
    if extensible && target_nonconfigurable.is_empty() {
        return Ok(result_keys);
    }
    let mut unchecked: Vec<PropertyKey> = result_keys.clone();
    for key in &target_nonconfigurable {
        if let Some(position) = unchecked.iter().position(|candidate| candidate == key) {
            unchecked.remove(position);
        } else {
            return Err(JsError::type_error(
                "'ownKeys' trap result omits a non-configurable target key",
            ));
        }
    }
    if extensible {
        return Ok(result_keys);
    }
    for key in &target_properties {
        if let Some(position) = unchecked.iter().position(|candidate| candidate == key) {
            unchecked.remove(position);
        } else {
            return Err(JsError::type_error(
                "'ownKeys' trap result omits an own target key of a non-extensible target",
            ));
        }
    }
    if !unchecked.is_empty() {
        return Err(JsError::type_error(
            "'ownKeys' trap result contains keys absent from a non-extensible target",
        ));
    }
    Ok(result_keys)
}

fn own_keys_internal(vm: &mut Vm, target: &Value) -> Result<Vec<PropertyKey>, JsError> {
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return proxy_own_keys_internal(vm, &proxy);
    }
    Ok(target_own_keys(target))
}

/// @trace REQ-BAOJS-006 the own property keys of a target object in
/// specification order (indices, strings, symbols), including the array
/// element slots and the `arguments` indices an ordinary table does not hold.
fn own_keys_of(object: &ObjectRef) -> Vec<PropertyKey> {
    let borrowed = object.borrow();
    let mut indices = Vec::new();
    let mut names = Vec::new();
    let mut symbols = Vec::new();
    for key in crate::object::own_keys_ordered(&borrowed) {
        match key {
            PropertyKey::Index(index) => indices.push(index),
            PropertyKey::Name(name) => names.push(name),
            PropertyKey::Symbol(symbol) => symbols.push(symbol),
        }
    }
    match &borrowed.kind {
        ObjectKind::Array(elements) => {
            for (index, element) in elements.iter().enumerate() {
                if element.is_some() {
                    indices.push(index as u32);
                }
            }
            if !names.iter().any(is_length) {
                names.insert(0, JsString::from_str("length"));
            }
        }
        ObjectKind::Arguments { values, .. } => {
            for index in 0..values.len() {
                indices.push(index as u32);
            }
            if !names.iter().any(is_length) {
                names.insert(0, JsString::from_str("length"));
            }
        }
        ObjectKind::Ordinary | ObjectKind::HostApi => {}
    }
    indices.sort_unstable();
    indices.dedup();
    let mut keys = Vec::with_capacity(indices.len() + names.len() + symbols.len());
    keys.extend(indices.into_iter().map(PropertyKey::Index));
    keys.extend(names.into_iter().map(PropertyKey::Name));
    keys.extend(symbols.into_iter().map(PropertyKey::Symbol));
    keys
}

/// @trace REQ-BAOJS-006 an array materialised from property keys; Symbol keys
/// stay Symbol primitives, so the observable `Reflect.ownKeys` result is
/// exact.
fn array_from_keys(vm: &mut Vm, keys: Vec<PropertyKey>) -> Result<Value, JsError> {
    let prototype = vm.realm_array_prototype();
    let values: Vec<Value> = keys.iter().map(key_to_value).collect();
    let length = u32::try_from(values.len())
        .map_err(|_| JsError::range("array length exceeds supported capacity"))?;
    let object = JsObject::try_new_array(length)?;
    crate::gc::register_object(&object);
    {
        JsObject::assign_prototype(&object, Some(PrototypeValue::Object(prototype)));
        let mut borrowed = object.borrow_mut();
        if let ObjectKind::Array(slots) = &mut borrowed.kind {
            for (slot, value) in slots.iter_mut().zip(values) {
                *slot = Some(value);
            }
        }
    }
    Ok(Value::Object(object))
}

// ---------------------------------------------------------------------------
// Reflect (§26.1). Each method is the specification's thin wrapper around the
// named internal method; the proxy dispatch lives in the `proxy_*` natives
// above and the ordinary-object paths below.
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-006 §9.5.12 [[Call]] of a Proxy: the `apply` trap runs
/// with (target, thisArgument, argArray); its result is the trap's value
/// unchanged (any Completion is legal). No trap delegates to the target's
/// own [[Call]], which is a plain call for a function target.
pub(crate) fn proxy_apply(
    vm: &mut Vm,
    object: &ObjectRef,
    this_argument: Value,
    arguments: Vec<Value>,
) -> Result<Value, JsError> {
    let proxy = proxy_slots_or_none(object)
        .ok_or_else(|| JsError::internal("proxy [[Call]] lost its slot"))?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'apply' on a revoked proxy",
        ));
    }
    let target = proxy.target.clone();
    if !target.is_callable() {
        return Err(JsError::type_error(format!(
            "{} is not a function",
            target.type_of()
        )));
    }
    let Some(trap) = proxy_trap(vm, &proxy.handler, "apply")? else {
        // §9.5.12 step 7.1: no `apply` trap => Call(target, thisArgument, args).
        return vm.call_sync(&target, this_argument, arguments);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let argument_array = vm.make_array_value(arguments)?;
    vm.call_sync(&trap, handler, vec![target, this_argument, argument_array])
}

/// @trace REQ-BAOJS-006 §9.5.13 [[Construct]] of a Proxy: the `construct`
/// trap runs with (target, argArray, newTarget). No trap delegates to the
/// target's [[Construct]] with the same newTarget.
pub(crate) fn proxy_construct(
    vm: &mut Vm,
    object: &ObjectRef,
    arguments: Vec<Value>,
    new_target: &Value,
) -> Result<Value, JsError> {
    let proxy = proxy_slots_or_none(object)
        .ok_or_else(|| JsError::internal("proxy [[Construct]] lost its slot"))?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'construct' on a revoked proxy",
        ));
    }
    let target = proxy.target.clone();
    if !target.is_constructor() {
        return Err(JsError::type_error(format!(
            "{} is not a constructor",
            target.type_of()
        )));
    }
    let Some(trap) = proxy_trap(vm, &proxy.handler, "construct")? else {
        // §9.5.13 step 8.1: no `construct` trap => Construct(target, args, newTarget).
        return construct_value(vm, &target, arguments, new_target);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let argument_array = vm.make_array_value(arguments)?;
    let result = vm.call_sync(
        &trap,
        handler,
        vec![target, argument_array, new_target.clone()],
    )?;
    // §9.5.13 step 12: the trap result must be an Object.
    if result.as_object().is_none() && !matches!(result, Value::Function(_)) {
        return Err(JsError::type_error(
            "'construct' trap result must be an object",
        ));
    }
    Ok(result)
}

fn reflect_apply(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !target.is_callable() {
        return Err(JsError::type_error("Reflect.apply target must be callable"));
    }
    let this_argument = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let list = arguments.get(2).cloned().unwrap_or(Value::Undefined);
    let values = create_list_from_array_like(vm, &list)?;
    // @trace REQ-BAOJS-006 §26.1.1 step 3: Call(target, …), where a proxy
    // target's [[Call]] is its `apply` trap.
    if let Some(object) = target.as_object()
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_apply(vm, &object, this_argument, values);
    }
    vm.call_sync(&target, this_argument, values)
}

fn reflect_construct(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !target.is_constructor() {
        return Err(JsError::type_error(
            "Reflect.construct target must be a constructor",
        ));
    }
    // §26.1.2 step 2: an absent newTarget defaults to target; a present one
    // must itself be a constructor (an explicit `undefined` is present and
    // therefore rejected, exactly as the argument-presence wording requires).
    let new_target = match arguments.get(2) {
        None => target.clone(),
        Some(value) => {
            if !value.is_constructor() {
                return Err(JsError::type_error(
                    "Reflect.construct newTarget must be a constructor",
                ));
            }
            value.clone()
        }
    };
    let list = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let values = create_list_from_array_like(vm, &list)?;
    // @trace REQ-BAOJS-006 §26.1.2 step 3: Construct(target, args, newTarget),
    // where a proxy target's [[Construct]] is its `construct` trap.
    if let Some(object) = target.as_object()
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_construct(vm, &object, values, &new_target);
    }
    construct_value(vm, &target, values, &new_target)
}

/// @trace REQ-BAOJS-006 §26.1.2 / §7.3.13 Construct(target, args, newTarget):
/// validates the constructor pair and delegates to the VM's synchronous
/// construction core (which propagates [[NewTarget]] to native and user
/// constructors, handles bound-function forwarding and the class
/// [[ConstructorKind]] machinery).
pub(crate) fn construct_value(
    vm: &mut Vm,
    target: &Value,
    arguments: Vec<Value>,
    new_target: &Value,
) -> Result<Value, JsError> {
    if !target.is_constructor() {
        return Err(JsError::type_error(
            "Reflect.construct target must be a constructor",
        ));
    }
    if !new_target.is_constructor() {
        return Err(JsError::type_error(
            "Reflect.construct newTarget must be a constructor",
        ));
    }
    vm.construct_sync(target, arguments, new_target)
}

fn reflect_define_property(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.defineProperty target must be an object",
        ));
    }
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    let descriptor_value = arguments.get(2).cloned().unwrap_or(Value::Undefined);
    let descriptor = to_property_descriptor_input(vm, &descriptor_value)?;
    Ok(Value::Boolean(define_own_property_value(
        vm,
        &target,
        &key,
        &descriptor,
    )?))
}

fn reflect_delete_property(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    if let Some(object) = require_object_target(&target)
        && matches!(
            object.borrow().collection.as_ref(),
            Some(CollectionSlot::Proxy(_))
        )
    {
        return proxy_delete(vm, Some(&Value::Object(object)), &[key_to_value(&key)]);
    }
    if target.is_callable() {
        // A function's property bag behaves as an ordinary object here.
        let Value::Function(function) = &target else {
            return Err(JsError::type_error(
                "Reflect.deleteProperty target must be an object",
            ));
        };
        function.accessors.borrow_mut().remove(&key);
        function.properties.borrow_mut().remove(&key);
        return Ok(Value::Boolean(true));
    }
    let Some(object) = require_object_target(&target) else {
        return Err(JsError::type_error(
            "Reflect.deleteProperty target must be an object",
        ));
    };
    let (present, non_configurable) = {
        let borrowed = object.borrow();
        (
            borrowed.has(&key),
            borrowed
                .attributes
                .get(&key)
                .is_some_and(|attributes| !attributes.configurable),
        )
    };
    if !present {
        return Ok(Value::Boolean(true));
    }
    if non_configurable {
        return Ok(Value::Boolean(false));
    }
    // @trace REQ-BAOJS-014 an own accessor key is removed from its own table.
    object.borrow_mut().remove_own_key(&key);
    Ok(Value::Boolean(true))
}

fn reflect_get(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if require_object_target(&target).is_none() && !target.is_callable() {
        return Err(JsError::type_error("Reflect.get target must be an object"));
    }
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    let receiver = arguments.get(2).cloned().unwrap_or(target.clone());
    value_get_property(vm, &target, &key, &receiver)
}

fn reflect_get_own_property_descriptor(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.getOwnPropertyDescriptor target must be an object",
        ));
    }
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    get_own_property_descriptor_value(vm, &target, &key)
}

fn reflect_get_prototype_of(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.getPrototypeOf target must be an object",
        ));
    }
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_get_prototype_of(vm, Some(&target), &[]);
    }
    Ok(target.prototype_of_value())
}

fn reflect_has(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if require_object_target(&target).is_none() && !target.is_callable() {
        return Err(JsError::type_error("Reflect.has target must be an object"));
    }
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    if let Some(object) = require_object_target(&target)
        && matches!(
            object.borrow().collection.as_ref(),
            Some(CollectionSlot::Proxy(_))
        )
    {
        return proxy_has(vm, Some(&Value::Object(object)), &[key_to_value(&key)]);
    }
    Ok(Value::Boolean(has_property(&target, &key)?))
}

fn reflect_is_extensible(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.isExtensible target must be an object",
        ));
    }
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_is_extensible(vm, Some(&target), &[]);
    }
    Ok(Value::Boolean(is_value_extensible(&target)))
}

fn reflect_own_keys(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.ownKeys target must be an object",
        ));
    }
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_own_keys(vm, Some(&target), &[]);
    }
    let keys = own_property_keys_trap_aware(vm, &target)?;
    array_from_keys(vm, keys)
}

fn reflect_prevent_extensions(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.preventExtensions target must be an object",
        ));
    }
    if let Some(object) = require_object_target(&target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_prevent_extensions(vm, Some(&target), &[]);
    }
    prevent_extensions_value(&target)?;
    Ok(Value::Boolean(true))
}

fn reflect_set(vm: &mut Vm, _this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    let target_is_object = matches!(
        target,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    );
    if !target_is_object {
        return Err(JsError::type_error("Reflect.set target must be an object"));
    }
    let key = vm.to_property_key(arguments.get(1).unwrap_or(&Value::Undefined))?;
    let value = arguments.get(2).cloned().unwrap_or(Value::Undefined);
    let receiver = arguments.get(3).cloned().unwrap_or(target.clone());
    Ok(Value::Boolean(set_property_trap_aware(
        vm, &target, &key, value, &receiver,
    )?))
}

fn reflect_set_prototype_of(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let target = arguments.first().cloned().unwrap_or(Value::Undefined);
    if !value_is_object_like(&target) {
        return Err(JsError::type_error(
            "Reflect.setPrototypeOf target must be an object",
        ));
    }
    let prototype = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    if !matches!(prototype, Value::Null) && !value_is_object_like(&prototype) {
        return Err(JsError::type_error(
            "Reflect.setPrototypeOf proto must be an object or null",
        ));
    }
    Ok(Value::Boolean(set_prototype_of_value(
        vm, &target, &prototype,
    )?))
}

/// @trace REQ-BAOJS-006 §9.5.2 [[SetPrototypeOf]] with its invariants.
fn proxy_set_prototype_of(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(object)) = this else {
        return Err(JsError::type_error(
            "Proxy [[SetPrototypeOf]] called on incompatible receiver",
        ));
    };
    let proxy = proxy_slots_or_none(&object).ok_or_else(|| {
        JsError::type_error("Proxy [[SetPrototypeOf]] called on incompatible receiver")
    })?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'setPrototypeOf' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(&proxy)?;
    let proto = arguments.first().cloned().unwrap_or(Value::Undefined);
    let proto_value = match &proto {
        Value::Null => None,
        Value::Object(o) => Some(PrototypeValue::Object(o.clone())),
        Value::WeakObject(weak) => {
            Some(PrototypeValue::Object(weak.upgrade().ok_or_else(|| {
                JsError::internal("weak reference is dead")
            })?))
        }
        Value::Function(function) => Some(PrototypeValue::Function(function.clone())),
        _ => {
            return Err(JsError::type_error(
                "setPrototypeOf proto must be an object or null",
            ));
        }
    };
    let Some(trap) = proxy_trap(vm, &proxy.handler, "setPrototypeOf")? else {
        // §9.5.2 step 6.1: no trap => target.[[SetPrototypeOf]](proto) through
        // the shared internal method.
        return set_prototype_of_trap_aware(vm, &target, &proto);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(&trap, handler, vec![target.clone(), proto.clone()])?;
    let boolean_trap_result = trap_result.to_boolean();
    if !boolean_trap_result {
        return Ok(Value::Boolean(false));
    }
    // §9.5.2 steps 11-14: a true result requires a non-extensible target's
    // current prototype to already equal the requested prototype; an
    // extensible target is left unchanged (the trap authorises, it never
    // mutates the target).
    if !target_is_extensible(vm, &target)? {
        let current = get_prototype_of_trap_aware(vm, &target)?;
        let same = match (
            PrototypeValue::from_value(&proto),
            PrototypeValue::from_value(&current),
        ) {
            (None, None) => matches!(proto, Value::Null) && matches!(current, Value::Null),
            (Some(left), Some(right)) => left.same(&right),
            _ => false,
        };
        if !same {
            return Err(JsError::type_error(
                "'setPrototypeOf' trap result must match the target's prototype for a non-extensible target",
            ));
        }
    }
    Ok(Value::Boolean(boolean_trap_result))
}

fn set_prototype_of_trap_aware(
    vm: &mut Vm,
    target: &Value,
    prototype: &Value,
) -> Result<Value, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_set_prototype_of(vm, Some(target), &[prototype.clone()]);
    }
    Ok(Value::Boolean(set_prototype_of_value(
        vm, target, prototype,
    )?))
}

fn require_object_target(value: &Value) -> Option<ObjectRef> {
    match value {
        Value::Object(object) => Some(object.clone()),
        Value::WeakObject(weak) => weak.upgrade(),
        _ => None,
    }
}

fn value_has_property(vm: &mut Vm, target: &Value, key: &PropertyKey) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return Ok(proxy_has(vm, Some(target), &[key_to_value(key)])?.to_boolean());
    }
    has_property(target, key)
}

/// @trace REQ-BAOJS-005 §12.3.7.3 `super.x` on a proxy base runs the `get`
/// trap with the original receiver.
pub(crate) fn proxy_get_with_receiver(
    vm: &mut Vm,
    proxy: &ProxyObject,
    key: &PropertyKey,
    receiver: &Value,
) -> Result<Value, JsError> {
    proxy_get(vm, proxy, key, receiver)
}

/// @trace REQ-BAOJS-006 §13.5.1 the delete operator's trap-facing key value.
pub(crate) fn key_to_value_public(key: &PropertyKey) -> Value {
    key_to_value(key)
}

/// @trace REQ-BAOJS-006 §9.5.8 the single VM entry the interpreter's `GetProp`
/// / `GetElem` / `SuperProp` paths use for a proxy receiver: the `get` trap
/// runs with the proxy itself as the receiver (§9.5.8 step 8).
pub(crate) fn proxy_get_value(
    vm: &mut Vm,
    value: &Value,
    key: &PropertyKey,
) -> Result<Value, JsError> {
    let Some(object) = value.as_object() else {
        return value.get_property(key);
    };
    let proxy = proxy_slots_or_none(&object)
        .ok_or_else(|| JsError::internal("proxy get dispatch lost its slot"))?;
    proxy_get(vm, &proxy, key, value)
}

/// @trace REQ-BAOJS-006 §26.1.5 / §9.5.8 Reflect.get: proxy-aware `[[Get]]`
/// with a receiver. The trap-absent path is the ordinary data-property read;
/// the trap-present path is `proxy_get`.
fn value_get_property(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
    receiver: &Value,
) -> Result<Value, JsError> {
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return proxy_get(vm, &proxy, key, receiver);
    }
    // @trace REQ-BAOJS-014 OrdinaryGet against the receiver: an own accessor
    // getter (object literal, class instance/static, or an inherited one) is
    // invoked with `receiver`; data properties keep the plain lookup.
    vm.ordinary_get_with_receiver(target, key, receiver)
}

/// @trace REQ-BAOJS-006 §9.5.8 [[Get]] with its invariants: the VM-aware
/// counterpart of `proxy_get_property` in `value.rs`, which can only run the
/// trap-absent path (no VM is in hand there).
fn proxy_get(
    vm: &mut Vm,
    proxy: &ProxyObject,
    key: &PropertyKey,
    receiver: &Value,
) -> Result<Value, JsError> {
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'get' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "get")? else {
        // §9.5.8 step 4: no `get` trap => target.[[Get]](P, Receiver).
        return value_get_property(vm, &target, key, receiver);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(
        &trap,
        handler,
        vec![target.clone(), key_to_value(key), receiver.clone()],
    )?;
    // §9.5.8 steps 10-12: a non-configurable, non-writable target data
    // property must be reported with the same value; a non-configurable
    // accessor with no getter must report undefined. targetDesc comes from the
    // shared internal [[GetOwnProperty]] (nested Proxy target traps run).
    let target_desc = get_own_property_descriptor_internal(vm, &target, key)?;
    if let Some(target_desc) = target_desc {
        match target_desc {
            OwnDescriptor::Data {
                value: expected,
                writable: false,
                configurable: false,
                ..
            } => {
                if !trap_result.same_value(&expected) {
                    return Err(JsError::type_error(
                        "'get' trap must report the target's non-writable, non-configurable property value",
                    ));
                }
            }
            OwnDescriptor::Accessor {
                get: None,
                configurable: false,
                ..
            } => {
                if !matches!(trap_result, Value::Undefined) {
                    return Err(JsError::type_error(
                        "'get' trap must report undefined for a non-configurable target accessor without a getter",
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(trap_result)
}

/// @trace REQ-BAOJS-006 §9.5.9 [[Set]] with its invariants: the VM-aware
/// counterpart of `Value::set_property`'s fail-closed present-trap arm.
pub(crate) fn proxy_set_value(
    vm: &mut Vm,
    target_value: &Value,
    key: &PropertyKey,
    value: &Value,
    receiver: &Value,
) -> Result<bool, JsError> {
    let Some(object) = require_object_target(target_value) else {
        return Err(JsError::type_error("Reflect.set target must be an object"));
    };
    let proxy = proxy_slots_or_none(&object)
        .ok_or_else(|| JsError::internal("Reflect.set proxy dispatch lost its slot"))?;
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'set' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(&proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "set")? else {
        return ordinary_set_with_receiver(vm, &target, key, value, receiver);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(
        &trap,
        handler,
        vec![
            target.clone(),
            key_to_value(key),
            value.clone(),
            receiver.clone(),
        ],
    )?;
    if !trap_result.to_boolean() {
        return Ok(false);
    }
    // §9.5.9 steps 10-16: targetDesc is read through the shared internal
    // [[GetOwnProperty]] (nested Proxy target traps run).
    let target_desc = get_own_property_descriptor_internal(vm, &target, key)?;
    match target_desc {
        None => {
            if !target_is_extensible(vm, &target)? {
                return Err(JsError::type_error(
                    "'set' trap cannot create a property on a non-extensible target",
                ));
            }
        }
        Some(OwnDescriptor::Data {
            value: expected,
            writable: false,
            configurable: false,
            ..
        }) => {
            if !value.same_value(&expected) {
                return Err(JsError::type_error(
                    "'set' trap must preserve a non-configurable, non-writable target property value",
                ));
            }
        }
        Some(OwnDescriptor::Accessor {
            set: None,
            configurable: false,
            ..
        }) => {
            return Err(JsError::type_error(
                "'set' trap must report a non-configurable target accessor without a setter as writable=false",
            ));
        }
        Some(_) => {}
    }
    Ok(true)
}

/// @trace REQ-BAOJS-006 §10.1.9.2 OrdinarySet, data-property face (accessors
/// do not exist in this engine). The prototype walk recurses through the
/// trap-aware [[GetPrototypeOf]] and hands the final write to the receiver's
/// [[DefineOwnProperty]]: a proxy receiver dispatches `proxy_define_property`
/// so its trap, target writability and invariants are never bypassed.
fn ordinary_set_with_receiver(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
    value: &Value,
    receiver: &Value,
) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_set_value(vm, target, key, value, receiver);
    }
    // @trace REQ-BAOJS-014 §10.1.9.2 OrdinarySetWithOwnDescriptor: when the
    // first own property on the chain is an accessor, run its setter with the
    // receiver (a missing setter leaves the write unperformed).
    if let Some(accessor) = vm.own_accessor_on_chain(target, key)? {
        let Some(setter) = accessor.set else {
            return Ok(false);
        };
        vm.call_sync(&setter, receiver.clone(), vec![value.clone()])?;
        return Ok(true);
    }
    let own_attributes = own_attributes(target, key);
    let Some(attributes) = own_attributes else {
        let Some(parent) = vm.prototype_of_trap_aware(target)? else {
            // §10.1.9.2 step 2.c: default writable data descriptor.
            return receiver_define_value(vm, receiver, key, value);
        };
        if let Some(object) = require_object_target(&parent)
            && proxy_slots_or_none(&object).is_some()
        {
            return proxy_set_value(vm, &parent, key, value, receiver);
        }
        return ordinary_set_with_receiver(vm, &parent, key, value, receiver);
    };
    if !attributes.writable {
        return Ok(false);
    }
    receiver_define_value(vm, receiver, key, value)
}

/// @trace REQ-BAOJS-006 §10.1.9.2 step 3: Receiver.[[DefineOwnProperty]](P,
/// { [[Value]]: V } or the full data descriptor for a fresh property). A proxy
/// receiver runs the same shared descriptor internal operation as every other
/// define path.
fn receiver_define_value(
    vm: &mut Vm,
    receiver: &Value,
    key: &PropertyKey,
    value: &Value,
) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(receiver)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        let existing = proxy_get_property_descriptor_internal(vm, &proxy, key)?;
        let descriptor = match existing {
            None => DescriptorInput {
                value: Some(value.clone()),
                writable: Some(true),
                enumerable: Some(true),
                configurable: Some(true),
                get: None,
                set: None,
            },
            Some(OwnDescriptor::Data {
                writable: false, ..
            }) => return Ok(false),
            Some(OwnDescriptor::Accessor { .. }) => return Ok(false),
            Some(OwnDescriptor::Data { .. }) => DescriptorInput {
                value: Some(value.clone()),
                writable: None,
                enumerable: None,
                configurable: None,
                get: None,
                set: None,
            },
        };
        return proxy_define_property(vm, &proxy, key, &descriptor);
    }
    match receiver {
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => {
            receiver_define_ordinary(receiver, key, value)
        }
        _ => Ok(false),
    }
}

fn receiver_define_ordinary(
    receiver: &Value,
    key: &PropertyKey,
    value: &Value,
) -> Result<bool, JsError> {
    match receiver {
        Value::Object(object) => {
            let (present, writable, extensible) = {
                let borrowed = object.borrow();
                (
                    borrowed.has(key),
                    borrowed
                        .attributes
                        .get(key)
                        .is_none_or(|attributes| attributes.writable),
                    borrowed.extensible,
                )
            };
            if present {
                if !writable {
                    return Ok(false);
                }
            } else if !extensible {
                return Ok(false);
            }
            crate::gc::note_value(value);
            object.borrow_mut().set(key.clone(), value.clone())?;
            Ok(true)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak reference is dead"))?;
            receiver_define_ordinary(&Value::Object(object), key, value)
        }
        Value::Function(function) => {
            let (present, writable) = {
                let attributes = function.attributes.borrow();
                let properties = function.properties.borrow();
                let accessors = function.accessors.borrow();
                (
                    properties.contains_key(key) || accessors.contains_key(key),
                    attributes
                        .get(key)
                        .is_none_or(|attributes| attributes.writable),
                )
            };
            if present && !writable {
                return Ok(false);
            }
            crate::gc::note_value(value);
            function.accessors.borrow_mut().remove(key);
            function
                .properties
                .borrow_mut()
                .insert(key.clone(), value.clone());
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn property_descriptor_object(
    vm: &mut Vm,
    value: Option<Value>,
    writable: Option<bool>,
    enumerable: Option<bool>,
    configurable: Option<bool>,
) -> Result<Value, JsError> {
    let descriptor = JsObject::new_with_prototype(Some(vm.realm_object_prototype()));
    crate::gc::register_object(&descriptor);
    {
        let mut borrowed = descriptor.borrow_mut();
        if let Some(value) = value {
            borrowed.set(PropertyKey::from_str("value"), value)?;
        }
        if let Some(writable) = writable {
            borrowed.set(PropertyKey::from_str("writable"), Value::Boolean(writable))?;
        }
        if let Some(enumerable) = enumerable {
            borrowed.set(
                PropertyKey::from_str("enumerable"),
                Value::Boolean(enumerable),
            )?;
        }
        if let Some(configurable) = configurable {
            borrowed.set(
                PropertyKey::from_str("configurable"),
                Value::Boolean(configurable),
            )?;
        }
    }
    Ok(Value::Object(descriptor))
}

/// @trace REQ-BAOJS-006 §10.1.9.2 receiver-aware Set dispatch shared by
/// `Reflect.set` and Array.prototype.push: a proxy target runs `proxy_set_value`,
/// every other object-like target runs the ordinary algorithm. Functions are
/// object-like values (§6.1.7) and stay Value-dispatched.
fn set_property_trap_aware(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
    value: Value,
    receiver: &Value,
) -> Result<bool, JsError> {
    if let Some(object) = require_object_target(target)
        && proxy_slots_or_none(&object).is_some()
    {
        return proxy_set_value(vm, target, key, &value, receiver);
    }
    ordinary_set_with_receiver(vm, target, key, &value, receiver)
}

/// @trace REQ-BAOJS-006 own-property attribute view for Object/WeakObject/
/// Function holders (the shapes that can sit on a prototype chain).
fn own_attributes(value: &Value, key: &PropertyKey) -> Option<PropertyAttributes> {
    match value {
        Value::Object(object) => {
            let borrowed = object.borrow();
            borrowed.has(key).then(|| {
                borrowed
                    .attributes
                    .get(key)
                    .copied()
                    .unwrap_or(PropertyAttributes::ordinary())
            })
        }
        Value::WeakObject(weak) => weak
            .upgrade()
            .and_then(|object| own_attributes(&Value::Object(object), key)),
        Value::Function(function) => (function.accessors.borrow().contains_key(key)
            || function.properties.borrow().contains_key(key))
        .then(|| {
            function
                .attributes
                .borrow()
                .get(key)
                .copied()
                .unwrap_or(PropertyAttributes::ordinary())
        }),
        _ => None,
    }
}

/// @trace REQ-BAOJS-006 §9.5.x the trap-facing key argument. A Symbol-keyed
/// trap receives the Symbol primitive itself (§9.5.8 step 8 passes `P`
/// unchanged), never its printed form.
fn key_to_value(key: &PropertyKey) -> Value {
    match key {
        PropertyKey::Index(index) => Value::String(JsString::from_str(&index.to_string())),
        PropertyKey::Name(name) => Value::String(name.clone()),
        PropertyKey::Symbol(symbol) => Value::Symbol(symbol.clone()),
    }
}

fn key_to_string(key: &PropertyKey) -> JsString {
    match key {
        PropertyKey::Index(index) => JsString::from_str(&index.to_string()),
        PropertyKey::Name(name) => name.clone(),
        PropertyKey::Symbol(symbol) => JsString::from_str(&format!("{symbol:?}")),
    }
}

fn create_list_from_array_like(vm: &mut Vm, value: &Value) -> Result<Vec<Value>, JsError> {
    if !value_is_object_like(value) {
        return Err(JsError::type_error(
            "CreateListFromArrayLike requires an object",
        ));
    }
    let length_value = vm.get_property_trap_aware(value, &PropertyKey::from_str("length"))?;
    let length = vm.to_length(&length_value)?;
    if length > 1_000_000 {
        return Err(JsError::range(
            "argument list exceeds the supported capacity",
        ));
    }
    let mut values = Vec::with_capacity(length as usize);
    for index in 0..length {
        let key = PropertyKey::Index(
            u32::try_from(index).map_err(|_| JsError::range("argument index overflow"))?,
        );
        values.push(vm.get_property_trap_aware(value, &key)?);
    }
    Ok(values)
}

fn to_property_descriptor(
    value: &Value,
) -> Result<(Option<Value>, Option<bool>, Option<bool>, Option<bool>), JsError> {
    let Some(object) = value.as_object() else {
        return Err(JsError::type_error("property descriptor must be an object"));
    };
    let borrowed = object.borrow();
    let read_boolean = |name: &str| -> Result<Option<bool>, JsError> {
        match borrowed.get(&PropertyKey::from_str(name)) {
            None | Some(Value::Undefined) => Ok(None),
            Some(other) => Ok(Some(other.to_boolean())),
        }
    };
    let value = borrowed.get(&PropertyKey::from_str("value"));
    let writable = read_boolean("writable")?;
    let enumerable = read_boolean("enumerable")?;
    let configurable = read_boolean("configurable")?;
    Ok((value, writable, enumerable, configurable))
}

fn is_prototype_of(prototype: Option<PrototypeValue>, value: &Value) -> bool {
    let Some(candidate) = prototype else {
        return false;
    };
    let mut current = value.prototype_of();
    let mut depth = 0usize;
    while let Some(prototype) = current {
        if prototype.same(&candidate) {
            return true;
        }
        current = match prototype {
            PrototypeValue::Object(object) => object.borrow().prototype.clone(),
            PrototypeValue::Function(function) => function.proto.borrow().clone(),
        };
        depth += 1;
        if depth > 100 {
            return false;
        }
    }
    false
}

fn get_own_property_descriptor_internal(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
) -> Result<Option<OwnDescriptor>, JsError> {
    if let Some(object) = require_object_target(target)
        && let Some(proxy) = proxy_slots_or_none(&object)
    {
        return proxy_get_property_descriptor_internal(vm, &proxy, key);
    }
    ordinary_own_descriptor(target, key)
}

/// @trace REQ-BAOJS-028 shared `[[GetOwnProperty]]` enumerability query used
/// by object spread (CopyDataProperties §13.2.5.6 step 6.c.i): ordinary
/// descriptors and nested Proxy trap chains use the same internal operation.
pub(crate) fn own_property_enumerable(
    vm: &mut Vm,
    target: &Value,
    key: &PropertyKey,
) -> Result<bool, JsError> {
    Ok(get_own_property_descriptor_internal(vm, target, key)?
        .is_some_and(|descriptor| descriptor.enumerable()))
}

fn proxy_get_property_descriptor(
    vm: &mut Vm,
    proxy: &ProxyObject,
    key: &PropertyKey,
) -> Result<Value, JsError> {
    match proxy_get_property_descriptor_internal(vm, proxy, key)? {
        Some(descriptor) => descriptor_to_js_object(vm, descriptor),
        None => Ok(Value::Undefined),
    }
}

/// @trace REQ-BAOJS-006 §9.5.5 [[GetOwnProperty]] for one Proxy: the trap
/// result is completed with `CompletePropertyDescriptor` and validated by
/// `IsCompatiblePropertyDescriptor` against the target's [[GetOwnProperty]]
/// through the shared internal method. Trap order follows the spec: the trap
/// runs first; on a non-undefined result targetDesc and targetIsExtensible are
/// read before ToPropertyDescriptor(trapResult); on an undefined result the
/// target descriptor is read first and extensibility is consulted only when a
/// configurable target property exists.
fn proxy_get_property_descriptor_internal(
    vm: &mut Vm,
    proxy: &ProxyObject,
    key: &PropertyKey,
) -> Result<Option<OwnDescriptor>, JsError> {
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'getOwnPropertyDescriptor' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(proxy)?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "getOwnPropertyDescriptor")? else {
        // §9.5.5 step 6.1: no trap => target.[[GetOwnProperty]](P).
        return get_own_property_descriptor_internal(vm, &target, key);
    };
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let trap_result = vm.call_sync(&trap, handler, vec![target.clone(), key_to_value(key)])?;
    if matches!(trap_result, Value::Undefined) {
        let target_desc = get_own_property_descriptor_internal(vm, &target, key)?;
        let Some(target_desc) = target_desc else {
            return Ok(None);
        };
        if !target_desc.configurable() {
            return Err(JsError::type_error(
                "'getOwnPropertyDescriptor' trap cannot report a non-configurable target property as non-existent",
            ));
        }
        if !target_is_extensible(vm, &target)? {
            return Err(JsError::type_error(
                "'getOwnPropertyDescriptor' trap cannot report a property as non-existent on a non-extensible target",
            ));
        }
        return Ok(None);
    }
    if !value_is_object_like(&trap_result) {
        return Err(JsError::type_error(
            "'getOwnPropertyDescriptor' trap must return an object or undefined",
        ));
    }
    let target_desc = get_own_property_descriptor_internal(vm, &target, key)?;
    let extensible = target_is_extensible(vm, &target)?;
    let descriptor = to_property_descriptor_input(vm, &trap_result)?;
    let complete = descriptor.complete_own_descriptor();
    if !is_compatible_complete_descriptor(extensible, &complete, target_desc.as_ref()) {
        return Err(JsError::type_error(
            "'getOwnPropertyDescriptor' trap result is incompatible with the target",
        ));
    }
    if !complete.configurable() && target_desc.as_ref().is_none_or(OwnDescriptor::configurable) {
        return Err(JsError::type_error(
            "'getOwnPropertyDescriptor' trap reported non-configurability for a configurable or missing target property",
        ));
    }
    if !complete.configurable()
        && let (
            OwnDescriptor::Data {
                writable: false, ..
            },
            Some(OwnDescriptor::Data {
                writable: true,
                configurable: false,
                ..
            }),
        ) = (&complete, target_desc.as_ref())
    {
        return Err(JsError::type_error(
            "'getOwnPropertyDescriptor' trap reported non-configurable and non-writable for a writable target property",
        ));
    }
    Ok(Some(complete))
}

fn proxy_define_property(
    vm: &mut Vm,
    proxy: &ProxyObject,
    key: &PropertyKey,
    descriptor_input: &DescriptorInput,
) -> Result<bool, JsError> {
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'defineProperty' on a revoked proxy",
        ));
    }
    let target = proxy_target_value(proxy)?;
    let handler = proxy
        .handler
        .clone()
        .ok_or_else(|| JsError::internal("live proxy has no handler"))?;
    let Some(trap) = proxy_trap(vm, &proxy.handler, "defineProperty")? else {
        // §9.5.6 step 9.1: no trap => target.[[DefineOwnProperty]](P, Desc).
        return define_own_property_value(vm, &target, key, descriptor_input);
    };
    let from_descriptor = descriptor_input_to_js_object(vm, descriptor_input)?;
    let trap_result = vm.call_sync(
        &trap,
        handler,
        vec![target.clone(), key_to_value(key), from_descriptor],
    )?;
    if !trap_result.to_boolean() {
        return Ok(false);
    }
    // §9.5.6 steps 11-16: targetDesc is read through the shared internal
    // [[GetOwnProperty]] and targetIsExtensible through the trap-aware
    // [[IsExtensible]] (a nested Proxy target runs its own traps and
    // invariants). The trap's present fields are checked as a partial
    // descriptor (`IsCompatiblePropertyDescriptor`).
    let target_desc = get_own_property_descriptor_internal(vm, &target, key)?;
    let extensible = target_is_extensible(vm, &target)?;
    if !is_compatible_partial_descriptor(extensible, descriptor_input, target_desc.as_ref()) {
        return Err(JsError::type_error(
            "'defineProperty' trap result is incompatible with the target",
        ));
    }
    if target_desc.is_none() && descriptor_input.configurable == Some(false) {
        return Err(JsError::type_error(
            "'defineProperty' trap result cannot make a non-existent property non-configurable",
        ));
    }
    if descriptor_input.configurable == Some(false)
        && target_desc.as_ref().is_none_or(OwnDescriptor::configurable)
    {
        return Err(JsError::type_error(
            "'defineProperty' trap reported non-configurability for a configurable or missing target property",
        ));
    }
    if descriptor_input.writable == Some(false)
        && matches!(
            target_desc.as_ref(),
            Some(OwnDescriptor::Data {
                writable: true,
                configurable: false,
                ..
            })
        )
    {
        // §9.5.6: a non-configurable writable target data property cannot be
        // reported non-writable by a true defineProperty trap result.
        return Err(JsError::type_error(
            "'defineProperty' trap reported non-configurable and non-writable for a writable target property",
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod collection_proxy_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{Error, HostHooks, execute_with_host};

    struct Recording(Rc<RefCell<Vec<String>>>);
    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, Error> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        execute_with_host(source, Box::new(Recording(lines.clone())))?;
        Ok(lines.borrow().clone())
    }

    fn expect(source: &str, expected: &[&str]) {
        match run(source) {
            Ok(lines) => {
                let expected: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
                assert_eq!(lines, expected, "source:\n{source}");
            }
            Err(error) => panic!("expected success, got {error}; source:\n{source}"),
        }
    }

    fn throws(source: &str) {
        assert!(run(source).is_err(), "expected throw; source:\n{source}");
    }

    // ---------- Map ----------

    #[test]
    fn map_basic() {
        expect(
            r#"
            var m = new Map();
            console.log(m.size);
            console.log(m.set("a", 1) === m);
            console.log(m.size);
            console.log(m.get("a"));
            console.log(m.has("a"));
            console.log(m.delete("a"));
            console.log(m.size);
            console.log(m.get("a") === undefined);
            m.clear();
            console.log(m.size);
            "#,
            &["0", "true", "1", "1", "true", "true", "0", "true", "0"],
        );
    }

    #[test]
    fn map_nan_key() {
        expect(
            r#"
            var m = new Map();
            m.set(NaN, "n");
            console.log(m.get(NaN));
            console.log(m.has(NaN));
            console.log(m.size);
            "#,
            &["n", "true", "1"],
        );
    }

    #[test]
    fn map_zero_key_canonicalizes() {
        expect(
            r#"
            var m = new Map();
            m.set(-0, "z");
            console.log(m.get(0));
            var k = m.keys().next().value;
            console.log(1 / k);
            "#,
            &["z", "Infinity"],
        );
    }

    #[test]
    fn map_insertion_order_and_readd() {
        expect(
            r#"
            var m = new Map();
            m.set("a", 1);
            m.set("b", 2);
            m.set("c", 3);
            m.delete("b");
            m.set("b", 4);
            var it = m.keys();
            console.log(it.next().value);
            console.log(it.next().value);
            console.log(it.next().value);
            console.log(it.next().done);
            "#,
            &["a", "c", "b", "true"],
        );
    }

    #[test]
    fn map_constructor_iterable() {
        expect(
            r#"
            var m = new Map([["a", 1], ["b", 2]]);
            console.log(m.size);
            console.log(m.get("a"));
            console.log(m.get("b"));
            m.set("a", 9);
            console.log(m.size);
            "#,
            &["2", "1", "2", "2"],
        );
    }

    #[test]
    fn map_foreach() {
        expect(
            r#"
            var m = new Map();
            m.set("a", 1);
            m.set("b", 2);
            var out = "";
            m.forEach(function (v, k, map) {
                out = out + k + ":" + v + ",";
            });
            console.log(out);
            "#,
            &["a:1,b:2,"],
        );
    }

    #[test]
    fn map_iterator_protocol() {
        expect(
            r#"
            var m = new Map();
            m.set("x", 7);
            var p = m.entries().next().value;
            console.log(p[0]);
            console.log(p[1]);
            console.log(m.keys().next().done === false);
            "#,
            &["x", "7", "true"],
        );
    }

    #[test]
    fn map_empty_iterator_done() {
        expect(
            r#"
            var m = new Map();
            console.log(m.keys().next().done);
            "#,
            &["true"],
        );
    }

    #[test]
    fn map_symbol_iterator_is_entries() {
        expect(
            r#"
            var m = new Map();
            console.log(typeof Symbol.iterator);
            console.log(m[Symbol.iterator] === m.entries);
            "#,
            &["symbol", "true"],
        );
    }

    #[test]
    fn map_tostringtag() {
        expect(
            r#"
            var m = new Map();
            console.log(m[Symbol.toStringTag]);
            "#,
            &["Map"],
        );
    }

    // ---------- Set ----------

    #[test]
    fn set_basic() {
        expect(
            r#"
            var s = new Set();
            console.log(s.size);
            console.log(s.add("a") === s);
            s.add("a");
            console.log(s.size);
            console.log(s.has("a"));
            console.log(s.delete("a"));
            console.log(s.size);
            console.log(s.delete("a"));
            "#,
            &["0", "true", "1", "true", "true", "0", "false"],
        );
    }

    #[test]
    fn set_samevaluezero() {
        expect(
            r#"
            var s = new Set();
            s.add(NaN);
            s.add(NaN);
            console.log(s.size);
            console.log(s.has(NaN));
            s.add(-0);
            console.log(s.size);
            console.log(s.has(0));
            "#,
            &["1", "true", "2", "true"],
        );
    }

    #[test]
    fn set_insertion_order() {
        expect(
            r#"
            var s = new Set();
            s.add(1);
            s.add(2);
            s.add(3);
            s.delete(2);
            s.add(2);
            var it = s.values();
            console.log(it.next().value);
            console.log(it.next().value);
            console.log(it.next().value);
            console.log(it.next().done);
            "#,
            &["1", "3", "2", "true"],
        );
    }

    #[test]
    fn set_entries_pair() {
        expect(
            r#"
            var s = new Set();
            s.add("x");
            var p = s.entries().next().value;
            console.log(p[0]);
            console.log(p[1]);
            "#,
            &["x", "x"],
        );
    }

    #[test]
    fn set_keys_is_values() {
        expect(
            r#"
            var s = new Set();
            console.log(s.keys === s.values);
            console.log(s.values === s[Symbol.iterator]);
            "#,
            &["true", "true"],
        );
    }

    #[test]
    fn set_constructor_iterable() {
        expect(
            r#"
            var s = new Set([1, 1, 2, 3]);
            console.log(s.size);
            console.log(s.has(2));
            "#,
            &["3", "true"],
        );
    }

    #[test]
    fn set_constructor_string() {
        expect(
            r#"
            var s = new Set("ab");
            console.log(s.size);
            "#,
            &["2"],
        );
    }

    #[test]
    fn set_foreach() {
        expect(
            r#"
            var s = new Set();
            s.add(10);
            s.add(20);
            var out = "";
            s.forEach(function (v) {
                out = out + v + ",";
            });
            console.log(out);
            "#,
            &["10,20,"],
        );
    }

    // ---------- Weak collections ----------

    #[test]
    fn weakmap_basic() {
        expect(
            r#"
            var k = {};
            var wm = new WeakMap();
            console.log(wm.set(k, 5) === wm);
            console.log(wm.get(k));
            console.log(wm.has(k));
            console.log(wm.delete(k));
            console.log(wm.get(k) === undefined);
            console.log(wm.has(k));
            "#,
            &["true", "5", "true", "true", "true", "false"],
        );
    }

    #[test]
    fn weakmap_primitive_key() {
        expect(
            r#"
            var wm = new WeakMap();
            try {
                wm.set(1, 2);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            console.log(wm.get(1) === undefined);
            console.log(wm.has(1));
            console.log(wm.delete(1));
            "#,
            &["true", "true", "false", "false"],
        );
    }

    #[test]
    fn weakset_basic() {
        expect(
            r#"
            var k = {};
            var ws = new WeakSet();
            console.log(ws.add(k) === ws);
            console.log(ws.has(k));
            console.log(ws.delete(k));
            console.log(ws.has(k));
            "#,
            &["true", "true", "true", "false"],
        );
    }

    #[test]
    fn weakset_primitive_member() {
        expect(
            r#"
            var ws = new WeakSet();
            try {
                ws.add(1);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            console.log(ws.has(1));
            console.log(ws.delete(1));
            "#,
            &["true", "false", "false"],
        );
    }

    #[test]
    fn weakref_basic() {
        expect(
            r#"
            var t = {};
            var wr = new WeakRef(t);
            console.log(wr.deref() === t);
            "#,
            &["true"],
        );
    }

    #[test]
    fn weakref_primitive_target_throws() {
        throws(r#"new WeakRef(1);"#);
    }

    #[test]
    fn weakref_tostringtag() {
        expect(
            r#"
            var wr = new WeakRef({});
            console.log(wr[Symbol.toStringTag]);
            "#,
            &["WeakRef"],
        );
    }

    // ---------- Proxy / Reflect ----------

    #[test]
    fn proxy_basic_reflect() {
        expect(
            r#"
            var t = {a: 1};
            var p = new Proxy(t, {});
            console.log(Reflect.get(p, "a"));
            console.log(Reflect.has(p, "a"));
            console.log(Reflect.ownKeys(p).length);
            console.log(Reflect.ownKeys(p)[0]);
            console.log(Reflect.getOwnPropertyDescriptor(p, "a").value);
            console.log(Reflect.getPrototypeOf(p) === Object.prototype);
            console.log(Reflect.isExtensible(p));
            "#,
            &["1", "true", "1", "a", "1", "true", "true"],
        );
    }

    #[test]
    fn proxy_direct_property_trap_absent() {
        expect(
            r#"
            var t = {x: 5};
            var p = new Proxy(t, {});
            console.log(p.x);
            p.x = 9;
            console.log(t.x);
            "#,
            &["5", "9"],
        );
    }

    #[test]
    fn proxy_get_set_traps() {
        expect(
            r#"
            var seen = 0;
            var t = {a: 1};
            var p = new Proxy(t, {
                get: function (target, property, receiver) {
                    seen = seen + 1;
                    return property === "a" ? 42 : target[property];
                },
                set: function (target, property, value, receiver) {
                    target[property] = value + 10;
                    return true;
                }
            });
            console.log(Reflect.get(p, "a"));
            console.log(seen);
            console.log(Reflect.set(p, "b", 5));
            console.log(t.b);
            "#,
            &["42", "1", "true", "15"],
        );
    }

    #[test]
    fn proxy_has_trap() {
        expect(
            r#"
            var t = {a: 1};
            var p = new Proxy(t, {
                has: function (target, property) {
                    return property === "b";
                }
            });
            console.log(Reflect.has(p, "a"));
            console.log(Reflect.has(p, "b"));
            "#,
            &["false", "true"],
        );
    }

    #[test]
    fn proxy_ownkeys_duplicate_throws() {
        throws(
            r#"
            var t = {};
            var p = new Proxy(t, {
                ownKeys: function () {
                    return ["a", "a"];
                }
            });
            Reflect.ownKeys(p);
        "#,
        );
    }

    #[test]
    fn proxy_ownkeys_nonextensible_missing_throws() {
        throws(
            r#"
            var t = {a: 1};
            Reflect.preventExtensions(t);
            var p = new Proxy(t, {
                ownKeys: function () {
                    return [];
                }
            });
            Reflect.ownKeys(p);
        "#,
        );
    }

    #[test]
    fn proxy_get_invariant_nonwritable_throws() {
        throws(
            r#"
            var t = {};
            Reflect.defineProperty(t, "x", {value: 1, writable: false, configurable: false});
            var p = new Proxy(t, {
                get: function () {
                    return 2;
                }
            });
            Reflect.get(p, "x");
        "#,
        );
    }

    #[test]
    fn proxy_get_invariant_matching_ok() {
        expect(
            r#"
            var t = {};
            Reflect.defineProperty(t, "x", {value: 1, writable: false, configurable: false});
            var p = new Proxy(t, {
                get: function () {
                    return 1;
                }
            });
            console.log(Reflect.get(p, "x"));
            "#,
            &["1"],
        );
    }

    #[test]
    fn proxy_set_invariant_nonwritable_throws() {
        throws(
            r#"
            var t = {};
            Reflect.defineProperty(t, "x", {value: 1, writable: false, configurable: false});
            var p = new Proxy(t, {
                set: function () {
                    return true;
                }
            });
            Reflect.set(p, "x", 2);
        "#,
        );
    }

    #[test]
    fn proxy_getprototypeof_trap_nonobject_throws() {
        throws(
            r#"
            var p = new Proxy({}, {
                getPrototypeOf: function () {
                    return 1;
                }
            });
            Reflect.getPrototypeOf(p);
        "#,
        );
    }

    #[test]
    fn proxy_getprototypeof_nonextensible_mismatch_throws() {
        throws(
            r#"
            var t = {};
            Reflect.preventExtensions(t);
            var p = new Proxy(t, {
                getPrototypeOf: function () {
                    return {};
                }
            });
            Reflect.getPrototypeOf(p);
        "#,
        );
    }

    #[test]
    fn proxy_isextensible_mismatch_throws() {
        throws(
            r#"
            var p = new Proxy({}, {
                isExtensible: function () {
                    return false;
                }
            });
            Reflect.isExtensible(p);
        "#,
        );
    }

    #[test]
    fn proxy_preventextensions_forces_nonextensible() {
        // ECMA-262 §9.5.4 step 11: a true trap result requires the target to
        // already be non-extensible. An extensible target therefore throws a
        // TypeError, and the trap result never forces extensibility.
        throws(
            r#"
            var t = {};
            var p = new Proxy(t, {
                preventExtensions: function () {
                    return true;
                }
            });
            Reflect.preventExtensions(p);
            "#,
        );
        expect(
            r#"
            var t = {};
            var p = new Proxy(t, {
                preventExtensions: function () {
                    return true;
                }
            });
            try {
                Reflect.preventExtensions(p);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            console.log(Reflect.isExtensible(t));

            var t2 = {};
            Reflect.preventExtensions(t2);
            var p2 = new Proxy(t2, {
                preventExtensions: function () {
                    return true;
                }
            });
            console.log(Reflect.preventExtensions(p2));
            console.log(Reflect.isExtensible(t2));
            "#,
            &["true", "true", "true", "false"],
        );
    }

    #[test]
    fn proxy_setprototypeof_nonextensible_mismatch_throws() {
        throws(
            r#"
            var t = {};
            Reflect.preventExtensions(t);
            var p = new Proxy(t, {
                setPrototypeOf: function () {
                    return true;
                }
            });
            Reflect.setPrototypeOf(p, {});
        "#,
        );
    }

    #[test]
    fn proxy_defineproperty_nonextensible_add_throws() {
        throws(
            r#"
            var t = {};
            Reflect.preventExtensions(t);
            var p = new Proxy(t, {
                defineProperty: function () {
                    return true;
                }
            });
            Reflect.defineProperty(p, "x", {value: 1});
        "#,
        );
    }

    #[test]
    fn proxy_getownpropertydescriptor_nonconfigurable_missing_throws() {
        throws(
            r#"
            var t = {};
            Reflect.defineProperty(t, "x", {value: 1, configurable: false});
            var p = new Proxy(t, {
                getOwnPropertyDescriptor: function () {
                    return undefined;
                }
            });
            Reflect.getOwnPropertyDescriptor(p, "x");
        "#,
        );
    }

    #[test]
    fn proxy_revocable_and_revoke() {
        expect(
            r#"
            var r = Proxy.revocable({}, {});
            console.log(typeof r.proxy);
            console.log(typeof r.revoke);
            console.log(Reflect.get(r.proxy, "x") === undefined);
            r.revoke();
            try {
                Reflect.get(r.proxy, "x");
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            r.revoke();
            console.log("ok");
            "#,
            &["object", "function", "true", "true", "ok"],
        );
    }

    #[test]
    fn proxy_revoked_target_throws() {
        throws(
            r#"
            var r = Proxy.revocable({}, {});
            r.revoke();
            new Proxy(r.proxy, {});
        "#,
        );
    }

    #[test]
    fn proxy_constructor_validation() {
        throws(r#"new Proxy(1, {});"#);
        throws(r#"new Proxy({}, 2);"#);
        throws(r#"Proxy({}, {});"#);
    }

    #[test]
    fn proxy_no_prototype() {
        expect(
            r#"
            console.log(typeof Proxy.prototype);
            "#,
            &["undefined"],
        );
    }

    #[test]
    fn reflect_apply() {
        expect(
            r#"
            console.log(Reflect.apply(function (a, b) {
                return a + b;
            }, null, [2, 3]));
            try {
                Reflect.apply(1, null, []);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["5", "true"],
        );
    }

    #[test]
    fn reflect_construct() {
        expect(
            r#"
            function C(x) {
                this.x = x;
            }
            var o = Reflect.construct(C, [7]);
            console.log(o.x);
            console.log(o instanceof C);
            function D() {}
            var o2 = Reflect.construct(C, [1], D);
            console.log(o2 instanceof D);
            console.log(o2 instanceof C);
            try {
                Reflect.construct(1, []);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["7", "true", "true", "false", "true"],
        );
    }

    #[test]
    fn reflect_defineproperty() {
        expect(
            r#"
            var o = {};
            console.log(Reflect.defineProperty(o, "x", {value: 5}));
            console.log(o.x);
            console.log(Reflect.defineProperty(o, "x", {value: 6, writable: false}));
            console.log(o.x);
            try {
                Reflect.defineProperty(1, "x", {});
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["true", "5", "false", "5", "true"],
        );
    }

    #[test]
    fn reflect_getownpropertydescriptor() {
        expect(
            r#"
            var d = Reflect.getOwnPropertyDescriptor({a: 1}, "a");
            console.log(d.value);
            console.log(d.writable);
            console.log(d.enumerable);
            console.log(d.configurable);
            console.log(Reflect.getOwnPropertyDescriptor({a: 1}, "z") === undefined);
            "#,
            &["1", "true", "true", "true", "true"],
        );
    }

    #[test]
    fn reflect_getprototypeof() {
        expect(
            r#"
            console.log(Reflect.getPrototypeOf({}) === Object.prototype);
            console.log(Reflect.getPrototypeOf(Object.prototype) === null);
            try {
                Reflect.getPrototypeOf(1);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["true", "true", "true"],
        );
    }

    #[test]
    fn reflect_has() {
        expect(
            r#"
            console.log(Reflect.has({a: 1}, "a"));
            console.log(Reflect.has({a: 1}, "b"));
            try {
                Reflect.has(1, "a");
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["true", "false", "true"],
        );
    }

    #[test]
    fn reflect_isextensible() {
        expect(
            r#"
            var o = {};
            console.log(Reflect.isExtensible(o));
            Reflect.preventExtensions(o);
            console.log(Reflect.isExtensible(o));
            try {
                Reflect.isExtensible(1);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["true", "false", "true"],
        );
    }

    #[test]
    fn reflect_ownkeys() {
        expect(
            r#"
            var o = {b: 1, a: 2};
            var ks = Reflect.ownKeys(o);
            console.log(ks.length);
            var hasA = ks[0] === "a" || ks[1] === "a";
            console.log(hasA);
            try {
                Reflect.ownKeys(1);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["2", "true", "true"],
        );
    }

    #[test]
    fn reflect_preventextensions() {
        expect(
            r#"
            var o = {};
            console.log(Reflect.preventExtensions(o));
            console.log(Reflect.isExtensible(o));
            "#,
            &["true", "false"],
        );
    }

    #[test]
    fn reflect_set() {
        expect(
            r#"
            var o = {};
            console.log(Reflect.set(o, "x", 5));
            console.log(o.x);
            console.log(Reflect.set(o, "x", 6, {}));
            console.log(o.x);
            try {
                Reflect.set(1, "x", 5);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["true", "5", "true", "5", "true"],
        );
        expect(
            r#"
            var o = {};
            var receiver = {};
            console.log(Reflect.set(o, "x", 6, receiver));
            console.log(o.x);
            console.log(receiver.x);
            "#,
            &["true", "undefined", "6"],
        );
    }

    #[test]
    fn reflect_setprototypeof() {
        expect(
            r#"
            var proto = {greet: function () {
                return "hi";
            }};
            var o = {};
            console.log(Reflect.setPrototypeOf(o, proto));
            console.log(o.greet());
            console.log(Reflect.setPrototypeOf(o, null));
            try {
                Reflect.setPrototypeOf(o, 1);
            } catch (e) {
                console.log(e instanceof TypeError);
            }
            "#,
            &["true", "hi", "true", "true"],
        );
    }

    #[test]
    fn reflect_deleteproperty() {
        expect(
            r#"
            var o = {a: 1};
            console.log(Reflect.deleteProperty(o, "a"));
            console.log(Reflect.has(o, "a"));
            var o2 = {};
            Reflect.defineProperty(o2, "x", {value: 1, configurable: false});
            console.log(Reflect.deleteProperty(o2, "x"));
            "#,
            &["true", "false", "false"],
        );
    }

    #[test]
    fn map_and_set_constructors_require_new() {
        throws(r#"Map();"#);
        throws(r#"Set();"#);
        throws(r#"WeakMap();"#);
        throws(r#"WeakSet();"#);
        throws(r#"WeakRef({});"#);
    }

    // -----------------------------------------------------------------------
    // @trace REQ-BAOJS-002 ITERATION-PROTOCOL suite. Each test is an
    // end-to-end script: the real Symbol primitive, the lazy iterator
    // protocol (GetIterator/IteratorNext/IteratorClose), generator
    // delegation and the close-on-abrupt-completion lowering.
    // -----------------------------------------------------------------------

    /// Symbol is a real ES2020 primitive: `typeof` is "symbol", identity is by
    /// internal id (not description), and `new Symbol()` is a TypeError.
    #[test]
    fn symbol_foundation_typeof_identity_and_constructor_guard() {
        expect(
            r#"
            var a = Symbol("x");
            var b = Symbol("x");
            console.log(typeof a);
            console.log(a === b);
            console.log(a === a);
            console.log(a.description);
            console.log(typeof Symbol.iterator);
            "#,
            &["symbol", "false", "true", "x", "symbol"],
        );
        throws(r#"new Symbol();"#);
    }

    /// `yield*` delegates lazily: the inner generator's `next()` runs one step
    /// per outer resume, never an eager snapshot of the whole sequence.
    #[test]
    fn yield_lazy_delegation_not_eager_snapshot() {
        expect(
            r#"
            var log = "";
            function* inner() {
                log = log + "i1,";
                yield 1;
                log = log + "i2,";
                yield 2;
                log = log + "i3,";
            }
            function* outer() {
                log = log + "before,";
                yield* inner();
                log = log + "after,";
            }
            var g = outer();
            log = log + "created,";
            console.log(g.next().value);
            log = log + "step1,";
            console.log(g.next().value);
            log = log + "step2,";
            console.log(g.next().done);
            log = log + "done";
            console.log(log);
            "#,
            &[
                "1",
                "2",
                "true",
                "created,before,i1,step1,i2,step2,i3,after,done",
            ],
        );
    }

    /// Breaking out of a `for-of` over a generator runs the generator's
    /// `finally` block through iterator `return()` exactly once.
    #[test]
    fn yield_delegate_calls_iterator_return_on_abrupt_break() {
        expect(
            r#"
            var log = "";
            function* inner() {
                try {
                    yield 1;
                    yield 2;
                    yield 3;
                } finally {
                    log = log + "inner-finally";
                }
            }
            function* outer() {
                yield* inner();
                log = log + "outer-after";
            }
            var g = outer();
            console.log(g.next().value);
            console.log(g.next().done);
            console.log(log);
            console.log(g.next().value);
            console.log(g.next().done);
            console.log(log);
            "#,
            &["1", "false", "", "3", "true", "inner-finallyouter-after"],
        );
        expect(
            r#"
            var log = "";
            function* inner() {
                try {
                    yield 1;
                    yield 2;
                    yield 3;
                } finally {
                    log = log + "inner-finally";
                }
            }
            function* outer() {
                yield* inner();
                log = log + "outer-after";
            }
            var g = outer();
            console.log(g.next().value);
            console.log(g.next().value);
            console.log(g.next().value);
            console.log(g.next().done);
            console.log(log);
            "#,
            &["1", "2", "3", "true", "inner-finallyouter-after"],
        );
    }

    /// A `for-of` loop that throws inside its body closes the iterator (the
    /// generator's `finally` runs) before the exception propagates.
    #[test]
    fn yield_delegate_calls_iterator_throw_on_abrupt_throw() {
        expect(
            r#"
            var log = "";
            function* gen() {
                try {
                    yield 1;
                    yield 2;
                } finally {
                    log = log + "gen-finally,";
                }
            }
            try {
                for (var v of gen()) {
                    if (v === 1) { throw "stop"; }
                }
            } catch (e) {
                log = log + "caught:" + e;
            }
            console.log(log);
            "#,
            &["gen-finally,caught:stop"],
        );
    }

    /// `for-of` consumes an Array through the iterator protocol (one `next()`
    /// per element), not through an eager index snapshot.
    #[test]
    fn for_of_calls_getiterator_and_iteratorstep() {
        expect(
            r#"
            var arr = [10, 20, 30];
            var out = "";
            for (var v of arr) { out = out + v + ","; }
            console.log(out);
            var total = 0;
            for (const x of [1, 2, 3, 4]) { total += x; }
            console.log(total);
            var destructured = "";
            for (const [a, b] of [[1, 2], [3, 4]]) { destructured = destructured + (a + b) + ","; }
            console.log(destructured);
            "#,
            &["10,20,30,", "10", "3,7,"],
        );
    }

    /// A custom iterable object (its own `Symbol.iterator`) is driven by the
    /// real protocol; `break` closes it through `return()`.
    #[test]
    fn for_of_iterator_close_on_break() {
        expect(
            r#"
            var log = "";
            var iterable = {};
            iterable[Symbol.iterator] = function() {
                var i = 0;
                return {
                    next: function() { i = i + 1; return {value: i, done: i > 5}; },
                    return: function() { log = log + "closed"; return {}; }
                };
            };
            for (var v of iterable) {
                if (v === 2) { break; }
            }
            console.log(log);
            "#,
            &["closed"],
        );
    }

    /// A throw inside a `for-of` body closes the iterator before re-throwing.
    #[test]
    fn for_of_iterator_close_on_throw() {
        expect(
            r#"
            var log = "";
            var iterable = {};
            iterable[Symbol.iterator] = function() {
                var i = 0;
                return {
                    next: function() { i = i + 1; return {value: i, done: i > 5}; },
                    return: function() { log = log + "closed,"; return {}; }
                };
            };
            try {
                for (var v of iterable) {
                    if (v === 1) { throw "boom"; }
                }
            } catch (e) {
                log = log + "caught:" + e;
            }
            console.log(log);
            "#,
            &["closed,caught:boom"],
        );
    }

    /// `for await (… of …)` iterates an async-iterable object: each `next()`
    /// yields a promise of an IteratorResult, awaited one step at a time.
    #[test]
    fn for_await_of_over_async_iterable() {
        expect(
            r#"
            var seen = "";
            var asyncIterable = {};
            asyncIterable[Symbol.asyncIterator] = function() {
                var i = 0;
                return {
                    next: function() {
                        i = i + 1;
                        var done = i > 3;
                        return Promise.resolve({value: i, done: done});
                    }
                };
            };
            async function run() {
                for await (var v of asyncIterable) {
                    seen = seen + v + ",";
                }
                return seen;
            }
            run().then(function(r) { console.log(r); });
            "#,
            &["1,2,3,"],
        );
    }

    /// A generator object is itself an iterable: its `[Symbol.iterator]`
    /// returns the same object (`this`), so `for-of` and spread-style
    /// consumption work on it directly.
    #[test]
    fn generator_object_symbol_iterator_returns_self() {
        expect(
            r#"
            function* g() { yield 1; yield 2; }
            var it = g();
            console.log(it[Symbol.iterator]() === it);
            var out = "";
            for (var v of it) { out = out + v + ","; }
            console.log(out);
            "#,
            &["true", "1,2,"],
        );
    }

    /// `Array.prototype[Symbol.iterator]` is the lazy Array iterator: `next()`
    /// advances one element per call and the iterator is `Iterable` itself.
    #[test]
    fn array_symbol_iterator_is_lazy() {
        expect(
            r#"
            var arr = [7, 8, 9];
            var it = arr[Symbol.iterator]();
            console.log(typeof arr[Symbol.iterator]);
            console.log(it.next().value);
            console.log(it.next().value);
            console.log(it.next().value);
            console.log(it.next().done);
            console.log(it[Symbol.iterator]() === it);
            "#,
            &["function", "7", "8", "9", "true", "true"],
        );
    }

    #[test]
    fn array_push_returns_new_length() {
        expect(
            r#"
            var arr = [];
            console.log(arr.push(1));
            console.log(arr.push(2, 3));
            console.log(arr.length);
            console.log(arr[0] + "," + arr[1] + "," + arr[2]);
            var like = { length: 1, 0: "a" };
            console.log(Array.prototype.push.call(like, "b"));
            console.log(like[1]);
            "#,
            &["1", "3", "3", "1,2,3", "2", "b"],
        );
    }

    #[test]
    fn array_join_holes_undefined_null_empty() {
        expect(
            r#"
            var sparse = [1, , 3];
            console.log(sparse.join("-"));
            console.log([undefined, null, "x"].join(","));
            console.log([1, 2, 3].join());
            console.log([].join(","));
            "#,
            &["1--3", ",,x", "1,2,3", ""],
        );
    }
}

// ===== 5.3 wave integration tests (PROXY/COLLECTIONS/REGEXP) =====
#[cfg(test)]
mod proxy_semantic_53 {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{Error, ErrorKind, HostHooks, execute_with_host};

    struct Recording(Rc<RefCell<Vec<String>>>);

    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, Error> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        execute_with_host(source, Box::new(Recording(lines.clone())))?;
        Ok(lines.borrow().clone())
    }

    fn expect(source: &str, expected: &[&str]) {
        match run(source) {
            Ok(lines) => {
                let expected: Vec<String> =
                    expected.iter().map(|line| (*line).to_owned()).collect();
                assert_eq!(lines, expected);
            }
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    #[allow(dead_code)]
    fn fails(source: &str, kind: ErrorKind) {
        match run(source) {
            Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind, "{error}"),
        }
    }

    // PROXY-SEMANTIC: §9.5.12 the `apply` trap receives (target, thisArg,
    // argsArray) and its return value is the call result.
    #[test]
    fn proxy_apply_trap_dispatches() {
        expect(
            "var log = ''; \
             var target = function (a, b) { return a + b; }; \
             var proxy = new Proxy(target, { apply: function (t, thisArg, args) { log = args[0] + ',' + args[1]; return 99; } }); \
             console.log(proxy(1, 2)); console.log(log);",
            &["99", "1,2"],
        );
    }

    // PROXY-SEMANTIC: §9.5.12 step 7.1 — a trap-absent call delegates to the
    // target's [[Call]] with the receiver and arguments unchanged.
    #[test]
    fn proxy_apply_trap_absent_delegates() {
        expect(
            "var target = function (a) { return this.base + a; }; \
             var proxy = new Proxy(target, {}); \
             var o = { base: 40, f: proxy }; \
             console.log(o.f(2));",
            &["42"],
        );
    }

    // PROXY-SEMANTIC: §12.5.5 typeof of a callable proxy is "function".
    #[test]
    fn proxy_typeof_and_callable() {
        expect(
            "var callable = new Proxy(function () { return 1; }, {}); \
             var plain = new Proxy({}, {}); \
             console.log(typeof callable); console.log(typeof plain); console.log(callable());",
            &["function", "object", "1"],
        );
    }

    // PROXY-SEMANTIC: §9.5.13 the `construct` trap drives `new`.
    #[test]
    fn proxy_construct_trap_dispatches() {
        expect(
            "var target = function C(v) { this.v = v; }; \
             var proxy = new Proxy(target, { construct: function (t, args, newTarget) { return { via: 'trap', arg: args[0] }; } }); \
             var instance = new proxy(7); \
             console.log(instance.via); console.log(instance.arg);",
            &["trap", "7"],
        );
    }

    // PROXY-SEMANTIC: §9.5.13 step 8.1 — a trap-absent construct runs the
    // target's [[Construct]] (instance rooted at target.prototype).
    #[test]
    fn proxy_construct_trap_absent_delegates() {
        expect(
            "function C(v) { this.v = v; } C.prototype.kind = 'C'; \
             var proxy = new Proxy(C, {}); \
             var instance = new proxy(5); \
             console.log(instance.v); console.log(instance.kind); console.log(instance instanceof C);",
            &["5", "C", "true"],
        );
    }

    // PROXY-SEMANTIC: §13.5.1 delete on a proxy routes deleteProperty, and a
    // reported delete of a non-configurable target key is the invariant
    // TypeError (caught here).
    #[test]
    fn proxy_delete_trap_and_invariant() {
        expect(
            "var target = { a: 1 }; \
             var proxy = new Proxy(target, { deleteProperty: function (t, key) { delete t[key]; return true; } }); \
             console.log(delete proxy.a); console.log('a' in target); \
             var frozen = { b: 2 }; Reflect.preventExtensions(frozen); \
             var proxy2 = new Proxy(frozen, { deleteProperty: function () { return true; } }); \
             try { delete proxy2.b; } catch (e) { console.log(e instanceof TypeError); }",
            &["true", "false", "true"],
        );
    }

    // PROXY-SEMANTIC: §9.5.10 delete of an ordinary non-configurable property
    // in sloppy mode reports false; in strict mode it is a TypeError.
    #[test]
    fn delete_ordinary_nonconfigurable_sloppy_false() {
        expect(
            "var o = {}; \
             console.log(delete o.missing); var x = { y: 1 }; console.log(delete x.y); console.log('y' in x);",
            &["true", "true", "false"],
        );
        // strict-mode delete of a non-configurable (frozen) property throws.
        expect(
            "'use strict'; function tag(s) { return s; } var t = tag`x`; \
             try { delete t[0]; } catch (e) { console.log(e instanceof TypeError); }",
            &["true"],
        );
    }

    // PROXY-SEMANTIC: §9.5.7 has trap invariants — reporting a
    // non-configurable own target property as absent throws.
    #[test]
    fn proxy_has_invariant_throws() {
        expect(
            "var target = {}; \
             var proxy = new Proxy(target, { has: function () { return false; } }); \
             console.log('x' in proxy); \
             var fixed = {}; \
             Reflect.defineProperty(fixed, 'z', { value: 1, configurable: false }); \
             var fixedProxy = new Proxy(fixed, { has: function () { return false; } }); \
             try { 'z' in fixedProxy; } catch (e) { console.log(e instanceof TypeError); }",
            &["false", "true"],
        );
    }

    // PROXY-SEMANTIC: §9.5.8 get trap on the VM property path (`proxy.x`).
    #[test]
    fn proxy_get_trap_on_vm_path() {
        expect(
            "var target = { a: 1 }; \
             var proxy = new Proxy(target, { get: function (t, key) { return key === 'a' ? 10 : t[key]; } }); \
             console.log(proxy.a); console.log(proxy['a']);",
            &["10", "10"],
        );
    }

    // PROXY-SEMANTIC: §9.5.9 set trap on the VM property path.
    #[test]
    fn proxy_set_trap_on_vm_path() {
        expect(
            "var log = ''; var target = {}; \
             var proxy = new Proxy(target, { set: function (t, key, value) { t[key] = value * 2; log = key; return true; } }); \
             proxy.n = 4; console.log(target.n); console.log(log);",
            &["8", "n"],
        );
    }

    // PROXY-SEMANTIC: §9.5.11 ownKeys trap result with a Symbol key survives
    // Reflect.ownKeys as a Symbol primitive.
    #[test]
    fn proxy_ownkeys_symbol_key_preserved() {
        expect(
            "var sym = Symbol('s'); \
             var proxy = new Proxy({}, { ownKeys: function () { return ['a', sym]; } }); \
             var keys = Reflect.ownKeys(proxy); \
             console.log(keys.length); console.log(keys[0]); console.log(typeof keys[1]); console.log(keys[1] === sym);",
            &["2", "a", "symbol", "true"],
        );
    }

    // PROXY-SEMANTIC: §9.5.11 duplicate trap keys are the invariant TypeError.
    #[test]
    fn proxy_ownkeys_duplicate_throws() {
        expect(
            "var proxy = new Proxy({}, { ownKeys: function () { return ['a', 'a']; } }); \
             try { Reflect.ownKeys(proxy); } catch (e) { console.log(e instanceof TypeError); }",
            &["true"],
        );
    }

    // PROXY-SEMANTIC: §26.2.2.1.1 the revoker is idempotent and every trap
    // after revocation is a TypeError.
    #[test]
    fn proxy_revoker_idempotent_and_post_revoke_type_error() {
        expect(
            "var r = Proxy.revocable({ a: 1 }, {}); r.revoke(); r.revoke(); \
             try { r.proxy.a; } catch (e) { console.log(e instanceof TypeError); } \
             try { r.proxy.a = 1; } catch (e) { console.log(e instanceof TypeError); } \
             console.log('ok');",
            &["true", "true", "ok"],
        );
    }

    // PROXY-SEMANTIC: §26.2.2.1.1 revoker called on a foreign receiver throws.
    #[test]
    fn proxy_revoker_wrong_receiver_throws() {
        expect(
            "var r = Proxy.revocable({}, {}); var f = r.revoke; var other = {}; \
             try { f.call(other); } catch (e) { console.log(e instanceof TypeError); }",
            &["true"],
        );
    }

    // PROXY-SEMANTIC: §12.10.4 instanceof with a proxy RHS runs the target's
    // prototype lookup.
    #[test]
    fn proxy_instanceof_rhs() {
        expect(
            "function C() {} var proxy = new Proxy(C, {}); \
             console.log(new C() instanceof proxy); console.log({} instanceof proxy);",
            &["true", "false"],
        );
    }

    // PROXY-SEMANTIC: §9.5.1 getPrototypeOf trap reached through Reflect.
    #[test]
    fn proxy_getprototypeof_trap_53() {
        expect(
            "var base = { tag: 'base' }; \
             var proxy = new Proxy({}, { getPrototypeOf: function () { return base; } }); \
             console.log(Reflect.getPrototypeOf(proxy) === base);",
            &["true"],
        );
    }
}

#[cfg(test)]
mod collections_semantic_53 {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{Error, HostHooks, execute_with_host};

    struct Recording(Rc<RefCell<Vec<String>>>);

    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, Error> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        execute_with_host(source, Box::new(Recording(lines.clone())))?;
        Ok(lines.borrow().clone())
    }

    fn expect(source: &str, expected: &[&str]) {
        match run(source) {
            Ok(lines) => {
                let expected: Vec<String> =
                    expected.iter().map(|line| (*line).to_owned()).collect();
                assert_eq!(lines, expected);
            }
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    // COLLECTIONS-SEMANTIC: §23.1.5.2 the Map iterator's [[Prototype]] chain
    // reaches %IteratorPrototype% (observable through `[Symbol.iterator]`
    // answering the receiver).
    #[test]
    fn map_set_iterator_prototype_chain() {
        expect(
            "var m = new Map([['k', 'v']]); var it = m.entries(); \
             console.log(it[Symbol.iterator]() === it); \
             var s = new Set([1]); var sit = s.values(); \
             console.log(sit[Symbol.iterator]() === sit);",
            &["true", "true"],
        );
    }

    // COLLECTIONS-SEMANTIC: a Map/Set constructor consumes a user-defined
    // @@iterator (not only the built-in collection shapes).
    #[test]
    fn custom_iterable_in_map_and_set_constructor() {
        expect(
            "var iterable = {}; \
             iterable[Symbol.iterator] = function () { \
               var n = 0; \
               return { next: function () { n = n + 1; return n <= 2 ? { value: [n, n * 10], done: false } : { value: undefined, done: true }; } }; \
             }; \
             var m = new Map(iterable); console.log(m.get(1)); console.log(m.get(2)); \
             var values = {}; \
             values[Symbol.iterator] = function () { var n = 0; return { next: function () { n = n + 1; return n <= 2 ? { value: n, done: false } : { value: undefined, done: true }; } }; }; \
             var s = new Set(values); console.log(s.has(1)); console.log(s.has(2));",
            &["10", "20", "true", "true"],
        );
    }

    // COLLECTIONS-SEMANTIC: §23.2.3.1 Set.add keeps insertion order and
    // SameValueZero identity (NaN equals NaN, -0 normalises to +0).
    #[test]
    fn set_same_value_zero_and_order() {
        expect(
            "var s = new Set(); s.add(NaN); s.add(NaN); s.add(-0); s.add(0); \
             console.log(s.size); var out = ''; s.forEach(function (v) { out = out + '|' + v; }); console.log(out);",
            &["2", "|NaN|0"],
        );
    }

    // COLLECTIONS-SEMANTIC: §23.1.3.6 Map.get uses SameValueZero.
    #[test]
    fn map_get_same_value_zero() {
        expect(
            "var m = new Map(); m.set(NaN, 'nan'); m.set(-0, 'zero'); \
             console.log(m.get(NaN)); console.log(m.get(0));",
            &["nan", "zero"],
        );
    }

    // COLLECTIONS-SEMANTIC: a WeakMap never keeps its key alive — observable
    // as: the key is only weakly held, so after dropping the strong edge the
    // engine reports no entry. This engine exposes no direct liveness probe,
    // so the test pins the observable weak-identity contract (distinct keys
    // with the same shape stay distinct) plus the constructor contract.
    #[test]
    fn weakmap_weak_identity_and_constructor() {
        expect(
            "var a = {}; var b = {}; var m = new WeakMap([[a, 'a']]); \
             console.log(m.get(a)); console.log(m.get(b)); console.log(m.has(b)); \
             var ref = new WeakRef(a); console.log(ref.deref() === a);",
            &["a", "undefined", "false", "true"],
        );
    }

    // COLLECTIONS-SEMANTIC: §23.3.3 / §23.4.3 the weak constructors reject a
    // non-object key with the specified TypeError.
    #[test]
    fn weak_collections_reject_primitive_keys() {
        expect(
            "var m = new WeakMap(); try { m.set(1, 2); } catch (e) { console.log(e instanceof TypeError); } \
             var s = new WeakSet(); try { s.add('x'); } catch (e) { console.log(e instanceof TypeError); }",
            &["true", "true"],
        );
    }

    // COLLECTIONS-SEMANTIC: §23.1.5.2.1 the Map iterator interleaves with
    // mutation exactly as the entry-list snapshot semantics require.
    #[test]
    fn map_iterator_observes_live_map() {
        expect(
            "var m = new Map([['a', 1], ['b', 2]]); var it = m.entries(); \
             console.log(it.next().value[0]); m.delete('b'); m.set('c', 3); \
             console.log(it.next().value[0]);",
            &["a", "c"],
        );
    }

    // COLLECTIONS-SEMANTIC: a Symbol-keyed entry is a distinct key
    // (Map/Set use SameValueZero over the primitive, and Symbol identity is
    // its internal id).
    #[test]
    fn map_symbol_keys() {
        expect(
            "var s1 = Symbol('x'); var s2 = Symbol('x'); var m = new Map(); \
             m.set(s1, 'first'); m.set(s2, 'second'); \
             console.log(m.get(s1)); console.log(m.get(s2)); console.log(m.size);",
            &["first", "second", "2"],
        );
    }
}

#[cfg(test)]
mod regexp_semantic_53 {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{Error, ErrorKind, HostHooks, execute_with_host};

    struct Recording(Rc<RefCell<Vec<String>>>);

    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, Error> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        execute_with_host(source, Box::new(Recording(lines.clone())))?;
        Ok(lines.borrow().clone())
    }

    fn expect(source: &str, expected: &[&str]) {
        match run(source) {
            Ok(lines) => {
                let expected: Vec<String> =
                    expected.iter().map(|line| (*line).to_owned()).collect();
                assert_eq!(lines, expected);
            }
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    fn fails(source: &str, kind: ErrorKind) {
        match run(source) {
            Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind, "{error}"),
        }
    }

    // REGEXP-SEMANTIC: the constructor compiles a pattern+flags pair and the
    // instance exposes source/flags/lastIndex.
    #[test]
    fn constructor_source_flags_last_index() {
        expect(
            "var re = new RegExp('a', 'gi'); console.log(re.source); console.log(re.flags); console.log(re.global); console.log(re.sticky); console.log(re.lastIndex);",
            &["a", "gi", "true", "false", "0"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.5.5 an empty pattern reports "(?:)" as source.
    #[test]
    fn empty_pattern_source() {
        expect(
            "var re = new RegExp(''); console.log(re.source);",
            &["(?:)"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.3.1 a RegExp first argument without flags is
    // returned unchanged; with flags it is re-compiled.
    #[test]
    fn constructor_from_regexp_argument() {
        expect(
            "var source = /a/g; console.log(new RegExp(source) === source); console.log(RegExp(source) === source); \
             var copy = new RegExp(source, 'i'); console.log(copy.source); console.log(copy.flags);",
            &["false", "true", "a", "i"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.3.2.1 exec projects the match array (group 0, the
    // capture groups, unmatched groups as undefined).
    #[test]
    fn exec_match_result_shape() {
        expect(
            "var re = /(a)(b)?/; var m = re.exec('xa'); \
             console.log(m[0]); console.log(m[1]); console.log(m[2]); console.log(m.length); console.log(m.index === undefined); \
             console.log(m.index); console.log(m.input);",
            &["a", "a", "undefined", "3", "false", "1", "xa"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.3.2.1 a failed exec yields null.
    #[test]
    fn exec_failed_returns_null() {
        expect("var re = /z/; console.log(re.exec('abc'));", &["null"]);
    }

    // REGEXP-SEMANTIC: §21.2.3.2.1 the g flag advances lastIndex and resets on
    // failure.
    #[test]
    fn exec_global_advances_last_index() {
        expect(
            "var re = /a/g; var input = 'aba'; \
             re.exec(input); console.log(re.lastIndex); rev = re.exec(input); console.log(rev.index === undefined ? -1 : 0, re.lastIndex); re.exec(input); console.log(re.lastIndex);",
            &["1", "0 3", "0"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.3.2.3 test projects exec to a boolean and mutates
    // lastIndex identically.
    #[test]
    fn test_boolean_and_last_index() {
        expect(
            "var re = /a/g; console.log(re.test('aa')); console.log(re.lastIndex); console.log(re.test('aa')); console.log(re.lastIndex); console.log(re.test('aa')); console.log(re.lastIndex);",
            &["true", "1", "true", "2", "false", "0"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.3.2.1 a non-global/sticky instance leaves
    // lastIndex untouched.
    #[test]
    fn non_global_leaves_last_index_alone() {
        expect(
            "var re = /a/; re.lastIndex = 5; re.exec('ba'); console.log(re.lastIndex);",
            &["5"],
        );
    }

    // REGEXP-SEMANTIC: invalid pattern and flags are the specified
    // SyntaxError (catchable as a SyntaxError object).
    #[test]
    fn invalid_pattern_and_flags_syntax_error() {
        expect(
            "try { new RegExp('('); } catch (e) { console.log(e instanceof SyntaxError); } \
             try { new RegExp('a', 'gg'); } catch (e) { console.log(e instanceof SyntaxError); } \
             try { new RegExp('a', 'uv'); } catch (e) { console.log(e instanceof SyntaxError); }",
            &["true", "true", "true"],
        );
        fails("new RegExp('(');", ErrorKind::Parse);
    }

    // REGEXP-SEMANTIC: §21.2.6.1 a literal allocates a fresh instance per
    // evaluation and supports the same exec/lastIndex contract.
    #[test]
    fn regexp_literal_fresh_instance() {
        expect(
            "function make() { return /x/g; } var a = make(); var b = make(); \
             console.log(a === b); console.log(a.test('x')); console.log(a.lastIndex); console.log(b.lastIndex);",
            &["false", "true", "1", "0"],
        );
    }

    // REGEXP-SEMANTIC: §21.2.6.1 a sticky (`y`) literal anchors at lastIndex.
    #[test]
    fn sticky_anchors_at_last_index() {
        expect(
            "var re = /a/y; console.log(re.test('ba')); re.lastIndex = 1; console.log(re.test('ba'));",
            &["false", "true"],
        );
    }
}
