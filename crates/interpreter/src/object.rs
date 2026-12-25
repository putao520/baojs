//! Ordinary-object and array storage. @trace REQ-PURE-015 adds the
//! [[Prototype]] link (prototype-chain property lookup lives in `value.rs`,
//! which owns the chain walk) and prototype-aware constructors used by the
//! object-model slice. @trace REQ-BAOJS-014 user-visible accessor properties
//! (getters/setters) live in the separate `accessors` table; the [[Get]] /
//! [[Set]] accessor dispatch is executed by the VM because invoking a getter
//! or setter requires running bytecode.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::error::JsError;
use crate::number;
use crate::string::JsString;
use crate::value::{BindingCellRef, JsFunction, Value};

/// @trace REQ-BAOJS-003 @trace REQ-BAOJS-006 the internal-slot payload of a
/// collection or proxy object. It is carried by `JsObject::collection` rather
/// than an `ObjectKind` variant so every existing exhaustive `ObjectKind`
/// match keeps its meaning: a collection is an ordinary object for the
/// property model (own property table + [[Prototype]] chain) and only its
/// internal slots differ.
#[derive(Clone, Debug)]
pub enum CollectionSlot {
    /// §23.1 Map: insertion-ordered `[[MapData]]` list of key/value records.
    /// Keys and values are strong edges (traced by the GC).
    Map(MapObject),
    /// §23.2 Set: insertion-ordered `[[SetData]]` list of values.
    Set(SetObject),
    /// §23.3 WeakMap: entries keyed by a weakly held object. Values are
    /// strong edges; keys are not (a weak map never keeps its key alive).
    WeakMap(WeakMapObject),
    /// §23.4 WeakSet: weakly held member list.
    WeakSet(WeakSetObject),
    /// §25.4 WeakRef: a weak handle to one target object.
    WeakRef(WeakRefObject),
    /// §9.5 Proxy: target and handler internal slots, plus the revocation
    /// flag.
    Proxy(ProxyObject),
    /// §23.1.5.1 Map Iterator internal slots.
    MapIterator(MapIteratorObject),
    /// §23.2.5.1 Set Iterator internal slots.
    SetIterator(SetIteratorObject),
    /// @trace REQ-BAOJS-002 §22.1.5.1 Array Iterator internal slots (lazy).
    ArrayIterator(ArrayIteratorObject),
    /// @trace REQ-BAOJS-002 §21.1.5.1 String Iterator internal slots (lazy).
    StringIterator(StringIteratorObject),
    /// @trace REQ-BAOJS-004 §21.2.3 [[RegExpMatcher]]/[[OriginalSource]]/
    /// [[OriginalFlags]]. `lastIndex` stays an ordinary own data property
    /// (writable, non-enumerable, non-configurable), so the instance state is
    /// fully observable through the property model.
    RegExp(RegExpObject),
}

/// @trace REQ-BAOJS-003 §23.2.5.1 Set Iterator internal slots.
#[derive(Clone, Debug)]
pub struct SetIteratorObject {
    /// §23.2.5.1 [[IteratedSet]] (a strong edge: an iterator keeps its set
    /// alive until the iterator itself is collected).
    pub set: ObjectRef,
    pub next_index: usize,
    pub kind: IterationKind,
}

/// @trace REQ-BAOJS-004 the compiled artifact of one RegExp instance.
#[derive(Clone, Debug)]
pub struct RegExpObject {
    pub regexp: crate::regexp::RegExp,
}

