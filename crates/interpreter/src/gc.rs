//! GC v1 — generational mark-sweep collector (baojs P2 slice 4b).
//!
//! This module replaces the 4a design-only skeleton with a real collector.
//! The 4a document (§1-§6 below, edited to the delivered shape) stays as the
//! design record; everything after it is the implementation.
//!
//! # 1. 代结构 (generational layout)
//!
//! - **新生代 (young):** every node registered since the last promotion
//!   check. A minor collection marks from the roots and sweeps young nodes
//!   only.
//! - **老年代 (old):** a young node that survives `PROMOTE_AGE` minor
//!   collections is promoted; old nodes are swept only by a major collection.
//!   Arrays at least `LARGE_OBJECT_THRESHOLD` long are registered old.
//! - **晋升策略:** survival counter per node (`age`), promotion at
//!   `PROMOTE_AGE` (the §1 "N = 2" rule of the 4a document).
//! - **回收算法 (trial deletion):** for every tracked node the collector
//!   counts the strong edges that originate *inside* the collected generation
//!   (`internal`) and compares them with the node's real `Rc` strong count:
//!   `external = strong - internal`. A positive external count means something
//!   the collector does not own still holds the node (a VM frame, a realm, a
//!   host handle, a Rust local), so the node is a root. Everything unreachable
//!   from the roots is garbage — including reference cycles, which plain `Rc`
//!   ownership can never reclaim.
//!
//! # 2. 根集合 (root set)
//!
//! Two sources, both used:
//! - **Explicit** — `GcRoot::enumerate_roots`, implemented by `Vm` (frame
//!   registers, frame cells, upvalues, self cell/value, `this`, arguments, the
//!   constructed instance, the deferred call, realm globals and the three
//!   realm prototypes).
//! - **Implicit** — the external strong references of §1. Any value held by a
//!   Rust local, a host struct, a `JsError` payload or a `Realm` keeps its
//!   node externally rooted, so a collection can never free an object the
//!   mutator can still reach.
//!
//! # 3. 写屏障 (write barrier)
//!
//! `note_edge` / `note_value` / `note_cell` register the nodes a mutation
//! touches and, when an old node starts referencing a young node, push the
//! pair into the remembered set. A minor collection seeds its mark phase from
//! the remembered set, so an old→young edge can never hide a young node.
//!
//! # 4. 句柄表示 (handle representation)
//!
//! `GcHandle { index, generation }` addresses a registry slot; the generation
//! is bumped whenever a slot is recycled, so a stale handle is detectable
//! (`GcHandle::is_live`). Payload ownership stays with `Rc` (see §6).
//!
//! # 5. 触发点 (trigger points)
//!
//! - 显式: `gc_collect()` (major, host/harness), `Vm::collect_garbage` and
//!   the `$262.gc()` host function.
//! - 隐式: registration bumps the young counter; the VM allocation sites call
//!   `Vm::maybe_collect_garbage`, which runs a minor collection once the young
//!   generation passes `YOUNG_COLLECTION_THRESHOLD`.
//! - `active_object_count()` reports the live tracked nodes.
//!
//! # 6. Rc 表示与 mark-sweep 的关系 (4a 证据 + 4b 落地方案)
//!
//! 4a 记录的五条证据仍然成立：`Value` 是含 `Rc` 句柄的 `Clone` 枚举、帧寄存器
//! 直存句柄、upvalue cell 跨帧共享、原型链与属性表构成任意图、无根枚举接口。
//! 4b 不迁移 `Rc` 所有权，而是补齐 mark-sweep 真正缺的四件事：① 节点注册表
//! (以 `GcHandle` 寻址) 使收集器能枚举候选对象；② 完整边追踪 (`GcTrace`) 使
//! 收集器能计算内部引用数；③ 根枚举 (`GcRoot`) 加外部强引用判定使收集器能
//! 区分根与垃圾；④ 断边清扫 (sweep) 打破环，使 `Rc` 计数归零真正释放内存。
//! 未落地并已登记：§1 的半空间复制新生代与 SATB 增量屏障需要 arena +
//! `GcHandle` 所有权迁移（`object.rs` 不在本切片写域），属后续基础设施波。

// @trace REQ-PURE-015

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};

use crate::object::{CollectionSlot, JsObject, ObjectKind, ObjectRef};
use crate::value::{BindingCell, BindingCellRef, FunctionKind, FunctionRef, JsFunction, Value};

/// Minor collections a young node survives before promotion.
const PROMOTE_AGE: u32 = 2;
/// Arrays at least this long are registered directly in the old generation.
const LARGE_OBJECT_THRESHOLD: usize = 4096;
/// Young-generation size that triggers an implicit minor collection.
const YOUNG_COLLECTION_THRESHOLD: usize = 8192;

/// Visitor invoked by `GcRoot::enumerate_roots` to report every root.
/// @trace REQ-PURE-015
pub trait RootVisitor {
    /// Report a `Value` root (default no-op).
    fn visit_value(&mut self, _value: &Value) {}
    /// Report an object root (default no-op).
    fn visit_object(&mut self, _object: &ObjectRef) {}
    /// Report a function root (default no-op).
    fn visit_function(&mut self, _function: &FunctionRef) {}
    /// Report a binding-cell root (default no-op).
    fn visit_cell(&mut self, _cell: &BindingCellRef) {}
}

/// Visitor invoked by `GcTrace::trace` to report every outgoing edge of a
/// heap object. @trace REQ-PURE-015
pub trait TraceVisitor {
    /// Trace a `Value` edge (default no-op).
    fn trace_value(&mut self, _value: &Value) {}
    /// Trace an object edge (default no-op).
    fn trace_object(&mut self, _object: &ObjectRef) {}
    /// Trace a function edge (default no-op).
    fn trace_function(&mut self, _function: &FunctionRef) {}
    /// Trace a binding-cell edge (default no-op).
    fn trace_cell(&mut self, _cell: &BindingCellRef) {}
}

/// Types that own GC roots (Vm, Frame, Realm, host) implement this to expose
/// their root set. @trace REQ-PURE-015
pub trait GcRoot {
    fn enumerate_roots(&self, _visitor: &mut dyn RootVisitor) {}
}

/// Heap types implement this to trace their outgoing edges.
/// @trace REQ-PURE-015
pub trait GcTrace {
    fn trace(&self, _tracer: &mut dyn TraceVisitor) {}
}

