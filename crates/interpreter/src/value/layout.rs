//! Fixed `Value` layout contract for the CLIF JIT (REQ-BAOJS-042).
//!
//! `Value` is declared `#[repr(C, u8)]`: a `u8` discriminant tag sits at
//! [`TAG_OFFSET`] and the variant payload is a C union at [`PAYLOAD_OFFSET`].
//! Every `Value` occupies [`VALUE_SIZE`] bytes with [`VALUE_ALIGN`] alignment,
//! so the JIT can inspect a slot's tag with one byte load and read or write the
//! payload at a constant offset instead of calling a helper.
//!
//! The tag values follow the `Value` declaration order and are frozen ABI
//! constants; reordering variants or changing a payload type changes the
//! layout and is caught by the tests below. Those tests measure live values:
//! `std::mem::offset_of!` is unstable for enum variant fields (`E0658`), so
//! the offsets are derived from real payload field addresses — exactly the
//! addresses the JIT addresses at run time.

use super::Value;

/// Byte offset of the `u8` discriminant tag inside a [`Value`].
pub const TAG_OFFSET: usize = 0;

/// Byte offset of the payload union inside a [`Value`].
pub const PAYLOAD_OFFSET: usize = 8;

/// Size in bytes of one [`Value`] slot.
pub const VALUE_SIZE: usize = std::mem::size_of::<Value>();

/// Alignment in bytes of one [`Value`] slot.
pub const VALUE_ALIGN: usize = std::mem::align_of::<Value>();

/// Tag byte of `Value::Undefined`.
pub const TAG_UNDEFINED: u8 = 0;

/// Tag byte of `Value::Null`.
pub const TAG_NULL: u8 = 1;

/// Tag byte of `Value::Boolean`.
pub const TAG_BOOLEAN: u8 = 2;

/// Tag byte of `Value::Number`.
pub const TAG_NUMBER: u8 = 3;

/// Tag byte of `Value::BigInt`.
pub const TAG_BIGINT: u8 = 4;

/// Tag byte of `Value::Symbol`.
pub const TAG_SYMBOL: u8 = 5;

/// Tag byte of `Value::String`.
pub const TAG_STRING: u8 = 6;

/// Tag byte of `Value::Object`.
pub const TAG_OBJECT: u8 = 7;

/// Tag byte of `Value::WeakObject`.
pub const TAG_WEAK_OBJECT: u8 = 8;

/// Tag byte of `Value::Function`.
pub const TAG_FUNCTION: u8 = 9;

/// Number of `Value` variants, one tag byte each; every tag value is in
/// `0..TAG_COUNT`.
pub const TAG_COUNT: u8 = 10;

#[cfg(test)]
mod tests {
    use std::mem::{align_of, size_of, size_of_val};
    use std::rc::Rc;

    use num_bigint::BigInt;

    use super::{
        PAYLOAD_OFFSET, TAG_BIGINT, TAG_BOOLEAN, TAG_COUNT, TAG_FUNCTION, TAG_NULL, TAG_NUMBER,
        TAG_OBJECT, TAG_OFFSET, TAG_STRING, TAG_SYMBOL, TAG_UNDEFINED, TAG_WEAK_OBJECT,
        VALUE_ALIGN, VALUE_SIZE,
    };
    use crate::object::{JsObject, ObjectRef};
    use crate::string::JsString;
    use crate::value::{BigIntRef, FunctionRef, JsFunction, JsSymbol, Value, WeakObjectRef};

    /// Reads the discriminant tag byte out of a live `Value` at `TAG_OFFSET`.
    fn tag_byte(value: &Value) -> u8 {
        // SAFETY: `Value` is `#[repr(C, u8)]`, so a `u8` discriminant lives at
        // `TAG_OFFSET` in every variant; the pointer derives from a live
        // reference and one byte is in bounds for the whole `VALUE_SIZE` slot.
        unsafe { *((value as *const Value).cast::<u8>().add(TAG_OFFSET)) }
    }

    /// Byte distance from the `Value` base address to one of its payload
    /// fields.
    fn payload_offset<T>(value: &Value, field: *const T) -> usize {
        let base = value as *const Value as usize;
        (field as usize)
            .checked_sub(base)
            .expect("payload field address must be at or above the Value base")
    }