impl RegExpObject {
    /// @trace REQ-BAOJS-004 §21.2.5.5 `source`: a non-empty pattern, or
    /// `"(?:)"` for the empty pattern (the exact spec projection).
    pub fn source(&self) -> JsString {
        let pattern = self.regexp.pattern();
        if pattern.is_empty() {
            JsString::from_str("(?:)")
        } else {
            pattern.clone()
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MapObject {
    /// §23.1.1.1 [[MapData]]: the entry list in insertion order. `None` is the
    /// specification's `empty` marker (§23.1.3.1/§23.1.3.3 use it so a
    /// suspended iterator's stored index keeps its specified meaning); a
    /// delete or clear clears the record in place instead of compacting the
    /// list.
    pub entries: Vec<Option<(Value, Value)>>,
}

impl MapObject {
    /// Number of live (non-`empty`) records — the §23.1.3.10 `size` getter.
    pub fn size(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }

    /// §23.1.3.6 `get`.
    pub fn get(&self, key: &Value) -> Option<&Value> {
        self.entries
            .iter()
            .flatten()
            .find_map(|(candidate, value)| same_value_zero(candidate, key).then_some(value))
    }

    /// §23.1.3.7 `has`.
    pub fn has(&self, key: &Value) -> bool {
        self.get(key).is_some()
    }

    /// §23.1.3.9 `set`: updates an existing record in place or appends a new
    /// one, normalising `-0` to `+0` (step 6).
    pub fn set(&mut self, key: &Value, value: Value) {
        if let Some(slot) = self
            .entries
            .iter_mut()
            .flatten()
            .find(|(candidate, _)| same_value_zero(candidate, key))
        {
            slot.1 = value;
            return;
        }
        let key = canonical_key(key);
        self.entries.push(Some((key, value)));
    }

    /// §23.1.3.3 `delete`: clears the record in place (the `empty` marker).
    pub fn delete(&mut self, key: &Value) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|entry| {
            entry
                .as_ref()
                .is_some_and(|(candidate, _)| same_value_zero(candidate, key))
        }) {
            *entry = None;
            return true;
        }
        false
    }

    /// §23.1.3.1 `clear`: clears every record but preserves the list.
    pub fn clear(&mut self) {
        for entry in &mut self.entries {
            *entry = None;
        }
    }
}

/// §23.1.3.9 step 6 / §23.2.3.1 step 5: a `-0` key/member is stored as `+0`.
fn canonical_key(value: &Value) -> Value {
    match value {
        Value::Number(number) if *number == 0.0 => Value::Number(0.0),
        other => other.clone(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct SetObject {
    /// §23.2.1.1 [[SetData]]: the insertion-ordered member list with the same
    /// `empty` marker discipline as `MapObject`.
    pub entries: Vec<Option<Value>>,
}

impl SetObject {
    pub fn size(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }

    pub fn has(&self, value: &Value) -> bool {
        self.entries
            .iter()
            .flatten()
            .any(|candidate| same_value_zero(candidate, value))
    }

    /// §23.2.3.1 `add`.
    pub fn add(&mut self, value: Value) {
        if self.has(&value) {
            return;
        }
        self.entries.push(Some(canonical_key(&value)));
    }

    /// §23.2.3.4 `delete`.
    pub fn delete(&mut self, value: &Value) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|entry| {
            entry
                .as_ref()
                .is_some_and(|candidate| same_value_zero(candidate, value))
        }) {
            *entry = None;
            return true;
        }
        false
    }

    /// §23.2.3.2 `clear`.
    pub fn clear(&mut self) {
        for entry in &mut self.entries {
            *entry = None;
        }
    }
}

/// @trace REQ-BAOJS-003 §23.1.5.1/§23.2.5.1 the iteration kind stored in a
/// Map/Set Iterator's [[MapIterationKind]]/[[SetIterationKind]] slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IterationKind {
    Keys,
    Values,
    KeyAndValue,
}

#[derive(Clone, Debug)]
pub struct MapIteratorObject {
    /// §23.1.5.1 [[IteratedMap]] (a strong edge: an iterator keeps its map
    /// alive until the iterator itself is collected).
    pub map: ObjectRef,
    pub next_index: usize,
    pub kind: IterationKind,
}

#[derive(Clone, Debug)]
pub struct ArrayIteratorObject {
    /// §22.1.5.1 [[IteratedObject]]: a strong edge keeps the iterated value
    /// alive until the iterator itself is collected. For a callable receiver
    /// (`Value::Function`, which has no `ObjectRef` allocation) this field
    /// holds a rooted placeholder and the actual callable lives in the
    /// iterator's internal property (traced through `JsObject::trace`'s
    /// ordinary property-table walk).
    pub target: ObjectRef,
    /// §22.1.5.1 [[ArrayIteratorNextIndex]]: `u64` because the specified
    /// index domain reaches 2^53-1 (the exhausted latch).
    pub next_index: u64,
    /// @trace REQ-BAOJS-038 §22.1.5.1 [[ArrayIteratorNextIndex]] kind:
    /// `Keys` yields indices, `Values` yields elements (also
    /// `Array.prototype[@@iterator]`) and `KeyAndValue` yields `[index, value]`.
    pub kind: IterationKind,
}

#[derive(Clone, Debug)]
pub struct StringIteratorObject {
    /// §21.1.5.1 [[IteratedString]]: the code-unit sequence being iterated.
    pub units: JsString,
    pub next_index: usize,
}

/// @trace REQ-BAOJS-003 a weakly held object usable as a `WeakMap` key, a
/// `WeakSet` member or a `WeakRef` target. Objects and functions are distinct
/// allocation kinds in this engine, so the handle keeps both shapes.
#[derive(Clone, Debug)]
pub enum WeakKey {
    Object(Weak<RefCell<JsObject>>),
    Function(Weak<JsFunction>),
}

impl WeakKey {
    /// Builds the weak handle of an object/function value. Every other value
    /// shape is not a valid weak key (the caller raises the specified
    /// TypeError before this is reached).
    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Object(object) => Some(Self::Object(Rc::downgrade(object))),
            Value::Function(function) => Some(Self::Function(Rc::downgrade(function))),
            // A last-generation global handle is an object; canonicalise it to
            // the underlying allocation so identity comparisons stay exact.
            Value::WeakObject(weak) => weak
                .upgrade()
                .map(|object| Self::Object(Rc::downgrade(&object))),
            _ => None,
        }
    }

    /// Allocation address without upgrading (upgrading would momentarily
    /// resurrect a dead target and perturb GC accounting).
    pub fn identity(&self) -> usize {
        match self {
            Self::Object(object) => Weak::as_ptr(object) as usize,
            Self::Function(function) => Weak::as_ptr(function) as usize,
        }
    }

    /// Whether the weak target still exists.
    pub fn is_alive(&self) -> bool {
        match self {
            Self::Object(object) => object.strong_count() > 0,
            Self::Function(function) => function.strong_count() > 0,
        }
    }

    /// Upgrades to a strong value, `None` once the target is collected.
    pub fn upgrade(&self) -> Option<Value> {
        match self {
            Self::Object(object) => object.upgrade().map(Value::Object),
            Self::Function(function) => function.upgrade().map(Value::Function),
        }
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

#[derive(Clone, Debug, Default)]
pub struct WeakMapObject {
    /// §23.3 [[WeakMapData]]: (weak key, strong value) records. A record whose
    /// key has been collected is cleared lazily by `purge_dead`; because a
    /// dead key can no longer be produced by the mutator, the observable
    /// `get`/`has` results are exact either way.
    pub entries: Vec<(WeakKey, Value)>,
}

impl WeakMapObject {
    /// Drops records whose key no longer exists (§23.3.3.4 `WeakMapDelete`
    /// cleanup timing is implementation-defined, so eagerly removing dead
    /// records is conformant and bounds memory).
    pub fn purge_dead(&mut self) {
        self.entries.retain(|(key, _)| key.is_alive());
    }
}

#[derive(Clone, Debug, Default)]
pub struct WeakSetObject {
    pub entries: Vec<WeakKey>,
}

impl WeakSetObject {
    pub fn purge_dead(&mut self) {
        self.entries.retain(WeakKey::is_alive);
    }
}

#[derive(Clone, Debug, Default)]
pub struct WeakRefObject {
    pub target: Option<WeakKey>,
}

/// @trace REQ-BAOJS-006 §9.5.2 Proxy internal slots. `target` is an Object or
/// a callable (functions are objects in this engine's value model); both slots
/// are cleared by the Proxy revocation function (§26.2.2.1.1 steps 6-7), which
/// is why they are `Option`/`Undefined`-capable.
#[derive(Clone, Debug)]
pub struct ProxyObject {
    pub target: Value,
    /// §9.5.2 [[ProxyHandler]]. It may be an ordinary object, a function
    /// (both are Object values per §6.1.7), and is cleared to `None` by the
    /// revocation function.
    pub handler: Option<Value>,
    /// §9.5.2 [[ProxyHandler]] cleared to a "revoked" marker by
    /// `Proxy Revocation Functions`.
    pub revoked: bool,
}

/// @trace REQ-BAOJS-003 §7.2.10 SameValueZero: number equality with NaN
/// considered equal to itself and `+0`/`-0` considered equal, everything else
/// the same as SameValue. This engine's `Value::same_value` already
/// implements exactly that relation (including object identity through weak
/// handles), so the collections reuse it instead of inventing a second
/// equality.
pub fn same_value_zero(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            if a.is_nan() && b.is_nan() {
                true
            } else {
                *a == *b
            }
        }
        _ => left.strict_equals(right),
    }
}