/// Write barrier: record a reference created by a mutation.
/// @trace REQ-PURE-015
pub trait WriteBarrier {
    fn record(&mut self, _old: &Value, _new: &Value) {}
}

/// Registry handle of a tracked node: `index` addresses the slot, `generation`
/// invalidates handles of recycled slots. @trace REQ-PURE-015
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GcHandle {
    index: u32,
    generation: u32,
}

impl GcHandle {
    /// The slot index this handle addresses.
    pub fn index(self) -> u32 {
        self.index
    }

    /// The generation this handle was minted for.
    pub fn generation(self) -> u32 {
        self.generation
    }

    /// Whether the handle still addresses a live, non-recycled slot.
    pub fn is_live(self) -> bool {
        HEAP.with(|heap| {
            let heap = heap.borrow();
            heap.slots
                .get(self.index as usize)
                .and_then(|slot| slot.as_ref())
                .is_some_and(|slot| {
                    slot.generation == self.generation && slot.weak.strong_count() > 0
                })
        })
    }
}

/// Result of one collection. @trace REQ-PURE-015
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStats {
    /// Nodes the collection swept (edges broken, memory returned to `Rc`).
    pub reclaimed: usize,
    /// Nodes that survived the collection.
    pub survived: usize,
    /// Nodes promoted to the old generation by this collection.
    pub promoted: usize,
    /// Nodes whose strong count was lower than their counted internal edges,
    /// or whose edges could not be read. Such nodes are treated as roots
    /// (fail-closed: never swept).
    pub accounting_anomalies: usize,
    /// `true` for a major collection, `false` for a minor one.
    pub major: bool,
}

/// A tracked heap node. @trace REQ-PURE-015
#[derive(Clone)]
enum Node {
    Object(ObjectRef),
    Function(FunctionRef),
    Cell(BindingCellRef),
}

impl Node {
    fn id(&self) -> usize {
        match self {
            Self::Object(object) => Rc::as_ptr(object) as usize,
            Self::Function(function) => Rc::as_ptr(function) as usize,
            Self::Cell(cell) => Rc::as_ptr(cell) as usize,
        }
    }

    fn downgrade(&self) -> NodeWeak {
        match self {
            Self::Object(object) => NodeWeak::Object(Rc::downgrade(object)),
            Self::Function(function) => NodeWeak::Function(Rc::downgrade(function)),
            Self::Cell(cell) => NodeWeak::Cell(Rc::downgrade(cell)),
        }
    }

    /// Reports every strong edge this node owns, exactly once per stored `Rc`
    /// clone. Completeness is a correctness invariant: a missed edge can only
    /// retain garbage, an invented edge could free a live object. Returns
    /// `false` when the node could not be borrowed — the caller then treats it
    /// as a root, because its edges are unknown.
    fn for_each_edge(&self, visit: &mut dyn FnMut(Node)) -> bool {
        let mut adapter = EdgeCollector { visit };
        match self {
            Self::Object(object) => {
                let Ok(borrowed) = object.try_borrow() else {
                    return false;
                };
                borrowed.trace(&mut adapter);
                true
            }
            Self::Function(function) => {
                // The guard is only a liveness probe: an outstanding mutable
                // borrow means the edges are unknown, so the node becomes a
                // root instead of a sweep candidate.
                let (Ok(_proto), Ok(_realm), Ok(_properties), Ok(_accessors)) = (
                    function.proto.try_borrow(),
                    function.realm.try_borrow(),
                    function.properties.try_borrow(),
                    function.accessors.try_borrow(),
                ) else {
                    return false;
                };
                function.trace(&mut adapter);
                true
            }
            Self::Cell(cell) => {
                let Ok(borrowed) = cell.try_borrow() else {
                    return false;
                };
                borrowed.trace(&mut adapter);
                true
            }
        }
    }

    /// Drops every edge the collector may break. After the sweep the only
    /// edges left inside a garbage subgraph are `function → cell` upvalue
    /// handles, and those cells have already had their value cleared, so the
    /// remaining graph is acyclic and `Rc` frees it. Returns `false` when the
    /// node could not be borrowed: the collector then keeps its edges, which
    /// can only leak, never free a live object.
    fn break_edges(&self) -> bool {
        match self {
            Self::Object(object) => {
                let Ok(mut borrowed) = object.try_borrow_mut() else {
                    return false;
                };
                borrowed.properties.clear();
                borrowed.accessors.clear();
                borrowed.attributes.clear();
                borrowed.prototype = None;
                borrowed.realm_global = None;
                borrowed.kind = ObjectKind::Ordinary;
                // @trace REQ-BAOJS-003 @trace REQ-BAOJS-006 a garbage
                // collection/proxy must drop its internal-slot edges too, or the
                // swept subgraph would stay strongly linked through them.
                borrowed.collection = None;
                // @trace REQ-BAOJS-042 inline slots hold strong edges mirroring
                // `properties`; clear them and reset the shape before freeing.
                borrowed.slots.clear();
                borrowed.shape = crate::shape::Shape::root();
                true
            }
            Self::Function(function) => {
                let (Ok(mut proto), Ok(mut properties), Ok(mut accessors)) = (
                    function.proto.try_borrow_mut(),
                    function.properties.try_borrow_mut(),
                    function.accessors.try_borrow_mut(),
                ) else {
                    return false;
                };
                properties.clear();
                accessors.clear();
                if let Ok(mut attributes) = function.attributes.try_borrow_mut() {
                    attributes.clear();
                }
                if let Ok(mut home) = function.home_object.try_borrow_mut() {
                    *home = None;
                }
                if let Ok(mut parent) = function.static_proto.try_borrow_mut() {
                    *parent = None;
                }
                if let Ok(mut realm) = function.realm.try_borrow_mut() {
                    *realm = None;
                }
                *proto = None;
                true
            }
            Self::Cell(cell) => {
                let Ok(mut borrowed) = cell.try_borrow_mut() else {
                    return false;
                };
                borrowed.value = Value::Undefined;
                true
            }
        }
    }
}

#[derive(Clone)]
enum NodeWeak {
    Object(Weak<RefCell<JsObject>>),
    Function(Weak<JsFunction>),
    Cell(Weak<RefCell<BindingCell>>),
}

impl NodeWeak {
    fn upgrade(&self) -> Option<Node> {
        match self {
            Self::Object(object) => object.upgrade().map(Node::Object),
            Self::Function(function) => function.upgrade().map(Node::Function),
            Self::Cell(cell) => cell.upgrade().map(Node::Cell),
        }
    }

