//! P1 value model. Heap values use `Rc`; the P2 generational GC replaces this
//! ownership strategy, so no finalizer or cycle-collection logic is pretended
//! here.
//!
//! @trace REQ-PURE-015 additions: the function [[Prototype]] link (`proto`),
//! prototype-chain property lookup for objects/functions, the receiver-aware
//! native signature, and the thrown-value text helper used by the exception
//! slice. @trace REQ-BAOJS-014 user-visible accessor properties live in the
//! separate `accessors` table of `JsObject`/`JsFunction`; the VM's OrdinaryGet/
//! OrdinarySet dispatch invokes getters/setters with the receiver.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

// @trace REQ-BAOJS-042 the fixed C-ABI layout of `Value` (tag/payload offsets
// and discriminant values) lives in `value::layout` so the CLIF JIT can read
// and write `Value` slots by constant offsets instead of calling helpers.
pub mod layout;

use baojs_bytecode::Program;
use num_bigint::{BigInt, Sign};

use crate::error::JsError;
use crate::number;
use crate::object::{
    CollectionSlot, ObjectKind, ObjectRef, PropertyAccessor, PropertyAttributes, PropertyKey,
    PropertyMap, PrototypeValue, ProxyObject, is_length, proxy_slots,
};
use crate::string::JsString;
use crate::vm::Vm;

pub type FunctionRef = Rc<JsFunction>;
/// @trace REQ-PURE-015 a BigInt primitive value: `num-bigint` owns the
/// arbitrary-precision magnitude; the `Rc` keeps `Value` cheap to clone (the
/// GC slice treats it as a leaf with no outgoing edges). Compiler/runtime
/// shared constants and literals never mutate in place.
pub type BigIntRef = Rc<BigInt>;
pub type WeakObjectRef = Weak<RefCell<crate::object::JsObject>>;
/// Native functions receive the call receiver (the `this` value) in addition
/// to their arguments. `None` means a bare call with no receiver. @trace
/// REQ-PURE-015
pub type NativeFunction = fn(&mut Vm, Option<&Value>, &[Value]) -> Result<Value, JsError>;

/// @trace REQ-PURE-015 shared binding cell for closures and Annex B parameter
/// mapping.
#[derive(Clone, Debug)]
pub struct BindingCell {
    pub value: Value,
    pub initialized: bool,
    pub mutable: bool,
    /// @trace REQ-PURE-015 whether an immutable cell is lenient (CreateImmutableBinding
    /// with S=false): writes are silently ignored in sloppy code and throw only
    /// in strict code. `false` means strict-immutable (`const`, always throws).
    pub lenient_immutable: bool,
}
pub type BindingCellRef = Rc<RefCell<BindingCell>>;

pub enum FunctionKind {
    User {
        program: Rc<Program>,
        index: u32,
        upvalues: Vec<BindingCellRef>,
    },
    Native(NativeFunction),
    /// @trace REQ-BAOJS-028 §10.3 bound function exotic object: the bound
    /// target, bound this argument and the prefix argument list. Every field
    /// is a strong GC edge traced by `GcTrace for JsFunction`.
    Bound {
        target: Value,
        bound_this: Value,
        bound_args: Vec<Value>,
    },
}

/// @trace REQ-BAOJS-005 §9.2.2 the function object's [[ConstructorKind]]
/// internal slot: `base` constructors create the instance themselves, while
/// `derived` constructors receive `this` through `super()`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConstructorKind {
    #[default]
    Base,
    Derived,
}

pub struct JsFunction {
    pub name: Option<JsString>,
    pub kind: FunctionKind,
    pub properties: RefCell<PropertyMap<Value>>,
    /// @trace REQ-BAOJS-028 own property attributes for a function object's
    /// property bag (built-in `length`/`name`, fixed Symbol members, bound
    /// metadata). Kept per function so descriptor-aware reads, writes and
    /// deletes observe the ECMA-262 attribute set.
    pub attributes: RefCell<PropertyMap<PropertyAttributes>>,
    /// @trace REQ-BAOJS-014 own accessor properties defined on a function
    /// object (a class's static getter/setter has the constructor function as
    /// its [[HomeObject]]). Same separate table as `JsObject::accessors`; the
    /// VM's OrdinaryGet/OrdinarySet dispatch invokes getter/setter with the
    /// receiver.
    pub accessors: RefCell<PropertyMap<PropertyAccessor>>,
    /// @trace REQ-BAOJS-028 the function's [[Prototype]] link. It shares the
    /// object model's `PrototypeValue` edge so a function may inherit from a
    /// function (class constructor inheritance) or an ordinary object.
    pub proto: RefCell<Option<PrototypeValue>>,
    /// @trace REQ-BAOJS-037 the fixed [[Realm]] captured at function creation
    /// (the realm global object). `GetFunctionRealm` reads this slot directly,
    /// never the mutable [[Prototype]] link. A strong GC edge.
    pub realm: RefCell<Option<ObjectRef>>,
    /// @trace REQ-BAOJS-005 §9.2.6 [[IsClassConstructor]]: a class
    /// constructor may only be invoked through `[[Construct]]`; a plain call
    /// is the specified TypeError.
    pub is_class_constructor: bool,
    /// @trace REQ-BAOJS-005 §9.2.3 [[ConstructorKind]].
    pub constructor_kind: ConstructorKind,
    /// @trace REQ-BAOJS-005 §9.2.7 [[HomeObject]]: the object a method was
    /// defined on; `super.x` resolves through its [[Prototype]] chain. A
    /// strong edge traced by the GC.
    pub home_object: RefCell<Option<Value>>,
    /// @trace REQ-BAOJS-005 §14.6.13 the constructor-inheritance link of a
    /// class (`class C extends B` makes C's [[Prototype]] B). It stays a
    /// `Value` because a parent constructor is a function object, which the
    /// object-typed `proto` link cannot carry; `super()` and static `super.x`
    /// read it.
    pub static_proto: RefCell<Option<Value>>,
    /// @trace REQ-BAOJS-028 [[Construct]] capability for user/native function
    /// objects. Bound functions derive constructibility from their target
    /// (see `JsFunction::is_constructible`); generator/async chunks are
    /// excluded in the same method.
    pub constructible: bool,
    /// @trace REQ-BAOJS-028 `[[Construct]]` prototype allocation flag: a
    /// native constructor whose result is not created through
    /// `OrdinaryCreateFromConstructor` (Proxy) skips the single
    /// `Get(NewTarget, "prototype")` read.
    pub skips_construct_prototype_read: bool,
    /// @trace REQ-BAOJS-028 the intrinsic prototype name (`"Error"`,
    /// `"Map"`, ...) of a built-in constructor, used by
    /// `GetPrototypeFromConstructor` to resolve the intrinsic fallback in
    /// the `NewTarget` realm when `NewTarget.prototype` is not an object.
    pub intrinsic_prototype_name: Option<String>,
}

