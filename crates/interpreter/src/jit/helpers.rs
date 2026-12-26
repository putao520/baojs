//! Runtime helpers that JIT code calls instead of touching object memory.
//!
//! @trace REQ-BAOJS-011 GC contract: no direct object-slot writes from JIT.
//!
//! Native code never stores to an object slot. Property access goes through
//! these helpers, which route through `Value::get_property` /
//! `Value::set_property` and therefore through the ordinary `[[Get]]` /
//! `[[Set]]` algorithms (Proxy traps, accessor setters, `[[Set]]` invariants,
//! `gc::note_*` write barriers). Tier-1 v1 emits no property-access
//! instruction at all — `GetProp`/`SetProp`/`GetElem`/`SetElem` are
//! shape-rejections — so these are the seam the next tier extends.
//!
//! The boxing helpers (`jit_helper_box_*`) are the Tier-1 native code's only
//! way of producing a `Value` from a fast-path result. They perform an
//! ownership assignment on the caller's storage (`ptr::write`), which is what
//! makes the register-array GC contract sound: every register slot always
//! holds a real owned `Value`.
//!
//! `jit_helper_check_entry` validates the entry invariant the native register
//! model depends on (a fresh frame has every register `undefined`).
//!
//! # ABI
//!
//! All helpers use the C ABI (`extern "C"`) so Cranelift can describe them
//! with a single `Signature`. Returning `i32` lets the JIT branch on
//! success/failure without touching floating-point state.

use std::cell::RefCell;
use std::rc::Rc;

use baojs_bytecode::{BinaryOp, UnaryOp};

use crate::gc;
use crate::number;
use crate::object::{
    JsObject, ObjectKind, ObjectRef, PropertyAttributes, PropertyKey, PrototypeValue, is_length,
};
use crate::string::JsString;
use crate::value::{BindingCell, BindingCellRef, Value};
use crate::vm::Vm;

/// @trace REQ-BAOJS-042 runtime-measured layout constants used by the CLIF JIT
/// inline guards (D2a). Every field is measured once per process from a real
/// object, so no `repr(Rust)` assumption is baked into compiled code.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct JitObjectLayout {
    /// Byte offset from the `Value::Object` payload u64 to the `RefCell` data
    /// (Rc::as_ptr points at the RcBox value itself).
    pub rcbox_value_off: u64,
    /// Byte offset from `&RefCell<JsObject>` to its borrow-flag word.
    pub refcell_borrow_off: u64,
    /// Byte offset from `&RefCell<JsObject>` to `JsObject` data (RefCell::as_ptr delta).
    pub refcell_value_off: u64,
    /// Byte offset of `JsObject.shape` within `JsObject`.
    pub shape_field_off: u64,
    /// Byte offset from the `Rc<Shape>` payload pointer to the `Shape` data.
    pub shape_rcbox_value_off: u64,
    /// Byte offset of `Shape.id` within `Shape`.
    pub shape_id_off: u64,
    /// Byte offset of `JsObject.slots` (the `Vec<Value>`) within `JsObject`.
    pub slots_field_off: u64,
    /// Byte offsets inside the `Vec<Value>` representation: data pointer,
    /// length, capacity (measured, not assumed).
    pub vec_ptr_off: u64,
    pub vec_len_off: u64,
    pub vec_cap_off: u64,
    /// Stable address of the global shape epoch (`u32`, Relaxed).
    pub epoch_addr: u64,
    /// `size_of::<Value>()` (24).
    pub value_size: u64,
    /// `offset_of!(Value, tag)` (0).
    pub tag_off: u64,
    /// `offset_of!(Value, payload)` (8).
    pub payload_off: u64,
    /// Tag byte of `Value::Number`.
    pub tag_number: u64,
    /// Tag byte of `Value::Object`.
    pub tag_object: u64,
}

static JIT_OBJECT_LAYOUT: std::sync::OnceLock<JitObjectLayout> = std::sync::OnceLock::new();

/// Measure object-layout offsets once per process from a live object.
fn measure_jit_object_layout() -> JitObjectLayout {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::object::{JsObject, PropertyKey};
    use crate::shape::Shape;
    use crate::value::layout;

    let obj = JsObject::new_ordinary();
    {
        let mut b = obj.borrow_mut();
        b.set(PropertyKey::from_str("__probe_a"), Value::Number(1.0))
            .expect("probe set");
        b.set(PropertyKey::from_str("__probe_b"), Value::Number(2.0))
            .expect("probe set");
        // Make capacity clearly larger than length so the Vec layout probe can
        // tell the len and cap words apart.
        b.slots.reserve(16);
    }

    // The raw u64 stored in a `Value::Object` payload is the `Rc` box pointer;
    // `Rc::as_ptr` points at the contained `RefCell<JsObject>` value. Measure
    // the difference so callers can add the offset to the payload.
    let tmp_value = Value::Object(Rc::clone(&obj));
    let payload_u64 = unsafe {
        *(((&tmp_value as *const Value as *const u8).add(layout::PAYLOAD_OFFSET)) as *const u64)
    } as usize;
    let refcell_ptr = Rc::as_ptr(&obj) as usize;
    let rcbox_value_off = (refcell_ptr as i64 - payload_u64 as i64) as u64;
    assert!(
        refcell_ptr >= payload_u64,
        "RefCell pointer must sit at or above the Rc box base"
    );

    // JsObject address via RefCell::as_ptr.
    let value_ptr = obj.as_ptr() as usize;
    let refcell_value_off = (value_ptr as i64 - refcell_ptr as i64) as u64;

    // Borrow flag: measure which word before the container data changes from
    // zero (unborrowed) to non-zero while immutably borrowed.
    let refcell_borrow_off = {
        let header_words = (refcell_value_off as usize) / std::mem::size_of::<usize>();
        let before: Vec<isize> = (0..header_words)
            .map(|i| unsafe { *((refcell_ptr as *const isize).add(i)) })
            .collect();
        {
            let _guard = obj.borrow();
            let mut changed = Vec::new();
            for (i, &old) in before.iter().enumerate() {
                let now = unsafe { *((refcell_ptr as *const isize).add(i)) };
                if now != old {
                    assert_eq!(old, 0, "borrow flag starts at zero");
                    assert_ne!(now, 0, "borrow flag becomes non-zero when borrowed");
                    changed.push(i);
                }
            }
            assert_eq!(changed.len(), 1, "exactly one borrow flag word changes");
            changed[0] as u64 * std::mem::size_of::<usize>() as u64
        }
    };

    let borrowed = obj.borrow();
    let base = (&*borrowed as *const JsObject) as usize;

    let shape_field_off = (&borrowed.shape as *const _ as usize - base) as u64;
    let slots_field_off = (&borrowed.slots as *const Vec<Value> as usize - base) as u64;

    // Vec<Value> layout: measure raw words (std may order ptr/cap/len; probe,
    // never assume).
    let slots_ptr = borrowed.slots.as_ptr() as usize;
    let slots_len = borrowed.slots.len();
    let slots_cap = borrowed.slots.capacity();
    let vec_base = &borrowed.slots as *const Vec<Value> as usize;
    let words: [usize; 3] = unsafe {
        [
            *(vec_base as *const usize),
            *((vec_base as *const usize).add(1)),
            *((vec_base as *const usize).add(2)),
        ]
    };
    let (vec_ptr_off, vec_len_off, vec_cap_off) =
        measure_vec_offsets(slots_ptr, slots_len, slots_cap, &words);

    // Shape Rc payload -> Shape data offset: read the raw Rc box pointer out
    // of the `JsObject.shape` field itself, compare with `Rc::as_ptr`.
    let shape_field_base = &borrowed.shape as *const crate::shape::ShapeRef as usize;
    let shape_rc_payload = unsafe { *(shape_field_base as *const usize) };
    let shape_data_ptr = Rc::as_ptr(&borrowed.shape) as usize;
    assert!(
        shape_data_ptr >= shape_rc_payload,
        "Shape pointer must sit at or above the Rc box base"
    );
    let shape_rcbox_value_off = (shape_data_ptr as i64 - shape_rc_payload as i64) as u64;
    let shape_id_off = {
        let s: &Shape = &borrowed.shape;
        (&s.id as *const u32 as usize - shape_data_ptr) as u64
    };
    drop(borrowed);

    JitObjectLayout {
        rcbox_value_off,
        refcell_borrow_off,
        refcell_value_off,
        shape_field_off,
        shape_rcbox_value_off,
        shape_id_off,
        slots_field_off,
        vec_ptr_off,
        vec_len_off,
        vec_cap_off,
        epoch_addr: crate::shape::epoch_addr() as u64,
        value_size: layout::VALUE_SIZE as u64,
        tag_off: layout::TAG_OFFSET as u64,
        payload_off: layout::PAYLOAD_OFFSET as u64,
        tag_number: layout::TAG_NUMBER as u64,
        tag_object: layout::TAG_OBJECT as u64,
    }
}

/// Measure Vec<Value> raw-word offsets from a reference sample.
fn measure_vec_offsets(ptr: usize, len: usize, cap: usize, words: &[usize; 3]) -> (u64, u64, u64) {
    let mut ptr_off: Option<usize> = None;
    let mut len_off: Option<usize> = None;
    let mut cap_off: Option<usize> = None;
    for (i, &w) in words.iter().enumerate() {
        let off = i * std::mem::size_of::<usize>();
        if w == ptr {
            ptr_off = Some(off);
        } else if w == len && len != cap {
            len_off = Some(off);
        } else if w == cap && cap != len {
            cap_off = Some(off);
        }
    }
    let ptr_off = ptr_off.expect("Vec data-pointer offset found");
    let len_off = len_off.expect("Vec length offset found");
    let cap_off = cap_off.expect("Vec capacity offset found");
    (ptr_off as u64, len_off as u64, cap_off as u64)
}

/// Safe accessor for the measured layout.
pub fn object_layout() -> &'static JitObjectLayout {
    JIT_OBJECT_LAYOUT.get_or_init(measure_jit_object_layout)
}

/// Returns a process-stable pointer to the runtime-measured object layout
/// used by CLIF inline guards (D2a).
#[unsafe(no_mangle)]
pub extern "C" fn jit_helper_object_layout() -> *const JitObjectLayout {
    object_layout() as *const JitObjectLayout
}

/// Status codes returned by entry-check and property helpers.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperStatus {
    /// Operation succeeded.
    Ok = 0,
    /// Operation failed (invariant break or unsupported shape); the JIT must
    /// deopt.
    Deopt = -1,
}

/// Convert a `Value` key into a `PropertyKey`. String keys map directly;
/// finite non-negative integers map to canonical array indices. Anything else
/// (symbols, non-index numbers, booleans…) deopts: the helper does not carry
/// the realm context the symbol identity check needs, and the ToPropertyKey
/// coercion of exotic keys is interpreter semantics not emitted at Tier-1.
fn key_from_value(key: &Value) -> Option<PropertyKey> {
    match key {
        Value::Number(n) => {
            if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= u32::MAX as f64 {
                Some(PropertyKey::Index(*n as u32))
            } else {
                None
            }
        }
        Value::String(s) => Some(PropertyKey::from_string(s)),
        _ => None,
    }
}

/// Read a property through the ordinary `[[Get]]` algorithm.
///
/// # Safety
///
/// * `vm` must be a valid pointer to the current `Vm` (mutably borrowed for
///   the call; the helper does not retain it).
/// * `obj` and `key` must point to initialised `Value`s.
/// * `out` must point to owned or uninitialised storage the helper may
///   overwrite.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_property(
    vm: *mut std::ffi::c_void,
    obj: *const Value,
    key: *const Value,
    out: *mut Value,
) -> i32 {
    if vm.is_null() || obj.is_null() || key.is_null() || out.is_null() {
        return HelperStatus::Deopt as i32;
    }
    // SAFETY: caller guarantees all pointers are valid for this call.
    let _vm = unsafe { &mut *(vm as *mut Vm) };
    let obj = unsafe { &*obj };
    let key = unsafe { &*key };
    let property_key = match key_from_value(key) {
        Some(property_key) => property_key,
        None => return HelperStatus::Deopt as i32,
    };
    match obj.get_property(&property_key) {
        Ok(value) => {
            // SAFETY: `out` is owned or uninitialised storage per contract.
            unsafe { std::ptr::write(out, value) };
            HelperStatus::Ok as i32
        }
        Err(_) => HelperStatus::Deopt as i32,
    }
}

/// Write a property through the ordinary `[[Set]]` algorithm (write barriers
/// included). A throwing or violating write is a deopt, never a silent skip.
///
/// # Safety
///
/// Same requirements as [`jit_helper_get_property`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_property(
    vm: *mut std::ffi::c_void,
    obj: *const Value,
    key: *const Value,
    value: *const Value,
) -> i32 {
    if vm.is_null() || obj.is_null() || key.is_null() || value.is_null() {
        return HelperStatus::Deopt as i32;
    }
    // SAFETY: caller guarantees all pointers are valid for this call.
    let _vm = unsafe { &mut *(vm as *mut Vm) };
    let obj = unsafe { &*obj };
    let key = unsafe { &*key };
    let value = unsafe { &*value };
    let property_key = match key_from_value(key) {
        Some(property_key) => property_key,
        None => return HelperStatus::Deopt as i32,
    };
    match obj.set_property(property_key, value.clone()) {
        Ok(()) => HelperStatus::Ok as i32,
        Err(_) => HelperStatus::Deopt as i32,
    }
}

/// Fast named-property read with inline cache (`GetProp` IC). Fast-first: the
/// cached `(epoch, shape_id, offset)` entry is validated before the name
/// constant is read and before any `PropertyKey` is built — a hit reads
/// `slots[offset]` directly (no key construction, no shape hash lookup, one
/// `RefCell` borrow, one slot `Value` clone). A miss runs the ordinary
/// `[[Get]]` walk and relearns the shaped own-data entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_prop_ic(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    object_slot: usize,
    constants: *const Value,
    name_idx: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    // Fast-first hit path: validate the cached layout before touching the
    // name constant or building a `PropertyKey`.
    let cached = unsafe { (*ic).get() };
    if cached.shape_id != 0 && cached.offset != u32::MAX && cached.epoch == crate::shape::epoch() {
        let hit_value = {
            // SAFETY: `registers` points to the caller's register array and
            // `object_slot` is an in-bounds slot per the ABI contract.
            let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
                return HelperStatus::Deopt as i32;
            };
            let borrowed = object.borrow();
            if borrowed.shape.id == cached.shape_id
                && borrowed.collection.is_none()
                && borrowed.accessors.is_empty()
            {
                // Boundary checked: an out-of-range offset is a miss (never a
                // panic) so the slow path relearns.
                borrowed.slots.get(cached.offset as usize).cloned()
            } else {
                None
            }
        };
        if let Some(value) = hit_value {
            // SAFETY: `dst` is an in-bounds register slot per the ABI contract.
            unsafe { slot_write(registers, dst, value) };
            return HelperStatus::Ok as i32;
        }
    }
    // Miss path: ordinary `[[Get]]` walk, then learn the shaped own-data entry.
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let obj_val = unsafe { slot_clone(registers as *const Value, object_slot) };
    let object = match &obj_val {
        Value::Object(object) => object.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    match fast_get_property(&obj_val, &key) {
        Some(value) => {
            {
                let borrowed = object.borrow();
                if !borrowed.shape.is_dictionary()
                    && let Some(&offset) = borrowed.shape.index.get(&key)
                {
                    let shape_id = borrowed.shape.id;
                    drop(borrowed);
                    // SAFETY: `ic` points to this call site's valid IC cell.
                    unsafe {
                        (*ic).set(crate::jit::compiler::IcEntry {
                            epoch: crate::shape::epoch(),
                            shape_id,
                            offset,
                        });
                    }
                }
            }
            // SAFETY: `dst` is an in-bounds register slot per the ABI contract.
            unsafe { slot_write(registers, dst, value) };
            HelperStatus::Ok as i32
        }
        None => HelperStatus::Deopt as i32,
    }
}