    /// Identity of the node without upgrading (upgrading would change the
    /// strong count the trial-deletion pass depends on).
    fn id(&self) -> usize {
        match self {
            Self::Object(object) => Weak::as_ptr(object) as usize,
            Self::Function(function) => Weak::as_ptr(function) as usize,
            Self::Cell(cell) => Weak::as_ptr(cell) as usize,
        }
    }

    fn strong_count(&self) -> usize {
        match self {
            Self::Object(object) => object.strong_count(),
            Self::Function(function) => function.strong_count(),
            Self::Cell(cell) => cell.strong_count(),
        }
    }
}

fn visit_value_edges(value: &Value, visit: &mut dyn FnMut(Node)) {
    match value {
        Value::Object(object) => visit(Node::Object(object.clone())),
        Value::Function(function) => visit(Node::Function(function.clone())),
        // A weak reference holds no strong edge and must not be counted.
        // BigInt, strings, numbers and booleans are leaves: no outgoing
        // edges, no registration, no sweeping. @trace REQ-PURE-015
        Value::WeakObject(_)
        | Value::BigInt(_)
        // @trace REQ-BAOJS-002 a Symbol primitive is a leaf: its internal id
        // and description hold no outgoing GC edge, so the visitor treats it
        // like every other primitive (no registration, no sweeping).
        | Value::Symbol(_)
        | Value::String(_)
        | Value::Number(_)
        | Value::Boolean(_)
        | Value::Undefined
        | Value::Null => {}
    }
}

/// Adapter that turns `GcTrace` edges into `Node` values for the collector.
/// Traversal has exactly one implementation (`GcTrace`); the collector never
/// re-walks a graph by hand. @trace REQ-PURE-015
struct EdgeCollector<'a> {
    visit: &'a mut dyn FnMut(Node),
}

impl TraceVisitor for EdgeCollector<'_> {
    fn trace_value(&mut self, value: &Value) {
        visit_value_edges(value, &mut *self.visit);
    }

    fn trace_object(&mut self, object: &ObjectRef) {
        (self.visit)(Node::Object(object.clone()));
    }

    fn trace_function(&mut self, function: &FunctionRef) {
        (self.visit)(Node::Function(function.clone()));
    }

    fn trace_cell(&mut self, cell: &BindingCellRef) {
        (self.visit)(Node::Cell(cell.clone()));
    }
}

impl GcTrace for JsObject {
    fn trace(&self, tracer: &mut dyn TraceVisitor) {
        if let Some(prototype) = &self.prototype {
            trace_prototype(prototype, tracer);
        }
        if let Some(realm_global) = &self.realm_global {
            tracer.trace_object(realm_global);
        }
        for value in self.properties.values() {
            tracer.trace_value(value);
        }
        // @trace REQ-BAOJS-042 inline slots mirror properties entries and are
        // strong GC edges (same Rc clones as the property table).
        for value in &self.slots {
            tracer.trace_value(value);
        }
        // @trace REQ-BAOJS-014 own accessor getter/setter functions are strong
        // edges of the object graph.
        for accessor in self.accessors.values() {
            if let Some(getter) = &accessor.get {
                tracer.trace_value(getter);
            }
            if let Some(setter) = &accessor.set {
                tracer.trace_value(setter);
            }
        }
        match &self.kind {
            ObjectKind::Array(elements) => {
                for element in elements.iter().flatten() {
                    tracer.trace_value(element);
                }
            }
            ObjectKind::Arguments { values, mapped } => {
                for value in values {
                    tracer.trace_value(value);
                }
                for cell in mapped.iter().flatten() {
                    tracer.trace_cell(cell);
                }
            }
            ObjectKind::Ordinary | ObjectKind::HostApi => {}
        }
        // @trace REQ-BAOJS-003 collection internal slots are part of the
        // object graph. Map/Set hold their keys/values/members strongly, a
        // WeakMap holds only its values strongly (keys are weak and never
        // traced — that is exactly what makes the entry collectible), a
        // WeakSet holds nothing strongly, and a WeakRef holds nothing
        // strongly. @trace REQ-BAOJS-006 a Proxy traces its target and its
        // handler, both strong per §9.5.
        if let Some(collection) = &self.collection {
            match collection {
                CollectionSlot::Map(map) => {
                    for (key, value) in map.entries.iter().flatten() {
                        tracer.trace_value(key);
                        tracer.trace_value(value);
                    }
                }
                CollectionSlot::Set(set) => {
                    for member in set.entries.iter().flatten() {
                        tracer.trace_value(member);
                    }
                }
                CollectionSlot::WeakMap(map) => {
                    for (_, value) in &map.entries {
                        tracer.trace_value(value);
                    }
                }
                CollectionSlot::WeakSet(_) | CollectionSlot::WeakRef(_) => {}
                CollectionSlot::MapIterator(iterator) => {
                    tracer.trace_object(&iterator.map);
                }
                CollectionSlot::SetIterator(iterator) => {
                    tracer.trace_object(&iterator.set);
                }
                CollectionSlot::ArrayIterator(iterator) => {
                    tracer.trace_object(&iterator.target);
                }
                CollectionSlot::StringIterator(_) => {}
                // @trace REQ-BAOJS-004 a RegExp instance holds its compiled
                // matcher and no object edges, so it traces nothing.
                CollectionSlot::RegExp(_) => {}
                CollectionSlot::Proxy(proxy) => {
                    tracer.trace_value(&proxy.target);
                    if let Some(handler) = &proxy.handler {
                        tracer.trace_value(handler);
                    }
                }
            }
        }
    }
}

/// @trace REQ-BAOJS-028 the shared [[Prototype]] edge is a strong GC edge
/// whether it names an ordinary object or a function object.
fn trace_prototype(prototype: &crate::object::PrototypeValue, tracer: &mut dyn TraceVisitor) {
    match prototype {
        crate::object::PrototypeValue::Object(object) => tracer.trace_object(object),
        crate::object::PrototypeValue::Function(function) => tracer.trace_function(function),
    }
}