/// @trace REQ-BAOJS-005 §10.4 a generator function has no [[Construct]]
/// (its chunk records a state-machine slot and is not async).
pub fn is_function_generator(function: &FunctionRef) -> bool {
    match &function.kind {
        FunctionKind::User { program, index, .. } => program
            .functions
            .get(*index as usize)
            .is_some_and(|chunk| chunk.generator_state_slot.is_some() && !chunk.is_async),
        FunctionKind::Native(_) | FunctionKind::Bound { .. } => false,
    }
}

impl std::fmt::Debug for JsFunction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsFunction")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl JsFunction {
    pub fn user(
        program: Rc<Program>,
        index: u32,
        name: Option<JsString>,
        upvalues: Vec<BindingCellRef>,
    ) -> FunctionRef {
        let function: FunctionRef = Rc::new(Self {
            name,
            kind: FunctionKind::User {
                program,
                index,
                upvalues: upvalues.clone(),
            },
            properties: RefCell::new(PropertyMap::default()),
            attributes: RefCell::new(PropertyMap::default()),
            accessors: RefCell::new(PropertyMap::default()),
            proto: RefCell::new(None),
            realm: RefCell::new(crate::vm::creation_realm()),
            is_class_constructor: false,
            constructor_kind: ConstructorKind::Base,
            home_object: RefCell::new(None),
            static_proto: RefCell::new(None),
            constructible: true,
            skips_construct_prototype_read: false,
            intrinsic_prototype_name: None,
        });
        // @trace REQ-PURE-015 GC v1: every closure is a tracked node, so a
        // cycle through a captured cell is reclaimable.
        crate::gc::register_function(&function);
        for cell in &upvalues {
            crate::gc::register_cell(cell);
        }
        function
    }

    /// @trace REQ-BAOJS-028 native function object marked constructible.
    /// Existing native constructors created through this factory remain
    /// constructible; method-like natives use `builtin_method` instead.
    pub fn native(name: &str, function: NativeFunction) -> FunctionRef {
        Self::build_native(name, 0.0, function, true, false, None)
    }

    /// @trace REQ-BAOJS-028 built-in constructor (constructible, own
    /// `length`/`name` from the ECMA-262 table).
    pub fn builtin_constructor(name: &str, length: f64, function: NativeFunction) -> FunctionRef {
        Self::build_native(name, length, function, true, false, Some(name))
    }

    /// @trace REQ-BAOJS-028 a native constructor that never allocates from
    /// `NewTarget.prototype` (Proxy): its `[[Construct]]` skips the
    /// `Get(NewTarget, "prototype")` read.
    pub fn builtin_constructor_skipping_prototype_read(
        name: &str,
        length: f64,
        function: NativeFunction,
    ) -> FunctionRef {
        Self::build_native(name, length, function, true, true, Some(name))
    }

    /// @trace REQ-BAOJS-028 built-in/native method: callable but not a
    /// constructor (`IsConstructor` is false, §10.3).
    pub fn builtin_method(name: &str, length: f64, function: NativeFunction) -> FunctionRef {
        Self::build_native(name, length, function, false, false, None)
    }

    fn build_native(
        name: &str,
        length: f64,
        function: NativeFunction,
        constructible: bool,
        skips_construct_prototype_read: bool,
        intrinsic_prototype_name: Option<&str>,
    ) -> FunctionRef {
        let created: FunctionRef = Rc::new(Self {
            name: Some(JsString::from_str(name)),
            kind: FunctionKind::Native(function),
            properties: RefCell::new(PropertyMap::default()),
            attributes: RefCell::new(PropertyMap::default()),
            accessors: RefCell::new(PropertyMap::default()),
            proto: RefCell::new(None),
            realm: RefCell::new(crate::vm::creation_realm()),
            is_class_constructor: false,
            constructor_kind: ConstructorKind::Base,
            home_object: RefCell::new(None),
            static_proto: RefCell::new(None),
            constructible,
            skips_construct_prototype_read,
            intrinsic_prototype_name: intrinsic_prototype_name.map(str::to_owned),
        });
        // @trace REQ-BAOJS-028 §10.3.3/§10.3.4 own `length` and `name`
        // properties: { writable: false, enumerable: false, configurable: true }.
        created.define_property_with_attributes(
            "length",
            Value::Number(length),
            PropertyAttributes::function_length_name(),
        );
        created.define_property_with_attributes(
            "name",
            Value::String(JsString::from_str(name)),
            PropertyAttributes::function_length_name(),
        );
        // @trace REQ-PURE-015 GC v1: built-in functions are tracked nodes too.
        crate::gc::register_function(&created);
        created
    }

    /// @trace REQ-BAOJS-005 §9.2.6/§9.2.3/§9.2.7 the class-function factory:
    /// the MakeClassConstructor, [[ConstructorKind]] and [[HomeObject]] slots
    /// are decided when the function object is built (a class constructor is
    /// branded before any code can observe it).
    pub fn class_function(
        program: Rc<Program>,
        index: u32,
        name: Option<JsString>,
        upvalues: Vec<BindingCellRef>,
        constructor_kind: ConstructorKind,
        home_object: Option<Value>,
    ) -> FunctionRef {
        let function: FunctionRef = Rc::new(Self {
            name,
            kind: FunctionKind::User {
                program,
                index,
                upvalues: upvalues.clone(),
            },
            properties: RefCell::new(PropertyMap::default()),
            attributes: RefCell::new(PropertyMap::default()),
            accessors: RefCell::new(PropertyMap::default()),
            proto: RefCell::new(None),
            realm: RefCell::new(crate::vm::creation_realm()),
            is_class_constructor: true,
            constructor_kind,
            home_object: RefCell::new(home_object),
            static_proto: RefCell::new(None),
            constructible: true,
            skips_construct_prototype_read: false,
            intrinsic_prototype_name: None,
        });
        crate::gc::register_function(&function);
        for cell in &upvalues {
            crate::gc::register_cell(cell);
        }
        function
    }

    /// @trace REQ-BAOJS-005 §9.2.7 MakeMethod for a non-constructor method
    /// (method/accessor): the [[HomeObject]] metadata is carried by the
    /// function object; the function itself has no `prototype` property and is
    /// not a constructor (§10.3).
    pub fn method_function(
        program: Rc<Program>,
        index: u32,
        name: Option<JsString>,
        upvalues: Vec<BindingCellRef>,
        home_object: Value,
    ) -> FunctionRef {
        let function: FunctionRef = Rc::new(Self {
            name,
            kind: FunctionKind::User {
                program,
                index,
                upvalues: upvalues.clone(),
            },
            properties: RefCell::new(PropertyMap::default()),
            attributes: RefCell::new(PropertyMap::default()),
            accessors: RefCell::new(PropertyMap::default()),
            proto: RefCell::new(None),
            realm: RefCell::new(crate::vm::creation_realm()),
            is_class_constructor: false,
            constructor_kind: ConstructorKind::Base,
            home_object: RefCell::new(Some(home_object)),
            static_proto: RefCell::new(None),
            constructible: false,
            skips_construct_prototype_read: false,
            intrinsic_prototype_name: None,
        });
        crate::gc::register_function(&function);
        for cell in &upvalues {
            crate::gc::register_cell(cell);
        }
        function
    }

    /// @trace REQ-BAOJS-028 §10.3.3 BoundFunctionCreate / §10.3.4
    /// SetFunctionLength + SetFunctionName: the bound exotic function carries
    /// its own non-writable `length`/`name` properties and the three internal
    /// slots as strong GC edges.
    pub fn bound(
        target: Value,
        bound_this: Value,
        bound_args: Vec<Value>,
        name: JsString,
        length: f64,
        prototype: Option<PrototypeValue>,
    ) -> FunctionRef {
        if let Some(prototype) = &prototype {
            crate::gc::note_prototype(prototype);
        }
        let function: FunctionRef = Rc::new(Self {
            name: Some(name.clone()),
            kind: FunctionKind::Bound {
                target: target.clone(),
                bound_this: bound_this.clone(),
                bound_args: bound_args.clone(),
            },
            properties: RefCell::new(PropertyMap::default()),
            attributes: RefCell::new(PropertyMap::default()),
            accessors: RefCell::new(PropertyMap::default()),
            proto: RefCell::new(prototype),
            realm: RefCell::new(None),
            is_class_constructor: false,
            constructor_kind: ConstructorKind::Base,
            home_object: RefCell::new(None),
            static_proto: RefCell::new(None),
            // Bound functions derive IsConstructor from their target dynamically.
            constructible: true,
            skips_construct_prototype_read: false,
            intrinsic_prototype_name: None,
        });
        function.define_property_with_attributes(
            "length",
            Value::Number(length),
            PropertyAttributes::function_length_name(),
        );
        function.define_property_with_attributes(
            "name",
            Value::String(name),
            PropertyAttributes::function_length_name(),
        );
        crate::gc::register_function(&function);
        crate::gc::note_value(&target);
        crate::gc::note_value(&bound_this);
        for argument in &bound_args {
            crate::gc::note_value(argument);
        }
        function
    }

    /// @trace REQ-BAOJS-028 §10.3 IsConstructor for a function object: bound
    /// functions defer to their target; generator/async chunks have no
    /// [[Construct]]; class constructors, ordinary functions and native
    /// constructors are constructible; methods and native built-in methods are
    /// not.
    pub fn is_constructible(&self) -> bool {
        match &self.kind {
            FunctionKind::Bound { target, .. } => target.is_constructor(),
            FunctionKind::Native(_) => self.constructible,
            FunctionKind::User { program, index, .. } => {
                self.constructible
                    && program.functions.get(*index as usize).is_none_or(|chunk| {
                        // @trace REQ-BAOJS-038 arrow functions have no
                        // [[Construct]] (§9.2.3 / OrdinaryIsConstructor).
                        !chunk.is_arrow && !chunk.is_async && chunk.generator_state_slot.is_none()
                    })
            }
        }
    }

    pub fn define(&self, name: &str, value: Value) {
        // @trace REQ-PURE-015 GC v1 write barrier.
        crate::gc::note_value(&value);
        self.properties
            .borrow_mut()
            .insert(PropertyKey::from_str(name), value);
    }

    /// @trace REQ-BAOJS-028 define an own function property with explicit
    /// ECMA-262 attributes (built-in `length`/`name`, fixed Symbol members).
    pub fn define_property_with_attributes(
        &self,
        name: &str,
        value: Value,
        attributes: PropertyAttributes,
    ) {
        let key = PropertyKey::from_str(name);
        crate::gc::note_value(&value);
        self.accessors.borrow_mut().remove(&key);
        self.properties.borrow_mut().insert(key.clone(), value);
        self.attributes.borrow_mut().insert(key, attributes);
    }

    pub fn set_proto(&self, proto: Option<ObjectRef>) {
        self.set_proto_value(proto.map(PrototypeValue::Object));
    }

    /// @trace REQ-BAOJS-028 installs a shared [[Prototype]] edge that may name
    /// either an ordinary object or a function object.
    pub fn set_proto_value(&self, proto: Option<PrototypeValue>) {
        // @trace REQ-PURE-015 GC v1 write barrier on the [[Prototype]] link.
        // The container is addressable as a tracked node (the registry keys
        // functions by Rc pointer), so a raw `&self` pointer is the same
        // identity the collector stores.
        let container_id = self as *const Self as usize;
        let child_id = proto.as_ref().map(PrototypeValue::identity);
        if let Some(proto) = &proto {
            crate::gc::note_prototype(proto);
        }
        if let Some(child_id) = child_id {
            crate::gc::note_node_edge_ids(container_id, child_id);
        }
        *self.proto.borrow_mut() = proto;
    }

    /// @trace REQ-BAOJS-028 write barrier for the [[Prototype]] edge of a
    /// function reached through its owned handle.
    pub fn assign_proto_value(function: &FunctionRef, proto: Option<PrototypeValue>) {
        function.set_proto_value(proto);
    }

    /// @trace REQ-BAOJS-028 convenience wrapper for the object-typed link.
    pub fn set_object_proto(&self, proto: Option<ObjectRef>) {
        self.set_proto(proto);
    }

    /// @trace REQ-BAOJS-037 captures the fixed [[Realm]] of this function at
    /// creation (`GetFunctionRealm` reads this slot, never the mutable link).
    pub fn set_realm(&self, realm: Option<ObjectRef>) {
        if let Some(realm) = &realm {
            self.define_realm_edge(realm.clone());
        } else {
            *self.realm.borrow_mut() = None;
        }
    }

    fn define_realm_edge(&self, realm: ObjectRef) {
        let container_id = self as *const Self as usize;
        let child_id = Rc::as_ptr(&realm) as usize;
        crate::gc::register_object(&realm);
        crate::gc::note_node_edge_ids(container_id, child_id);
        *self.realm.borrow_mut() = Some(realm);
    }
}

