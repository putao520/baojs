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

use crate::object::PropertyKey;
use crate::value::Value;
use crate::vm::Vm;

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
}