impl GcTrace for JsFunction {
    fn trace(&self, tracer: &mut dyn TraceVisitor) {
        if let Some(prototype) = self.proto.borrow().as_ref() {
            trace_prototype(prototype, tracer);
        }
        if let Some(realm) = self.realm.borrow().as_ref() {
            tracer.trace_object(realm);
        }
        for value in self.properties.borrow().values() {
            tracer.trace_value(value);
        }
        // @trace REQ-BAOJS-014 own accessor getter/setter functions on a
        // function object (a class's static accessor) are strong edges.
        for accessor in self.accessors.borrow().values() {
            if let Some(getter) = &accessor.get {
                tracer.trace_value(getter);
            }
            if let Some(setter) = &accessor.set {
                tracer.trace_value(setter);
            }
        }
        // @trace REQ-BAOJS-005 the class metadata slots are strong edges: a
        // method keeps its [[HomeObject]] alive and a class constructor keeps
        // its parent constructor alive.
        if let Some(home) = self.home_object.borrow().as_ref() {
            tracer.trace_value(home);
        }
        if let Some(parent) = self.static_proto.borrow().as_ref() {
            tracer.trace_value(parent);
        }
        match &self.kind {
            FunctionKind::User { upvalues, .. } => {
                for cell in upvalues {
                    tracer.trace_cell(cell);
                }
            }
            // @trace REQ-BAOJS-028 §10.3 the bound function's target, bound
            // this value and bound argument prefix are strong GC edges: a
            // reachable bound function keeps every one of them alive.
            FunctionKind::Bound {
                target,
                bound_this,
                bound_args,
            } => {
                tracer.trace_value(target);
                tracer.trace_value(bound_this);
                for argument in bound_args {
                    tracer.trace_value(argument);
                }
            }
            FunctionKind::Native(_) => {}
        }
    }
}

impl GcTrace for BindingCell {
    fn trace(&self, tracer: &mut dyn TraceVisitor) {
        tracer.trace_value(&self.value);
    }
}

struct Slot {
    weak: NodeWeak,
    generation: u32,
    age: u32,
    old: bool,
}

struct Heap {
    slots: Vec<Option<Slot>>,
    /// Generation per slot index; survives slot release so recycled slots
    /// invalidate every handle minted for the previous occupant.
    generations: Vec<u32>,
    free: Vec<u32>,
    by_id: HashMap<usize, u32>,
    remembered: Vec<(u32, u32)>,
    young_since_collection: usize,
}

impl Heap {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            generations: Vec::new(),
            free: Vec::new(),
            by_id: HashMap::new(),
            remembered: Vec::new(),
            young_since_collection: 0,
        }
    }

    fn register(&mut self, node: &Node, old: bool) -> GcHandle {
        let id = node.id();
        if let Some(index) = self.by_id.get(&id).copied() {
            if let Some(slot) = self
                .slots
                .get_mut(index as usize)
                .and_then(|slot| slot.as_mut())
            {
                if old && !slot.old {
                    slot.old = true;
                }
                return GcHandle {
                    index,
                    generation: slot.generation,
                };
            }
        }
        let (index, generation) = match self.free.pop() {
            Some(index) => {
                let generation = self.generations[index as usize] + 1;
                (index, generation)
            }
            None => {
                let index =
                    u32::try_from(self.slots.len()).expect("node registry exceeded u32::MAX slots");
                self.slots.push(None);
                self.generations.push(0);
                (index, 0)
            }
        };
        self.generations[index as usize] = generation;
        self.slots[index as usize] = Some(Slot {
            weak: node.downgrade(),
            generation,
            age: 0,
            old,
        });
        self.by_id.insert(id, index);
        if !old {
            self.young_since_collection += 1;
        }
        GcHandle { index, generation }
    }

    fn slot_of(&self, id: usize) -> Option<u32> {
        self.by_id.get(&id).copied()
    }

    fn node_at(&self, index: u32) -> Option<Node> {
        self.slots
            .get(index as usize)
            .and_then(|slot| slot.as_ref())
            .and_then(|slot| slot.weak.upgrade())
    }

    /// Drops registry slots whose node is already gone (freed by `Rc`).
    fn purge_dead(&mut self) {
        for index in 0..self.slots.len() {
            let dead = self.slots[index]
                .as_ref()
                .is_some_and(|slot| slot.weak.strong_count() == 0);
            if dead {
                if let Some(slot) = self.slots[index].take() {
                    self.by_id.remove(&slot.weak.id());
                    self.free.push(index as u32);
                }
            }
        }
    }
}

thread_local! {
    static HEAP: RefCell<Heap> = RefCell::new(Heap::new());
}

/// Registers an object node; a large array is registered directly old.
/// A node whose kind cannot be read (outstanding mutable borrow) is
/// registered young: generation assignment only changes how often a node is
/// swept, and the external-reference rule keeps a wrongly-young node alive.
/// @trace REQ-PURE-015
pub fn register_object(object: &ObjectRef) -> GcHandle {
    let old = match object.try_borrow() {
        Ok(borrowed) => match &borrowed.kind {
            ObjectKind::Array(elements) => elements.len() >= LARGE_OBJECT_THRESHOLD,
            _ => false,
        },
        Err(_) => false,
    };
    HEAP.with(|heap| {
        heap.borrow_mut()
            .register(&Node::Object(object.clone()), old)
    })
}

/// Registers a function node. @trace REQ-PURE-015
pub fn register_function(function: &FunctionRef) -> GcHandle {
    HEAP.with(|heap| {
        heap.borrow_mut()
            .register(&Node::Function(function.clone()), false)
    })
}

/// Registers a binding-cell node. @trace REQ-PURE-015
pub fn register_cell(cell: &BindingCellRef) -> GcHandle {
    HEAP.with(|heap| heap.borrow_mut().register(&Node::Cell(cell.clone()), false))
}

/// Registers the node a value carries, if any. Leaves (numbers, strings,
/// BigInt, booleans, `undefined`, `null`) and weak references are not nodes.
/// @trace REQ-PURE-015
pub fn note_value(value: &Value) {
    match value {
        Value::Object(object) => {
            register_object(object);
        }
        Value::Function(function) => {
            register_function(function);
        }
        _ => {}
    }
}

/// Registers a binding cell. @trace REQ-PURE-015
pub fn note_cell(cell: &BindingCellRef) {
    register_cell(cell);
}