/// @trace REQ-BAOJS-002 §6.1.5 a Symbol primitive. ES2020 Symbols are unique,
/// immutable values carrying an optional description. Identity is by internal id,
/// never by description (two symbols with the same description are distinct).
#[derive(Clone)]
pub struct JsSymbol {
    id: u64,
    description: Option<JsString>,
}

impl JsSymbol {
    /// User symbols draw identities from the shared atomic counter. Well-known
    /// symbols use fixed reserved ids (1..=13, ES2020 §6.1.5.1) so that every
    /// realm's `Symbol.iterator` is the same value without a process-global
    /// `OnceLock<JsSymbol>` (whose `Rc` payload is not `Sync`; a fixed id is the
    /// same identity with no sharing).
    pub fn new(description: Option<JsString>) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(WELL_KNOWN_SYMBOL_COUNT + 1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            description,
        }
    }

    fn well_known(id: u64, description: &str) -> Self {
        Self {
            id,
            description: Some(JsString::from_str(description)),
        }
    }

    pub fn description(&self) -> Option<&JsString> {
        self.description.as_ref()
    }

    pub fn identity(&self) -> u64 {
        self.id
    }

    /// @trace REQ-BAOJS-002 §6.1.5 the well-known `Symbol.iterator`.
    pub fn well_known_iterator() -> Self {
        Self::well_known(1, "Symbol.iterator")
    }

    /// @trace REQ-BAOJS-002 §6.1.5 the well-known `Symbol.asyncIterator`.
    pub fn well_known_async_iterator() -> Self {
        Self::well_known(2, "Symbol.asyncIterator")
    }

    /// @trace REQ-BAOJS-002 §6.1.5 the well-known `Symbol.toStringTag`.
    pub fn well_known_to_string_tag() -> Self {
        Self::well_known(3, "Symbol.toStringTag")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.hasInstance`.
    pub fn well_known_has_instance() -> Self {
        Self::well_known(4, "Symbol.hasInstance")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.isConcatSpreadable`.
    pub fn well_known_is_concat_spreadable() -> Self {
        Self::well_known(5, "Symbol.isConcatSpreadable")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.match`.
    pub fn well_known_match() -> Self {
        Self::well_known(6, "Symbol.match")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.matchAll`.
    pub fn well_known_match_all() -> Self {
        Self::well_known(7, "Symbol.matchAll")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.replace`.
    pub fn well_known_replace() -> Self {
        Self::well_known(8, "Symbol.replace")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.search`.
    pub fn well_known_search() -> Self {
        Self::well_known(9, "Symbol.search")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.species`.
    pub fn well_known_species() -> Self {
        Self::well_known(10, "Symbol.species")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.split`.
    pub fn well_known_split() -> Self {
        Self::well_known(11, "Symbol.split")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.toPrimitive`.
    pub fn well_known_to_primitive() -> Self {
        Self::well_known(12, "Symbol.toPrimitive")
    }

    /// @trace REQ-BAOJS-028 §6.1.5.1 the well-known `Symbol.unscopables`.
    pub fn well_known_unscopables() -> Self {
        Self::well_known(13, "Symbol.unscopables")
    }
}

/// The number of reserved well-known symbol identities (ids 1..=13).
const WELL_KNOWN_SYMBOL_COUNT: u64 = 13;

impl PartialEq for JsSymbol {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for JsSymbol {}

impl std::hash::Hash for JsSymbol {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl std::fmt::Debug for JsSymbol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.description {
            Some(text) => write!(f, "Symbol({})", text.to_lossy_string()),
            None => write!(f, "Symbol()"),
        }
    }
}

/// @trace REQ-BAOJS-042 fixed-layout value: every variant occupies the same
/// C-compatible union of a tag (u8 discriminant, variant declaration order) and
/// a payload. `#[repr(C, u8)]` makes the layout depend only on the enum source
/// declaration order, so the CLIF JIT can address `Value` slots by constant tag
/// and payload offsets. The discriminant order must never be reordered or
/// resized — doing so changes every layout constant.
#[derive(Clone)]
#[repr(C, u8)]
pub enum Value {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    /// @trace REQ-PURE-015 the `bigint` primitive (typeof "bigint").
    BigInt(BigIntRef),
    /// @trace REQ-BAOJS-002 §6.1.5 the `symbol` primitive (typeof "symbol").
    Symbol(JsSymbol),
    String(JsString),
    Object(ObjectRef),
    WeakObject(WeakObjectRef),
    Function(FunctionRef),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Undefined => f.write_str("undefined"),
            Self::Null => f.write_str("null"),
            Self::Boolean(value) => write!(f, "{value}"),
            Self::Number(value) => write!(f, "{value}"),
            Self::BigInt(value) => write!(f, "{value}n"),
            Self::Symbol(value) => write!(f, "{value:?}"),
            Self::String(value) => write!(f, "{value:?}"),
            Self::Object(_) => f.write_str("[object]"),
            Self::WeakObject(_) => f.write_str("[weak object]"),
            Self::Function(_) => f.write_str("[function]"),
        }
    }
}

#[derive(Clone, Copy)]
pub enum PrimitiveHint {
    Default,
    Number,
    String,
}

impl Value {
    /// @trace REQ-PURE-015 constructs a BigInt value from a `num-bigint`
    /// BigInt. The caller owns the canonical sign; `num-bigint` normalises
    /// a zero magnitude to `NoSign`.
    pub fn big_int(value: BigInt) -> BigIntRef {
        Rc::new(value)
    }

    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null => "object",
            Self::Boolean(_) => "boolean",
            Self::Number(_) => "number",
            Self::BigInt(_) => "bigint",
            Self::Symbol(_) => "symbol",
            Self::String(_) => "string",
            // @trace REQ-BAOJS-006 §12.5.5 typeof of a Proxy whose target is
            // callable is "function"; every other object is "object".
            Self::Object(_) | Self::WeakObject(_) => {
                if self.is_callable() {
                    "function"
                } else {
                    "object"
                }
            }
            Self::Function(_) => "function",
        }
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Self::Undefined | Self::Null)
    }

    /// @trace REQ-BAOJS-004 a Number view used by the internal array helpers.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }

    /// @trace REQ-BAOJS-006 §7.3.11 HasProperty without trap dispatch: the raw
    /// presence walk over the receiver and its [[Prototype]] chain, where a
    /// proxy is transparent to its target (the target-side check of §9.5.7;
    /// the trap-aware paths live in `Vm`/`builtins`).
    pub fn has_property_ordinary(&self, key: &PropertyKey) -> Result<bool, JsError> {
        const MAX_PROTOTYPE_DEPTH: usize = 100;
        let mut pending: Option<Value> = Some(self.clone());
        let mut depth = 0usize;
        while let Some(value) = pending {
            let (present, next) = match &value {
                Self::Function(function) => {
                    if function.properties.borrow().contains_key(key)
                        || function.accessors.borrow().contains_key(key)
                    {
                        return Ok(true);
                    }
                    (
                        false,
                        function
                            .proto
                            .borrow()
                            .clone()
                            .map(|proto| proto.to_value()),
                    )
                }
                Self::WeakObject(weak) => {
                    let object = weak
                        .upgrade()
                        .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
                    (false, Some(Self::Object(object)))
                }
                Self::Object(object) => {
                    let borrowed = object.borrow();
                    match &borrowed.collection {
                        Some(CollectionSlot::Proxy(proxy)) if !proxy.revoked => {
                            return proxy.target.has_property_ordinary(key);
                        }
                        _ => (
                            borrowed.has(key),
                            borrowed
                                .prototype
                                .clone()
                                .map(|prototype| prototype.to_value()),
                        ),
                    }
                }
                _ => {
                    return Err(JsError::internal(
                        "HasProperty called on a non-object target",
                    ));
                }
            };
            if present {
                return Ok(true);
            }
            pending = next;
            depth += 1;
            if depth > MAX_PROTOTYPE_DEPTH {
                return Err(JsError::internal(
                    "prototype chain exceeds the implemented depth limit",
                ));
            }
        }
        Ok(false)
    }

    /// @trace REQ-BAOJS-006 §10.4/§12.5.5 a Proxy whose target is callable is
    /// itself callable, exactly like §10.4 step 2 (`IsCallable` of the target).
    /// The recursive walk terminates because §9.5.14 rejects a revoked proxy as
    /// a *new* proxy target, so the chain is finite by construction.
    pub fn is_callable(&self) -> bool {
        match self {
            Self::Function(_) => true,
            Self::Object(object) => {
                let target = {
                    let borrowed = object.borrow();
                    match &borrowed.collection {
                        Some(CollectionSlot::Proxy(proxy)) if !proxy.revoked => {
                            Some(proxy.target.clone())
                        }
                        _ => None,
                    }
                };
                target.is_some_and(|target| target.is_callable())
            }
            _ => false,
        }
    }

    /// @trace REQ-BAOJS-006 §10.4 IsConstructor for a proxy: a proxy is a
    /// constructor exactly when its target is one, and a revoked proxy is
    /// neither callable nor constructible.
    pub fn is_constructor(&self) -> bool {
        match self {
            Self::Function(function) => function.is_constructible(),
            Self::Object(object) => {
                let target = {
                    let borrowed = object.borrow();
                    match &borrowed.collection {
                        Some(CollectionSlot::Proxy(proxy)) if !proxy.revoked => {
                            Some(proxy.target.clone())
                        }
                        _ => None,
                    }
                };
                target.is_some_and(|target| target.is_constructor())
            }
            _ => false,
        }
    }

    /// Whether the value is an ECMAScript primitive (everything except the
    /// object-shaped), the distinction `ToPrimitive` tests its results by.
    /// @trace REQ-PURE-015
    pub fn is_primitive(&self) -> bool {
        !matches!(
            self,
            Self::Object(_) | Self::WeakObject(_) | Self::Function(_)
        )
    }

    pub fn to_boolean(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Boolean(value) => *value,
            Self::Number(value) => *value != 0.0 && !value.is_nan(),
            Self::BigInt(value) => value.sign() != Sign::NoSign,

            Self::String(value) => !value.is_empty(),
            Self::Symbol(_) => true,
            Self::Object(_) | Self::WeakObject(_) | Self::Function(_) => true,
        }
    }

    pub fn to_string(&self) -> Result<JsString, JsError> {
        match self {
            Self::Undefined => Ok(JsString::from_str("undefined")),
            Self::Null => Ok(JsString::from_str("null")),
            Self::Boolean(value) => Ok(JsString::from_str(if *value { "true" } else { "false" })),
            Self::Number(value) => Ok(JsString::from_str(&number::to_string(*value))),
            Self::BigInt(value) => Ok(JsString::from_str(&number::bigint_to_string(value))),
            // @trace REQ-BAOJS-002 §7.1.17 ToString(Symbol) throws a TypeError;
            // the readable "Symbol(description)" form is only produced by the
            // explicit `Symbol.prototype.toString` method.
            Self::Symbol(_) => Err(JsError::type_error(
                "Cannot convert a Symbol value to a string",
            )),
            Self::String(value) => Ok(value.clone()),
            Self::Object(_) | Self::WeakObject(_) | Self::Function(_) => Err(JsError::unsupported(
                "ToString of an object requires the VM conversion (Vm::to_string)",
            )),
        }
    }

    /// Primitive-only `ToNumber`; object receivers go through
    /// `Vm::to_number`. A BigInt has no `ToNumber` without an explicit
    /// conversion: §7.1.4 throws a TypeError here (never an approximate
    /// f64), which the VM surfaces as the specified error.
    /// @trace REQ-PURE-015
    pub fn to_number(&self) -> Result<f64, JsError> {
        match self {
            Self::Undefined => Ok(f64::NAN),
            Self::Null => Ok(0.0),
            Self::Boolean(value) => Ok(if *value { 1.0 } else { 0.0 }),
            Self::Number(value) => Ok(*value),
            Self::BigInt(_) => Err(JsError::type_error(
                "Cannot convert a BigInt value to a number",
            )),
            // @trace REQ-BAOJS-002 §7.1.4 ToNumber(Symbol) throws a TypeError.
            Self::Symbol(_) => Err(JsError::type_error(
                "Cannot convert a Symbol value to a number",
            )),
            Self::String(value) => Ok(number::from_string(value)),
            Self::Object(_) | Self::WeakObject(_) | Self::Function(_) => Err(JsError::unsupported(
                "ToNumber of an object requires the VM conversion (Vm::to_number)",
            )),
        }
    }

    /// Primitive-only `ToPropertyKey`; object receivers go through
    /// `Vm::to_property_key`. @trace REQ-PURE-015
    pub fn to_property_key(&self) -> Result<PropertyKey, JsError> {
        match self {
            Self::Undefined => Ok(PropertyKey::from_str("undefined")),
            Self::Null => Ok(PropertyKey::from_str("null")),
            Self::Boolean(value) => {
                Ok(PropertyKey::from_str(if *value { "true" } else { "false" }))
            }
            Self::Number(value) => Ok(PropertyKey::from_str(&number::to_string(*value))),
            Self::BigInt(value) => Ok(PropertyKey::from_str(&number::bigint_to_string(value))),
            // @trace REQ-BAOJS-002 §7.1.14 ToPropertyKey: a Symbol argument is
            // already a property key; it is returned unchanged (never stringified).
            Self::Symbol(value) => Ok(PropertyKey::Symbol(value.clone())),
            Self::String(value) => Ok(PropertyKey::from_string(value)),
            Self::Object(_) | Self::WeakObject(_) | Self::Function(_) => Err(JsError::unsupported(
                "ToPropertyKey of an object requires the VM conversion (Vm::to_property_key)",
            )),
        }
    }

    fn object_identity(&self, other: &Self) -> Option<bool> {
        match (self, other) {
            (Self::Object(left), Self::Object(right)) => Some(Rc::ptr_eq(left, right)),
            (Self::Function(left), Self::Function(right)) => Some(Rc::ptr_eq(left, right)),
            (Self::Object(left), Self::WeakObject(right)) => Some(
                right
                    .upgrade()
                    .is_some_and(|right| Rc::ptr_eq(left, &right)),
            ),
            (Self::WeakObject(left), Self::Object(right)) => {
                Some(left.upgrade().is_some_and(|left| Rc::ptr_eq(&left, right)))
            }
            (Self::WeakObject(left), Self::WeakObject(right)) => {
                Some(match (left.upgrade(), right.upgrade()) {
                    (Some(left), Some(right)) => Rc::ptr_eq(&left, &right),
                    _ => false,
                })
            }
            (Self::Function(_), Self::Object(_) | Self::WeakObject(_))
            | (Self::Object(_) | Self::WeakObject(_), Self::Function(_)) => Some(false),
            // @trace REQ-BAOJS-002 §6.1.5 Symbol identity is by internal id;
            // two distinct JsSymbol values are never the same even when their
            // descriptions match. This arm feeds strict_equals/same_value so
            // Symbol primitives compare by identity, not description text.
            (Self::Symbol(left), Self::Symbol(right)) => Some(left == right),
            (Self::Symbol(_), _) | (_, Self::Symbol(_)) => Some(false),
            _ => None,
        }
    }

    pub fn strict_equals(&self, other: &Self) -> bool {
        if let Some(equal) = self.object_identity(other) {
            return equal;
        }
        matches!(
            (self, other),
            (Self::Undefined, Self::Undefined)
                | (Self::Null, Self::Null)
                | (Self::Boolean(true), Self::Boolean(true))
                | (Self::Boolean(false), Self::Boolean(false))
        ) || match (self, other) {
            (Self::Number(left), Self::Number(right)) => left == right,
            // @trace REQ-PURE-015 BigInt strict equality is numeric equality
            // of the values, never `Rc` identity (a literal may be re-parsed).
            (Self::BigInt(left), Self::BigInt(right)) => left == right,
            // @trace REQ-BAOJS-002 §6.1.5 Symbol equality is identity (the
            // internal id), never description text.
            (Self::Symbol(left), Self::Symbol(right)) => left == right,
            (Self::String(left), Self::String(right)) => left == right,
            _ => false,
        }
    }

    pub fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number(left), Self::Number(right)) => {
                if left.is_nan() && right.is_nan() {
                    true
                } else if *left == 0.0 && *right == 0.0 {
                    left.is_sign_negative() == right.is_sign_negative()
                } else {
                    left == right
                }
            }
            _ => self.strict_equals(other),
        }
    }

    /// @trace REQ-BAOJS-030 the own-property face of a primitive receiver:
    /// only a String primitive carries own properties (`length` and its
    /// canonical code-unit indices, §10.4.3 String exotic object). Every
    /// prototype member is resolved against the realm's intrinsic prototype by
    /// `Vm::ordinary_get_with_receiver`; `Value::get_property` has no realm
    /// context, so it serves only this realm-independent own face.
    pub(crate) fn primitive_own_property(&self, key: &PropertyKey) -> Option<Value> {
        let Self::String(value) = self else {
            return None;
        };
        if let PropertyKey::Index(index) = key {
            return usize::try_from(*index)
                .ok()
                .and_then(|index| value.as_utf16().get(index))
                .map(|unit| Self::String(JsString::from_code_unit(*unit)));
        }
        if matches!(key, PropertyKey::Name(name) if is_length(name)) {
            return Some(Self::Number(value.len() as f64));
        }
        None
    }

    /// Own property read. Arrays expose indexed elements and `length`; strings
    /// expose code units and `length`; functions expose their property bag.
    /// @trace REQ-PURE-015 object/array/function reads fall through to the
    /// [[Prototype]] chain (data properties only). An in-bounds array hole is
    /// an absent own property, so it follows the same ordinary chain walk.
    /// @trace REQ-BAOJS-030 primitives serve only their realm-independent own
    /// face here; prototype members (`charAt`, `toUpperCase`, `toString`,
    /// `Symbol.iterator`, ...) are resolved against the realm's intrinsic
    /// prototype by the VM-aware lookup.
    pub fn get_property(&self, key: &PropertyKey) -> Result<Value, JsError> {
        match self {
            Self::Object(object) => {
                let next;
                {
                    let borrowed = object.borrow();
                    // @trace REQ-BAOJS-006 a Proxy object routes ordinary
                    // reads through its `get` trap (§9.5.8). The slot is
                    // cloned out before the borrow is dropped.
                    if let Some(crate::object::CollectionSlot::Proxy(proxy)) = &borrowed.collection
                    {
                        let proxy = proxy.clone();
                        drop(borrowed);
                        return proxy_get_property(&proxy, key);
                    }
                    // @trace REQ-BAOJS-003 a Map/Set instance is an ordinary
                    // object for `Get`; its `size` accessor is answered by
                    // `JsObject::get` from the internal slot, and every other
                    // key here is a user-installed own property.
                    if let Some(value) = borrowed.get(key) {
                        return Ok(value);
                    }
                    // @trace REQ-PURE-015 an in-bounds array hole is an absent
                    // own property, not an engine boundary: the read follows
                    // the ordinary [[Prototype]] chain below, so
                    // `[1, , 3][1]` with `Array.prototype[1]` installed finds
                    // the inherited value and otherwise yields `undefined`
                    // (§10.1.8.1 OrdinaryGet). The former early `Unsupported`
                    // arm is deleted, not retained.
                    // @trace REQ-PURE-015 the `$262` host object follows the
                    // ordinary miss path: a member it does not implement is
                    // genuinely absent (prototype is None → `undefined`), so
                    // `typeof $262.agent` is "undefined" and calling it raises
                    // the ordinary "undefined is not a function" TypeError —
                    // the same shape a compliant host with a reduced face
                    // produces. The former fake-present arm that turned a miss
                    // into `Unsupported(host-api)` is deleted, not retained.
                    next = borrowed
                        .prototype
                        .clone()
                        .map(|prototype| prototype.to_value());
                }
                Self::lookup_chain(next.as_ref().and_then(PrototypeValue::from_value), key)
            }
            Self::WeakObject(weak) => {
                let object = weak
                    .upgrade()
                    .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
                Self::Object(object).get_property(key)
            }
            Self::Function(function) => {
                if let Some(value) = function.properties.borrow().get(key).cloned() {
                    return Ok(value);
                }
                Self::lookup_chain(function.proto.borrow().clone(), key)
            }
            Self::String(_)
            | Self::BigInt(_)
            | Self::Boolean(_)
            | Self::Number(_)
            | Self::Symbol(_) => Ok(self.primitive_own_property(key).unwrap_or(Self::Undefined)),
            Self::Undefined | Self::Null => Err(JsError::type_error(
                "cannot read property of null or undefined",
            )),
        }
    }

    /// Walks a [[Prototype]] chain for a data property. The depth guard is a
    /// fail-closed invariant: this slice has no user-visible prototype setter,
    /// so exceeding it means an engine bug, not a program error.
    /// @trace REQ-PURE-015
    fn lookup_chain(start: Option<PrototypeValue>, key: &PropertyKey) -> Result<Value, JsError> {
        const MAX_PROTOTYPE_DEPTH: usize = 100;
        let mut current = start;
        let mut depth = 0;
        while let Some(prototype) = current {
            let next = match &prototype {
                PrototypeValue::Object(object) => {
                    let borrowed = object.borrow();
                    if let Some(value) = borrowed.get(key) {
                        return Ok(value);
                    }
                    borrowed.prototype.clone()
                }
                PrototypeValue::Function(function) => {
                    if let Some(value) = function.properties.borrow().get(key).cloned() {
                        return Ok(value);
                    }
                    function.proto.borrow().clone()
                }
            };
            current = next;
            depth += 1;
            if depth > MAX_PROTOTYPE_DEPTH {
                return Err(JsError::internal(
                    "prototype chain exceeds the implemented depth limit",
                ));
            }
        }
        Ok(Value::Undefined)
    }

    /// Own property write. Primitive writes require semantics not implemented
    /// in P1 and therefore fail explicitly.
    /// @trace REQ-BAOJS-006 a Proxy write goes through the `set` trap (§9.5.9);
    /// the trap needs the VM, so a present trap fails loudly and the trap-absent
    /// path writes the target (exactly the specified fallback).
    pub fn set_property(&self, key: PropertyKey, value: Self) -> Result<(), JsError> {
        if let Self::Object(object) = self
            && let Some(proxy) = proxy_slots(object)
        {
            if proxy.revoked {
                return Err(JsError::type_error(
                    "Cannot perform 'set' on a revoked proxy",
                ));
            }
            let Some(handler) = proxy.handler.clone() else {
                return Err(JsError::type_error(
                    "Cannot perform 'set' on a revoked proxy",
                ));
            };
            match handler.get_property(&PropertyKey::from_str("set")) {
                Ok(Value::Undefined) | Err(_) => {
                    return proxy.target.set_property(key, value);
                }
                Ok(trap) if trap.is_callable() => {
                    return Err(JsError::unsupported(
                        "proxy 'set' trap dispatch requires the VM property-access pipeline (P2)",
                    ));
                }
                Ok(_) => {
                    return Err(JsError::type_error(
                        "proxy handler's 'set' trap is not callable",
                    ));
                }
            }
        }
        // @trace REQ-PURE-015 GC v1 write barrier: register both ends of the
        // new edge and remember old→young references for minor collection.
        crate::gc::note_edge(self, &value);
        match self {
            Self::Object(object) => object.borrow_mut().set(key, value),
            Self::WeakObject(weak) => {
                let object = weak
                    .upgrade()
                    .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
                Self::Object(object).set_property(key, value)
            }
            Self::Function(function) => {
                // @trace REQ-BAOJS-014 a data write replaces a same-key own
                // accessor (the key lives in exactly one of the two tables).
                function.accessors.borrow_mut().remove(&key);
                function.properties.borrow_mut().insert(key, value);
                Ok(())
            }
            Self::Undefined | Self::Null => Err(JsError::type_error(
                "cannot set property of null or undefined",
            )),
            Self::Boolean(_)
            | Self::Number(_)
            | Self::String(_)
            | Self::BigInt(_)
            | Self::Symbol(_) => Err(JsError::unsupported(
                "writing primitive properties requires P2 semantics",
            )),
        }
    }

    /// The value's [[Prototype]] link, if any. Functions link to
    /// `Function.prototype`; objects use their stored link; primitives have
    /// none (their wrappers are a P2 surface). @trace REQ-PURE-015
    /// @trace REQ-BAOJS-006 a proxy delegates to its target's [[Prototype]]
    /// (§9.5.1 step 6.1 without a trap); the trap-aware path lives in
    /// `proxy_get_prototype_of`.
    pub fn prototype_of(&self) -> Option<PrototypeValue> {
        match self {
            Self::Object(object) => {
                let proxy_target = {
                    let borrowed = object.borrow();
                    match &borrowed.collection {
                        Some(CollectionSlot::Proxy(proxy)) if !proxy.revoked => {
                            Some(proxy.target.clone())
                        }
                        _ => None,
                    }
                };
                match proxy_target {
                    Some(target) => target.prototype_of(),
                    None => object.borrow().prototype.clone(),
                }
            }
            Self::WeakObject(weak) => weak
                .upgrade()
                .and_then(|object| object.borrow().prototype.clone()),
            Self::Function(function) => function.proto.borrow().clone(),
            _ => None,
        }
    }

    /// @trace REQ-BAOJS-028 the [[Prototype]] link projected to a JS value.
    pub fn prototype_of_value(&self) -> Value {
        match self.prototype_of() {
            Some(prototype) => prototype.to_value(),
            None => Self::Null,
        }
    }

    /// Readable text for a thrown value, for uncaught-exception reports:
    /// `Error`-shaped objects become `Name: message`; other values use their
    /// string form. Reading `name`/`message` may fail on exotic receivers;
    /// those failures only degrade the report text and never mask the throw
    /// itself, so they fall back to `debug_string`. @trace REQ-PURE-015
    pub fn thrown_text(&self) -> String {
        let name = self
            .get_property(&PropertyKey::from_str("name"))
            .ok()
            .and_then(|value| match value {
                Self::String(text) => Some(text.to_lossy_string()),
                _ => None,
            });
        let message = self
            .get_property(&PropertyKey::from_str("message"))
            .ok()
            .and_then(|value| match value {
                Self::String(text) => Some(text.to_lossy_string()),
                Self::Undefined => Some(String::new()),
                other => Some(other.debug_string()),
            });
        match name {
            Some(name) if !name.is_empty() => {
                let message = message.unwrap_or_default();
                if message.is_empty() {
                    name
                } else {
                    format!("{name}: {message}")
                }
            }
            _ => match self.to_string() {
                Ok(text) => text.to_lossy_string(),
                Err(_) => self.debug_string(),
            },
        }
    }

    pub fn debug_string(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_owned(),
            Self::Null => "null".to_owned(),
            Self::Boolean(value) => value.to_string(),
            Self::Number(value) => number::to_string(*value),
            Self::BigInt(value) => number::bigint_to_string(value),
            Self::Symbol(value) => format!("{value:?}"),
            Self::String(value) => value.to_lossy_string(),
            Self::Object(object) => {
                // @trace REQ-BAOJS-003 @trace REQ-BAOJS-006 the collection and
                // proxy instances of this engine stringify to their
                // specification [[Class]]-shaped debug tag.
                if let Some(collection) = &object.borrow().collection {
                    return match collection {
                        CollectionSlot::Map(_) => "[object Map]".to_owned(),
                        CollectionSlot::Set(_) => "[object Set]".to_owned(),
                        CollectionSlot::WeakMap(_) => "[object WeakMap]".to_owned(),
                        CollectionSlot::WeakSet(_) => "[object WeakSet]".to_owned(),
                        CollectionSlot::WeakRef(_) => "[object WeakRef]".to_owned(),
                        CollectionSlot::Proxy(_) => "[object Proxy]".to_owned(),
                        CollectionSlot::MapIterator(_) => "[object Map Iterator]".to_owned(),
                        CollectionSlot::SetIterator(_) => "[object Set Iterator]".to_owned(),
                        CollectionSlot::ArrayIterator(_) => "[object Array Iterator]".to_owned(),
                        CollectionSlot::StringIterator(_) => "[object String Iterator]".to_owned(),
                        CollectionSlot::RegExp(_) => "[object RegExp]".to_owned(),
                    };
                }
                match &object.borrow().kind {
                    ObjectKind::Array(elements) => {
                        let parts: Vec<String> = elements
                            .iter()
                            .map(|element| match element {
                                Some(value) => value.debug_string(),
                                None => String::new(),
                            })
                            .collect();
                        format!("[{}]", parts.join(","))
                    }
                    ObjectKind::Ordinary => "[object Object]".to_owned(),
                    ObjectKind::HostApi => "[object $262]".to_owned(),
                    // @trace REQ-PURE-015 readable form for the arguments object.
                    ObjectKind::Arguments { .. } => "[object Arguments]".to_owned(),
                }
            }
            Self::WeakObject(weak) => match weak.upgrade() {
                Some(object) => Self::Object(object).debug_string(),
                None => "[weak object]".to_owned(),
            },
            Self::Function(_) => "[function]".to_owned(),
        }
    }

    pub fn as_object(&self) -> Option<ObjectRef> {
        match self {
            Self::Object(object) => Some(object.clone()),
            Self::WeakObject(weak) => weak.upgrade(),
            _ => None,
        }
    }
}