/// Fast named-property write with inline cache (`SetProp` IC). Fast-first: the
/// cached `(epoch, shape_id, offset)` entry is validated before the name
/// constant is read and before any `PropertyKey` is built — a hit on an
/// extensible shaped object whose own slot is writable writes `slots[offset]`
/// directly after the `gc::note_edge` barrier. A miss (including dictionary,
/// accessor, non-extensible or non-writable shapes and out-of-range offsets)
/// runs the ordinary `[[Set]]` path and relearns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_prop_ic(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    object_slot: usize,
    constants: *const Value,
    name_idx: usize,
    src_slot: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    // Fast-first hit path: validate the cached layout before touching the
    // name constant or building a `PropertyKey`.
    let cached = unsafe { (*ic).get() };
    if cached.shape_id != 0 && cached.offset != u32::MAX && cached.epoch == crate::shape::epoch() {
        // SAFETY: `registers` points to the caller's register array and
        // `object_slot` is an in-bounds slot per the ABI contract.
        if let Value::Object(object) = unsafe { &*registers.add(object_slot) } {
            let offset = cached.offset as usize;
            let stable = {
                let borrowed = object.borrow();
                borrowed.shape.id == cached.shape_id
                    && borrowed.collection.is_none()
                    && borrowed.extensible
                    && borrowed.accessors.is_empty()
                    && offset < borrowed.slots.len()
                    && borrowed.shape.keys.get(offset).is_some_and(|key| {
                        borrowed
                            .attributes
                            .get(key)
                            .is_none_or(|attributes| attributes.writable)
                    })
            };
            if stable {
                let value = unsafe { slot_clone(registers, src_slot) };
                let mut borrowed = object.borrow_mut();
                if let Some(slot) = borrowed.slots.get_mut(offset) {
                    // SAFETY: the register at `object_slot` is the container
                    // `Value` for the write barrier.
                    gc::note_edge(unsafe { &*registers.add(object_slot) }, &value);
                    *slot = value;
                    return HelperStatus::Ok as i32;
                }
            }
        }
    }
    // Miss / unstable shape: ordinary `[[Set]]` path, then learn.
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let obj_val = unsafe { slot_clone(registers, object_slot) };
    let object = match &obj_val {
        Value::Object(object) => object.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    {
        let borrowed = object.borrow();
        if borrowed.shape.is_dictionary()
            || !borrowed.extensible
            || borrowed.accessors.contains_key(&key)
            || borrowed
                .attributes
                .get(&key)
                .is_some_and(|attributes| !attributes.writable)
        {
            drop(borrowed);
            if !prototype_chain_allows_write(&object, &key) {
                return HelperStatus::Deopt as i32;
            }
            let value = unsafe { slot_clone(registers, src_slot) };
            gc::note_edge(&obj_val, &value);
            return match object.borrow_mut().set(key, value) {
                Ok(()) => HelperStatus::Ok as i32,
                Err(_) => HelperStatus::Deopt as i32,
            };
        }
    }
    if !prototype_chain_allows_write(&object, &key) {
        return HelperStatus::Deopt as i32;
    }
    let value = unsafe { slot_clone(registers, src_slot) };
    gc::note_edge(&obj_val, &value);
    // Bind the result first so the `RefMut` temporary is released at the end
    // of the `let` statement; the learn step below re-borrows the same object.
    let set_result = object.borrow_mut().set(key.clone(), value);
    match set_result {
        Ok(()) => {
            let learned = {
                let borrowed = object.borrow();
                if !borrowed.shape.is_dictionary() {
                    borrowed
                        .shape
                        .index
                        .get(&key)
                        .copied()
                        .map(|offset| (borrowed.shape.id, offset))
                } else {
                    None
                }
            };
            if let Some((shape_id, offset)) = learned {
                // SAFETY: `ic` points to this call site's valid IC cell.
                unsafe {
                    (*ic).set(crate::jit::compiler::IcEntry {
                        epoch: crate::shape::epoch(),
                        shape_id,
                        offset,
                    });
                }
            }
            HelperStatus::Ok as i32
        }
        Err(_) => HelperStatus::Deopt as i32,
    }
}

/// Entry-invariant check: `0` iff every one of the `count` registers is
/// `undefined` (the fresh-frame value the native register model assumes).
/// Anything else is a deopt.
///
/// # Safety
///
/// `registers` must point to `count` initialised `Value`s (or be null with
/// `count == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_check_entry(registers: *const Value, count: usize) -> i32 {
    if registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    // SAFETY: caller guarantees `count` initialised Values.
    let registers = unsafe { std::slice::from_raw_parts(registers, count) };
    if registers
        .iter()
        .all(|value| matches!(value, Value::Undefined))
    {
        HelperStatus::Ok as i32
    } else {
        HelperStatus::Deopt as i32
    }
}

/// Box a fast-path number into `out` (ownership assignment).
///
/// # Safety
///
/// `out` must point to owned or uninitialised storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_box_number(out: *mut Value, value: f64) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is owned or uninitialised storage per contract.
    unsafe { std::ptr::write(out, Value::Number(value)) };
}

/// Box `null` into `out` (ownership assignment).
///
/// # Safety
///
/// Same as [`jit_helper_box_number`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_box_null(out: *mut Value) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is owned or uninitialised storage per contract.
    unsafe { std::ptr::write(out, Value::Null) };
}

/// Box `undefined` into `out` (ownership assignment).
///
/// # Safety
///
/// Same as [`jit_helper_box_number`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_box_undefined(out: *mut Value) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is owned or uninitialised storage per contract.
    unsafe { std::ptr::write(out, Value::Undefined) };
}

/// Box a fast-path boolean into `out` (ownership assignment).
///
/// # Safety
///
/// Same as [`jit_helper_box_number`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_box_boolean(out: *mut Value, flag: i32) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is owned or uninitialised storage per contract.
    unsafe { std::ptr::write(out, Value::Boolean(flag != 0)) };
}

/// `ToInt32` for a fast-path number.
///
/// @trace REQ-BAOJS-011 mirrors `number::to_int32` (ECMA-262 §7.1.6).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_to_int32(value: f64) -> i32 {
    crate::number::to_int32(value)
}

/// `ToUint32` for a fast-path number.
///
/// @trace REQ-BAOJS-011 mirrors `number::to_uint32` (ECMA-262 §7.1.7).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_to_uint32(value: f64) -> u32 {
    crate::number::to_uint32(value)
}

// ---------------------------------------------------------------------------
// Global numeric fast path (stage C): per-callsite IC (epoch + shape_id +
// slot offset) over the realm global object. Globals are ordinary shaped
// object properties, so the shape IC guards apply verbatim; a Number read or
// write on a hit bypasses the hash-map lookup entirely. Internal callees
// (function values) and non-Number bindings never learn and always fall back
// to the ordinary get_global / set_global helpers.
// ---------------------------------------------------------------------------

/// Numeric global read (`GetGlobal`/`GetGlobalOrUndefined`): status `0` and
/// the `Number` f64 on hit; `-1` miss/deopt (the caller falls back to
/// `get_global`).
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_global_number(
    vm: *mut std::ffi::c_void,
    constants: *const Value,
    name_idx: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
) -> (i32, f64) {
    if vm.is_null() || constants.is_null() || ic.is_null() {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let cached = unsafe { (*ic).get() };
    if cached.shape_id != 0 && cached.epoch == crate::shape::epoch() {
        let vm = unsafe { &mut *(vm as *mut Vm) };
        let global = vm.jit_global_object().borrow();
        if global.shape.id == cached.shape_id
            && let Some(Value::Number(number)) = global.slots.get(cached.offset as usize)
        {
            return (HelperStatus::Ok as i32, *number);
        }
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    // Miss: full lookup through the ordinary path, then learn the entry when
    // the binding is a plain shaped `Number` data global (internal callees
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    let key = PropertyKey::from_string(&name);
    let Some(Value::Number(number)) = vm.jit_lookup_global(&name) else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    let number = number;
    let global = vm.jit_global_object().borrow();
    if !global.shape.is_dictionary()
        && let Some(&offset) = global.shape.index.get(&key)
    {
        unsafe {
            (*ic).set(crate::jit::compiler::IcEntry {
                epoch: crate::shape::epoch(),
                shape_id: global.shape.id,
                offset,
            });
        }
        return (HelperStatus::Ok as i32, number);
    }
    (HelperStatus::Deopt as i32, f64::NAN)
}

/// Numeric global write (`SetGlobal`): on IC hit stores `value` in place over
/// the existing `Number` slot; on miss runs the ordinary global set and
/// relearns. A `Number` store carries no `Rc` edge, so no write barrier.
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].

/// Numeric global write (`SetGlobal`): on IC hit stores `value` in place over
/// the existing `Number` slot; on miss runs the ordinary global set and
/// relearns. A `Number` store carries no `Rc` edge, so no write barrier.
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_global_number(
    vm: *mut std::ffi::c_void,
    constants: *const Value,
    name_idx: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
    value: f64,
) -> i32 {
    if vm.is_null() || constants.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let cached = unsafe { (*ic).get() };
    if cached.shape_id != 0 && cached.epoch == crate::shape::epoch() {
        let vm = unsafe { &mut *(vm as *mut Vm) };
        let mut global = vm.jit_global_object().borrow_mut();
        if global.shape.id == cached.shape_id
            && let Some(slot) = global.slots.get_mut(cached.offset as usize)
            && let Value::Number(current) = slot
        {
            *current = value;
            return HelperStatus::Ok as i32;
        }
        return HelperStatus::Deopt as i32;
    }
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let global = vm.jit_global_object().clone();
    if global
        .borrow_mut()
        .set(key.clone(), Value::Number(value))
        .is_err()
    {
        return HelperStatus::Deopt as i32;
    }
    // Learn only when the write landed as a shaped data slot.
    let borrowed = global.borrow();
    if !borrowed.shape.is_dictionary()
        && let Some(&offset) = borrowed.shape.index.get(&key)
    {
        unsafe {
            (*ic).set(crate::jit::compiler::IcEntry {
                epoch: crate::shape::epoch(),
                shape_id: borrowed.shape.id,
                offset,
            });
        }
    }
    HelperStatus::Ok as i32
}

/// Value-kind global read (`GetGlobal` IC tier 2): on IC hit writes the slot's
/// owned `Value` into `registers[dst]` and returns `0`; on miss falls back to the
/// full `get_global` lookup (`vm.jit_lookup_global`, identical to
/// [`jit_helper_get_global`]), learns the shaped own-data slot when present, and
/// writes `dst` with the binding value. Returns `0` on success, `-1` when the
/// binding is absent (the caller deopts so the interpreter raises the
/// ReferenceError). Internal callee markers never land on the global object and
/// remain handled by the full path without learning.
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_global_value(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    constants: *const Value,
    name_idx: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let cached = unsafe { (*ic).get() };
    if cached.shape_id != 0 && cached.offset != u32::MAX && cached.epoch == crate::shape::epoch() {
        let vm = unsafe { &mut *(vm as *mut Vm) };
        let global = vm.jit_global_object().borrow();
        if global.shape.id == cached.shape_id {
            if let Some(value) = global.slots.get(cached.offset as usize).cloned() {
                drop(global);
                unsafe { slot_write(registers, dst, value) };
                return HelperStatus::Ok as i32;
            }
        }
        drop(global);
    }
    // Miss: full `get_global` lookup, then learn the shaped own-data slot.
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let Some(value) = vm.jit_lookup_global(&name) else {
        return HelperStatus::Deopt as i32;
    };
    let learned = {
        let global = vm.jit_global_object().borrow();
        if !global.shape.is_dictionary()
            && let Some(&offset) = global.shape.index.get(&key)
        {
            Some((global.shape.id, offset))
        } else {
            None
        }
    };
    if let Some((shape_id, offset)) = learned {
        unsafe {
            (*ic).set(crate::jit::compiler::IcEntry {
                epoch: crate::shape::epoch(),
                shape_id,
                offset,
            });
        }
    }
    unsafe { slot_write(registers, dst, value) };
    HelperStatus::Ok as i32
}

/// Value-kind global write (`SetGlobal` IC tier 2): on IC hit writes the
/// `Value` into `slots[offset]` after the `gc::note_edge` barrier and returns
/// `0`; on miss falls back to the full-path global assignment (same semantics
/// as [`jit_helper_set_global`]) and learns the shaped own-data slot. Missing
/// bindings deopt so the interpreter applies the strict ReferenceError /
/// sloppy-create rules.
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_global_value(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    constants: *const Value,
    name_idx: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
    src_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let cached = unsafe { (*ic).get() };
    if cached.shape_id != 0 && cached.offset != u32::MAX && cached.epoch == crate::shape::epoch() {
        let vm = unsafe { &mut *(vm as *mut Vm) };
        let global_ref = vm.jit_global_object();
        let container = Value::Object(global_ref.clone());
        let mut global = global_ref.borrow_mut();
        if global.shape.id == cached.shape_id {
            if let Some(slot) = global.slots.get_mut(cached.offset as usize) {
                let value = unsafe { slot_clone(registers, src_slot) };
                gc::note_edge(&container, &value);
                *slot = value;
                return HelperStatus::Ok as i32;
            }
        }
        drop(global);
    }
    // Miss: full-path global assignment with IC learning.
    unsafe { jit_helper_set_global(vm, registers, constants, name_idx, ic, src_slot) }
}

/// Full-path global write (`SetGlobal`): resolves the name constant, stores the
/// value on the realm global object through the ordinary object-set path, and
/// relearns the shaped data slot IC on a stable write. Missing bindings deopt
/// (`-1`) so the interpreter performs the strict-mode ReferenceError path.
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_global(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    constants: *const Value,
    name_idx: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
    src_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let value = unsafe { slot_clone(registers, src_slot) };
    let global = vm.jit_global_object().clone();
    // Missing binding: deopt so the interpreter raises the strict ReferenceError.
    // (Non-strict create-global-var would need strictness, not exposed to JIT.)
    if global.borrow().get(&key).is_none() && vm.jit_lookup_global(&name).is_none() {
        return HelperStatus::Deopt as i32;
    }
    // GC barrier before mutation (global object is the container).
    gc::note_edge(&Value::Object(vm.jit_global_object().clone()), &value);
    if global.borrow_mut().set(key.clone(), value).is_err() {
        return HelperStatus::Deopt as i32;
    }
    let borrowed = global.borrow();
    if !borrowed.shape.is_dictionary()
        && let Some(&offset) = borrowed.shape.index.get(&key)
    {
        unsafe {
            (*ic).set(crate::jit::compiler::IcEntry {
                epoch: crate::shape::epoch(),
                shape_id: borrowed.shape.id,
                offset,
            });
        }
    }
    HelperStatus::Ok as i32
}

/// JS `%` on two numbers (`f64` remainder is `fmod`: sign follows the
/// dividend, division by zero and NaN yield NaN).
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::Rem` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_rem(left: f64, right: f64) -> f64 {
    left % right
}

/// JS `**` on two numbers.
///
/// @trace REQ-BAOJS-011 same semantics as `power` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_pow(base: f64, exponent: f64) -> f64 {
    power_number(base, exponent)
}

/// JS `**` on two numbers (shared by the SSA helper and the slot-based
/// `jit_helper_binary` fast path).
fn power_number(base: f64, exponent: f64) -> f64 {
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

/// JS `&` on two numbers.
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::BitAnd` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_bit_and(left: f64, right: f64) -> f64 {
    f64::from(crate::number::to_int32(left) & crate::number::to_int32(right))
}

/// JS `|` on two numbers.
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::BitOr` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_bit_or(left: f64, right: f64) -> f64 {
    f64::from(crate::number::to_int32(left) | crate::number::to_int32(right))
}

/// JS `^` on two numbers.
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::BitXor` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_bit_xor(left: f64, right: f64) -> f64 {
    f64::from(crate::number::to_int32(left) ^ crate::number::to_int32(right))
}

/// JS `<<` on two numbers (shift count is the low five bits of `ToUint32`).
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::Shl` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_shl(left: f64, right: f64) -> f64 {
    let value = crate::number::to_int32(left);
    let shift = crate::number::to_uint32(right) & 31;
    f64::from(value.wrapping_shl(shift))
}

/// JS `>>` on two numbers (arithmetic shift, count modulo 32).
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::Shr` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_shr(left: f64, right: f64) -> f64 {
    let value = crate::number::to_int32(left);
    let shift = crate::number::to_uint32(right) & 31;
    f64::from(value.wrapping_shr(shift))
}

/// JS `>>>` on two numbers (logical shift over the unsigned 32-bit value).
///
/// @trace REQ-BAOJS-011 mirrors `number_binary` `Op::UShr` in `vm.rs`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_ushr(left: f64, right: f64) -> f64 {
    let value = crate::number::to_uint32(left);
    let shift = crate::number::to_uint32(right) & 31;
    f64::from(value >> shift)
}