/// Write barrier: registers both ends of a new edge and remembers an
/// old→young reference for the next minor collection. @trace REQ-PURE-015
pub fn note_edge(container: &Value, child: &Value) {
    note_value(container);
    note_value(child);
    let (Some(container_id), Some(child_id)) = (node_id_of(container), node_id_of(child)) else {
        return;
    };
    HEAP.with(|heap| {
        let mut heap = heap.borrow_mut();
        let (Some(container_slot), Some(child_slot)) =
            (heap.slot_of(container_id), heap.slot_of(child_id))
        else {
            return;
        };
        let container_old = heap.slots[container_slot as usize]
            .as_ref()
            .is_some_and(|slot| slot.old);
        let child_young = heap.slots[child_slot as usize]
            .as_ref()
            .is_some_and(|slot| !slot.old);
        if container_old && child_young {
            heap.remembered.push((container_slot, child_slot));
        }
    });
}

/// Write barrier over a cell container. @trace REQ-PURE-015
pub fn note_cell_edge(cell: &BindingCellRef, child: &Value) {
    register_cell(cell);
    note_value(child);
}

fn node_id_of(value: &Value) -> Option<usize> {
    match value {
        Value::Object(object) => Some(Rc::as_ptr(object) as usize),
        Value::Function(function) => Some(Rc::as_ptr(function) as usize),
        _ => None,
    }
}

/// @trace REQ-BAOJS-028 registers the node named by a shared prototype edge
/// (ordinary object or function object).
pub fn note_prototype(prototype: &crate::object::PrototypeValue) {
    match prototype {
        crate::object::PrototypeValue::Object(object) => {
            register_object(object);
        }
        crate::object::PrototypeValue::Function(function) => {
            register_function(function);
        }
    }
}

/// @trace REQ-BAOJS-028 write barrier for `container.[[Prototype]] = proto`:
/// registers both ends and records an old→young remembered pair.
pub fn note_prototype_edge(container: &Value, prototype: &crate::object::PrototypeValue) {
    note_value(container);
    note_prototype(prototype);
    let (Some(container_id), Some(child_id)) = (
        node_id_of(container),
        match prototype {
            crate::object::PrototypeValue::Object(object) => Some(Rc::as_ptr(object) as usize),
            crate::object::PrototypeValue::Function(function) => {
                Some(Rc::as_ptr(function) as usize)
            }
        },
    ) else {
        return;
    };
    HEAP.with(|heap| {
        let mut heap = heap.borrow_mut();
        let (Some(container_slot), Some(child_slot)) =
            (heap.slot_of(container_id), heap.slot_of(child_id))
        else {
            return;
        };
        let container_old = heap.slots[container_slot as usize]
            .as_ref()
            .is_some_and(|slot| slot.old);
        let child_young = heap.slots[child_slot as usize]
            .as_ref()
            .is_some_and(|slot| !slot.old);
        if container_old && child_young {
            heap.remembered.push((container_slot, child_slot));
        }
    });
}

/// @trace REQ-BAOJS-028 write barrier for `object.[[Prototype]] = proto`.
pub fn note_object_prototype_edge(
    container: &ObjectRef,
    prototype: &crate::object::PrototypeValue,
) {
    note_prototype_edge(&Value::Object(container.clone()), prototype);
}

/// @trace REQ-BAOJS-028 write barrier for `function.[[Prototype]] = proto`.
pub fn note_function_prototype_edge(
    container: &FunctionRef,
    prototype: &crate::object::PrototypeValue,
) {
    note_prototype_edge(&Value::Function(container.clone()), prototype);
}

/// @trace REQ-BAOJS-037 write barrier for `function.[[Realm]] = realm`:
/// registers both ends and remembers an old→young edge for minor collection.
pub fn note_function_realm_edge(container: &FunctionRef, realm: &ObjectRef) {
    note_edge(
        &Value::Function(container.clone()),
        &Value::Object(realm.clone()),
    );
}

/// @trace REQ-BAOJS-028 records an old→young remembered pair for an already
/// registered container/child node address pair.
pub fn note_node_edge_ids(container_id: usize, child_id: usize) {
    note_remembered_edge(container_id, child_id);
}

fn note_remembered_edge(container_id: usize, child_id: usize) {
    HEAP.with(|heap| {
        let mut heap = heap.borrow_mut();
        let (Some(container_slot), Some(child_slot)) =
            (heap.slot_of(container_id), heap.slot_of(child_id))
        else {
            return;
        };
        let container_old = heap.slots[container_slot as usize]
            .as_ref()
            .is_some_and(|slot| slot.old);
        let child_young = heap.slots[child_slot as usize]
            .as_ref()
            .is_some_and(|slot| !slot.old);
        if container_old && child_young {
            heap.remembered.push((container_slot, child_slot));
        }
    });
}

/// Whether the young generation grew past the implicit-collection threshold.
/// @trace REQ-PURE-015
pub fn young_collection_due() -> bool {
    HEAP.with(|heap| heap.borrow().young_since_collection >= YOUNG_COLLECTION_THRESHOLD)
}

/// Number of live tracked nodes. @trace REQ-PURE-015
pub fn active_object_count() -> usize {
    HEAP.with(|heap| {
        let heap = heap.borrow();
        heap.slots
            .iter()
            .flatten()
            .filter(|slot| slot.weak.strong_count() > 0)
            .count()
    })
}

/// Explicit major collection (host/harness entry point). @trace REQ-PURE-015
pub fn gc_collect() -> GcStats {
    collect(true, None)
}

/// Explicit minor collection. @trace REQ-PURE-015
pub fn gc_collect_minor() -> GcStats {
    collect(false, None)
}

/// Major collection with an explicit root source (the VM enumerates its
/// frames). @trace REQ-PURE-015
pub fn gc_collect_with_roots(source: &dyn GcRoot) -> GcStats {
    collect(true, Some(source))
}

/// Minor collection with an explicit root source. @trace REQ-PURE-015
pub fn gc_collect_minor_with_roots(source: &dyn GcRoot) -> GcStats {
    collect(false, Some(source))
}

/// Collects explicit roots as strong `Node` values. The collector registers
/// them and then drops the vector before reading strong counts, so the root
/// enumeration itself never perturbs the trial-deletion accounting.
/// @trace REQ-PURE-015
struct RootCollector {
    nodes: Vec<Node>,
}

impl RootVisitor for RootCollector {
    fn visit_value(&mut self, value: &Value) {
        match value {
            Value::Object(object) => self.nodes.push(Node::Object(object.clone())),
            Value::Function(function) => self.nodes.push(Node::Function(function.clone())),
            _ => {}
        }
    }

    fn visit_object(&mut self, object: &ObjectRef) {
        self.nodes.push(Node::Object(object.clone()));
    }