/// P1 has no GC. A huge `length` assignment would otherwise exhaust host memory
/// before any collector exists; exceeding this capacity is an explicit
/// `RangeError`, not a silent clamp.
const MAX_ARRAY_LENGTH: usize = 1_000_000;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum PropertyKey {
    Index(u32),
    Name(JsString),
    /// @trace REQ-BAOJS-002 §6.1.5 a property key carried by a Symbol primitive.
    /// Symbols are never stringified: `obj[symbol]` is a distinct key even when
    /// two symbols share a description.
    Symbol(crate::value::JsSymbol),
}

impl PropertyKey {
    pub fn from_string(value: &JsString) -> Self {
        match value.array_index() {
            Some(index) => Self::Index(index),
            None => Self::Name(value.clone()),
        }
    }

    pub fn from_str(value: &str) -> Self {
        Self::from_string(&JsString::from_str(value))
    }
}

/// @trace REQ-BAOJS-011 own-property table map: FxBuildHasher over `PropertyKey`
/// (non-cryptographic hash, stage B slice B1).
pub type PropertyMap<V> = std::collections::HashMap<PropertyKey, V, rustc_hash::FxBuildHasher>;

pub type ObjectRef = Rc<RefCell<JsObject>>;
pub type FunctionPrototypeRef = Rc<crate::value::JsFunction>;

/// @trace REQ-BAOJS-028 the shared [[Prototype]] edge representation for
/// ordinary objects and functions. ECMA-262 §6.1.7 makes a function an
/// Object, so a `[[Prototype]]` link may name either an ordinary Object or a
/// function object; keeping one enum for both holders gives the GC, the
/// property-chain walks and `setPrototypeOf` a single strong-edge shape
/// (never a primitive/weak placeholder).
#[derive(Clone, Debug)]
pub enum PrototypeValue {
    Object(ObjectRef),
    Function(FunctionPrototypeRef),
}

