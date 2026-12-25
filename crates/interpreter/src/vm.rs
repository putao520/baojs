//! Tier-0 register interpreter. It executes decoded bytecode instructions; no
//! AST node is visited at runtime.
//!
//! @trace REQ-PURE-015 exception slice: frames carry a runtime handler stack
//! fed by `TryPush`/`TryPop`; `Throw` dispatches innermost-first through that
//! stack (popping frames when a frame has no handler), so nested and
//! re-entrant `try` blocks work without static pc scanning. Object-model
//! slice: `LoadThis` receiver frames, `CallMethod` receiver binding,
//! `Construct` and `InstanceOf`.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use baojs_bytecode::{BinaryOp, Constant, Instruction, Program, Register, UnaryOp, UpvalueSource};

#[path = "promise.rs"]
pub(crate) mod promise;

use num_bigint::{BigInt, Sign};

use crate::builtins;
use crate::error::JsError;
use crate::modules::linker::{ModuleGraph, ModuleId};
use crate::number;
use crate::object::{
    JsObject, ObjectKind, ObjectRef, PropertyAttributes, PropertyKey, PrototypeValue,
    define_with_attributes, define_with_attributes_keyed,
};
use crate::string::JsString;
use crate::value::{
    BigIntRef, BindingCell, BindingCellRef, FunctionKind, FunctionRef, JsFunction, PrimitiveHint,
    Value, WeakObjectRef,
};

/// @trace REQ-BAOJS-037 a realm's intrinsic bindings captured at realm
/// installation, used to implement `GetFunctionRealm` (the realm of a
/// `NewTarget` function) and to resolve the Intl intrinsics and
/// `%Intl%.[[FallbackSymbol]]` independently of mutable global properties.
#[derive(Clone)]
pub(crate) struct RealmSnapshot {
    pub(crate) global: ObjectRef,
    pub(crate) object_prototype: ObjectRef,
    pub(crate) array_prototype: ObjectRef,
    pub(crate) function_prototype: ObjectRef,
    pub(crate) fallback_symbol: crate::value::JsSymbol,
    pub(crate) constructors: Vec<(String, FunctionRef)>,
    pub(crate) prototypes: Vec<(String, ObjectRef)>,
}

impl RealmSnapshot {
    pub(crate) fn constructor(&self, name: &str) -> Option<FunctionRef> {
        self.constructors
            .iter()
            .find_map(|(entry, constructor)| (entry == name).then(|| constructor.clone()))
    }

    pub(crate) fn prototype(&self, name: &str) -> Option<ObjectRef> {
        self.prototypes
            .iter()
            .find_map(|(entry, prototype)| (entry == name).then(|| prototype.clone()))
    }

    /// @trace REQ-BAOJS-028 the realm intrinsic prototype named `name`
    /// (`"Error"`, `"Array"`, `"Function"`, ...) captured at realm
    /// installation; used by `GetPrototypeFromConstructor`'s non-object
    /// fallback in the `NewTarget` realm.
    pub(crate) fn intrinsic_prototype(&self, name: &str) -> Option<ObjectRef> {
        self.prototype(name)
    }
}

struct RealmRecord {
    global: std::rc::Weak<RefCell<JsObject>>,
    object_prototype: std::rc::Weak<RefCell<JsObject>>,
    array_prototype: std::rc::Weak<RefCell<JsObject>>,
    function_prototype: std::rc::Weak<RefCell<JsObject>>,
    fallback_symbol: crate::value::JsSymbol,
    constructors: Vec<(String, std::rc::Weak<JsFunction>)>,
    prototypes: Vec<(String, std::rc::Weak<RefCell<JsObject>>)>,
}

thread_local! {
    static REALM_REGISTRY: RefCell<Vec<RealmRecord>> = const { RefCell::new(Vec::new()) };
    static CREATION_REALM: RefCell<Option<ObjectRef>> = const { RefCell::new(None) };
    static EXECUTION_REALM: RefCell<Option<ObjectRef>> = const { RefCell::new(None) };
}

/// @trace REQ-BAOJS-037 scopes bulk builtin creation (a realm install) to
/// its fixed global so every function object built during that install
/// captures the same realm slot without deriving it from mutable links.
pub(crate) struct RealmCreationGuard {
    previous: Option<ObjectRef>,
}

impl Drop for RealmCreationGuard {
    fn drop(&mut self) {
        CREATION_REALM.with(|slot| {
            *slot.borrow_mut() = self.previous.take();
        });
    }
}

pub(crate) fn enter_realm_creation(global: &ObjectRef) -> RealmCreationGuard {
    let previous = CREATION_REALM.with(|slot| slot.borrow_mut().replace(global.clone()));
    RealmCreationGuard { previous }
}

/// @trace REQ-BAOJS-037 scopes VM execution to its fixed realm so runtime
/// function creation (promise capability functions, cached Intl bound
/// methods, dynamic functions) captures the realm actually executing them.
pub(crate) struct ExecutionRealmGuard {
    previous: Option<ObjectRef>,
}

impl Drop for ExecutionRealmGuard {
    fn drop(&mut self) {
        EXECUTION_REALM.with(|slot| {
            *slot.borrow_mut() = self.previous.take();
        });
    }
}

pub(crate) fn enter_execution_realm(global: &ObjectRef) -> ExecutionRealmGuard {
    let previous = EXECUTION_REALM.with(|slot| slot.borrow_mut().replace(global.clone()));
    ExecutionRealmGuard { previous }
}

pub(crate) fn creation_realm() -> Option<ObjectRef> {
    CREATION_REALM
        .with(|slot| slot.borrow().clone())
        .or_else(|| EXECUTION_REALM.with(|slot| slot.borrow().clone()))
}

/// @trace REQ-BAOJS-037 returns the realm global whose intrinsic
/// `Function.prototype` / `Object.prototype` is `prototype`, for constructors
/// created outside the install guard (for example `install_test262` natives).
pub(crate) fn realm_global_for_prototype(prototype: &ObjectRef) -> Option<ObjectRef> {
    REALM_REGISTRY.with(|registry| {
        registry.borrow().iter().find_map(|record| {
            let function_prototype = record.function_prototype.upgrade()?;
            let object_prototype = record.object_prototype.upgrade()?;
            (Rc::ptr_eq(&function_prototype, prototype) || Rc::ptr_eq(&object_prototype, prototype))
                .then(|| record.global.upgrade())
                .flatten()
        })
    })
}

/// @trace REQ-BAOJS-037 registers a realm's intrinsic identity (global and
/// intrinsic `Object.prototype`/`Function.prototype`) plus its
/// `%Intl%.[[FallbackSymbol]]`. Called once per realm from `install` and again
/// by `install_intl` to bind the realm's fallback symbol; existing intrinsic
/// registrations are preserved.
pub(crate) fn register_intl_realm(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
    fallback_symbol: crate::value::JsSymbol,
) {
    let array_prototype = match builtins::resolve_prototype(global, "Array") {
        Ok(prototype) => prototype,
        Err(error) => panic!("realm is not installed: {error}"),
    };
    REALM_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.retain(|record| record.global.strong_count() > 0);
        if let Some(position) = registry.iter().position(|existing| {
            existing
                .global
                .upgrade()
                .is_some_and(|existing_global| Rc::ptr_eq(&existing_global, global))
        }) {
            let record = &mut registry[position];
            record.object_prototype = Rc::downgrade(object_prototype);
            record.function_prototype = Rc::downgrade(function_prototype);
            record.array_prototype = Rc::downgrade(&array_prototype);
            record.fallback_symbol = fallback_symbol;
            return;
        }
        registry.push(RealmRecord {
            global: Rc::downgrade(global),
            object_prototype: Rc::downgrade(object_prototype),
            array_prototype: Rc::downgrade(&array_prototype),
            function_prototype: Rc::downgrade(function_prototype),
            fallback_symbol,
            constructors: Vec::new(),
            prototypes: Vec::new(),
        });
    });
}

/// @trace REQ-BAOJS-037 records one Intl intrinsic constructor and its
/// prototype in the realm identified by the intrinsic `Function.prototype`.
pub(crate) fn register_intl_intrinsic(
    function_prototype: &ObjectRef,
    name: &str,
    constructor: &FunctionRef,
    prototype: &ObjectRef,
) {
    REALM_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        for record in registry.iter_mut() {
            let Some(record_function_prototype) = record.function_prototype.upgrade() else {
                continue;
            };
            if Rc::ptr_eq(&record_function_prototype, function_prototype) {
                record
                    .constructors
                    .push((name.to_owned(), Rc::downgrade(constructor)));
                record
                    .prototypes
                    .push((name.to_owned(), Rc::downgrade(prototype)));
            }
        }
    });
}

/// @trace REQ-BAOJS-039 records a realm-internal prototype (the `%Segments
/// .prototype%` / `%SegmentIterator.prototype%` intrinsics) in the realm
/// identified by the intrinsic `Function.prototype`, so bindings resolve it
/// without consulting mutable global properties.
pub(crate) fn register_intl_prototype(
    function_prototype: &ObjectRef,
    name: &str,
    prototype: &ObjectRef,
) {
    REALM_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        for record in registry.iter_mut() {
            let Some(record_function_prototype) = record.function_prototype.upgrade() else {
                continue;
            };
            if Rc::ptr_eq(&record_function_prototype, function_prototype) {
                record
                    .prototypes
                    .push((name.to_owned(), Rc::downgrade(prototype)));
            }
        }
    });
}

/// @trace REQ-BAOJS-028 core intrinsic constructor names captured at realm
/// installation for `GetPrototypeFromConstructor`'s non-object fallback.
const CORE_INTRINSIC_PROTOTYPES: [&str; 20] = [
    "Object",
    "Function",
    "Array",
    "Error",
    "TypeError",
    "ReferenceError",
    "RangeError",
    "SyntaxError",
    "EvalError",
    "Date",
    "RegExp",
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "WeakRef",
    "Number",
    "String",
    "Boolean",
    "Promise",
];

/// @trace REQ-BAOJS-039 hidden realm-internal sentinel key carrying the
/// intrinsic `%Array.prototype.values%` (`Array.prototype[Symbol.iterator]`)
/// captured at realm installation. The arguments-object creation reads it so
/// every arguments object gets the intrinsic iterator as its own `@@iterator`
/// data property (ECMA-262 §10.4.4.6 step 7 / §10.4.4.7 step 14), unaffected
/// by script-level mutation of `Array.prototype`.
pub(crate) const ARRAY_ITERATOR_METHOD_INTERNAL: &str = "\u{0}baojs-array-iterator-method";

/// @trace REQ-BAOJS-028 records the intrinsic prototype of every core
/// built-in constructor in the realm of `global`. Called once at the end of
/// realm installation, before any script can mutate global properties.
pub(crate) fn register_realm_intrinsic_prototypes(global: &ObjectRef) {
    let mut entries: Vec<(String, std::rc::Weak<RefCell<JsObject>>)> = Vec::new();
    {
        // @trace REQ-BAOJS-039 capture the immutable `%Array.prototype.values%`
        // intrinsic before any script runs. A realm whose Array.prototype lacks
        // it is an installation bug, so fail loudly rather than skipping.
        let array_prototype = builtins::resolve_prototype(global, "Array")
            .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        let iterator_key = PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator());
        let array_iterator_method = array_prototype
            .borrow()
            .data_get(&iterator_key)
            .unwrap_or_else(|| {
                panic!("realm is not installed: Array.prototype[Symbol.iterator] is missing")
            });
        define_with_attributes(
            global,
            ARRAY_ITERATOR_METHOD_INTERNAL,
            array_iterator_method,
            PropertyAttributes::builtin(),
        );
        let global_borrow = global.borrow();
        for name in CORE_INTRINSIC_PROTOTYPES {
            let Some(Value::Function(constructor)) =
                global_borrow.get(&PropertyKey::from_str(name))
            else {
                continue;
            };
            let Some(Value::Object(prototype)) = constructor
                .properties
                .borrow()
                .get(&PropertyKey::from_str("prototype"))
                .cloned()
            else {
                continue;
            };
            entries.push((name.to_owned(), Rc::downgrade(&prototype)));
        }
    }
    REALM_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        if let Some(record) = registry.iter_mut().find(|record| {
            record
                .global
                .upgrade()
                .is_some_and(|record_global| Rc::ptr_eq(&record_global, global))
        }) {
            record.prototypes.extend(entries);
        }
    });
}

fn realm_snapshot_of_record(record: &RealmRecord) -> Option<RealmSnapshot> {
    let global = record.global.upgrade()?;
    let object_prototype = record.object_prototype.upgrade()?;
    let array_prototype = record.array_prototype.upgrade()?;
    let function_prototype = record.function_prototype.upgrade()?;
    let constructors = record
        .constructors
        .iter()
        .filter_map(|(name, constructor)| Some((name.clone(), constructor.upgrade()?)))
        .collect();
    let prototypes = record
        .prototypes
        .iter()
        .filter_map(|(name, prototype)| Some((name.clone(), prototype.upgrade()?)))
        .collect();
    Some(RealmSnapshot {
        global,
        object_prototype,
        array_prototype,
        function_prototype,
        fallback_symbol: record.fallback_symbol.clone(),
        constructors,
        prototypes,
    })
}

/// @trace REQ-BAOJS-037 returns the realm snapshot owned by `globals`, if the
/// realm was installed through the ordinary realm setup.
pub(crate) fn realm_snapshot_for_globals(globals: &ObjectRef) -> Option<RealmSnapshot> {
    REALM_REGISTRY.with(|registry| {
        let registry = registry.borrow();
        registry.iter().find_map(|record| {
            let global = record.global.upgrade()?;
            if Rc::ptr_eq(&global, globals) {
                realm_snapshot_of_record(record)
            } else {
                None
            }
        })
    })
}

pub trait HostHooks {
    fn console_log(&mut self, line: &str);
    /// test262's `print` host function. Hosts that do not observe output can
    /// keep the no-op default.
    fn print(&mut self, _line: &str) {}
    /// Resolves a module specifier via the host. The default is fail-closed:
    /// hosts that do not support modules reject every import request.
    fn host_resolve_imported_module(
        &mut self,
        _referrer: Option<&str>,
        _specifier: &str,
    ) -> Result<crate::modules::HostModuleSource, JsError> {
        Err(JsError::type_error("host module resolver not installed"))
    }
}

pub struct StdoutHost;
impl HostHooks for StdoutHost {
    fn console_log(&mut self, line: &str) {
        println!("{line}");
    }
    fn print(&mut self, line: &str) {
        println!("{line}");
    }
}

pub struct NullHost;
impl HostHooks for NullHost {
    fn console_log(&mut self, _line: &str) {}
}

/// Abrupt-completion codes carried in a `finally` pad's state register.
/// @trace REQ-PURE-015 (the codes are documented in `BYTECODE.md`)
mod completion {
    pub const NORMAL: f64 = 0.0;
    pub const THROW: f64 = 1.0;
    pub const RETURN: f64 = 2.0;
}

#[derive(Clone, Copy)]
struct LocalState {
    mutable: bool,
    initialized: bool,
    initially_initialized: bool,
}

/// @trace REQ-PURE-015 an active `try` region of a frame.
#[derive(Clone)]
struct ActiveHandler {
    catch_pc: Option<usize>,
    finally_pc: Option<usize>,
    state: Register,
    payload: Register,
    /// @trace REQ-PURE-015 AC11 the pending-return register of the guarded
    /// context (see `Handler::retval`); a generator resumed with return(value)
    /// arms it before jumping to the finally pad.
    retval: Register,
}

/// @trace REQ-PURE-015 a user-function invocation deferred by a native
/// (`Function.prototype.call`/`apply`): the native cannot write the calling
/// instruction's destination register, so the call instruction pushes this
/// frame once the native returns.
struct DeferredCall {
    program: Rc<Program>,
    index: u32,
    arguments: Vec<Value>,
    this_value: Option<Value>,
    self_value: Option<Value>,
    /// @trace REQ-PURE-015 captured cells of the invoked closure.
    upvalues: Vec<BindingCellRef>,
    /// @trace REQ-BAOJS-005 the [[NewTarget]] the invoked closure observes
    /// (§13.3.1 `new.target`); `None` for every non-construct call shape.
    new_target: Option<Value>,
}

struct Frame {
    program: Rc<Program>,
    function: u32,
    pc: usize,
    registers: Vec<Value>,
    locals: Vec<Option<LocalState>>,
    /// @trace REQ-PURE-015 per-register shared binding cells for captured
    /// locals and mapped parameters; `None` for ordinary registers.
    cells: Vec<Option<BindingCellRef>>,
    /// @trace REQ-PURE-015 cells captured from enclosing functions.
    upvalues: Vec<BindingCellRef>,
    /// @trace REQ-PURE-015 self-binding cell handed to nested closures.
    self_cell: Option<BindingCellRef>,
    self_value: Option<Value>,
    this_value: Option<Value>,
    /// @trace REQ-BAOJS-038 the shared cell backing `this`. Every `this`
    /// read/write goes through it, so a lexically-capturing arrow function
    /// (whose `UpvalueSource::This` points at this cell) always observes the
    /// binding of its creation frame, including a later `super()` binding.
    this_cell: BindingCellRef,
    return_dst: Option<Register>,
    /// @trace REQ-PURE-015 the actual arguments passed to this frame, retained
    /// so the parameter prologue (defaults/rest/destructuring) and the
    /// rest-arguments instruction can observe them.
    arguments: Vec<Value>,
    /// Set for `new C(...)` frames: a non-object return completes the
    /// construction with this instance. @trace REQ-PURE-015
    constructing: Option<ObjectRef>,
    strict: bool,
    handlers: Vec<ActiveHandler>,
    /// @trace REQ-PURE-015 AC11 the generator's state-machine state when this
    /// frame is a generator frame. Initialised to `0` for ordinary frames and
    /// updated by `Yield` so a resume re-enters through the entry dispatch.
    generator_state: u32,
    /// @trace REQ-PURE-015 AC11 the generator record index when this frame is
    /// a generator body; `None` for ordinary frames.
    generator_record: Option<usize>,
    /// @trace REQ-BAOJS-001 D2 async function's promise: when this frame is the
    /// body of an async function, the promise that its completion value (or
    /// uncaught exception) must settle. `None` for all other frames.
    async_promise: Option<promise::AsyncFrame>,
    /// @trace REQ-BAOJS-005 §13.3.1 [[NewTarget]] of a construct call;
    /// `None` when the function was called without `new` (or from a non-construct
    /// position, where `new.target` is `undefined`).
    new_target: Option<Value>,
    /// @trace REQ-BAOJS-005 §9.2.2 whether this frame is a *derived* class
    /// constructor frame: its completion no longer auto-substitutes the
    /// instance (the `this` binding came from `super()`).
    derived_constructor: bool,
    /// @trace REQ-BAOJS-008 the module whose code this frame belongs to (if
    /// any); inherited by nested frames so `import.meta` resolves correctly.
    module_key: Option<Rc<String>>,
}

/// @trace REQ-BAOJS-002 how an `AsyncIteratorClose` suspension must be
/// finalized once its awaited `return()` result settles. `dst` is the frame
/// register the resumed value lands in; `throw_mode` marks that the close
/// belongs to an original throw completion, whose throw outranks any
/// close/Await error (so a rejection is dropped and the result-object check
/// is skipped; the compiler's continuation arm re-throws the payload).
#[derive(Clone, Copy)]
pub(crate) struct CloseAwaitResume {
    pub dst: Register,
    pub throw_mode: bool,
}

/// @trace REQ-BAOJS-005 §8.1.1.3.1 [[ThisBindingStatus]].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThisStatus {
    #[default]
    Bound,
    Uninitialized,
}

/// @trace REQ-BAOJS-005 the per-frame class-call metadata `make_frame`
/// installs: [[NewTarget]] (§13.3.1), the derived this-binding status
/// (§8.1.1.3) and whether the frame completes as a derived constructor
/// (§9.2.2 step 5).
#[derive(Clone, Default)]
struct CallMeta {
    new_target: Option<Value>,
    this_status: ThisStatus,
    derived_constructor: bool,
}

/// @trace REQ-PURE-015 AC11 how a suspended generator is resumed: an ordinary
/// next(value), an abrupt throw(exception) injected at the suspension point,
/// or an abrupt return(value) routed through pending finally pads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GeneratorResumeMode {
    Next,
    Throw,
    Return,
}

/// @trace REQ-PURE-015 AC11 the suspended execution state of one generator
/// object. The frame parks here while the generator is suspended, so every
/// live binding stays reachable exactly like an executing frame (registers,
/// cells, upvalues, this, arguments). The owner is weak: the record never
/// keeps the generator object alive, and unreachable generators are pruned
/// after a collection.
struct GeneratorRecord {
    owner: WeakObjectRef,
    program: Rc<Program>,
    /// The generator body function index inside program.
    index: u32,
    upvalues: Vec<BindingCellRef>,
    self_value: Option<Value>,
    this_value: Option<Value>,
    arguments: Vec<Value>,
    frame: Option<Frame>,
    /// The Yield destination register that receives the value passed to
    /// next(value) when the generator resumes.
    resume_dst: Option<Register>,
    /// True once the body returned or the generator was closed abruptly.
    done: bool,
    /// Re-entrancy guard: true while the frame is on the VM stack.
    running: bool,
    /// @trace REQ-PURE-015 AC11 the values this generator has produced so far
    /// through the iteration-consumption face (destructuring, rest, for-of).
    /// The iterator protocol observes one `next()` per element, so a pattern
    /// that skips an index still advances the generator; the buffer keeps the
    /// produced sequence addressable by pattern index.
    buffer: Vec<Value>,
    /// True once an iteration step observed `done: true`.
    finished: bool,
}

/// @trace REQ-BAOJS-011 result of one JIT safe-point consultation in the run
/// loop.
#[cfg(feature = "jit")]
enum JitOutcome {
    /// The JIT is off, the frame is not at a chunk entry, or the chunk is
    /// being interpreted.
    NotAttempted,
    /// A deopt landed; the loop continues with `frame.pc` at the resume
    /// instruction.
    ContinueInterpretation,
    /// The native chunk completed and the frame was popped through
    /// `return_from_frame`. `Some` carries the destination-less completion
    /// value (the run-loop's own return); `None` means the value went to a
    /// caller register.
    FrameReturned(Option<Value>),
    /// The native chunk returned status `-2`: a pending JS exception was
    /// stored in `Vm::jit_pending_error` and the run loop dispatches it
    /// exactly like an interpreter `Err(error)`.
    Threw(JsError),
}

pub struct Vm {
    program: Rc<Program>,
    globals: ObjectRef,
    /// Default [[Prototype]] for object literals (`Object.prototype`).
    /// @trace REQ-PURE-015
    object_prototype: ObjectRef,
    /// [[Prototype]] of every function and of `Function.prototype` members.
    /// @trace REQ-PURE-015
    function_prototype: ObjectRef,
    /// Default [[Prototype]] for arrays (`Array.prototype`).
    /// @trace REQ-PURE-015
    array_prototype: ObjectRef,
    /// @trace REQ-BAOJS-039 the realm intrinsic `%Array.prototype.values%`
    /// (`Array.prototype[Symbol.iterator]`) captured at realm construction.
    /// Every `arguments` object receives it as its own `@@iterator` data
    /// property (ECMA-262 §10.4.4.6 step 7 / §10.4.4.7 step 14); capturing it
    /// once means later mutation of `Array.prototype` cannot change what
    /// `arguments` iterates through.
    array_iterator_intrinsic: Value,
    /// @trace REQ-PURE-015 AC11 the realm intrinsics of the generator slice:
    /// %GeneratorPrototype% (next/return/throw) and %IteratorPrototype%.
    /// They are realm-internal, never global bindings.
    generator_prototype: ObjectRef,
    iterator_prototype: ObjectRef,
    /// @trace REQ-BAOJS-002 the lazy Array/String iterator prototypes. They
    /// carry `next` and `[Symbol.iterator]` and reach the VM through the same
    /// realm-internal sentinel-key mechanism as the generator intrinsics.
    array_iterator_prototype: ObjectRef,
    string_iterator_prototype: ObjectRef,
    /// @trace REQ-PURE-015 AC11 suspended generator records, indexed by the
    /// frame's generator_record field. A slot is only cleared by pruning an
    /// unreachable generator, so indices stay stable while a generator lives.
    generators: Vec<Option<GeneratorRecord>>,
    /// @trace REQ-BAOJS-001 D2 promise records, indexed by the hidden identity
    /// stored on each promise object. A slot is cleared when the promise object
    /// is reclaimed; indices stay stable while the promise is alive.
    promise_records: Vec<Option<promise::PromiseRecord>>,
    /// @trace REQ-BAOJS-001 D2 suspended async frames, indexed by the await
    /// token recorded on the reaction. A slot is cleared when the suspension
    /// resumes or is pruned (mirrors the generator record discipline).
    async_suspensions: Vec<Option<promise::AsyncSuspension>>,
    /// @trace REQ-BAOJS-001 D2 one shared [[AlreadyResolved]] record per
    /// resolve/reject pair (§27.2.1.3 step 1).
    capability_pairs: Vec<Option<promise::CapabilityPair>>,
    /// @trace REQ-BAOJS-001 D2 the microtask queue (HTML §8.1.7.3 / ECMA-262
    /// §9.4 job queue). Promise settlement, `then` on a settled promise and
    /// parked awaits enqueue jobs; the checkpoint drains it to empty,
    /// including jobs enqueued during the drain.
    microtasks: std::collections::VecDeque<promise::Microtask>,
    /// §8.1.7.3 re-entrancy guard: a checkpoint invoked while one is already
    /// running returns immediately (the outer loop drains the new jobs).
    microtask_checkpoint_running: bool,
    /// Set by an `Await` instruction once its frame has been parked; the
    /// driving `run_to` consumes it and returns without requiring the frame
    /// stack to sit at `stop_depth`.
    pending_await: bool,
    /// Monotonic await-suspension token source.
    next_await_token: u64,
    /// @trace REQ-BAOJS-001 D2 the realm's `%Promise.prototype%`, resolved at
    /// realm construction (mirrors the generator prototypes above).
    promise_prototype: ObjectRef,
    /// Set by Yield; run_to consumes it and returns the yielded value without
    /// requiring the frame stack to be at stop_depth (the frame was parked).
    pending_yield: Option<Value>,
    /// Set by a throw resume; run_to consumes it before the first instruction
    /// so the exception is dispatched through the generator's own handlers.
    pending_resume_throw: Option<Value>,
    /// @trace REQ-PURE-015 internal callee handles reached through
    /// compiler-emitted sentinel names that no source identifier can spell.
    /// They are never registered on the realm's global object, so user code
    /// has no path to them (the `GetGlobal` arm intercepts the sentinel before
    /// any global lookup). Holding them here also keeps them alive.
    internal_in: FunctionRef,
    internal_template: FunctionRef,
    /// @trace REQ-BAOJS-004 the regexp literal builder.
    internal_regexp: FunctionRef,
    /// @trace REQ-BAOJS-008 dynamic import handle.
    internal_dynamic_import: FunctionRef,
    /// @trace REQ-BAOJS-008 import.meta handle.
    internal_import_meta: FunctionRef,
    /// @trace REQ-BAOJS-014 internal callee handles for object-literal
    /// accessor definitions (`get x() {}` / `set x(v) {}`). Same
    /// unreachable-name mechanism as the handles above.
    internal_define_getter: FunctionRef,
    internal_define_setter: FunctionRef,
    /// @trace REQ-BAOJS-030 compiler-internal SetFunctionName/SetFunctionLength
    /// helper for own `name`/`length` descriptors.
    internal_function_metadata: FunctionRef,
    /// @trace REQ-BAOJS-008 module graph installed for the current evaluation
    /// (dynamic import resolves through it).
    module_graph: Option<ModuleGraph>,
    /// @trace REQ-BAOJS-008 compiled module programs keyed by module id (keeps
    /// the Rc<Program> alive for the lifetime of the VM).
    module_programs: HashMap<ModuleId, Rc<Program>>,
    /// @trace REQ-BAOJS-008 binding name -> frame slot layouts for compiled
    /// module bodies.
    module_layouts: HashMap<ModuleId, HashMap<String, Register>>,
    /// @trace REQ-BAOJS-008 module key (source/canonical) per id for import.meta.
    module_keys: HashMap<ModuleId, String>,
    /// @trace REQ-BAOJS-008 cached import.meta object per module.
    module_metas: HashMap<ModuleId, Value>,
    frames: Vec<Frame>,
    host: Box<dyn HostHooks>,
    steps: u64,
    max_steps: u64,
    max_depth: usize,
    deferred: Option<DeferredCall>,
    /// @trace REQ-BAOJS-028 the [[NewTarget]] of the native constructor
    /// currently executing (`None` outside a native construct call). The
    /// channel is read-only for natives (`constructing_new_target` /
    /// `is_construct_call`) and is saved/restored across nested calls and
    /// error paths so a plain native method invoked during construction never
    /// observes a stale construction context.
    current_new_target: Option<Value>,
    /// @trace REQ-BAOJS-037 the raw result of the single `Get(NewTarget,
    /// "prototype")` performed by the active native construct call's
    /// `GetPrototypeFromConstructor`. Kept alongside `current_new_target` so
    /// native constructors (Intl `OrdinaryCreateFromConstructor`) can observe
    /// the exact original value — including non-object values and the explicit
    /// `%Object.prototype%` case — without issuing a second `Get`.
    current_new_target_prototype: Option<Value>,
    /// @trace REQ-BAOJS-037 the active native function object being invoked
    /// (call or construct), used to resolve the realm of `Function`-created
    /// functions (`GetFunctionRealm`) and Intl intrinsics.
    current_native_callee: Option<FunctionRef>,
    /// @trace REQ-BAOJS-011 Tier-1 JIT driver state. `None` (the default)
    /// keeps the VM a pure interpreter with zero Cranelift involvement; the
    /// state exists only when the embedder opted in through `enable_jit`.
    #[cfg(feature = "jit")]
    jit: Option<crate::jit::JitRuntime>,
    /// @trace REQ-BAOJS-011 pending JS exception stored by a native chunk
    /// (status `-2`) or a fast-call native callee; the driver consumes it and
    /// feeds it to the ordinary exception dispatch.
    #[cfg(feature = "jit")]
    jit_pending_error: Option<JsError>,
}

impl Vm {
    pub fn new(program: Rc<Program>) -> Self {
        Self::with_host(program, Box::new(StdoutHost))
    }

    pub fn with_host(program: Rc<Program>, host: Box<dyn HostHooks>) -> Self {
        Self::with_globals_and_host(program, builtins::install(), host)
    }

    /// Executes in an existing realm. Used by the official-harness carrier,
    /// where the harness scripts and the test must share one global object.
    pub(crate) fn with_globals(program: Rc<Program>, globals: ObjectRef) -> Self {
        Self::with_globals_and_host(program, globals, Box::new(NullHost))
    }

    pub(crate) fn with_globals_and_host(
        program: Rc<Program>,
        globals: ObjectRef,
        host: Box<dyn HostHooks>,
    ) -> Self {
        // @trace REQ-BAOJS-037 every internal native handle and any runtime
        // function object created while this VM owns the realm captures its
        // fixed realm at creation (never inferred from a mutable link).
        let _realm_guard = enter_realm_creation(&globals);
        // The realm installs these before any script can run; a missing entry
        // is an engine invariant violation and must fail loudly rather than
        // silently degrade every prototype lookup.
        let object_prototype = builtins::resolve_prototype(&globals, "Object")
            .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        let function_prototype = builtins::resolve_prototype(&globals, "Function")
            .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        let array_prototype = builtins::resolve_prototype(&globals, "Array")
            .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        // @trace REQ-BAOJS-039 the intrinsic `%Array.prototype.values%` was
        // captured at realm installation under a hidden sentinel key, so a
        // reused realm whose script mutated `Array.prototype` still hands
        // arguments objects the immutable intrinsic.
        let array_iterator_intrinsic = match globals
            .borrow()
            .get(&PropertyKey::from_str(ARRAY_ITERATOR_METHOD_INTERNAL))
        {
            Some(value @ Value::Function(_)) if value.is_callable() => value,
            other => panic!(
                "realm is not installed: Array iterator intrinsic is missing or not callable ({other:?})"
            ),
        };
        // @trace REQ-PURE-015 AC11 generator intrinsics are installed by the
        // realm under sentinel keys; a missing one is an engine invariant
        // violation, exactly like the three prototypes above.
        let generator_prototype =
            builtins::resolve_intrinsic(&globals, builtins::GENERATOR_PROTOTYPE_INTERNAL)
                .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        let iterator_prototype =
            builtins::resolve_intrinsic(&globals, builtins::ITERATOR_PROTOTYPE_INTERNAL)
                .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        // @trace REQ-BAOJS-001 D2 %Promise.prototype% is installed alongside
        // the generator intrinsics; a missing entry is the same invariant
        // violation as a missing generator prototype.
        let promise_prototype =
            builtins::resolve_intrinsic(&globals, crate::vm::promise::PROMISE_PROTOTYPE_INTERNAL)
                .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        // @trace REQ-BAOJS-002 lazy Array/String iterator prototypes, installed
        // by the collection builtins under sentinel keys.
        let array_iterator_prototype =
            builtins::resolve_intrinsic(&globals, builtins::ARRAY_ITERATOR_PROTOTYPE_INTERNAL)
                .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        let string_iterator_prototype =
            builtins::resolve_intrinsic(&globals, builtins::STRING_ITERATOR_PROTOTYPE_INTERNAL)
                .unwrap_or_else(|error| panic!("realm is not installed: {error}"));
        Self {
            program,
            globals,
            object_prototype,
            function_prototype,
            array_prototype,
            array_iterator_intrinsic,
            generator_prototype,
            iterator_prototype,
            array_iterator_prototype,
            string_iterator_prototype,
            generators: Vec::new(),
            promise_records: Vec::new(),
            async_suspensions: Vec::new(),
            capability_pairs: Vec::new(),
            microtasks: std::collections::VecDeque::new(),
            microtask_checkpoint_running: false,
            pending_await: false,
            next_await_token: 0,
            promise_prototype,
            pending_yield: None,
            pending_resume_throw: None,
            internal_in: JsFunction::native("in", builtins::in_operator),
            internal_template: JsFunction::native("templateObject", builtins::template_object),
            internal_regexp: JsFunction::native("RegExpLiteral", builtins::regexp_literal),
            internal_dynamic_import: JsFunction::native("import", builtins::dynamic_import_native),
            internal_import_meta: JsFunction::native("importMeta", builtins::import_meta_native),
            internal_define_getter: JsFunction::native(
                "defineGetter",
                builtins::define_getter_native,
            ),
            internal_define_setter: JsFunction::native(
                "defineSetter",
                builtins::define_setter_native,
            ),
            internal_function_metadata: JsFunction::native(
                "functionMetadata",
                builtins::function_metadata_native,
            ),
            module_graph: None,
            module_programs: HashMap::new(),
            module_layouts: HashMap::new(),
            module_keys: HashMap::new(),
            module_metas: HashMap::new(),
            frames: Vec::new(),
            host,
            steps: 0,
            max_steps: 50_000_000,
            max_depth: 1024,
            deferred: None,
            current_new_target: None,
            current_new_target_prototype: None,
            current_native_callee: None,
            #[cfg(feature = "jit")]
            jit: None,
            #[cfg(feature = "jit")]
            jit_pending_error: None,
        }
    }

    // ---------------------------------------------------------------------
    // @trace REQ-BAOJS-008 Modules runtime
    // ---------------------------------------------------------------------

    /// Compiles and links the module graph for `entry`, evaluates module
    /// bodies in dependency order, drains the microtask queue and returns a
    /// Promise when any reachable module has top-level await, otherwise
    /// `Undefined`.
    ///
    /// @trace REQ-BAOJS-008 host-facing entry: the embedder owns `graph` and
    /// hands it back after evaluation (it is swapped in and out of the VM),
    /// so subsequent `dynamic_import` calls can keep resolving through it.
    pub fn evaluate_module_graph(
        &mut self,
        graph: &mut ModuleGraph,
        entry: ModuleId,
    ) -> Result<Value, JsError> {
        let _execution_realm = enter_execution_realm(&self.globals);
        graph.link(entry)?;
        let previous = self.module_graph.take();
        self.module_graph = Some(std::mem::replace(graph, ModuleGraph::detached()));
        let outcome = self.evaluate_module_graph_installed(entry);
        if let Some(installed) = self.module_graph.take() {
            *graph = installed;
        }
        self.module_graph = previous;
        outcome
    }

    /// Installs a module graph this VM evaluates against. Dynamic import and
    /// `import.meta` resolve through the graph installed by
    /// `evaluate_module_graph`; this setter exists for embedders that build
    /// a graph up front and want `import()` available during evaluation.
    ///
    /// @trace REQ-BAOJS-008 host-facing entry.
    pub fn install_module_graph(&mut self, graph: ModuleGraph) {
        self.module_graph = Some(graph);
    }

    /// Takes back the installed module graph, leaving the VM without one.
    /// Embedders use this to reclaim a lent graph when a host-driven session
    /// ends (the loader and parsed records live in the host, not the VM).
    /// @trace REQ-BAOJS-008 host-facing entry.
    pub fn take_module_graph(&mut self) -> Option<ModuleGraph> {
        self.module_graph.take()
    }

    fn evaluate_module_graph_installed(&mut self, entry: ModuleId) -> Result<Value, JsError> {
        let order = {
            let graph = self
                .module_graph
                .as_mut()
                .ok_or_else(|| JsError::internal("module graph not installed"))?;
            crate::modules::evaluator::evaluation_order(graph, entry)?
        };
        let mut any_tla = false;
        let mut tla_records: Vec<usize> = Vec::new();
        for module_id in &order {
            let (record, env, key) = {
                let graph = self
                    .module_graph
                    .as_mut()
                    .ok_or_else(|| JsError::internal("module graph not installed"))?;
                let slot = graph
                    .modules
                    .get_mut(*module_id)
                    .and_then(|s| s.as_mut())
                    .ok_or_else(|| JsError::internal("module slot vanished"))?;
                if matches!(
                    slot.status,
                    crate::modules::ModuleStatus::Evaluated
                        | crate::modules::ModuleStatus::EvaluatingAsync
                ) {
                    continue;
                }
                slot.status = crate::modules::ModuleStatus::Evaluating;
                (
                    slot.record.clone(),
                    slot.environment.clone(),
                    slot.key.clone(),
                )
            };
            any_tla |= record.has_tla;
            let compiled = crate::compiler::compile_module_ast(&record.code)
                .map_err(|error| JsError::syntax(error.message))?;
            let outcome = self.run_module_body(&compiled, &env, &key, *module_id, record.has_tla);
            match outcome {
                Ok(promise_record) => {
                    if let Some(record) = promise_record {
                        tla_records.push(record);
                    }
                    let graph = self
                        .module_graph
                        .as_mut()
                        .ok_or_else(|| JsError::internal("module graph not installed"))?;
                    let slot = graph
                        .modules
                        .get_mut(*module_id)
                        .and_then(|s| s.as_mut())
                        .ok_or_else(|| JsError::internal("module slot vanished"))?;
                    slot.status = if record.has_tla {
                        crate::modules::ModuleStatus::EvaluatingAsync
                    } else {
                        crate::modules::ModuleStatus::Evaluated
                    };
                    slot.program_key = Some(key);
                }
                Err(error) => {
                    let graph = self
                        .module_graph
                        .as_mut()
                        .ok_or_else(|| JsError::internal("module graph not installed"))?;
                    let slot = graph
                        .modules
                        .get_mut(*module_id)
                        .and_then(|s| s.as_mut())
                        .ok_or_else(|| JsError::internal("module slot vanished"))?;
                    slot.evaluation_error = Some(error.clone());
                    slot.status = crate::modules::ModuleStatus::Evaluated;
                    self.drain_microtasks()?;
                    return Err(error);
                }
            }
            self.drain_microtasks()?;
        }
        self.drain_microtasks()?;
        if !any_tla {
            return Ok(Value::Undefined);
        }
        // Aggregate evaluation promise: resolves with Undefined once every
        // TLA module promise has settled fulfilled; rejects with the first
        // rejection reason; stays pending while a module awaits an
        // externally-unresolved promise (honest pending, never a fabricated
        // settlement).
        let (aggregate_record, aggregate_promise) = self.create_promise()?;
        let mut rejection: Option<Value> = None;
        let mut any_pending = false;
        for record_id in &tla_records {
            match self
                .promise_records
                .get(*record_id)
                .and_then(|entry| entry.as_ref())
                .map(|record| &record.state)
            {
                Some(promise::PromiseState::Pending) => {
                    any_pending = true;
                }
                Some(promise::PromiseState::Rejected(reason)) => {
                    if rejection.is_none() {
                        rejection = Some(reason.clone());
                    }
                }
                _ => {}
            }
        }
        if let Some(reason) = rejection {
            self.reject_promise(aggregate_record, reason)?;
        } else if !any_pending {
            self.resolve_promise(aggregate_record, Value::Undefined)?;
        }
        Ok(aggregate_promise)
    }

    /// Runs one compiled module body: pushes its frame with the linker's
    /// binding cells installed at the compiled layout's slots. Returns the
    /// module completion promise record when the module has top-level await.
    fn run_module_body(
        &mut self,
        compiled: &crate::compiler::ModuleCompilation,
        env: &HashMap<String, BindingCellRef>,
        key: &str,
        module_id: ModuleId,
        has_tla: bool,
    ) -> Result<Option<usize>, JsError> {
        let program = compiled.program.clone();
        let object_prototype = self.object_prototype.clone();
        let array_iterator_intrinsic = self.array_iterator_intrinsic.clone();
        let mut frame = Self::make_frame(
            &program,
            0,
            &[],
            None,
            Some(Value::Undefined),
            None,
            None,
            Vec::new(),
            &object_prototype,
            &array_iterator_intrinsic,
            None,
            CallMeta::default(),
        )?;
        // Install shared binding cells: each top-level local slot observes
        // the linker's cell when one exists, otherwise a fresh TDZ cell.
        for (name, slot) in &compiled.top_level_slots {
            let slot_index = usize::try_from(*slot)
                .map_err(|_| JsError::internal("module binding slot out of range"))?;
            let cell = match env.get(name.as_str()) {
                Some(cell) => cell.clone(),
                None => {
                    let cell: BindingCellRef = Rc::new(RefCell::new(BindingCell {
                        value: Value::Undefined,
                        initialized: false,
                        mutable: true,
                        lenient_immutable: false,
                    }));
                    crate::gc::register_cell(&cell);
                    cell
                }
            };
            // var/function-style locals are initialized from frame entry; the
            // shared linker cell must mirror that so a read before the body's
            // first store does not raise a TDZ error.
            let initially_initialized = program
                .functions
                .first()
                .and_then(|chunk| {
                    chunk
                        .locals
                        .iter()
                        .find(|local| local.slot == *slot)
                        .map(|local| local.initially_initialized)
                })
                .unwrap_or(false);
            if initially_initialized {
                let mut borrowed = cell.borrow_mut();
                if !borrowed.initialized {
                    borrowed.initialized = true;
                    borrowed.value = Value::Undefined;
                }
            }
            if let Some(entry) = frame.cells.get_mut(slot_index) {
                *entry = Some(cell);
            }
        }
        // Namespace imports: resolve the dependency modules first, then
        // materialise namespace objects and seed the placeholder cells.
        let namespace_requests: Vec<(String, ModuleId)> = {
            let graph = match self.module_graph.as_mut() {
                Some(graph) => graph,
                None => return Err(JsError::internal("module graph not installed")),
            };
            // Collect the namespace import requests first: resolving a request
            // needs `&mut graph`, so no borrow of the module slot may stay
            // live across the resolution loop.
            let (key_owned, pending_requests): (String, Vec<(String, String)>) = {
                let slot = graph
                    .modules
                    .get_mut(module_id)
                    .and_then(|s| s.as_mut())
                    .ok_or_else(|| JsError::internal("module slot vanished"))?;
                (
                    slot.key.clone(),
                    slot.record
                        .import_entries
                        .iter()
                        .filter(|entry| entry.is_namespace())
                        .map(|entry| {
                            (
                                entry.local_name.clone(),
                                entry.module_request.as_str().to_owned(),
                            )
                        })
                        .collect(),
                )
            };
            let mut requests = Vec::with_capacity(pending_requests.len());
            for (local_name, module_request) in pending_requests {
                // Linking already resolved every requested module of this
                // record, so a resolution failure here is an engine invariant
                // violation, not a recoverable state; propagate it.
                let dep_id = graph
                    .resolve_imported_module_by_key(Some(&key_owned), module_request.as_str())?;
                requests.push((local_name, dep_id));
            }
            requests
        };
        let mut namespace_seeds: Vec<(String, Value)> = Vec::new();
        for (local_name, dep_id) in namespace_requests {
            let namespace = self.module_namespace_object(dep_id)?;
            namespace_seeds.push((local_name, namespace));
        }
        {
            let graph = self
                .module_graph
                .as_mut()
                .ok_or_else(|| JsError::internal("module graph not installed"))?;
            let slot = graph
                .modules
                .get_mut(module_id)
                .and_then(|s| s.as_mut())
                .ok_or_else(|| JsError::internal("module slot vanished"))?;
            for (local_name, namespace) in &namespace_seeds {
                if let Some(cell) = slot.environment.get(local_name) {
                    let mut borrowed = cell.borrow_mut();
                    borrowed.value = namespace.clone();
                    borrowed.initialized = true;
                }
            }
        }
        frame.module_key = Some(Rc::new(key.to_owned()));
        self.module_keys.insert(module_id, key.to_owned());
        self.module_layouts
            .insert(module_id, compiled.top_level_slots.clone());
        self.module_programs.insert(module_id, program.clone());
        let async_record = if has_tla {
            let (record, promise) = self.create_promise()?;
            frame.async_promise = Some(promise::AsyncFrame { record, promise });
            Some(record)
        } else {
            None
        };
        let base_depth = self.frames.len();
        self.frames.push(frame);
        match self.run_to(base_depth) {
            Ok(_) => Ok(async_record),
            Err(error) => Err(error),
        }
    }

    /// Dynamic import: returns a promise settled with the namespace object
    /// (or rejected with the resolution/evaluation error). Resolution goes
    /// through the installed graph's `HostResolveImportedModule` callback.
    /// @trace REQ-BAOJS-008 host-facing entry.
    pub fn dynamic_import(&mut self, specifier: Value) -> Result<Value, JsError> {
        let (record, promise) = self.create_promise()?;
        let specifier = match &specifier {
            Value::String(text) => text.to_lossy_string(),
            other => {
                let reason = self.make_error_value(
                    "TypeError",
                    &format!(
                        "dynamic import specifier must be a string, got {}",
                        other.type_of()
                    ),
                );
                self.reject_promise(record, reason)?;
                return Ok(promise);
            }
        };
        if self.module_graph.is_none() {
            let reason =
                self.make_error_value("TypeError", "no module graph installed for import()");
            self.reject_promise(record, reason)?;
            return Ok(promise);
        }
        let referrer_key = self.referrer_module_key();
        let module_id = {
            let graph = self.module_graph.as_mut().unwrap();
            match graph.resolve_imported_module_by_key(referrer_key.as_deref(), &specifier) {
                Ok(id) => id,
                Err(error) => {
                    let reason = self.make_error_value("TypeError", &error.to_string());
                    self.reject_promise(record, reason)?;
                    return Ok(promise);
                }
            }
        };
        {
            let graph = self.module_graph.as_mut().unwrap();
            if let Err(error) = graph.link(module_id) {
                let reason = self.make_error_value("TypeError", &error.to_string());
                self.reject_promise(record, reason)?;
                return Ok(promise);
            }
        }
        match self.evaluate_module_graph_installed(module_id) {
            Ok(_) => {
                let namespace = self.module_namespace_object(module_id)?;
                self.resolve_promise(record, namespace)?;
            }
            Err(error) => {
                let reason = self
                    .exception_payload(&error)
                    .unwrap_or_else(|_| self.make_error_value("TypeError", &error.to_string()));
                self.reject_promise(record, reason)?;
            }
        }
        Ok(promise)
    }

    fn referrer_module_key(&self) -> Option<String> {
        self.frames
            .last()
            .and_then(|frame| frame.module_key.as_ref())
            .map(|key| (**key).clone())
    }

    /// Builds the module namespace object: an ordinary object whose own
    /// properties mirror the module's exported bindings. Values are snapshotted
    /// at completion time (live-binding getters require accessor support the
    /// object model does not have yet).
    fn module_namespace_object(&mut self, module_id: ModuleId) -> Result<Value, JsError> {
        let (exports, prototype) = {
            let graph = self
                .module_graph
                .as_ref()
                .ok_or_else(|| JsError::internal("module graph not installed"))?;
            let slot = graph
                .modules
                .get(module_id)
                .and_then(|s| s.as_ref())
                .ok_or_else(|| JsError::internal("module slot vanished"))?;
            let mut entries = Vec::new();
            for (name, cell) in &slot.environment {
                let borrowed = cell.borrow();
                entries.push((name.clone(), borrowed.value.clone(), borrowed.initialized));
            }
            (entries, self.object_prototype.clone())
        };
        let namespace = JsObject::new_with_prototype(Some(prototype));
        crate::gc::register_object(&namespace);
        for (name, value, initialized) in exports {
            let value = if initialized {
                value
            } else {
                self.make_error_value(
                    "ReferenceError",
                    &format!("export `{name}` accessed before initialization"),
                )
            };
            define_with_attributes(
                &namespace,
                &name,
                value,
                PropertyAttributes {
                    writable: false,
                    configurable: false,
                    enumerable: true,
                },
            );
        }
        Ok(Value::Object(namespace))
    }

    /// `import.meta`: a module-scoped object with a `url` property.
    pub(crate) fn import_meta(&mut self) -> Result<Value, JsError> {
        let key = self
            .frames
            .last()
            .and_then(|frame| frame.module_key.clone())
            .ok_or_else(|| JsError::syntax("import.meta is only valid in module code"))?;
        let key_text = key.as_str();
        // The frame's module key identifies exactly one module: `run_module_body`
        // registers it in `module_keys` before the body runs, so a key with no
        // matching module is an engine invariant violation.
        let module_id = self
            .module_keys
            .iter()
            .find_map(|(id, existing_key)| (existing_key.as_str() == key_text).then_some(*id))
            .ok_or_else(|| JsError::internal("import.meta: frame module key is not registered"))?;
        if let Some(existing) = self.module_metas.get(&module_id) {
            return Ok(existing.clone());
        }
        let meta = JsObject::new_with_prototype(Some(self.object_prototype.clone()));
        crate::gc::register_object(&meta);
        define_with_attributes(
            &meta,
            "url",
            Value::String(JsString::from_str(&key)),
            PropertyAttributes::builtin(),
        );
        let value = Value::Object(meta);
        self.module_metas.insert(module_id, value.clone());
        Ok(value)
    }

    /// @trace REQ-BAOJS-011 enables the Tier-1 Cranelift JIT on this VM.
    ///
    /// `threshold` is the number of interpreted entries a chunk needs before
    /// it is compiled (the default `TIER_PROMOTE_THRESHOLD`, ~1000, is
    /// configurable here so the differential harness can promote on the first
    /// entry). Enabling constructs the host-ISA Cranelift module up front and
    /// fails loudly when the host is unsupported — a VM that cannot JIT must
    /// know it at enable time, not at the first promotion (no silent
    /// interpreter fallback pretending to be a JIT).
    #[cfg(feature = "jit")]
    pub fn enable_jit(&mut self, threshold: u32) -> Result<(), crate::jit::JitCompileError> {
        self.jit = Some(crate::jit::JitRuntime::new(threshold)?);
        Ok(())
    }

    /// @trace REQ-BAOJS-011 disables the Tier-1 JIT (the interpreter keeps
    /// running; compiled code handles are dropped with the runtime).
    #[cfg(feature = "jit")]
    pub fn disable_jit(&mut self) {
        self.jit = None;
    }

    /// @trace REQ-BAOJS-011 whether the Tier-1 JIT is enabled on this VM.
    #[cfg(feature = "jit")]
    pub fn jit_enabled(&self) -> bool {
        self.jit.is_some()
    }

    /// @trace REQ-BAOJS-011 number of native entries executed so far.
    #[cfg(feature = "jit")]
    pub fn jit_native_executions(&self) -> u64 {
        self.jit.as_ref().map_or(0, |jit| jit.native_executions)
    }

    /// @trace REQ-BAOJS-011 stores a pending JS exception reported by native
    /// code (status `-2`). The driver takes it and dispatches it through the
    /// ordinary exception path.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_store_pending_error(&mut self, error: JsError) {
        self.jit_pending_error = Some(error);
    }

    /// @trace REQ-BAOJS-011 consumes the pending JS exception, if any.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_take_pending_error(&mut self) -> Option<JsError> {
        self.jit_pending_error.take()
    }

    /// @trace REQ-BAOJS-042 the realm global object for the JIT global-IC
    /// helpers (globals are ordinary shaped object properties).
    #[cfg(feature = "jit")]
    pub(crate) fn jit_global_object(&self) -> &ObjectRef {
        &self.globals
    }

    /// @trace REQ-BAOJS-011 resolves a global name for native `GetGlobal`:
    /// compiler-internal callee markers first, then the realm global map.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_lookup_global(&self, name: &JsString) -> Option<Value> {
        if let Some(internal) = self.internal_callee(name) {
            return Some(internal);
        }
        let key = PropertyKey::from_string(name);
        self.globals.borrow().get(&key)
    }

    /// @trace REQ-BAOJS-011 resolves a global name for native
    /// `GetGlobalOrUndefined` / `TypeOfGlobal`: internal markers first, then
    /// the realm global map with `undefined` on a miss.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_lookup_global_or_undefined(&self, name: &JsString) -> Value {
        self.jit_lookup_global(name).unwrap_or(Value::Undefined)
    }

    /// @trace REQ-BAOJS-011 `typeof <global>` for native `TypeOfGlobal`.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_typeof_global(&mut self, name: &JsString) -> Value {
        let value = self.jit_lookup_global_or_undefined(name);
        Value::String(JsString::from_str(value.type_of()))
    }

    /// @trace REQ-BAOJS-011 sets `frame.locals[slot].initialized` for native
    /// `InitReg` / `ResetLexical` helpers; `-1` when the slot is not a local.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_set_local_initialized(&mut self, slot: usize, initialized: bool) -> i32 {
        let Some(frame) = self.frames.last_mut() else {
            return -1;
        };
        match frame.locals.get_mut(slot).and_then(|entry| entry.as_mut()) {
            Some(state) => {
                state.initialized = initialized;
                0
            }
            None => -1,
        }
    }

    /// @trace REQ-BAOJS-011 `MakeFunction` body for native code: creates the
    /// closure for `function_index` of the current frame's program. Returns
    /// `0` (wrote `*dst`) or `-2` (pending error stored).
    #[cfg(feature = "jit")]
    pub(crate) fn jit_make_function(&mut self, function_index: u32, dst: &mut Value) -> i32 {
        match self.make_function_value(function_index) {
            Ok(value) => {
                *dst = value;
                0
            }
            Err(error) => {
                self.jit_store_pending_error(error);
                -2
            }
        }
    }

    /// @trace REQ-BAOJS-042 fast-call native entry on pooled register arrays.
    /// Reads the callee's argument slots from the caller's register array once
    /// (`slot_clone` per parameter, no `Vec<Value>` materialisation), fills the
    /// callee's pooled register array, and enters the 12-parameter ABI entry
    /// with `params_f64` + `flags=1` (trusted path, skip entry guard).
    /// Status `0` wrote `*dst`; `-1` deopted at `resume_pc == 0`; `-2`
    /// pending error stored.
    #[cfg(feature = "jit")]
    fn run_jit_fast_call_slots(
        &mut self,
        code: crate::jit::JitCallTarget,
        program: &Rc<Program>,
        index: u32,
        upvalues: &[BindingCellRef],
        caller_registers: *const Value,
        arg_slots: *const u32,
        n_args: usize,
        parameters: usize,
        params_f64: &[f64],
        dst: &mut Value,
    ) -> i32 {
        let register_count = code.register_count;
        let mut registers = match self.jit.as_mut().and_then(|jit| jit.spare_frames.pop()) {
            Some(mut registers) => {
                if registers.len() != register_count {
                    registers.resize(register_count, Value::Undefined);
                }
                registers
            }
            None => vec![Value::Undefined; register_count],
        };
        // Fill the first `parameters` callee slots from the caller's argument
        // slots: one owned clone per parameter (the callee register array is a
        // GC root for the whole call), reusing the already-`Undefined` spare
        // array for the rest.
        for i in 0..parameters {
            let slot = unsafe { arg_slots.add(i).read() as usize };
            registers[i] = unsafe { (*caller_registers.add(slot)).clone() };
        }
        let registers_ptr = registers.as_mut_ptr();
        let vm_ptr = self as *mut Vm as *mut std::ffi::c_void;
        let constants_ptr = code.constants_ptr;
        let constant_count = code.constants_len;
        let upvalues_ptr = upvalues.as_ptr();
        let upvalue_count = upvalues.len();
        if let Some(jit) = self.jit.as_mut() {
            jit.active_frames.push(registers);
        }
        let mut out = std::mem::MaybeUninit::<Value>::uninit();
        // SAFETY: `registers_ptr` points into this call's own register vector,
        // which sits on `active_frames` for the whole call (a GC root) and is
        // never resized during it; `constants_ptr` points into the constants
        // array owned by the compiled `JitCode` retained in `JitCompiler` for
        // the lifetime of the compiler; `upvalues_ptr` points to the callee's
        // upvalue slice for the call duration; `params_f64` supplies the
        // parameter f64s for the trusted entry guard path (flags bit 0 set).
        let status = unsafe {
            let entry_fn = code.entry_fn();
            entry_fn(
                registers_ptr,
                register_count,
                out.as_mut_ptr(),
                vm_ptr,
                constants_ptr,
                constant_count,
                std::ptr::null(),
                0,
                upvalues_ptr,
                upvalue_count,
                params_f64.as_ptr(),
                1,
            )
        };
        if let Some(jit) = self.jit.as_mut() {
            jit.native_executions += 1;
        }
        let registers = self
            .jit
            .as_mut()
            .and_then(|jit| jit.active_frames.pop())
            .unwrap_or_default();
        match status {
            0 => {
                // SAFETY: the callee initialised `out` on success.
                *dst = unsafe { out.assume_init() };
                self.jit_park_registers(registers);
                0
            }
            -1 => {
                let Some(payload) = crate::jit::take_pending_deopt() else {
                    self.jit_store_pending_error(JsError::internal(
                        "native fast call deopted without recording a resume point",
                    ));
                    self.jit_park_registers(registers);
                    return -2;
                };
                if payload.resume_pc == 0 {
                    if let Some(jit) = self.jit.as_mut() {
                        jit.tier_state(program, index).reject();
                    }
                    self.jit_park_registers(registers);
                    return -1;
                }
                // Cold path: deopt re-entry needs owned parameter values to
                // rebuild the interpreter frame.
                let params = unsafe { Self::arg_slots_read(caller_registers, arg_slots, n_args) };
                self.resume_fast_call(
                    program,
                    index,
                    upvalues,
                    &params[..parameters],
                    registers,
                    payload.resume_pc,
                    dst,
                )
            }
            -2 => {
                self.jit_park_registers(registers);
                -2
            }
            _ => {
                self.jit_store_pending_error(JsError::internal(
                    "native fast call returned an unknown status",
                ));
                self.jit_park_registers(registers);
                -2
            }
        }
    }

    /// @trace REQ-BAOJS-042 fast-call entry used by `jit_helper_call` /
    /// `jit_helper_call_method`. Takes the callee and receiver by borrow (no
    /// clone) and reads arguments by slot index from the caller's register
    /// array (no `Vec<Value>` materialisation on the hot path).
    ///
    /// # Safety
    ///
    /// `caller_registers` must point to the caller's register array and
    /// `arg_slots` (when `n_args > 0`) to `n_args` valid slot indices into it;
    /// `callee` and `receiver` must be valid references during the call. The
    /// caller's register array is not mutated while the callee runs (the
    /// callee runs on its own pooled register array), so those borrows hold.
    #[cfg(feature = "jit")]
    pub(crate) unsafe fn jit_fast_call_slots(
        &mut self,
        callee: &Value,
        receiver: Option<&Value>,
        caller_registers: *const Value,
        arg_slots: *const u32,
        n_args: usize,
        dst: &mut Value,
    ) -> i32 {
        // Fail-closed guard: a non-empty argument list with null slot array
        // (or null caller register array) mirrors the old `read_call_args`
        // `None` → deopt behaviour.
        if n_args > 0 && (caller_registers.is_null() || arg_slots.is_null()) {
            return -1;
        }
        let Value::Function(function) = callee else {
            return -1;
        };
        match &function.kind {
            FunctionKind::Native(_) => {
                let this_value = receiver.cloned().unwrap_or(Value::Undefined);
                let args = unsafe { Self::arg_slots_read(caller_registers, arg_slots, n_args) };
                match self.call_sync(callee, this_value, args) {
                    Ok(value) => {
                        *dst = value;
                        0
                    }
                    Err(error) => {
                        self.jit_store_pending_error(error);
                        -2
                    }
                }
            }
            FunctionKind::User {
                program,
                index,
                upvalues,
            } => {
                let chunk = match program.functions.get(*index as usize) {
                    Some(chunk) => chunk,
                    None => return -1,
                };
                if chunk.is_arrow
                    || chunk.is_async
                    || chunk.generator_state_slot.is_some()
                    || !chunk.handlers.is_empty()
                    || chunk.arguments_slot.is_some()
                {
                    return -1;
                }
                let parameters = match usize::try_from(chunk.parameters) {
                    Ok(count) => count,
                    Err(_) => return -1,
                };
                if n_args < parameters {
                    return -1;
                }
                // The trusted entry supplies at most 8 parameter f64s.
                if parameters > 8 {
                    return -1;
                }
                // Fast-call entry accepts only Number parameters; any other
                // argument slot means the caller frame wasn't prepared fresh.
                // Build the trusted entry's params_f64 array in the same pass.
                let mut params_f64 = [0.0f64; 8];
                for i in 0..parameters {
                    let slot = unsafe { arg_slots.add(i).read() } as usize;
                    let Value::Number(value) = (unsafe { &*caller_registers.add(slot) }) else {
                        return -1;
                    };
                    params_f64[i] = *value;
                }
                // One-slot last-call cache: the bench hot loops repeatedly
                // call the same function on the same program; reuse the
                // compiled code without re-locking the tier map.
                let program_ptr = Rc::as_ptr(program) as *const u8;
                let code = if let Some(jit) = self.jit.as_ref() {
                    if let Some((ptr, idx, cached)) = &jit.last_call {
                        if *ptr == program_ptr && *idx == *index {
                            Some(*cached)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                let code = match code {
                    Some(c) => c,
                    None => {
                        let Some(c) = self.jit_compile_for_call(program, *index) else {
                            return -1;
                        };
                        let target = crate::jit::JitCallTarget::from_code(&c);
                        if let Some(jit) = self.jit.as_mut() {
                            jit.last_call = Some((program_ptr, *index, target));
                        }
                        target
                    }
                };
                let register_count = code.register_count;
                if register_count < parameters {
                    return -1;
                }
                self.run_jit_fast_call_slots(
                    code,
                    program,
                    *index,
                    upvalues,
                    caller_registers,
                    arg_slots,
                    n_args,
                    parameters,
                    &params_f64,
                    dst,
                )
            }
            FunctionKind::Bound { .. } => -1,
        }
    }

    /// Reads `n_args` slot indices from `args_ptr`, cloning each slot value from
    /// `registers`. Cold path only (deopt resume needs owned arguments); the
    /// hot fast-call path avoids this by writing `slot_clone` results directly
    /// into the callee's register array.
    ///
    /// # Safety
    ///
    /// `registers` must point to an initialised register array and `arg_slots`
    /// (when `n_args > 0`) to `n_args` slot indices valid in that array.
    #[cfg(feature = "jit")]
    unsafe fn arg_slots_read(
        registers: *const Value,
        arg_slots: *const u32,
        n_args: usize,
    ) -> Vec<Value> {
        if n_args == 0 {
            return Vec::new();
        }
        if arg_slots.is_null() {
            return Vec::new();
        }
        let slots = unsafe { std::slice::from_raw_parts(arg_slots, n_args) };
        let mut args = Vec::with_capacity(n_args);
        for &slot in slots {
            args.push(unsafe { (*registers.add(slot as usize)).clone() });
        }
        args
    }

    /// Clears a spent fast-call register array's values (writing `Undefined`
    /// over each owned `Value` so no `Rc` stays alive and the array holds
    /// nothing GC-visible) and returns it to the spare pool at its existing
    /// length so a same-shaped next call reuses it without resize.
    #[cfg(feature = "jit")]
    fn jit_park_registers(&mut self, mut registers: Vec<Value>) {
        for slot in registers.iter_mut() {
            *slot = Value::Undefined;
        }
        if let Some(jit) = self.jit.as_mut() {
            jit.spare_frames.push(registers);
        }
    }

    /// @trace REQ-BAOJS-011 resumes a deopted native fast call in a
    /// reconstructed interpreter frame: the callee's pooled register array
    /// becomes the frame's register array and `run_to` runs from `resume_pc`.
    #[cfg(feature = "jit")]
    fn resume_fast_call(
        &mut self,
        program: &Rc<Program>,
        index: u32,
        upvalues: &[BindingCellRef],
        params: &[Value],
        registers: Vec<Value>,
        resume_pc: usize,
        dst: &mut Value,
    ) -> i32 {
        if self.frames.len() >= self.max_depth {
            self.jit_store_pending_error(JsError::range("call stack size exceeded"));
            return -2;
        }
        let object_prototype = self.object_prototype.clone();
        let array_iterator_intrinsic = self.array_iterator_intrinsic.clone();
        let mut frame = match Self::make_frame(
            program,
            index,
            &[],
            None,
            None,
            None,
            None,
            upvalues.to_vec(),
            &object_prototype,
            &array_iterator_intrinsic,
            None,
            CallMeta::default(),
        ) {
            Ok(frame) => frame,
            Err(error) => {
                self.jit_store_pending_error(error);
                return -2;
            }
        };
        frame.registers = registers;
        let parameter_count = usize::try_from(
            program
                .functions
                .get(index as usize)
                .map_or(0, |chunk| chunk.parameters),
        )
        .unwrap_or(0);
        for (value, parameter) in frame.registers.iter_mut().take(parameter_count).zip(params) {
            *value = parameter.clone();
        }
        frame.pc = resume_pc;
        let stop_depth = self.frames.len();
        self.frames.push(frame);
        match self.run_to(stop_depth) {
            Ok(Some(value)) => {
                *dst = value;
                0
            }
            Ok(None) => {
                self.jit_store_pending_error(JsError::internal(
                    "deopted fast call completed without a value",
                ));
                -2
            }
            Err(error) => {
                self.jit_store_pending_error(error);
                -2
            }
        }
    }

    /// @trace REQ-BAOJS-011 compiles or obtains the native entry of
    /// `(program, index)` when the chunk is fast-call eligible; `None` when the
    /// interpreter must run the call instead.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_compile_for_call(
        &mut self,
        program: &Rc<Program>,
        index: u32,
    ) -> Option<crate::jit::JitCode> {
        let chunk = program.functions.get(index as usize)?;
        let tier_state = self.jit.as_mut()?.tier_state(program, index);
        if tier_state.is_rejected() {
            return None;
        }
        if let Some(code) = tier_state.jit_code() {
            return Some(code);
        }
        if !chunk_fast_call_eligible(chunk) {
            return None;
        }
        let compilation = self
            .jit
            .as_mut()
            .expect("jit present")
            .compiler
            .compile_chunk(chunk);
        match compilation {
            Ok(code) => {
                tier_state.install_jit_code(code.clone());
                Some(code)
            }
            Err(_) => {
                tier_state.reject();
                None
            }
        }
    }

    pub fn set_limits(&mut self, max_steps: u64, max_depth: usize) {
        self.max_steps = max_steps;
        self.max_depth = max_depth;
    }

    /// Explicit major collection with this VM's frames as explicit roots.
    /// @trace REQ-PURE-015
    pub fn collect_garbage(&mut self) -> crate::gc::GcStats {
        let stats = crate::gc::gc_collect_with_roots(&*self);
        // @trace REQ-PURE-015 AC11 reclaim dead generator records alongside
        // the collected heap.
        self.prune_dead_generators();
        // @trace REQ-BAOJS-001 D2 the promise records and parked async frames
        // of collected promises are pruned at the same point (5.1 residual).
        self.prune_dead_promises();
        stats
    }

    /// Implicit trigger: a minor collection once the young generation passes
    /// its threshold. @trace REQ-PURE-015
    pub fn maybe_collect_garbage(&mut self) {
        if crate::gc::young_collection_due() {
            crate::gc::gc_collect_minor_with_roots(&*self);
            // @trace REQ-PURE-015 AC11 a collection may reclaim a generator
            // object; its parked frame and every binding it keeps alive go
            // with the dead record.
            self.prune_dead_generators();
            // @trace REQ-BAOJS-001 D2 promise records of reclaimed promises go
            // the same way (5.1 residual).
            self.prune_dead_promises();
        }
    }

    pub fn console_line(&mut self, line: &str) {
        self.host.console_log(line);
    }

    pub fn print_line(&mut self, line: &str) {
        self.host.print(line);
    }

    /// The realm's `Object.prototype`, the default [[Prototype]] of object
    /// literals and `new Object()`. @trace REQ-PURE-015
    pub(crate) fn realm_object_prototype(&self) -> ObjectRef {
        self.object_prototype.clone()
    }

    /// The realm's `Function.prototype`. @trace REQ-PURE-015
    pub(crate) fn realm_function_prototype(&self) -> ObjectRef {
        self.function_prototype.clone()
    }

    /// @trace REQ-BAOJS-028 read-only construction context for native
    /// constructors: the explicit [[NewTarget]] of the active native construct
    /// call, or `None` when the active native is not being constructed.
    pub(crate) fn constructing_new_target(&self) -> Option<Value> {
        self.current_new_target.clone()
    }

    /// @trace REQ-BAOJS-037 the raw `Get(NewTarget, "prototype")` value taken
    /// once by the active native construct call's `GetPrototypeFromConstructor`.
    pub(crate) fn constructing_new_target_prototype(&self) -> Option<Value> {
        self.current_new_target_prototype.clone()
    }

    /// @trace REQ-BAOJS-037 the native function object currently executing.
    pub(crate) fn current_native_callee(&self) -> Option<FunctionRef> {
        self.current_native_callee.clone()
    }

    /// @trace REQ-BAOJS-028 whether the active native invocation is a
    /// `[[Construct]]` call (`new` / `Reflect.construct` / `super()`).
    pub(crate) fn is_construct_call(&self) -> bool {
        self.current_new_target.is_some()
    }

    /// @trace REQ-BAOJS-028 runs `action` with the native construction context
    /// set to `new_target` and restores the previous context on both success
    /// and error paths (nested construction and nested native calls compose).
    fn run_with_new_target<T>(
        &mut self,
        new_target: Option<Value>,
        action: impl FnOnce(&mut Self) -> Result<T, JsError>,
    ) -> Result<T, JsError> {
        self.run_with_construct_context(new_target, None, action)
    }

    /// @trace REQ-BAOJS-037 runs `action` with the construction context
    /// (`current_new_target` plus the single raw `prototype` Get result)
    /// installed and restores the previous context on success and error paths.
    fn run_with_construct_context<T>(
        &mut self,
        new_target: Option<Value>,
        new_target_prototype: Option<Value>,
        action: impl FnOnce(&mut Self) -> Result<T, JsError>,
    ) -> Result<T, JsError> {
        let previous_target = std::mem::replace(&mut self.current_new_target, new_target);
        let previous_prototype =
            std::mem::replace(&mut self.current_new_target_prototype, new_target_prototype);
        let result = action(self);
        self.current_new_target = previous_target;
        self.current_new_target_prototype = previous_prototype;
        result
    }

    /// @trace REQ-BAOJS-037 runs `action` with the active native callee set to
    /// `callee` and restores the previous callee on success and error paths.
    fn run_with_native_callee<T>(
        &mut self,
        callee: FunctionRef,
        action: impl FnOnce(&mut Self) -> Result<T, JsError>,
    ) -> Result<T, JsError> {
        let previous = self.current_native_callee.replace(callee);
        let result = action(self);
        self.current_native_callee = previous;
        result
    }

    /// @trace REQ-BAOJS-037 §9.1.14 GetPrototypeFromConstructor: reads
    /// `constructor.prototype` once and returns both the resolved shared
    /// prototype edge (an object, or a function object keeping strict identity;
    /// a non-object falls back to the intrinsic prototype of
    /// `GetFunctionRealm(constructor)` when the active native constructor
    /// names one, otherwise `%Object.prototype%`) and the raw `Value` result for
    /// native constructors that implement their own `OrdinaryCreateFromConstructor`
    /// fallback (Intl intrinsics). A revoked Proxy NewTarget raises the
    /// specified TypeError rather than silently taking a fallback realm.
    fn prototype_from_constructor(
        &mut self,
        constructor: &Value,
        intrinsic_name: Option<&str>,
    ) -> Result<(PrototypeValue, Value), JsError> {
        let prototype =
            self.get_property_trap_aware(constructor, &PropertyKey::from_str("prototype"))?;
        let link = match PrototypeValue::from_value(&prototype) {
            Some(link) => link,
            None => {
                let snapshot = self.realm_snapshot_of_checked(constructor)?;
                let intrinsic = match intrinsic_name {
                    Some(name) => snapshot.intrinsic_prototype(name).ok_or_else(|| {
                        JsError::internal(format!(
                            "GetFunctionRealm(constructor) has no intrinsic `{name}` prototype"
                        ))
                    })?,
                    None => snapshot.object_prototype,
                };
                PrototypeValue::Object(intrinsic)
            }
        };
        Ok((link, prototype))
    }

    /// @trace REQ-BAOJS-037 the realm snapshot of the active native callee's
    /// fixed captured realm. Never inferred from the mutable [[Prototype]]
    /// link and never replaced by the active VM realm; a bound callee follows
    /// its target chain and a revoked Proxy propagates the specified TypeError.
    pub(crate) fn active_native_realm(&self) -> Result<RealmSnapshot, JsError> {
        let callee = self
            .current_native_callee
            .as_ref()
            .ok_or_else(|| JsError::internal("no active native callee for realm resolution"))?;
        if let Some(realm) = callee.realm.borrow().clone() {
            return realm_snapshot_for_globals(&realm).ok_or_else(|| {
                JsError::internal("active native callee carries an unregistered realm")
            });
        }
        if let FunctionKind::Bound { target, .. } = &callee.kind {
            return self.realm_snapshot_of_checked(target);
        }
        Err(JsError::internal(
            "active native callee has no captured fixed realm",
        ))
    }

    /// @trace REQ-BAOJS-037 `GetFunctionRealm` for a constructor value: a
    /// function's realm is the fixed [[Realm]] captured at creation (bound
    /// functions follow their bound target); a Proxy follows its target and a
    /// revoked Proxy is the specified TypeError, never a silent fallback.
    /// Every production function object captures its realm at creation; a
    /// function with no realm slot is an invariant error, never inferred from
    /// its mutable [[Prototype]] link.
    pub(crate) fn realm_snapshot_of_checked(
        &self,
        value: &Value,
    ) -> Result<RealmSnapshot, JsError> {
        let mut current = value.clone();
        for _ in 0..100 {
            match &current {
                Value::Function(function) => {
                    if let Some(realm) = function.realm.borrow().clone()
                        && let Some(snapshot) = realm_snapshot_for_globals(&realm)
                    {
                        return Ok(snapshot);
                    }
                    // Bound functions forward to their bound target (§10.3.1).
                    if let FunctionKind::Bound { target, .. } = &function.kind {
                        current = target.clone();
                        continue;
                    }
                    return Err(JsError::internal(
                        "GetFunctionRealm: function has no captured fixed realm",
                    ));
                }
                Value::Object(object) => {
                    let Some(proxy) = crate::object::proxy_slots(object) else {
                        return Err(JsError::type_error(
                            "GetFunctionRealm: value is not a function",
                        ));
                    };
                    if proxy.revoked {
                        return Err(JsError::type_error(
                            "Cannot perform 'get' on a proxy that has been revoked",
                        ));
                    }
                    current = proxy.target;
                }
                _ => {
                    return Err(JsError::type_error(
                        "GetFunctionRealm: value is not a function",
                    ));
                }
            }
        }
        Err(JsError::type_error(
            "GetFunctionRealm: proxy target chain exceeds the implemented depth limit",
        ))
    }

    /// The realm's global object, used as the realm identity key for the
    /// tagged-template [[TemplateMap]] registry.
    pub(crate) fn realm_globals(&self) -> ObjectRef {
        self.globals.clone()
    }

    /// The currently executing frame's program, used as the realm-side site
    /// identity for the tagged-template [[TemplateMap]].
    pub(crate) fn current_program(&self) -> Result<Rc<Program>, JsError> {
        self.frames
            .last()
            .map(|frame| frame.program.clone())
            .ok_or_else(|| JsError::internal("template object requires an executing frame"))
    }

    /// The realm's `Array.prototype`. @trace REQ-PURE-015
    pub(crate) fn realm_array_prototype(&self) -> ObjectRef {
        self.array_prototype.clone()
    }

    /// @trace REQ-BAOJS-030 ECMA-262 §7.1.18 `ToObject`: undefined/null throw a
    /// TypeError; object-like values pass through unchanged; primitives get a
    /// fresh wrapper whose [[Prototype]] is the realm intrinsic prototype
    /// (String/Number/Boolean/Symbol/BigInt) carrying the primitive payload.
    pub(crate) fn to_object(&mut self, value: &Value) -> Result<Value, JsError> {
        match value {
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Ok(value.clone()),
            Value::Undefined | Value::Null => Err(JsError::type_error(
                "Cannot convert undefined or null to object",
            )),
            Value::String(text) => {
                let prototype = builtins::resolve_prototype(&self.globals, "String")?;
                let object = JsObject::new_with_prototype(Some(prototype));
                crate::gc::register_object(&object);
                crate::object::define_string_wrapper_properties(&object, text);
                Ok(Value::Object(object))
            }
            Value::Number(_) | Value::Boolean(_) | Value::Symbol(_) | Value::BigInt(_) => {
                let (constructor, payload) = match value {
                    Value::Number(number) => ("Number", Value::Number(*number)),
                    Value::Boolean(flag) => ("Boolean", Value::Boolean(*flag)),
                    Value::Symbol(symbol) => ("Symbol", Value::Symbol(symbol.clone())),
                    Value::BigInt(bigint) => ("BigInt", Value::BigInt(Rc::clone(bigint))),
                    _ => unreachable!("matched primitive primitive arm"),
                };
                let prototype = builtins::resolve_prototype(&self.globals, constructor)?;
                let object = JsObject::new_with_prototype(Some(prototype));
                crate::gc::register_object(&object);
                crate::object::set_internal_property(
                    &object,
                    crate::object::BOXED_PRIMITIVE_KEY,
                    payload,
                );
                Ok(Value::Object(object))
            }
        }
    }

    /// @trace REQ-BAOJS-030 ECMA-402 §9.2.13 GetOptionsObject /
    /// CoerceOptionsToObject: an absent or undefined options argument yields a
    /// fresh null-prototype ordinary object; `null` is a TypeError; an
    /// object-like bag is returned unchanged and any other primitive is boxed
    /// through `ToObject` before option reads.
    pub(crate) fn coerce_options_to_object(
        &mut self,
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
            Some(value) => self.to_object(value),
        }
    }

    /// @trace REQ-BAOJS-030 ECMA-262 §7.1.5 `ToIntegerOrInfinity`.
    pub(crate) fn to_integer_or_infinity(&mut self, value: &Value) -> Result<f64, JsError> {
        let number = self.to_number(value)?;
        Ok(number::to_integer_or_infinity(number))
    }

    /// @trace REQ-BAOJS-030 ECMA-262 §7.1.20 `ToLength`.
    pub(crate) fn to_length(&mut self, value: &Value) -> Result<u64, JsError> {
        let number = self.to_number(value)?;
        Ok(number::to_length(number))
    }

    /// @trace REQ-BAOJS-030 resolves the realm intrinsic prototype of a
    /// primitive value for OrdinaryGet (§10.1.8.1 step 2.2).
    pub(crate) fn realm_primitive_prototype(&self, value: &Value) -> Result<ObjectRef, JsError> {
        let constructor = match value {
            Value::String(_) => "String",
            Value::Number(_) => "Number",
            Value::Boolean(_) => "Boolean",
            Value::Symbol(_) => "Symbol",
            Value::BigInt(_) => "BigInt",
            _ => {
                return Err(JsError::internal(
                    "primitive prototype lookup on a non-primitive value",
                ));
            }
        };
        builtins::resolve_prototype(&self.globals, constructor)
    }

    /// @trace REQ-BAOJS-006 §7.3.17 CreateArrayFromList, used by the proxy
    /// `apply`/`construct` traps to hand the trap its argument list.
    pub(crate) fn make_array_value(&mut self, values: Vec<Value>) -> Result<Value, JsError> {
        let object = array_from_values(values, &self.array_prototype)?;
        Ok(Value::Object(object))
    }

    /// @trace REQ-BAOJS-002 the realm's `%ArrayIteratorPrototype%`
    /// (lazy Array iterator `next`/`[Symbol.iterator]`). Resolved at realm
    /// construction through its sentinel key, mirroring the generator
    /// intrinsics.
    pub(crate) fn realm_array_iterator_prototype(&self) -> ObjectRef {
        self.array_iterator_prototype.clone()
    }

    /// @trace REQ-BAOJS-002 the realm's `%StringIteratorPrototype%`.
    pub(crate) fn realm_string_iterator_prototype(&self) -> ObjectRef {
        self.string_iterator_prototype.clone()
    }

    /// @trace REQ-PURE-015 the write entry of every user property assignment
    /// (`SetProp`/`SetElem`). A property installed non-writable is rejected per
    /// §10.1.9.2 OrdinarySetWithOwnDescriptor: strict code raises a TypeError,
    /// sloppy code silently ignores the write. This is the generic mechanism —
    /// the tagged-template objects are just objects whose descriptors were
    /// installed non-writable by `SetIntegrityLevel`'s minimal face.
    fn set_property_checked(
        &mut self,
        target: Value,
        key: PropertyKey,
        value: Value,
    ) -> Result<(), JsError> {
        // @trace REQ-BAOJS-006 §9.5.9 a proxy write dispatches its `set` trap
        // (the trap needs this VM); a false result is the strict-mode TypeError
        // / sloppy-mode no-op of OrdinarySet.
        if let Some(object) = target.as_object()
            && crate::object::proxy_slots(&object).is_some()
        {
            let strict = self.frames.last().map(|frame| frame.strict).unwrap_or(true);
            let receiver = target.clone();
            let assigned =
                crate::builtins::proxy_set_value(self, &target, &key, &value, &receiver)?;
            if !assigned && strict {
                return Err(JsError::type_error("Cannot assign to read only property"));
            }
            return Ok(());
        }
        // @trace REQ-BAOJS-014 §10.1.9.2 OrdinarySetWithOwnDescriptor: when the
        // first own property found along the [[Prototype]] chain is an
        // accessor, its setter runs with the receiver (the target itself for a
        // plain assignment). A missing setter is the strict TypeError /
        // sloppy no-op. This check must precede the data-property descriptor
        // path: an accessor has no [[Writable]] slot.
        if let Some(accessor) = self.own_accessor_on_chain(&target, &key)? {
            let Some(setter) = accessor.set else {
                let strict = self.frames.last().map(|frame| frame.strict).unwrap_or(true);
                if strict {
                    return Err(JsError::type_error(
                        "Cannot set property which has only a getter",
                    ));
                }
                return Ok(());
            };
            let receiver = target.clone();
            self.call_sync(&setter, receiver, vec![value])?;
            return Ok(());
        }
        if self.property_is_read_only(&target, &key)?
            || self.property_addition_is_blocked(&target, &key)?
        {
            let strict = self.frames.last().map(|frame| frame.strict).unwrap_or(true);
            if strict {
                return Err(JsError::type_error("Cannot assign to read only property"));
            }
            return Ok(());
        }
        target.set_property(key, value)
    }

    /// @trace REQ-BAOJS-038 ECMA-262 §7.3.6/§7.3.7 `CreateDataPropertyOrThrow`:
    /// installs `value` as an own ordinary data property on `target` under
    /// `key` with `{ writable: true, enumerable: true, configurable: true }`
    /// through `[[DefineOwnProperty]]`. Unlike `set_property_checked`
    /// (`[[Set]]`), this neither walks the [[Prototype]] chain nor invokes an
    /// inherited accessor setter; a failure to define (false from the internal
    /// method) is the specified TypeError. Object/array literal elements
    /// (§13.2.5.5 / §13.2.5.2) and the compiler's staging arrays use it.
    fn define_data_property_checked(
        &mut self,
        target: &Value,
        key: &PropertyKey,
        value: Value,
    ) -> Result<(), JsError> {
        let descriptor = crate::builtins::DescriptorInput {
            value: Some(value),
            writable: Some(true),
            get: None,
            set: None,
            enumerable: Some(true),
            configurable: Some(true),
        };
        if crate::builtins::define_own_property_value(self, target, key, &descriptor)? {
            Ok(())
        } else {
            Err(JsError::type_error("Cannot define property"))
        }
    }

    /// @trace REQ-BAOJS-014 §10.1.8.1 OrdinaryGet: walks `target`'s
    /// [[Prototype]] chain up to the first own property of `key`. Returns the
    /// accessor record when that first own property is an accessor; `None`
    /// when it is a data property or the key is absent everywhere.
    pub(crate) fn own_accessor_on_chain(
        &self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<Option<crate::object::PropertyAccessor>, JsError> {
        const MAX_PROTOTYPE_DEPTH: usize = 100;
        let mut current = Some(target.clone());
        let mut depth = 0usize;
        while let Some(holder) = current {
            let (accessor, has_own, next) = match &holder {
                Value::Object(object) => {
                    let borrowed = object.borrow();
                    let accessor = borrowed.accessor(key).cloned();
                    // An own data property shadows any accessor further up the
                    // chain: the walk stops at the first own property.
                    let has_own = borrowed.has(key);
                    (
                        accessor,
                        has_own,
                        borrowed.prototype.clone().map(|proto| proto.to_value()),
                    )
                }
                Value::WeakObject(weak) => {
                    let object = weak
                        .upgrade()
                        .ok_or_else(|| JsError::internal("weak reference is dead"))?;
                    let borrowed = object.borrow();
                    let accessor = borrowed.accessor(key).cloned();
                    let has_own = borrowed.has(key);
                    (
                        accessor,
                        has_own,
                        borrowed.prototype.clone().map(|proto| proto.to_value()),
                    )
                }
                // @trace REQ-BAOJS-014 a class's static accessor lives on the
                // constructor function object (JsFunction::accessors).
                Value::Function(function) => {
                    let accessor = function.accessors.borrow().get(key).cloned();
                    let has_own =
                        accessor.is_some() || function.properties.borrow().contains_key(key);
                    let next = function
                        .proto
                        .borrow()
                        .clone()
                        .map(|proto| proto.to_value());
                    (accessor, has_own, next)
                }
                _ => (None, false, None),
            };
            if accessor.is_some() {
                return Ok(accessor);
            }
            if has_own {
                return Ok(None);
            }
            current = next;
            depth += 1;
            if depth > MAX_PROTOTYPE_DEPTH {
                return Err(JsError::internal(
                    "prototype chain exceeds the implemented depth limit",
                ));
            }
        }
        Ok(None)
    }

    /// @trace REQ-BAOJS-014 §10.1.8.1 OrdinaryGet against a receiver: walks
    /// the [[Prototype]] chain until an own property is found; a data property
    /// returns its value, an accessor getter is invoked with the receiver; a
    /// missing getter is `undefined`. The plain (non-trap) read path used by
    /// `GetProp`/`GetElem`.
    pub(crate) fn ordinary_get_with_receiver(
        &mut self,
        target: &Value,
        key: &PropertyKey,
        receiver: &Value,
    ) -> Result<Value, JsError> {
        let mut current: Option<Value> = Some(target.clone());
        let mut depth = 0usize;
        while let Some(holder) = current {
            let next = {
                match &holder {
                    Value::Object(object) => {
                        let borrowed = object.borrow();
                        if let Some(accessor) = borrowed.accessor(key).cloned() {
                            drop(borrowed);
                            let Some(getter) = accessor.get else {
                                return Ok(Value::Undefined);
                            };
                            return self.call_sync(&getter, receiver.clone(), Vec::new());
                        }
                        if let Some(value) = borrowed.get(key) {
                            return Ok(value);
                        }
                        borrowed.prototype.clone().map(|proto| proto.to_value())
                    }
                    Value::WeakObject(weak) => {
                        let object = weak
                            .upgrade()
                            .ok_or_else(|| JsError::internal("weak reference is dead"))?;
                        let borrowed = object.borrow();
                        if let Some(accessor) = borrowed.accessor(key).cloned() {
                            drop(borrowed);
                            let Some(getter) = accessor.get else {
                                return Ok(Value::Undefined);
                            };
                            return self.call_sync(&getter, receiver.clone(), Vec::new());
                        }
                        if let Some(value) = borrowed.get(key) {
                            return Ok(value);
                        }
                        borrowed.prototype.clone().map(|proto| proto.to_value())
                    }
                    Value::Function(function) => {
                        // @trace REQ-BAOJS-014 an own accessor on a function
                        // object (class static getter) dispatches its getter
                        // with the receiver. The accessor is cloned before the
                        // borrow ends so invoking the getter cannot re-enter the
                        // RefCell.
                        let accessor = function.accessors.borrow().get(key).cloned();
                        if let Some(accessor) = accessor {
                            let Some(getter) = accessor.get else {
                                return Ok(Value::Undefined);
                            };
                            return self.call_sync(&getter, receiver.clone(), Vec::new());
                        }
                        if let Some(value) = function.properties.borrow().get(key).cloned() {
                            return Ok(value);
                        }
                        function
                            .proto
                            .borrow()
                            .clone()
                            .map(|proto| proto.to_value())
                    }
                    other => {
                        // @trace REQ-BAOJS-030 primitive member lookup walks
                        // the realm intrinsic prototype with the primitive as
                        // the receiver (OrdinaryGet §10.1.8.1; accessors on the
                        // prototype observe the unboxed primitive). A String
                        // primitive serves its own length/index face first.
                        if let Some(value) = other.primitive_own_property(key) {
                            return Ok(value);
                        }
                        match other {
                            Value::Undefined | Value::Null => {
                                return Err(JsError::type_error(
                                    "cannot read property of null or undefined",
                                ));
                            }
                            primitive => {
                                let prototype = self.realm_primitive_prototype(primitive)?;
                                Some(Value::Object(prototype))
                            }
                        }
                    }
                }
            };
            current = next;
            depth += 1;
            if depth > 100 {
                return Err(JsError::internal(
                    "prototype chain exceeds the implemented depth limit",
                ));
            }
        }
        Ok(Value::Undefined)
    }

    /// @trace REQ-BAOJS-006 §9.5.8/§10.1.8.1 `Get` with a proxy-aware trap
    /// path. An ordinary receiver keeps the plain read; a live proxy runs its
    /// `get` trap with itself as the receiver.
    pub(crate) fn get_property_trap_aware(
        &mut self,
        value: &Value,
        key: &PropertyKey,
    ) -> Result<Value, JsError> {
        if let Some(object) = value.as_object()
            && crate::object::proxy_slots(&object).is_some()
        {
            return crate::builtins::proxy_get_value(self, value, key);
        }
        // @trace REQ-BAOJS-014 an own accessor property is read by invoking
        // its getter with the receiver; the chain walk reaches the first own
        // descriptor and dispatches the accessor. Non-object primitives fall
        // through to `get_property` inside the walk.
        self.ordinary_get_with_receiver(value, key, value)
    }

    /// @trace REQ-PURE-015 whether `key` is a *new* own property on a
    /// non-extensible target ([[Extensible]] is `false`, §10.1 — the
    /// preventExtensions face of `SetIntegrityLevel`). The descriptor check in
    /// `property_is_read_only` only sees existing properties, so this covers
    /// `t.foo = 1` on a frozen template array: a new key on a non-extensible
    /// object is rejected with the same strict TypeError / sloppy ignore
    /// semantics, while a key that *is* owned is unaffected (its descriptor
    /// was already checked above).
    fn property_addition_is_blocked(
        &self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<bool, JsError> {
        if let Value::Function(function) = target {
            let marker = PropertyKey::from_str(crate::builtins::FUNCTION_NOT_EXTENSIBLE_KEY);
            return Ok(function.properties.borrow().contains_key(&marker)
                && !function.properties.borrow().contains_key(key)
                && !function.accessors.borrow().contains_key(key));
        }
        let Some(object) = target.as_object() else {
            return Ok(false);
        };
        let borrowed = object.borrow();
        Ok(!borrowed.extensible && !borrowed.has(key))
    }

    /// @trace REQ-PURE-015 whether `key` resolves to a non-writable data
    /// property along `target`'s [[Prototype]] chain (§10.1.9.2
    /// OrdinarySetWithOwnDescriptor). The first own property found along the
    /// chain supplies the descriptor and ends the walk, so a non-writable entry
    /// further up (for example the `writable: false` attribute an accessor
    /// descriptor records) never shadows a reachable own data property. A
    /// property with no installed descriptor is writable by default.
    /// @trace REQ-BAOJS-028 function objects carry their own attribute table,
    /// so non-writable built-in/bound `length`/`name` and fixed Symbol members
    /// reject writes on the function itself.
    fn property_is_read_only(&self, target: &Value, key: &PropertyKey) -> Result<bool, JsError> {
        const MAX_PROTOTYPE_DEPTH: usize = 100;
        let mut current = Some(target.clone());
        let mut depth = 0usize;
        while let Some(holder) = current {
            let (has_own, read_only, next) = match &holder {
                Value::Object(object) => {
                    let borrowed = object.borrow();
                    (
                        borrowed.has(key),
                        borrowed
                            .attributes
                            .get(key)
                            .is_some_and(|attributes| !attributes.writable),
                        borrowed.prototype.clone().map(|proto| proto.to_value()),
                    )
                }
                Value::WeakObject(weak) => {
                    let object = weak
                        .upgrade()
                        .ok_or_else(|| JsError::internal("weak reference is dead"))?;
                    let borrowed = object.borrow();
                    (
                        borrowed.has(key),
                        borrowed
                            .attributes
                            .get(key)
                            .is_some_and(|attributes| !attributes.writable),
                        borrowed.prototype.clone().map(|proto| proto.to_value()),
                    )
                }
                Value::Function(function) => (
                    function.properties.borrow().contains_key(key)
                        || function.accessors.borrow().contains_key(key),
                    function
                        .attributes
                        .borrow()
                        .get(key)
                        .is_some_and(|attributes| !attributes.writable),
                    function
                        .proto
                        .borrow()
                        .clone()
                        .map(|proto| proto.to_value()),
                ),
                _ => (false, false, None),
            };
            if has_own {
                return Ok(read_only);
            }
            current = next;
            depth += 1;
            if depth > MAX_PROTOTYPE_DEPTH {
                return Err(JsError::internal(
                    "prototype chain exceeds the implemented depth limit",
                ));
            }
        }
        Ok(false)
    }

    /// @trace REQ-PURE-015 resolves a compiler-emitted internal callee marker
    /// name to the VM-held handle. These names are never installed on the
    /// global object and no user identifier can spell them (leading U+0000),
    /// so this is the only path to the `in` and GetTemplateObject intrinsics.
    fn internal_callee(&self, name: &JsString) -> Option<Value> {
        let units = name.as_utf16();
        // Fast path: the markers start with U+0000, which no identifier
        // spelling can produce, so every ordinary global read leaves here.
        if units.first() != Some(&0) {
            return None;
        }
        let in_units: Vec<u16> = crate::builtins::IN_OPERATOR_INTERNAL
            .encode_utf16()
            .collect();
        if units == in_units.as_slice() {
            return Some(Value::Function(self.internal_in.clone()));
        }
        let template_units: Vec<u16> = crate::builtins::TEMPLATE_OBJECT_INTERNAL
            .encode_utf16()
            .collect();
        if units == template_units.as_slice() {
            return Some(Value::Function(self.internal_template.clone()));
        }
        // @trace REQ-BAOJS-004 the regexp literal helper.
        let regexp_units: Vec<u16> = crate::builtins::REGEXP_LITERAL_INTERNAL
            .encode_utf16()
            .collect();
        if units == regexp_units.as_slice() {
            return Some(Value::Function(self.internal_regexp.clone()));
        }
        let dynamic_units: Vec<u16> = crate::builtins::DYNAMIC_IMPORT_INTERNAL
            .encode_utf16()
            .collect();
        if units == dynamic_units.as_slice() {
            return Some(Value::Function(self.internal_dynamic_import.clone()));
        }
        let import_meta_units: Vec<u16> = crate::builtins::IMPORT_META_INTERNAL
            .encode_utf16()
            .collect();
        if units == import_meta_units.as_slice() {
            return Some(Value::Function(self.internal_import_meta.clone()));
        }
        // @trace REQ-BAOJS-014 accessor-definition helpers.
        let define_getter_units: Vec<u16> = crate::builtins::DEFINE_GETTER_INTERNAL
            .encode_utf16()
            .collect();
        if units == define_getter_units.as_slice() {
            return Some(Value::Function(self.internal_define_getter.clone()));
        }
        let define_setter_units: Vec<u16> = crate::builtins::DEFINE_SETTER_INTERNAL
            .encode_utf16()
            .collect();
        if units == define_setter_units.as_slice() {
            return Some(Value::Function(self.internal_define_setter.clone()));
        }
        // @trace REQ-BAOJS-030 function metadata helper (§10.2.9/§10.3.3).
        let metadata_units: Vec<u16> = crate::builtins::FUNCTION_METADATA_INTERNAL
            .encode_utf16()
            .collect();
        if units == metadata_units.as_slice() {
            return Some(Value::Function(self.internal_function_metadata.clone()));
        }
        None
    }

    /// Builds a fresh Error-family object bound to the realm's prototype and
    /// (when provided) an own `message`. Used by `Error(...)` without `new`
    /// and by the catch-dispatch materialisation. @trace REQ-PURE-015
    pub(crate) fn make_error(
        &mut self,
        family: &str,
        message: Option<JsString>,
    ) -> Result<Value, JsError> {
        let prototype = builtins::resolve_prototype(&self.globals, family)?;
        let object = JsObject::new_with_prototype(Some(prototype));
        // @trace REQ-PURE-015 GC v1: error objects are tracked nodes.
        crate::gc::register_object(&object);
        if let Some(message) = message {
            object
                .borrow_mut()
                .set(PropertyKey::from_str("message"), Value::String(message))?;
        }
        Ok(Value::Object(object))
    }

    /// @trace REQ-PURE-015 AC11 whether the chunk at `index` is a generator
    /// body (it records a state-machine slot and is not an async body). Such
    /// functions are not executed when called; they allocate a generator
    /// object instead.
    fn is_generator_chunk(program: &Rc<Program>, index: u32) -> bool {
        program
            .functions
            .get(index as usize)
            .is_some_and(|chunk| chunk.generator_state_slot.is_some() && !chunk.is_async)
    }

    /// @trace REQ-BAOJS-001 D2 whether the chunk at `index` is an async
    /// function body. Such functions run on a promise: the promise is
    /// returned immediately and the body's completion value or uncaught
    /// exception settles it.
    fn is_async_chunk(program: &Rc<Program>, index: u32) -> bool {
        program
            .functions
            .get(index as usize)
            .is_some_and(|chunk| chunk.is_async)
    }

    /// @trace REQ-PURE-015 AC11 OrdinaryCreateFromConstructor for a generator
    /// function: the generator object's [[Prototype]] is the function's
    /// `prototype` property (falling back to the intrinsic %GeneratorPrototype%
    /// when the user replaced it with a non-object). The record parks no frame
    /// yet; the body runs on the first next().
    fn create_generator_object(
        &mut self,
        function: FunctionRef,
        program: Rc<Program>,
        index: u32,
        arguments: Vec<Value>,
        this_value: Option<Value>,
        upvalues: Vec<BindingCellRef>,
    ) -> Result<Value, JsError> {
        let strict = program
            .functions
            .get(index as usize)
            .map(|chunk| chunk.strict)
            .unwrap_or(false);
        let this_value = match this_value {
            Some(value) if !strict && value.is_nullish() => {
                Some(Value::WeakObject(Rc::downgrade(&self.globals)))
            }
            Some(value) => Some(value),
            None if strict => Some(Value::Undefined),
            None => Some(Value::WeakObject(Rc::downgrade(&self.globals))),
        };
        let prototype_key = PropertyKey::from_str("prototype");
        let prototype = function
            .properties
            .borrow()
            .get(&prototype_key)
            .cloned()
            .and_then(|value| match value {
                Value::Object(object) => Some(object),
                _ => None,
            })
            .unwrap_or_else(|| self.generator_prototype.clone());
        let object = JsObject::new_with_prototype(Some(prototype));
        // @trace REQ-PURE-015 GC v1: the generator object is a tracked node.
        crate::gc::register_object(&object);
        self.generators.push(Some(GeneratorRecord {
            owner: Rc::downgrade(&object),
            program,
            index,
            upvalues,
            self_value: Some(Value::Function(function)),
            this_value,
            arguments,
            frame: None,
            resume_dst: None,
            done: false,
            running: false,
            buffer: Vec::new(),
            finished: false,
        }));
        Ok(Value::Object(object))
    }

    /// @trace REQ-PURE-015 AC11 one `next()` step of the iteration-consumption
    /// face: resumes the generator, buffers the produced value and reports
    /// `None` once the iterator is done. A generator that was never started
    /// runs here, so a pattern element advances the body exactly once per
    /// element read.
    fn generator_step(&mut self, object: &ObjectRef) -> Result<Option<Value>, JsError> {
        let Some(slot) = self.generator_record_slot(object) else {
            return Err(JsError::type_error("value is not iterable"));
        };
        let finished = self.generators[slot]
            .as_ref()
            .ok_or_else(|| JsError::internal("generator record vanished"))?
            .finished;
        if finished {
            return Ok(None);
        }
        let result = self.resume_generator(
            Some(&Value::Object(object.clone())),
            GeneratorResumeMode::Next,
            Value::Undefined,
        )?;
        let Value::Object(result_object) = result else {
            return Err(JsError::internal("iterator result is not an object"));
        };
        let (value, done) = {
            let borrowed = result_object.borrow();
            let value = borrowed
                .get(&PropertyKey::from_str("value"))
                .unwrap_or(Value::Undefined);
            let done = matches!(
                borrowed.get(&PropertyKey::from_str("done")),
                Some(Value::Boolean(true))
            );
            (value, done)
        };
        let record = self.generators[slot]
            .as_mut()
            .ok_or_else(|| JsError::internal("generator record vanished"))?;
        if done {
            record.finished = true;
            return Ok(None);
        }
        record.buffer.push(value.clone());
        Ok(Some(value))
    }

    /// @trace REQ-PURE-015 AC11 advances the generator until it has produced
    /// more than `index` values (or is done), so a pattern element at `index`
    /// reads the value the iterator protocol would have delivered.
    fn generator_element(&mut self, object: &ObjectRef, index: usize) -> Result<Value, JsError> {
        let slot = self
            .generator_record_slot(object)
            .ok_or_else(|| JsError::type_error("value is not iterable"))?;
        loop {
            let (produced, finished) = {
                let record = self.generators[slot]
                    .as_ref()
                    .ok_or_else(|| JsError::internal("generator record vanished"))?;
                (record.buffer.len(), record.finished)
            };
            if produced > index || finished {
                break;
            }
            if self.generator_step(object)?.is_none() {
                break;
            }
        }
        Ok(self.generators[slot]
            .as_ref()
            .and_then(|record| record.buffer.get(index).cloned())
            .unwrap_or(Value::Undefined))
    }

    /// @trace REQ-PURE-015 AC11 drains the generator and returns every value
    /// produced from `start` onwards (the rest element of an array pattern).
    fn generator_rest(&mut self, object: &ObjectRef, start: usize) -> Result<Vec<Value>, JsError> {
        let slot = self
            .generator_record_slot(object)
            .ok_or_else(|| JsError::type_error("value is not iterable"))?;
        loop {
            let finished = self.generators[slot]
                .as_ref()
                .ok_or_else(|| JsError::internal("generator record vanished"))?
                .finished;
            if finished {
                break;
            }
            if self.generator_step(object)?.is_none() {
                break;
            }
        }
        Ok(self.generators[slot]
            .as_ref()
            .map(|record| record.buffer.get(start..).unwrap_or(&[]).to_vec())
            .unwrap_or_default())
    }

    /// @trace REQ-PURE-015 AC11 finds the generator record of `object` by
    /// identity (Weak owner upgrade) and drops records whose generator object
    /// a collection already reclaimed.
    fn generator_record_slot(&mut self, object: &ObjectRef) -> Option<usize> {
        self.prune_dead_generators();
        let mut found = None;
        for (slot, entry) in self.generators.iter().enumerate() {
            let Some(record) = entry else { continue };
            let Some(owner) = record.owner.upgrade() else {
                continue;
            };
            if Rc::ptr_eq(&owner, object) {
                found = Some(slot);
                break;
            }
        }
        found
    }

    /// @trace REQ-PURE-015 AC11 releases records whose generator object is
    /// unreachable: the parked frame (and every binding it keeps alive) goes
    /// with it. A running generator is never pruned.
    fn prune_dead_generators(&mut self) {
        for entry in &mut self.generators {
            let Some(record) = entry else { continue };
            if !record.running && record.owner.upgrade().is_none() {
                *entry = None;
            }
        }
    }

    /// @trace REQ-PURE-015 AC11 CreateIterResultObject: an ordinary object
    /// with own `value`/`done` data properties (§7.4.9).
    fn make_iter_result(&mut self, value: Value, done: bool) -> Result<Value, JsError> {
        let object = JsObject::new_with_prototype(Some(self.object_prototype.clone()));
        crate::gc::register_object(&object);
        {
            let mut borrowed = object.borrow_mut();
            borrowed.set(PropertyKey::from_str("value"), value)?;
            borrowed.set(PropertyKey::from_str("done"), Value::Boolean(done))?;
        }
        Ok(Value::Object(object))
    }

    /// @trace REQ-PURE-015 AC11 GeneratorResume (§27.5.3.3). Drives the
    /// suspended frame on a nested run loop whose floor is the generator frame
    /// depth, so the generator's own catch/finally pads see injected
    /// exceptions and completions while outer frames are never unwound.
    /// A parked frame is restored with `pc = 0`, re-entering through the
    /// compiler-emitted entry dispatch chain keyed on the state register.
    pub(crate) fn resume_generator(
        &mut self,
        this: Option<&Value>,
        mode: GeneratorResumeMode,
        argument: Value,
    ) -> Result<Value, JsError> {
        let Some(receiver) = this else {
            return Err(JsError::type_error(
                "Generator method called on a non-generator object",
            ));
        };
        let Value::Object(object) = receiver else {
            return Err(JsError::type_error(format!(
                "Generator method called on {} is not a generator object",
                receiver.type_of()
            )));
        };
        let Some(slot) = self.generator_record_slot(object) else {
            return Err(JsError::type_error(
                "Generator method called on an object that is not a generator",
            ));
        };
        let (done, running) = {
            let record = self.generators[slot]
                .as_ref()
                .ok_or_else(|| JsError::internal("generator record vanished"))?;
            (record.done, record.running)
        };
        if running {
            return Err(JsError::type_error("generator is already running"));
        }
        if done {
            // §27.5.3.3 step 4: a completed generator answers each resume kind
            // directly, never re-entering the body.
            return match mode {
                GeneratorResumeMode::Next => self.make_iter_result(Value::Undefined, true),
                GeneratorResumeMode::Return => self.make_iter_result(argument, true),
                GeneratorResumeMode::Throw => Err(JsError::thrown(argument)),
            };
        }
        let first_resume = {
            let record = self.generators[slot]
                .as_ref()
                .ok_or_else(|| JsError::internal("generator record vanished"))?;
            record.frame.is_none()
        };
        if first_resume && mode != GeneratorResumeMode::Next {
            // A generator that never started completes without running its
            // body; throw() surfaces the exception to the caller.
            let record = self.generators[slot]
                .as_mut()
                .ok_or_else(|| JsError::internal("generator record vanished"))?;
            record.done = true;
            record.arguments.clear();
            record.upvalues.clear();
            return match mode {
                GeneratorResumeMode::Return => self.make_iter_result(argument, true),
                GeneratorResumeMode::Throw => Err(JsError::thrown(argument)),
                GeneratorResumeMode::Next => Err(JsError::internal(
                    "unreachable resume mode at generator start",
                )),
            };
        }
        // Build or restore the frame.
        let object_prototype = self.object_prototype.clone();
        let array_iterator_intrinsic = self.array_iterator_intrinsic.clone();
        let mut frame = {
            let record = self.generators[slot]
                .as_mut()
                .ok_or_else(|| JsError::internal("generator record vanished"))?;
            record.running = true;
            match record.frame.take() {
                Some(mut frame) => {
                    frame.pc = 0;
                    frame.generator_record = Some(slot);
                    frame
                }
                None => {
                    let mut frame = Self::make_frame(
                        &record.program,
                        record.index,
                        &record.arguments,
                        record.self_value.clone(),
                        record.this_value.clone(),
                        None,
                        None,
                        record.upvalues.clone(),
                        &object_prototype,
                        &array_iterator_intrinsic,
                        None,
                        CallMeta::default(),
                    )?;
                    frame.generator_record = Some(slot);
                    frame
                }
            }
        };
        let base_depth = self.frames.len();
        match mode {
            GeneratorResumeMode::Next => {
                // §27.5.3.3 GeneratorYield: the yield expression evaluates to
                // the value passed to next(value).
                if let Some(dst) = self.generators[slot]
                    .as_ref()
                    .and_then(|record| record.resume_dst)
                {
                    let register = usize::try_from(dst)
                        .map_err(|_| JsError::internal("generator resume register out of range"))?;
                    let destination = frame.registers.get_mut(register).ok_or_else(|| {
                        JsError::internal("generator resume register out of range")
                    })?;
                    *destination = argument;
                }
                // Restore the state register from the frame's recorded state
                // so the entry dispatch chain routes to the continuation.
                self.sync_generator_state_register(&mut frame)?;
                self.frames.push(frame);
            }
            GeneratorResumeMode::Throw => {
                self.sync_generator_state_register(&mut frame)?;
                self.frames.push(frame);
                self.pending_resume_throw = Some(argument);
            }
            GeneratorResumeMode::Return => {
                if self.arm_generator_return(&mut frame, &argument)? {
                    self.frames.push(frame);
                } else {
                    // No pending finally pad: the generator completes
                    // immediately with the return argument.
                    let record = self.generators[slot]
                        .as_mut()
                        .ok_or_else(|| JsError::internal("generator record vanished"))?;
                    record.done = true;
                    record.running = false;
                    record.arguments.clear();
                    record.upvalues.clear();
                    return self.make_iter_result(argument, true);
                }
            }
        }
        let outcome = self.run_to(base_depth);
        match outcome {
            Ok(Some(value)) => {
                let suspended = {
                    let record = self.generators[slot]
                        .as_mut()
                        .ok_or_else(|| JsError::internal("generator record vanished"))?;
                    record.running = false;
                    if record.frame.is_some() {
                        true
                    } else {
                        record.done = true;
                        record.resume_dst = None;
                        record.arguments.clear();
                        record.upvalues.clear();
                        false
                    }
                };
                self.make_iter_result(value, !suspended)
            }
            Ok(None) => {
                if let Some(record) = self.generators[slot].as_mut() {
                    record.running = false;
                }
                Err(JsError::internal(
                    "a generator resumed without a yield or completion",
                ))
            }
            Err(error) => {
                {
                    let record = self.generators[slot]
                        .as_mut()
                        .ok_or_else(|| JsError::internal("generator record vanished"))?;
                    record.running = false;
                    record.done = true;
                    record.frame = None;
                    record.resume_dst = None;
                    record.arguments.clear();
                    record.upvalues.clear();
                }
                Err(error)
            }
        }
    }

    /// @trace REQ-PURE-015 AC11 restores the state register of a resumed
    /// frame from `Frame::generator_state`, so the entry dispatch chain
    /// branches to the suspension's continuation arm.
    fn sync_generator_state_register(&self, frame: &mut Frame) -> Result<(), JsError> {
        let slot = frame
            .program
            .functions
            .get(frame.function as usize)
            .and_then(|chunk| chunk.generator_state_slot);
        let Some(slot) = slot else {
            return Err(JsError::internal("resumed frame is not a generator body"));
        };
        let register = usize::try_from(slot)
            .map_err(|_| JsError::internal("generator state slot out of range"))?;
        let destination = frame
            .registers
            .get_mut(register)
            .ok_or_else(|| JsError::internal("generator state slot out of range"))?;
        *destination = Value::Number(f64::from(frame.generator_state));
        Ok(())
    }

    /// @trace REQ-PURE-015 AC11 routes a return completion through the
    /// preserved handler stack: the innermost active `finally` pad is armed
    /// with state = RETURN and the pending value, and the frame continues at
    /// that pad. Returns `false` when no finally pad is pending, which means
    /// the generator completes immediately.
    fn arm_generator_return(&mut self, frame: &mut Frame, value: &Value) -> Result<bool, JsError> {
        let position = frame
            .handlers
            .iter()
            .rposition(|handler| handler.finally_pc.is_some());
        let Some(position) = position else {
            return Ok(false);
        };
        let handler = frame.handlers[position].clone();
        frame.handlers.truncate(position);
        let target = handler
            .finally_pc
            .ok_or_else(|| JsError::internal("armed handler has no finally pad"))?;
        let state_slot = usize::try_from(handler.state)
            .map_err(|_| JsError::internal("handler register out of range"))?;
        let retval_slot = usize::try_from(handler.retval)
            .map_err(|_| JsError::internal("handler register out of range"))?;
        if state_slot >= frame.registers.len() || retval_slot >= frame.registers.len() {
            return Err(JsError::internal("handler register out of range"));
        }
        // Mirrors the compiler's `emit_return_through_finally`: the pad's
        // RETURN path reads the context retval register (not the throw
        // payload register), so both the state code and that register are set.
        frame.registers[state_slot] = Value::Number(completion::RETURN);
        frame.registers[retval_slot] = value.clone();
        frame.pc = target;
        Ok(true)
    }

    /// Whether `value`'s [[Prototype]] chain contains the realm's
    /// `Error.prototype` (used by `Object.prototype.toString`).
    /// @trace REQ-PURE-015
    pub(crate) fn is_error_instance(&self, value: &Value) -> bool {
        let prototype_key = "Error";
        let Ok(error_prototype) = builtins::resolve_prototype(&self.globals, prototype_key) else {
            return false;
        };
        let mut current = value.prototype_of();
        let mut depth = 0;
        while let Some(link) = current {
            match &link {
                PrototypeValue::Object(object) => {
                    if Rc::ptr_eq(object, &error_prototype) {
                        return true;
                    }
                    current = object.borrow().prototype.clone();
                }
                PrototypeValue::Function(function) => {
                    if let Some(PrototypeValue::Object(object)) = function.proto.borrow().as_ref()
                        && Rc::ptr_eq(object, &error_prototype)
                    {
                        return true;
                    }
                    current = function.proto.borrow().clone();
                }
            }
            depth += 1;
            if depth > 100 {
                return false;
            }
        }
        false
    }

    /// Invokes a callable with an explicit receiver from native code
    /// (`Function.prototype.call`/`apply`). Native targets run immediately; a
    /// user-function target is deferred and the calling instruction pushes the
    /// frame so its result reaches the instruction's destination register.
    /// @trace REQ-PURE-015
    pub(crate) fn invoke(
        &mut self,
        callee: &Value,
        this_value: Value,
        arguments: Vec<Value>,
    ) -> Result<Value, JsError> {
        let _execution_realm = enter_execution_realm(&self.globals);
        let function = match callee {
            Value::Function(function) => function.clone(),
            // @trace REQ-BAOJS-006 §9.5.12 a callable proxy dispatches its
            // `apply` trap from the ordinary call path.
            Value::Object(object) if object.borrow().collection.is_some() => {
                if let Some(proxy) = crate::object::proxy_slots(object) {
                    if proxy.revoked {
                        return Err(JsError::type_error(
                            "Cannot perform 'apply' on a revoked proxy",
                        ));
                    }
                    return self.call_sync(callee, this_value, arguments);
                }
                return Err(JsError::type_error(format!(
                    "{} is not a function",
                    callee.type_of()
                )));
            }
            other => {
                return Err(JsError::type_error(format!(
                    "{} is not a function",
                    other.type_of()
                )));
            }
        };
        if function.is_class_constructor {
            return Err(JsError::type_error(format!(
                "Class constructor {} cannot be invoked without 'new'",
                function
                    .name
                    .as_ref()
                    .map_or_else(String::new, |name| name.to_lossy_string())
            )));
        }
        match &function.kind {
            FunctionKind::Native(native) => {
                let native = *native;
                let callee = function.clone();
                self.run_with_new_target(None, |vm| {
                    vm.run_with_native_callee(callee, |vm| {
                        native(vm, Some(&this_value), &arguments)
                    })
                })
            }
            FunctionKind::Bound {
                target,
                bound_this,
                bound_args,
            } => {
                let mut combined = bound_args.clone();
                combined.extend(arguments);
                self.invoke(target, bound_this.clone(), combined)
            }
            FunctionKind::User {
                program,
                index,
                upvalues,
            } => {
                if self.frames.is_empty() {
                    return Err(JsError::internal(
                        "native invocation has no calling frame to return to",
                    ));
                }
                self.deferred = Some(DeferredCall {
                    program: program.clone(),
                    index: *index,
                    arguments,
                    this_value: Some(this_value),
                    self_value: Some(Value::Function(function.clone())),
                    upvalues: upvalues.clone(),
                    new_target: None,
                });
                Ok(Value::Undefined)
            }
        }
    }

    /// Spec `ToPrimitive` (§7.1.1). Objects run `OrdinaryToPrimitive`:
    /// `valueOf` then `toString` for the number/default hint, reversed for the
    /// string hint. Each candidate is read through the ordinary property
    /// lookup (own properties, then the [[Prototype]] chain) and, when
    /// callable, invoked synchronously with the object as receiver; the first
    /// primitive result wins. A non-primitive result is skipped, and the final
    /// failure is the specified TypeError. @trace REQ-PURE-015
    pub(crate) fn to_primitive(
        &mut self,
        value: &Value,
        hint: PrimitiveHint,
    ) -> Result<Value, JsError> {
        match value {
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => {
                // @trace REQ-BAOJS-030 §7.1.1.1 GetMethod(value, @@toPrimitive):
                // an exotic @@toPrimitive method receives the hint string and
                // must return a primitive, else the specified TypeError.
                let exotic_key =
                    PropertyKey::Symbol(crate::value::JsSymbol::well_known_to_primitive());
                let exotic = self.get_property_trap_aware(value, &exotic_key)?;
                if !exotic.is_nullish() {
                    if !exotic.is_callable() {
                        return Err(JsError::type_error(
                            "Symbol.toPrimitive property is not callable",
                        ));
                    }
                    let hint_text = match hint {
                        PrimitiveHint::Default => "default",
                        PrimitiveHint::Number => "number",
                        PrimitiveHint::String => "string",
                    };
                    let result = self.call_sync(
                        &exotic,
                        value.clone(),
                        vec![Value::String(JsString::from_str(hint_text))],
                    )?;
                    if result.is_primitive() {
                        return Ok(result);
                    }
                    return Err(JsError::type_error(
                        "Cannot convert object to primitive value",
                    ));
                }
                let names: [&str; 2] = match hint {
                    PrimitiveHint::String => ["toString", "valueOf"],
                    PrimitiveHint::Default | PrimitiveHint::Number => ["valueOf", "toString"],
                };
                for name in names {
                    // @trace REQ-BAOJS-014 OrdinaryToPrimitive reads the method
                    // through the ordinary Get pipeline, so an own accessor
                    // getter (and a proxy get trap) is observed.
                    let method =
                        self.get_property_trap_aware(value, &PropertyKey::from_str(name))?;
                    if !method.is_callable() {
                        continue;
                    }
                    let result = self.call_sync(&method, value.clone(), Vec::new())?;
                    if result.is_primitive() {
                        return Ok(result);
                    }
                }
                Err(JsError::type_error(
                    "Cannot convert object to primitive value",
                ))
            }
            other => Ok(other.clone()),
        }
    }

    /// Spec `ToString` (§7.1.13) for every value shape. Object receivers run
    /// the string-hint `ToPrimitive` first. @trace REQ-PURE-015
    pub(crate) fn to_string(&mut self, value: &Value) -> Result<JsString, JsError> {
        let primitive = self.to_primitive(value, PrimitiveHint::String)?;
        match &primitive {
            Value::Undefined => Ok(JsString::from_str("undefined")),
            Value::Null => Ok(JsString::from_str("null")),
            Value::Boolean(flag) => Ok(JsString::from_str(if *flag { "true" } else { "false" })),
            Value::Number(number) => Ok(JsString::from_str(&number::to_string(*number))),
            Value::BigInt(value) => Ok(JsString::from_str(&number::bigint_to_string(value))),
            // @trace REQ-BAOJS-002 §7.1.17 ToString(Symbol) throws a TypeError.
            Value::Symbol(_) => Err(JsError::type_error(
                "Cannot convert a Symbol value to a string",
            )),
            Value::String(text) => Ok(text.clone()),
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Err(JsError::internal(
                "ToPrimitive produced a non-primitive value",
            )),
        }
    }

    /// Spec `ToNumber` (§7.1.4) for every value shape. Object receivers run
    /// the number-hint `ToPrimitive` first. @trace REQ-PURE-015
    pub(crate) fn to_number(&mut self, value: &Value) -> Result<f64, JsError> {
        let primitive = self.to_primitive(value, PrimitiveHint::Number)?;
        match &primitive {
            Value::Undefined => Ok(f64::NAN),
            Value::Null => Ok(0.0),
            Value::Boolean(flag) => Ok(if *flag { 1.0 } else { 0.0 }),
            Value::Number(number) => Ok(*number),
            Value::BigInt(_) => Err(JsError::type_error(
                "Cannot convert a BigInt value to a number",
            )),
            // @trace REQ-BAOJS-002 §7.1.4 ToNumber(Symbol) throws a TypeError.
            Value::Symbol(_) => Err(JsError::type_error(
                "Cannot convert a Symbol value to a number",
            )),
            Value::String(text) => Ok(number::from_string(text)),
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Err(JsError::internal(
                "ToPrimitive produced a non-primitive value",
            )),
        }
    }

    /// Spec `ToPropertyKey` (§7.1.19) for every value shape: the string-hint
    /// `ToPrimitive` result, then `ToString`. @trace REQ-PURE-015
    pub(crate) fn to_property_key(&mut self, value: &Value) -> Result<PropertyKey, JsError> {
        let primitive = self.to_primitive(value, PrimitiveHint::String)?;
        match &primitive {
            Value::Undefined => Ok(PropertyKey::from_str("undefined")),
            Value::Null => Ok(PropertyKey::from_str("null")),
            Value::Boolean(flag) => Ok(PropertyKey::from_str(if *flag { "true" } else { "false" })),
            Value::Number(number) => Ok(PropertyKey::from_str(&number::to_string(*number))),
            Value::BigInt(value) => Ok(PropertyKey::from_str(&number::bigint_to_string(value))),
            // @trace REQ-BAOJS-002 §7.1.14 ToPropertyKey: a Symbol is itself a
            // property key and is returned unchanged.
            Value::Symbol(symbol) => Ok(PropertyKey::Symbol(symbol.clone())),
            Value::String(text) => Ok(PropertyKey::from_string(text)),
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Err(JsError::internal(
                "ToPrimitive produced a non-primitive value",
            )),
        }
    }

    /// @trace REQ-PURE-015 `ToNumeric` for the additive, multiplicative,
    /// bitwise and shift operators: the number-hint `ToPrimitive` result stays
    /// a BigInt when it is one and converts to `f64` otherwise.
    pub(crate) fn to_numeric(&mut self, value: &Value) -> Result<Numeric, JsError> {
        let primitive = self.to_primitive(value, PrimitiveHint::Number)?;
        match primitive {
            Value::BigInt(value) => Ok(Numeric::BigInt(value)),
            other => Ok(Numeric::Number(self.to_number(&other)?)),
        }
    }

    /// @trace REQ-PURE-015 `ToBigInt` (§7.1.13): `ToPrimitive` first, then
    /// BigInt/Boolean/String(ToBigInt grammar)/Number(integral, else
    /// `RangeError`); `undefined`/`null` are TypeErrors. A string that is not
    /// a valid BigInt literal is a `SyntaxError` (never a guessed value).
    pub(crate) fn to_bigint(&mut self, value: &Value) -> Result<BigIntRef, JsError> {
        let primitive = self.to_primitive(value, PrimitiveHint::Number)?;
        match &primitive {
            Value::BigInt(value) => Ok(Rc::clone(value)),
            Value::Boolean(flag) => Ok(Rc::new(BigInt::from(*flag))),
            Value::String(text) => {
                let parsed = number::string_to_bigint(text).ok_or_else(|| {
                    JsError::syntax("Cannot convert the string value to a BigInt")
                })?;
                Ok(Rc::new(parsed))
            }
            Value::Number(number) => {
                let parsed = number::bigint_from_f64(*number).ok_or_else(|| {
                    JsError::range(format!(
                        "The number {number} cannot be converted to a BigInt because it is not an integer"
                    ))
                })?;
                Ok(Rc::new(parsed))
            }
            Value::Undefined => Err(JsError::type_error("Cannot convert undefined to a BigInt")),
            Value::Null => Err(JsError::type_error("Cannot convert null to a BigInt")),
            // @trace REQ-BAOJS-002 §7.1.13 ToBigInt(Symbol) throws a TypeError.
            Value::Symbol(_) => Err(JsError::type_error(
                "Cannot convert a Symbol value to a BigInt",
            )),
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Err(JsError::internal(
                "ToPrimitive produced a non-primitive value",
            )),
        }
    }

    /// Spec `IsLooselyEqual` (§7.2.13): strict equality first, then the
    /// nullish pair, number/string and boolean coercion. An object coerces
    /// through the default-hint `ToPrimitive` only when the other side is a
    /// string or number — comparing an object with `null`/`undefined`, or two
    /// objects, is identity inequality and must not run user hooks.
    /// @trace REQ-PURE-015
    pub(crate) fn abstract_equals(&mut self, left: &Value, right: &Value) -> Result<bool, JsError> {
        if left.strict_equals(right) {
            return Ok(true);
        }
        match (left, right) {
            (Value::Null, Value::Undefined) | (Value::Undefined, Value::Null) => Ok(true),
            // @trace REQ-PURE-015 BigInt abstract equality with Number/String/Boolean/BigInt
            (Value::BigInt(a), Value::BigInt(b)) => Ok(a.as_ref() == b.as_ref()),
            (Value::BigInt(a), Value::Number(b)) => match number::bigint_from_f64(*b) {
                Some(nb) => Ok(a.as_ref() == &nb),
                None => Ok(false),
            },
            (Value::Number(a), Value::BigInt(b)) => match number::bigint_from_f64(*a) {
                Some(nb) => Ok(&nb == b.as_ref()),
                None => Ok(false),
            },
            (Value::BigInt(a), Value::String(b)) => match number::string_to_bigint(b) {
                Some(nb) => Ok(a.as_ref() == &nb),
                None => Ok(false),
            },
            (Value::String(a), Value::BigInt(b)) => match number::string_to_bigint(a) {
                Some(nb) => Ok(&nb == b.as_ref()),
                None => Ok(false),
            },
            (Value::BigInt(a), Value::Boolean(flag)) => {
                let nb = if *flag { BigInt::from(1) } else { BigInt::ZERO };
                Ok(a.as_ref() == &nb)
            }
            (Value::Boolean(flag), Value::BigInt(a)) => {
                let nb = if *flag { BigInt::from(1) } else { BigInt::ZERO };
                Ok(&nb == a.as_ref())
            }
            (Value::Number(a), Value::String(b)) => {
                let b = number::from_string(b);
                Ok(!a.is_nan() && !b.is_nan() && *a == b)
            }
            (Value::String(a), Value::Number(b)) => {
                let a = number::from_string(a);
                Ok(!a.is_nan() && !b.is_nan() && a == *b)
            }
            (Value::Boolean(flag), other) | (other, Value::Boolean(flag)) => {
                self.abstract_equals(&Value::Number(if *flag { 1.0 } else { 0.0 }), other)
            }
            (
                Value::Object(_) | Value::WeakObject(_) | Value::Function(_),
                Value::Object(_) | Value::WeakObject(_) | Value::Function(_),
            )
            | (Value::Object(_) | Value::WeakObject(_) | Value::Function(_), Value::Null)
            | (Value::Object(_) | Value::WeakObject(_) | Value::Function(_), Value::Undefined)
            | (Value::Null, Value::Object(_) | Value::WeakObject(_) | Value::Function(_))
            | (Value::Undefined, Value::Object(_) | Value::WeakObject(_) | Value::Function(_)) => {
                Ok(false)
            }
            (
                Value::Object(_) | Value::WeakObject(_) | Value::Function(_),
                Value::String(_) | Value::Number(_) | Value::BigInt(_),
            ) => {
                let primitive = self.to_primitive(left, PrimitiveHint::Default)?;
                self.abstract_equals(&primitive, right)
            }
            (
                Value::String(_) | Value::Number(_) | Value::BigInt(_),
                Value::Object(_) | Value::WeakObject(_) | Value::Function(_),
            ) => {
                let primitive = self.to_primitive(right, PrimitiveHint::Default)?;
                self.abstract_equals(left, &primitive)
            }
            _ => Ok(false),
        }
    }

    /// @trace REQ-PURE-015 numeric comparison over already-primitive
    /// operands. Two strings compare as UTF-16 code-unit sequences (handled by
    /// the callers); a BigInt pairs with a String through `StringToBigInt`
    /// (§7.2.12 explicitly requires that), and every other mix is compared
    /// numerically: BigInt/BigInt exactly, BigInt/Number exactly through
    /// `compare_bigint_f64`, and Number/Number as f64 (NaN ⇒ undefined/None).
    fn compare_numeric(
        &mut self,
        left: &Value,
        right: &Value,
    ) -> Result<Option<Ordering>, JsError> {
        match (left, right) {
            (Value::BigInt(a), Value::String(b)) => {
                return Ok(number::string_to_bigint(b).map(|value| a.as_ref().cmp(&value)));
            }
            (Value::String(a), Value::BigInt(b)) => {
                return Ok(number::string_to_bigint(a).map(|value| value.cmp(b.as_ref())));
            }
            _ => {}
        }
        let left = self.to_numeric(left)?;
        let right = self.to_numeric(right)?;
        Ok(match (left, right) {
            (Numeric::BigInt(a), Numeric::BigInt(b)) => Some(a.as_ref().cmp(b.as_ref())),
            (Numeric::BigInt(a), Numeric::Number(b)) => number::compare_bigint_f64(&a, b),
            (Numeric::Number(a), Numeric::BigInt(b)) => {
                number::compare_bigint_f64(&b, a).map(Ordering::reverse)
            }
            (Numeric::Number(a), Numeric::Number(b)) => {
                if a.is_nan() || b.is_nan() {
                    None
                } else {
                    Some(a.partial_cmp(&b).unwrap_or(Ordering::Equal))
                }
            }
        })
    }

    /// Spec `IsLessThan` (§7.2.12): both operands are coerced with the number
    /// hint, string/string compares as UTF-16, every other pair goes through
    /// the numeric comparison (so BigInt participates mathematically instead
    /// of going through the throwing `ToNumber`). @trace REQ-PURE-015
    pub(crate) fn less_than(&mut self, left: &Value, right: &Value) -> Result<bool, JsError> {
        let left = self.to_primitive(left, PrimitiveHint::Number)?;
        let right = self.to_primitive(right, PrimitiveHint::Number)?;
        if let (Value::String(a), Value::String(b)) = (&left, &right) {
            return Ok(a.as_utf16() < b.as_utf16());
        }
        Ok(matches!(
            self.compare_numeric(&left, &right)?,
            Some(Ordering::Less)
        ))
    }

    /// `<=` evaluates `IsLessThan(rval, lval)`, so the right operand is
    /// coerced first; the comparison itself is the ordinary
    /// `left <= right` (string when both sides stay strings, numeric
    /// otherwise, and an undefined comparison makes it false).
    /// @trace REQ-PURE-015
    pub(crate) fn less_equal(&mut self, left: &Value, right: &Value) -> Result<bool, JsError> {
        let right = self.to_primitive(right, PrimitiveHint::Number)?;
        let left = self.to_primitive(left, PrimitiveHint::Number)?;
        if let (Value::String(a), Value::String(b)) = (&left, &right) {
            return Ok(a.as_utf16() <= b.as_utf16());
        }
        Ok(matches!(
            self.compare_numeric(&left, &right)?,
            Some(Ordering::Less | Ordering::Equal)
        ))
    }

    /// `>=` evaluates `IsLessThan(lval, rval)`, so the left operand is coerced
    /// first. @trace REQ-PURE-015
    pub(crate) fn greater_equal(&mut self, left: &Value, right: &Value) -> Result<bool, JsError> {
        let left = self.to_primitive(left, PrimitiveHint::Number)?;
        let right = self.to_primitive(right, PrimitiveHint::Number)?;
        if let (Value::String(a), Value::String(b)) = (&left, &right) {
            return Ok(a.as_utf16() >= b.as_utf16());
        }
        Ok(matches!(
            self.compare_numeric(&left, &right)?,
            Some(Ordering::Greater | Ordering::Equal)
        ))
    }

    /// The `+` operator (§13.15.3): both operands go through the default-hint
    /// `ToPrimitive`; if either result is a string the operator concatenates
    /// their `ToString` forms, otherwise it adds the numeric values (BigInt
    /// stays a BigInt; a BigInt mixed with a Number is the specified
    /// TypeError, thrown by `bigint_number_mix_error`). @trace REQ-PURE-015
    pub(crate) fn add(&mut self, left: &Value, right: &Value) -> Result<Value, JsError> {
        let left = self.to_primitive(left, PrimitiveHint::Default)?;
        let right = self.to_primitive(right, PrimitiveHint::Default)?;
        if matches!(left, Value::String(_)) || matches!(right, Value::String(_)) {
            let left = self.to_string(&left)?;
            let right = self.to_string(&right)?;
            return Ok(Value::String(left.concat(&right)));
        }
        match (left, right) {
            (Value::BigInt(a), Value::BigInt(b)) => {
                Ok(Value::BigInt(Rc::new(a.as_ref() + b.as_ref())))
            }
            (Value::BigInt(_), _) | (_, Value::BigInt(_)) => {
                Err(Self::bigint_number_mix_error("+"))
            }
            (left, right) => Ok(Value::Number(
                self.to_number(&left)? + self.to_number(&right)?,
            )),
        }
    }

    /// @trace REQ-PURE-015 the specified TypeError for mixing BigInt with
    /// Number in the arithmetic, bitwise and shift operators (§6.1.6.2).
    fn bigint_number_mix_error(operator: &str) -> JsError {
        JsError::type_error(format!(
            "Cannot mix BigInt and other types, use explicit conversions ({operator})"
        ))
    }

    /// @trace REQ-PURE-015 pairs the operands of a binary numeric operator
    /// (`-` `*` `/` `%` `**` and the bitwise/shift family): both operands run
    /// `ToNumeric` (left first), BigInt/BigInt stays exact, and a BigInt mixed
    /// with a Number is the specified TypeError (the operators never coerce a
    /// BigInt through `ToNumber`).
    fn numeric_pair(&mut self, left: &Value, right: &Value) -> Result<(Numeric, Numeric), JsError> {
        let left = self.to_numeric(left)?;
        let right = self.to_numeric(right)?;
        match (&left, &right) {
            (Numeric::BigInt(_), Numeric::Number(_)) | (Numeric::Number(_), Numeric::BigInt(_)) => {
                Err(JsError::type_error(
                    "Cannot mix BigInt and other types, use explicit conversions",
                ))
            }
            _ => Ok((left, right)),
        }
    }

    /// Invokes a callable to completion. `ToPrimitive` must observe the result
    /// of `valueOf`/`toString` synchronously, so a user-function target runs on
    /// a nested interpreter loop that stops when the call's own frame returns;
    /// a native target runs inline, and a deferred user call requested by that
    /// native (`Function.prototype.call`) is completed on the same nested loop.
    /// Exceptions thrown by the call unwind only its frames and propagate to
    /// the caller as an ordinary error. @trace REQ-PURE-015
    pub(crate) fn call_sync(
        &mut self,
        callee: &Value,
        this_value: Value,
        arguments: Vec<Value>,
    ) -> Result<Value, JsError> {
        let _execution_realm = enter_execution_realm(&self.globals);
        let function = match callee {
            Value::Function(function) => function.clone(),
            // @trace REQ-BAOJS-006 §9.5.12 a callable proxy runs its `apply`
            // trap; the trap itself may call back into this loop.
            Value::Object(object) if object.borrow().collection.is_some() => {
                if crate::object::proxy_slots(object).is_some() {
                    return crate::builtins::proxy_apply(self, object, this_value, arguments);
                }
                return Err(JsError::type_error(format!(
                    "{} is not a function",
                    callee.type_of()
                )));
            }
            other => {
                return Err(JsError::type_error(format!(
                    "{} is not a function",
                    other.type_of()
                )));
            }
        };
        // @trace REQ-BAOJS-005 §9.2.1 [[Call]] step 2: a class constructor is
        // not callable without `new`.
        if function.is_class_constructor {
            return Err(JsError::type_error(format!(
                "Class constructor {} cannot be invoked without 'new'",
                function
                    .name
                    .as_ref()
                    .map_or_else(String::new, |name| name.to_lossy_string())
            )));
        }
        let base_depth = self.frames.len();
        match &function.kind {
            FunctionKind::Native(native) => {
                let native = *native;
                // @trace REQ-BAOJS-001 D2 capability functions (promise
                // resolve/reject) are intercepted by identity.
                let capability = self.run_with_new_target(None, |vm| {
                    match vm.try_capability_call(&function, &arguments) {
                        Some(result) => result.map(Some),
                        None => Ok(None),
                    }
                })?;
                if let Some(result) = capability {
                    return Ok(result);
                }
                let callee = function.clone();
                let result = self.run_with_new_target(None, |vm| {
                    vm.run_with_native_callee(callee, |vm| {
                        native(vm, Some(&this_value), &arguments)
                    })
                })?;
                if let Some(deferred) = self.deferred.take() {
                    return self.run_deferred_call(deferred, base_depth);
                }
                Ok(result)
            }
            FunctionKind::Bound {
                target,
                bound_this,
                bound_args,
            } => {
                let mut combined = bound_args.clone();
                combined.extend(arguments);
                self.call_sync(target, bound_this.clone(), combined)
            }
            FunctionKind::User {
                program,
                index,
                upvalues,
            } => {
                if Self::is_generator_chunk(program, *index) {
                    // @trace REQ-PURE-015 AC11 calling a generator function
                    // creates the generator object without running the body.
                    return self.create_generator_object(
                        function.clone(),
                        program.clone(),
                        *index,
                        arguments,
                        Some(this_value),
                        upvalues.clone(),
                    );
                }
                if Self::is_async_chunk(program, *index) {
                    // @trace REQ-BAOJS-001 D2 an async function starts its body
                    // synchronously and answers the promise immediately.
                    let (record, promise) = self.create_promise()?;
                    self.push_user_frame(
                        program.clone(),
                        *index,
                        arguments,
                        Some(this_value),
                        Some(Value::Function(function.clone())),
                        None,
                        None,
                        upvalues.clone(),
                    )?;
                    if let Some(frame) = self.frames.last_mut() {
                        frame.async_promise = Some(promise::AsyncFrame {
                            record,
                            promise: promise.clone(),
                        });
                    }
                    let async_depth = self.frames.len() - 1;
                    match self.run_to(async_depth) {
                        Ok(_) => {}
                        Err(error) if error.throwable() => {}
                        Err(error) => return Err(error),
                    }
                    return Ok(promise);
                }
                self.push_user_frame(
                    program.clone(),
                    *index,
                    arguments,
                    Some(this_value),
                    Some(Value::Function(function.clone())),
                    None,
                    None,
                    upvalues.clone(),
                )?;
                self.finish_nested_call(base_depth)
            }
        }
    }

    /// Completes a user call deferred by a native invoked through `call_sync`.
    /// @trace REQ-PURE-015
    fn run_deferred_call(
        &mut self,
        deferred: DeferredCall,
        base_depth: usize,
    ) -> Result<Value, JsError> {
        if Self::is_generator_chunk(&deferred.program, deferred.index) {
            // @trace REQ-PURE-015 AC11 a generator function reached through a
            // native (Function.prototype.call/apply) allocates its generator
            // object instead of pushing a frame.
            let Some(Value::Function(function)) = deferred.self_value.clone() else {
                return Err(JsError::internal(
                    "deferred generator call lost its function value",
                ));
            };
            return self.create_generator_object(
                function,
                deferred.program,
                deferred.index,
                deferred.arguments,
                deferred.this_value,
                deferred.upvalues,
            );
        }
        if Self::is_async_chunk(&deferred.program, deferred.index) {
            // @trace REQ-BAOJS-001 D2 an async function reached through a
            // native allocates its promise and runs its body synchronously.
            let (record, promise) = self.create_promise()?;
            self.push_user_frame(
                deferred.program,
                deferred.index,
                deferred.arguments,
                deferred.this_value,
                deferred.self_value,
                None,
                None,
                deferred.upvalues,
            )?;
            if let Some(frame) = self.frames.last_mut() {
                frame.async_promise = Some(promise::AsyncFrame {
                    record,
                    promise: promise.clone(),
                });
            }
            let base_depth = self.frames.len() - 1;
            match self.run_to(base_depth) {
                Ok(_) => {}
                Err(error) if error.throwable() => {}
                Err(error) => return Err(error),
            }
            return Ok(promise);
        }
        self.push_user_frame(
            deferred.program,
            deferred.index,
            deferred.arguments,
            deferred.this_value,
            deferred.self_value,
            None,
            None,
            deferred.upvalues,
        )?;
        self.finish_nested_call(base_depth)
    }

    /// Runs the nested loop of a synchronous call and returns its completion
    /// value. @trace REQ-PURE-015
    fn finish_nested_call(&mut self, base_depth: usize) -> Result<Value, JsError> {
        match self.run_to(base_depth)? {
            Some(value) => Ok(value),
            None => Err(JsError::internal(
                "a synchronously driven call returned without a completion value",
            )),
        }
    }

    pub fn run(&mut self) -> Result<Value, JsError> {
        let _execution_realm = enter_execution_realm(&self.globals);
        if self.program.functions.is_empty() {
            return Err(JsError::internal("program has no entry function"));
        }
        let program = self.program.clone();
        // Top-level `this` is the global object for scripts.
        let global_this = Value::WeakObject(Rc::downgrade(&self.globals));
        let object_prototype = self.object_prototype.clone();
        let array_iterator_intrinsic = self.array_iterator_intrinsic.clone();
        let entry = Self::make_frame(
            &program,
            0,
            &[],
            None,
            Some(global_this),
            None,
            None,
            Vec::new(),
            &object_prototype,
            &array_iterator_intrinsic,
            None,
            CallMeta::default(),
        )?;
        self.frames.push(entry);
        // @trace REQ-BAOJS-001 D2 the script-end microtask checkpoint
        // (HTML §8.1.7.3 / design Decision 5): every job the script produced
        // (promise reactions, await continuations, thenable assimilation) runs
        // before the host observes completion. The checkpoint is NOT taken on
        // every nested `run_to` return; jobs enqueued inside a job are drained
        // by the same outer loop (re-entrancy guard).
        let outcome = match self.run_to(0) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err(JsError::internal(
                "the entry frame returned without a completion value",
            )),
            Err(error) => Err(self.report_uncaught(error)),
        };
        self.drain_microtasks()?;
        outcome
    }

    /// @trace REQ-BAOJS-014 the `Function` constructor runtime (§20.2.1.1 /
    /// §10.2.3 CreateDynamicFunction): compile the parameter/body source in
    /// a fresh global scope (no captured lexical environment) and return a
    /// callable function object whose [[Prototype]] is the realm's
    /// `Function.prototype`. The function body's own directive prologue
    /// decides strictness; the caller's strictness never leaks into it.
    ///
    /// A parse error (invalid parameters or body) is the constructor's
    /// specified `SyntaxError`; a surface the compiler cannot lower stays an
    /// `Unsupported` engine error.
    pub(crate) fn construct_function(
        &mut self,
        parameters: &str,
        body: &str,
    ) -> Result<Value, JsError> {
        let compiled = match crate::compiler::compile_dynamic_function(parameters, body) {
            Ok(compiled) => compiled,
            Err(error) => {
                return match error.kind {
                    crate::ErrorKind::Parse => Err(JsError::syntax(error.message)),
                    _ => Err(JsError::unsupported(error.message)),
                };
            }
        };
        let program = compiled.program;
        let index = 1u32;
        // @trace REQ-BAOJS-037 CreateDynamicFunction runs in the realm of the
        // active `Function` constructor (GetFunctionRealm): a function created
        // via another realm's `Function` gets that realm's intrinsic
        // `Object.prototype` links and execution realm, so `GetFunctionRealm`
        // on the result resolves back to the constructor's realm. The created
        // function's [[Prototype]] follows GetPrototypeFromConstructor
        // (NewTarget.prototype when constructing, including a function-valued
        // prototype; non-object fallback is the NewTarget realm's intrinsic
        // Function.prototype), while a plain call uses the active constructor
        // realm's intrinsic Function.prototype. The single NewTarget.prototype
        // Get was already consumed by the VM construct path and is never
        // re-read here.
        let realm = self.active_native_realm()?;
        let prototype = match crate::builtins::ordinary_create_from_constructor(self, |snapshot| {
            Ok(snapshot.function_prototype.clone())
        })? {
            Some(prototype) => prototype,
            None => PrototypeValue::Object(realm.function_prototype.clone()),
        };
        let value = Value::Function(JsFunction::user(program, index, None, Vec::new()));
        if let Value::Function(created) = &value {
            created.set_realm(Some(realm.global.clone()));
            created.set_proto_value(Some(prototype));
            // §10.2.3 step 9 / CreateBuiltinFunction defaults: a dynamic
            // function is an ordinary extensible function with a fresh
            // `prototype` object linked back through `constructor`, exactly
            // like `MakeFunction`.
            let prototype_object =
                JsObject::new_with_prototype(Some(realm.object_prototype.clone()));
            crate::gc::register_object(&prototype_object);
            define_with_attributes(
                &prototype_object,
                "constructor",
                Value::Function(created.clone()),
                PropertyAttributes::builtin(),
            );
            // `length` is the ExpectedArgumentCount computed from the parsed
            // parameter list; `name` is `"anonymous"` (§10.2.3 step 7). Both
            // follow the same own-property representation the compiler's
            // `emit_function_length` / `emit_function_name_inference` use.
            created.define_property_with_attributes(
                "prototype",
                Value::Object(prototype_object),
                PropertyAttributes {
                    writable: true,
                    enumerable: false,
                    configurable: false,
                },
            );
            created.define_property_with_attributes(
                "length",
                Value::Number(f64::from(compiled.length)),
                PropertyAttributes::function_length_name(),
            );
            created.define_property_with_attributes(
                "name",
                Value::String(JsString::from_str("anonymous")),
                PropertyAttributes::function_length_name(),
            );
        }
        Ok(value)
    }

    /// Report text for an uncaught program throw: a value whose `name` data
    /// property is absent or unrecognised is reported through the VM's own
    /// `String(value)` coercion (user `toString`/`valueOf` via the ordinary
    /// call path), so `throw new Test262Error(msg)` reports `Test262Error:
    /// msg` rather than the debug fallback `[object Object]`. A failing or
    /// throwing coercion only degrades the report text and never masks the
    /// original throw. @trace REQ-PURE-015
    fn report_uncaught(&mut self, mut error: JsError) -> JsError {
        if error.kind != crate::error::ErrorKind::Throw {
            return error;
        }
        let Some(value) = error.payload.clone() else {
            return error;
        };
        if let Ok(text) = self.to_string(&value) {
            error.message = text.to_lossy_string();
        }
        error
    }

    /// @trace REQ-BAOJS-011 the run loop's JIT safe point, consulted at chunk
    /// entry (the top of the loop, before the instruction fetch).
    ///
    /// The whole-chunk model: a chunk either runs natively end-to-end (its
    /// shape was certified by `chunk_shape_supported`), or it stays fully
    /// interpreted. The native subset is side-effect free, so re-executing
    /// nothing after a deopt and resuming at the recorded `resume_pc` is
    /// exactly equivalent to interpreting the chunk from the start.
    ///
    /// `NotAttempted` means the JIT is off or the frame is not at a chunk
    /// entry (`pc != 0`). Frames with a call destination (`return_dst`) may
    /// enter native code: on native success `run_native_chunk` calls
    /// `return_from_frame`, which writes the completion value into the
    /// caller's destination register and returns `Ok(None)` (no value escapes
    /// to the driven span).
    #[cfg(feature = "jit")]
    fn jit_safe_point(&mut self) -> Result<JitOutcome, JsError> {
        let Some(jit) = self.jit.as_ref() else {
            return Ok(JitOutcome::NotAttempted);
        };
        let threshold = jit.threshold;
        let Some(frame) = self.frames.last() else {
            return Ok(JitOutcome::NotAttempted);
        };
        if frame.pc != 0 {
            return Ok(JitOutcome::NotAttempted);
        }
        let program = frame.program.clone();
        let function = frame.function;
        let tier_state = self
            .jit
            .as_mut()
            .expect("jit present")
            .tier_state(&program, function);
        let decision = tier_state.record_interpretation(threshold);
        match decision {
            crate::jit::TierDecision::ContinueInterpreting => Ok(JitOutcome::NotAttempted),
            crate::jit::TierDecision::ExecuteJit => {
                let Some(code) = tier_state.jit_code() else {
                    return Err(JsError::internal(
                        "tier state reported ExecuteJit without installed code",
                    ));
                };
                self.run_native_chunk(code, tier_state)
            }
            crate::jit::TierDecision::Promote => {
                let supported = program
                    .functions
                    .get(function as usize)
                    .is_some_and(crate::jit::chunk_shape_supported);
                if !supported {
                    // Deterministic shape rejection: the chunk stays
                    // interpreted for its whole life (no repeated attempts).
                    tier_state.reject();
                    return Ok(JitOutcome::NotAttempted);
                }
                let compilation = self
                    .jit
                    .as_mut()
                    .expect("jit present")
                    .compiler
                    .compile_chunk(
                        program
                            .functions
                            .get(function as usize)
                            .expect("chunk present"),
                    );
                match compilation {
                    Ok(code) => {
                        tier_state.install_jit_code(code.clone());
                        self.run_native_chunk(code, tier_state)
                    }
                    Err(error) => {
                        // A compilation failure is a real defect, but the
                        // engine must not lose the program: deopt the chunk
                        // permanently and keep interpreting, with the failure
                        // recorded in the runtime log.
                        eprintln!(
                            "baojs: Tier-1 compilation failed for chunk {function}: {error}; \
                             chunk stays interpreted"
                        );
                        tier_state.reject();
                        Ok(JitOutcome::NotAttempted)
                    }
                }
            }
            crate::jit::TierDecision::Deopt => {
                // A deopt was already delivered by the run loop that observed
                // it; this arm only happens if a stale decision leaks here.
                tier_state.reject();
                Ok(JitOutcome::NotAttempted)
            }
        }
    }

    /// @trace REQ-BAOJS-011 enters a compiled chunk on the current frame.
    ///
    /// On success the native code boxed the completion value into `out`; the
    /// completion goes through the ordinary frame unwind
    /// (`return_from_frame`), which handles a caller destination register
    /// (`return_dst`) or a destination-less completion.
    ///
    /// On a deopt the flush already wrote the live registers by kind into the
    /// frame's register array, and `frame.pc` is set to the recorded resume
    /// instruction — or the chunk is permanently rejected when
    /// `resume_pc == 0` (an entry-invariant failure or a deopt at pc 0 would
    /// repeat on every entry).
    #[cfg(feature = "jit")]
    fn run_native_chunk(
        &mut self,
        code: crate::jit::JitCode,
        tier_state: std::rc::Rc<crate::jit::TierState>,
    ) -> Result<JitOutcome, JsError> {
        let register_count = code.register_count;
        let (registers_ptr, actual_count, cells_ptr, cell_count, upvalues_ptr, upvalue_count) = {
            let frame = self
                .frames
                .last()
                .ok_or_else(|| JsError::internal("native entry without a frame"))?;
            (
                frame.registers.as_ptr(),
                frame.registers.len(),
                frame.cells.as_ptr(),
                frame.cells.len(),
                frame.upvalues.as_ptr(),
                frame.upvalues.len(),
            )
        };
        if actual_count != register_count {
            return Err(JsError::internal(
                "native entry register count disagrees with the frame",
            ));
        }
        let constants_ptr = code.constants.as_ptr();
        let constant_count = code.constants.len();
        let vm_ptr = self as *mut Vm as *mut std::ffi::c_void;
        let mut out = std::mem::MaybeUninit::<Value>::uninit();
        // SAFETY: the register/cells/upvalue pointers point into the frame's
        // own live vectors, which outlive the call and are not moved or
        // resized during it; `constants_ptr` points into the `JitCode`'s
        // preboxed constant array, owned by the tier state (which lives in
        // the `JitRuntime` outliving this frame transition); `out` is writable
        // uninitialised storage the callee may initialise on success.
        let status = unsafe {
            let entry_fn = code.entry_fn();
            entry_fn(
                registers_ptr as *mut Value,
                register_count,
                out.as_mut_ptr(),
                vm_ptr,
                constants_ptr,
                constant_count,
                cells_ptr,
                cell_count,
                upvalues_ptr,
                upvalue_count,
                std::ptr::null(),
                0,
            )
        };
        if let Some(jit) = self.jit.as_mut() {
            jit.native_executions += 1;
        }
        match status {
            0 => {
                // SAFETY: the callee initialised `out` on success.
                let value = unsafe { out.assume_init() };
                // The completion goes through the ordinary frame unwind,
                // which writes a caller destination register or yields the
                // value to the run loop for a destination-less frame.
                let outcome = self.return_from_frame(value)?;
                Ok(JitOutcome::FrameReturned(outcome))
            }
            -2 => {
                let Some(error) = self.jit_take_pending_error() else {
                    return Err(JsError::internal(
                        "native chunk reported a throw without a stored error",
                    ));
                };
                Ok(JitOutcome::Threw(error))
            }
            _ => {
                // Deopt: consume the recorded resume point.
                let Some(payload) = crate::jit::take_pending_deopt() else {
                    return Err(JsError::internal(
                        "native chunk deopted without recording a resume point",
                    ));
                };
                if payload.resume_pc == 0 {
                    // The only deopt that resumes at pc 0 is the entry-invariant
                    // guard, which would fail identically on every retry; reject
                    // the chunk so the interpreter proceeds and no loop forms.
                    tier_state.reject();
                }
                if let Some(frame) = self.frames.last_mut() {
                    frame.pc = payload.resume_pc;
                }
                Ok(JitOutcome::ContinueInterpretation)
            }
        }
    }

    /// @trace REQ-BAOJS-002 §7.4.6/§27.6.3.8 GetMethod(iterator, "return")
    /// plus `Call(return, iterator)`. GetMethod treats both `undefined` and
    /// `null` as absent (§7.3.10 step 2), so `Ok(None)` means the close
    /// performs no await/call completion when the method is nullish, or when
    /// `throw_mode` suppressed a throwable getter/call error because the
    /// original throw completion outranks it. Every non-throwable engine
    /// error, and every error in a non-throw completion, propagates as `Err`.
    /// The property read goes through the trap-aware VM path so a Proxy `get`
    /// trap is observed; a non-nullish non-callable result is the specified
    /// TypeError.
    fn invoke_iterator_return(
        &mut self,
        iterator_value: &Value,
        throw_mode: bool,
    ) -> Result<Option<Value>, JsError> {
        let key = PropertyKey::from_str("return");
        let method = match self.get_property_trap_aware(iterator_value, &key) {
            Ok(method) => method,
            Err(error) if throw_mode && error.throwable() => return Ok(None),
            Err(error) => return Err(error),
        };
        if method.is_nullish() {
            return Ok(None);
        }
        if !method.is_callable() {
            let error = JsError::type_error("Iterator return is not a function");
            if throw_mode {
                return Ok(None);
            }
            return Err(error);
        }
        match self.call_sync(&method, iterator_value.clone(), Vec::new()) {
            Ok(result) => Ok(Some(result)),
            Err(error) if throw_mode && error.throwable() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// @trace REQ-BAOJS-002 §27.6.3.8 an `AsyncIteratorClose` always awaits
    /// the result of a successful `return()` call through the same
    /// `AsyncSuspension` state machine an ordinary `Await` uses. The compiler
    /// writes the continuation state id into the chunk's state register
    /// immediately before the instruction; the close arm reads it here and
    /// stamps it into the parked frame for the dispatch chain on resume.
    fn close_await_next_state(&self) -> Result<u32, JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("AsyncIteratorClose without frame"))?;
        if frame.async_promise.is_none() {
            return Err(JsError::internal(
                "AsyncIteratorClose outside an async function",
            ));
        }
        let slot = frame
            .program
            .functions
            .get(frame.function as usize)
            .and_then(|chunk| chunk.generator_state_slot)
            .ok_or_else(|| JsError::internal("async state slot is missing"))?;
        let register = usize::try_from(slot)
            .map_err(|_| JsError::internal("generator state slot out of range"))?;
        let value = frame
            .registers
            .get(register)
            .ok_or_else(|| JsError::internal("generator state slot out of range"))?;
        match value {
            Value::Number(number)
                if number.is_finite()
                    && *number >= 0.0
                    && number.fract() == 0.0
                    && *number <= f64::from(u32::MAX) =>
            {
                Ok(*number as u32)
            }
            _ => Err(JsError::internal(
                "AsyncIteratorClose continuation state is not set",
            )),
        }
    }

    /// Executes instructions until the frame stack unwinds to `stop_depth`.
    /// `Ok(Some(value))` is the completion value of the frame that returned
    /// without a destination register (the program's entry frame, or a
    /// synchronously driven native call). Exceptions unwind only down to
    /// `stop_depth`; a throw that reaches that boundary is reported to the
    /// caller instead of unwinding the outer frames.
    /// @trace REQ-PURE-015
    fn run_to(&mut self, stop_depth: usize) -> Result<Option<Value>, JsError> {
        loop {
            self.steps += 1;
            if self.steps > self.max_steps {
                // The step budget is a hard liveness guard, not a catchable
                // program error: a handler that could catch it would resume
                // the loop with the budget still exceeded.
                return Err(JsError::range("execution step budget exceeded"));
            }
            // @trace REQ-PURE-015 AC11 a throw resume injects the exception
            // before any instruction of the resumed frame executes, so the
            // generator's own catch/finally pads (and only those) observe it.
            if let Some(payload) = self.pending_resume_throw.take() {
                let error = JsError::thrown(payload);
                if error.throwable() && self.dispatch_exception(&error, stop_depth)? {
                    continue;
                }
                return Err(error);
            }
            // @trace REQ-BAOJS-011 Tier-1 safe point: at chunk entry the JIT
            // driver counts the interpretation and, once the chunk is hot,
            // runs it natively (or performs the whole-chunk shape rejection).
            // A native completion replays the interpreter's `Return` handling
            // through `return_from_frame`; a deopt leaves `frame.pc` at the
            // recorded resume instruction, which the loop below then executes.
            #[cfg(feature = "jit")]
            match self.jit_safe_point()? {
                JitOutcome::NotAttempted | JitOutcome::ContinueInterpretation => {}
                JitOutcome::FrameReturned(outcome) => {
                    if let Some(value) = outcome {
                        if self.frames.len() != stop_depth {
                            return Err(JsError::internal(
                                "a destination-less frame returned outside the driven span",
                            ));
                        }
                        return Ok(Some(value));
                    }
                    // The frame returned into a caller's destination register
                    // (`return_dst`); `return_from_frame` already wrote it, so
                    // the loop continues with the caller.
                    continue;
                }
                JitOutcome::Threw(error) => {
                    // A pending JS exception stored by native code follows the
                    // exact interpreter `Err(error)` dispatch path.
                    if error.throwable() && self.dispatch_exception(&error, stop_depth)? {
                        if self.pending_await {
                            self.pending_await = false;
                            if self.frames.len() <= stop_depth {
                                return Ok(Some(Value::Undefined));
                            }
                        }
                        continue;
                    }
                    return Err(error);
                }
            }
            // A callee may come from another script of the same realm, so the
            // instruction stream always comes from the frame's own program.
            let (frame_program, function, pc) = {
                let frame = self
                    .frames
                    .last()
                    .ok_or_else(|| JsError::internal("run loop lost its frame"))?;
                (frame.program.clone(), frame.function, frame.pc)
            };
            let instruction = frame_program
                .functions
                .get(function as usize)
                .and_then(|chunk| chunk.instructions.get(pc))
                .cloned()
                .ok_or_else(|| JsError::internal("instruction pointer out of range"))?;
            self.frames
                .last_mut()
                .ok_or_else(|| JsError::internal("run loop lost its frame"))?
                .pc += 1;

            match self.execute_instruction(instruction) {
                Ok(None) => {
                    // @trace REQ-PURE-015 AC11 a Yield parks the generator
                    // frame into its record and signals through `pending_yield`
                    // instead of unwinding the stack; the frame stack is not
                    // required to sit at `stop_depth` for this outcome.
                    if let Some(yielded) = self.pending_yield.take() {
                        return Ok(Some(yielded));
                    }
                    if self.pending_await {
                        self.pending_await = false;
                        if self.frames.len() <= stop_depth {
                            return Ok(Some(Value::Undefined));
                        }
                    }
                }
                Ok(Some(value)) => {
                    if self.frames.len() != stop_depth {
                        return Err(JsError::internal(
                            "a destination-less frame returned outside the driven span",
                        ));
                    }
                    return Ok(Some(value));
                }
                Err(error) => {
                    // @trace REQ-PURE-015: catchable errors are routed through
                    // the runtime handler stack; engine-gap (`Unsupported`) and
                    // invariant (`InternalError`) errors bypass `catch`.
                    if error.throwable() && self.dispatch_exception(&error, stop_depth)? {
                        // @trace REQ-BAOJS-001 D2 an async boundary may have
                        // consumed the exception (the promise was rejected and
                        // the frame unwound); the driven span can now be empty.
                        if self.pending_await {
                            self.pending_await = false;
                            if self.frames.len() <= stop_depth {
                                return Ok(Some(Value::Undefined));
                            }
                        }
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }

    /// Executes one instruction. `Some(value)` means the entry frame returned.
    /// @trace REQ-PURE-015 exception dispatch lives in `run`/`dispatch_exception`.
    fn execute_instruction(&mut self, instruction: Instruction) -> Result<Option<Value>, JsError> {
        match instruction {
            Instruction::Const { dst, constant } => {
                let value = self.constant(constant)?;
                self.write(dst, value)?;
            }
            Instruction::LoadReg { dst, slot } => {
                let value = self.read(slot)?;
                self.write(dst, value)?;
            }
            Instruction::StoreReg { slot, src } => {
                let value = self.read(src)?;
                self.store_local(slot, value)?;
            }
            Instruction::InitReg { slot, src } => {
                let value = self.read(src)?;
                self.init_local(slot, value)?;
            }
            Instruction::ResetLexical { slots } => {
                self.reset_lexicals(&slots)?;
            }
            Instruction::Move { dst, src } => {
                let value = self.read(src)?;
                self.write(dst, value)?;
            }
            Instruction::Binary { dst, op, lhs, rhs } => {
                let left = self.read(lhs)?;
                let right = self.read(rhs)?;
                let value = self.binary(op, left, right)?;
                self.write(dst, value)?;
            }
            Instruction::Unary { dst, op, src } => {
                let value = self.read(src)?;
                let value = self.unary(op, value)?;
                self.write(dst, value)?;
            }
            Instruction::Jump { target } => self.jump_to(target)?,
            Instruction::JumpIfFalse { condition, target } => {
                if !self.read(condition)?.to_boolean() {
                    self.jump_to(target)?;
                }
            }
            Instruction::JumpIfTrue { condition, target } => {
                if self.read(condition)?.to_boolean() {
                    self.jump_to(target)?;
                }
            }
            Instruction::JumpIfNullish { condition, target } => {
                if self.read(condition)?.is_nullish() {
                    self.jump_to(target)?;
                }
            }
            Instruction::JumpIfUndefined { condition, target } => {
                if matches!(self.read(condition)?, Value::Undefined) {
                    self.jump_to(target)?;
                }
            }
            Instruction::Call {
                dst,
                function,
                args,
            } => {
                let callee = self.read(function)?;
                if let Value::Function(function_ref) = &callee {
                    if Rc::ptr_eq(function_ref, &self.internal_in) {
                        let values = self.read_arguments(&args)?;
                        let result = builtins::in_operator(self, None, &values)?;
                        self.write(dst, result)?;
                        return Ok(None);
                    }
                    if Rc::ptr_eq(function_ref, &self.internal_template) {
                        let values = self.read_arguments(&args)?;
                        let result = builtins::template_object(self, None, &values)?;
                        self.write(dst, result)?;
                        return Ok(None);
                    }
                }
                let values = self.read_arguments(&args)?;
                self.call_function(callee, None, values, dst)?;
            }
            Instruction::CallMethod {
                dst,
                function,
                this,
                args,
            } => {
                let callee = self.read(function)?;
                let receiver = self.read(this)?;
                let values = self.read_arguments(&args)?;
                self.call_function(callee, Some(receiver), values, dst)?;
            }
            Instruction::GetIterator { dst, source } => {
                // @trace REQ-BAOJS-002 §7.4.1/§7.4.2 CreateIterResultObject:
                // GetMethod(source, @@iterator) treats both `undefined` and
                // `null` as absent (§7.3.10 step 2), raising the specified
                // "not iterable" TypeError; any other non-callable method is
                // the "iterator method is not a function" TypeError. The
                // iterator method's result must be an Object; a primitive
                // result raises the specified TypeError instead of surfacing
                // an engine gap on the next protocol read.
                let source_value = self.read(source)?;
                let method = self.get_property_trap_aware(
                    &source_value,
                    &PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
                )?;
                if method.is_nullish() {
                    return Err(JsError::type_error(format!(
                        "{} is not iterable",
                        source_value.type_of()
                    )));
                }
                if !method.is_callable() {
                    return Err(JsError::type_error("iterator method is not a function"));
                }
                let result = self.call_sync(&method, source_value, Vec::new())?;
                if result.is_primitive() {
                    return Err(JsError::type_error(
                        "Result of the Symbol.iterator method is not an object",
                    ));
                }
                self.write(dst, result)?;
            }
            Instruction::IteratorNext { dst, iterator } => {
                // @trace REQ-BAOJS-002 §7.4.2: call iterator.next() and check
                // the result. Step 3: a result that is not an Object is the
                // specified TypeError — thrown from here so the runtime
                // handler stack (the loop's own close-and-rethrow pad and any
                // enclosing catch) dispatches it like every other catchable
                // error. The former lowering wrote the primitives through to
                // dst, where the following `done` read raised the engine-gap
                // `Unsupported` that deliberately bypasses `catch`. `next` is
                // read trap-aware; a `null` or non-callable `next` is the
                // specified TypeError.
                let iterator_value = self.read(iterator)?;
                let next =
                    self.get_property_trap_aware(&iterator_value, &PropertyKey::from_str("next"))?;
                if !next.is_callable() {
                    return Err(JsError::type_error("iterator.next is not a function"));
                }
                // The call must complete before the result's shape is
                // observable, so it runs on the synchronous nested loop (the
                // same to-completion invocation every other spec-called user
                // function uses).
                let result = self.call_sync(&next, iterator_value, Vec::new())?;
                if result.is_primitive() {
                    return Err(JsError::type_error("Iterator result is not an object"));
                }
                self.write(dst, result)?;
            }
            Instruction::IteratorClose {
                dst,
                iterator,
                throw_mode,
            } => {
                // @trace REQ-BAOJS-002 §7.4.6 IteratorClose: GetMethod is
                // trap-aware (nullish skips; non-callable TypeError),
                // `return()` runs to completion, and a non-throw close result
                // must be an Object. `throw_mode` marks the catch pad's original
                // throw completion: the original throw outranks close errors,
                // but non-throwable engine invariant errors never get
                // swallowed.
                let iterator_value = self.read(iterator)?;
                let result = match self.invoke_iterator_return(&iterator_value, throw_mode)? {
                    Some(result) => result,
                    None => {
                        self.write(dst, Value::Undefined)?;
                        return Ok(None);
                    }
                };
                if throw_mode {
                    self.write(dst, Value::Undefined)?;
                    return Ok(None);
                }
                if result.is_primitive() {
                    return Err(JsError::type_error("Iterator result is not an object"));
                }
                self.write(dst, result)?;
            }
            Instruction::GetAsyncIterator { dst, source } => {
                // @trace REQ-BAOJS-002 §7.4.3 GetAsyncIterator: GetMethod
                // (source, @@asyncIterator) treats `undefined` and `null` as
                // absent (§7.3.10 step 2); only a non-nullish non-callable
                // async method is the specified TypeError. When
                // `Symbol.asyncIterator` is absent (nullish), fall back to
                // `Symbol.iterator` (CreateAsyncFromSyncIterator), where a
                // nullish sync method is the "not async iterable" TypeError and
                // a non-nullish non-callable one is the specified TypeError.
                // Both methods' iterator results must be Objects.
                let source_value = self.read(source)?;
                let async_method = self.get_property_trap_aware(
                    &source_value,
                    &PropertyKey::Symbol(crate::value::JsSymbol::well_known_async_iterator()),
                )?;
                let method = if async_method.is_nullish() {
                    let sync_method = self.get_property_trap_aware(
                        &source_value,
                        &PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
                    )?;
                    if sync_method.is_nullish() {
                        return Err(JsError::type_error(format!(
                            "{} is not async iterable",
                            source_value.type_of()
                        )));
                    }
                    if !sync_method.is_callable() {
                        return Err(JsError::type_error("iterator method is not a function"));
                    }
                    sync_method
                } else if !async_method.is_callable() {
                    return Err(JsError::type_error(
                        "Symbol.asyncIterator method is not a function",
                    ));
                } else {
                    async_method
                };
                let result = self.call_sync(&method, source_value, Vec::new())?;
                if result.is_primitive() {
                    return Err(JsError::type_error(
                        "Result of the iterator method is not an object",
                    ));
                }
                self.write(dst, result)?;
            }
            Instruction::AsyncIteratorClose {
                dst,
                iterator,
                throw_mode,
            } => {
                // @trace REQ-BAOJS-002 §27.6.3.8 AsyncIteratorClose: GetMethod
                // (trap-aware), `return()` to completion, then await the actual
                // result through the AsyncSuspension state machine even for a
                // throw completion (the original throw still wins on resume). A
                // missing `return` method does not await; a fulfilled result in
                // a non-throw completion is checked for Object-ness during
                // close recovery in `resume_async_suspension`.
                let next_state = self.close_await_next_state()?;
                let iterator_value = self.read(iterator)?;
                let result = match self.invoke_iterator_return(&iterator_value, throw_mode)? {
                    Some(result) => result,
                    None => {
                        self.write(dst, Value::Undefined)?;
                        return Ok(None);
                    }
                };
                let frame = self
                    .frames
                    .pop()
                    .ok_or_else(|| JsError::internal("AsyncIteratorClose without frame"))?;
                let token = self.next_await_token;
                self.next_await_token += 1;
                let mut frame = frame;
                frame.generator_state = next_state;
                self.async_suspensions.push(Some(promise::AsyncSuspension {
                    token,
                    frame,
                    resume_dst: dst,
                    close_await: Some(CloseAwaitResume { dst, throw_mode }),
                }));
                self.await_promise(token, result)?;
                self.pending_await = true;
                return Ok(None);
            }
            Instruction::Construct { dst, callee, args } => {
                let constructor = self.read(callee)?;
                let values = self.read_arguments(&args)?;
                self.construct(constructor, values, dst)?;
            }
            Instruction::InstanceOf { dst, value, ctor } => {
                let value = self.read(value)?;
                let constructor = self.read(ctor)?;
                let result = self.instance_of(&value, &constructor)?;
                self.write(dst, Value::Boolean(result))?;
            }
            // @trace REQ-BAOJS-006 §13.5.1 the delete operator: a proxy
            // dispatches its `deleteProperty` trap; an ordinary object deletes
            // through its descriptor rules. A false result is the strict-mode
            // TypeError and the sloppy-mode `false` completion.
            Instruction::DeleteProp {
                dst,
                object,
                name,
                strict,
            } => {
                let target = self.read(object)?;
                let name = self.constant_string(name)?;
                let key = PropertyKey::from_string(&name);
                let deleted = self.delete_property_value(&target, &key)?;
                if !deleted && strict {
                    return Err(JsError::type_error(
                        "Cannot delete property of a non-configurable property",
                    ));
                }
                self.write(dst, Value::Boolean(deleted))?;
            }
            Instruction::DeleteElem {
                dst,
                object,
                key,
                strict,
            } => {
                let target = self.read(object)?;
                let key_value = self.read(key)?;
                let key = self.to_property_key(&key_value)?;
                let deleted = self.delete_property_value(&target, &key)?;
                if !deleted && strict {
                    return Err(JsError::type_error(
                        "Cannot delete property of a non-configurable property",
                    ));
                }
                self.write(dst, Value::Boolean(deleted))?;
            }
            // @trace REQ-BAOJS-005 §14.6.13 step 11: the class prototype.
            Instruction::ClassProto { dst, parent } => {
                let parent = self.read(parent)?;
                let prototype = match &parent {
                    Value::Null => None,
                    Value::Undefined => Some(self.object_prototype.clone()),
                    other => match other.get_property(&PropertyKey::from_str("prototype"))? {
                        Value::Object(prototype) => Some(prototype),
                        Value::Null => None,
                        _ => Some(self.object_prototype.clone()),
                    },
                };
                let object = JsObject::new_with_prototype(prototype);
                crate::gc::register_object(&object);
                self.write(dst, Value::Object(object))?;
            }
            // @trace REQ-BAOJS-005 §14.6.13 steps 9-15: the branded class
            // constructor function.
            Instruction::ClassConstructor {
                dst,
                function,
                proto,
                parent,
                derived,
            } => {
                self.maybe_collect_garbage();
                let prototype_value = self.read(proto)?;
                let parent = self.read(parent)?;
                let program = self
                    .frames
                    .last()
                    .map(|frame| frame.program.clone())
                    .ok_or_else(|| JsError::internal("ClassConstructor without frame"))?;
                let sources = program
                    .functions
                    .get(function as usize)
                    .ok_or_else(|| JsError::internal("function index out of range"))?
                    .upvalues
                    .clone();
                let upvalues = self.collect_upvalues(&sources)?;
                let value = Value::Function(JsFunction::class_function(
                    program,
                    function,
                    None,
                    upvalues,
                    if derived {
                        crate::value::ConstructorKind::Derived
                    } else {
                        crate::value::ConstructorKind::Base
                    },
                    None,
                ));
                if let Value::Function(created) = &value {
                    created.set_realm(Some(self.globals.clone()));
                    // §14.6.13 step 6.o: the constructor's [[Prototype]] is the
                    // parent constructor (a function-valued prototype edge in
                    // the shared representation); a base class links to
                    // %Function.prototype%.
                    let class_parent = match &parent {
                        Value::Function(_) => PrototypeValue::from_value(&parent),
                        Value::Null => None,
                        _ => PrototypeValue::from_value(&Value::Object(
                            self.function_prototype.clone(),
                        )),
                    };
                    created.set_proto_value(class_parent);
                    // §14.6.13 step 15: `prototype.constructor` is the class.
                    if let Value::Object(prototype) = &prototype_value {
                        crate::object::define_with_attributes(
                            prototype,
                            "constructor",
                            Value::Function(created.clone()),
                            PropertyAttributes::builtin(),
                        );
                    }
                    // MakeConstructor: `prototype` is non-writable and
                    // non-enumerable (§9.2.5 step 4).
                    created.define_property_with_attributes(
                        "prototype",
                        prototype_value,
                        PropertyAttributes {
                            writable: false,
                            enumerable: false,
                            configurable: false,
                        },
                    );
                }
                self.write(dst, value)?;
            }
            // @trace REQ-BAOJS-005 §14.3.7 DefineMethod: a method carries its
            // [[HomeObject]] and has no `prototype` property.
            Instruction::MakeMethod {
                dst,
                function,
                home,
            } => {
                self.maybe_collect_garbage();
                let home_object = self.read(home)?;
                let program = self
                    .frames
                    .last()
                    .map(|frame| frame.program.clone())
                    .ok_or_else(|| JsError::internal("MakeMethod without frame"))?;
                let sources = program
                    .functions
                    .get(function as usize)
                    .ok_or_else(|| JsError::internal("function index out of range"))?
                    .upvalues
                    .clone();
                let upvalues = self.collect_upvalues(&sources)?;
                crate::gc::note_value(&home_object);
                let value = Value::Function(JsFunction::method_function(
                    program,
                    function,
                    None,
                    upvalues,
                    home_object,
                ));
                if let Value::Function(created) = &value {
                    created.set_realm(Some(self.globals.clone()));
                    created.set_object_proto(Some(self.function_prototype.clone()));
                }
                self.write(dst, value)?;
            }
            // @trace REQ-BAOJS-005 §12.3.7.1 SuperCall.
            Instruction::SuperCall { dst, args } => {
                let arguments = self.read_arguments(&args)?;
                let result = self.super_call(arguments)?;
                self.write(dst, result)?;
            }
            // @trace REQ-BAOJS-005 the implicit derived constructor forwards
            // its rest array to super().
            Instruction::SuperCallRest { dst, rest } => {
                let rest_value = self.read(rest)?;
                let mut arguments = Vec::new();
                if let Some(object) = rest_value.as_object() {
                    let length = object
                        .borrow()
                        .get(&PropertyKey::from_str("length"))
                        .and_then(|value| value.as_f64())
                        .unwrap_or(0.0);
                    for index in 0..(length.max(0.0) as u32) {
                        arguments.push(
                            Value::Object(object.clone())
                                .get_property(&PropertyKey::Index(index))?,
                        );
                    }
                }
                let result = self.super_call(arguments)?;
                self.write(dst, result)?;
            }
            // @trace REQ-BAOJS-005 §12.3.7.3 SuperProperty (named).
            Instruction::SuperProp { dst, name } => {
                let name = self.constant_string(name)?;
                let value = self.super_property(&PropertyKey::from_string(&name))?;
                self.write(dst, value)?;
            }
            Instruction::SuperElem { dst, key } => {
                let key_value = self.read(key)?;
                let key = self.to_property_key(&key_value)?;
                let value = self.super_property(&key)?;
                self.write(dst, value)?;
            }
            // @trace REQ-BAOJS-005 §13.3.1 new.target.
            Instruction::LoadNewTarget { dst } => {
                let value = self
                    .frames
                    .last()
                    .and_then(|frame| frame.new_target.clone())
                    .unwrap_or(Value::Undefined);
                self.write(dst, value)?;
            }
            Instruction::LoadThis { dst } => {
                // @trace REQ-BAOJS-005 §8.1.1.3.4 GetThisBinding: a derived
                // constructor's `this` is in the TDZ until `super()` returns.
                // @trace REQ-BAOJS-038 the value comes from the shared cell so
                // a lexically-capturing arrow observes the creator's binding.
                let value = {
                    let frame = self
                        .frames
                        .last()
                        .ok_or_else(|| JsError::internal("the current frame has no this value"))?;
                    let cell = frame.this_cell.borrow();
                    if !cell.initialized {
                        return Err(JsError::reference(
                            "must call super constructor in derived class before accessing 'this'",
                        ));
                    }
                    cell.value.clone()
                };
                self.write(dst, value)?;
            }
            Instruction::Await {
                dst,
                value,
                next_state,
            } => {
                // §27.6.3 Await: park the async frame into its suspension
                // record, register a resume reaction on the awaited promise,
                // and leave the caller to continue (the promise was already
                // delivered to the call site when the async function was
                // invoked).
                let awaited = self.read(value)?;
                let frame = self
                    .frames
                    .pop()
                    .ok_or_else(|| JsError::internal("Await without frame"))?;
                let async_frame = frame
                    .async_promise
                    .clone()
                    .ok_or_else(|| JsError::internal("Await outside an async function"))?;
                let token = self.next_await_token;
                self.next_await_token += 1;
                let mut frame = frame;
                frame.generator_state = next_state;
                self.async_suspensions.push(Some(promise::AsyncSuspension {
                    token,
                    frame,
                    resume_dst: dst,
                    close_await: None,
                }));
                // `Vm::await_promise` resolves the operand and registers the
                // resume reaction (or queues it when the promise has already
                // settled).
                self.await_promise(token, awaited)?;
                self.pending_await = true;
                let _ = async_frame;
            }
            Instruction::Return { src } => {
                let value = self.read(src)?;
                return self.initiate_return(value);
            }
            Instruction::ReturnUndefined => {
                return self.initiate_return(Value::Undefined);
            }
            Instruction::Throw { src } => {
                let value = self.read(src)?;
                return Err(JsError::thrown(value));
            }
            Instruction::TryPush { handler } => {
                let entry = {
                    let frame = self
                        .frames
                        .last()
                        .ok_or_else(|| JsError::internal("TryPush without frame"))?;
                    let chunk = frame
                        .program
                        .functions
                        .get(frame.function as usize)
                        .ok_or_else(|| JsError::internal("function index out of range"))?;
                    chunk
                        .handlers
                        .get(handler as usize)
                        .cloned()
                        .ok_or_else(|| JsError::internal("handler index out of range"))?
                };
                let catch_pc = entry
                    .catch
                    .map(|target| usize::try_from(target))
                    .transpose()
                    .map_err(|_| JsError::internal("handler target out of range"))?;
                let finally_pc = entry
                    .finally
                    .map(|target| usize::try_from(target))
                    .transpose()
                    .map_err(|_| JsError::internal("handler target out of range"))?;
                self.frames
                    .last_mut()
                    .ok_or_else(|| JsError::internal("TryPush without frame"))?
                    .handlers
                    .push(ActiveHandler {
                        catch_pc,
                        finally_pc,
                        state: entry.state,
                        payload: entry.payload,
                        retval: entry.retval,
                    });
            }
            Instruction::TryPop => {
                let frame = self
                    .frames
                    .last_mut()
                    .ok_or_else(|| JsError::internal("TryPop without frame"))?;
                frame
                    .handlers
                    .pop()
                    .ok_or_else(|| JsError::internal("TryPop without an active handler"))?;
            }
            Instruction::Pop { src } => {
                self.write(src, Value::Undefined)?;
            }
            Instruction::MakeFunction { dst, function } => {
                let value = self.make_function_value(function)?;
                self.write(dst, value)?;
            }
            Instruction::GetGlobal { dst, name } => {
                let name = self.constant_string(name)?;
                // @trace REQ-PURE-015 internal callee markers (§13.10.1 `in`
                // and §13.2.8.4 GetTemplateObject): these names are never
                // installed on the realm's global object and no user identifier
                // can spell them, so the `Call` arm's marker check is the only
                // way the VM reaches them.
                if let Some(internal) = self.internal_callee(&name) {
                    self.write(dst, internal)?;
                } else {
                    let key = PropertyKey::from_string(&name);
                    let value = self
                        .globals
                        .borrow()
                        .get(&key)
                        .ok_or_else(|| JsError::reference(format!("{name} is not defined")))?;
                    self.write(dst, value)?;
                }
            }
            Instruction::GetGlobalOrUndefined { dst, name } => {
                let name = self.constant_string(name)?;
                let key = PropertyKey::from_string(&name);
                let value = self.globals.borrow().get(&key).unwrap_or(Value::Undefined);
                self.write(dst, value)?;
            }
            Instruction::TypeOfGlobal { dst, name } => {
                let name = self.constant_string(name)?;
                let key = PropertyKey::from_string(&name);
                let value = self.globals.borrow().get(&key).unwrap_or(Value::Undefined);
                let text = JsString::from_str(value.type_of());
                self.write(dst, Value::String(text))?;
            }
            Instruction::SetGlobal { name, src } => {
                let name = self.constant_string(name)?;
                let key = PropertyKey::from_string(&name);
                let strict = self
                    .frames
                    .last()
                    .ok_or_else(|| JsError::internal("global assignment without frame"))?
                    .strict;
                if strict && !self.globals.borrow().has(&key) {
                    return Err(JsError::reference(format!("{name} is not defined")));
                }
                let value = self.read(src)?;
                // @trace REQ-PURE-015 GC v1 write barrier on global writes.
                crate::gc::note_value(&value);
                self.globals.borrow_mut().set(key, value)?;
            }
            Instruction::InitGlobal { name, src } => {
                let name = self.constant_string(name)?;
                let key = PropertyKey::from_string(&name);
                if !self.globals.borrow().has(&key) {
                    let value = self.read(src)?;
                    // @trace REQ-PURE-015 GC v1 write barrier on global writes.
                    crate::gc::note_value(&value);
                    self.globals.borrow_mut().set(key, value)?;
                }
            }
            Instruction::LoadSelf { dst } => {
                let value = self
                    .frames
                    .last()
                    .and_then(|frame| frame.self_value.clone())
                    .ok_or_else(|| JsError::internal("LoadSelf outside a function"))?;
                self.write(dst, value)?;
            }
            Instruction::NewObject { dst } => {
                // @trace REQ-PURE-015 object literals link to Object.prototype.
                self.maybe_collect_garbage();
                let prototype = self.object_prototype.clone();
                let object = JsObject::new_with_prototype(Some(prototype));
                crate::gc::register_object(&object);
                self.write(dst, Value::Object(object))?;
            }
            Instruction::NewArray { dst, length } => {
                self.maybe_collect_garbage();
                let object = JsObject::try_new_array(length)?;
                JsObject::assign_prototype(
                    &object,
                    Some(PrototypeValue::Object(self.array_prototype.clone())),
                );
                crate::gc::register_object(&object);
                self.write(dst, Value::Object(object))?;
            }
            Instruction::GetProp { dst, object, name } => {
                let value = self.read(object)?;
                let name = self.constant_string(name)?;
                // @trace REQ-BAOJS-006 §9.5.8 the VM `Get` path dispatches a
                // proxy `get` trap (the trap needs this VM).
                let value =
                    self.get_property_trap_aware(&value, &PropertyKey::from_string(&name))?;
                self.write(dst, value)?;
            }
            Instruction::SetProp { object, name, src } => {
                let target = self.read(object)?;
                let name = self.constant_string(name)?;
                let value = self.read(src)?;
                self.set_property_checked(target, PropertyKey::from_string(&name), value)?;
            }
            Instruction::DefineGlobal { name, src } => {
                let name = self.constant_string(name)?;
                let value = self.read(src)?;
                // @trace REQ-PURE-015 GC v1 write barrier on global writes.
                crate::gc::note_value(&value);
                self.globals
                    .borrow_mut()
                    .set(PropertyKey::from_string(&name), value)?;
            }
            Instruction::GetElem { dst, object, key } => {
                let target = self.read(object)?;
                let key_value = self.read(key)?;
                let key = self.to_property_key(&key_value)?;
                // @trace REQ-BAOJS-006 §9.5.8 computed `Get`.
                let value = self.get_property_trap_aware(&target, &key)?;
                self.write(dst, value)?;
            }
            Instruction::SetElem { object, key, src } => {
                let target = self.read(object)?;
                let key_value = self.read(key)?;
                let key = self.to_property_key(&key_value)?;
                let value = self.read(src)?;
                self.set_property_checked(target, key, value)?;
            }
            // @trace REQ-BAOJS-038 §7.3.6/§7.3.7 CreateDataPropertyOrThrow: an
            // object/array literal element (or an engine staging array slot)
            // is an own ordinary data property installed through
            // [[DefineOwnProperty]], never [[Set]]; an inherited setter on
            // Object.prototype/Array.prototype does not run.
            Instruction::DefineProp { object, name, src } => {
                let target = self.read(object)?;
                let name = self.constant_string(name)?;
                let value = self.read(src)?;
                self.define_data_property_checked(
                    &target,
                    &PropertyKey::from_string(&name),
                    value,
                )?;
            }
            Instruction::DefineElem { object, key, src } => {
                let target = self.read(object)?;
                let key_value = self.read(key)?;
                let key = self.to_property_key(&key_value)?;
                let value = self.read(src)?;
                self.define_data_property_checked(&target, &key, value)?;
            }
            // @trace REQ-PURE-015 §7.1.19 ToPropertyKey evaluated once, at the
            // point the specification performs it. GetElem/SetElem convert
            // again, but on a primitive key that is idempotent and has no
            // observable side effects.
            Instruction::ToPropertyKey { dst, src } => {
                let value = self.read(src)?;
                let key = self.to_property_key(&value)?;
                let key_value = match key {
                    PropertyKey::Index(index) => {
                        Value::String(JsString::from_str(&index.to_string()))
                    }
                    PropertyKey::Name(name) => Value::String(name),
                    PropertyKey::Symbol(symbol) => Value::Symbol(symbol),
                };
                self.write(dst, key_value)?;
            }
            // @trace REQ-PURE-015 per-iteration fresh cells.
            Instruction::FreshCell { slots } => {
                let frame = self
                    .frames
                    .last_mut()
                    .ok_or_else(|| JsError::internal("FreshCell without frame"))?;
                for register in &slots {
                    let slot = usize::try_from(*register)
                        .map_err(|_| JsError::internal("register out of range"))?;
                    let cell = frame
                        .cells
                        .get_mut(slot)
                        .and_then(|entry| entry.as_mut())
                        .ok_or_else(|| {
                            JsError::internal("FreshCell target is not a captured cell")
                        })?;
                    let snapshot = { cell.borrow().clone() };
                    let fresh: BindingCellRef = Rc::new(RefCell::new(snapshot));
                    // @trace REQ-PURE-015 GC v1: the per-iteration cell is a
                    // tracked node.
                    crate::gc::register_cell(&fresh);
                    *cell = fresh;
                }
            }
            Instruction::GetUpvalue { dst, index } => {
                let value = self.read_upvalue(index)?;
                self.write(dst, value)?;
            }
            Instruction::SetUpvalue { index, src } => {
                let value = self.read(src)?;
                self.write_upvalue(index, value)?;
            }
            // @trace REQ-PURE-015 P2 semantics slice.
            Instruction::OwnKeys { dst, source } => {
                let value = self.read(source)?;
                // @trace REQ-BAOJS-006 §13.7.5.9/§9.5.11 a proxy source
                // enumerates through its `ownKeys` trap (string keys only, as
                // `for-in` never yields symbols).
                let keys: Vec<Value> = if let Some(object) = value.as_object()
                    && crate::object::proxy_slots(&object).is_some()
                {
                    let result = crate::builtins::proxy_own_keys(self, Some(&value), &[])?;
                    let mut keys = Vec::new();
                    if let Some(array) = result.as_object() {
                        let length = array
                            .borrow()
                            .get(&PropertyKey::from_str("length"))
                            .and_then(|value| value.as_f64())
                            .unwrap_or(0.0);
                        for index in 0..(length.max(0.0) as u32) {
                            let key = Value::Object(array.clone())
                                .get_property(&PropertyKey::Index(index))?;
                            // §13.7.5.9: `for-in` yields string keys only.
                            if matches!(key, Value::String(_)) {
                                keys.push(key);
                            }
                        }
                    }
                    keys
                } else {
                    own_enumerable_keys(&value)?
                        .into_iter()
                        .map(Value::String)
                        .collect()
                };
                let object = array_from_values(keys, &self.array_prototype)?;
                self.write(dst, Value::Object(object))?;
            }
            Instruction::IterValues { dst, source } => {
                let value = self.read(source)?;
                let values = iteration_values(self, &value)?;
                let object = array_from_values(values, &self.array_prototype)?;
                self.write(dst, Value::Object(object))?;
            }
            Instruction::LoadArg { dst, index } => {
                let value = self
                    .frames
                    .last()
                    .and_then(|frame| frame.arguments.get(index as usize))
                    .cloned()
                    .unwrap_or(Value::Undefined);
                self.write(dst, value)?;
            }
            Instruction::ArgCount { dst } => {
                let count = self
                    .frames
                    .last()
                    .map(|frame| frame.arguments.len())
                    .ok_or_else(|| JsError::internal("ArgCount without frame"))?;
                self.write(dst, Value::Number(count as f64))?;
            }
            Instruction::RestArgs { dst, start } => {
                let arguments = self
                    .frames
                    .last()
                    .map(|frame| frame.arguments.clone())
                    .ok_or_else(|| JsError::internal("RestArgs without frame"))?;
                let start = start as usize;
                let rest = arguments.get(start..).unwrap_or(&[]).to_vec();
                let object = array_from_values(rest, &self.array_prototype)?;
                self.write(dst, Value::Object(object))?;
            }
            Instruction::DestructureElem { dst, source, index } => {
                let value = self.read(source)?;
                let value = destructure_element(self, &value, index as usize)?;
                self.write(dst, value)?;
            }
            Instruction::ArrayRest { dst, source, start } => {
                let value = self.read(source)?;
                let rest = array_rest_values(self, &value, start as usize)?;
                let object = array_from_values(rest, &self.array_prototype)?;
                self.write(dst, Value::Object(object))?;
            }
            Instruction::ObjectRest {
                dst,
                source,
                excluded,
            } => {
                let source_value = self.read(source)?;
                let excluded_value = self.read(excluded)?;
                let mut excluded_keys = Vec::new();
                collect_excluded_keys(&excluded_value, &mut excluded_keys)?;
                let rest = object_rest(&source_value, &excluded_keys, &self.object_prototype)?;
                self.write(dst, Value::Object(rest))?;
            }
            Instruction::SetSelf { src } => {
                let _ = self.read(src)?;
                let strict = self
                    .frames
                    .last()
                    .ok_or_else(|| JsError::internal("SetSelf without frame"))?
                    .strict;
                if strict {
                    return Err(JsError::type_error(
                        "assignment to an immutable function-name binding",
                    ));
                }
            }
            // @trace REQ-PURE-015 AC11 generator suspension. The frame is
            // parked into its generator record (not popped), the state
            // register already holds next_state, and the yielded value is
            // routed to run_to through pending_yield. The Yield destination
            // register is remembered so the next next(value) resumes by
            // writing the sent value there.
            Instruction::Yield {
                dst,
                value,
                next_state,
            } => {
                let yielded = self.read(value)?;
                let record_slot = self
                    .frames
                    .last()
                    .ok_or_else(|| JsError::internal("Yield without frame"))?
                    .generator_record
                    .ok_or_else(|| JsError::internal("Yield outside a generator frame"))?;
                let mut frame = self
                    .frames
                    .pop()
                    .ok_or_else(|| JsError::internal("Yield without frame"))?;
                frame.generator_state = next_state;
                let record = self
                    .generators
                    .get_mut(record_slot)
                    .and_then(Option::as_mut)
                    .ok_or_else(|| JsError::internal("generator record vanished"))?;
                record.resume_dst = Some(dst);
                record.frame = Some(frame);
                record.running = false;
                self.pending_yield = Some(yielded);
            }
            // @trace REQ-PURE-015 AC11 builds the generator FUNCTION object of
            // a function* chunk. It is the MakeFunction counterpart: the
            // function value carries a fresh prototype object whose
            // [[Prototype]] is %GeneratorPrototype%, so every generator object
            // created by calling it inherits next/return/throw. The generator
            // object itself is produced by the call paths, not here.
            Instruction::GeneratorCreate { dst, function } => {
                self.maybe_collect_garbage();
                let program = self
                    .frames
                    .last()
                    .map(|frame| frame.program.clone())
                    .ok_or_else(|| JsError::internal("GeneratorCreate without frame"))?;
                // @trace REQ-BAOJS-038 arrow functions have no `prototype`
                // property and no [[Construct]] (§9.2.3 / OrdinaryIsConstructor).
                // The generator-create path never builds an arrow (arrows are
                // `MakeFunction` chunks), so a chunk with `is_arrow` here is a
                // compiler invariant violation and must not silently produce a
                // generator function.
                let is_arrow = program
                    .functions
                    .get(function as usize)
                    .is_some_and(|chunk| chunk.is_arrow);
                if is_arrow {
                    return Err(JsError::internal(
                        "GeneratorCreate reached by an arrow chunk",
                    ));
                }
                let sources = program
                    .functions
                    .get(function as usize)
                    .ok_or_else(|| JsError::internal("function index out of range"))?
                    .upvalues
                    .clone();
                let upvalues = self.collect_upvalues(&sources)?;
                let value = Value::Function(JsFunction::user(program, function, None, upvalues));
                if let Value::Function(created) = &value {
                    created.set_realm(Some(self.globals.clone()));
                    created.set_object_proto(Some(self.function_prototype.clone()));
                    let instance_prototype =
                        JsObject::new_with_prototype(Some(self.generator_prototype.clone()));
                    crate::gc::register_object(&instance_prototype);
                    define_with_attributes(
                        &instance_prototype,
                        "constructor",
                        Value::Function(created.clone()),
                        PropertyAttributes::builtin(),
                    );
                    created.define_property_with_attributes(
                        "prototype",
                        Value::Object(instance_prototype),
                        PropertyAttributes {
                            writable: true,
                            enumerable: false,
                            configurable: false,
                        },
                    );
                }
                self.write(dst, value)?;
            }
            // @trace REQ-BAOJS-038 appends one spread iterable to an array.
            // §13.3.6.1 ArgumentListEvaluation / §13.2.5.2 ArrayAccumulation:
            // `GetIterator(iterable)` builds the iterator record (§7.4.1:
            // GetMethod(@@iterator), Call, Object check, then
            // `nextMethod = Get(iterator, "next")` fetched once and required
            // callable), then repeatedly `IteratorStep` (Call(nextMethod,
            // iterator, « ») — the record caches `next`, verified against
            // Node.js v26.13.1) and `IteratorValue` (Get(result, "value")).
            // Each produced value is written at the array's current length.
            // No IteratorClose runs on abrupt completion in this position
            // (the spread operand's evaluation has no such step; verified
            // against Node.js v26.13.1 and the test262 spread-err corpus).
            // The primitive-result checks are the specified TypeErrors.
            Instruction::AppendIterable {
                dst,
                array,
                iterable,
            } => {
                let iterable_value = self.read(iterable)?;
                let array_value = self.read(array)?;
                let array_object = array_value
                    .as_object()
                    .ok_or_else(|| JsError::internal("AppendIterable target is not an array"))?;
                let iterator_key =
                    PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator());
                let method = self.get_property_trap_aware(&iterable_value, &iterator_key)?;
                if method.is_nullish() {
                    return Err(JsError::type_error(format!(
                        "{} is not iterable",
                        iterable_value.type_of()
                    )));
                }
                if !method.is_callable() {
                    return Err(JsError::type_error("iterator method is not a function"));
                }
                let iterator = self.call_sync(&method, iterable_value.clone(), Vec::new())?;
                if iterator.is_primitive() {
                    return Err(JsError::type_error(
                        "Result of the Symbol.iterator method is not an object",
                    ));
                }
                // §7.4.1 step 4: IteratorRecord.[[NextMethod]] = Get(iterator,
                // "next"); a non-callable next fails here (one Get, cached for
                // the whole iteration).
                let next_key = PropertyKey::from_str("next");
                let done_key = PropertyKey::from_str("done");
                let value_key = PropertyKey::from_str("value");
                let next_method = self.get_property_trap_aware(&iterator, &next_key)?;
                if !next_method.is_callable() {
                    return Err(JsError::type_error("iterator.next is not a function"));
                }
                let mut cursor = {
                    let borrowed = array_object.borrow();
                    match &borrowed.kind {
                        ObjectKind::Array(elements) => elements.len(),
                        _ => {
                            return Err(JsError::internal("AppendIterable target is not an array"));
                        }
                    }
                };
                loop {
                    let result = self.call_sync(&next_method, iterator.clone(), Vec::new())?;
                    if result.is_primitive() {
                        return Err(JsError::type_error("Iterator result is not an object"));
                    }
                    let done = self
                        .get_property_trap_aware(&result, &done_key)?
                        .to_boolean();
                    if done {
                        break;
                    }
                    let value = self.get_property_trap_aware(&result, &value_key)?;
                    let index = u32::try_from(cursor)
                        .map_err(|_| JsError::range("array index overflow"))?;
                    crate::gc::note_edge(&array_value, &value);
                    array_object
                        .borrow_mut()
                        .set(PropertyKey::Index(index), value)?;
                    cursor += 1;
                }
                self.write(dst, Value::Number(cursor as f64))?;
            }
            // @trace REQ-BAOJS-038 `f(...a, ...b)`: the compiler evaluates the
            // callee, then builds the runtime argument array via
            // `AppendIterable`, then this instruction calls with that array's
            // elements in index order (holes included as `undefined` through
            // the ordinary index read).
            Instruction::CallSpread {
                dst,
                function,
                args,
            } => {
                let callee = self.read(function)?;
                let args_array = self.read(args)?;
                let values = read_spread_array(&args_array)?;
                self.call_function(callee, None, values, dst)?;
            }
            // @trace REQ-BAOJS-038 method-call spread `obj.m(...a)`.
            Instruction::CallMethodSpread {
                dst,
                function,
                this,
                args,
            } => {
                let callee = self.read(function)?;
                let receiver = self.read(this)?;
                let args_array = self.read(args)?;
                let values = read_spread_array(&args_array)?;
                self.call_function(callee, Some(receiver), values, dst)?;
            }
            // @trace REQ-BAOJS-038 `new C(...a)`: the compiled argument array
            // supplies the argument list for [[Construct]].
            Instruction::ConstructSpread { dst, callee, args } => {
                let constructor = self.read(callee)?;
                let args_array = self.read(args)?;
                let values = read_spread_array(&args_array)?;
                self.construct(constructor, values, dst)?;
            }
            // @trace REQ-BAOJS-038 ES2018 object spread (§13.2.5.6
            // CopyDataProperties): copies every own enumerable property
            // (string and Symbol keys) of the source onto the object literal
            // under construction, in source property order. `null` and
            // `undefined` sources are no-ops (§13.2.5.5 ObjectAssignmentInitializer).
            Instruction::CopyDataProperties { dst, source } => {
                let source_value = self.read(source)?;
                let target = self.read(dst)?;
                if !source_value.is_nullish() {
                    copy_data_properties(self, &target, &source_value)?;
                }
            }
        }
        Ok(None)
    }

    /// @trace REQ-PURE-015 reads a captured cell of the current frame.
    fn read_upvalue(&self, index: u32) -> Result<Value, JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("upvalue read without frame"))?;
        let cell = frame
            .upvalues
            .get(index as usize)
            .ok_or_else(|| JsError::internal("upvalue index out of range"))?;
        let borrowed = cell.borrow();
        if !borrowed.initialized {
            return Err(JsError::reference("binding accessed before initialization"));
        }
        Ok(borrowed.value.clone())
    }

    /// @trace REQ-PURE-015 writes a captured cell of the current frame.
    fn write_upvalue(&mut self, index: u32, value: Value) -> Result<(), JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("upvalue write without frame"))?;
        let cell = frame
            .upvalues
            .get(index as usize)
            .ok_or_else(|| JsError::internal("upvalue index out of range"))?;
        let borrowed = cell.borrow();
        if !borrowed.initialized {
            return Err(JsError::reference("binding accessed before initialization"));
        }
        if !borrowed.mutable {
            // @trace REQ-PURE-015 lenient immutable bindings (function-name
            // bindings, CreateImmutableBinding S=false) ignore sloppy writes and
            // throw only in strict code; `const` cells stay strict.
            let strict = self.frames.last().map(|frame| frame.strict).unwrap_or(true);
            if borrowed.lenient_immutable && !strict {
                return Ok(());
            }
            return Err(JsError::type_error("assignment to constant variable"));
        }
        drop(borrowed);
        // @trace REQ-PURE-015 GC v1 write barrier on upvalue mutation.
        crate::gc::note_cell_edge(cell, &value);
        cell.borrow_mut().value = value;
        Ok(())
    }

    /// @trace REQ-PURE-015 resolves a chunk's upvalue sources against the
    /// creating frame and returns the cell handles the closure will share.
    fn collect_upvalues(&self, sources: &[UpvalueSource]) -> Result<Vec<BindingCellRef>, JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("MakeFunction without frame"))?;
        let mut cells = Vec::with_capacity(sources.len());
        for source in sources {
            match source {
                UpvalueSource::Local(slot) => {
                    let slot = usize::try_from(*slot)
                        .map_err(|_| JsError::internal("register out of range"))?;
                    let cell = frame
                        .cells
                        .get(slot)
                        .and_then(|entry| entry.as_ref())
                        .ok_or_else(|| {
                            JsError::internal("upvalue source local is not a captured cell")
                        })?;
                    cells.push(cell.clone());
                }
                UpvalueSource::Upvalue(index) => {
                    let cell = frame
                        .upvalues
                        .get(*index as usize)
                        .ok_or_else(|| JsError::internal("upvalue index out of range"))?;
                    cells.push(cell.clone());
                }
                UpvalueSource::SelfValue => {
                    let cell = frame
                        .self_cell
                        .as_ref()
                        .ok_or_else(|| JsError::internal("upvalue source self cell is absent"))?;
                    cells.push(cell.clone());
                }
                // @trace REQ-BAOJS-038 an arrow function captures the creating
                // frame's `this` cell verbatim (shared binding: a later
                // super() binding stays visible) and a snapshot cell for the
                // creating frame's `new.target` (fixed for the frame's life).
                UpvalueSource::This => {
                    cells.push(frame.this_cell.clone());
                }
                UpvalueSource::NewTarget => {
                    let cell: BindingCellRef = Rc::new(RefCell::new(BindingCell {
                        value: frame.new_target.clone().unwrap_or(Value::Undefined),
                        initialized: true,
                        mutable: false,
                        lenient_immutable: true,
                    }));
                    crate::gc::register_cell(&cell);
                    cells.push(cell);
                }
            }
        }
        Ok(cells)
    }

    fn read_arguments(&mut self, args: &[Register]) -> Result<Vec<Value>, JsError> {
        let mut values = Vec::with_capacity(args.len());
        for register in args {
            values.push(self.read(*register)?);
        }
        Ok(values)
    }

    /// Routes a catchable error to the innermost active handler of the current
    /// frame. Handlers are consumed one per dispatch; when the frame has none
    /// left the frame is unwound and the error propagates to the caller.
    /// Returns `false` when no frame remains above `floor` (the error is
    /// uncaught within the driven frame span).
    /// @trace REQ-PURE-015
    fn dispatch_exception(&mut self, error: &JsError, floor: usize) -> Result<bool, JsError> {
        loop {
            if self.frames.len() <= floor {
                return Ok(false);
            }
            let popped = {
                let frame = self
                    .frames
                    .last_mut()
                    .ok_or_else(|| JsError::internal("exception dispatch lost its frame"))?;
                frame.handlers.pop()
            };
            let Some(handler) = popped else {
                // @trace REQ-BAOJS-001 D2 an async frame that unwinds without
                // catching rejects its promise (§27.6.3 step 4 / AsyncBlockStart
                // step 5): the throw does not escape to the dynamic caller.
                if let Some(async_frame) = self.frames.last().and_then(|f| f.async_promise.clone())
                {
                    let payload = self.exception_payload(error)?;
                    self.frames.pop();
                    self.reject_promise(async_frame.record, payload)?;
                    // The rejection was delivered through the promise; the
                    // frame unwinds quietly. A parent async frame in the stack
                    // will observe the rejection through its own await.
                    continue;
                }
                self.frames.pop();
                continue;
            };
            let target = match handler.catch_pc {
                Some(target) => target,
                None => match handler.finally_pc {
                    Some(target) => target,
                    None => {
                        return Err(JsError::internal("active handler has no landing pad"));
                    }
                },
            };
            let payload = self.exception_payload(error)?;
            let frame = self
                .frames
                .last_mut()
                .ok_or_else(|| JsError::internal("exception dispatch lost its frame"))?;
            let state_slot = usize::try_from(handler.state)
                .map_err(|_| JsError::internal("handler register out of range"))?;
            let payload_slot = usize::try_from(handler.payload)
                .map_err(|_| JsError::internal("handler register out of range"))?;
            if state_slot >= frame.registers.len() || payload_slot >= frame.registers.len() {
                return Err(JsError::internal("handler register out of range"));
            }
            if frame.pc >= usize::MAX / 2 {
                return Err(JsError::internal("instruction pointer overflow"));
            }
            frame.pc = target;
            frame.registers[state_slot] = Value::Number(completion::THROW);
            frame.registers[payload_slot] = payload;
            return Ok(true);
        }
    }

    /// The value a `catch`/`finally` pad observes for an engine error: an
    /// Error-family object built from the realm's constructor prototype.
    /// Engine-created `Test262Error`s have no installed constructor in an
    /// ordinary realm; they degrade to an `Object.prototype`-backed object
    /// that still carries the `name`/`message` data properties, because a
    /// `catch` binding must always receive a value. @trace REQ-PURE-015
    fn exception_payload(&self, error: &JsError) -> Result<Value, JsError> {
        if let Some(payload) = &error.payload {
            return Ok(payload.clone());
        }
        let name = error.kind.name();
        let prototype = match builtins::resolve_prototype(&self.globals, name) {
            Ok(prototype) => prototype,
            Err(_) => self.object_prototype.clone(),
        };
        let object = JsObject::new_with_prototype(Some(prototype));
        // @trace REQ-PURE-015 GC v1: the materialised catch payload is a node.
        crate::gc::register_object(&object);
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("name"),
            Value::String(JsString::from_str(name)),
        )?;
        borrowed.set(
            PropertyKey::from_str("message"),
            Value::String(JsString::from_str(&error.message)),
        )?;
        drop(borrowed);
        Ok(Value::Object(object))
    }

    #[allow(clippy::too_many_arguments)]
    fn make_frame(
        program: &Rc<Program>,
        function: u32,
        arguments: &[Value],
        self_value: Option<Value>,
        this_value: Option<Value>,
        return_dst: Option<Register>,
        constructing: Option<ObjectRef>,
        upvalues: Vec<BindingCellRef>,
        object_prototype: &ObjectRef,
        array_iterator_intrinsic: &Value,
        async_frame: Option<promise::AsyncFrame>,
        call_meta: CallMeta,
    ) -> Result<Frame, JsError> {
        let chunk = program
            .functions
            .get(function as usize)
            .ok_or_else(|| JsError::internal("function index out of range"))?;
        let register_count = usize::try_from(chunk.registers)
            .map_err(|_| JsError::internal("register count out of range"))?;
        let mut registers = vec![Value::Undefined; register_count];
        let mut locals: Vec<Option<LocalState>> = vec![None; register_count];
        let mut cells: Vec<Option<BindingCellRef>> = vec![None; register_count];
        for local in &chunk.locals {
            let slot = usize::try_from(local.slot)
                .map_err(|_| JsError::internal("local slot out of range"))?;
            if slot >= register_count {
                return Err(JsError::internal("local slot exceeds register count"));
            }
            locals[slot] = Some(LocalState {
                mutable: local.mutable,
                initialized: local.initially_initialized,
                initially_initialized: local.initially_initialized,
            });
            // @trace REQ-PURE-015 captured bindings and mapped parameters live
            // in shared cells from frame entry, so closures and the arguments
            // object observe every later write.
            if local.cell {
                let cell: BindingCellRef = Rc::new(RefCell::new(BindingCell {
                    value: registers[slot].clone(),
                    initialized: local.initially_initialized,
                    mutable: local.mutable,
                    lenient_immutable: false,
                }));
                // @trace REQ-PURE-015 GC v1: captured cells are tracked nodes.
                crate::gc::register_cell(&cell);
                cells[slot] = Some(cell);
            }
        }
        let parameter_count = usize::try_from(chunk.parameters)
            .map_err(|_| JsError::internal("parameter count out of range"))?;
        if parameter_count > register_count {
            return Err(JsError::internal("parameter count exceeds register count"));
        }
        for index in 0..parameter_count {
            let state = locals[index]
                .as_mut()
                .ok_or_else(|| JsError::internal("parameter slot is not a declared local"))?;
            if !state.mutable {
                return Err(JsError::internal("parameter binding is not mutable"));
            }
            state.initialized = true;
            if let Some(argument) = arguments.get(index) {
                registers[index] = argument.clone();
            }
            if let Some(cell) = &cells[index] {
                cell.borrow_mut().initialized = true;
                cell.borrow_mut().value = registers[index].clone();
            }
        }
        // @trace REQ-PURE-015 the self-binding cell handed to closures that
        // capture `function g() { ... }`'s own name.
        let self_cell = if chunk.self_capture {
            Some(Rc::new(RefCell::new(BindingCell {
                initialized: self_value.is_some(),
                value: self_value.clone().unwrap_or(Value::Undefined),
                mutable: false,
                // @trace REQ-PURE-015 §9.2.6 creates the function-name binding
                // with CreateImmutableBinding(name, false): assignment is
                // silently ignored in sloppy code and a TypeError only in strict
                // code (unlike `const`, which is strict-immutable).
                lenient_immutable: true,
            })))
        } else {
            None
        };
        if let Some(cell) = &self_cell {
            // @trace REQ-PURE-015 GC v1: the self-binding cell is a node.
            crate::gc::register_cell(cell);
        }
        // @trace REQ-BAOJS-038 the `this` binding cell. A base function/script
        // starts bound with the receiver; a derived constructor starts
        // uninitialized until `super()` binds it. Arrow functions inherit the
        // creating frame's cell verbatim (see `push_user_frame_meta`).
        let this_cell: BindingCellRef = Rc::new(RefCell::new(BindingCell {
            value: this_value.clone().unwrap_or(Value::Undefined),
            initialized: call_meta.this_status == ThisStatus::Bound && this_value.is_some(),
            mutable: true,
            lenient_immutable: false,
        }));
        crate::gc::register_cell(&this_cell);
        // @trace REQ-PURE-015 the arguments object: built for functions that
        // reference it, with Annex B parameter mapping only in sloppy mode.
        if let Some(slot) = chunk.arguments_slot {
            let arguments_slot =
                usize::try_from(slot).map_err(|_| JsError::internal("register out of range"))?;
            if arguments_slot >= register_count {
                return Err(JsError::internal("arguments slot exceeds register count"));
            }
            let mut mapped: Vec<Option<BindingCellRef>> =
                Vec::with_capacity(chunk.parameter_map.len());
            for entry in &chunk.parameter_map {
                match entry {
                    None => mapped.push(None),
                    Some(slot) => {
                        let slot = usize::try_from(*slot)
                            .map_err(|_| JsError::internal("register out of range"))?;
                        let cell = cells
                            .get(slot)
                            .and_then(Option::as_ref)
                            .cloned()
                            .ok_or_else(|| {
                                JsError::internal("mapped parameter slot is not a cell")
                            })?;
                        mapped.push(Some(cell));
                    }
                }
            }
            let arguments_object =
                JsObject::new_arguments(arguments.to_vec(), mapped, Some(object_prototype.clone()));
            // @trace REQ-BAOJS-039 ECMA-262 §10.4.4.6 step 7 (unmapped) /
            // §10.4.4.7 step 14 (mapped): an arguments object carries the
            // Array iterator method as its own `@@iterator` data property
            // { [[Value]]: %Array.prototype.values%, [[Writable]]: true,
            // [[Enumerable]]: false, [[Configurable]]: true }.
            define_with_attributes_keyed(
                &arguments_object,
                PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
                array_iterator_intrinsic.clone(),
                PropertyAttributes::builtin(),
            );
            // @trace REQ-PURE-015 GC v1: the arguments object is a node (its
            // mapped cells are tracked through `mapped`).
            crate::gc::register_object(&arguments_object);
            let value = Value::Object(arguments_object);
            if let Some(cell) = &cells[arguments_slot] {
                cell.borrow_mut().initialized = true;
                // @trace REQ-PURE-015 GC v1 write barrier on cell mutation.
                crate::gc::note_cell_edge(cell, &value);
                cell.borrow_mut().value = value;
            } else {
                registers[arguments_slot] = value;
            }
        }
        // @trace REQ-PURE-015 AC11 a generator frame starts in state 0 so the
        // entry dispatch chain falls through to the body on the first resume.
        if let Some(slot) = chunk.generator_state_slot {
            let slot = usize::try_from(slot)
                .map_err(|_| JsError::internal("generator state slot out of range"))?;
            let destination = registers
                .get_mut(slot)
                .ok_or_else(|| JsError::internal("generator state slot out of range"))?;
            *destination = Value::Number(0.0);
        }
        Ok(Frame {
            program: program.clone(),
            function,
            pc: 0,
            registers,
            locals,
            cells,
            upvalues,
            self_cell,
            self_value,
            this_value,
            this_cell,
            return_dst,
            arguments: arguments.to_vec(),
            constructing,
            strict: chunk.strict,
            handlers: Vec::new(),
            generator_state: 0,
            generator_record: None,
            async_promise: async_frame,
            new_target: call_meta.new_target,
            derived_constructor: call_meta.derived_constructor,
            module_key: None,
        })
    }

    fn jump_to(&mut self, target: u32) -> Result<(), JsError> {
        let (program, function) = self
            .frames
            .last()
            .map(|frame| (frame.program.clone(), frame.function))
            .ok_or_else(|| JsError::internal("jump without frame"))?;
        let instruction_count = program
            .functions
            .get(function as usize)
            .ok_or_else(|| JsError::internal("function index out of range"))?
            .instructions
            .len();
        let target =
            usize::try_from(target).map_err(|_| JsError::internal("jump target out of range"))?;
        if target >= instruction_count {
            return Err(JsError::internal("jump target out of range"));
        }
        self.frames
            .last_mut()
            .ok_or_else(|| JsError::internal("jump without frame"))?
            .pc = target;
        Ok(())
    }

    fn read(&self, register: Register) -> Result<Value, JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("read without frame"))?;
        let slot =
            usize::try_from(register).map_err(|_| JsError::internal("register out of range"))?;
        let value = frame
            .registers
            .get(slot)
            .ok_or_else(|| JsError::internal("register out of range"))?;
        // @trace REQ-PURE-015 captured bindings are observed through their cell.
        if let Some(cell) = frame.cells.get(slot).and_then(|entry| entry.as_ref()) {
            let borrowed = cell.borrow();
            if !borrowed.initialized {
                return Err(JsError::reference("binding accessed before initialization"));
            }
            return Ok(borrowed.value.clone());
        }
        if let Some(state) = frame.locals.get(slot).and_then(|entry| entry.as_ref())
            && !state.initialized
        {
            return Err(JsError::reference("binding accessed before initialization"));
        }
        Ok(value.clone())
    }

    fn write(&mut self, register: Register, value: Value) -> Result<(), JsError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| JsError::internal("write without frame"))?;
        let slot =
            usize::try_from(register).map_err(|_| JsError::internal("register out of range"))?;
        if frame
            .locals
            .get(slot)
            .and_then(|entry| entry.as_ref())
            .is_some()
        {
            return Err(JsError::internal("computation destination is a local slot"));
        }
        let destination = frame
            .registers
            .get_mut(slot)
            .ok_or_else(|| JsError::internal("register out of range"))?;
        *destination = value;
        Ok(())
    }

    fn init_local(&mut self, register: Register, value: Value) -> Result<(), JsError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| JsError::internal("init without frame"))?;
        let slot =
            usize::try_from(register).map_err(|_| JsError::internal("register out of range"))?;
        // @trace REQ-PURE-015 captured bindings initialize through their cell.
        if let Some(cell) = frame.cells.get_mut(slot).and_then(|entry| entry.as_mut()) {
            let handle = cell.clone();
            let mut cell = cell.borrow_mut();
            if cell.initialized {
                return Err(JsError::type_error("binding already initialized"));
            }
            cell.initialized = true;
            // @trace REQ-PURE-015 GC v1 write barrier on cell mutation.
            crate::gc::note_cell_edge(&handle, &value);
            cell.value = value;
            return Ok(());
        }
        let state = frame
            .locals
            .get_mut(slot)
            .and_then(|entry| entry.as_mut())
            .ok_or_else(|| JsError::internal("InitReg target is not a local"))?;
        if state.initialized {
            return Err(JsError::type_error("binding already initialized"));
        }
        state.initialized = true;
        let destination = frame
            .registers
            .get_mut(slot)
            .ok_or_else(|| JsError::internal("register out of range"))?;
        *destination = value;
        Ok(())
    }

    /// Re-enters a lexical scope. All targets are validated before any state
    /// changes, so a malformed instruction cannot leave a partially reset
    /// scope. A reset target must be a declared lexical slot (one that starts
    /// in the TDZ); parameters and `var` slots are never reset this way.
    fn reset_lexicals(&mut self, slots: &[Register]) -> Result<(), JsError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| JsError::internal("reset without frame"))?;
        let mut targets = Vec::with_capacity(slots.len());
        for register in slots {
            let slot = usize::try_from(*register)
                .map_err(|_| JsError::internal("register out of range"))?;
            let local = frame
                .locals
                .get(slot)
                .and_then(|entry| entry.as_ref())
                .ok_or_else(|| JsError::internal("ResetLexical target is not a local"))?;
            if local.initially_initialized {
                return Err(JsError::internal(
                    "ResetLexical target is not an uninitialized lexical slot",
                ));
            }
            targets.push(slot);
        }
        for slot in targets {
            // @trace REQ-PURE-015 captured lexical bindings reset through
            // their cell (closures observe the re-entry TDZ); ordinary lexical
            // registers reset in place.
            if let Some(cell) = frame.cells.get_mut(slot) {
                let mutable = frame
                    .locals
                    .get(slot)
                    .and_then(|entry| entry.as_ref())
                    .ok_or_else(|| JsError::internal("ResetLexical target is not a local"))?
                    .mutable;
                // @trace REQ-PURE-015 a re-entered lexical scope gets a fresh
                // cell, so closures from the previous entry keep their binding
                // while the new entry starts in the TDZ.
                let fresh: BindingCellRef = Rc::new(RefCell::new(BindingCell {
                    value: Value::Undefined,
                    initialized: false,
                    mutable,
                    lenient_immutable: false,
                }));
                // @trace REQ-PURE-015 GC v1: the re-entered lexical scope's
                // cell is a tracked node.
                crate::gc::register_cell(&fresh);
                *cell = Some(fresh);
                let state = frame
                    .locals
                    .get_mut(slot)
                    .and_then(|entry| entry.as_mut())
                    .ok_or_else(|| JsError::internal("ResetLexical target is not a local"))?;
                state.initialized = false;
                continue;
            }
            let state = frame
                .locals
                .get_mut(slot)
                .and_then(|entry| entry.as_mut())
                .ok_or_else(|| JsError::internal("ResetLexical target is not a local"))?;
            state.initialized = false;
            let destination = frame
                .registers
                .get_mut(slot)
                .ok_or_else(|| JsError::internal("register out of range"))?;
            *destination = Value::Undefined;
        }
        Ok(())
    }

    fn store_local(&mut self, register: Register, value: Value) -> Result<(), JsError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| JsError::internal("store without frame"))?;
        let strict = frame.strict;
        let slot =
            usize::try_from(register).map_err(|_| JsError::internal("register out of range"))?;
        // @trace REQ-PURE-015 captured bindings are written through their cell.
        if let Some(cell) = frame.cells.get_mut(slot).and_then(|entry| entry.as_mut()) {
            let borrowed = cell.borrow();
            if !borrowed.initialized {
                return Err(JsError::reference("binding accessed before initialization"));
            }
            if !borrowed.mutable {
                // @trace REQ-PURE-015 lenient immutable bindings (function-name
                // bindings, CreateImmutableBinding S=false) ignore sloppy writes
                // and throw only in strict code; `const` cells stay strict.
                if borrowed.lenient_immutable && !strict {
                    return Ok(());
                }
                return Err(JsError::type_error("assignment to constant variable"));
            }
            drop(borrowed);
            // @trace REQ-PURE-015 GC v1 write barrier on cell mutation.
            crate::gc::note_cell_edge(cell, &value);
            cell.borrow_mut().value = value;
            return Ok(());
        }
        let state = frame
            .locals
            .get_mut(slot)
            .and_then(|entry| entry.as_mut())
            .ok_or_else(|| JsError::internal("StoreReg target is not a local"))?;
        if !state.initialized {
            return Err(JsError::reference("binding accessed before initialization"));
        }
        if !state.mutable {
            return Err(JsError::type_error("assignment to constant variable"));
        }
        let destination = frame
            .registers
            .get_mut(slot)
            .ok_or_else(|| JsError::internal("register out of range"))?;
        *destination = value;
        Ok(())
    }

    /// Completes a `return`. The compiler routes pending `finally` pads before
    /// emitting `Return`; reaching here with an active finally pad is a
    /// compiler-contract violation and fails loudly. Catch-only handlers are
    /// simply discarded with the frame. @trace REQ-PURE-015
    fn initiate_return(&mut self, value: Value) -> Result<Option<Value>, JsError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| JsError::internal("return without frame"))?;
        if frame
            .handlers
            .iter()
            .any(|handler| handler.finally_pc.is_some())
        {
            return Err(JsError::internal(
                "return reached the VM with a pending finally pad",
            ));
        }
        self.return_from_frame(value)
    }

    fn return_from_frame(&mut self, mut value: Value) -> Result<Option<Value>, JsError> {
        let frame = self
            .frames
            .pop()
            .ok_or_else(|| JsError::internal("return without frame"))?;
        // @trace REQ-BAOJS-005 §9.2.2 step 5 (derived): a derived constructor
        // completes with its `this` binding (bound by super()); returning a
        // primitive other than `undefined` is the specified TypeError, and an
        // unbound `this` is the ReferenceError `super()` never ran.
        if frame.derived_constructor {
            if value.is_nullish() {
                // §9.2.2 step 5.c: `undefined` completion reads the this
                // binding; an unbound `this` is the ReferenceError that
                // super() never ran. The shared cell is the source of truth
                // because an arrow invoked from the constructor may be the
                // frame that called `super()` and bound it.
                let cell = frame.this_cell.borrow();
                if !cell.initialized {
                    return Err(JsError::reference(
                        "must call super constructor in derived class before returning from derived constructor",
                    ));
                }
                value = cell.value.clone();
            } else if value.as_object().is_none() && !matches!(value, Value::Function(_)) {
                return Err(JsError::type_error(
                    "Derived constructors may only return object or undefined",
                ));
            }
        }
        // @trace REQ-PURE-015: `new C(...)` completes with the constructed
        // instance unless the constructor returned an object.
        if let Some(instance) = frame.constructing
            && value.as_object().is_none()
            && !matches!(value, Value::Function(_))
        {
            value = Value::Object(instance);
        }
        // @trace REQ-BAOJS-001 D2 an async function body's completion value
        // settles its promise (resolve, with thenable assimilation) rather
        // than reaching the call site directly: the promise was delivered when
        // the call started.
        if let Some(async_frame) = frame.async_promise {
            self.resolve_promise(async_frame.record, value.clone())?;
        }
        if let Some(dst) = frame.return_dst {
            let caller = self
                .frames
                .last_mut()
                .ok_or_else(|| JsError::internal("return destination has no caller"))?;
            let slot =
                usize::try_from(dst).map_err(|_| JsError::internal("register out of range"))?;
            let destination = caller
                .registers
                .get_mut(slot)
                .ok_or_else(|| JsError::internal("register out of range"))?;
            *destination = value;
            Ok(None)
        } else {
            Ok(Some(value))
        }
    }

    /// Pushes a user-function frame with `this` normalisation. In sloppy mode
    /// a nullish receiver becomes the global object; strict mode keeps the
    /// receiver as given (including `undefined` for a bare call). Primitive
    /// receivers are passed through unboxed (boxed wrappers are a P2 surface).
    /// @trace REQ-PURE-015
    fn push_user_frame(
        &mut self,
        program: Rc<Program>,
        index: u32,
        arguments: Vec<Value>,
        this_value: Option<Value>,
        self_value: Option<Value>,
        return_dst: Option<Register>,
        constructing: Option<ObjectRef>,
        upvalues: Vec<BindingCellRef>,
    ) -> Result<(), JsError> {
        self.push_user_frame_meta(
            program,
            index,
            arguments,
            this_value,
            self_value,
            return_dst,
            constructing,
            upvalues,
            CallMeta::default(),
        )
    }

    /// @trace REQ-BAOJS-005 the class-aware core of `push_user_frame`.
    #[allow(clippy::too_many_arguments)]
    fn push_user_frame_meta(
        &mut self,
        program: Rc<Program>,
        index: u32,
        arguments: Vec<Value>,
        this_value: Option<Value>,
        self_value: Option<Value>,
        return_dst: Option<Register>,
        constructing: Option<ObjectRef>,
        upvalues: Vec<BindingCellRef>,
        call_meta: CallMeta,
    ) -> Result<(), JsError> {
        if self.frames.len() >= self.max_depth {
            return Err(JsError::range("call stack size exceeded"));
        }
        let strict = program
            .functions
            .get(index as usize)
            .map(|chunk| chunk.strict)
            .unwrap_or(false);
        let this_value = match this_value {
            Some(value) if !strict && value.is_nullish() => {
                Some(Value::WeakObject(Rc::downgrade(&self.globals)))
            }
            Some(value) => Some(value),
            None if strict => Some(Value::Undefined),
            None => Some(Value::WeakObject(Rc::downgrade(&self.globals))),
        };
        let object_prototype = self.object_prototype.clone();
        let array_iterator_intrinsic = self.array_iterator_intrinsic.clone();
        let mut frame = Self::make_frame(
            &program,
            index,
            &arguments,
            self_value,
            this_value,
            return_dst,
            constructing,
            upvalues,
            &object_prototype,
            &array_iterator_intrinsic,
            None,
            call_meta,
        )?;
        // @trace REQ-BAOJS-038 an arrow frame inherits `this`, `new.target`
        // and `self` from the creating frame, never from the call receiver.
        self.apply_arrow_lexical_captures(&mut frame);
        // @trace REQ-BAOJS-008 nested calls inherit the caller's module
        // identity so `import.meta` inside a function still resolves.
        frame.module_key = self.frames.last().and_then(|f| f.module_key.clone());
        self.frames.push(frame);
        Ok(())
    }

    /// @trace REQ-BAOJS-038 installs the lexical `this`/`new.target`/`self`
    /// bindings on an arrow frame. The arrow chunk's upvalue source list begins
    /// with `This`, `NewTarget`, `SelfValue` (emitted by
    /// `Compiler::compile_function_with_kind`); resolving those against the
    /// creating frame yields the cells/values the arrow must keep. Because
    /// `this` is a shared cell, a `super()` call in the creation frame that
    /// binds `this` later is still observed by the arrow.
    fn apply_arrow_lexical_captures(&self, frame: &mut Frame) {
        let chunk = frame
            .program
            .functions
            .get(frame.function as usize)
            .filter(|chunk| chunk.is_arrow);
        let Some(chunk) = chunk else {
            return;
        };
        // The arrow's three synthetic upvalues resolve against the *creating*
        // frame at MakeFunction time (see `collect_upvalues`), so reading them
        // here keeps the creation-site bindings even when this arrow is stored
        // and invoked from an unrelated call site where the caller's `this`,
        // `new.target` and `self` are different.
        if let Some(index) = chunk.arrow_this_upvalue
            && let Some(cell) = frame.upvalues.get(index as usize)
        {
            let shared = cell.clone();
            let value = {
                let borrowed = shared.borrow();
                if borrowed.initialized {
                    Some(borrowed.value.clone())
                } else {
                    None
                }
            };
            frame.this_cell = shared;
            frame.this_value = value;
        }
        if let Some(index) = chunk.arrow_new_target_upvalue
            && let Some(cell) = frame.upvalues.get(index as usize)
        {
            frame.new_target = Some(cell.borrow().value.clone());
        }
        if let Some(index) = chunk.arrow_self_upvalue
            && let Some(cell) = frame.upvalues.get(index as usize)
        {
            let captured = cell.clone();
            // @trace REQ-BAOJS-038 an arrow has no self binding of its own:
            // its lexical `self` is the creating frame's, so a nested arrow's
            // `UpvalueSource::SelfValue` resolves against that same cell
            // (`collect_upvalues` reads `frame.self_cell`). Replace the
            // frame-entry cell (which held the arrow function object) with
            // the captured one when the chunk materialised a self cell for
            // nested arrows.
            frame.self_value = Some(captured.borrow().value.clone());
            if frame.self_cell.is_some() {
                frame.self_cell = Some(captured);
            }
        }
    }

    /// @trace REQ-BAOJS-001 D2 starts an async function body: creates the
    /// promise the body settles, pushes the frame tagged with it, and returns
    /// the promise immediately (the caller's instruction receives it). The body
    /// runs synchronously from here to its first `Await` or completion.
    fn push_async_frame(
        &mut self,
        program: Rc<Program>,
        index: u32,
        arguments: Vec<Value>,
        this_value: Option<Value>,
        self_value: Option<Value>,
        upvalues: Vec<BindingCellRef>,
        dst: Register,
    ) -> Result<(), JsError> {
        self.push_async_frame_meta(
            program,
            index,
            arguments,
            this_value,
            self_value,
            upvalues,
            dst,
            CallMeta::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn push_async_frame_meta(
        &mut self,
        program: Rc<Program>,
        index: u32,
        arguments: Vec<Value>,
        this_value: Option<Value>,
        self_value: Option<Value>,
        upvalues: Vec<BindingCellRef>,
        dst: Register,
        call_meta: CallMeta,
    ) -> Result<(), JsError> {
        if self.frames.len() >= self.max_depth {
            return Err(JsError::range("call stack size exceeded"));
        }
        let (record, promise) = self.create_promise()?;
        self.write(dst, promise.clone())?;
        let strict = program
            .functions
            .get(index as usize)
            .map(|chunk| chunk.strict)
            .unwrap_or(false);
        let this_value = match this_value {
            Some(value) if !strict && value.is_nullish() => {
                Some(Value::WeakObject(Rc::downgrade(&self.globals)))
            }
            Some(value) => Some(value),
            None if strict => Some(Value::Undefined),
            None => Some(Value::WeakObject(Rc::downgrade(&self.globals))),
        };
        let object_prototype = self.object_prototype.clone();
        let array_iterator_intrinsic = self.array_iterator_intrinsic.clone();
        let mut frame = Self::make_frame(
            &program,
            index,
            &arguments,
            self_value,
            this_value,
            None,
            None,
            upvalues,
            &object_prototype,
            &array_iterator_intrinsic,
            Some(promise::AsyncFrame { record, promise }),
            call_meta,
        )?;
        // @trace REQ-BAOJS-038 an async arrow function inherits its lexical
        // bindings from the creating frame just like a synchronous arrow.
        self.apply_arrow_lexical_captures(&mut frame);
        frame.module_key = self.frames.last().and_then(|f| f.module_key.clone());
        let async_depth = self.frames.len();
        self.frames.push(frame);
        // @trace REQ-BAOJS-001 D2 the call site receives the promise and the
        // body runs immediately to its first `Await` or completion on a
        // nested loop bounded to the caller frame (the same drive contract
        // `call_sync`/`run_deferred_call` use). A throwable escaping the span
        // was already converted into the async promise's rejection by the
        // frame unwinder; engine invariant errors still propagate.
        match self.run_to(async_depth) {
            Ok(_) => {}
            Err(error) if error.throwable() => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Calls a function value. `receiver` is the method-call `this`; `None`
    /// means a bare call (sloppy: global, strict: undefined). Native results
    /// are written immediately; user functions push a frame. A deferred native
    /// invocation (`Function.prototype.call` on a user function) pushes the
    /// frame here so the result reaches `dst`. @trace REQ-PURE-015
    fn call_function(
        &mut self,
        callee: Value,
        receiver: Option<Value>,
        arguments: Vec<Value>,
        dst: Register,
    ) -> Result<(), JsError> {
        let function = match callee {
            Value::Function(function) => function,
            // @trace REQ-BAOJS-006 §9.5.12 a callable proxy reached through
            // `Call`/`CallMethod` dispatches its `apply` trap; the native result
            // reaches the instruction's destination directly.
            Value::Object(object) if object.borrow().collection.is_some() => {
                if crate::object::proxy_slots(&object).is_some() {
                    let this_value = receiver.unwrap_or(Value::Undefined);
                    let result =
                        crate::builtins::proxy_apply(self, &object, this_value, arguments)?;
                    self.write(dst, result)?;
                    return Ok(());
                }
                return Err(JsError::type_error(format!(
                    "{} is not a function",
                    Value::Object(object).type_of()
                )));
            }
            other => {
                return Err(JsError::type_error(format!(
                    "{} is not a function",
                    other.type_of()
                )));
            }
        };
        // @trace REQ-BAOJS-005 §9.2.1 [[Call]] step 2.
        if function.is_class_constructor {
            return Err(JsError::type_error(format!(
                "Class constructor {} cannot be invoked without 'new'",
                function
                    .name
                    .as_ref()
                    .map_or_else(String::new, |name| name.to_lossy_string())
            )));
        }
        match &function.kind {
            FunctionKind::Native(native) => {
                let native = *native;
                // @trace REQ-BAOJS-001 D2 capability functions (promise
                // resolve/reject) are intercepted here by identity: their
                // native body is unreachable.
                let capability = self.run_with_new_target(None, |vm| {
                    match vm.try_capability_call(&function, &arguments) {
                        Some(result) => result.map(Some),
                        None => Ok(None),
                    }
                })?;
                if let Some(result) = capability {
                    self.write(dst, result)?;
                    return Ok(());
                }
                let callee = function.clone();
                let result = self.run_with_new_target(None, |vm| {
                    vm.run_with_native_callee(callee, |vm| {
                        native(vm, receiver.as_ref(), &arguments)
                    })
                })?;
                if let Some(deferred) = self.deferred.take() {
                    if Self::is_async_chunk(&deferred.program, deferred.index) {
                        // @trace REQ-BAOJS-001 D2 an async function invoked
                        // through Function.prototype.call starts its body and
                        // the returned promise reaches the call destination.
                        return self.push_async_frame(
                            deferred.program,
                            deferred.index,
                            deferred.arguments,
                            deferred.this_value,
                            deferred.self_value,
                            deferred.upvalues,
                            dst,
                        );
                    }
                    // @trace REQ-PURE-015 AC11 a generator function invoked
                    // through Function.prototype.call allocates its generator
                    // object and the result reaches the call destination.
                    if Self::is_generator_chunk(&deferred.program, deferred.index) {
                        let Some(Value::Function(function)) = deferred.self_value.clone() else {
                            return Err(JsError::internal(
                                "deferred generator call lost its function value",
                            ));
                        };
                        let generator = self.create_generator_object(
                            function,
                            deferred.program,
                            deferred.index,
                            deferred.arguments,
                            deferred.this_value,
                            deferred.upvalues,
                        )?;
                        self.write(dst, generator)?;
                        return Ok(());
                    }
                    return self.push_user_frame(
                        deferred.program,
                        deferred.index,
                        deferred.arguments,
                        deferred.this_value,
                        deferred.self_value,
                        Some(dst),
                        None,
                        deferred.upvalues,
                    );
                }
                self.write(dst, result)?;
                Ok(())
            }
            // @trace REQ-BAOJS-028 §10.3 bound function [[Call]]: this is the
            // bound this value and the argument list is the bound prefix
            // followed by the call arguments; the result reaches the
            // instruction's destination register (deferred user targets push
            // their frame here).
            FunctionKind::Bound {
                target,
                bound_this,
                bound_args,
            } => {
                let mut combined = bound_args.clone();
                combined.extend(arguments);
                self.call_function(target.clone(), Some(bound_this.clone()), combined, dst)
            }
            FunctionKind::User {
                program,
                index,
                upvalues,
            } => {
                if Self::is_generator_chunk(program, *index) {
                    let generator = self.create_generator_object(
                        function.clone(),
                        program.clone(),
                        *index,
                        arguments,
                        receiver,
                        upvalues.clone(),
                    )?;
                    self.write(dst, generator)?;
                    return Ok(());
                }
                if Self::is_async_chunk(program, *index) {
                    return self.push_async_frame(
                        program.clone(),
                        *index,
                        arguments,
                        receiver,
                        Some(Value::Function(function.clone())),
                        upvalues.clone(),
                        dst,
                    );
                }
                self.push_user_frame(
                    program.clone(),
                    *index,
                    arguments,
                    receiver,
                    Some(Value::Function(function.clone())),
                    Some(dst),
                    None,
                    upvalues.clone(),
                )
            }
        }
    }

    fn construct(
        &mut self,
        callee: Value,
        arguments: Vec<Value>,
        dst: Register,
    ) -> Result<(), JsError> {
        self.construct_with_new_target(callee, arguments, None, dst)
    }

    /// @trace REQ-BAOJS-028 §7.3.13 Construct(target, argumentsList,
    /// newTarget) for the register result path (`new` instruction). Bound
    /// functions forward to their target with the bound argument prefix and
    /// the §10.3.2 newTarget substitution; class constructors and base
    /// functions keep their [[Construct]] machinery, with the NewTarget
    /// channel installed around native constructors.
    fn construct_with_new_target(
        &mut self,
        callee: Value,
        arguments: Vec<Value>,
        new_target: Option<Value>,
        dst: Register,
    ) -> Result<(), JsError> {
        if let Value::Function(function) = &callee {
            if let FunctionKind::User { program, index, .. } = &function.kind {
                if Self::is_generator_chunk(program, *index) {
                    return Err(JsError::type_error(
                        "generator functions are not constructors",
                    ));
                }
                if Self::is_async_chunk(program, *index) {
                    return Err(JsError::type_error("async functions are not constructors"));
                }
            }
        }
        let (target, arguments, effective_new_target) =
            Self::resolve_bound_construct(&callee, arguments, new_target)?;
        match &target {
            Value::Function(function) => {
                if function.is_class_constructor {
                    let value = self.construct_class(
                        function.clone(),
                        arguments,
                        Some(effective_new_target),
                    )?;
                    self.write(dst, value)?;
                    Ok(())
                } else {
                    self.construct_base(function.clone(), arguments, effective_new_target, dst)
                }
            }
            Value::Object(object) if crate::object::proxy_slots(object).is_some() => {
                let result = crate::builtins::proxy_construct(
                    self,
                    object,
                    arguments,
                    &effective_new_target,
                )?;
                self.write(dst, result)?;
                Ok(())
            }
            other => Err(JsError::type_error(format!(
                "{} is not a constructor",
                other.type_of()
            ))),
        }
    }

    /// @trace REQ-BAOJS-028 resolves a `FunctionKind::Bound` chain for
    /// [[Construct]]: the target receives the bound argument prefix followed
    /// by the call arguments, and when newTarget is the bound function itself
    /// (§10.3.2 step 4) it is replaced by the target. A non-constructible
    /// target is the specified TypeError.
    fn resolve_bound_construct(
        callee: &Value,
        arguments: Vec<Value>,
        new_target: Option<Value>,
    ) -> Result<(Value, Vec<Value>, Value), JsError> {
        let mut target = callee.clone();
        let mut arguments = arguments;
        let mut current_new_target = new_target.unwrap_or_else(|| callee.clone());
        loop {
            if !target.is_constructor() {
                return Err(JsError::type_error(format!(
                    "{} is not a constructor",
                    target.type_of()
                )));
            }
            let bound = match &target {
                Value::Function(function) => match &function.kind {
                    FunctionKind::Bound {
                        target: bound_target,
                        bound_args,
                        ..
                    } => Some((bound_target.clone(), bound_args.clone())),
                    _ => None,
                },
                _ => None,
            };
            let Some((bound_target, bound_args)) = bound else {
                return Ok((target, arguments, current_new_target));
            };
            let mut combined = bound_args;
            combined.extend(arguments);
            arguments = combined;
            if current_new_target.same_value(&target) {
                current_new_target = bound_target.clone();
            }
            target = bound_target;
        }
    }

    /// @trace REQ-BAOJS-028 the shared base/ordinary [[Construct]] core for
    /// the register path (`dst = Some`) and synchronous construction
    /// (`dst = None`). The instance prototype comes from newTarget
    /// (§9.1.14 GetPrototypeFromConstructor); native constructors observe the
    /// active [[NewTarget]] through the read-only construction context.
    fn construct_base_impl(
        &mut self,
        function: FunctionRef,
        arguments: Vec<Value>,
        new_target: Value,
        dst: Option<Register>,
    ) -> Result<Option<Value>, JsError> {
        // @trace REQ-BAOJS-028 §9.1.14 / §26.2.1.1: Proxy's constructor never
        // allocates an instance from NewTarget.prototype (it returns the
        // ProxyCreate result), so its [[Construct]] performs zero
        // `Get(NewTarget, "prototype")` reads. Every other native constructor
        // reads once; the VM allocates the scaffolding instance and the native
        // consumes the captured raw result through OrdinaryCreateFromConstructor.
        let skips_prototype_read = matches!(&function.kind, FunctionKind::Native(_))
            && function.skips_construct_prototype_read;
        let (prototype, prototype_raw) = if skips_prototype_read {
            (None, None)
        } else {
            let intrinsic_name = matches!(&function.kind, FunctionKind::Native(_))
                .then(|| function.intrinsic_prototype_name.as_deref())
                .flatten();
            let (prototype, raw) = self.prototype_from_constructor(&new_target, intrinsic_name)?;
            (Some(prototype), Some(raw))
        };
        let instance = prototype.as_ref().map(|prototype| {
            let instance = JsObject::new_with_shared_prototype(Some(prototype.clone()));
            // @trace REQ-PURE-015 GC v1: the constructed instance is a node.
            crate::gc::register_object(&instance);
            instance
        });
        match &function.kind {
            FunctionKind::Native(native) => {
                let native = *native;
                let receiver = match instance {
                    Some(instance) => Value::Object(instance),
                    None => Value::Undefined,
                };
                let callee = function.clone();
                let result =
                    self.run_with_construct_context(Some(new_target), prototype_raw, |vm| {
                        vm.run_with_native_callee(callee, |vm| {
                            native(vm, Some(&receiver), &arguments)
                        })
                    })?;
                let value = if result.as_object().is_some() || matches!(result, Value::Function(_))
                {
                    result
                } else if !matches!(receiver, Value::Undefined) {
                    receiver
                } else {
                    return Err(JsError::internal(
                        "native constructor returned a primitive without an allocated instance",
                    ));
                };
                match dst {
                    Some(dst) => {
                        self.write(dst, value)?;
                        Ok(None)
                    }
                    None => Ok(Some(value)),
                }
            }
            FunctionKind::User {
                program,
                index,
                upvalues,
            } => {
                let instance = instance.ok_or_else(|| {
                    JsError::internal("user constructor reached base construct without an instance")
                })?;
                self.push_user_frame_meta(
                    program.clone(),
                    *index,
                    arguments,
                    Some(Value::Object(instance.clone())),
                    Some(Value::Function(function.clone())),
                    dst,
                    Some(instance),
                    upvalues.clone(),
                    CallMeta {
                        new_target: Some(new_target),
                        this_status: ThisStatus::Bound,
                        derived_constructor: false,
                    },
                )?;
                match dst {
                    Some(_) => Ok(None),
                    None => {
                        let base_depth = self.frames.len() - 1;
                        self.finish_nested_call(base_depth).map(Some)
                    }
                }
            }
            FunctionKind::Bound { .. } => Err(JsError::internal(
                "bound function reached base construct without resolution",
            )),
        }
    }

    /// @trace REQ-BAOJS-005 §9.2.2 base-class / ordinary-function [[Construct]]
    /// register path.
    fn construct_base(
        &mut self,
        function: FunctionRef,
        arguments: Vec<Value>,
        new_target: Value,
        dst: Register,
    ) -> Result<(), JsError> {
        let _ = self.construct_base_impl(function, arguments, new_target, Some(dst))?;
        Ok(())
    }

    /// @trace REQ-BAOJS-028 synchronous Construct(target, args, newTarget)
    /// entry used by `Reflect.construct`, proxy trap delegation and `super()`
    /// for non-class parents. Mirrors the interpreter path while propagating
    /// [[NewTarget]] into native and user constructors.
    pub(crate) fn construct_sync(
        &mut self,
        target: &Value,
        arguments: Vec<Value>,
        new_target: &Value,
    ) -> Result<Value, JsError> {
        let _execution_realm = enter_execution_realm(&self.globals);
        let (target, arguments, effective_new_target) =
            Self::resolve_bound_construct(target, arguments, Some(new_target.clone()))?;
        match &target {
            Value::Object(object) if crate::object::proxy_slots(object).is_some() => {
                crate::builtins::proxy_construct(self, object, arguments, &effective_new_target)
            }
            Value::Function(function) if function.is_class_constructor => {
                self.construct_class(function.clone(), arguments, Some(effective_new_target))
            }
            Value::Function(function) => self
                .construct_base_impl(function.clone(), arguments, effective_new_target, None)?
                .ok_or_else(|| {
                    JsError::internal("synchronous construct returned without a completion value")
                }),
            other => Err(JsError::type_error(format!(
                "{} is not a constructor",
                other.type_of()
            ))),
        }
    }

    /// @trace REQ-BAOJS-005 §9.2.2 step 5 (derived) and the class-constructor
    /// [[Construct]] core reached from `new`, `Reflect.construct` and
    /// `super()`. `this` starts uninitialized for a derived constructor; a
    /// base class constructor (or an explicit prototype override from
    /// `Reflect.construct`) receives the prepared instance. The class's own
    /// `prototype` property supplies the instance root.
    pub(crate) fn construct_class(
        &mut self,
        function: FunctionRef,
        arguments: Vec<Value>,
        new_target: Option<Value>,
    ) -> Result<Value, JsError> {
        let new_target_value = new_target.unwrap_or(Value::Function(function.clone()));
        let derived = function.constructor_kind == crate::value::ConstructorKind::Derived;
        // §9.2.2 step 5: a derived constructor must NOT read
        // `newTarget.prototype` before `super()` runs; the parent construct
        // that `super()` reaches performs the single Get. Only a base class
        // reads it here.
        let (prototype, prototype_raw) = if derived {
            (None, None)
        } else {
            let intrinsic_name = matches!(&function.kind, FunctionKind::Native(_))
                .then(|| function.intrinsic_prototype_name.as_deref())
                .flatten();
            let (prototype, raw) =
                self.prototype_from_constructor(&new_target_value, intrinsic_name)?;
            (Some(prototype), Some(raw))
        };
        let instance = prototype.map(|prototype| {
            let instance = JsObject::new_with_shared_prototype(Some(prototype));
            crate::gc::register_object(&instance);
            instance
        });
        let FunctionKind::User {
            program,
            index,
            upvalues,
        } = &function.kind
        else {
            // A native class constructor has no derived semantics; the instance
            // is the receiver and a returned object replaces it.
            let FunctionKind::Native(native) = &function.kind else {
                return Err(JsError::internal(
                    "class constructor kind narrowed inconsistently",
                ));
            };
            let native = *native;
            let instance = instance.ok_or_else(|| {
                JsError::internal("base class constructor did not allocate its instance")
            })?;
            let receiver = Value::Object(instance.clone());
            let callee = function.clone();
            let result = self.run_with_construct_context(
                Some(new_target_value.clone()),
                prototype_raw,
                |vm| {
                    vm.run_with_native_callee(callee, |vm| native(vm, Some(&receiver), &arguments))
                },
            )?;
            return Ok(
                if result.as_object().is_some() || matches!(result, Value::Function(_)) {
                    result
                } else {
                    receiver
                },
            );
        };
        self.push_user_frame_meta(
            program.clone(),
            *index,
            arguments,
            if derived {
                // §9.2.2 step 5: a derived constructor has no `this` until
                // super() binds it.
                None
            } else {
                instance
                    .as_ref()
                    .map(|instance| Value::Object(instance.clone()))
            },
            Some(Value::Function(function.clone())),
            None,
            if derived { None } else { instance },
            upvalues.clone(),
            CallMeta {
                new_target: Some(new_target_value),
                this_status: if derived {
                    ThisStatus::Uninitialized
                } else {
                    ThisStatus::Bound
                },
                derived_constructor: derived,
            },
        )?;
        let base_depth = self.frames.len() - 1;
        self.finish_nested_call(base_depth)
    }

    /// @trace REQ-BAOJS-006 §9.5.10/§10.1.10 `[[Delete]]` for the delete
    /// operator: a proxy dispatches `deleteProperty`; an ordinary object
    /// removes a configurable own property. Ordinary objects have no
    /// accessor/array-kind special case beyond what `ordinary_delete_own`
    /// models (arrays drop the element to a hole; `length` is non-configurable
    /// only when installed so).
    fn delete_property_value(
        &mut self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<bool, JsError> {
        if let Some(object) = target.as_object()
            && crate::object::proxy_slots(&object).is_some()
        {
            let result = crate::builtins::proxy_delete(
                self,
                Some(target),
                &[crate::builtins::key_to_value_public(key)],
            )?;
            return Ok(result.to_boolean());
        }
        // @trace REQ-BAOJS-014 functions are ordinary objects for property
        // deletion too: an own accessor (class static accessor) or data entry
        // is removed; an absent key is still `true` (§13.5.1 step 3).
        if let Value::Function(function) = target {
            if function
                .attributes
                .borrow()
                .get(key)
                .is_some_and(|attributes| !attributes.configurable)
            {
                return Ok(false);
            }
            function.accessors.borrow_mut().remove(key);
            function.properties.borrow_mut().remove(key);
            function.attributes.borrow_mut().remove(key);
            return Ok(true);
        }
        let Some(object) = target.as_object() else {
            // §13.5.1 step 5: deleting a property of null/undefined throws; a
            // primitive's property delete is `true` (no own properties).
            if target.is_nullish() {
                let strict = self.frames.last().map(|frame| frame.strict).unwrap_or(true);
                if strict {
                    return Err(JsError::type_error(
                        "Cannot convert undefined or null to object",
                    ));
                }
                return Ok(true);
            }
            return Ok(true);
        };
        // @trace REQ-PURE-015 an array element delete leaves a hole; the
        // object table's `ordinary_delete_own` covers non-index keys and the
        // array index fast path is the same mutation.
        Ok(crate::value::ordinary_delete_own(&object, key))
    }

    /// @trace REQ-BAOJS-005 §12.3.7.1 SuperCall: the superclass constructor of
    /// the active method's [[HomeObject]] chain is constructed with the
    /// active [[NewTarget]], and the result is bound as `this`
    /// (§8.1.1.3.1 BindThisValue). A second call is the ReferenceError.
    fn super_call(&mut self, arguments: Vec<Value>) -> Result<Value, JsError> {
        let (this_bound, new_target, function) = {
            let frame = self
                .frames
                .last()
                .ok_or_else(|| JsError::internal("SuperCall without frame"))?;
            (
                // @trace REQ-BAOJS-038 the shared cell is authoritative: an
                // arrow invoked from a derived constructor performs the
                // super() call on the outer frame's binding, so the check and
                // the write both go through the captured cell.
                frame.this_cell.borrow().initialized,
                frame.new_target.clone(),
                frame.self_value.clone(),
            )
        };
        if this_bound {
            return Err(JsError::reference(
                "Super constructor may only be called once",
            ));
        }
        let function = function.ok_or_else(|| {
            JsError::internal("super() requires the invoking function's self binding")
        })?;
        // §12.3.7.2 GetSuperConstructor: activeFunction.[[GetPrototypeOf]]().
        // A class constructor's parent is a function-valued prototype edge in
        // the shared representation; an ordinary function uses its link. A
        // null link terminates the chain (class extends null).
        let super_constructor = match &function {
            Value::Function(function_ref) => function_ref
                .proto
                .borrow()
                .clone()
                .map(|prototype| prototype.to_value())
                .unwrap_or(Value::Null),
            _ => Value::Null,
        };
        if !super_constructor.is_constructor() {
            return Err(JsError::type_error(
                "Super constructor is not a constructor",
            ));
        }
        let new_target = new_target.unwrap_or_else(|| function.clone());
        let result = match &super_constructor {
            Value::Function(parent) if parent.is_class_constructor => {
                self.construct_class(parent.clone(), arguments, Some(new_target.clone()))?
            }
            _ => {
                crate::builtins::construct_value(self, &super_constructor, arguments, &new_target)?
            }
        };
        if result.as_object().is_none() {
            return Err(JsError::type_error(
                "Super constructor must return an object",
            ));
        }
        // §12.3.7.1 step 7: BindThisValue binds `this` to the result.
        // @trace REQ-BAOJS-038 write through the shared cell so any arrow
        // created earlier in this derived constructor observes the binding.
        // The cell is the shared binding: when an arrow performed this call
        // it is the constructor's own cell (arrows capture it instead of
        // owning one), so the constructor observes the binding through
        // `LoadThis` and its completion check.
        if let Some(frame) = self.frames.last_mut() {
            let mut cell = frame.this_cell.borrow_mut();
            if cell.initialized {
                return Err(JsError::reference(
                    "Super constructor may only be called once",
                ));
            }
            cell.value = result.clone();
            cell.initialized = true;
            drop(cell);
            frame.this_value = Some(result.clone());
        }
        Ok(result)
    }

    /// @trace REQ-BAOJS-005 §12.3.7.3 `super.x`: `Get(base, x, this)` where
    /// `base` is the [[HomeObject]]'s [[PrototypeOf]] value and the receiver is
    /// the active `this`.
    fn super_property(&mut self, key: &PropertyKey) -> Result<Value, JsError> {
        let (this_cell_initialized, this_cell_value, home) = {
            let frame = self
                .frames
                .last()
                .ok_or_else(|| JsError::internal("super property without frame"))?;
            // @trace REQ-BAOJS-005 §12.3.7.3 GetSuperBase: a method's home
            // object is its [[HomeObject]]; a class constructor's home object
            // is the constructor itself (a derived constructor may use
            // `super.m()`), so the function value is the fallback.
            let home = match &frame.self_value {
                Some(Value::Function(function)) => function
                    .home_object
                    .borrow()
                    .clone()
                    .or_else(|| frame.self_value.clone()),
                _ => None,
            };
            // @trace REQ-BAOJS-038 `this` comes from the shared binding cell,
            // so an arrow that called super() bound the constructor's
            // observed `this` and `super.x` sees it.
            let cell = frame.this_cell.borrow();
            (cell.initialized, cell.value.clone(), home)
        };
        if !this_cell_initialized {
            return Err(JsError::reference(
                "must call super constructor in derived class before accessing 'this'",
            ));
        }
        let receiver = this_cell_value;
        let home =
            home.ok_or_else(|| JsError::type_error("super property requires a home object"))?;
        // GetSuperBase: HomeObject.[[GetPrototypeOf]](). A static method's home
        // object is the class constructor (whose prototype edge is function-
        // valued); an instance method's home object is the class prototype.
        let base = match &home {
            Value::Function(function) => function
                .proto
                .borrow()
                .clone()
                .map(|prototype| prototype.to_value())
                .unwrap_or(Value::Null),
            // A proxy home object answers [[GetPrototypeOf]] through its trap.
            _ => self.prototype_of_trap_aware(&home)?.unwrap_or(Value::Null),
        };
        // §12.3.7.3 step 4: a null base is the specified TypeError.
        if base.is_nullish() {
            return Err(JsError::type_error("Cannot read super property"));
        }
        let result = if let Some(object) = base.as_object()
            && crate::object::proxy_slots(&object).is_some()
        {
            let proxy = crate::object::proxy_slots(&object)
                .ok_or_else(|| JsError::internal("proxy dispatch lost its slot"))?;
            crate::builtins::proxy_get_with_receiver(self, &proxy, key, &receiver)?
        } else {
            // @trace REQ-BAOJS-014 `super.x` is Get(base, x, receiver), so an
            // accessor on the superclass prototype/constructor gets the active
            // `this`.
            self.ordinary_get_with_receiver(&base, key, &receiver)?
        };
        Ok(result)
    }

    /// `value instanceof ctor`: §12.10.3 InstanceofOperator. The
    /// `Symbol.hasInstance` hook (§7.3.6 GetMethod) runs first when present;
    /// otherwise the callable RHS must supply `prototype` and the ordinary
    /// §7.3.22 chain walk decides. @trace REQ-PURE-015 @trace REQ-BAOJS-028
    fn instance_of(&mut self, value: &Value, constructor: &Value) -> Result<bool, JsError> {
        if !matches!(
            constructor,
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
        ) {
            return Err(JsError::type_error(format!(
                "right-hand side of `instanceof` is not callable (got {})",
                constructor.type_of()
            )));
        }
        let has_instance = self.get_property_trap_aware(
            constructor,
            &PropertyKey::Symbol(crate::value::JsSymbol::well_known_has_instance()),
        )?;
        if !has_instance.is_nullish() {
            if !has_instance.is_callable() {
                return Err(JsError::type_error(
                    "Symbol.hasInstance property is not callable",
                ));
            }
            let result = self.call_sync(&has_instance, constructor.clone(), vec![value.clone()])?;
            return Ok(result.to_boolean());
        }
        if !constructor.is_callable() {
            return Err(JsError::type_error(format!(
                "right-hand side of `instanceof` is not callable (got {})",
                constructor.type_of()
            )));
        }
        self.ordinary_has_instance(constructor, value)
    }

    /// @trace REQ-BAOJS-028 §7.3.22 OrdinaryHasInstance. A bound function
    /// delegates to InstanceofOperator(value, [[BoundTargetFunction]]);
    /// otherwise Get(C, "prototype") must be an Object and the
    /// [[Prototype]]-chain identity walk decides. Exposed to
    /// `Function.prototype[@@hasInstance]`.
    pub(crate) fn ordinary_has_instance(
        &mut self,
        constructor: &Value,
        value: &Value,
    ) -> Result<bool, JsError> {
        if !constructor.is_callable() {
            return Ok(false);
        }
        if let Value::Function(function) = constructor {
            if let FunctionKind::Bound { target, .. } = &function.kind {
                return self.instance_of(value, target);
            }
        }
        if !matches!(
            value,
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
        ) {
            return Ok(false);
        }
        let prototype =
            self.get_property_trap_aware(constructor, &PropertyKey::from_str("prototype"))?;
        if !matches!(
            prototype,
            Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
        ) {
            return Err(JsError::type_error(
                "Function has non-object prototype in instanceof check",
            ));
        }
        self.instance_of_prototype_chain(value, &prototype)
    }

    /// @trace REQ-BAOJS-006 §7.3.20 the [[Prototype]] identity walk.
    fn instance_of_prototype_chain(
        &mut self,
        value: &Value,
        prototype: &Value,
    ) -> Result<bool, JsError> {
        let mut current = value.prototype_of();
        let mut depth = 0;
        while let Some(link) = current {
            if let Some(expected) = PrototypeValue::from_value(prototype)
                && link.same(&expected)
            {
                return Ok(true);
            }
            // @trace REQ-BAOJS-006 a proxy link in the chain uses its
            // getPrototypeOf trap; a function-valued prototype link keeps
            // its identity and walks its own [[Prototype]].
            current = match &link {
                PrototypeValue::Object(prototype_object)
                    if crate::object::proxy_slots(prototype_object).is_some() =>
                {
                    match self.prototype_of_trap_aware(&Value::Object(prototype_object.clone()))? {
                        Some(prototype) => PrototypeValue::from_value(&prototype),
                        None => None,
                    }
                }
                PrototypeValue::Object(prototype_object) => {
                    prototype_object.borrow().prototype.clone()
                }
                PrototypeValue::Function(function) => function.proto.borrow().clone(),
            };
            depth += 1;
            if depth > 100 {
                return Err(JsError::internal(
                    "prototype chain exceeds the implemented depth limit",
                ));
            }
        }
        Ok(false)
    }

    /// @trace REQ-BAOJS-006 §9.5.1 §10.1.2.1 `[[GetPrototypeOf]]` with a proxy
    /// trap path; an ordinary object answers its stored link. Returns the
    /// full prototype value so a function-typed link keeps its identity.
    pub(crate) fn prototype_of_trap_aware(
        &mut self,
        value: &Value,
    ) -> Result<Option<Value>, JsError> {
        if let Some(object) = value.as_object()
            && crate::object::proxy_slots(&object).is_some()
        {
            let result = crate::builtins::proxy_get_prototype_of(self, Some(value), &[])?;
            return Ok(match result {
                Value::Null | Value::Undefined => None,
                other => Some(other),
            });
        }
        Ok(value.prototype_of().map(|proto| proto.to_value()))
    }

    fn constant(&self, index: u32) -> Result<Value, JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("constant without frame"))?;
        let chunk = frame
            .program
            .functions
            .get(frame.function as usize)
            .ok_or_else(|| JsError::internal("function index out of range"))?;
        match chunk
            .constants
            .get(usize::try_from(index).map_err(|_| JsError::internal("constant out of range"))?)
            .ok_or_else(|| JsError::internal("constant index out of range"))?
        {
            Constant::Number(value) => Ok(Value::Number(*value)),
            Constant::String(units) => Ok(Value::String(JsString::from_utf16(units))),
            Constant::Boolean(value) => Ok(Value::Boolean(*value)),
            Constant::Null => Ok(Value::Null),
            Constant::Undefined => Ok(Value::Undefined),
            Constant::BigInt(limbs) => {
                // The constant pool stores the compiler-parsed base-2^32
                // limbs; `from_slice` normalises a zero magnitude to NoSign so
                // BigInt equality/boolean coercion see the canonical zero.
                Ok(Value::BigInt(Value::big_int(BigInt::from_slice(
                    Sign::Plus,
                    limbs,
                ))))
            }
        }
    }

    fn constant_string(&self, index: u32) -> Result<JsString, JsError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| JsError::internal("constant without frame"))?;
        let chunk = frame
            .program
            .functions
            .get(frame.function as usize)
            .ok_or_else(|| JsError::internal("function index out of range"))?;
        match chunk
            .constants
            .get(usize::try_from(index).map_err(|_| JsError::internal("constant out of range"))?)
            .ok_or_else(|| JsError::internal("constant index out of range"))?
        {
            Constant::String(units) => Ok(JsString::from_utf16(units)),
            _ => Err(JsError::internal("constant is not a string")),
        }
    }

    /// @trace REQ-BAOJS-011 `MakeFunction` body shared by the interpreter arm
    /// and the native `jit_helper_make_function` path: builds the closure for
    /// `function` of the current frame's program (realm, upvalue sources,
    /// non-arrow `prototype` object with its `constructor` back-link).
    fn make_function_value(&mut self, function: u32) -> Result<Value, JsError> {
        self.maybe_collect_garbage();
        // The created closure belongs to the frame's program, not to the VM's
        // entry script: a function may be invoked from another script of the
        // same realm.
        let program = self
            .frames
            .last()
            .map(|frame| frame.program.clone())
            .ok_or_else(|| JsError::internal("MakeFunction without frame"))?;
        // @trace REQ-PURE-015 the closure captures the cells named by its
        // chunk's upvalue source list from the creating frame.
        // @trace REQ-BAOJS-038 arrow functions are not constructible (§9.2.3):
        // no prototype object, IsConstructor false.
        let chunk = program
            .functions
            .get(function as usize)
            .ok_or_else(|| JsError::internal("function index out of range"))?;
        let is_arrow = chunk.is_arrow;
        let sources = chunk.upvalues.clone();
        let upvalues = self.collect_upvalues(&sources)?;
        let value = Value::Function(JsFunction::user(program, function, None, upvalues));
        if let Value::Function(created) = &value {
            created.set_realm(Some(self.globals.clone()));
            created.set_object_proto(Some(self.function_prototype.clone()));
            if !is_arrow {
                // Every ordinary function carries a fresh `prototype` object
                // whose `constructor` links back to the function. The pair is
                // an `Rc` cycle, exactly like ECMAScript's own
                // function/prototype pair. @trace REQ-PURE-015
                let prototype_object =
                    JsObject::new_with_prototype(Some(self.object_prototype.clone()));
                crate::gc::register_object(&prototype_object);
                define_with_attributes(
                    &prototype_object,
                    "constructor",
                    Value::Function(created.clone()),
                    PropertyAttributes::builtin(),
                );
                created.define_property_with_attributes(
                    "prototype",
                    Value::Object(prototype_object),
                    PropertyAttributes {
                        writable: true,
                        enumerable: false,
                        configurable: false,
                    },
                );
            }
        }
        Ok(value)
    }

    fn binary(&mut self, op: BinaryOp, left: Value, right: Value) -> Result<Value, JsError> {
        use BinaryOp as Op;
        match op {
            Op::Add => self.add(&left, &right),
            Op::StrictEq => Ok(Value::Boolean(left.strict_equals(&right))),
            Op::StrictNe => Ok(Value::Boolean(!left.strict_equals(&right))),
            Op::Equal => Ok(Value::Boolean(self.abstract_equals(&left, &right)?)),
            Op::NotEqual => Ok(Value::Boolean(!self.abstract_equals(&left, &right)?)),
            Op::Less => Ok(Value::Boolean(self.less_than(&left, &right)?)),
            Op::LessEq => Ok(Value::Boolean(self.less_equal(&left, &right)?)),
            Op::Greater => Ok(Value::Boolean(self.less_than(&right, &left)?)),
            Op::GreaterEq => Ok(Value::Boolean(self.greater_equal(&left, &right)?)),
            Op::Sub
            | Op::Mul
            | Op::Div
            | Op::Rem
            | Op::Pow
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr => {
                let (left, right) = self.numeric_pair(&left, &right)?;
                match (left, right) {
                    (Numeric::BigInt(left), Numeric::BigInt(right)) => {
                        bigint_binary(op, &left, &right)
                    }
                    (Numeric::Number(left), Numeric::Number(right)) => {
                        number_binary(op, left, right)
                    }
                    (Numeric::BigInt(_), _) | (_, Numeric::BigInt(_)) => {
                        // unreachable: numeric_pair rejects mixed operands
                        unreachable!("numeric_pair rejects mixed operands")
                    }
                }
            }
        }
    }

    fn unary(&mut self, op: UnaryOp, value: Value) -> Result<Value, JsError> {
        use UnaryOp as Op;
        match op {
            Op::Plus => match self.to_numeric(&value)? {
                Numeric::BigInt(_) => Err(JsError::type_error(
                    "Cannot convert a BigInt value to a number",
                )),
                Numeric::Number(number) => Ok(Value::Number(number)),
            },
            Op::Minus => match self.to_numeric(&value)? {
                Numeric::BigInt(value) => Ok(Value::BigInt(Rc::new(-value.as_ref()))),
                Numeric::Number(number) => Ok(Value::Number(-number)),
            },
            Op::Not => Ok(Value::Boolean(!value.to_boolean())),
            Op::BitNot => match self.to_numeric(&value)? {
                Numeric::BigInt(value) => Ok(Value::BigInt(Rc::new(!value.as_ref()))),
                Numeric::Number(number) => Ok(Value::Number(f64::from(!number::to_int32(number)))),
            },
            Op::TypeOf => Ok(Value::String(JsString::from_str(value.type_of()))),
            Op::Void => Ok(Value::Undefined),
        }
    }
}

/// @trace REQ-BAOJS-011 whether `chunk` may run on the native fast-call path
/// (`Vm::jit_compile_for_call` / `Vm::run_jit_fast_call_slots`): structural gate
/// passes, no cell locals, ordinary function shape (not arrow / async /
/// generator, no handlers, no arguments object) and every instruction is
/// `Native` — a deopt point would hand a half-executed native call to the
/// interpreter, which has no equivalent reconstructed frame contract for
/// loop-internal resume; fast-call chunks run entirely native. `InitReg` /
/// `ResetLexical` are excluded too: their helpers set the initialized flag
/// through `Vm::frames.last()`, which is the caller frame during a fast call
/// (the callee has no interpreter frame until a deopt reconstructs one).
#[cfg(feature = "jit")]
fn chunk_fast_call_eligible(chunk: &baojs_bytecode::Chunk) -> bool {
    use baojs_bytecode::Instruction;
    if crate::jit::cfg::structural_ok(chunk).is_err() {
        return false;
    }
    if chunk.is_arrow
        || chunk.is_async
        || chunk.generator_state_slot.is_some()
        || !chunk.handlers.is_empty()
        || chunk.arguments_slot.is_some()
    {
        return false;
    }
    if chunk.locals.iter().any(|local| local.cell) {
        return false;
    }
    if chunk.instructions.iter().any(|instruction| {
        matches!(
            instruction,
            Instruction::LoadThis { .. }
                | Instruction::LoadSelf { .. }
                | Instruction::LoadNewTarget { .. }
                | Instruction::LoadArg { .. }
                | Instruction::ArgCount { .. }
                | Instruction::RestArgs { .. }
                | Instruction::FreshCell { .. }
                | Instruction::InitReg { .. }
                | Instruction::ResetLexical { .. }
                | Instruction::GeneratorCreate { .. }
                | Instruction::Yield { .. }
                | Instruction::Await { .. }
                | Instruction::TryPush { .. }
                | Instruction::TryPop
                | Instruction::Throw { .. }
        )
    }) {
        return false;
    }
    match crate::jit::cfg::analyze(chunk) {
        Ok(analysis) => analysis.blocks.iter().all(|block| {
            (block.start..block.end)
                .all(|pc| analysis.action.get(pc) == Some(&crate::jit::cfg::StepAction::Native))
        }),
        Err(_) => false,
    }
}

/// GC root enumeration (REQ-PURE-015 GC v1). Every slot that can hold a heap
/// value is reported: frame registers, per-slot cells, captured upvalue cells,
/// the self cell/value, `this`, the retained argument list, the constructed
/// instance, the deferred call and the realm-level objects. Cells are reported
/// as cells so a captured binding keeps its own node alive.
/// @trace REQ-PURE-015
impl crate::gc::GcRoot for Vm {
    fn enumerate_roots(&self, visitor: &mut dyn crate::gc::RootVisitor) {
        visitor.visit_object(&self.globals);
        visitor.visit_object(&self.object_prototype);
        visitor.visit_object(&self.function_prototype);
        visitor.visit_object(&self.array_prototype);
        // @trace REQ-BAOJS-039 the captured %Array.prototype.values%
        // intrinsic is a realm root; every arguments object's @@iterator
        // property points at it.
        visitor.visit_value(&self.array_iterator_intrinsic);
        visitor.visit_object(&self.generator_prototype);
        visitor.visit_object(&self.iterator_prototype);
        // @trace REQ-BAOJS-002 lazy Array/String iterator prototypes are
        // realm roots, exactly like the generator intrinsics above.
        visitor.visit_object(&self.array_iterator_prototype);
        visitor.visit_object(&self.string_iterator_prototype);
        for frame in &self.frames {
            for value in &frame.registers {
                visitor.visit_value(value);
            }
            for cell in frame.cells.iter().flatten() {
                visitor.visit_cell(cell);
            }
            for cell in &frame.upvalues {
                visitor.visit_cell(cell);
            }
            if let Some(cell) = &frame.self_cell {
                visitor.visit_cell(cell);
            }
            if let Some(value) = &frame.self_value {
                visitor.visit_value(value);
            }
            if let Some(value) = &frame.this_value {
                visitor.visit_value(value);
            }
            // @trace REQ-BAOJS-038 the shared `this` binding cell is a root.
            // Arrow frames reuse the creating frame's cell, and a later
            // `super()` binding writes through it, so the cell (and the value
            // it holds) must be reachable for every live frame.
            visitor.visit_cell(&frame.this_cell);
            for value in &frame.arguments {
                visitor.visit_value(value);
            }
            if let Some(object) = &frame.constructing {
                visitor.visit_object(object);
            }
        }
        // @trace REQ-PURE-015 AC11 suspended generator frames are roots:
        // their parked registers/cells/upvalues keep every live binding alive
        // exactly like an executing frame. The record owner is weak and is
        // deliberately not visited (it must stay collectible).
        for entry in &self.generators {
            let Some(record) = entry else { continue };
            for value in &record.arguments {
                visitor.visit_value(value);
            }
            // @trace REQ-PURE-015 AC11 values produced through the iterator
            // face stay reachable until the pattern consuming them finishes.
            for value in &record.buffer {
                visitor.visit_value(value);
            }
            for cell in &record.upvalues {
                visitor.visit_cell(cell);
            }
            if let Some(value) = &record.self_value {
                visitor.visit_value(value);
            }
            if let Some(value) = &record.this_value {
                visitor.visit_value(value);
            }
            if let Some(frame) = &record.frame {
                for value in &frame.registers {
                    visitor.visit_value(value);
                }
                for cell in frame.cells.iter().flatten() {
                    visitor.visit_cell(cell);
                }
                for cell in &frame.upvalues {
                    visitor.visit_cell(cell);
                }
                if let Some(cell) = &frame.self_cell {
                    visitor.visit_cell(cell);
                }
                if let Some(value) = &frame.self_value {
                    visitor.visit_value(value);
                }
                if let Some(value) = &frame.this_value {
                    visitor.visit_value(value);
                }
                // @trace REQ-BAOJS-038 the parked frame's shared `this` cell
                // is a root exactly like an executing frame's.
                visitor.visit_cell(&frame.this_cell);
                for value in &frame.arguments {
                    visitor.visit_value(value);
                }
                if let Some(object) = &frame.constructing {
                    visitor.visit_object(object);
                }
            }
        }
        if let Some(value) = &self.pending_yield {
            visitor.visit_value(value);
        }
        if let Some(value) = &self.pending_resume_throw {
            visitor.visit_value(value);
        }
        // @trace REQ-BAOJS-028 the active native construction context holds
        // its explicit [[NewTarget]] strongly while the constructor runs.
        if let Some(value) = &self.current_new_target {
            visitor.visit_value(value);
        }
        // @trace REQ-BAOJS-037 the single Get(NewTarget, "prototype") result and
        // the active native callee are strong roots for the same duration.
        if let Some(value) = &self.current_new_target_prototype {
            visitor.visit_value(value);
        }
        if let Some(function) = &self.current_native_callee {
            visitor.visit_function(function);
        }
        if let Some(deferred) = &self.deferred {
            for value in &deferred.arguments {
                visitor.visit_value(value);
            }
            if let Some(value) = &deferred.this_value {
                visitor.visit_value(value);
            }
            if let Some(value) = &deferred.self_value {
                visitor.visit_value(value);
            }
            for cell in &deferred.upvalues {
                visitor.visit_cell(cell);
            }
        }
        // @trace REQ-BAOJS-001 D2 promise records, parked async frames and the
        // microtask queue hold the values their settlement/continuation needs.
        visitor.visit_object(&self.promise_prototype);
        // @trace REQ-BAOJS-038 parked async frames share the same `this` cell
        // model as executing frames; `promise::visit_frame` (outside this
        // file) predates the cell, so the cell visit is reported here for
        // every live suspension.
        for suspension in self.async_suspensions.iter().flatten() {
            visitor.visit_cell(&suspension.frame.this_cell);
        }
        // @trace REQ-BAOJS-011 native fast-call frames hold owned Values in
        // pooled register arrays; visit every register so a collection never
        // frees a heap node still reachable from native code.
        #[cfg(feature = "jit")]
        if let Some(jit) = &self.jit {
            for registers in &jit.active_frames {
                for value in registers {
                    visitor.visit_value(value);
                }
            }
        }
        self.visit_promise_roots(visitor);
    }
}

/// @trace REQ-PURE-015 the two numeric types of the language, used by the
/// additive, multiplicative, bitwise and shift operators.
pub(crate) enum Numeric {
    Number(f64),
    BigInt(BigIntRef),
}

/// @trace REQ-PURE-015 binary numeric operators over two `f64` values
/// (`ToNumeric` already ran). The shift family uses the low five bits of the
/// right operand; `>>>` is Number-only (BigInt rejects it in `bigint_binary`).
fn number_binary(op: BinaryOp, left: f64, right: f64) -> Result<Value, JsError> {
    use BinaryOp as Op;
    Ok(match op {
        Op::Sub => Value::Number(left - right),
        Op::Mul => Value::Number(left * right),
        Op::Div => Value::Number(left / right),
        Op::Rem => Value::Number(left % right),
        Op::Pow => Value::Number(power(left, right)),
        Op::BitAnd => Value::Number(f64::from(number::to_int32(left) & number::to_int32(right))),
        Op::BitOr => Value::Number(f64::from(number::to_int32(left) | number::to_int32(right))),
        Op::BitXor => Value::Number(f64::from(number::to_int32(left) ^ number::to_int32(right))),
        Op::Shl => {
            let value = number::to_int32(left);
            let shift = number::to_uint32(right) & 31;
            Value::Number(f64::from(value.wrapping_shl(shift)))
        }
        Op::Shr => {
            let value = number::to_int32(left);
            let shift = number::to_uint32(right) & 31;
            Value::Number(f64::from(value.wrapping_shr(shift)))
        }
        Op::UShr => {
            let value = number::to_uint32(left);
            let shift = number::to_uint32(right) & 31;
            Value::Number(f64::from(value >> shift))
        }
        _ => unreachable!("number_binary only handles numeric operators"),
    })
}

/// @trace REQ-PURE-015 binary numeric operators over two BigInts
/// (§6.1.6.2): exact arithmetic, `RangeError` on division by zero, negative
/// exponents rejected, `>>>` rejected (BigInt has no unsigned shift), and
/// shift counts follow the BigInt convention that a negative count reverses
/// the direction.
fn bigint_binary(op: BinaryOp, left: &BigInt, right: &BigInt) -> Result<Value, JsError> {
    use BinaryOp as Op;
    Ok(match op {
        Op::Sub => Value::BigInt(Rc::new(left - right)),
        Op::Mul => Value::BigInt(Rc::new(left * right)),
        Op::Div => {
            if right.sign() == Sign::NoSign {
                return Err(JsError::range("Division by zero"));
            }
            Value::BigInt(Rc::new(left / right))
        }
        Op::Rem => {
            if right.sign() == Sign::NoSign {
                return Err(JsError::range("Division by zero"));
            }
            Value::BigInt(Rc::new(left % right))
        }
        Op::Pow => Value::BigInt(Rc::new(bigint_pow(left, right)?)),
        Op::BitAnd => Value::BigInt(Rc::new(left & right)),
        Op::BitOr => Value::BigInt(Rc::new(left | right)),
        Op::BitXor => Value::BigInt(Rc::new(left ^ right)),
        Op::Shl | Op::Shr => Value::BigInt(Rc::new(bigint_shift(op, left, right)?)),
        Op::UShr => {
            return Err(JsError::type_error(
                "BigInts have no unsigned right shift, use >> instead",
            ));
        }
        _ => unreachable!("bigint_binary only handles numeric operators"),
    })
}

/// @trace REQ-PURE-015 `BigInt` exponentiation: the exponent must be a
/// non-negative BigInt; a zero base yields zero for a positive exponent and
/// one for `0n ** 0n`. A result beyond `MAX_BIGINT_BITS` is a `RangeError`
/// (the same engine capacity class other engines enforce), never an
/// allocation that can exhaust the host.
fn bigint_pow(base: &BigInt, exponent: &BigInt) -> Result<BigInt, JsError> {
    if exponent.sign() == Sign::Minus {
        return Err(JsError::range("Exponent must be non-negative"));
    }
    if exponent.sign() == Sign::NoSign {
        return Ok(BigInt::from(1));
    }
    if base.sign() == Sign::NoSign {
        return Ok(BigInt::ZERO);
    }
    let magnitude = |value: &BigInt| -> Option<u64> {
        let mut digits = value.to_u64_digits().1;
        match digits.as_mut_slice() {
            [] => Some(0),
            [value] => Some(*value),
            _ => None,
        }
    };
    if base == &BigInt::from(1) {
        return Ok(BigInt::from(1));
    }
    if base == &BigInt::from(-1) {
        return Ok(if exponent.bit(0) {
            BigInt::from(-1)
        } else {
            BigInt::from(1)
        });
    }
    let Some(exp) = magnitude(exponent) else {
        return Err(JsError::range("Maximum BigInt size exceeded"));
    };
    if exp > number::MAX_BIGINT_BITS || base.bits().saturating_mul(exp) > number::MAX_BIGINT_BITS {
        return Err(JsError::range("Maximum BigInt size exceeded"));
    }
    let exp = u32::try_from(exp).map_err(|_| JsError::range("Maximum BigInt size exceeded"))?;
    Ok(base.pow(exp))
}

/// @trace REQ-PURE-015 BigInt shift operators: a negative count reverses the
/// direction (`<<` with a negative count shifts right, and vice versa); a
/// left-shift result beyond `MAX_BIGINT_BITS` is a `RangeError`, while a right
/// shift larger than any possible magnitude yields the sign fill (`0n` or
/// `-1n`).
fn bigint_shift(op: BinaryOp, left: &BigInt, right: &BigInt) -> Result<BigInt, JsError> {
    if left.sign() == Sign::NoSign {
        return Ok(BigInt::ZERO);
    }
    let negative = right.sign() == Sign::Minus;
    let magnitude = if negative {
        -right.clone()
    } else {
        right.clone()
    };
    let mut digits = magnitude.to_u64_digits().1;
    let shift = match digits.as_mut_slice() {
        [] => 0u64,
        [value] => *value,
        _ => u64::MAX,
    };
    let shift_left = match op {
        BinaryOp::Shl => !negative,
        BinaryOp::Shr => negative,
        _ => unreachable!("bigint_shift only handles << and >>"),
    };
    if shift > number::MAX_BIGINT_BITS {
        return if shift_left {
            Err(JsError::range("Maximum BigInt size exceeded"))
        } else {
            Ok(if left.sign() == Sign::Minus {
                BigInt::from(-1)
            } else {
                BigInt::ZERO
            })
        };
    }
    if shift_left && left.bits().saturating_add(shift) > number::MAX_BIGINT_BITS {
        return Err(JsError::range("Maximum BigInt size exceeded"));
    }
    Ok(if shift_left {
        left << shift
    } else {
        left >> shift
    })
}

fn power(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() {
        return f64::NAN;
    }
    if exponent == 0.0 {
        return 1.0;
    }
    if base.is_nan() {
        return f64::NAN;
    }
    if base.abs() == 1.0 && exponent.is_infinite() {
        return f64::NAN;
    }
    base.powf(exponent)
}

// ---------------------------------------------------------------------------
// @trace REQ-PURE-015 P2 semantics helpers: iteration snapshots, rest
// parameters, destructuring extraction and object-rest copying. The engine
// has no `Symbol.iterator` surface, so iteration is materialised eagerly; the
// snapshot order is integer indices ascending followed by string keys in
// UTF-16 order (the object model does not retain insertion order).
// ---------------------------------------------------------------------------

/// @trace REQ-PURE-015 own enumerable string keys in iteration order.
fn own_enumerable_keys(value: &Value) -> Result<Vec<JsString>, JsError> {
    let mut indices = Vec::new();
    let mut names = Vec::new();
    collect_own_keys(value, &mut indices, &mut names)?;
    indices.sort_unstable();
    indices.dedup();
    names.sort_by(|left, right| left.as_utf16().cmp(right.as_utf16()));
    let mut keys = Vec::with_capacity(indices.len() + names.len());
    for index in indices {
        keys.push(JsString::from_str(&index.to_string()));
    }
    keys.extend(names);
    Ok(keys)
}

fn collect_own_keys(
    value: &Value,
    indices: &mut Vec<u32>,
    names: &mut Vec<JsString>,
) -> Result<(), JsError> {
    match value {
        Value::Object(object) => {
            collect_object_keys(object, indices, names);
            Ok(())
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            collect_object_keys(&object, indices, names);
            Ok(())
        }
        Value::Function(function) => {
            let properties = function.properties.borrow();
            let accessors = function.accessors.borrow();
            let attributes = function.attributes.borrow();
            for key in properties.keys().chain(accessors.keys()) {
                match key {
                    PropertyKey::Index(index) => indices.push(*index),
                    PropertyKey::Name(name) => {
                        if name.as_utf16() != &b"prototype".map(u16::from)[..]
                            && attributes
                                .get(key)
                                .is_none_or(|attributes| attributes.enumerable)
                        {
                            names.push(name.clone());
                        }
                    }
                    // @trace REQ-BAOJS-002 for-in never yields Symbol keys.
                    PropertyKey::Symbol(_) => {}
                }
            }
            Ok(())
        }
        Value::String(text) => {
            for index in 0..text.len() {
                indices.push(index as u32);
            }
            Ok(())
        }
        // @trace REQ-BAOJS-002 primitives (Symbol included) have no own keys.
        _ => Ok(()),
    }
}

fn collect_object_keys(object: &ObjectRef, indices: &mut Vec<u32>, names: &mut Vec<JsString>) {
    let borrowed = object.borrow();
    match &borrowed.kind {
        ObjectKind::Array(elements) => {
            for (index, element) in elements.iter().enumerate() {
                if element.is_some() {
                    indices.push(index as u32);
                }
            }
            for key in borrowed.properties.keys().chain(borrowed.accessors.keys()) {
                match key {
                    PropertyKey::Index(index) => indices.push(*index),
                    PropertyKey::Name(name) => {
                        if enumerable_property(&borrowed, key) {
                            names.push(name.clone());
                        }
                    }
                    PropertyKey::Symbol(_) => {}
                }
            }
        }
        ObjectKind::Arguments { values, .. } => {
            for index in 0..values.len() {
                indices.push(index as u32);
            }
            for key in borrowed.properties.keys().chain(borrowed.accessors.keys()) {
                match key {
                    PropertyKey::Index(index) => indices.push(*index),
                    PropertyKey::Name(name) => {
                        if !is_length_name(name) && enumerable_property(&borrowed, key) {
                            names.push(name.clone());
                        }
                    }
                    PropertyKey::Symbol(_) => {}
                }
            }
        }
        ObjectKind::Ordinary | ObjectKind::HostApi => {
            for key in borrowed.properties.keys().chain(borrowed.accessors.keys()) {
                match key {
                    PropertyKey::Index(index) => indices.push(*index),
                    PropertyKey::Name(name) => {
                        if enumerable_property(&borrowed, key) {
                            names.push(name.clone());
                        }
                    }
                    PropertyKey::Symbol(_) => {}
                }
            }
        }
    }
}

fn is_length_name(name: &JsString) -> bool {
    name.as_utf16() == &b"length".map(u16::from)[..]
}

fn enumerable_property(object: &JsObject, key: &PropertyKey) -> bool {
    object
        .attributes
        .get(key)
        .map_or(true, |attributes| attributes.enumerable)
}

/// @trace REQ-PURE-015 `for (x of source)` values. The array arm reads each
/// index through the ordinary `Get` of §23.1.5.2.1 step 14
/// (`elementValue = Get(array, elementKey)`), so an in-bounds hole follows the
/// [[Prototype]] chain and an inherited index value is produced. Strings
/// iterate code points; every other receiver is not iterable. The eager
/// snapshot is the whole iteration (there is no iterator protocol in this
/// slice).
fn iteration_values(vm: &mut Vm, value: &Value) -> Result<Vec<Value>, JsError> {
    match value {
        Value::Object(object) => {
            // @trace REQ-PURE-015 AC11 generator consumption: for-of drains
            // the remaining values through the iterator protocol. Values a
            // previous pattern already consumed are excluded (the
            // generator has exactly one iterator).
            if let Some(slot) = vm.generator_record_slot(object) {
                let entry = vm
                    .generators
                    .get(slot)
                    .and_then(Option::as_ref)
                    .map(|record| record.buffer.len())
                    .unwrap_or(0);
                loop {
                    let finished = vm
                        .generators
                        .get(slot)
                        .and_then(Option::as_ref)
                        .map(|record| record.finished)
                        .unwrap_or(true);
                    if finished {
                        break;
                    }
                    if vm.generator_step(object)?.is_none() {
                        break;
                    }
                }
                let record = vm
                    .generators
                    .get(slot)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| JsError::internal("generator record vanished"))?;
                return Ok(record.buffer.get(entry..).unwrap_or(&[]).to_vec());
            }
            let length = {
                let borrowed = object.borrow();
                match &borrowed.kind {
                    ObjectKind::Array(elements) => elements.len(),
                    ObjectKind::Arguments { values, .. } => return Ok(values.clone()),
                    _ => {
                        return Err(JsError::type_error(format!(
                            "{} is not iterable",
                            Value::Object(object.clone()).type_of()
                        )));
                    }
                }
            };
            array_index_get(object, 0, length)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            iteration_values(vm, &Value::Object(object))
        }
        Value::String(text) => {
            let units = text.as_utf16();
            let mut values = Vec::with_capacity(units.len());
            let mut index = 0;
            while index < units.len() {
                let first = units[index];
                let is_pair = (0xd800..=0xdbff).contains(&first)
                    && units
                        .get(index + 1)
                        .is_some_and(|second| (0xdc00..=0xdfff).contains(second));
                if is_pair {
                    values.push(Value::String(JsString::from_utf16(
                        &units[index..index + 2],
                    )));
                    index += 2;
                } else {
                    values.push(Value::String(JsString::from_code_unit(first)));
                    index += 1;
                }
            }
            Ok(values)
        }
        Value::Undefined | Value::Null => Err(JsError::type_error("value is not iterable")),
        other => Err(JsError::type_error(format!(
            "{} is not iterable",
            other.type_of()
        ))),
    }
}

/// @trace REQ-PURE-015 array-pattern element read. The array arm reads the
/// index through the ordinary `Get` (§13.3.3.5 Runtime Semantics step 5.d /
/// §23.1.5.2.1 step 14), so an in-bounds hole follows the [[Prototype]] chain;
/// the arguments object reads its mapped cell or argument snapshot (the
/// parameters it actually received); a string yields its code unit.
fn destructure_element(vm: &mut Vm, value: &Value, index: usize) -> Result<Value, JsError> {
    match value {
        Value::Object(object) => {
            // @trace REQ-PURE-015 AC11 array patterns consume one `next()`
            // per element: the generator advances to `index` and the value
            // protocol observes is returned (undefined once done).
            if vm.generator_record_slot(object).is_some() {
                return vm.generator_element(object, index);
            }
            // The RefCell borrow never outlives this scope: `get_property`
            // below re-enters the same cell, so holding it across the call
            // would be a `BorrowError` at run time.
            enum Kind {
                Array(usize),
                Arguments,
                NotIterable,
            }
            let kind = {
                let borrowed = object.borrow();
                match &borrowed.kind {
                    ObjectKind::Array(elements) => Kind::Array(elements.len()),
                    ObjectKind::Arguments { .. } => Kind::Arguments,
                    _ => Kind::NotIterable,
                }
            };
            match kind {
                Kind::Array(length) => {
                    // An index beyond `length` is the iterator's "done" case
                    // (§23.1.5.2.1 step 14 never runs): the pattern element is
                    // `undefined` and no prototype lookup happens. An in-bounds
                    // index — a hole included — is an ordinary `Get` and follows
                    // the [[Prototype]] chain.
                    if index >= length {
                        return Ok(Value::Undefined);
                    }
                    let key = PropertyKey::Index(
                        u32::try_from(index).map_err(|_| JsError::range("index overflow"))?,
                    );
                    Value::Object(object.clone()).get_property(&key)
                }
                Kind::Arguments => {
                    let borrowed = object.borrow();
                    if let ObjectKind::Arguments { values, mapped } = &borrowed.kind {
                        if let Some(Some(cell)) = mapped.get(index) {
                            return Ok(cell.borrow().value.clone());
                        }
                        return Ok(values.get(index).cloned().unwrap_or(Value::Undefined));
                    }
                    Err(JsError::internal(
                        "the arguments element read lost its object kind",
                    ))
                }
                Kind::NotIterable => Err(JsError::type_error("value is not iterable")),
            }
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            destructure_element(vm, &Value::Object(object), index)
        }
        Value::String(text) => Ok(text
            .as_utf16()
            .get(index)
            .map(|unit| Value::String(JsString::from_code_unit(*unit)))
            .unwrap_or(Value::Undefined)),
        Value::Undefined | Value::Null => Err(JsError::type_error("value is not iterable")),
        other => Err(JsError::type_error(format!(
            "{} is not iterable",
            other.type_of()
        ))),
    }
}

/// @trace REQ-PURE-015 reads array indices `start..length` through the
/// ordinary `Get` of §23.1.5.2.1 step 14 (`Get(array, ToString(index))`), so
/// an in-bounds hole follows the [[Prototype]] chain and an inherited index
/// value is produced. Out-of-range indices are never requested: the caller
/// bounds the range with the array's own `length`.
fn array_index_get(object: &ObjectRef, start: usize, length: usize) -> Result<Vec<Value>, JsError> {
    let mut values = Vec::with_capacity(length.saturating_sub(start));
    for index in start..length {
        let key = PropertyKey::Index(
            u32::try_from(index).map_err(|_| JsError::range("array index overflow"))?,
        );
        values.push(Value::Object(object.clone()).get_property(&key)?);
    }
    Ok(values)
}

/// @trace REQ-PURE-015 array-pattern rest element values from `start`.
fn array_rest_values(vm: &mut Vm, value: &Value, start: usize) -> Result<Vec<Value>, JsError> {
    match value {
        Value::Object(object) => {
            // @trace REQ-PURE-015 AC11 a rest element drains the iterator:
            // every value from `start` onwards is collected.
            if vm.generator_record_slot(object).is_some() {
                return vm.generator_rest(object, start);
            }
            let length = {
                let borrowed = object.borrow();
                match &borrowed.kind {
                    ObjectKind::Array(elements) => elements.len(),
                    ObjectKind::Arguments { values, .. } => {
                        return Ok(values.get(start..).unwrap_or(&[]).to_vec());
                    }
                    _ => {
                        return Err(JsError::type_error("value is not iterable"));
                    }
                }
            };
            array_index_get(object, start, length)
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            array_rest_values(vm, &Value::Object(object), start)
        }
        Value::String(text) => Ok(text
            .as_utf16()
            .iter()
            .skip(start)
            .map(|unit| Value::String(JsString::from_code_unit(*unit)))
            .collect()),
        Value::Undefined | Value::Null => Err(JsError::type_error("value is not iterable")),
        other => Err(JsError::type_error(format!(
            "{} is not iterable",
            other.type_of()
        ))),
    }
}

/// @trace REQ-PURE-015 collects the property keys listed in the compiler-built
/// exclusion array of an object-rest element.
fn collect_excluded_keys(value: &Value, keys: &mut Vec<PropertyKey>) -> Result<(), JsError> {
    let object = match value {
        Value::Object(object) => Some(object.clone()),
        Value::WeakObject(weak) => weak.upgrade(),
        _ => None,
    };
    if let Some(object) = object {
        let borrowed = object.borrow();
        if let ObjectKind::Array(elements) = &borrowed.kind {
            for element in elements.iter().flatten() {
                keys.push(element.to_property_key()?);
            }
        }
    }
    Ok(())
}

/// @trace REQ-PURE-015 object-pattern rest: a fresh object with the own
/// enumerable properties of `source` whose keys are not excluded.
fn object_rest(
    value: &Value,
    excluded: &[PropertyKey],
    prototype: &ObjectRef,
) -> Result<ObjectRef, JsError> {
    let mut entries: Vec<(PropertyKey, Value)> = Vec::new();
    match value {
        Value::Undefined | Value::Null => {
            return Err(JsError::type_error("cannot destructure null or undefined"));
        }
        Value::Object(object) => {
            let borrowed = object.borrow();
            match &borrowed.kind {
                ObjectKind::Array(elements) => {
                    for (index, element) in elements.iter().enumerate() {
                        if let Some(element) = element {
                            entries.push((PropertyKey::Index(index as u32), element.clone()));
                        }
                    }
                    for (key, property) in borrowed.data_pairs() {
                        if let PropertyKey::Name(_) | PropertyKey::Symbol(_) = &key
                            && enumerable_property(&borrowed, &key)
                        {
                            entries.push((key.clone(), property.clone()));
                        }
                    }
                }
                ObjectKind::Arguments { values, .. } => {
                    for (index, argument) in values.iter().enumerate() {
                        entries.push((PropertyKey::Index(index as u32), argument.clone()));
                    }
                    for (key, property) in borrowed.data_pairs() {
                        if let PropertyKey::Name(name) = &key
                            && !is_length_name(name)
                            && enumerable_property(&borrowed, &key)
                        {
                            entries.push((key.clone(), property.clone()));
                        }
                    }
                }
                ObjectKind::Ordinary | ObjectKind::HostApi => {
                    collect_object_entries(&borrowed, &mut entries);
                }
            }
        }
        Value::WeakObject(weak) => {
            let object = weak
                .upgrade()
                .ok_or_else(|| JsError::internal("weak global reference is dead"))?;
            return object_rest(&Value::Object(object), excluded, prototype);
        }
        Value::Function(function) => {
            let properties = function.properties.borrow();
            for (key, property) in properties.iter() {
                let is_prototype = match key {
                    PropertyKey::Name(name) => name.as_utf16() == &b"prototype".map(u16::from)[..],
                    PropertyKey::Index(_) => false,
                    PropertyKey::Symbol(_) => false,
                };
                if !is_prototype {
                    entries.push((key.clone(), property.clone()));
                }
            }
        }
        Value::String(text) => {
            for (index, unit) in text.as_utf16().iter().enumerate() {
                entries.push((
                    PropertyKey::Index(index as u32),
                    Value::String(JsString::from_code_unit(*unit)),
                ));
            }
        }
        // @trace REQ-BAOJS-002 primitives have no own enumerable properties.
        Value::Number(_) | Value::Boolean(_) | Value::BigInt(_) | Value::Symbol(_) => {}
    }
    let mut keys = Vec::with_capacity(entries.len());
    let mut values = Vec::with_capacity(entries.len());
    for (key, property) in entries {
        if !excluded.contains(&key) {
            keys.push(key);
            values.push(property);
        }
    }
    // Integer keys ascend, then string keys in UTF-16 order.
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|left, right| match (&keys[*left], &keys[*right]) {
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
    });
    let object = JsObject::new_with_prototype(Some(prototype.clone()));
    // @trace REQ-PURE-015 GC v1: the object-rest result is a node.
    crate::gc::register_object(&object);
    for index in order {
        object
            .borrow_mut()
            .define_ordinary_data_entry(keys[index].clone(), values[index].clone());
    }
    Ok(object)
}

fn collect_object_entries(object: &JsObject, entries: &mut Vec<(PropertyKey, Value)>) {
    let mut indices = Vec::new();
    let mut names = Vec::new();
    for (key, property) in object.data_pairs() {
        if !enumerable_property(object, &key) {
            continue;
        }
        match key {
            PropertyKey::Index(index) => indices.push((index, property.clone())),
            PropertyKey::Name(name) => names.push((name.clone(), property.clone())),
            // @trace REQ-BAOJS-002 object-rest copies enumerable string keys.
            PropertyKey::Symbol(_) => {}
        }
    }
    indices.sort_by_key(|(index, _)| *index);
    names.sort_by(|left, right| left.0.as_utf16().cmp(right.0.as_utf16()));
    for (index, value) in indices {
        entries.push((PropertyKey::Index(index), value));
    }
    for (name, value) in names {
        entries.push((PropertyKey::Name(name), value));
    }
}

/// @trace REQ-PURE-015 builds a fresh array holding `values`.
fn array_from_values(values: Vec<Value>, prototype: &ObjectRef) -> Result<ObjectRef, JsError> {
    let length = u32::try_from(values.len())
        .map_err(|_| JsError::range("array length exceeds supported capacity"))?;
    let object = JsObject::try_new_array(length)?;
    // @trace REQ-PURE-015 GC v1: freshly materialised arrays are nodes.
    crate::gc::register_object(&object);
    {
        JsObject::assign_prototype(&object, Some(PrototypeValue::Object(prototype.clone())));
        let mut borrowed = object.borrow_mut();
        if let ObjectKind::Array(elements) = &mut borrowed.kind {
            for (slot, value) in elements.iter_mut().zip(values) {
                *slot = Some(value);
            }
        }
    }
    Ok(object)
}

/// @trace REQ-BAOJS-038 reads a spread argument array (built by the compiler's
/// `compile_spread_arguments`: `NewArray(0)` plus `DefineElem`/`AppendIterable`
/// writes, never holes) into the `Vec<Value>` a call/construct consumes. The
/// array's own `length` defines the count; each index is read through the
/// trap-aware `Get` so a hostile prototype-inherited element still surfaces as
/// its index value. The array is compiler-owned, so an out-of-range or
/// malformed shape is an internal invariant violation rather than a user error.
fn read_spread_array(args: &Value) -> Result<Vec<Value>, JsError> {
    let object = args
        .as_object()
        .ok_or_else(|| JsError::internal("spread argument carrier is not an array"))?;
    let length = {
        let borrowed = object.borrow();
        match &borrowed.kind {
            ObjectKind::Array(elements) => elements.len(),
            _ => return Err(JsError::internal("spread argument carrier is not an array")),
        }
    };
    let mut values = Vec::with_capacity(length);
    for index in 0..length {
        let key = PropertyKey::Index(
            u32::try_from(index).map_err(|_| JsError::range("argument index overflow"))?,
        );
        let value = object.borrow().get(&key).unwrap_or(Value::Undefined);
        values.push(value);
    }
    Ok(values)
}

/// @trace REQ-BAOJS-038 ES2018 §13.2.5.5/§13.2.5.6 CopyDataProperties for
/// object-literal spread (`{...source}`): copies every own enumerable property
/// (including Symbol keys) of `source` onto `target` in the specification's
/// own-key order (integer indices ascending, then string keys in insertion
/// order, then Symbol keys). The source is read through the trap-aware `Get`
/// so accessor getters and Proxy `get` traps run with `source` as receiver.
/// `target` is the object literal under construction (fresh, extensible,
/// ordinary prototype), so each copy is a `CreateDataPropertyOrThrow`-shaped
/// own data property write. `null`/`undefined` sources are handled by the
/// caller as no-ops; primitives (strings included) have their own enumerable
/// properties read through ToObject.
fn copy_data_properties(vm: &mut Vm, target: &Value, source: &Value) -> Result<(), JsError> {
    let target_object = target
        .as_object()
        .ok_or_else(|| JsError::internal("object spread target is not an object"))?;
    // §13.2.5.6 step 2: From = ToObject(source). For objects (including
    // functions and proxies) this is the value itself; strings carry their
    // index properties.
    let from = match source {
        Value::String(text) => {
            let prototype = vm.realm_primitive_prototype(source)?;
            let wrapper = JsObject::new_with_prototype(Some(prototype));
            crate::gc::register_object(&wrapper);
            crate::object::define_string_wrapper_properties(&wrapper, text);
            Value::Object(wrapper)
        }
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => source.clone(),
        Value::Number(_) | Value::Boolean(_) | Value::BigInt(_) | Value::Symbol(_) => {
            return Ok(());
        }
        Value::Undefined | Value::Null => return Ok(()),
    };
    let keys = own_spread_keys(vm, &from)?;
    for key in keys {
        let enumerable = source_own_enumerable(vm, &from, &key)?;
        if !enumerable {
            continue;
        }
        let value = vm.get_property_trap_aware(&from, &key)?;
        crate::gc::note_edge(target, &value);
        target_object.borrow_mut().set(key, value)?;
    }
    Ok(())
}

/// @trace REQ-BAOJS-038 §13.2.5.6 step 6.c.i: `from.[[GetOwnProperty]](key)`
/// enumerability test for CopyDataProperties. Ordinary sources read their
/// descriptor tables directly; a Proxy runs its `getOwnPropertyDescriptor`
/// trap and enforces the §9.5.5 invariants that constrain the answer.
fn source_own_enumerable(vm: &mut Vm, from: &Value, key: &PropertyKey) -> Result<bool, JsError> {
    crate::builtins::own_property_enumerable(vm, from, key)
}

/// @trace REQ-BAOJS-038 the direct `[[GetOwnProperty]]` enumerability read of
/// an ordinary source (object, array, arguments, function or string wrapper).
/// `false` when the key is not an own property.
fn ordinary_own_enumerable(from: &Value, key: &PropertyKey) -> bool {
    match from {
        Value::Object(object) => {
            let borrowed = object.borrow();
            if borrowed.accessors.contains_key(key) {
                return borrowed
                    .attributes
                    .get(key)
                    .is_none_or(|attributes| attributes.enumerable);
            }
            if crate::object::is_internal_property_key(key) {
                return false;
            }
            match &borrowed.kind {
                ObjectKind::Arguments { values, mapped } => {
                    if let PropertyKey::Index(index) = key {
                        let position = *index as usize;
                        if mapped.get(position).is_some_and(|entry| entry.is_some())
                            || position < values.len()
                        {
                            return borrowed
                                .attributes
                                .get(key)
                                .is_none_or(|attributes| attributes.enumerable);
                        }
                    }
                    if matches!(key, PropertyKey::Name(name) if is_length_name(name)) {
                        return borrowed
                            .attributes
                            .get(key)
                            .is_some_and(|attributes| attributes.enumerable);
                    }
                }
                ObjectKind::Array(elements) => {
                    if let PropertyKey::Index(index) = key {
                        if elements.get(*index as usize).is_some_and(Option::is_some) {
                            return borrowed
                                .attributes
                                .get(key)
                                .is_none_or(|attributes| attributes.enumerable);
                        }
                    }
                    if matches!(key, PropertyKey::Name(name) if is_length_name(name)) {
                        return borrowed
                            .attributes
                            .get(key)
                            .is_some_and(|attributes| attributes.enumerable);
                    }
                }
                ObjectKind::Ordinary | ObjectKind::HostApi => {}
            }
            if borrowed.data_get(key).is_some() {
                return borrowed
                    .attributes
                    .get(key)
                    .is_none_or(|attributes| attributes.enumerable);
            }
            false
        }
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| ordinary_own_enumerable(&Value::Object(object), key)),
        Value::Function(function) => {
            if function.accessors.borrow().contains_key(key) {
                return function
                    .attributes
                    .borrow()
                    .get(key)
                    .is_none_or(|attributes| attributes.enumerable);
            }
            if crate::object::is_internal_property_key(key) {
                return false;
            }
            if function.properties.borrow().contains_key(key) {
                return function
                    .attributes
                    .borrow()
                    .get(key)
                    .map_or(true, |attributes| attributes.enumerable);
            }
            false
        }
        // Strings are wrapped into a String exotic object before this runs.
        _ => false,
    }
}

/// @trace REQ-BAOJS-038 `target.[[GetOwnProperty]]` presence check for the
/// proxy `getOwnPropertyDescriptor` invariants. Mirrors the proxy module's
/// raw target view (`target_has_own` in builtins): a proxy target is read
/// through its own property tables.
fn value_has_own_descriptor(value: &Value, key: &PropertyKey) -> bool {
    match value {
        Value::Object(object) => object.borrow().has(key),
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| value_has_own_descriptor(&Value::Object(object), key)),
        Value::Function(function) => {
            function.accessors.borrow().contains_key(key)
                || function.properties.borrow().contains_key(key)
        }
        _ => false,
    }
}

/// @trace REQ-BAOJS-038 the own-property attributes of a value for the
/// `getOwnPropertyDescriptor` proxy invariants (`None` when absent).
fn value_own_attributes(
    value: &Value,
    key: &PropertyKey,
) -> Option<crate::object::PropertyAttributes> {
    match value {
        Value::Object(object) => {
            let borrowed = object.borrow();
            if borrowed.has(key) {
                Some(
                    borrowed
                        .attributes
                        .get(key)
                        .copied()
                        .unwrap_or(crate::object::PropertyAttributes::ordinary()),
                )
            } else {
                None
            }
        }
        Value::WeakObject(weak) => weak
            .upgrade()
            .and_then(|object| value_own_attributes(&Value::Object(object), key)),
        Value::Function(function) => (function.accessors.borrow().contains_key(key)
            || function.properties.borrow().contains_key(key))
        .then(|| {
            function
                .attributes
                .borrow()
                .get(key)
                .copied()
                .unwrap_or(crate::object::PropertyAttributes::ordinary())
        }),
        _ => None,
    }
}

/// @trace REQ-BAOJS-038 `[[Extensible]]` read for the proxy
/// `getOwnPropertyDescriptor` invariants.
fn value_extensible(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.borrow().extensible,
        Value::WeakObject(weak) => weak
            .upgrade()
            .is_some_and(|object| object.borrow().extensible),
        Value::Function(function) => {
            !function
                .properties
                .borrow()
                .contains_key(&PropertyKey::from_str(
                    crate::builtins::FUNCTION_NOT_EXTENSIBLE_KEY,
                ))
        }
        _ => false,
    }
}

/// @trace REQ-BAOJS-038 whether `value` is an object-like property holder for
/// the `getOwnPropertyDescriptor` trap result check.
fn value_is_object_like(value: &Value) -> bool {
    matches!(
        value,
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    )
}

/// @trace REQ-BAOJS-038 the own-key list of an object-spread source in
/// specification enumeration order: integer indices ascending, then string
/// keys (insertion order where the object model retains it), then Symbol keys.
/// For a Proxy the `ownKeys` trap result is used verbatim (its order is the
/// trap's order; §10.1.11.1 guarantees no duplicates and index-first for
/// ordinary objects).
fn own_spread_keys(vm: &mut Vm, from: &Value) -> Result<Vec<PropertyKey>, JsError> {
    crate::builtins::own_property_keys_trap_aware(vm, from)
}

// @trace REQ-PURE-015 object-to-primitive conversion (OrdinaryToPrimitive
// through the realm's `Object.prototype.valueOf`/`toString` and the nested
// synchronous-call loop).
#[cfg(test)]
mod object_to_primitive_tests {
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
            Ok(lines) => panic!("expected error, got {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind),
        }
    }

    #[test]
    fn default_hint_prefers_value_of() {
        expect(
            "var o = { valueOf: function() { return 5; } }; console.log(o + 1);",
            &["6"],
        );
    }

    #[test]
    fn user_value_of_in_arithmetic() {
        expect(
            "var o = { valueOf: function() { return 7; } }; console.log(o - 1); console.log(+o); console.log(o < 3); console.log(o > 3);",
            &["6", "7", "false", "true"],
        );
    }

    #[test]
    fn non_callable_value_of_falls_back_to_to_string() {
        expect(
            "var o = { valueOf: 1, toString: function() { return \"t\"; } }; console.log(o + \"\");",
            &["t"],
        );
    }

    #[test]
    fn string_hint_uses_to_string_first() {
        expect(
            "var o = { toString: function() { return \"s\"; } }; console.log(String(o));",
            &["s"],
        );
    }

    #[test]
    fn object_plus_number_coerces_via_default_to_primitive() {
        expect("var o = {}; console.log(o + 1);", &["[object Object]1"]);
    }

    #[test]
    fn object_abstract_equality_and_ordering() {
        expect(
            "var a = {}; console.log(a == a); console.log(a == \"[object Object]\"); console.log(a == {}); console.log(a < a);",
            &["true", "true", "false", "false"],
        );
    }

    #[test]
    fn property_key_conversion_uses_to_string() {
        expect(
            "var o = { toString: function() { return \"k\"; } }; var t = {}; t[o] = 5; console.log(t.k);",
            &["5"],
        );
    }

    #[test]
    fn throwing_value_of_propagates_to_catch() {
        expect(
            "var o = { valueOf: function() { throw 3; } }; try { console.log(o + 1); } catch (e) { console.log(e); }",
            &["3"],
        );
    }

    #[test]
    fn non_primitive_value_of_and_to_string_fail() {
        fails(
            "var o = { valueOf: function() { return {}; }, toString: function() { return {}; } }; +o;",
            ErrorKind::Type,
        );
    }
}

// @trace REQ-PURE-015 BigInt runtime: literals, exact arithmetic, typeof,
// comparison, conversions, the minimal constructor/prototype face, and the
// specified error shapes.
#[cfg(test)]
mod bigint_tests {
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
            Ok(lines) => panic!("expected error, got {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind),
        }
    }

    #[test]
    fn bigint_literal_and_typeof() {
        expect(
            "console.log(12345678901234567890n); console.log(typeof 1n);",
            &["12345678901234567890", "bigint"],
        );
    }

    #[test]
    fn bigint_strict_and_loose_equality() {
        expect(
            "console.log(1n === 1n); console.log(1n === 1); console.log(1n == 1); console.log(1n == true);",
            &["true", "false", "true", "true"],
        );
    }

    #[test]
    fn bigint_arithmetic() {
        expect(
            "console.log(1n + 2n); console.log(5n - 3n); console.log(3n * 4n); console.log(7n / 2n); console.log(7n % 2n); console.log(2n ** 3n);",
            &["3", "2", "12", "3", "1", "8"],
        );
    }

    #[test]
    fn bigint_bitwise_shift_not() {
        expect(
            "console.log(1n << 2n); console.log(8n >> 2n); console.log(~0n); console.log(3n & 1n); console.log(3n | 4n); console.log(3n ^ 1n);",
            &["4", "2", "-1", "1", "7", "2"],
        );
    }

    #[test]
    fn bigint_negative_shift_and_division() {
        expect(
            "console.log(-1n >> 1n); console.log(-5n / 2n); console.log(-5n % 2n);",
            &["-1", "-2", "-1"],
        );
    }

    #[test]
    fn bigint_comparison() {
        expect(
            "console.log(1n < 2n); console.log(2n < 1n); console.log(1n <= 1n); console.log(1n > 0n); console.log(0n >= 0n); console.log(1n < 2); console.log(1n < 1.5);",
            &["true", "false", "true", "true", "true", "true", "true"],
        );
    }

    #[test]
    fn bigint_to_string_prototype() {
        expect(
            "console.log((1n).toString()); console.log(Object.prototype.toString.call(1n));",
            &["1", "[object BigInt]"],
        );
    }

    #[test]
    fn bigint_string_concatenation() {
        expect(
            "console.log(1n + \"x\"); console.log(\"x\" + 1n);",
            &["1x", "x1"],
        );
    }

    #[test]
    fn bigint_as_int_n() {
        expect(
            "console.log(BigInt.asIntN(8, 255n)); console.log(BigInt.asIntN(8, 256n));",
            &["-1", "0"],
        );
    }

    #[test]
    fn bigint_from_string_and_number() {
        expect(
            "console.log(BigInt(\"123\")); console.log(BigInt(\"0x10\")); console.log(BigInt(\"  42  \")); console.log(BigInt(42)); console.log(BigInt(true));",
            &["123", "16", "42", "42", "1"],
        );
    }

    #[test]
    fn bigint_mix_type_error() {
        fails("1n + 1;", ErrorKind::Type);
        fails("1n - 1;", ErrorKind::Type);
        fails("1n * 1;", ErrorKind::Type);
        fails("+1n;", ErrorKind::Type);
        fails("1n >>> 1n;", ErrorKind::Type);
    }

    #[test]
    fn bigint_non_integer_number_range_error() {
        fails("BigInt(1.5);", ErrorKind::Range);
        fails("BigInt(Infinity);", ErrorKind::Range);
    }

    #[test]
    fn bigint_invalid_string_syntax_error() {
        fails("BigInt(\"abc\");", ErrorKind::Parse);
    }

    #[test]
    fn bigint_not_a_constructor() {
        fails("new BigInt(1);", ErrorKind::Type);
    }

    #[test]
    fn bigint_json_stringify_throws() {
        fails("JSON.stringify(1n);", ErrorKind::Type);
    }
}

// @trace REQ-PURE-015 AC11 generator execution-level tests. These run the
// compiler, the VM and the iterator-consumption face end to end: destructuring,
// rest, for-of, return()/throw() and yield*.
#[cfg(test)]
mod generator_tests {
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
            Ok(lines) => panic!("expected error, got {lines:?}"),
            Err(error) => assert_eq!(error.kind, kind),
        }
    }

    #[test]
    fn destructure_scalar_consumes_one_per_element() {
        expect(
            "function* g() { yield 1; yield 2; } var [a, b, c] = g(); console.log(a); console.log(b); console.log(c);",
            &["1", "2", "undefined"],
        );
    }

    #[test]
    fn destructure_rest_collects_to_done() {
        expect(
            "function* g() { yield 1; yield 2; } var [...xs] = g(); console.log(JSON.stringify(xs));",
            &["[1,2]"],
        );
    }

    #[test]
    fn destructure_elision_advances() {
        expect(
            "function* g() { yield 1; yield 2; yield 3; } var [, b] = g(); console.log(b);",
            &["2"],
        );
    }

    #[test]
    fn for_of_counts_to_done() {
        expect(
            "function* g() { yield 1; yield 2; } var n = 0; for (var x of g()) { n++; } console.log(n);",
            &["2"],
        );
    }

    #[test]
    fn for_of_values_concatenate() {
        expect(
            "function* g() { yield 1; yield 2; yield 3; } var s = \"\"; for (var x of g()) { s += x; } console.log(s);",
            &["123"],
        );
    }

    /// The test262 `ary-ptrn-rest-ary-empty` shape: an empty rest pattern still
    /// starts the generator (one `next()`), and no TypeError is raised.
    #[test]
    fn destructure_empty_rest_does_not_throw() {
        expect(
            "function* g() {} const [...[]] = g(); console.log(\"ok\");",
            &["ok"],
        );
    }

    /// A non-empty empty-list element pattern drives the generator once and
    /// completes; the elision `[]` reads nothing after the single `next()`.
    #[test]
    fn destructure_empty_rest_consumes_started_generator() {
        expect(
            "var started = 0; function* g() { started++; yield 1; } const [...[]] = g(); console.log(started);",
            &["1"],
        );
    }

    #[test]
    fn exception_pierces_destructure() {
        expect(
            "function* g() { yield 1; throw new Error(\"boom\"); } try { var [a, b] = g(); } catch(e) { console.log(e.message); }",
            &["boom"],
        );
    }

    #[test]
    fn partial_then_for_of_continues() {
        expect(
            "function* g() { yield 1; yield 2; yield 3; } var it = g(); console.log(it.next().value); var s = \"\"; for (var x of it) { s += x; } console.log(s);",
            &["1", "23"],
        );
    }

    #[test]
    fn nested_generator_yield_is_not_recursively_consumed() {
        expect(
            "function* g() { yield 1; } function* h() { yield g(); } var n = 0; for (var x of h()) { n++; } console.log(n);",
            &["1"],
        );
    }

    #[test]
    fn return_method_completes() {
        expect(
            "function* g() { yield 1; yield 2; } var it = g(); console.log(it.next().value); console.log(it.return(9).value); console.log(it.next().done);",
            &["1", "9", "true"],
        );
    }

    #[test]
    fn throw_method_reaches_catch() {
        expect(
            "function* g() { try { yield 1; } catch(e) { console.log(e.message); } } var it = g(); console.log(it.next().value); it.throw(new Error(\"boom\"));",
            &["1", "boom"],
        );
    }

    #[test]
    fn throw_uncaught_propagates() {
        expect(
            "function* g() { yield 1; } var it = g(); console.log(it.next().value); try { it.throw(new Error(\"boom\")); } catch(e) { console.log(e.message); }",
            &["1", "boom"],
        );
    }

    #[test]
    fn throw_before_start_throws_to_caller() {
        expect(
            "function* g() { yield 1; } var it = g(); try { it.throw(new Error(\"boom\")); } catch(e) { console.log(e.message); }",
            &["boom"],
        );
    }

    #[test]
    fn return_before_start_completes() {
        expect(
            "function* g() { yield 1; } var it = g(); console.log(it.return(4).value); console.log(it.return(4).done);",
            &["4", "true"],
        );
    }

    #[test]
    fn yield_star_counts_delegated_values() {
        expect(
            "function* g() { yield 1; yield 2; } function* h() { yield* g(); } var n = 0; for (var x of h()) { n++; } console.log(n);",
            &["2"],
        );
    }

    #[test]
    fn yield_without_argument_is_undefined() {
        expect(
            "function* g() { yield; } var it = g(); console.log(it.next().value === undefined);",
            &["true"],
        );
    }

    #[test]
    fn next_argument_becomes_yield_value() {
        expect(
            "function* g() { var x = yield 1; console.log(x); } var it = g(); console.log(it.next().value); it.next(7);",
            &["1", "7"],
        );
    }

    #[test]
    fn destructure_arguments_object_not_affected() {
        expect(
            "function f() { var [a, b] = arguments; return a + b; } console.log(f(3, 4));",
            &["7"],
        );
    }

    #[test]
    fn destructure_string_not_affected() {
        expect("var [a, b] = \"hi\"; console.log(a + b);", &["hi"]);
    }

    #[test]
    fn destructure_array_not_affected() {
        expect("var [a, b] = [8, 9]; console.log(a + b);", &["17"]);
    }

    #[test]
    fn for_of_array_not_affected() {
        expect(
            "var s = \"\"; for (var x of [1, 2]) { s += x; } console.log(s);",
            &["12"],
        );
    }

    #[test]
    fn new_generator_is_type_error() {
        fails("function* g() {} new g();", ErrorKind::Type);
    }

    #[test]
    fn yield_outside_generator_is_parse_error() {
        fails("yield 1;", ErrorKind::Parse);
    }

    #[test]
    fn generator_is_not_constructible_but_callable() {
        expect(
            "function* g() { yield 1; } var it = g(); console.log(typeof it.next);",
            &["function"],
        );
    }

    #[test]
    fn generator_prototype_chain() {
        expect(
            "function* g() {} var it = g(); console.log(typeof it.next); console.log(typeof it.throw); console.log(typeof it.return);",
            &["function", "function", "function"],
        );
    }

    #[test]
    fn generator_destructure_rest() {
        expect(
            "function* g() { yield 1; yield 2; } var [...xs] = g(); console.log(JSON.stringify(xs));",
            &["[1,2]"],
        );
    }

    #[test]
    fn generator_destructure_empty_rest() {
        expect(
            "function* g() { yield 1; yield 2; } const [...xs] = g(); console.log(xs.length);",
            &["2"],
        );
    }

    #[test]
    fn generator_for_of_count() {
        expect(
            "function* g() { yield 1; yield 2; } var n = 0; for (var x of g()) { n++; } console.log(n);",
            &["2"],
        );
    }

    #[test]
    fn generator_empty_pattern_no_type_error() {
        expect(
            "function* g() { yield 1; yield 2; } const [...xs] = g(); console.log(\"ok\");",
            &["ok"],
        );
    }

    #[test]
    fn generator_exception_pierces_destructure() {
        expect(
            "function* g() { yield 1; throw new Error(\"boom\"); } try { var [a, b] = g(); } catch(e) { console.log(e.message); }",
            &["boom"],
        );
    }

    #[test]
    fn generator_nested_does_not_panic() {
        expect(
            "function* g() { yield 1; } function* h() { yield g(); } var n = 0; for (var x of h()) { n++; } console.log(n);",
            &["1"],
        );
    }

    #[test]
    fn generator_destructure_elision_consumes() {
        expect(
            "function* g() { yield 1; yield 2; yield 3; } var [, b] = g(); console.log(b);",
            &["2"],
        );
    }

    #[test]
    fn generator_return_method() {
        expect(
            "function* g() { yield 1; yield 2; } var it = g(); console.log(it.next().value); console.log(it.return(9).value); console.log(it.next().done);",
            &["1", "9", "true"],
        );
    }

    #[test]
    fn generator_throw_method() {
        expect(
            "function* g() { try { yield 1; } catch(e) { console.log(e.message); } } var it = g(); console.log(it.next().value); console.log(it.throw(new Error(\"boom\")).value);",
            &["1", "boom", "undefined"],
        );
    }

    #[test]
    fn generator_throw_uncaught() {
        expect(
            "function* g() { yield 1; } var it = g(); console.log(it.next().value); try { it.throw(new Error(\"boom\")); } catch(e) { console.log(e.message); }",
            &["1", "boom"],
        );
    }

    #[test]
    fn generator_yield_star() {
        expect(
            "function* g() { yield 1; yield 2; } function* h() { yield* g(); } var n = 0; for (var x of h()) { n++; } console.log(n);",
            &["2"],
        );
    }

    #[test]
    fn generator_for_of_values() {
        expect(
            "function* g() { yield 1; yield 2; yield 3; } var s = \"\"; for (var x of g()) { s += x; } console.log(s);",
            &["123"],
        );
    }

    #[test]
    fn generator_partial_then_for_of() {
        expect(
            "function* g() { yield 1; yield 2; yield 3; } var it = g(); console.log(it.next().value); var s = \"\"; for (var x of it) { s += x; } console.log(s);",
            &["1", "23"],
        );
    }
}

// ===== 5.3 wave integration tests (CLASS) =====
#[cfg(test)]
mod class_semantic_53 {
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

    // CLASS-SEMANTIC: §14.6.13 base-class construction order — the constructor
    // runs with `this` bound to the fresh instance rooted at
    // `C.prototype`, and methods reach it through the prototype.
    #[test]
    fn base_class_constructor_and_method() {
        expect(
            "class Point { constructor(x, y) { this.x = x; this.y = y; } sum() { return this.x + this.y; } } \
             var p = new Point(2, 3); console.log(p.sum()); console.log(p instanceof Point); \
             console.log(typeof Point.prototype.sum); \
             try { Point(); } catch (e) { console.log(e instanceof TypeError); }",
            &["5", "true", "function", "true"],
        );
    }

    // CLASS-SEMANTIC: §9.2.1 a class constructor called without `new` is the
    // specified TypeError.
    #[test]
    fn class_constructor_requires_new() {
        fails("class C {} C();", ErrorKind::Type);
    }

    // CLASS-SEMANTIC: §14.6.13 a class `prototype` carries `constructor === C`
    // and a static method lives on the constructor.
    #[test]
    fn class_prototype_and_static_method() {
        expect(
            "class C { static make() { return new C(); } m() {} } \
             console.log(C.prototype.constructor === C); console.log(typeof C.make); console.log(C.make() instanceof C);",
            &["true", "function", "true"],
        );
    }

    // CLASS-SEMANTIC: §12.3.7.1 super() constructs the superclass with the
    // active newTarget and binds this; the derived constructor sees the
    // subclass prototype.
    #[test]
    fn derived_super_binds_this_and_new_target() {
        expect(
            "class A { constructor(v) { this.v = v; } tag() { return 'A'; } } \
             class B extends A { constructor(v) { super(v + 1); } tag() { return super.tag() + 'B'; } } \
             var b = new B(1); console.log(b.v); console.log(b.tag()); console.log(b instanceof B); console.log(b instanceof A);",
            &["2", "AB", "true", "true"],
        );
    }

    // CLASS-SEMANTIC: §8.1.1.3.1 this-TDZ — accessing `this` before super()
    // in a derived constructor is a ReferenceError.
    #[test]
    fn derived_constructor_this_tdz() {
        expect(
            "class A { constructor() {} } \
             class B extends A { constructor() { try { this.x; } catch (e) { console.log(e instanceof ReferenceError); } super(); } } \
             new B();",
            &["true"],
        );
    }

    // CLASS-SEMANTIC: §8.1.1.3.1 a second super() is the specified
    // ReferenceError.
    #[test]
    fn derived_constructor_second_super_throws() {
        expect(
            "class A { constructor() {} } \
             class B extends A { constructor() { super(); try { super(); } catch (e) { console.log(e instanceof ReferenceError); } } } \
             new B();",
            &["true"],
        );
    }

    // CLASS-SEMANTIC: §9.2.2 step 5 a derived constructor returning a primitive
    // is the specified TypeError.
    #[test]
    fn derived_constructor_primitive_return_throws() {
        expect(
            "class A { constructor() {} } \
             class B extends A { constructor() { super(); return 1; } } \
             try { new B(); } catch (e) { console.log(e instanceof TypeError); }",
            &["true"],
        );
    }

    // CLASS-SEMANTIC: §9.2.2 step 5 a derived constructor returning an object
    // replaces the constructed instance.
    #[test]
    fn derived_constructor_object_return_replaces() {
        expect(
            "class A { constructor() {} } \
             class B extends A { constructor() { super(); return { custom: 1 }; } } \
             console.log(new B().custom);",
            &["1"],
        );
    }

    // CLASS-SEMANTIC: §14.6.13 the default constructor of a heritage class
    // forwards all arguments to super().
    #[test]
    fn default_derived_constructor_forwards_arguments() {
        expect(
            "class A { constructor(a, b) { this.sum = a + b; } } \
             class B extends A {} \
             console.log(new B(3, 4).sum);",
            &["7"],
        );
    }

    // CLASS-SEMANTIC: §14.6.13 the default constructor of a base class is
    // empty and still produces an instance.
    #[test]
    fn default_base_constructor() {
        expect(
            "class C {} console.log(new C() instanceof C); console.log(C.prototype.constructor === C);",
            &["true", "true"],
        );
    }

    // CLASS-SEMANTIC: §13.3.1 new.target is the active constructor; in a plain
    // call it is undefined.
    #[test]
    fn new_target_observable() {
        expect(
            "function F() { return new.target; } \
             console.log(typeof new F()); console.log(F());",
            &["function", "undefined"],
        );
    }

    // CLASS-SEMANTIC: §14.6.13 static methods inherit through the constructor
    // chain, so a subclass sees the parent's statics.
    #[test]
    fn static_inheritance() {
        expect(
            "class A { static greet() { return 'A-static'; } } \
             class B extends A {} \
             console.log(B.greet()); console.log(B instanceof A === false);",
            &["A-static", "true"],
        );
    }

    // CLASS-SEMANTIC: §12.3.7.2 `super.x` in a static method resolves through
    // the parent constructor's prototype chain.
    #[test]
    fn super_property_in_static_method() {
        expect(
            "class A { static tag() { return 'A'; } } \
             class B extends A { static tag() { return super.tag() + 'B'; } } \
             console.log(B.tag());",
            &["AB"],
        );
    }

    // CLASS-SEMANTIC: a class is an immutable lexical binding.
    #[test]
    fn class_binding_is_immutable() {
        fails("class C {} C = 1;", ErrorKind::Type);
    }
}