    fn visit_function(&mut self, function: &FunctionRef) {
        self.nodes.push(Node::Function(function.clone()));
    }

    fn visit_cell(&mut self, cell: &BindingCellRef) {
        self.nodes.push(Node::Cell(cell.clone()));
    }
}

/// One generational trial-deletion collection.
///
/// Phase order is a correctness contract: strong counts are read while the
/// collector holds no strong reference of its own (any transient clone would
/// inflate a node's external count and retain garbage); the mark phase runs
/// before any edge is broken; the sweep holds every condemned node strongly
/// until its edges are broken, so no sweep candidate can be freed under the
/// sweep loop itself.
/// @trace REQ-PURE-015
fn collect(major: bool, source: Option<&dyn GcRoot>) -> GcStats {
    let mut explicit = RootCollector { nodes: Vec::new() };
    if let Some(source) = source {
        source.enumerate_roots(&mut explicit);
    }
    let explicit_ids: Vec<usize> = explicit.nodes.iter().map(Node::id).collect();

    // Phase 1: register explicit roots, then drop the strong handles.
    HEAP.with(|heap| {
        let mut heap = heap.borrow_mut();
        heap.purge_dead();
        for node in &explicit.nodes {
            heap.register(node, false);
        }
    });
    drop(explicit);

    HEAP.with(|heap| {
        let mut heap = heap.borrow_mut();
        let mut stats = GcStats {
            major,
            ..GcStats::default()
        };

        // Phase 2: discovery fixpoint. Every node reachable from a tracked
        // node becomes tracked, so the collector's candidate set is closed
        // under the edge relation.
        loop {
            let mut discovered: Vec<Node> = Vec::new();
            for index in 0..heap.slots.len() {
                if let Some(node) = heap.node_at(index as u32) {
                    node.for_each_edge(&mut |child| discovered.push(child));
                }
            }
            let mut grew = false;
            for child in &discovered {
                if heap.slot_of(child.id()).is_none() {
                    heap.register(child, false);
                    grew = true;
                }
            }
            drop(discovered);
            if !grew {
                break;
            }
        }

        // Phase 3: snapshot identities, generations and strong counts. Only
        // `Weak` accessors are used here, so no node's count is inflated.
        let mut tracked: Vec<(u32, usize, bool)> = Vec::new();
        let mut strong: HashMap<usize, usize> = HashMap::new();
        for (index, slot) in heap.slots.iter().enumerate() {
            let Some(slot) = slot.as_ref() else {
                continue;
            };
            if slot.weak.strong_count() == 0 {
                continue;
            }
            let id = slot.weak.id();
            tracked.push((index as u32, id, slot.old));
            strong.insert(id, slot.weak.strong_count());
        }

        // Phase 4: internal strong edges emitted inside the collected
        // generation. Edges from outside it (older generation, untracked
        // holders) are deliberately not counted: appearing as external
        // references keeps their targets alive, which is the fail-closed
        // direction.
        let mut internal: HashMap<usize, usize> = HashMap::new();
        let mut unreadable: Vec<usize> = Vec::new();
        for (index, _, old) in &tracked {
            if !major && *old {
                continue;
            }
            let Some(node) = heap.node_at(*index) else {
                continue;
            };
            let readable = node.for_each_edge(&mut |child| {
                *internal.entry(child.id()).or_insert(0) += 1;
            });
            if !readable {
                unreadable.push(
                    heap.slots[*index as usize]
                        .as_ref()
                        .map_or(0, |slot| slot.weak.id()),
                );
            }
        }

        // Phase 5: seeds. A node with strong > internal edges is reachable
        // from outside the tracked graph and is a root; strong < internal
        // (or unreadable edges) is an accounting anomaly and is also treated
        // as a root.
        let mut seeds: Vec<usize> = explicit_ids.clone();
        seeds.extend(unreadable.iter().copied());
        for (_, id, _) in &tracked {
            let count = strong.get(id).copied().unwrap_or(0);
            let inside = internal.get(id).copied().unwrap_or(0);
            if count < inside {
                stats.accounting_anomalies += 1;
                seeds.push(*id);
            } else if count > inside {
                seeds.push(*id);
            }
        }
        if !major {
            // Remembered set: old→young pairs recorded by the write barrier.
            // The external-reference rule above already retains these, so this
            // is belt-and-braces.
            for (container, child) in heap.remembered.clone() {
                let Some(container_node) = heap.node_at(container) else {
                    continue;
                };
                let Some(child_node) = heap.node_at(child) else {
                    continue;
                };
                let child_id = child_node.id();
                let mut still_linked = false;
                container_node.for_each_edge(&mut |edge| {
                    if edge.id() == child_id {
                        still_linked = true;
                    }
                });
                if still_linked {
                    seeds.push(child_id);
                }
            }
        }

        // Phase 6: mark. Traversal is generation-agnostic (an old node's edges
        // are followed too), but only collected-generation nodes are swept.
        let mut marked: HashSet<usize> = HashSet::with_capacity(tracked.len());
        let mut queue: VecDeque<usize> = VecDeque::new();
        for id in seeds {
            if marked.insert(id) {
                queue.push_back(id);
            }
        }
        let mut unreadable_mark = false;
        while let Some(id) = queue.pop_front() {
            let Some(index) = heap.slot_of(id) else {
                continue;
            };
            let Some(node) = heap.node_at(index) else {
                continue;
            };
            let readable = node.for_each_edge(&mut |child| {
                let child_id = child.id();
                if marked.insert(child_id) {
                    queue.push_back(child_id);
                }
            });
            unreadable_mark |= !readable;
        }

        // Phase 7: sweep. Breaking the edges of every unmarked node makes the
        // garbage subgraph acyclic, so `Rc` frees it as soon as the sweep's
        // own strong handles drop.
        let mut condemned: Vec<Node> = Vec::new();
        for (index, id, old) in &tracked {
            let collected = major || !*old;
            if !collected || marked.contains(id) {
                stats.survived += 1;
                if let Some(slot) = heap.slots[*index as usize].as_mut()
                    && !slot.old
                {
                    slot.age += 1;
                    if slot.age >= PROMOTE_AGE {
                        slot.old = true;
                        stats.promoted += 1;
                    }
                }
                continue;
            }
            if let Some(node) = heap.node_at(*index) {
                condemned.push(node);
            }
        }
        // Fail-closed: an unreadable node means the reachable set is unknown,
        // so no sweep happens in this cycle.
        let sweep_blocked = unreadable_mark || !unreadable.is_empty();
        if sweep_blocked {
            stats.accounting_anomalies += unreadable.len().max(1);
        } else {
            for node in &condemned {
                if node.break_edges() {
                    stats.reclaimed += 1;
                }
            }
        }
        drop(condemned);

        heap.remembered.clear();
        heap.young_since_collection = 0;
        heap.purge_dead();
        stats
    })
}