/// @trace REQ-BAOJS-006 §9.5.8 `[[Get]]` internal method of a Proxy. It is
/// called from `Value::get_property` (no VM context available) and from the
/// Reflect handlers (with a VM). The trap itself is only invoked where a VM
/// is in hand; here we implement the trap-absent delegation path and the
/// non-callable-trap TypeError so that ordinary reads are exact for proxies
/// whose `get` trap is missing, while a present trap fails loudly instead of
/// silently returning the target's value.
pub fn proxy_get_property(proxy: &ProxyObject, key: &PropertyKey) -> Result<Value, JsError> {
    if proxy.revoked {
        return Err(JsError::type_error(
            "Cannot perform 'get' on a revoked proxy",
        ));
    }
    let handler = proxy
        .handler
        .as_ref()
        .ok_or_else(|| JsError::type_error("Cannot perform 'get' on a revoked proxy"))?;
    let trap = handler.get_property(&PropertyKey::from_str("get"));
    match trap {
        Ok(Value::Undefined) | Err(_) => {
            // §9.5.8 step 4: no `get` trap => target.[[Get]].
            proxy.target.get_property(key)
        }
        Ok(trap) if trap.is_callable() => Err(JsError::unsupported(
            "proxy 'get' trap dispatch requires the VM property-access pipeline (P2)",
        )),
        Ok(_) => Err(JsError::type_error(
            "proxy handler's 'get' trap is not callable",
        )),
    }
}