impl PrototypeValue {
    /// Converts an object-like `Value` into a prototype edge. Primitives
    /// (including null/undefined) have no prototype identity and yield `None`.
    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Object(object) => Some(Self::Object(object.clone())),
            Value::WeakObject(weak) => weak.upgrade().map(Self::Object),
            Value::Function(function) => Some(Self::Function(function.clone())),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Object(object) => Value::Object(object.clone()),
            Self::Function(function) => Value::Function(function.clone()),
        }
    }

    pub fn as_object(&self) -> Option<ObjectRef> {
        match self {
            Self::Object(object) => Some(object.clone()),
            Self::Function(_) => None,
        }
    }

    pub fn as_function(&self) -> Option<FunctionPrototypeRef> {
        match self {
            Self::Object(_) => None,
            Self::Function(function) => Some(function.clone()),
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Object(left), Self::Object(right)) => Rc::ptr_eq(left, right),
            (Self::Function(left), Self::Function(right)) => Rc::ptr_eq(left, right),
            _ => false,
        }
    }

    pub fn identity(&self) -> usize {
        match self {
            Self::Object(object) => Rc::as_ptr(object) as usize,
            Self::Function(function) => Rc::as_ptr(function) as usize,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ObjectKind {
    Ordinary,
    Array(Vec<Option<Value>>),
    /// @trace REQ-PURE-015 the `arguments` object of a function frame. `values`
    /// holds the actual argument list (index 0..argc-1 plus `length`); a mapped
    /// index reads and writes the parameter's shared cell instead, so the
    /// parameter binding and `arguments[i]` stay in sync (Annex B). Strict
    /// modes have no mapping (`mapped` is empty).
    Arguments {
        values: Vec<Value>,
        mapped: Vec<Option<BindingCellRef>>,
    },
    /// The test262 `$262` host object. Its members are real functions or
    /// genuinely absent; a missing member follows the ordinary prototype-chain
    /// miss (`undefined`), never a placeholder. @trace REQ-PURE-015
    HostApi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PropertyAttributes {
    pub(crate) writable: bool,
    pub(crate) configurable: bool,
    pub(crate) enumerable: bool,
}

impl PropertyAttributes {
    pub(crate) const fn host_global() -> Self {
        Self {
            writable: true,
            configurable: true,
            enumerable: false,
        }
    }
    pub(crate) const fn ordinary() -> Self {
        Self {
            writable: true,
            configurable: true,
            enumerable: true,
        }
    }
    /// Built-in function/constructor properties: writable and configurable but
    /// not enumerable, matching the ordinary ECMAScript built-in attribute set.
    pub(crate) const fn builtin() -> Self {
        Self {
            writable: true,
            configurable: true,
            enumerable: false,
        }
    }
    /// @trace REQ-BAOJS-028 `length` and `name` own properties of built-in and
    /// bound functions (§10.3.3 / §10.3.4): writable false, enumerable false,
    /// configurable true.
    pub(crate) const fn function_length_name() -> Self {
        Self {
            writable: false,
            configurable: true,
            enumerable: false,
        }
    }
    /// @trace REQ-BAOJS-028 non-writable, non-enumerable, non-configurable
    /// built-in data properties (well-known Symbol constructor properties and
    /// `Function.prototype[@@hasInstance]`).
    pub(crate) const fn fixed_builtin() -> Self {
        Self {
            writable: false,
            configurable: false,
            enumerable: false,
        }
    }
    /// @trace REQ-BAOJS-028 built-in `@@toStringTag` data properties:
    /// non-writable, non-enumerable, configurable.
    pub(crate) const fn builtin_tag() -> Self {
        Self {
            writable: false,
            configurable: true,
            enumerable: false,
        }
    }
}

/// @trace REQ-BAOJS-014 one own accessor property (§6.1.7.1): the getter and
/// setter function objects, each an optional strong edge traced by the GC.
/// `None` is the specification's `undefined` accessor slot. An accessor is
/// stored in its own table (`JsObject::accessors`) so the data-property table
/// (`properties`) keeps its existing meaning: a key is present in exactly one
/// of the two tables.
#[derive(Clone, Debug, Default)]
pub struct PropertyAccessor {
    pub get: Option<Value>,
    pub set: Option<Value>,
}

/// @trace REQ-PURE-015 `prototype` is the object's [[Prototype]] link. It is
/// `None` for `Object.prototype` itself and for the host global object (whose
/// lookups stay own-only so `GetGlobal` semantics do not change). The link is
/// established at creation time or by the object-model builtins; the language
/// has no `__proto__`/`setPrototypeOf` surface in this slice, so no user code
/// can introduce a prototype cycle (the chain walk still has a hard depth
/// guard for defence in depth).
#[derive(Clone, Debug)]
pub struct JsObject {
    pub kind: ObjectKind,
    pub prototype: Option<PrototypeValue>,
    pub properties: PropertyMap<Value>,
    /// @trace REQ-BAOJS-030 insertion order of non-index own keys (strings and
    /// symbols) for §10.1.11.1 OrdinaryOwnPropertyKeys enumeration order.
    pub(crate) property_order: Vec<PropertyKey>,
    /// @trace REQ-BAOJS-014 own accessor properties. Kept separate from
    /// `properties` so every reader of the data table keeps its exact meaning.
    /// @trace REQ-BAOJS-042 accessor keys invalidate the shape; a shaped
    /// object never carries accessors.
    pub accessors: PropertyMap<PropertyAccessor>,
    pub(crate) attributes: PropertyMap<PropertyAttributes>,
    pub(crate) realm_global: Option<ObjectRef>,
    /// @trace REQ-PURE-015 the object's [[Extensible]] internal slot
    /// (§10.1). Every constructor below creates an extensible object; the
    /// `SetIntegrityLevel(…, frozen)` face of the tagged-template object turns
    /// it off, which is what `Object.isFrozen`/`Object.isSealed` observe.
    pub extensible: bool,
    /// @trace REQ-BAOJS-003 @trace REQ-BAOJS-006 the internal slots of a
    /// collection or proxy object. `None` for every ordinary object. The
    /// collection keeps the ordinary property model (`kind`, `properties`,
    /// `prototype`) untouched, so no existing `ObjectKind` match changes.
    pub collection: Option<CollectionSlot>,
    /// @trace REQ-BAOJS-042 hidden-class descriptor. Non-dictionary shapes
    /// (id >= 1) have `slots.len() == shape.keys.len()` with `slots[i]` the
    /// sole truth for `shape.keys[i]` and `properties` empty; the dictionary
    /// shape (id 0) keeps `slots` empty and `properties` as the sole truth.
    pub shape: crate::shape::ShapeRef,
    /// @trace REQ-BAOJS-042 inline property slots indexed by shape offsets.
    pub slots: Vec<Value>,
}

impl Default for JsObject {
    fn default() -> Self {
        Self {
            kind: ObjectKind::Ordinary,
            prototype: None,
            properties: PropertyMap::default(),
            property_order: Vec::new(),
            accessors: PropertyMap::default(),
            attributes: PropertyMap::default(),
            realm_global: None,
            extensible: true,
            collection: None,
            shape: crate::shape::Shape::root(),
            slots: Vec::new(),
        }
    }
}

impl JsObject {
    pub fn new_ordinary() -> ObjectRef {
        Rc::new(RefCell::new(Self::default()))
    }

    /// @trace REQ-PURE-015 ordinary object with an explicit [[Prototype]].
    pub fn new_with_prototype(prototype: Option<ObjectRef>) -> ObjectRef {
        Self::new_with_shared_prototype(prototype.map(PrototypeValue::Object))
    }

    /// @trace REQ-BAOJS-028 ordinary object whose [[Prototype]] edge may be
    /// either an ordinary object or a function object (the shared prototype
    /// representation; a function-valued prototype keeps strict identity).
    pub fn new_with_shared_prototype(prototype: Option<PrototypeValue>) -> ObjectRef {
        Rc::new(RefCell::new(Self {
            kind: ObjectKind::Ordinary,
            prototype,
            properties: PropertyMap::default(),
            property_order: Vec::new(),
            accessors: PropertyMap::default(),
            attributes: PropertyMap::default(),
            realm_global: None,
            extensible: true,
            collection: None,
            shape: crate::shape::Shape::root(),
            slots: Vec::new(),
        }))
    }

    /// @trace REQ-BAOJS-003 @trace REQ-BAOJS-006 an object carrying collection
    /// or proxy internal slots. The property model is the ordinary one.
    pub fn new_with_collection(
        prototype: Option<ObjectRef>,
        collection: CollectionSlot,
    ) -> ObjectRef {
        Rc::new(RefCell::new(Self {
            kind: ObjectKind::Ordinary,
            prototype: prototype.map(PrototypeValue::Object),
            properties: PropertyMap::default(),
            property_order: Vec::new(),
            accessors: PropertyMap::default(),
            attributes: PropertyMap::default(),
            realm_global: None,
            extensible: true,
            collection: Some(collection),
            shape: crate::shape::Shape::root(),
            slots: Vec::new(),
        }))
    }

    /// @trace REQ-PURE-015 the `$262` carrier. `realm_global` is the realm the
    /// host functions operate on (`evalScript` compiles into it); it is filled
    /// by `install_test262` right after construction.
    pub fn new_host_api() -> ObjectRef {
        Rc::new(RefCell::new(Self {
            kind: ObjectKind::HostApi,
            prototype: None,
            properties: PropertyMap::default(),
            property_order: Vec::new(),
            accessors: PropertyMap::default(),
            attributes: PropertyMap::default(),
            realm_global: None,
            extensible: true,
            collection: None,
            shape: crate::shape::Shape::root(),
            slots: Vec::new(),
        }))
    }

    pub fn new_array(length: u32) -> ObjectRef {
        Rc::new(RefCell::new(Self {
            kind: ObjectKind::Array(vec![None; length as usize]),
            prototype: None,
            properties: PropertyMap::default(),
            property_order: Vec::new(),
            accessors: PropertyMap::default(),
            attributes: PropertyMap::default(),
            realm_global: None,
            extensible: true,
            collection: None,
            shape: crate::shape::Shape::root(),
            slots: Vec::new(),
        }))
    }

    /// @trace REQ-PURE-015 builds the `arguments` object for a frame. `values`
    /// is the actual argument list; `mapped` carries one shared parameter cell
    /// per parameter index for Annex B linkage (empty in strict mode).
    pub fn new_arguments(
        values: Vec<Value>,
        mapped: Vec<Option<BindingCellRef>>,
        prototype: Option<ObjectRef>,
    ) -> ObjectRef {
        Rc::new(RefCell::new(Self {
            kind: ObjectKind::Arguments { values, mapped },
            prototype: prototype.map(PrototypeValue::Object),
            properties: PropertyMap::default(),
            property_order: Vec::new(),
            accessors: PropertyMap::default(),
            attributes: PropertyMap::default(),
            realm_global: None,
            extensible: true,
            collection: None,
            shape: crate::shape::Shape::root(),
            slots: Vec::new(),
        }))
    }

    pub fn try_new_array(length: u32) -> Result<ObjectRef, JsError> {
        let length = length as usize;
        if length > MAX_ARRAY_LENGTH {
            return Err(JsError::range("array length exceeds P1 capacity"));
        }
        Ok(Self::new_array(length as u32))
    }

    /// @trace REQ-BAOJS-028 the object's [[Prototype]] edge.
    pub fn prototype_value(&self) -> Option<PrototypeValue> {
        self.prototype.clone()
    }

    /// @trace REQ-BAOJS-028 the object-typed projection of the [[Prototype]]
    /// link (`None` when the link names a function object).
    pub fn prototype_object(&self) -> Option<ObjectRef> {
        match &self.prototype {
            Some(PrototypeValue::Object(object)) => Some(object.clone()),
            Some(PrototypeValue::Function(_)) | None => None,
        }
    }

    /// @trace REQ-BAOJS-028 installs the [[Prototype]] edge.
    pub fn set_prototype(&mut self, prototype: Option<PrototypeValue>) {
        if let Some(prototype) = &prototype {
            crate::gc::note_prototype(prototype);
        }
        self.prototype = prototype;
    }

    /// @trace REQ-BAOJS-028 shared write path for an owned object's
    /// [[Prototype]] edge: registers both ends and records the old→young
    /// remembered pair before replacing the field.
    pub fn assign_prototype(object: &ObjectRef, prototype: Option<PrototypeValue>) {
        if let Some(prototype_value) = &prototype {
            crate::gc::note_prototype_edge(&Value::Object(object.clone()), prototype_value);
        }
        let mut borrowed = object.borrow_mut();
        borrowed.prototype = prototype;
    }

    /// Own-property read. Holes and out-of-range indices are reported as a
    /// miss, exactly like absent named properties; the caller decides whether
    /// a miss may fall through to the prototype chain.
    pub fn get(&self, key: &PropertyKey) -> Option<Value> {
        // @trace REQ-PURE-015 mapped arguments indices read the parameter cell;
        // unmapped indices read the argument snapshot; `length` is argc.
        if let ObjectKind::Arguments { values, mapped } = &self.kind {
            match key {
                PropertyKey::Index(index) => {
                    let index = *index as usize;
                    if let Some(Some(cell)) = mapped.get(index) {
                        return Some(cell.borrow().value.clone());
                    }
                    return values.get(index).cloned();
                }
                PropertyKey::Name(name) if is_length(name) => {
                    return Some(Value::Number(values.len() as f64));
                }
                _ => {}
            }
        }
        if let ObjectKind::Array(elements) = &self.kind {
            if let PropertyKey::Index(index) = key {
                return usize::try_from(*index)
                    .ok()
                    .and_then(|index| elements.get(index))
                    .cloned()
                    .flatten();
            }
            if matches!(key, PropertyKey::Name(name) if is_length(name)) {
                return Some(Value::Number(elements.len() as f64));
            }
        }
        // @trace REQ-BAOJS-003 the `size` accessor of §23.1.3.9 / §23.2.3.9 is
        // an own accessor property in the specification; this engine has no
        // user-visible accessor surface, so the collection serves it directly
        // from its internal slot. Weak collections have no `size` (§23.3.3 /
        // §23.4.3), so their lookup stays an ordinary miss.
        if let Some(collection) = &self.collection
            && matches!(key, PropertyKey::Name(name) if is_size(name))
        {
            match collection {
                CollectionSlot::Map(map) => return Some(Value::Number(map.size() as f64)),
                CollectionSlot::Set(set) => return Some(Value::Number(set.size() as f64)),
                CollectionSlot::WeakMap(_)
                | CollectionSlot::WeakSet(_)
                | CollectionSlot::WeakRef(_)
                | CollectionSlot::Proxy(_)
                | CollectionSlot::RegExp(_)
                | CollectionSlot::MapIterator(_)
                | CollectionSlot::SetIterator(_)
                | CollectionSlot::ArrayIterator(_)
                | CollectionSlot::StringIterator(_) => {}
            }
        }
        // @trace REQ-BAOJS-004 §21.2.3.4/§21.2.3.5 the `source` and `flags`
        // accessors of a RegExp instance are answered from the internal slot
        // (this engine has no user-visible accessor surface, exactly like the
        // collection `size` above). `lastIndex` is an ordinary own property.
        if let Some(CollectionSlot::RegExp(regexp)) = &self.collection
            && let PropertyKey::Name(name) = key
        {
            let text = name.to_lossy_string();
            match text.as_str() {
                "source" => return Some(Value::String(regexp.source())),
                "flags" => {
                    return Some(Value::String(JsString::from_str(
                        &regexp.regexp.flags().canonical_string(),
                    )));
                }
                "global" => return Some(Value::Boolean(regexp.regexp.flags().global)),
                "ignoreCase" => {
                    return Some(Value::Boolean(regexp.regexp.flags().ignore_case));
                }
                "multiline" => return Some(Value::Boolean(regexp.regexp.flags().multiline)),
                "dotAll" => return Some(Value::Boolean(regexp.regexp.flags().dot_all)),
                "unicode" => return Some(Value::Boolean(regexp.regexp.flags().unicode)),
                "unicodeSets" => {
                    return Some(Value::Boolean(regexp.regexp.flags().unicode_sets));
                }
                "sticky" => return Some(Value::Boolean(regexp.regexp.flags().sticky)),
                "hasIndices" => {
                    return Some(Value::Boolean(regexp.regexp.flags().has_indices));
                }
                _ => {}
            }
        }
        // @trace REQ-BAOJS-014 an own accessor is answered by the VM (it must
        // invoke the getter function), so the raw data read reports a miss for
        // an accessor key; the VM's OrdinaryGet reads `accessors` first.
        self.data_get(key)
    }

    /// @trace REQ-BAOJS-042 raw own data-property read: shaped objects read
    /// `slots[offset]` through the shape index, dictionary objects read
    /// `properties`.
    pub(crate) fn data_get(&self, key: &PropertyKey) -> Option<Value> {
        if self.shape.is_dictionary() {
            return self.properties.get(key).cloned();
        }
        let &offset = self.shape.index.get(key)?;
        self.slots.get(offset as usize).cloned()
    }

    /// @trace REQ-BAOJS-042 own data-property presence on the raw data table.
    pub(crate) fn has_data_key(&self, key: &PropertyKey) -> bool {
        if self.shape.is_dictionary() {
            self.properties.contains_key(key)
        } else {
            self.shape.index.contains_key(key)
        }
    }

    /// @trace REQ-BAOJS-042 every own data key in insertion order.
    pub(crate) fn data_keys(&self) -> Vec<PropertyKey> {
        if self.shape.is_dictionary() {
            self.properties.keys().cloned().collect()
        } else {
            self.shape.keys.clone()
        }
    }

    /// @trace REQ-BAOJS-042 every own data entry as owned pairs (cold paths).
    pub(crate) fn data_pairs(&self) -> Vec<(PropertyKey, Value)> {
        if self.shape.is_dictionary() {
            self.properties
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        } else {
            self.shape
                .keys
                .iter()
                .zip(self.slots.iter())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }
    }

    /// @trace REQ-BAOJS-042 raw own data-property write: shaped objects store
    /// into the slot (transitioning when the key is new), dictionary objects
    /// store into `properties`. No attribute/order side effects.
    pub(crate) fn set_data_entry(&mut self, key: PropertyKey, value: Value) {
        if self.shape.is_dictionary() {
            self.properties.insert(key, value);
            return;
        }
        if let Some(&offset) = self.shape.index.get(&key) {
            self.slots[offset as usize] = value;
        } else {
            let next = self.shape.transition(&key);
            self.slots.push(value);
            self.shape = next;
        }
    }

    /// @trace REQ-BAOJS-014 the own accessor record of `key`, if the own
    /// property exists in the accessor table.
    pub fn accessor(&self, key: &PropertyKey) -> Option<&PropertyAccessor> {
        self.accessors.get(key)
    }

    /// @trace REQ-BAOJS-014 own-property presence covering both tables: an
    /// accessor key is an own property exactly like a data key.
    pub(crate) fn has_table_key(&self, key: &PropertyKey) -> bool {
        self.has_data_key(key) || self.accessors.contains_key(key)
    }

    /// Own-property presence (arrays: in-bounds non-hole elements and
    /// `length`; the `$262` host object reports only members it really
    /// carries — an unimplemented member is absent, never fake-present).
    /// @trace REQ-PURE-015
    pub fn has(&self, key: &PropertyKey) -> bool {
        match &self.kind {
            // @trace REQ-PURE-015 mapped parameter indices exist even beyond
            ObjectKind::Arguments { values, mapped } => match key {
                PropertyKey::Index(index) => {
                    mapped
                        .get(*index as usize)
                        .is_some_and(|entry| entry.is_some())
                        || (*index as usize) < values.len()
                }
                PropertyKey::Name(name) => is_length(name) || self.has_table_key(key),
                // @trace REQ-BAOJS-002 a Symbol key is an ordinary own
                // property of the arguments object (never an index/`length`).
                PropertyKey::Symbol(_) => self.has_table_key(key),
            },
            ObjectKind::Array(elements) => match key {
                PropertyKey::Index(index) => usize::try_from(*index)
                    .ok()
                    .is_some_and(|index| elements.get(index).is_some_and(|slot| slot.is_some())),
                PropertyKey::Name(name) => is_length(name) || self.has_table_key(key),
                // @trace REQ-BAOJS-002 a Symbol key is an ordinary own
                // property of the array object (never an index/`length`).
                PropertyKey::Symbol(_) => self.has_table_key(key),
            },
            ObjectKind::Ordinary => self.has_table_key(key),
            ObjectKind::HostApi => self.has_table_key(key),
        }
    }

    pub fn set(&mut self, key: PropertyKey, value: Value) -> Result<(), JsError> {
        // @trace REQ-BAOJS-003 Map/Set entries keep SameValueZero identity and
        // insertion order, so a collection object never stores them as plain
        // properties: `map.set(...)` is the prototype method, not a property
        // write, and there is no property-write path into the entry list.
        // @trace REQ-PURE-015 mapped arguments writes go to the parameter cell
        // (Annex B linkage); other indices grow the dense snapshot.
        if let ObjectKind::Arguments { values, mapped } = &mut self.kind {
            match &key {
                PropertyKey::Index(index) => {
                    let index = *index as usize;
                    if let Some(Some(cell)) = mapped.get(index) {
                        cell.borrow_mut().value = value;
                        return Ok(());
                    }
                    if index >= MAX_ARRAY_LENGTH {
                        return Err(JsError::range("arguments index exceeds P1 capacity"));
                    }
                    if values.len() < index + 1 {
                        values.resize(index + 1, Value::Undefined);
                    }
                    values[index] = value;
                    return Ok(());
                }
                PropertyKey::Name(name) if is_length(name) => {
                    let requested = value.to_number()?;
                    let length = number::to_uint32(requested);
                    if f64::from(length) != requested {
                        return Err(JsError::range("invalid arguments length"));
                    }
                    let length = length as usize;
                    if length > MAX_ARRAY_LENGTH {
                        return Err(JsError::range("arguments length exceeds P1 capacity"));
                    }
                    values.resize(length, Value::Undefined);
                    return Ok(());
                }
                PropertyKey::Name(_) => {}
                // @trace REQ-BAOJS-002 a Symbol key never lands in the
                // arguments object's index/length face, so it falls
                // through to the ordinary property table below.
                PropertyKey::Symbol(_) => {}
            }
        }
        if let ObjectKind::Array(elements) = &mut self.kind {
            match &key {
                PropertyKey::Index(index) => {
                    let index = usize::try_from(*index)
                        .map_err(|_| JsError::range("invalid array index"))?;
                    if index >= MAX_ARRAY_LENGTH {
                        return Err(JsError::range("array index exceeds P1 capacity"));
                    }
                    if elements.len() < index + 1 {
                        elements.resize(index + 1, None);
                    }
                    elements[index] = Some(value);
                    return Ok(());
                }
                PropertyKey::Name(name) if is_length(name) => {
                    let requested = value.to_number()?;
                    let length = number::to_uint32(requested);
                    if f64::from(length) != requested {
                        return Err(JsError::range("invalid array length"));
                    }
                    let length = length as usize;
                    if length > MAX_ARRAY_LENGTH {
                        return Err(JsError::range("array length exceeds P1 capacity"));
                    }
                    elements.resize(length, None);
                    return Ok(());
                }
                PropertyKey::Name(_) => {}
                // @trace REQ-BAOJS-002 a Symbol key is an ordinary property of
                // the array object, stored in the property table below.
                PropertyKey::Symbol(_) => {}
            }
        }
        // @trace REQ-BAOJS-014 a generic store through the raw data table
        // would overwrite an own accessor with a data property (the VM's
        // OrdinarySet dispatches accessor keys to the setter before ever
        // reaching this store, so this arm only fires from a non-setter write
        // path: reading it back must stay consistent). An accessor that no
        // longer exists as data is removed from the accessor table; the data
        // key takes its place.
        if self.accessors.remove(&key).is_some() && !self.shape.is_dictionary() {
            self.invalidate_shape();
        } else {
            self.accessors.remove(&key);
        }
        let existed = self.has_table_key(&key);
        if !existed {
            self.property_order.push(key.clone());
        }
        self.set_data_entry(key, value);
        Ok(())
    }

    /// @trace REQ-BAOJS-014 installs (or replaces) an own accessor property:
    /// removes any data entry under the same key (`has` / `get` then see only
    /// the accessor) and records the given attributes.
    pub(crate) fn set_accessor(
        &mut self,
        key: PropertyKey,
        accessor: PropertyAccessor,
        attributes: PropertyAttributes,
    ) {
        if let Some(getter) = &accessor.get {
            crate::gc::note_value(getter);
        }
        if let Some(setter) = &accessor.set {
            crate::gc::note_value(setter);
        }
        if let (ObjectKind::Array(elements), PropertyKey::Index(index)) = (&mut self.kind, &key)
            && let Some(slot) = elements.get_mut(*index as usize)
        {
            *slot = None;
        }
        let existed = self.has_table_key(&key);
        if !existed {
            self.property_order.push(key.clone());
        }
        if !self.shape.is_dictionary() {
            self.invalidate_shape();
        }
        self.properties.remove(&key);
        self.accessors.insert(key.clone(), accessor);
        self.attributes.insert(key, attributes);
    }

    /// @trace REQ-BAOJS-014 removes an own property from both tables (delete).
    pub(crate) fn remove_own_key(&mut self, key: &PropertyKey) {
        let _ = self.data_remove(key);
        self.accessors.remove(key);
        self.attributes.remove(key);
        self.property_order.retain(|entry| entry != key);
    }

    /// @trace REQ-BAOJS-042 removes an own data key: shaped objects invalidate
    /// (materialize) then remove; dictionary objects remove directly.
    pub(crate) fn data_remove(&mut self, key: &PropertyKey) -> Option<Value> {
        if self.shape.is_dictionary() {
            return self.properties.remove(key);
        }
        if self.shape.index.contains_key(key) {
            let value = self.data_get(key);
            self.invalidate_shape();
            self.properties.remove(key);
            return value;
        }
        None
    }

    /// @trace REQ-BAOJS-042 materialises slots into `properties` for dictionary
    /// access, resets the shape to dictionary (id 0), clears slots, bumps epoch.
    pub(crate) fn invalidate_shape(&mut self) {
        if self.shape.is_dictionary() {
            return;
        }
        for (key, value) in self
            .shape
            .keys
            .iter()
            .cloned()
            .zip(self.slots.iter().cloned())
        {
            self.properties.insert(key, value);
        }
        self.shape = crate::shape::Shape::dictionary();
        self.slots.clear();
        crate::shape::bump_shape_epoch();
    }

    /// @trace REQ-BAOJS-042 ordinary data-property write through shape sync:
    /// replaces an accessor under the same key, then writes the data slot.
    /// The attributes table is left to the caller.
    pub(crate) fn define_ordinary_data_entry(&mut self, key: PropertyKey, value: Value) {
        if self.accessors.remove(&key).is_some() && !self.shape.is_dictionary() {
            self.invalidate_shape();
        } else {
            self.accessors.remove(&key);
        }
        self.set_data_entry(key, value);
    }
}

/// @trace REQ-BAOJS-006 §9.5.11 the own property keys of an ordinary object in
/// specification order: array indices ascending, then string keys, then
/// Symbol keys. The object table does not retain string insertion order, so
/// string keys are emitted in UTF-16 order (a documented property-enumeration
/// boundary shared with `for-in`).
pub fn own_keys_ordered(object: &JsObject) -> Vec<PropertyKey> {
    let mut indices = Vec::new();
    let mut names = Vec::new();
    let mut symbols = Vec::new();
    let data_keys_vec = object.data_keys();
    for key in data_keys_vec.iter().chain(object.accessors.keys()) {
        if let PropertyKey::Index(index) = key {
            indices.push(*index);
        }
    }
    for key in &object.property_order {
        if is_internal_property_key(key) {
            continue;
        }
        if !object.properties.contains_key(key) && !object.accessors.contains_key(key) {
            continue;
        }
        match key {
            PropertyKey::Index(_) => {}
            PropertyKey::Name(name) => {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            PropertyKey::Symbol(symbol) => {
                if !symbols.contains(symbol) {
                    symbols.push(symbol.clone());
                }
            }
        }
    }
    let mut untracked_names = Vec::new();
    let mut untracked_symbols = Vec::new();
    for key in object.data_keys().iter().chain(object.accessors.keys()) {
        if is_internal_property_key(key) {
            continue;
        }
        match key {
            PropertyKey::Index(_) => {}
            PropertyKey::Name(name) => {
                if !names.contains(name) && !untracked_names.contains(name) {
                    untracked_names.push(name.clone());
                }
            }
            PropertyKey::Symbol(symbol) => {
                if !symbols.contains(symbol) && !untracked_symbols.contains(symbol) {
                    untracked_symbols.push(symbol.clone());
                }
            }
        }
    }
    untracked_names.sort_by(|left, right| left.as_utf16().cmp(right.as_utf16()));
    names.extend(untracked_names);
    untracked_symbols.sort_by_key(crate::value::JsSymbol::identity);
    symbols.extend(untracked_symbols);
    indices.sort_unstable();
    indices.dedup();
    let mut keys = Vec::with_capacity(indices.len() + names.len() + symbols.len());
    keys.extend(indices.into_iter().map(PropertyKey::Index));
    keys.extend(names.into_iter().map(PropertyKey::Name));
    keys.extend(symbols.into_iter().map(PropertyKey::Symbol));
    keys
}

/// @trace REQ-BAOJS-030 engine-internal slots (boxed primitive payloads, Date
/// [[DateValue]], promise/Intl registries) live in the ordinary property table
/// under names beginning with U+0000. No source identifier can spell them, and
/// the own-key enumeration helpers filter them out so reflection never sees
/// engine internals.
pub(crate) fn is_internal_property_key(key: &PropertyKey) -> bool {
    match key {
        PropertyKey::Name(name) => name.as_utf16().first() == Some(&0),
        PropertyKey::Index(_) | PropertyKey::Symbol(_) => false,
    }
}

/// @trace REQ-BAOJS-030 hidden own-property key carrying a boxed primitive
/// wrapper's [[NumberData]]/[[BooleanData]]/[[StringData]] (non-String
/// wrappers)/[[SymbolData]]/[[BigIntData]] payload.
pub(crate) const BOXED_PRIMITIVE_KEY: &str = "\u{0}baojs-boxed-primitive";

/// @trace REQ-BAOJS-030 hidden own-property key carrying a Date instance's
/// [[DateValue]] slot (a Number, possibly NaN for an invalid Date).
pub(crate) const DATE_VALUE_KEY: &str = "\u{0}baojs-date-value";

/// Reads an engine-internal own slot stored in the property table.
pub(crate) fn internal_property(object: &ObjectRef, key: &str) -> Option<Value> {
    let borrowed = object.borrow();
    borrowed.data_get(&PropertyKey::from_str(key))
}

/// Writes an engine-internal own slot in the property table with the
/// non-writable/non-enumerable/non-configurable attribute set.
pub(crate) fn set_internal_property(object: &ObjectRef, key: &str, value: Value) {
    crate::gc::note_value(&value);
    let key = PropertyKey::from_str(key);
    let mut borrowed = object.borrow_mut();
    if borrowed.accessors.remove(&key).is_some() && !borrowed.shape.is_dictionary() {
        borrowed.invalidate_shape();
    }
    borrowed.set_data_entry(key.clone(), value);
    borrowed
        .attributes
        .insert(key, PropertyAttributes::fixed_builtin());
    // non-ordinary attributes imply dictionary mode
    if !borrowed.shape.is_dictionary() {
        borrowed.invalidate_shape();
    }
}

/// @trace REQ-BAOJS-030 installs the realm-independent own properties of a
/// String exotic object (`new String(...)` / ToObject on a string primitive):
/// canonical code-unit indices (writable false, enumerable true, configurable
/// false) and `length` (writable false, enumerable false, configurable false),
/// exactly the §10.4.3 String exotic object descriptor set.
pub(crate) fn define_string_wrapper_properties(object: &ObjectRef, text: &JsString) {
    set_internal_property(object, BOXED_PRIMITIVE_KEY, Value::String(text.clone()));
    let units = text.as_utf16();
    define_with_attributes(
        object,
        "length",
        Value::Number(units.len() as f64),
        PropertyAttributes {
            writable: false,
            configurable: false,
            enumerable: false,
        },
    );
    for (index, unit) in units.iter().enumerate() {
        define_with_attributes(
            object,
            &index.to_string(),
            Value::String(JsString::from_code_unit(*unit)),
            PropertyAttributes {
                writable: false,
                configurable: false,
                enumerable: true,
            },
        );
    }
}

pub(crate) fn is_length(name: &JsString) -> bool {
    name.as_utf16() == &[108u16, 101, 110, 103, 116, 104][..]
}

/// @trace REQ-BAOJS-003 `"size"` as a UTF-16 code-unit literal, compared
/// without allocating (the `length` helper above follows the same shape).
pub(crate) fn is_size(name: &JsString) -> bool {
    name.as_utf16() == &[115u16, 105, 122, 101][..]
}

/// @trace REQ-BAOJS-006 the proxy internal slots of `object`, if it is a
/// non-revoked Proxy. Traps read the handler off this view.
pub fn proxy_slots(object: &ObjectRef) -> Option<ProxyObject> {
    match object.borrow().collection.as_ref() {
        Some(CollectionSlot::Proxy(proxy)) => Some(proxy.clone()),
        _ => None,
    }
}

/// @trace REQ-BAOJS-003 whether `object` is a Map/Set/WeakMap/WeakSet/WeakRef
/// intrinsic instance (used by the receiver checks of the prototype methods).
pub fn collection_slot(object: &ObjectRef) -> Option<CollectionSlot> {
    object.borrow().collection.clone()
}

pub fn define(object: &ObjectRef, name: &str, value: Value) {
    define_with_attributes(object, name, value, PropertyAttributes::ordinary());
}

pub(crate) fn define_with_attributes(
    object: &ObjectRef,
    name: &str,
    value: Value,
    attributes: PropertyAttributes,
) {
    let key = PropertyKey::from_str(name);
    define_with_attributes_keyed(object, key, value, attributes);
}

pub(crate) fn define_with_attributes_keyed(
    object: &ObjectRef,
    key: PropertyKey,
    value: Value,
    attributes: PropertyAttributes,
) {
    let mut object = object.borrow_mut();
    // @trace REQ-BAOJS-042 an accessor overwrite and any non-ordinary
    // attribute set leave the transition tree: materialize slots into
    // `properties` first (dictionary mode), then write through the table.
    if object.accessors.remove(&key).is_some() && !object.shape.is_dictionary() {
        object.invalidate_shape();
    }
    if attributes != PropertyAttributes::ordinary() && !object.shape.is_dictionary() {
        object.invalidate_shape();
    }
    let existed = object.has_table_key(&key);
    if !existed {
        object.property_order.push(key.clone());
    }
    object.set_data_entry(key.clone(), value);
    object.attributes.insert(key, attributes);
}