#[cfg(test)]
mod tests {
    use super::{
        GcStats, active_object_count, gc_collect, gc_collect_minor, note_value, register_cell,
        register_function, register_object,
    };
    use crate::error::JsError;
    use crate::object::{JsObject, PropertyKey};
    use crate::value::{BindingCell, BindingCellRef, JsFunction, Value};
    use crate::vm::Vm;
    use num_bigint::BigInt;
    use std::cell::RefCell;
    use std::rc::{Rc, Weak};

    fn noop_native(
        _vm: &mut Vm,
        _this: Option<&Value>,
        _arguments: &[Value],
    ) -> Result<Value, JsError> {
        Ok(Value::Undefined)
    }

    #[test]
    fn gc_collect_reclaims_garbage_cycle() {
        let a = JsObject::new_ordinary();
        let b = JsObject::new_ordinary();
        register_object(&a);
        register_object(&b);
        a.borrow_mut()
            .set(PropertyKey::from_str("b"), Value::Object(b.clone()))
            .expect("property write must succeed");
        b.borrow_mut()
            .set(PropertyKey::from_str("a"), Value::Object(a.clone()))
            .expect("property write must succeed");

        let weak_a: Weak<RefCell<crate::object::JsObject>> = Rc::downgrade(&a);
        let weak_b: Weak<RefCell<crate::object::JsObject>> = Rc::downgrade(&b);
        drop(a);
        drop(b);

        let stats: GcStats = gc_collect();
        assert!(stats.reclaimed >= 2, "cycle must be reclaimed: {stats:?}");
        assert_eq!(weak_a.strong_count(), 0, "object A must be freed");
        assert_eq!(weak_b.strong_count(), 0, "object B must be freed");
    }

    #[test]
    fn gc_collect_keeps_externally_reachable_object() {
        let object = JsObject::new_ordinary();
        register_object(&object);
        object
            .borrow_mut()
            .set(PropertyKey::from_str("marker"), Value::Number(42.0))
            .expect("property write must succeed");
        let held = object.clone();
        let weak: Weak<RefCell<crate::object::JsObject>> = Rc::downgrade(&object);
        drop(object);

        gc_collect();
        assert!(weak.strong_count() > 0, "a reachable object must survive");
        assert!(matches!(
            held.borrow().get(&PropertyKey::from_str("marker")),
            Some(Value::Number(value)) if value == 42.0
        ));
        drop(held);
    }

    #[test]
    fn gc_collect_reclaims_function_prototype_cycle() {
        let function = JsFunction::native("f", noop_native);
        register_function(&function);
        let prototype = JsObject::new_ordinary();
        register_object(&prototype);
        function.set_proto(Some(prototype.clone()));
        prototype
            .borrow_mut()
            .set(
                PropertyKey::from_str("constructor"),
                Value::Function(function.clone()),
            )
            .expect("property write must succeed");

        let weak_fn: Weak<JsFunction> = Rc::downgrade(&function);
        let weak_proto: Weak<RefCell<crate::object::JsObject>> = Rc::downgrade(&prototype);
        drop(function);
        drop(prototype);

        let stats = gc_collect();
        assert!(
            stats.reclaimed >= 2,
            "function/prototype cycle must be reclaimed: {stats:?}"
        );
        assert_eq!(weak_fn.strong_count(), 0);
        assert_eq!(weak_proto.strong_count(), 0);
    }

    #[test]
    fn gc_collect_reclaims_cell_closure_cycle() {
        let cell: BindingCellRef = Rc::new(RefCell::new(BindingCell {
            value: Value::Undefined,
            initialized: true,
            mutable: true,
            lenient_immutable: false,
        }));
        let program = crate::compile("1;").expect("trivial script compiles");
        let function = JsFunction::user(program, 0, None, vec![cell.clone()]);
        register_cell(&cell);
        register_function(&function);
        cell.borrow_mut().value = Value::Function(function.clone());

        let weak_cell: Weak<RefCell<BindingCell>> = Rc::downgrade(&cell);
        let weak_fn: Weak<JsFunction> = Rc::downgrade(&function);
        drop(cell);
        drop(function);

        let stats = gc_collect();
        assert!(
            stats.reclaimed >= 2,
            "cell cycle must be reclaimed: {stats:?}"
        );
        assert_eq!(weak_cell.strong_count(), 0);
        assert_eq!(weak_fn.strong_count(), 0);
    }

    #[test]
    fn bigint_is_a_leaf_and_survives_its_holder() {
        let before = active_object_count();
        let big = BigInt::from(123_456_789_i64);
        let value = Value::BigInt(Rc::new(big.clone()));
        note_value(&value);
        assert_eq!(
            active_object_count(),
            before,
            "a BigInt leaf must not become a tracked node"
        );

        let object = JsObject::new_ordinary();
        register_object(&object);
        object
            .borrow_mut()
            .set(PropertyKey::from_str("n"), value)
            .expect("property write must succeed");
        let held = object.clone();

        gc_collect();
        assert!(
            matches!(
                held.borrow().get(&PropertyKey::from_str("n")),
                Some(Value::BigInt(found)) if *found == big
            ),
            "a rooted BigInt leaf must survive a collection untouched"
        );
        drop(held);
    }

    #[test]
    fn gc_handle_is_stale_once_its_node_is_gone() {
        let object = JsObject::new_ordinary();
        let handle = register_object(&object);
        assert!(handle.is_live());
        drop(object);
        gc_collect();
        assert!(!handle.is_live());
    }

    #[test]
    fn surviving_young_nodes_are_promoted_after_two_minor_collections() {
        let object = JsObject::new_ordinary();
        register_object(&object);
        let held = object.clone();

        let _ = gc_collect_minor();
        let _ = gc_collect_minor();

        super::HEAP.with(|heap| {
            let heap = heap.borrow();
            let id = Rc::as_ptr(&held) as usize;
            let index = heap.slot_of(id).expect("node must still be tracked");
            let slot = heap.slots[index as usize]
                .as_ref()
                .expect("slot must be occupied");
            assert!(slot.old, "a twice-surviving young node must be promoted");
        });
        drop(held);
    }

