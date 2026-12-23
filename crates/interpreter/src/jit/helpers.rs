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
}