/// Write a deopt-time CLIF register back into the frame's register array.
///
/// `kind` is the static register kind the compiler assigned: `0` undefined,
/// `1` null, `2` number, `3` boolean. The store uses ordinary Rust
/// assignment so the previous `Value` in the slot is dropped before the new
/// one is written (ownership stays intact for the GC).
///
/// # Safety
///
/// `registers` must point to the frame's own `Vec<Value>` backing storage
/// and `slot` must be less than its length (guaranteed by the caller).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_register(
    registers: *mut Value,
    slot: usize,
    value: f64,
    kind: i32,
) {
    if registers.is_null() {
        return;
    }
    // SAFETY: `registers` points to the frame's own Vec<Value> and `slot`
    // is in bounds per the caller contract.
    unsafe {
        *registers.add(slot) = match kind {
            0 => Value::Undefined,
            1 => Value::Null,
            2 => Value::Number(value),
            3 => Value::Boolean(value != 0.0),
            _ => Value::Undefined,
        };
    }
}

/// Entry guard for a native function: the first `params` registers must hold
/// `Number`s and the remaining `count - params` registers must hold
/// `Undefined`. Returns `Ok` on success, `Deopt` otherwise.
///
/// # Safety
///
/// `registers` must point to `count` initialised `Value`s (or be null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_check_entry_params(
    registers: *const Value,
    count: usize,
    params: usize,
) -> i32 {
    if registers.is_null() || params > count {
        return HelperStatus::Deopt as i32;
    }
    // SAFETY: caller guarantees `count` initialised Values.
    let registers = unsafe { std::slice::from_raw_parts(registers, count) };
    if registers[..params]
        .iter()
        .all(|value| matches!(value, Value::Number(_)))
        && registers[params..]
            .iter()
            .all(|value| matches!(value, Value::Undefined))
    {
        HelperStatus::Ok as i32
    } else {
        HelperStatus::Deopt as i32
    }
}

/// Read the `index`-th parameter register as an `f64` for the native fast
/// path. The entry guard has already established that it is a `Number`.
///
/// # Safety
///
/// `registers` must point to initialised `Value`s and `index` must be in
/// bounds (guaranteed by the entry guard).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_param_number(registers: *const Value, index: usize) -> f64 {
    if registers.is_null() {
        return f64::NAN;
    }
    // SAFETY: `index` is in bounds per the entry guard.
    match unsafe { &*registers.add(index) } {
        Value::Number(n) => *n,
        _ => f64::NAN,
    }
}

// ---------------------------------------------------------------------------
// Stage-B helpers (REQ-BAOJS-011): slot-resident register values, binding
// cells, upvalues, globals, heap fast paths and calls.
// ---------------------------------------------------------------------------

/// Reads one register slot as an owned clone (caller guarantees validity).
unsafe fn slot_clone(registers: *const Value, slot: usize) -> Value {
    unsafe { (*registers.add(slot)).clone() }
}

/// Writes one register slot, dropping the previous owned `Value`.
unsafe fn slot_write(registers: *mut Value, slot: usize, value: Value) {
    unsafe { *registers.add(slot) = value };
}

/// Copies `registers[src]` into `registers[dst]` (slot-resident move).
///
/// # Safety
///
/// `registers` must point to an initialised register array large enough for
/// both indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_slot_copy(registers: *mut Value, dst: usize, src: usize) {
    if registers.is_null() {
        return;
    }
    let value = unsafe { slot_clone(registers as *const Value, src) };
    unsafe { slot_write(registers, dst, value) };
}

/// Clones `constants[index]` into `registers[dst]`.
///
/// # Safety
///
/// Both pointers must be valid for the given indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_const(
    registers: *mut Value,
    dst: usize,
    constants: *const Value,
    index: usize,
) {
    if registers.is_null() || constants.is_null() {
        return;
    }
    let value = unsafe { slot_clone(constants, index) };
    unsafe { slot_write(registers, dst, value) };
}

/// Returns 1 when the value in `registers[slot]` is truthy, 0 otherwise.
///
/// # Safety
///
/// `registers` must point to an initialised register array containing `slot`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_truthy(registers: *const Value, slot: usize) -> i32 {
    if registers.is_null() {
        return 0;
    }
    i32::from(unsafe { &*registers.add(slot) }.to_boolean())
}

/// Clones the return-value register into `out` (ownership write).
///
/// # Safety
///
/// `registers` must point to an initialised register array containing `src`;
/// `out` must point to uninitialised storage (the driver's
/// `MaybeUninit<Value>`); the write must not drop whatever was there before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_return_slot(
    registers: *const Value,
    src: usize,
    out: *mut Value,
) {
    if registers.is_null() || out.is_null() {
        return;
    }
    let value = unsafe { slot_clone(registers, src) };
    // Ownership assignment into uninitialised `out`: `ptr::write` mirrors the
    // boxing helpers; a plain `*out = value` would drop garbage first.
    unsafe { std::ptr::write(out, value) };
}

/// Writes the interned `typeof` token string for `tag` into the slot:
/// `0` -> "undefined", `1` -> "object", `2` -> "boolean", `3` -> "number".
///
/// # Safety
///
/// `registers` must point to an initialised register array containing `slot`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_register_typeof(
    registers: *mut Value,
    slot: usize,
    tag: i32,
) {
    if registers.is_null() {
        return;
    }
    let token = match tag {
        0 => "undefined",
        1 => "object",
        2 => "boolean",
        3 => "number",
        _ => return,
    };
    unsafe { slot_write(registers, slot, Value::String(JsString::from_str(token))) };
}

/// Writes `Value::Number(value)` into the slot.
///
/// # Safety
///
/// `registers` must point to an initialised register array containing `slot`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_box_slot_number(
    registers: *mut Value,
    slot: usize,
    value: f64,
) {
    if registers.is_null() {
        return;
    }
    unsafe { slot_write(registers, slot, Value::Number(value)) };
}

/// Loads the `index`-th upvalue cell into `registers[dst]`. Out-of-range or
/// uninitialized (TDZ) cells deopt (`-1`).
///
/// # Safety
///
/// `registers` must point to an initialised register array and `upvalues`
/// must point to `count` valid cell handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_upvalue(
    registers: *mut Value,
    dst: usize,
    upvalues: *const BindingCellRef,
    count: usize,
    index: usize,
) -> i32 {
    if registers.is_null() || upvalues.is_null() || index >= count {
        return HelperStatus::Deopt as i32;
    }
    let cell = unsafe { &*upvalues.add(index) };
    let borrowed = cell.borrow();
    if !borrowed.initialized {
        return HelperStatus::Deopt as i32;
    }
    let value = borrowed.value.clone();
    drop(borrowed);
    unsafe { slot_write(registers, dst, value) };
    HelperStatus::Ok as i32
}

/// Stores `registers[src]` into the `index`-th upvalue cell. Out-of-range,
/// uninitialized (TDZ) or immutable cells deopt (`-1`) so the interpreter
/// applies its strict/sloppy error rules.
///
/// # Safety
///
/// `registers` must point to an initialised register array and `upvalues`
/// must point to `count` valid cell handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_upvalue(
    registers: *const Value,
    src: usize,
    upvalues: *const BindingCellRef,
    count: usize,
    index: usize,
) -> i32 {
    if registers.is_null() || upvalues.is_null() || index >= count {
        return HelperStatus::Deopt as i32;
    }
    let cell = unsafe { &*upvalues.add(index) };
    {
        let borrowed = cell.borrow();
        if !borrowed.initialized || !borrowed.mutable {
            return HelperStatus::Deopt as i32;
        }
    }
    let value = unsafe { slot_clone(registers, src) };
    gc::note_cell_edge(cell, &value);
    cell.borrow_mut().value = value;
    HelperStatus::Ok as i32
}