    #[test]
    fn bound_function_traces_target_bound_this_and_arguments() {
        let target = JsFunction::native("boundTarget", noop_native);
        let bound_this = JsObject::new_ordinary();
        let argument = JsObject::new_ordinary();
        let prototype = JsObject::new_ordinary();
        let weak_target: Weak<JsFunction> = Rc::downgrade(&target);
        let weak_this: Weak<RefCell<JsObject>> = Rc::downgrade(&bound_this);
        let weak_argument: Weak<RefCell<JsObject>> = Rc::downgrade(&argument);
        let bound = JsFunction::bound(
            Value::Function(target.clone()),
            Value::Object(bound_this.clone()),
            vec![Value::Object(argument.clone())],
            crate::string::JsString::from_str("bound boundTarget"),
            0.0,
            Some(crate::object::PrototypeValue::Object(prototype.clone())),
        );
        drop(target);
        drop(bound_this);
        drop(argument);
        drop(prototype);

        // `bound` is held by this stack frame, so it is an external root; the
        // collector must follow its [[BoundTargetFunction]], [[BoundThis]] and
        // [[BoundArguments]] strong edges and keep all three alive.
        let _ = gc_collect();
        assert!(
            weak_target.strong_count() > 0,
            "bound target must stay alive through the bound function"
        );
        assert!(
            weak_this.strong_count() > 0,
            "bound this must stay alive through the bound function"
        );
        assert!(
            weak_argument.strong_count() > 0,
            "bound arguments must stay alive through the bound function"
        );
        drop(bound);
    }
}

#[cfg(test)]
mod collection_trace_tests {
    use super::*;
    use crate::object::{
        CollectionSlot, IterationKind, MapIteratorObject, MapObject, ProxyObject, WeakKey,
        WeakMapObject, WeakRefObject,
    };
    use crate::value::Value;
    use std::rc::Rc;

    #[test]
    fn map_holds_keys_and_values_strongly() {
        let map = JsObject::new_with_collection(None, CollectionSlot::Map(MapObject::default()));
        let key = JsObject::new_ordinary();
        let value = JsObject::new_ordinary();
        {
            let mut borrowed = map.borrow_mut();
            if let Some(CollectionSlot::Map(map)) = borrowed.collection.as_mut() {
                map.entries.push(Some((
                    Value::Object(key.clone()),
                    Value::Object(value.clone()),
                )));
            }
        }
        register_object(&map);
        let weak_key = Rc::downgrade(&key);
        let weak_value = Rc::downgrade(&value);
        drop(key);
        drop(value);
        gc_collect();
        assert!(
            weak_key.strong_count() > 0,
            "a reachable map must keep its key alive"
        );
        assert!(
            weak_value.strong_count() > 0,
            "a reachable map must keep its value alive"
        );
        drop(map);
    }

    #[test]
    fn weakmap_does_not_keep_key_alive() {
        let key = JsObject::new_ordinary();
        let weak_key = Rc::downgrade(&key);
        let weak_key_handle = WeakKey::from_value(&Value::Object(key.clone())).unwrap();
        let weakmap = JsObject::new_with_collection(
            None,
            CollectionSlot::WeakMap(WeakMapObject {
                entries: vec![(weak_key_handle, Value::Number(1.0))],
            }),
        );
        register_object(&weakmap);
        drop(key);
        gc_collect();
        assert_eq!(
            weak_key.strong_count(),
            0,
            "a weakmap must not keep its key alive"
        );
        drop(weakmap);
    }

    #[test]
    fn weakref_does_not_keep_target_alive() {
        let target = JsObject::new_ordinary();
        let weak_target = Rc::downgrade(&target);
        let weak_handle = WeakKey::from_value(&Value::Object(target.clone())).unwrap();
        let weakref = JsObject::new_with_collection(
            None,
            CollectionSlot::WeakRef(WeakRefObject {
                target: Some(weak_handle),
            }),
        );
        register_object(&weakref);
        drop(target);
        gc_collect();
        assert_eq!(
            weak_target.strong_count(),
            0,
            "a weakref must not keep its target alive"
        );
        drop(weakref);
    }

    #[test]
    fn proxy_traces_target_and_handler_strongly() {
        let target = JsObject::new_ordinary();
        let handler = JsObject::new_ordinary();
        let weak_target = Rc::downgrade(&target);
        let weak_handler = Rc::downgrade(&handler);
        let proxy = JsObject::new_with_collection(
            None,
            CollectionSlot::Proxy(ProxyObject {
                target: Value::Object(target.clone()),
                handler: Some(Value::Object(handler.clone())),
                revoked: false,
            }),
        );
        register_object(&proxy);
        drop(target);
        drop(handler);
        gc_collect();
        assert!(
            weak_target.strong_count() > 0,
            "proxy must trace its target"
        );
        assert!(
            weak_handler.strong_count() > 0,
            "proxy must trace its handler"
        );
        drop(proxy);
    }

    #[test]
    fn map_iterator_holds_map_strongly() {
        let map = JsObject::new_with_collection(None, CollectionSlot::Map(MapObject::default()));
        let weak_map = Rc::downgrade(&map);
        let iterator = JsObject::new_with_collection(
            None,
            CollectionSlot::MapIterator(MapIteratorObject {
                map: map.clone(),
                next_index: 0,
                kind: IterationKind::Values,
            }),
        );
        register_object(&iterator);
        drop(map);
        gc_collect();
        assert!(
            weak_map.strong_count() > 0,
            "a map iterator must keep its map alive"
        );
        drop(iterator);
    }

    #[test]
    fn revoked_proxy_traces_nothing() {
        let target = JsObject::new_ordinary();
        let handler = JsObject::new_ordinary();
        let weak_target = Rc::downgrade(&target);
        let weak_handler = Rc::downgrade(&handler);
        let proxy = JsObject::new_with_collection(
            None,
            CollectionSlot::Proxy(ProxyObject {
                target: Value::Undefined,
                handler: None,
                revoked: true,
            }),
        );
        register_object(&proxy);
        drop(target);
        drop(handler);
        gc_collect();
        assert_eq!(
            weak_target.strong_count(),
            0,
            "a revoked proxy must not keep its target alive"
        );
        assert_eq!(
            weak_handler.strong_count(),
            0,
            "a revoked proxy must not keep its handler alive"
        );
        drop(proxy);
    }
}