/// @trace REQ-BAOJS-006 §9.5.9/§9.5.10/§9.5.11 the raw target-side views the
/// trap dispatch reads: presence, own keys and deletion of an own property,
/// all on the target object without any trap dispatch.
pub fn ordinary_delete_own(object: &ObjectRef, key: &PropertyKey) -> bool {
    let mut borrowed = object.borrow_mut();
    // Array elements live outside the ordinary property table (in the
    // `Array` kind's element list), so deleting an index must clear that slot
    // rather than only removing from `properties` (which is a no-op for
    // indices). `length` is non-configurable on arrays, so deleting it
    // returns `false`.
    if matches!(&borrowed.kind, ObjectKind::Array(_)) {
        match key {
            PropertyKey::Index(index) => {
                // A non-configurable element (frozen template array) cannot be
                // deleted; a configurable one becomes a hole and loses its
                // descriptor entry.
                if borrowed
                    .attributes
                    .get(key)
                    .is_some_and(|attributes| !attributes.configurable)
                {
                    return false;
                }
                if let ObjectKind::Array(elements) = &mut borrowed.kind {
                    if let Some(slot) = elements.get_mut(*index as usize) {
                        *slot = None;
                    }
                }
                borrowed.accessors.remove(key);
                borrowed.attributes.remove(key);
                return true;
            }
            PropertyKey::Name(name) if is_length(name) => return false,
            _ => {}
        }
    }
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
    // @trace REQ-BAOJS-042 deleting an own data property leaves the inline
    // slot shape tree: invalidate first (materializing slots into
    // `properties`), then remove from the tables.
    borrowed.invalidate_shape();
    borrowed.properties.remove(key);
    borrowed.accessors.remove(key);
    borrowed.attributes.remove(key);
    true
}

#[cfg(test)]
mod string_property_tests {
    use super::{JsString, Value};
    use crate::object::PropertyKey;

    #[test]
    fn string_own_properties_and_prototype_face() {
        let text = Value::String(JsString::from_str("abc"));
        assert!(matches!(
            text.get_property(&PropertyKey::from_str("length")).unwrap(),
            Value::Number(length) if length == 3.0
        ));
        assert!(matches!(
            text.get_property(&PropertyKey::Index(1)).unwrap(),
            Value::String(character) if character.to_lossy_string() == "b"
        ));
        // An out-of-range index is an ordinary miss: `undefined`, not a
        // placeholder error. @trace REQ-PURE-015
        assert!(matches!(
            text.get_property(&PropertyKey::Index(9)).unwrap(),
            Value::Undefined
        ));
        // Prototype members are resolved against the realm's String.prototype
        // by the VM-aware lookup (REQ-BAOJS-030); the realm-free helper only
        // serves the primitive's own properties.
        assert!(matches!(
            text.get_property(&PropertyKey::from_str("charAt")).unwrap(),
            Value::Undefined
        ));
        assert!(matches!(
            text.get_property(&PropertyKey::from_str("noSuchMember"))
                .unwrap(),
            Value::Undefined
        ));
    }
}