    #[test]
    fn value_size_and_alignment_match_frozen_constants() {
        // Frozen constants, established by measurement on the farm toolchain
        // (rustc 1.102.0-nightly, x86_64-unknown-linux-gnu): `#[repr(C, u8)]`
        // places the 1-byte tag at offset 0, pads the payload union to its
        // 8-byte alignment (f64 / Rc pointers) at offset 8, and rounds the
        // 24-byte union to an 8-byte aligned 24-byte total.
        assert_eq!(TAG_OFFSET, 0);
        assert_eq!(PAYLOAD_OFFSET, 8);
        assert_eq!(VALUE_SIZE, 24);
        assert_eq!(VALUE_ALIGN, 8);
        assert_eq!(size_of::<Value>(), 24);
        assert_eq!(align_of::<Value>(), 8);
        assert_eq!(size_of::<Value>(), VALUE_SIZE);
        assert_eq!(align_of::<Value>(), VALUE_ALIGN);
        // The tag byte occupies its own slot and the payload starts after it.
        assert!(TAG_OFFSET + size_of::<u8>() <= PAYLOAD_OFFSET);
        assert!(PAYLOAD_OFFSET < VALUE_SIZE);
    }

    #[test]
    fn tag_constants_follow_value_declaration_order() {
        assert_eq!(TAG_UNDEFINED, 0);
        assert_eq!(TAG_NULL, 1);
        assert_eq!(TAG_BOOLEAN, 2);
        assert_eq!(TAG_NUMBER, 3);
        assert_eq!(TAG_BIGINT, 4);
        assert_eq!(TAG_SYMBOL, 5);
        assert_eq!(TAG_STRING, 6);
        assert_eq!(TAG_OBJECT, 7);
        assert_eq!(TAG_WEAK_OBJECT, 8);
        assert_eq!(TAG_FUNCTION, 9);
        assert_eq!(TAG_COUNT, 10);
        assert_eq!(TAG_FUNCTION + 1, TAG_COUNT);
    }

    #[test]
    fn live_values_carry_the_expected_tag_byte() {
        let object = JsObject::new_ordinary();
        let weak = Rc::downgrade(&object);
        let cases: [(&str, Value, u8); 10] = [
            ("Undefined", Value::Undefined, TAG_UNDEFINED),
            ("Null", Value::Null, TAG_NULL),
            ("Boolean", Value::Boolean(false), TAG_BOOLEAN),
            ("Number", Value::Number(0.5), TAG_NUMBER),
            (
                "BigInt",
                Value::BigInt(Value::big_int(BigInt::from(9))),
                TAG_BIGINT,
            ),
            ("Symbol", Value::Symbol(JsSymbol::new(None)), TAG_SYMBOL),
            (
                "String",
                Value::String(JsString::from_str("tag")),
                TAG_STRING,
            ),
            ("Object", Value::Object(Rc::clone(&object)), TAG_OBJECT),
            ("WeakObject", Value::WeakObject(weak), TAG_WEAK_OBJECT),
            (
                "Function",
                Value::Function(JsFunction::native("tag-probe", |_, _, _| {
                    Ok(Value::Undefined)
                })),
                TAG_FUNCTION,
            ),
        ];
        for (name, value, expected_tag) in &cases {
            assert_eq!(tag_byte(value), *expected_tag, "tag of {name}");
            assert_eq!(size_of_val(value), VALUE_SIZE, "size of {name}");
        }
        assert_eq!(cases.len(), TAG_COUNT as usize);
    }

    #[test]
    fn payload_offset_is_identical_for_every_payload_variant() {
        let object = JsObject::new_ordinary();
        let weak = Rc::downgrade(&object);
        let values = [
            Value::Boolean(true),
            Value::Number(1.5),
            Value::BigInt(Value::big_int(BigInt::from(7))),
            Value::Symbol(JsSymbol::new(None)),
            Value::String(JsString::from_str("layout")),
            Value::Object(Rc::clone(&object)),
            Value::WeakObject(weak),
            Value::Function(JsFunction::native("payload-probe", |_, _, _| {
                Ok(Value::Undefined)
            })),
        ];
        for value in &values {
            let measured = match value {
                Value::Boolean(field) => payload_offset(value, field as *const bool),
                Value::Number(field) => payload_offset(value, field as *const f64),
                Value::BigInt(field) => payload_offset(value, field as *const BigIntRef),
                Value::Symbol(field) => payload_offset(value, field as *const JsSymbol),
                Value::String(field) => payload_offset(value, field as *const JsString),
                Value::Object(field) => payload_offset(value, field as *const ObjectRef),
                Value::WeakObject(field) => payload_offset(value, field as *const WeakObjectRef),
                Value::Function(field) => payload_offset(value, field as *const FunctionRef),
                Value::Undefined | Value::Null => unreachable!("unit variant has no payload"),
            };
            assert_eq!(measured, PAYLOAD_OFFSET, "payload offset of {value:?}");
            assert_eq!(size_of_val(value), VALUE_SIZE, "size of {value:?}");
        }
    }
}