/// Loads `cells[slot]` into `registers[dst]`. Missing cell, out-of-range slot
/// or TDZ deopts (`-1`).
///
/// # Safety
///
/// `registers` and `cells` must be valid for the given indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_cell_load(
    registers: *mut Value,
    cells: *const Option<BindingCellRef>,
    count: usize,
    dst: usize,
    slot: usize,
) -> i32 {
    if registers.is_null() || cells.is_null() || slot >= count {
        return HelperStatus::Deopt as i32;
    }
    let Some(cell) = (unsafe { &*cells.add(slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let borrowed = cell.borrow();
    if !borrowed.initialized {
        return HelperStatus::Deopt as i32;
    }
    let value = borrowed.value.clone();
    drop(borrowed);
    unsafe { slot_write(registers, dst, value) };
    HelperStatus::Ok as i32
}

/// Stores `registers[src]` into `cells[slot]` with the GC write barrier.
/// Missing cell, out-of-range slot, TDZ or immutable cell deopts (`-1`).
///
/// # Safety
///
/// `registers` and `cells` must be valid for the given indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_cell_store(
    registers: *const Value,
    cells: *const Option<BindingCellRef>,
    count: usize,
    slot: usize,
    src: usize,
) -> i32 {
    if registers.is_null() || cells.is_null() || slot >= count {
        return HelperStatus::Deopt as i32;
    }
    let Some(cell) = (unsafe { &*cells.add(slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    {
        let borrowed = cell.borrow();
        if !borrowed.initialized || !borrowed.mutable {
            return HelperStatus::Deopt as i32;
        }
    }
    let value = unsafe { slot_clone(registers, src) };
    gc::note_cell_edge(cell, &value);
    cell.borrow_mut().value = value;
    HelperStatus::Ok as i32
}

/// Initializes `cells[slot]` with `registers[src]` (`InitReg`). Missing cell,
/// out-of-range slot or an already initialized cell deopts (`-1`).
///
/// # Safety
///
/// `registers` and `cells` must be valid for the given indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_cell_init(
    registers: *const Value,
    cells: *const Option<BindingCellRef>,
    count: usize,
    slot: usize,
    src: usize,
) -> i32 {
    if registers.is_null() || cells.is_null() || slot >= count {
        return HelperStatus::Deopt as i32;
    }
    let Some(cell) = (unsafe { &*cells.add(slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    if cell.borrow().initialized {
        return HelperStatus::Deopt as i32;
    }
    let value = unsafe { slot_clone(registers, src) };
    gc::note_cell_edge(cell, &value);
    let mut borrowed = cell.borrow_mut();
    borrowed.initialized = true;
    borrowed.value = value;
    HelperStatus::Ok as i32
}

/// Reads `cells[slot]` into `*out` when the cell holds a `Value::Number`.
/// Missing cell, out-of-range slot, TDZ or a non-number deopts (`-1`).
///
/// # Safety
///
/// `cells` must point to `count` entries and `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_cell_to_number(
    cells: *const Option<BindingCellRef>,
    count: usize,
    slot: usize,
    out: *mut f64,
) -> i32 {
    if cells.is_null() || out.is_null() || slot >= count {
        return HelperStatus::Deopt as i32;
    }
    let Some(cell) = (unsafe { &*cells.add(slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let borrowed = cell.borrow();
    if !borrowed.initialized {
        return HelperStatus::Deopt as i32;
    }
    match &borrowed.value {
        Value::Number(number) => {
            unsafe { *out = *number };
            HelperStatus::Ok as i32
        }
        _ => HelperStatus::Deopt as i32,
    }
}

/// Reads `registers[slot]` into `*out` when the slot holds a `Value::Number`.
/// Any other value deopts (`-1`).
///
/// # Safety
///
/// `registers` must point to an initialised register array and `out` must be
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_slot_to_number(
    registers: *const Value,
    slot: usize,
    out: *mut f64,
) -> i32 {
    if registers.is_null() || out.is_null() {
        return HelperStatus::Deopt as i32;
    }
    match unsafe { &*registers.add(slot) } {
        Value::Number(number) => {
            unsafe { *out = *number };
            HelperStatus::Ok as i32
        }
        _ => HelperStatus::Deopt as i32,
    }
}

/// Re-enters a lexical scope: each listed slot gets a fresh uninitialized
/// cell (when the slot is a captured cell) or `Value::Undefined` otherwise;
/// the owning frame's local-initialized flag is cleared through the VM.
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer, `registers`, `cells` and `slots` must
/// be valid for the given counts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_reset_lexical(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    cells: *mut Option<BindingCellRef>,
    cell_count: usize,
    slots: *const u32,
    n: usize,
) -> i32 {
    if vm.is_null() {
        return HelperStatus::Deopt as i32;
    }
    if n == 0 {
        return HelperStatus::Ok as i32;
    }
    if slots.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let targets = unsafe { std::slice::from_raw_parts(slots, n) };
    // Validate up front: a slot without a cell needs a writable register slot.
    if registers.is_null() {
        for &slot in targets {
            let slot = slot as usize;
            let has_cell =
                !cells.is_null() && slot < cell_count && unsafe { (&*cells.add(slot)).is_some() };
            if !has_cell {
                return HelperStatus::Deopt as i32;
            }
        }
    }
    for &slot in targets {
        let slot = slot as usize;
        let existing = if !cells.is_null() && slot < cell_count {
            unsafe { (&*cells.add(slot)).clone() }
        } else {
            None
        };
        if let Some(old) = existing {
            let mutable = old.borrow().mutable;
            let fresh: BindingCellRef = Rc::new(RefCell::new(BindingCell {
                value: Value::Undefined,
                initialized: false,
                mutable,
                lenient_immutable: false,
            }));
            gc::register_cell(&fresh);
            unsafe { *cells.add(slot) = Some(fresh) };
        } else {
            unsafe { *registers.add(slot) = Value::Undefined };
        }
        let _ = vm.jit_set_local_initialized(slot, false);
    }
    HelperStatus::Ok as i32
}

/// Initializes a non-cell lexical local: copies `registers[src]` into
/// `registers[slot]` and marks the frame local initialized. Returns `-1`
/// when the slot is not a frame local or `vm`/`registers` are null.
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer and `registers` must point to the
/// owning frame's register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_local_init(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    slot: usize,
    src: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let value = unsafe { (*registers.add(src)).clone() };
    unsafe { *registers.add(slot) = value };
    let vm = unsafe { &mut *(vm as *mut Vm) };
    if vm.jit_set_local_initialized(slot, true) != 0 {
        HelperStatus::Deopt as i32
    } else {
        HelperStatus::Ok as i32
    }
}

/// Marks a non-cell lexical local initialized. Returns `-1` when the slot is
/// not a frame local or `vm` is null.
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_local_initialized(
    vm: *mut std::ffi::c_void,
    slot: usize,
) -> i32 {
    if vm.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let vm = unsafe { &mut *(vm as *mut Vm) };
    if vm.jit_set_local_initialized(slot, true) != 0 {
        HelperStatus::Deopt as i32
    } else {
        HelperStatus::Ok as i32
    }
}

/// Writes the `typeof` token string for static tag `tag` (0 undefined,
/// 1 object, 2 boolean, 3 number) into `out` with an ownership assignment.
///
/// # Safety
///
/// `out` must point to owned or uninitialised storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_box_typeof(out: *mut Value, tag: i32) {
    if out.is_null() {
        return;
    }
    let token = match tag {
        0 => "undefined",
        1 => "object",
        2 => "boolean",
        3 => "number",
        _ => return,
    };
    unsafe { std::ptr::write(out, Value::String(JsString::from_str(token))) };
}

/// Reads `registers[slot]` as an `f64` placeholder for the static kind
/// `kind` (0 undefined → NaN, 1 null → 0.0, 2 number, 3 boolean → 0/1).
/// A kind/value mismatch fails closed (`-1`).
///
/// # Safety
///
/// `registers` must point to initialised `Value`s and `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_slot_to_f64(
    registers: *const Value,
    slot: usize,
    kind: i32,
    out: *mut f64,
) -> i32 {
    if registers.is_null() || out.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let value = match kind {
        0 => match unsafe { &*registers.add(slot) } {
            Value::Undefined => f64::NAN,
            _ => return HelperStatus::Deopt as i32,
        },
        1 => match unsafe { &*registers.add(slot) } {
            Value::Null => 0.0,
            _ => return HelperStatus::Deopt as i32,
        },
        2 => match unsafe { &*registers.add(slot) } {
            Value::Number(number) => *number,
            _ => return HelperStatus::Deopt as i32,
        },
        3 => match unsafe { &*registers.add(slot) } {
            Value::Boolean(flag) => {
                if *flag {
                    1.0
                } else {
                    0.0
                }
            }
            _ => return HelperStatus::Deopt as i32,
        },
        _ => return HelperStatus::Deopt as i32,
    };
    unsafe { *out = value };
    HelperStatus::Ok as i32
}

/// Fast `[[Get]]` walk for an ordinary receiver: own data property and
/// prototype-chain data properties on ordinary objects (arrays/shapes via
/// `JsObject::get`); any accessor, collection, proxy, primitive or function
/// prototype along the chain returns `None` (deopt).
///
/// `Ok(Value::Undefined)` is a miss reaching the end of the chain from an
/// object receiver; a function receiver miss deopts (`None`).
fn fast_get_property(start: &Value, key: &PropertyKey) -> Option<Value> {
    const MAX_PROTOTYPE_DEPTH: usize = 100;
    let start_is_object = matches!(start, Value::Object(_));
    let mut current = start.clone();
    let mut depth = 0usize;
    loop {
        let next: Option<PrototypeValue> = match &current {
            Value::Object(object) => {
                let borrowed = object.borrow();
                if borrowed.collection.is_some() || borrowed.accessors.contains_key(key) {
                    return None;
                }
                if let Some(value) = borrowed.get(key) {
                    return Some(value);
                }
                borrowed.prototype.clone()
            }
            Value::Function(function) => {
                if function.accessors.borrow().contains_key(key) {
                    return None;
                }
                if let Some(value) = function.properties.borrow().get(key).cloned() {
                    return Some(value);
                }
                function.proto.borrow().clone()
            }
            _ => return None,
        };
        match next {
            None => {
                return if start_is_object {
                    Some(Value::Undefined)
                } else {
                    None
                };
            }
            Some(PrototypeValue::Object(object)) => current = Value::Object(object),
            Some(PrototypeValue::Function(_)) => return None,
        }
        depth += 1;
        if depth > MAX_PROTOTYPE_DEPTH {
            return None;
        }
    }
}

/// Checks the prototype chain of `object` for a `key` write: an accessor or a
/// non-writable data property on the chain blocks the fast path.
fn prototype_chain_allows_write(object: &ObjectRef, key: &PropertyKey) -> bool {
    const MAX_PROTOTYPE_DEPTH: usize = 100;
    let mut next = object.borrow().prototype.clone();
    let mut depth = 0usize;
    while let Some(prototype) = next {
        match prototype {
            PrototypeValue::Object(proto) => {
                let borrowed = proto.borrow();
                if borrowed.collection.is_some() || borrowed.accessors.contains_key(key) {
                    return false;
                }
                if borrowed.has(key) {
                    return !borrowed
                        .attributes
                        .get(key)
                        .is_some_and(|attributes| !attributes.writable);
                }
                next = borrowed.prototype.clone();
            }
            PrototypeValue::Function(_) => return false,
        }
        depth += 1;
        if depth > MAX_PROTOTYPE_DEPTH {
            return false;
        }
    }
    true
}

/// Reads a constant string at `constants[name_idx]`.
unsafe fn constant_name(constants: *const Value, name_idx: usize) -> Option<JsString> {
    match unsafe { &*constants.add(name_idx) } {
        Value::String(name) => Some(name.clone()),
        _ => None,
    }
}

/// Resolves a global binding into `registers[dst]` (`GetGlobal`). A missing
/// binding returns `-1` so the interpreter raises the ReferenceError.
///
/// # Safety
///
/// `vm` must be null or a valid `Vm` pointer; pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_global(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    constants: *const Value,
    name_idx: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let vm = unsafe { &mut *(vm as *mut Vm) };
    match vm.jit_lookup_global(&name) {
        Some(value) => {
            unsafe { slot_write(registers, dst, value) };
            HelperStatus::Ok as i32
        }
        None => HelperStatus::Deopt as i32,
    }
}

/// Resolves a global binding into `registers[dst]`, yielding `undefined` on a
/// miss (`GetGlobalOrUndefined`).
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_global_or_undefined(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    constants: *const Value,
    name_idx: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let value = vm.jit_lookup_global_or_undefined(&name);
    unsafe { slot_write(registers, dst, value) };
    HelperStatus::Ok as i32
}

/// Resolves the `typeof` token of a global binding into `registers[dst]`
/// (`TypeOfGlobal`).
///
/// # Safety
///
/// Same as [`jit_helper_get_global`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_typeof_global(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    constants: *const Value,
    name_idx: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let value = vm.jit_typeof_global(&name);
    unsafe { slot_write(registers, dst, value) };
    HelperStatus::Ok as i32
}

/// Creates the closure for `function_index` of the current frame's program
/// (`MakeFunction`).
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer and `registers` a valid register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_make_function(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    function_index: u32,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let mut out = Value::Undefined;
    let status = vm.jit_make_function(function_index, &mut out);
    if status == 0 {
        unsafe { slot_write(registers, dst, out) };
    }
    status
}

/// Creates a fresh ordinary object with the realm's `Object.prototype`
/// (`NewObject`), mirroring the interpreter arm (including the GC trigger).
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer and `registers` a valid register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_new_object(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let vm = unsafe { &mut *(vm as *mut Vm) };
    vm.maybe_collect_garbage();
    let prototype = vm.realm_object_prototype();
    let object = JsObject::new_with_prototype(Some(prototype));
    gc::register_object(&object);
    unsafe { slot_write(registers, dst, Value::Object(object)) };
    HelperStatus::Ok as i32
}

/// Creates a fresh array of `length` holes with the realm's
/// `Array.prototype` (`NewArray`), mirroring the interpreter arm. A length
/// beyond capacity returns `-1` (the interpreter raises the RangeError).
///
/// # Safety
///
/// Same as [`jit_helper_new_object`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_new_array(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    length: u32,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let vm = unsafe { &mut *(vm as *mut Vm) };
    vm.maybe_collect_garbage();
    let object = match JsObject::try_new_array(length) {
        Ok(object) => object,
        Err(_) => return HelperStatus::Deopt as i32,
    };
    let prototype = vm.realm_array_prototype();
    JsObject::assign_prototype(&object, Some(PrototypeValue::Object(prototype)));
    gc::register_object(&object);
    unsafe { slot_write(registers, dst, Value::Object(object)) };
    HelperStatus::Ok as i32
}

/// Fast named-property read (`GetProp`): own/prototype-chain data properties
/// on ordinary objects and arrays. Accessors, proxies, collections, primitive
/// and nullish receivers deopt (`-1`).
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer and pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_prop(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    object_slot: usize,
    constants: *const Value,
    name_idx: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let obj_val = unsafe { slot_clone(registers as *const Value, object_slot) };
    match fast_get_property(&obj_val, &key) {
        Some(value) => {
            unsafe { slot_write(registers, dst, value) };
            HelperStatus::Ok as i32
        }
        None => HelperStatus::Deopt as i32,
    }
}

/// Fast named-property write (`SetProp`): own writable data property on an
/// extensible ordinary object with no accessor or read-only data property on
/// the prototype chain. Anything else deopts (`-1`) before any side effect.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_prop(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    object_slot: usize,
    constants: *const Value,
    name_idx: usize,
    src_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let obj_val = unsafe { slot_clone(registers, object_slot) };
    let object = match &obj_val {
        Value::Object(object) => object.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    {
        let borrowed = object.borrow();
        if borrowed.collection.is_some()
            || !matches!(borrowed.kind, ObjectKind::Ordinary)
            || !borrowed.extensible
            || borrowed.accessors.contains_key(&key)
            || borrowed
                .attributes
                .get(&key)
                .is_some_and(|attributes| !attributes.writable)
        {
            return HelperStatus::Deopt as i32;
        }
    }
    if !prototype_chain_allows_write(&object, &key) {
        return HelperStatus::Deopt as i32;
    }
    let value = unsafe { slot_clone(registers, src_slot) };
    gc::note_edge(&obj_val, &value);
    match object.borrow_mut().set(key, value) {
        Ok(()) => HelperStatus::Ok as i32,
        Err(_) => HelperStatus::Deopt as i32,
    }
}

/// Fast own data-property definition (`DefineProp`): a plain extensible
/// object with no accessor and no non-configurable/non-writable existing
/// property gets `{writable:true, enumerable:true, configurable:true}`.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_define_prop(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    object_slot: usize,
    constants: *const Value,
    name_idx: usize,
    src_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() || constants.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Some(name) = (unsafe { constant_name(constants, name_idx) }) else {
        return HelperStatus::Deopt as i32;
    };
    let key = PropertyKey::from_string(&name);
    let obj_val = unsafe { slot_clone(registers, object_slot) };
    let object = match &obj_val {
        Value::Object(object) => object.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    {
        let borrowed = object.borrow();
        if borrowed.collection.is_some()
            || !matches!(borrowed.kind, ObjectKind::Ordinary)
            || borrowed.accessors.contains_key(&key)
            || (!borrowed.extensible && !borrowed.has(&key))
            || borrowed
                .attributes
                .get(&key)
                .is_some_and(|attributes| !attributes.writable || !attributes.configurable)
        {
            return HelperStatus::Deopt as i32;
        }
    }
    let value = unsafe { slot_clone(registers, src_slot) };
    gc::note_edge(&obj_val, &value);
    let mut borrowed = object.borrow_mut();
    if borrowed.accessors.remove(&key).is_some() && !borrowed.shape.is_dictionary() {
        borrowed.invalidate_shape();
    }
    let existed = borrowed.has_table_key(&key);
    if !existed {
        borrowed.property_order.push(key.clone());
    }
    borrowed.set_data_entry(key.clone(), value);
    borrowed
        .attributes
        .insert(key, PropertyAttributes::ordinary());
    HelperStatus::Ok as i32
}

/// Fast element read (`GetElem`): array index (Number or canonical String
/// key) in bounds, array `length`, or the ordinary chain walk for other keys
/// and ordinary objects. Holes, out-of-bounds indices and accessors deopt.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_elem(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    object_slot: usize,
    key_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let key_value = unsafe { slot_clone(registers as *const Value, key_slot) };
    let key = match key_from_value(&key_value) {
        Some(key) => key,
        None => return HelperStatus::Deopt as i32,
    };
    let obj_val = unsafe { slot_clone(registers as *const Value, object_slot) };
    let object = match &obj_val {
        Value::Object(object) => object.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    match &key {
        PropertyKey::Index(index) => {
            let borrowed = object.borrow();
            if borrowed.collection.is_some() || borrowed.accessors.contains_key(&key) {
                return HelperStatus::Deopt as i32;
            }
            if let ObjectKind::Array(elements) = &borrowed.kind {
                let value = match elements.get(*index as usize) {
                    Some(Some(value)) => value.clone(),
                    _ => return HelperStatus::Deopt as i32,
                };
                drop(borrowed);
                unsafe { slot_write(registers, dst, value) };
                return HelperStatus::Ok as i32;
            }
        }
        PropertyKey::Name(name) if is_length(name) => {
            let borrowed = object.borrow();
            if borrowed.collection.is_some() || borrowed.accessors.contains_key(&key) {
                return HelperStatus::Deopt as i32;
            }
            if let ObjectKind::Array(elements) = &borrowed.kind {
                let length = elements.len() as f64;
                drop(borrowed);
                unsafe { slot_write(registers, dst, Value::Number(length)) };
                return HelperStatus::Ok as i32;
            }
        }
        _ => {}
    }
    match fast_get_property(&obj_val, &key) {
        Some(value) => {
            unsafe { slot_write(registers, dst, value) };
            HelperStatus::Ok as i32
        }
        None => HelperStatus::Deopt as i32,
    }
}

/// Fast element write (`SetElem`): array index growth within capacity on an
/// extensible array with no accessor or read-only element on the chain.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_elem(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    object_slot: usize,
    key_slot: usize,
    src_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let key_value = unsafe { slot_clone(registers, key_slot) };
    let index = match &key_value {
        Value::Number(number) => {
            if number.is_finite()
                && *number >= 0.0
                && number.fract() == 0.0
                && *number < 1_000_000.0
            {
                *number as u32
            } else {
                return HelperStatus::Deopt as i32;
            }
        }
        Value::String(text) => match PropertyKey::from_string(text) {
            PropertyKey::Index(index) if index < 1_000_000 => index,
            _ => return HelperStatus::Deopt as i32,
        },
        _ => return HelperStatus::Deopt as i32,
    };
    let key = PropertyKey::Index(index);
    let obj_val = unsafe { slot_clone(registers, object_slot) };
    let object = match &obj_val {
        Value::Object(object) => object.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    {
        let borrowed = object.borrow();
        if borrowed.collection.is_some()
            || borrowed.accessors.contains_key(&key)
            || borrowed
                .attributes
                .get(&key)
                .is_some_and(|attributes| !attributes.writable)
        {
            return HelperStatus::Deopt as i32;
        }
        let ObjectKind::Array(elements) = &borrowed.kind else {
            return HelperStatus::Deopt as i32;
        };
        if !borrowed.extensible && index as usize >= elements.len() {
            return HelperStatus::Deopt as i32;
        }
    }
    if !prototype_chain_allows_write(&object, &key) {
        return HelperStatus::Deopt as i32;
    }
    let value = unsafe { slot_clone(registers, src_slot) };
    gc::note_edge(&obj_val, &value);
    let mut borrowed = object.borrow_mut();
    if let ObjectKind::Array(elements) = &mut borrowed.kind {
        let index = index as usize;
        if elements.len() < index + 1 {
            elements.resize(index + 1, None);
        }
        elements[index] = Some(value);
    }
    HelperStatus::Ok as i32
}

/// `ToPropertyKey` fast path: integer Number `0..=u32::MAX` becomes its
/// canonical decimal String (`-0` -> `"0"`), String clones; anything else
/// deopts (`-1`).
///
/// # Safety
///
/// `registers` must point to an initialised register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_to_property_key(
    registers: *mut Value,
    dst: usize,
    src_slot: usize,
) -> i32 {
    if registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let result = match unsafe { &*registers.add(src_slot) } {
        Value::Number(number) => {
            if !number.is_finite()
                || *number < 0.0
                || number.fract() != 0.0
                || *number > 4_294_967_295.0
            {
                return HelperStatus::Deopt as i32;
            }
            Value::String(JsString::from_str(&(*number as u64).to_string()))
        }
        Value::String(text) => Value::String(text.clone()),
        _ => return HelperStatus::Deopt as i32,
    };
    unsafe { slot_write(registers, dst, result) };
    HelperStatus::Ok as i32
}

/// Thin array element read (`GetElem` specialization, stage C design D5): a
/// Number key on an `ObjectKind::Array` receiver reads `elements[index]`
/// directly (no `PropertyKey` construction, no hash lookup). Holes,
/// out-of-bounds, accessors, collections and non-array receivers fall back to
/// the full `jit_helper_get_elem` semantics via the ordinary path.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_get_elem_array(
    registers: *mut Value,
    dst: usize,
    object_slot: usize,
    key_slot: usize,
) -> i32 {
    if registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let Value::Number(number) = (unsafe { &*registers.add(key_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    if !number.is_finite() || *number < 0.0 || number.fract() != 0.0 || *number >= 1_000_000.0 {
        return HelperStatus::Deopt as i32;
    }
    let index = *number as usize;
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let borrowed = object.borrow();
    if borrowed.collection.is_some() || !borrowed.accessors.is_empty() {
        return HelperStatus::Deopt as i32;
    }
    let ObjectKind::Array(elements) = &borrowed.kind else {
        return HelperStatus::Deopt as i32;
    };
    let value = match elements.get(index) {
        Some(Some(value)) => value.clone(),
        _ => return HelperStatus::Deopt as i32,
    };
    drop(borrowed);
    unsafe { slot_write(registers, dst, value) };
    HelperStatus::Ok as i32
}

/// Thin array element write (`SetElem` specialization, stage C design D5): a
/// Number key on an extensible `ObjectKind::Array` receiver writes
/// `elements[index]` directly (growth resizes the element vec). Holes beyond
/// `length` semantics, accessors, read-only attributes, collections and
/// non-array receivers fall back to the full path.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_set_elem_array(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    object_slot: usize,
    key_slot: usize,
    src_slot: usize,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let _ = vm;
    let Value::Number(number) = (unsafe { &*registers.add(key_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    if !number.is_finite() || *number < 0.0 || number.fract() != 0.0 || *number >= 1_000_000.0 {
        return HelperStatus::Deopt as i32;
    }
    let index = *number as usize;
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let mut borrowed = object.borrow_mut();
    if borrowed.collection.is_some() || !borrowed.extensible {
        return HelperStatus::Deopt as i32;
    }
    let ObjectKind::Array(elements) = &mut borrowed.kind else {
        return HelperStatus::Deopt as i32;
    };
    if elements.len() < index + 1 {
        elements.resize(index + 1, None);
    }
    // Write barrier: the array now owns `value`; clone before mutating the
    // element slot so the `RefMut` is not re-borrowed while `value` lives.
    let obj_val = unsafe { slot_clone(registers, object_slot) };
    let value = unsafe { slot_clone(registers, src_slot) };
    gc::note_edge(&obj_val, &value);
    elements[index] = Some(value);
    HelperStatus::Ok as i32
}

/// IC fast read specialised to Number-valued slots (`GetProp` stage-C D3
/// CLIF-inline seam): on IC hit with a `Number` slot value the f64 is returned
/// directly, so the caller keeps the value in an SSA register without a slot
/// round-trip. Status `0` with `out = bits(value)`; `-1` miss/deopt (the
/// caller falls back to the full `get_prop_ic`).
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_ic_read_number(
    registers: *mut Value,
    object_slot: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
) -> (i32, f64) {
    if registers.is_null() || ic.is_null() {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let cached = unsafe { (*ic).get() };
    if cached.shape_id == 0 {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    if cached.epoch != crate::shape::epoch() {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    let borrowed = object.borrow();
    if borrowed.collection.is_some()
        || !borrowed.accessors.is_empty()
        || cached.shape_id != borrowed.shape.id
    {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    match borrowed.slots.get(cached.offset as usize) {
        Some(Value::Number(number)) => (HelperStatus::Ok as i32, *number),
        _ => (HelperStatus::Deopt as i32, f64::NAN),
    }
}

/// IC fast write specialised to `Number` overwrites (`SetProp` stage-C D3
/// seam): on IC hit where both the old slot value and the new value are
/// `Number`s, the f64 payload is stored in place (no `Rc` traffic, no
/// property-map write). Any other case returns `-1` before any side effect
/// and the caller falls back to the full `set_prop_ic`.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_ic_write_number(
    registers: *const Value,
    object_slot: usize,
    ic: *const std::cell::Cell<crate::jit::compiler::IcEntry>,
    value: f64,
) -> i32 {
    if registers.is_null() || ic.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let cached = unsafe { (*ic).get() };
    if cached.shape_id == 0 || cached.epoch != crate::shape::epoch() {
        return HelperStatus::Deopt as i32;
    }
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let mut borrowed = object.borrow_mut();
    if borrowed.collection.is_some()
        || !borrowed.accessors.is_empty()
        || cached.shape_id != borrowed.shape.id
    {
        return HelperStatus::Deopt as i32;
    }
    let Some(slot) = borrowed.slots.get_mut(cached.offset as usize) else {
        return HelperStatus::Deopt as i32;
    };
    // An in-place f64 store is only sound over an existing `Number` slot: the
    // previous value owns no `Rc`, so overwriting the payload drops nothing.
    match slot {
        Value::Number(old) => {
            *old = value;
            HelperStatus::Ok as i32
        }
        _ => HelperStatus::Deopt as i32,
    }
}

/// Array element fast read specialised to `Number` elements (`GetElem` D5
/// seam): direct `Vec<Option<Value>>` index with no `PropertyKey`, no slot
/// materialisation of the key and no fallback call. Status `0` + f64 on a
/// dense in-bounds `Number` element; `-1` otherwise (caller falls back to
/// `get_elem_array` / `get_elem`).
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_array_read_number(
    registers: *mut Value,
    object_slot: usize,
    index: f64,
) -> (i32, f64) {
    if registers.is_null() || !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let index = index as usize;
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    let borrowed = object.borrow();
    if borrowed.collection.is_some() || !borrowed.accessors.is_empty() {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let ObjectKind::Array(elements) = &borrowed.kind else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    match elements.get(index) {
        Some(Some(Value::Number(number))) => (HelperStatus::Ok as i32, *number),
        _ => (HelperStatus::Deopt as i32, f64::NAN),
    }
}

/// Array `length` fast read: status `0` + element count as f64 for an
/// `ObjectKind::Array` receiver with no `length` accessor; `-1` otherwise.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_array_length(
    registers: *mut Value,
    object_slot: usize,
) -> (i32, f64) {
    if registers.is_null() {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    let borrowed = object.borrow();
    // An empty accessor table proves there is no own `length` accessor; the
    // per-iteration path must not construct a `PropertyKey` (that would
    // allocate a `JsString` on every loop bound check).
    if borrowed.collection.is_some() || !borrowed.accessors.is_empty() {
        return (HelperStatus::Deopt as i32, f64::NAN);
    }
    let ObjectKind::Array(elements) = &borrowed.kind else {
        return (HelperStatus::Deopt as i32, f64::NAN);
    };
    (HelperStatus::Ok as i32, elements.len() as f64)
}

/// Array element fast write specialised to `Number` stores (`SetElem` D5
/// seam): direct element-slot write with no `PropertyKey` construction and no
/// source slot materialisation. Growth resizes within the dense-array cap.
/// Any non-array, non-extensible, accessor-bearing receiver deopts before any
/// side effect.
///
/// # Safety
///
/// Same as [`jit_helper_get_prop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_array_write_number(
    vm: *mut std::ffi::c_void,
    registers: *const Value,
    object_slot: usize,
    index: f64,
    value: f64,
) -> i32 {
    if vm.is_null()
        || registers.is_null()
        || !index.is_finite()
        || index < 0.0
        || index.fract() != 0.0
        || index >= 1_000_000.0
    {
        return HelperStatus::Deopt as i32;
    }
    let _ = vm;
    let index = index as usize;
    let Value::Object(object) = (unsafe { &*registers.add(object_slot) }) else {
        return HelperStatus::Deopt as i32;
    };
    let mut borrowed = object.borrow_mut();
    if borrowed.collection.is_some() || !borrowed.extensible {
        return HelperStatus::Deopt as i32;
    }
    let ObjectKind::Array(elements) = &mut borrowed.kind else {
        return HelperStatus::Deopt as i32;
    };
    if elements.len() < index + 1 {
        elements.resize(index + 1, None);
    }
    // `Number` stores carry no `Rc` edge, so no write barrier is required.
    elements[index] = Some(Value::Number(value));
    HelperStatus::Ok as i32
}

/// `+` fast path: String+String rope concat, Number+Number f64 add; anything
/// else deopts (`-1`).
///
/// # Safety
///
/// `registers` must point to an initialised register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_add(
    registers: *mut Value,
    dst: usize,
    lhs_slot: usize,
    rhs_slot: usize,
) -> i32 {
    if registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let left = unsafe { &*registers.add(lhs_slot) };
    let right = unsafe { &*registers.add(rhs_slot) };
    if let (Value::String(_), Value::String(_)) = (left, right) {
        // @trace REQ-BAOJS-042 owned-take tail append (stage C design D7):
        // `s = s + lit` takes the uniquely-owned string out of the
        // destination slot, appends the literal's UTF-16 units in place
        // (spare capacity reused; no fresh node), and writes it back. All
        // other aliasing shapes fall back to the rope concat.
        if dst == lhs_slot && lhs_slot != rhs_slot {
            let owned =
                unsafe { std::mem::replace(&mut *registers.add(lhs_slot), Value::Undefined) };
            let Value::String(a) = owned else {
                unreachable!("String arm guarantees a String slot value");
            };
            let Value::String(b) = (unsafe { &*registers.add(rhs_slot) }) else {
                unreachable!("String arm guarantees a String slot value");
            };
            let appended = a.append_owned(b);
            unsafe { slot_write(registers, dst, Value::String(appended)) };
            return HelperStatus::Ok as i32;
        }
    }
    let result = match (left, right) {
        (Value::String(a), Value::String(b)) => Value::String(a.concat(b)),
        (Value::Number(a), Value::Number(b)) => Value::Number(a + b),
        _ => return HelperStatus::Deopt as i32,
    };
    unsafe { slot_write(registers, dst, result) };
    HelperStatus::Ok as i32
}

/// Fused `+` with slot take (stage C2 G2, `s = s + lit` shape): the compiler
/// proves that register `take_slot` holds the same value as the `lhs`
/// register (a `LoadReg` clone) and that `take_slot` is overwritten by the
/// immediately following `StoreReg`. The helper takes the owned value out of
/// `take_slot`, drops the duplicate clone at `lhs_slot` (bringing the Rc
/// strong count down so a unique-owner Flat buffer appends in place),
/// computes plain `+` semantics, and writes the result to `dst`. Any operand
/// combination outside {(String,String),(Number,Number)} restores the exact
/// pre-call register state and deopts (`-1`) so the interpreter re-executes
/// with plain semantics.
///
/// # Safety
/// Same as [`jit_helper_add`]; all indices must be in-bounds register slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_add_take(
    registers: *mut Value,
    dst: usize,
    lhs_slot: usize,
    rhs_slot: usize,
    take_slot: usize,
) -> i32 {
    // Defensive guard: the compiler never emits an aliasing shape; fail closed
    // if one appears.
    if registers.is_null() || take_slot == dst || take_slot == lhs_slot || take_slot == rhs_slot {
        return HelperStatus::Deopt as i32;
    }
    // SAFETY: all indices address in-bounds register slots per the ABI
    // contract (`registers` points to the caller's register array).
    unsafe {
        // Take the owned value out of `take_slot` (external root while local).
        let taken = std::mem::replace(&mut *registers.add(take_slot), Value::Undefined);
        // Drop the duplicate `LoadReg` clone at `lhs_slot` so the Rc strong
        // count falls to one before `append_owned` inspects it.
        let lhs_dup = std::mem::replace(&mut *registers.add(lhs_slot), Value::Undefined);
        drop(lhs_dup);
        // Classify the pair without consuming `taken` first; on a mismatch the
        // pre-call state is restored (exact) and the helper deopts.
        let pair = match (&taken, unsafe { &*registers.add(rhs_slot) }) {
            (Value::String(_), Value::String(_)) => 0u8,
            (Value::Number(_), Value::Number(_)) => 1u8,
            _ => u8::MAX,
        };
        let result = match (pair, taken) {
            (0, Value::String(a)) => {
                if let Value::String(b) = (unsafe { &*registers.add(rhs_slot) }) {
                    Value::String(a.append_owned(b))
                } else {
                    // Discriminant cannot change in single-threaded execution;
                    // fail closed by restoring the pre-call state.
                    slot_write(registers, lhs_slot, Value::String(a.clone()));
                    slot_write(registers, take_slot, Value::String(a));
                    return HelperStatus::Deopt as i32;
                }
            }
            (1, Value::Number(a)) => {
                if let Value::Number(b) = (unsafe { &*registers.add(rhs_slot) }) {
                    Value::Number(a + b)
                } else {
                    slot_write(registers, lhs_slot, Value::Number(a));
                    slot_write(registers, take_slot, Value::Number(a));
                    return HelperStatus::Deopt as i32;
                }
            }
            (_, other) => {
                // Non-consumed `taken` is moved here on the mismatch path;
                // restore the pre-call state and deopt.
                slot_write(registers, lhs_slot, other.clone());
                slot_write(registers, take_slot, other);
                return HelperStatus::Deopt as i32;
            }
        };
        slot_write(registers, dst, result);
    }
    HelperStatus::Ok as i32
}

/// Computes a binary operator over two slot values without side effects.
/// Returns `None` when the operand pair is outside the fast path.
fn binary_fast_result(op: BinaryOp, left: &Value, right: &Value) -> Option<Value> {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (*a, *b);
            Some(match op {
                BinaryOp::Add => Value::Number(a + b),
                BinaryOp::Sub => Value::Number(a - b),
                BinaryOp::Mul => Value::Number(a * b),
                BinaryOp::Div => Value::Number(a / b),
                BinaryOp::Rem => Value::Number(a % b),
                BinaryOp::Pow => Value::Number(power_number(a, b)),
                BinaryOp::BitAnd => {
                    Value::Number(f64::from(number::to_int32(a) & number::to_int32(b)))
                }
                BinaryOp::BitOr => {
                    Value::Number(f64::from(number::to_int32(a) | number::to_int32(b)))
                }
                BinaryOp::BitXor => {
                    Value::Number(f64::from(number::to_int32(a) ^ number::to_int32(b)))
                }
                BinaryOp::Shl => {
                    let value = number::to_int32(a);
                    let shift = number::to_uint32(b) & 31;
                    Value::Number(f64::from(value.wrapping_shl(shift)))
                }
                BinaryOp::Shr => {
                    let value = number::to_int32(a);
                    let shift = number::to_uint32(b) & 31;
                    Value::Number(f64::from(value.wrapping_shr(shift)))
                }
                BinaryOp::UShr => {
                    let value = number::to_uint32(a);
                    let shift = number::to_uint32(b) & 31;
                    Value::Number(f64::from(value >> shift))
                }
                BinaryOp::StrictEq | BinaryOp::Equal => Value::Boolean(a == b),
                BinaryOp::StrictNe | BinaryOp::NotEqual => Value::Boolean(a != b),
                BinaryOp::Less => Value::Boolean(a < b),
                BinaryOp::LessEq => Value::Boolean(a <= b),
                BinaryOp::Greater => Value::Boolean(a > b),
                BinaryOp::GreaterEq => Value::Boolean(a >= b),
            })
        }
        (Value::String(a), Value::String(b)) => Some(match op {
            BinaryOp::Add => Value::String(a.concat(b)),
            BinaryOp::StrictEq => Value::Boolean(a == b),
            BinaryOp::StrictNe => Value::Boolean(a != b),
            BinaryOp::Less => Value::Boolean(a.as_utf16() < b.as_utf16()),
            BinaryOp::LessEq => Value::Boolean(a.as_utf16() <= b.as_utf16()),
            BinaryOp::Greater => Value::Boolean(a.as_utf16() > b.as_utf16()),
            BinaryOp::GreaterEq => Value::Boolean(a.as_utf16() >= b.as_utf16()),
            _ => return None,
        }),
        (Value::Number(_), Value::String(_)) | (Value::String(_), Value::Number(_)) => match op {
            BinaryOp::StrictEq => Some(Value::Boolean(false)),
            BinaryOp::StrictNe => Some(Value::Boolean(true)),
            _ => None,
        },
        _ => None,
    }
}

/// Binary operator fast path over two slot operands: Number/Number for all
/// operators and String/String for `+` and comparisons. Anything requiring
/// user code deopts (`-1`) before any side effect.
///
/// # Safety
///
/// `registers` must point to an initialised register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_binary(
    registers: *mut Value,
    dst: usize,
    op: i32,
    lhs_slot: usize,
    rhs_slot: usize,
) -> i32 {
    if registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let op = match u8::try_from(op)
        .ok()
        .and_then(|tag| BinaryOp::try_from(tag).ok())
    {
        Some(op) => op,
        None => return HelperStatus::Deopt as i32,
    };
    let result = {
        let left = unsafe { &*registers.add(lhs_slot) };
        let right = unsafe { &*registers.add(rhs_slot) };
        binary_fast_result(op, left, right)
    };
    match result {
        Some(value) => {
            unsafe { slot_write(registers, dst, value) };
            HelperStatus::Ok as i32
        }
        None => HelperStatus::Deopt as i32,
    }
}

/// Unary operator fast path for Number/Boolean/Undefined/Null (all operators)
/// and String (`!`, `typeof`, `void`); anything else deopts (`-1`).
///
/// # Safety
///
/// `registers` must point to an initialised register array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_unary(
    registers: *mut Value,
    dst: usize,
    op: i32,
    src_slot: usize,
) -> i32 {
    if registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let op = match u8::try_from(op)
        .ok()
        .and_then(|tag| UnaryOp::try_from(tag).ok())
    {
        Some(op) => op,
        None => return HelperStatus::Deopt as i32,
    };
    let result = {
        let value = unsafe { &*registers.add(src_slot) };
        match value {
            Value::Number(number) => match op {
                UnaryOp::Plus => Value::Number(*number),
                UnaryOp::Minus => Value::Number(-*number),
                UnaryOp::Not => Value::Boolean(!value.to_boolean()),
                UnaryOp::BitNot => Value::Number(f64::from(!number::to_int32(*number))),
                UnaryOp::TypeOf => Value::String(JsString::from_str("number")),
                UnaryOp::Void => Value::Undefined,
            },
            Value::Boolean(flag) => match op {
                UnaryOp::Plus => Value::Number(if *flag { 1.0 } else { 0.0 }),
                UnaryOp::Minus => Value::Number(if *flag { -1.0 } else { -0.0 }),
                UnaryOp::Not => Value::Boolean(!*flag),
                UnaryOp::BitNot => {
                    let number = if *flag { 1.0 } else { 0.0 };
                    Value::Number(f64::from(!number::to_int32(number)))
                }
                UnaryOp::TypeOf => Value::String(JsString::from_str("boolean")),
                UnaryOp::Void => Value::Undefined,
            },
            Value::Undefined => match op {
                UnaryOp::Plus | UnaryOp::Minus => Value::Number(f64::NAN),
                UnaryOp::Not => Value::Boolean(true),
                UnaryOp::BitNot => Value::Number(f64::from(!number::to_int32(f64::NAN))),
                UnaryOp::TypeOf => Value::String(JsString::from_str("undefined")),
                UnaryOp::Void => Value::Undefined,
            },
            Value::Null => match op {
                UnaryOp::Plus => Value::Number(0.0),
                UnaryOp::Minus => Value::Number(-0.0),
                UnaryOp::Not => Value::Boolean(true),
                UnaryOp::BitNot => Value::Number(f64::from(!number::to_int32(0.0))),
                UnaryOp::TypeOf => Value::String(JsString::from_str("object")),
                UnaryOp::Void => Value::Undefined,
            },
            Value::String(text) => match op {
                UnaryOp::Not => Value::Boolean(text.is_empty()),
                UnaryOp::TypeOf => Value::String(JsString::from_str("string")),
                UnaryOp::Void => Value::Undefined,
                _ => return HelperStatus::Deopt as i32,
            },
            _ => return HelperStatus::Deopt as i32,
        }
    };
    unsafe { slot_write(registers, dst, result) };
    HelperStatus::Ok as i32
}

/// Reads `n_args` slot indices from `args_ptr` into owned argument values.
/// Native call fast path (`Call`): reads the callee and arguments from their
/// slots and delegates to `Vm::jit_fast_call` (`0` ok, `-1` deopt before any
/// side effect, `-2` pending exception stored).
///
/// # Safety
///
/// `vm` must be a valid `Vm` pointer and pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_call(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    function_slot: usize,
    n_args: usize,
    args_ptr: *const u32,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let callee = unsafe { slot_clone(registers as *const Value, function_slot) };
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let mut out = Value::Undefined;
    let status = unsafe {
        vm.jit_fast_call_slots(
            &callee,
            None,
            registers as *const Value,
            args_ptr,
            n_args,
            &mut out,
        )
    };
    if status == 0 {
        unsafe { slot_write(registers, dst, out) };
    }
    status
}

/// Native method call fast path (`CallMethod`): same as [`jit_helper_call`]
/// with `registers[this_slot]` as the receiver.
///
/// # Safety
///
/// Same as [`jit_helper_call`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_helper_call_method(
    vm: *mut std::ffi::c_void,
    registers: *mut Value,
    dst: usize,
    function_slot: usize,
    this_slot: usize,
    n_args: usize,
    args_ptr: *const u32,
) -> i32 {
    if vm.is_null() || registers.is_null() {
        return HelperStatus::Deopt as i32;
    }
    let callee = unsafe { slot_clone(registers as *const Value, function_slot) };
    let receiver = unsafe { slot_clone(registers as *const Value, this_slot) };
    let vm = unsafe { &mut *(vm as *mut Vm) };
    let mut out = Value::Undefined;
    let status = unsafe {
        vm.jit_fast_call_slots(
            &callee,
            Some(&receiver),
            registers as *const Value,
            args_ptr,
            n_args,
            &mut out,
        )
    };
    if status == 0 {
        unsafe { slot_write(registers, dst, out) };
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::string::JsString;

    #[test]
    fn helper_status_discriminant_is_stable() {
        assert_eq!(HelperStatus::Ok as i32, 0);
        assert_eq!(HelperStatus::Deopt as i32, -1);
    }

    #[test]
    fn null_pointers_deopt_get_property() {
        let status = unsafe {
            jit_helper_get_property(
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
    }

    #[test]
    fn null_pointers_deopt_set_property() {
        let status = unsafe {
            jit_helper_set_property(
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
    }

    #[test]
    fn key_from_value_handles_strings_and_indices() {
        let index = Value::Number(42.0);
        assert!(matches!(
            key_from_value(&index),
            Some(PropertyKey::Index(42))
        ));

        let name = Value::String(JsString::from_str("foo"));
        assert!(matches!(key_from_value(&name), Some(PropertyKey::Name(_))));

        // NaN and negative/fractional numbers are not canonical indices.
        assert!(key_from_value(&Value::Number(f64::NAN)).is_none());
        assert!(key_from_value(&Value::Number(-1.0)).is_none());
        assert!(key_from_value(&Value::Number(1.5)).is_none());

        // Booleans have no PropertyKey representation at Tier-1.
        assert!(key_from_value(&Value::Boolean(true)).is_none());
    }

    #[test]
    fn check_entry_accepts_all_undefined() {
        let frame = vec![Value::Undefined; 4];
        assert_eq!(
            unsafe { jit_helper_check_entry(frame.as_ptr(), frame.len()) },
            HelperStatus::Ok as i32
        );
    }

    #[test]
    fn check_entry_rejects_non_undefined() {
        let frame = vec![Value::Undefined, Value::Number(1.0)];
        assert_eq!(
            unsafe { jit_helper_check_entry(frame.as_ptr(), frame.len()) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn check_entry_null_pointer_is_rejected() {
        assert_eq!(
            unsafe { jit_helper_check_entry(std::ptr::null(), 0) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn box_helpers_write_owned_values() {
        let mut slot = Value::Undefined;
        unsafe { jit_helper_box_number(&mut slot, 3.5) };
        assert!(matches!(slot, Value::Number(n) if n == 3.5));
        unsafe { jit_helper_box_null(&mut slot) };
        assert!(matches!(slot, Value::Null));
        unsafe { jit_helper_box_undefined(&mut slot) };
        assert!(matches!(slot, Value::Undefined));
    }

    #[test]
    fn box_boolean_writes_boolean_values() {
        let mut slot = Value::Undefined;
        unsafe { jit_helper_box_boolean(&mut slot, 0) };
        assert!(matches!(slot, Value::Boolean(false)));
        unsafe { jit_helper_box_boolean(&mut slot, 1) };
        assert!(matches!(slot, Value::Boolean(true)));
        unsafe { jit_helper_box_boolean(&mut slot, 2) };
        assert!(matches!(slot, Value::Boolean(true)));
    }

    #[test]
    fn to_int32_and_to_uint32_match_number_module() {
        let samples = [
            1e10,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            2.5,
            -2.5,
            0.0,
            -0.0,
            4_294_967_296.0,
        ];
        for sample in samples {
            assert_eq!(
                unsafe { jit_helper_to_int32(sample) },
                crate::number::to_int32(sample),
                "to_int32 mismatch for {sample}"
            );
            assert_eq!(
                unsafe { jit_helper_to_uint32(sample) },
                crate::number::to_uint32(sample),
                "to_uint32 mismatch for {sample}"
            );
        }
        assert_eq!(unsafe { jit_helper_to_int32(1e10) }, 1_410_065_408);
        assert_eq!(unsafe { jit_helper_to_int32(-1.0) }, -1);
        assert_eq!(unsafe { jit_helper_to_uint32(-1.0) }, u32::MAX);
    }

    #[test]
    fn rem_matches_js_fmod_semantics() {
        assert_eq!(unsafe { jit_helper_rem(5.0, 2.0) }, 1.0);
        assert_eq!(unsafe { jit_helper_rem(-5.0, 2.0) }, -1.0);
        assert!(unsafe { jit_helper_rem(1.0, 0.0) }.is_nan());
    }

    #[test]
    fn bit_operators_match_number_binary() {
        assert_eq!(unsafe { jit_helper_bit_and(5.0, 3.0) }, 1.0);
        assert_eq!(unsafe { jit_helper_bit_or(5.0, 3.0) }, 7.0);
        assert_eq!(unsafe { jit_helper_bit_xor(5.0, 3.0) }, 6.0);
        assert_eq!(unsafe { jit_helper_shl(1.0, 31.0) }, -2_147_483_648.0);
        assert_eq!(unsafe { jit_helper_shr(-8.0, 1.0) }, -4.0);
        assert_eq!(unsafe { jit_helper_ushr(-1.0, 0.0) }, 4_294_967_295.0);
        assert_eq!(unsafe { jit_helper_ushr(1.0, 32.0) }, 1.0);
    }

    #[test]
    fn pow_matches_vm_power() {
        assert!(unsafe { jit_helper_pow(-1.0, f64::INFINITY) }.is_nan());
        assert_eq!(unsafe { jit_helper_pow(2.0, 0.0) }, 1.0);
        assert_eq!(unsafe { jit_helper_pow(f64::NAN, 0.0) }, 1.0);
        assert_eq!(unsafe { jit_helper_pow(2.0, 10.0) }, 1024.0);
    }

    #[test]
    fn set_register_writes_by_kind() {
        let mut frame = vec![Value::Number(9.0); 4];

        unsafe { jit_helper_set_register(frame.as_mut_ptr(), 0, 0.0, 0) };
        assert!(matches!(frame[0], Value::Undefined));

        unsafe { jit_helper_set_register(frame.as_mut_ptr(), 1, 0.0, 1) };
        assert!(matches!(frame[1], Value::Null));

        unsafe { jit_helper_set_register(frame.as_mut_ptr(), 2, 2.5, 2) };
        assert!(matches!(frame[2], Value::Number(n) if n == 2.5));

        unsafe { jit_helper_set_register(frame.as_mut_ptr(), 3, 1.0, 3) };
        assert!(matches!(frame[3], Value::Boolean(true)));

        unsafe { jit_helper_set_register(std::ptr::null_mut(), 0, 1.0, 2) };
    }

    #[test]
    fn check_entry_params_classifies_number_and_undefined() {
        let ok_frame = [Value::Number(1.0), Value::Undefined, Value::Undefined];
        assert_eq!(
            unsafe { jit_helper_check_entry_params(ok_frame.as_ptr(), 3, 1) },
            HelperStatus::Ok as i32
        );

        let empty_first = [Value::Undefined, Value::Undefined];
        assert_eq!(
            unsafe { jit_helper_check_entry_params(empty_first.as_ptr(), 2, 1) },
            HelperStatus::Deopt as i32
        );

        let extra_number = [Value::Number(1.0), Value::Number(2.0)];
        assert_eq!(
            unsafe { jit_helper_check_entry_params(extra_number.as_ptr(), 2, 1) },
            HelperStatus::Deopt as i32
        );

        assert_eq!(
            unsafe { jit_helper_check_entry_params(std::ptr::null(), 2, 1) },
            HelperStatus::Deopt as i32
        );

        let frame = [Value::Number(1.0)];
        assert_eq!(
            unsafe { jit_helper_check_entry_params(frame.as_ptr(), 1, 2) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn param_number_reads_number_and_returns_nan_otherwise() {
        let frame = [Value::Number(4.5), Value::Undefined];
        assert_eq!(unsafe { jit_helper_param_number(frame.as_ptr(), 0) }, 4.5);
        assert!(unsafe { jit_helper_param_number(frame.as_ptr(), 1) }.is_nan());
    }

    fn cell(value: Value, initialized: bool, mutable: bool) -> BindingCellRef {
        Rc::new(RefCell::new(BindingCell {
            value,
            initialized,
            mutable,
            lenient_immutable: false,
        }))
    }

    #[test]
    fn slot_copy_and_set_const_clone_values() {
        let constants = [
            Value::String(JsString::from_str("hello")),
            Value::Number(7.0),
        ];
        let mut frame = vec![Value::Number(1.0), Value::Undefined, Value::Undefined];
        unsafe { jit_helper_slot_copy(frame.as_mut_ptr(), 1, 0) };
        assert!(matches!(frame[1], Value::Number(n) if n == 1.0));
        unsafe { jit_helper_slot_copy(std::ptr::null_mut(), 0, 0) };
        unsafe { jit_helper_set_const(frame.as_mut_ptr(), 2, constants.as_ptr(), 0) };
        assert!(
            matches!(&frame[2], Value::String(s) if s.to_lossy_string() == "hello"),
            "expected constant string clone, got {:?}",
            frame[2]
        );
        unsafe { jit_helper_set_const(frame.as_mut_ptr(), 2, std::ptr::null(), 0) };
        unsafe { jit_helper_set_const(std::ptr::null_mut(), 2, constants.as_ptr(), 0) };
    }

    #[test]
    fn truthy_and_return_slot_read_slots() {
        let frame = [
            Value::Number(0.0),
            Value::Number(2.0),
            Value::String(JsString::from_str("")),
            Value::String(JsString::from_str("x")),
            Value::Null,
        ];
        assert_eq!(unsafe { jit_helper_truthy(frame.as_ptr(), 0) }, 0);
        assert_eq!(unsafe { jit_helper_truthy(frame.as_ptr(), 1) }, 1);
        assert_eq!(unsafe { jit_helper_truthy(frame.as_ptr(), 2) }, 0);
        assert_eq!(unsafe { jit_helper_truthy(frame.as_ptr(), 3) }, 1);
        assert_eq!(unsafe { jit_helper_truthy(frame.as_ptr(), 4) }, 0);
        assert_eq!(unsafe { jit_helper_truthy(std::ptr::null(), 0) }, 0);

        let mut out = Value::Undefined;
        unsafe { jit_helper_return_slot(frame.as_ptr(), 3, &mut out) };
        assert!(matches!(&out, Value::String(s) if s.to_lossy_string() == "x"));
        unsafe { jit_helper_return_slot(std::ptr::null(), 0, &mut out) };
        unsafe { jit_helper_return_slot(frame.as_ptr(), 0, std::ptr::null_mut()) };
    }

    #[test]
    fn set_register_typeof_writes_tokens() {
        let mut frame = vec![Value::Undefined; 4];
        let expected = ["undefined", "object", "boolean", "number"];
        for (tag, token) in expected.iter().enumerate() {
            unsafe { jit_helper_set_register_typeof(frame.as_mut_ptr(), tag, tag as i32) };
            assert!(
                matches!(&frame[tag], Value::String(s) if s.to_lossy_string() == *token),
                "tag {tag} produced {:?}",
                frame[tag]
            );
        }
        let before = format!("{:?}", frame[0]);
        unsafe { jit_helper_set_register_typeof(frame.as_mut_ptr(), 0, 9) };
        assert_eq!(format!("{:?}", frame[0]), before);
        unsafe { jit_helper_set_register_typeof(std::ptr::null_mut(), 0, 0) };
    }

    #[test]
    fn box_slot_number_writes_number_value() {
        let mut frame = vec![Value::Undefined; 2];
        unsafe { jit_helper_box_slot_number(frame.as_mut_ptr(), 1, 2.5) };
        assert!(matches!(frame[1], Value::Number(n) if n == 2.5));
        unsafe { jit_helper_box_slot_number(std::ptr::null_mut(), 1, 2.5) };
    }

    #[test]
    fn get_upvalue_reads_initialized_cells_and_deopts_tdz() {
        let upvalues = [
            cell(Value::Number(3.0), true, true),
            cell(Value::Undefined, false, true),
        ];
        let mut frame = vec![Value::Undefined; 2];
        let status = unsafe {
            jit_helper_get_upvalue(frame.as_mut_ptr(), 0, upvalues.as_ptr(), upvalues.len(), 0)
        };
        assert_eq!(status, HelperStatus::Ok as i32);
        assert!(matches!(frame[0], Value::Number(n) if n == 3.0));

        let status = unsafe {
            jit_helper_get_upvalue(frame.as_mut_ptr(), 1, upvalues.as_ptr(), upvalues.len(), 1)
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
        assert!(matches!(frame[1], Value::Undefined));

        let status = unsafe {
            jit_helper_get_upvalue(frame.as_mut_ptr(), 0, upvalues.as_ptr(), upvalues.len(), 2)
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
        let status =
            unsafe { jit_helper_get_upvalue(frame.as_mut_ptr(), 0, std::ptr::null(), 0, 0) };
        assert_eq!(status, HelperStatus::Deopt as i32);
    }

    #[test]
    fn set_upvalue_writes_mutable_cells_and_deopts_immutable_or_tdz() {
        let upvalues = [
            cell(Value::Number(1.0), true, true),
            cell(Value::Number(1.0), true, false),
            cell(Value::Number(1.0), false, true),
        ];
        let frame = [Value::Number(9.0)];
        let status = unsafe {
            jit_helper_set_upvalue(frame.as_ptr(), 0, upvalues.as_ptr(), upvalues.len(), 0)
        };
        assert_eq!(status, HelperStatus::Ok as i32);
        {
            let borrowed = upvalues[0].borrow();
            assert!(matches!(&borrowed.value, Value::Number(n) if *n == 9.0));
        }

        let status = unsafe {
            jit_helper_set_upvalue(frame.as_ptr(), 0, upvalues.as_ptr(), upvalues.len(), 1)
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
        {
            let borrowed = upvalues[1].borrow();
            assert!(matches!(&borrowed.value, Value::Number(n) if *n == 1.0));
        }

        let status = unsafe {
            jit_helper_set_upvalue(frame.as_ptr(), 0, upvalues.as_ptr(), upvalues.len(), 2)
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
        let status = unsafe {
            jit_helper_set_upvalue(frame.as_ptr(), 0, upvalues.as_ptr(), upvalues.len(), 3)
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
        let status = unsafe { jit_helper_set_upvalue(frame.as_ptr(), 0, std::ptr::null(), 0, 0) };
        assert_eq!(status, HelperStatus::Deopt as i32);
    }

    #[test]
    fn cell_load_store_and_init_follow_binding_rules() {
        let cells: [Option<BindingCellRef>; 4] = [
            Some(cell(Value::Number(5.0), true, true)),
            Some(cell(Value::Number(6.0), true, false)),
            Some(cell(Value::Undefined, false, true)),
            None,
        ];
        let mut frame = vec![Value::Number(42.0), Value::Undefined];
        let count = cells.len();

        let status =
            unsafe { jit_helper_cell_load(frame.as_mut_ptr(), cells.as_ptr(), count, 1, 0) };
        assert_eq!(status, HelperStatus::Ok as i32);
        assert!(matches!(frame[1], Value::Number(n) if n == 5.0));

        let mut out = f64::NAN;
        let status = unsafe { jit_helper_cell_to_number(cells.as_ptr(), count, 0, &mut out) };
        assert_eq!(status, HelperStatus::Ok as i32);
        assert_eq!(out, 5.0);

        // TDZ cell and missing cell deopt the load.
        for slot in [2usize, 3, 4] {
            let status =
                unsafe { jit_helper_cell_load(frame.as_mut_ptr(), cells.as_ptr(), count, 1, slot) };
            assert_eq!(status, HelperStatus::Deopt as i32, "slot {slot}");
        }

        // Store: mutable ok, immutable/TDZ/missing deopt.
        let status = unsafe { jit_helper_cell_store(frame.as_ptr(), cells.as_ptr(), count, 0, 0) };
        assert_eq!(status, HelperStatus::Ok as i32);
        {
            let borrowed = cells[0].as_ref().unwrap().borrow();
            assert!(matches!(&borrowed.value, Value::Number(n) if *n == 42.0));
        }
        for slot in [1usize, 2, 3, 4] {
            let status =
                unsafe { jit_helper_cell_store(frame.as_ptr(), cells.as_ptr(), count, slot, 0) };
            assert_eq!(status, HelperStatus::Deopt as i32, "store slot {slot}");
        }

        // Init: TDZ ok, already initialized deopts.
        let status = unsafe { jit_helper_cell_init(frame.as_ptr(), cells.as_ptr(), count, 2, 0) };
        assert_eq!(status, HelperStatus::Ok as i32);
        let cell2 = cells[2].as_ref().unwrap();
        {
            let borrowed = cell2.borrow();
            assert!(borrowed.initialized);
            assert!(matches!(&borrowed.value, Value::Number(n) if *n == 42.0));
        }
        let status = unsafe { jit_helper_cell_init(frame.as_ptr(), cells.as_ptr(), count, 0, 0) };
        assert_eq!(status, HelperStatus::Deopt as i32);
        let status = unsafe { jit_helper_cell_init(frame.as_ptr(), cells.as_ptr(), count, 3, 0) };
        assert_eq!(status, HelperStatus::Deopt as i32);

        // A non-number cell value deopts the numeric load.
        let status =
            unsafe { jit_helper_cell_load(frame.as_mut_ptr(), cells.as_ptr(), count, 1, 2) };
        assert_eq!(status, HelperStatus::Ok as i32);
        assert!(matches!(frame[1], Value::Number(n) if n == 42.0));
        let text_cells = [Some(cell(
            Value::String(JsString::from_str("x")),
            true,
            true,
        ))];
        let mut out = f64::NAN;
        let status = unsafe { jit_helper_cell_to_number(text_cells.as_ptr(), 1, 0, &mut out) };
        assert_eq!(status, HelperStatus::Deopt as i32);
        assert!(out.is_nan());
    }

    #[test]
    fn reset_lexical_requires_vm_pointer() {
        let mut frame = [Value::Number(1.0)];
        let status = unsafe {
            jit_helper_reset_lexical(
                std::ptr::null_mut(),
                frame.as_mut_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
            )
        };
        assert_eq!(status, HelperStatus::Deopt as i32);
        assert_eq!(
            unsafe { jit_helper_local_init(std::ptr::null_mut(), frame.as_mut_ptr(), 0, 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_local_initialized(std::ptr::null_mut(), 0) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn box_typeof_writes_tokens_and_slot_to_f64_checks_kind() {
        let mut out = Value::Undefined;
        unsafe { jit_helper_box_typeof(&mut out, 3) };
        assert!(matches!(&out, Value::String(text) if text.to_lossy_string() == "number"));
        unsafe { jit_helper_box_typeof(&mut out, 9) };
        assert!(matches!(&out, Value::String(text) if text.to_lossy_string() == "number"));

        let frame = [
            Value::Undefined,
            Value::Null,
            Value::Number(2.5),
            Value::Boolean(true),
        ];
        let mut value = 0.0;
        assert_eq!(
            unsafe { jit_helper_slot_to_f64(frame.as_ptr(), 0, 0, &mut value) },
            HelperStatus::Ok as i32
        );
        assert!(value.is_nan());
        assert_eq!(
            unsafe { jit_helper_slot_to_f64(frame.as_ptr(), 1, 1, &mut value) },
            HelperStatus::Ok as i32
        );
        assert_eq!(value, 0.0);
        assert_eq!(
            unsafe { jit_helper_slot_to_f64(frame.as_ptr(), 2, 2, &mut value) },
            HelperStatus::Ok as i32
        );
        assert_eq!(value, 2.5);
        assert_eq!(
            unsafe { jit_helper_slot_to_f64(frame.as_ptr(), 3, 3, &mut value) },
            HelperStatus::Ok as i32
        );
        assert_eq!(value, 1.0);
        assert_eq!(
            unsafe { jit_helper_slot_to_f64(frame.as_ptr(), 3, 2, &mut value) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_slot_to_f64(std::ptr::null(), 0, 0, &mut value) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn slot_to_number_reads_numbers_only() {
        let frame = [Value::Number(8.5), Value::String(JsString::from_str("8.5"))];
        let mut out = f64::NAN;
        assert_eq!(
            unsafe { jit_helper_slot_to_number(frame.as_ptr(), 0, &mut out) },
            HelperStatus::Ok as i32
        );
        assert_eq!(out, 8.5);
        let mut out = f64::NAN;
        assert_eq!(
            unsafe { jit_helper_slot_to_number(frame.as_ptr(), 1, &mut out) },
            HelperStatus::Deopt as i32
        );
        assert!(out.is_nan());
        assert_eq!(
            unsafe { jit_helper_slot_to_number(std::ptr::null(), 0, &mut out) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn to_property_key_fast_path() {
        let mut frame = vec![
            Value::Number(0.0),
            Value::Number(42.0),
            Value::Number(-0.0),
            Value::String(JsString::from_str("foo")),
            Value::Number(-1.0),
            Value::Number(1.5),
            Value::Boolean(true),
            Value::Number(4_294_967_295.0),
            Value::Undefined,
        ];
        let cases: [(usize, &str); 4] = [(0, "0"), (1, "42"), (2, "0"), (3, "foo")];
        for (slot, expected) in cases {
            assert_eq!(
                unsafe { jit_helper_to_property_key(frame.as_mut_ptr(), 8, slot) },
                HelperStatus::Ok as i32
            );
            assert!(
                matches!(&frame[8], Value::String(s) if s.to_lossy_string() == expected),
                "slot {slot} produced {:?}",
                frame[8]
            );
        }
        assert_eq!(
            unsafe { jit_helper_to_property_key(frame.as_mut_ptr(), 8, 7) },
            HelperStatus::Ok as i32
        );
        assert!(matches!(&frame[8], Value::String(s) if s.to_lossy_string() == "4294967295"));
        for slot in [4usize, 5, 6] {
            assert_eq!(
                unsafe { jit_helper_to_property_key(frame.as_mut_ptr(), 8, slot) },
                HelperStatus::Deopt as i32,
                "slot {slot}"
            );
        }
        assert_eq!(
            unsafe { jit_helper_to_property_key(std::ptr::null_mut(), 0, 0) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn add_fast_path_concatenates_strings_and_adds_numbers() {
        let mut frame = vec![
            Value::String(JsString::from_str("ab")),
            Value::String(JsString::from_str("cd")),
            Value::Number(1.5),
            Value::Number(2.5),
            Value::Boolean(true),
        ];
        assert_eq!(
            unsafe { jit_helper_add(frame.as_mut_ptr(), 4, 0, 1) },
            HelperStatus::Ok as i32
        );
        assert!(matches!(&frame[4], Value::String(s) if s.to_lossy_string() == "abcd"));
        assert_eq!(
            unsafe { jit_helper_add(frame.as_mut_ptr(), 4, 2, 3) },
            HelperStatus::Ok as i32
        );
        assert!(matches!(frame[4], Value::Number(n) if n == 4.0));
        assert_eq!(
            unsafe { jit_helper_add(frame.as_mut_ptr(), 4, 0, 2) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_add(std::ptr::null_mut(), 0, 0, 1) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn binary_fast_path_numbers_and_strings() {
        let mut frame = vec![
            Value::Number(5.0),
            Value::Number(2.0),
            Value::String(JsString::from_str("a")),
            Value::String(JsString::from_str("b")),
            Value::Undefined,
        ];
        let op = |variant: BinaryOp| variant as i32;
        let run = |frame: &mut [Value], opcode: i32| unsafe {
            jit_helper_binary(frame.as_mut_ptr(), 4, opcode, 0, 1)
        };
        assert_eq!(run(&mut frame, op(BinaryOp::Add)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 7.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Sub)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 3.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Mul)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 10.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Div)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 2.5));
        assert_eq!(run(&mut frame, op(BinaryOp::Rem)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 1.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Pow)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 25.0));
        assert_eq!(run(&mut frame, op(BinaryOp::BitAnd)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 0.0));
        assert_eq!(run(&mut frame, op(BinaryOp::BitOr)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 7.0));
        assert_eq!(run(&mut frame, op(BinaryOp::BitXor)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 7.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Shl)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 20.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Shr)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 1.0));
        assert_eq!(run(&mut frame, op(BinaryOp::UShr)), 0);
        assert!(matches!(frame[4], Value::Number(n) if n == 1.0));
        assert_eq!(run(&mut frame, op(BinaryOp::Less)), 0);
        assert!(matches!(frame[4], Value::Boolean(false)));
        assert_eq!(run(&mut frame, op(BinaryOp::LessEq)), 0);
        assert!(matches!(frame[4], Value::Boolean(false)));
        assert_eq!(run(&mut frame, op(BinaryOp::Greater)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));
        assert_eq!(run(&mut frame, op(BinaryOp::GreaterEq)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));
        assert_eq!(run(&mut frame, op(BinaryOp::StrictEq)), 0);
        assert!(matches!(frame[4], Value::Boolean(false)));
        assert_eq!(run(&mut frame, op(BinaryOp::StrictNe)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));

        // NaN comparisons are all false.
        frame[0] = Value::Number(f64::NAN);
        frame[1] = Value::Number(1.0);
        for variant in [
            BinaryOp::Less,
            BinaryOp::LessEq,
            BinaryOp::Greater,
            BinaryOp::GreaterEq,
            BinaryOp::StrictEq,
        ] {
            assert_eq!(run(&mut frame, op(variant)), 0);
            assert!(matches!(frame[4], Value::Boolean(false)), "{variant:?}");
        }
        assert_eq!(run(&mut frame, op(BinaryOp::StrictNe)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));

        // String comparisons and concat.
        let str_run = |frame: &mut [Value], opcode: i32| unsafe {
            jit_helper_binary(frame.as_mut_ptr(), 4, opcode, 2, 3)
        };
        assert_eq!(str_run(&mut frame, op(BinaryOp::Add)), 0);
        assert!(matches!(&frame[4], Value::String(s) if s.to_lossy_string() == "ab"));
        assert_eq!(str_run(&mut frame, op(BinaryOp::Less)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));
        assert_eq!(str_run(&mut frame, op(BinaryOp::StrictEq)), 0);
        assert!(matches!(frame[4], Value::Boolean(false)));
        assert_eq!(str_run(&mut frame, op(BinaryOp::StrictNe)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));
        // String - String needs coercion: deopt.
        assert_eq!(
            str_run(&mut frame, op(BinaryOp::Sub)),
            HelperStatus::Deopt as i32
        );

        // Number/string strict equality is decided without coercion.
        frame[0] = Value::Number(1.0);
        frame[1] = Value::String(JsString::from_str("1"));
        assert_eq!(run(&mut frame, op(BinaryOp::StrictEq)), 0);
        assert!(matches!(frame[4], Value::Boolean(false)));
        assert_eq!(run(&mut frame, op(BinaryOp::StrictNe)), 0);
        assert!(matches!(frame[4], Value::Boolean(true)));
        // Number + string requires ToString: deopt.
        assert_eq!(
            run(&mut frame, op(BinaryOp::Add)),
            HelperStatus::Deopt as i32
        );

        // Undefined operands and invalid op codes deopt.
        frame[0] = Value::Undefined;
        assert_eq!(
            run(&mut frame, op(BinaryOp::Add)),
            HelperStatus::Deopt as i32
        );
        assert_eq!(run(&mut frame, 99), HelperStatus::Deopt as i32);
        assert_eq!(
            unsafe { jit_helper_binary(std::ptr::null_mut(), 0, op(BinaryOp::Add), 0, 1) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn unary_fast_path_primitives() {
        let mut frame = vec![
            Value::Number(5.0),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::String(JsString::from_str("ab")),
            Value::String(JsString::from_str("")),
            Value::Undefined,
            Value::Null,
            Value::Undefined,
        ];
        let run = |frame: &mut [Value], op: UnaryOp, slot: usize| unsafe {
            jit_helper_unary(frame.as_mut_ptr(), 7, op as i32, slot)
        };
        let token_is = |frame: &[Value], expected: &str| matches!(&frame[7], Value::String(s) if s.to_lossy_string() == expected);

        // Number.
        assert_eq!(run(&mut frame, UnaryOp::Plus, 0), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == 5.0));
        assert_eq!(run(&mut frame, UnaryOp::Minus, 0), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == -5.0));
        assert_eq!(run(&mut frame, UnaryOp::Not, 0), 0);
        assert!(matches!(frame[7], Value::Boolean(false)));
        assert_eq!(run(&mut frame, UnaryOp::BitNot, 0), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == -6.0));
        assert_eq!(run(&mut frame, UnaryOp::TypeOf, 0), 0);
        assert!(token_is(&frame, "number"));
        assert_eq!(run(&mut frame, UnaryOp::Void, 0), 0);
        assert!(matches!(frame[7], Value::Undefined));

        // Booleans.
        assert_eq!(run(&mut frame, UnaryOp::Plus, 1), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == 1.0));
        assert_eq!(run(&mut frame, UnaryOp::Plus, 2), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == 0.0));
        assert_eq!(run(&mut frame, UnaryOp::Minus, 1), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == -1.0));
        assert_eq!(run(&mut frame, UnaryOp::Not, 1), 0);
        assert!(matches!(frame[7], Value::Boolean(false)));
        assert_eq!(run(&mut frame, UnaryOp::BitNot, 1), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == -2.0));
        assert_eq!(run(&mut frame, UnaryOp::TypeOf, 1), 0);
        assert!(token_is(&frame, "boolean"));

        // Undefined and null.
        assert_eq!(run(&mut frame, UnaryOp::Plus, 5), 0);
        assert!(matches!(frame[7], Value::Number(n) if n.is_nan()));
        assert_eq!(run(&mut frame, UnaryOp::Minus, 5), 0);
        assert!(matches!(frame[7], Value::Number(n) if n.is_nan()));
        assert_eq!(run(&mut frame, UnaryOp::Not, 5), 0);
        assert!(matches!(frame[7], Value::Boolean(true)));
        assert_eq!(run(&mut frame, UnaryOp::BitNot, 5), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == -1.0));
        assert_eq!(run(&mut frame, UnaryOp::TypeOf, 5), 0);
        assert!(token_is(&frame, "undefined"));

        assert_eq!(run(&mut frame, UnaryOp::Plus, 6), 0);
        assert!(matches!(frame[7], Value::Number(n) if n == 0.0));
        assert_eq!(run(&mut frame, UnaryOp::Not, 6), 0);
        assert!(matches!(frame[7], Value::Boolean(true)));
        assert_eq!(run(&mut frame, UnaryOp::TypeOf, 6), 0);
        assert!(token_is(&frame, "object"));

        // Strings: !, typeof, void only.
        assert_eq!(run(&mut frame, UnaryOp::Not, 3), 0);
        assert!(matches!(frame[7], Value::Boolean(false)));
        assert_eq!(run(&mut frame, UnaryOp::Not, 4), 0);
        assert!(matches!(frame[7], Value::Boolean(true)));
        assert_eq!(run(&mut frame, UnaryOp::TypeOf, 3), 0);
        assert!(token_is(&frame, "string"));
        assert_eq!(run(&mut frame, UnaryOp::Void, 3), 0);
        assert!(matches!(frame[7], Value::Undefined));
        assert_eq!(
            run(&mut frame, UnaryOp::Plus, 3),
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            run(&mut frame, UnaryOp::Minus, 3),
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            run(&mut frame, UnaryOp::BitNot, 3),
            HelperStatus::Deopt as i32
        );

        // Invalid op code and null register array.
        assert_eq!(
            unsafe { jit_helper_unary(frame.as_mut_ptr(), 7, 99, 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_unary(std::ptr::null_mut(), 7, UnaryOp::Plus as i32, 0) },
            HelperStatus::Deopt as i32
        );
    }

    #[test]
    fn vm_helpers_reject_null_vm_and_pointer_arguments() {
        let mut frame = vec![Value::Undefined; 2];
        let constants = [Value::String(JsString::from_str("Math"))];
        let null = std::ptr::null_mut();
        assert_eq!(
            unsafe { jit_helper_get_global(null, frame.as_mut_ptr(), 0, constants.as_ptr(), 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe {
                jit_helper_get_global_or_undefined(
                    null,
                    frame.as_mut_ptr(),
                    0,
                    constants.as_ptr(),
                    0,
                )
            },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_typeof_global(null, frame.as_mut_ptr(), 0, constants.as_ptr(), 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_make_function(null, frame.as_mut_ptr(), 0, 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_new_object(null, frame.as_mut_ptr(), 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_new_array(null, frame.as_mut_ptr(), 0, 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_get_prop(null, frame.as_mut_ptr(), 0, 0, constants.as_ptr(), 0,) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_set_prop(null, frame.as_ptr(), 0, constants.as_ptr(), 0, 0,) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_define_prop(null, frame.as_ptr(), 0, constants.as_ptr(), 0, 0,) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_get_elem(null, frame.as_mut_ptr(), 0, 0, 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_set_elem(null, frame.as_ptr(), 0, 0, 0) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe { jit_helper_call(null, frame.as_mut_ptr(), 0, 0, 0, std::ptr::null()) },
            HelperStatus::Deopt as i32
        );
        assert_eq!(
            unsafe {
                jit_helper_call_method(null, frame.as_mut_ptr(), 0, 0, 0, 0, std::ptr::null())
            },
            HelperStatus::Deopt as i32
        );
    }
}
