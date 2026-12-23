//! ECMAScript numeric conversions used by the P1 operators.
//! @trace REQ-PURE-015 BigInt conversions: `ToString` of a BigInt, the
//! `StringToBigInt` grammar, exact `f64`→BigInt conversion and the exact
//! BigInt/Number comparison used by relational and equality operators.

use std::cmp::Ordering;

use num_bigint::BigInt;

use crate::string::JsString;

/// @trace REQ-PURE-015 `BigInt::toString` (base 10), delegated to
/// `num-bigint`'s exact decimal formatter.
pub fn bigint_to_string(value: &BigInt) -> String {
    value.to_str_radix(10)
}

/// @trace REQ-PURE-015 `StringToBigInt` (ECMA-262 §7.1.14): surrounding
/// whitespace is ignored; an empty or whitespace-only string is `0n`; a sign
/// is accepted only in front of a decimal digit run; non-decimal integer
/// prefixes (`0x`/`0o`/`0b`, either case) carry no sign. An invalid string is
/// `NaN` — represented here as `None` and turned into `false`/`SyntaxError`
/// by the callers, never into a guessed value.
pub fn string_to_bigint(string: &JsString) -> Option<BigInt> {
    let text = string.to_lossy_string();
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return Some(BigInt::ZERO);
    }
    let (negative, body) = match trimmed.as_bytes().first() {
        Some(&b'+') => (false, &trimmed[1..]),
        Some(&b'-') => (true, &trimmed[1..]),
        _ => (false, trimmed),
    };
    // The StringToBigInt grammar admits at most one sign, and none in front of
    // a non-decimal integer literal. `BigInt::parse_bytes` itself accepts a
    // sign (so "++0" would parse as 0n and "1n > '++0'" would be true), so the
    // body is validated explicitly: it must not start with a sign, and the
    // digit run must be non-empty and all-valid for its radix.
    if body.starts_with('+') || body.starts_with('-') {
        return None;
    }
    let signed = matches!(trimmed.as_bytes().first(), Some(&b'+') | Some(&b'-'));
    let prefixed = if let Some(rest) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        Some((16u32, rest))
    } else if let Some(rest) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        Some((8u32, rest))
    } else if let Some(rest) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        Some((2u32, rest))
    } else {
        None
    };
    if let Some((radix, rest)) = prefixed {
        if signed || rest.is_empty() || !rest.bytes().all(|byte| (byte as char).is_digit(radix)) {
            return None;
        }
        return BigInt::parse_bytes(rest.as_bytes(), radix);
    }
    if body.is_empty() || !body.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let magnitude = BigInt::parse_bytes(body.as_bytes(), 10)?;
    Some(if negative { -magnitude } else { magnitude })
}

/// @trace REQ-PURE-015 exact conversion of an integral, finite `f64` to a
/// BigInt (ECMA-262 `NumberToBigInt`). `None` means the value is not an
/// integer (or not finite), which the caller reports as a `RangeError`.
/// The conversion decomposes the IEEE-754 bit pattern (sign, 53-bit mantissa,
/// binary exponent) so no precision is lost for values beyond 2^53.
pub fn bigint_from_f64(value: f64) -> Option<BigInt> {
    if !value.is_finite() || value.fract() != 0.0 {
        return None;
    }
    if value == 0.0 {
        return Some(BigInt::ZERO);
    }
    let bits = value.to_bits();
    let negative = (bits >> 63) != 0;
    let exponent_field = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, exponent) = if exponent_field == 0 {
        (fraction, 1 - 1023 - 52)
    } else {
        (fraction | (1u64 << 52), exponent_field - 1023 - 52)
    };
    let magnitude = if exponent >= 0 {
        BigInt::from(mantissa) << u32::try_from(exponent).ok()?
    } else {
        let shift = u32::try_from(-exponent).ok()?;
        if shift >= 64 {
            // A 53-bit mantissa with a negative exponent this large cannot
            // describe an integer; the only integral value, zero, was
            // already returned above.
            return None;
        }
        let mask = (1u64 << shift) - 1;
        if mantissa & mask != 0 {
            return None;
        }
        BigInt::from(mantissa >> shift)
    };
    Some(if negative { -magnitude } else { magnitude })
}

/// @trace REQ-PURE-015 exact mathematical comparison of a BigInt with an
/// `f64`, as required by `IsLessThan` and `IsLooselyEqual` (§7.2). `None`
/// means the comparison is undefined because the number is `NaN`.
pub fn compare_bigint_f64(bigint: &BigInt, number: f64) -> Option<Ordering> {
    if number.is_nan() {
        return None;
    }
    if number == f64::INFINITY {
        return Some(Ordering::Less);
    }
    if number == f64::NEG_INFINITY {
        return Some(Ordering::Greater);
    }
    if let Some(integer) = bigint_from_f64(number) {
        return Some(bigint.cmp(&integer));
    }
    // A finite non-integral number: floor it and compare. Equality is
    // impossible, so a value at or below the floor is strictly smaller.
    let floor = bigint_from_f64(number.floor())?;
    Some(match bigint.cmp(&floor) {
        Ordering::Greater => Ordering::Greater,
        Ordering::Less | Ordering::Equal => Ordering::Less,
    })
}

/// @trace REQ-PURE-015 `BigInt.asIntN(bits, bigint)` (§21.2.2.2): the value
/// reduced modulo 2^bits into the signed range `[-2^(bits-1), 2^(bits-1))`.
/// `None` means the requested result exceeds this engine's BigInt capacity
/// (the caller reports a `RangeError`, mirroring the engine size limit other
/// engines enforce); `bits` is already a validated non-negative index.
pub fn bigint_as_int_n(bits: u64, value: &BigInt) -> Option<BigInt> {
    if bits == 0 {
        return Some(BigInt::ZERO);
    }
    // Anything whose magnitude needs fewer than `bits` bits is unchanged.
    if value.bits() < bits {
        return Some(value.clone());
    }
    let shift = u32::try_from(bits).ok()?;
    if u64::from(shift) > MAX_BIGINT_BITS {
        return None;
    }
    let modulus = BigInt::from(1u32) << shift;
    let mut reduced = value % &modulus;
    if reduced.sign() == num_bigint::Sign::Minus {
        reduced += &modulus;
    }
    let half = &modulus >> 1u32;
    if reduced >= half {
        reduced -= &modulus;
    }
    Some(reduced)
}

/// @trace REQ-PURE-015 maximum number of result bits this engine materialises
/// for BigInt shifts/powers/asIntN. Results beyond this are a `RangeError`
/// instead of an allocation that can exhaust the host (the same class of
/// engine capacity limit other engines apply to BigInt).
pub const MAX_BIGINT_BITS: u64 = 1 << 30;

pub fn to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == f64::INFINITY {
        return "Infinity".to_owned();
    }
    if value == f64::NEG_INFINITY {
        return "-Infinity".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }

    let negative = value < 0.0;
    let magnitude = value.abs();
    let (mut digits, mut decimal_exponent) = decompose(magnitude, 16);
    for precision in 0..=16u32 {
        let rendered = format!("{magnitude:.*e}", precision as usize);
        if let Ok(parsed) = rendered.parse::<f64>()
            && parsed == magnitude
        {
            (digits, decimal_exponent) = decompose(magnitude, precision);
            break;
        }
    }
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
        decimal_exponent += 1;
    }

    let k = digits.len() as i32;
    let n = k + decimal_exponent;
    let mut output = String::new();
    if negative {
        output.push('-');
    }
    if k <= n && n <= 21 {
        output.push_str(&digits);
        for _ in 0..(n - k) {
            output.push('0');
        }
    } else if 0 < n && n <= 21 {
        let split = n as usize;
        output.push_str(&digits[..split]);
        output.push('.');
        output.push_str(&digits[split..]);
    } else if -6 < n && n <= 0 {
        output.push_str("0.");
        for _ in 0..(-n) {
            output.push('0');
        }
        output.push_str(&digits);
    } else {
        output.push_str(&digits[..1]);
        if digits.len() > 1 {
            output.push('.');
            output.push_str(&digits[1..]);
        }
        output.push('e');
        let exponent = n - 1;
        if exponent >= 0 {
            output.push('+');
        }
        output.push_str(&exponent.to_string());
    }
    output
}

fn decompose(magnitude: f64, precision: u32) -> (String, i32) {
    let rendered = format!("{magnitude:.*e}", precision as usize);
    let Some((mantissa, exponent)) = rendered.split_once('e') else {
        // Rust's LowerExp formatter always emits an exponent. If that
        // invariant is ever broken, fail loudly instead of formatting a wrong
        // number.
        panic!("number exponent formatter lost its `e` separator: {rendered}");
    };
    let digits = mantissa.replace('.', "");
    let exponent = exponent
        .parse::<i32>()
        .unwrap_or_else(|error| panic!("number exponent is not an i32: {error}: {rendered}"));
    let precision = i32::try_from(precision)
        .unwrap_or_else(|_| panic!("number formatting precision does not fit i32: {precision}"));
    (digits, exponent - precision)
}

pub(crate) fn is_js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'
            | '\u{000a}'
            | '\u{000b}'
            | '\u{000c}'
            | '\u{000d}'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `ToNumber` applied to a string; invalid forms produce `NaN`.
pub fn from_string(string: &JsString) -> f64 {
    let text = string.to_lossy_string();
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    let (negative, body) = match trimmed.as_bytes().first() {
        Some(&b'+') => (false, &trimmed[1..]),
        Some(&b'-') => (true, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let has_sign = matches!(trimmed.as_bytes().first(), Some(&b'+') | Some(&b'-'));
    if body == "Infinity" {
        return if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if body.eq_ignore_ascii_case("inf") || body.eq_ignore_ascii_case("nan") {
        return f64::NAN;
    }
    let radix = if let Some(rest) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        Some((16, rest))
    } else if let Some(rest) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        Some((2, rest))
    } else if let Some(rest) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        Some((8, rest))
    } else {
        None
    };
    if let Some((radix, digits)) = radix {
        // The StringNumericLiteral grammar has no sign in front of a
        // non-decimal integer literal, so "-0x10" is NaN.
        if has_sign || digits.is_empty() {
            return f64::NAN;
        }
        let mut value = 0.0f64;
        for byte in digits.bytes() {
            let Some(digit) = (byte as char).to_digit(radix) else {
                return f64::NAN;
            };
            value = value * f64::from(radix) + f64::from(digit);
        }
        return if negative { -value } else { value };
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    match body.parse::<f64>() {
        Ok(value) => {
            if negative {
                -value
            } else {
                value
            }
        }
        Err(_) => f64::NAN,
    }
}

fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut digits = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

pub fn to_int32(value: f64) -> i32 {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    let truncated = value.trunc();
    let wrapped = truncated % 4_294_967_296.0;
    let unsigned = if wrapped < 0.0 {
        (wrapped + 4_294_967_296.0) as u32
    } else {
        wrapped as u32
    };
    if unsigned >= 2_147_483_648 {
        (i64::from(unsigned) - 4_294_967_296) as i32
    } else {
        unsigned as i32
    }
}

/// ECMA-262 §7.1.5 `ToIntegerOrInfinity`: NaN and both zeroes become `+0`,
/// finite values are truncated toward zero and infinities pass through.
pub fn to_integer_or_infinity(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else if value == 0.0 {
        0.0
    } else if value.is_infinite() {
        value
    } else {
        value.trunc()
    }
}

/// ECMA-262 §7.1.20 `ToLength`: `ToIntegerOrInfinity` clamped to
/// `[0, 2^53 - 1]`. The result is exact in an `f64` and fits a `u64`.
pub fn to_length(value: f64) -> u64 {
    let integer = to_integer_or_infinity(value);
    if integer <= 0.0 {
        0
    } else if integer >= 9_007_199_254_740_991.0 {
        9_007_199_254_740_991
    } else {
        integer as u64
    }
}

pub fn to_uint32(value: f64) -> u32 {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    let truncated = value.trunc();
    let wrapped = truncated % 4_294_967_296.0;
    if wrapped < 0.0 {
        (wrapped + 4_294_967_296.0) as u32
    } else {
        wrapped as u32
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bigint_from_f64, bigint_to_string, compare_bigint_f64, from_string, string_to_bigint,
        to_string,
    };
    use crate::string::JsString;
    use num_bigint::BigInt;

    #[test]
    fn formats_number_edge_cases() {
        assert_eq!(to_string(0.0), "0");
        assert_eq!(to_string(-0.0), "0");
        assert_eq!(to_string(f64::NAN), "NaN");
        assert_eq!(to_string(1.5), "1.5");
        assert_eq!(to_string(1e21), "1e+21");
        assert_eq!(to_string(1e-7), "1e-7");
        assert_eq!(to_string(1e-6), "0.000001");
    }

    #[test]
    fn parses_string_numeric_forms() {
        assert_eq!(from_string(&JsString::from_str(" 12 ")), 12.0);
        assert_eq!(from_string(&JsString::from_str("0x10")), 16.0);
        assert_eq!(from_string(&JsString::from_str("0b101")), 5.0);
        assert!(from_string(&JsString::from_str("-0x10")).is_nan());
        assert!(from_string(&JsString::from_str("+0x10")).is_nan());
        assert!(from_string(&JsString::from_str("abc")).is_nan());
        assert!(from_string(&JsString::from_str("1_0")).is_nan());
    }

    #[test]
    fn bigint_conversions_are_exact() {
        let huge = BigInt::parse_bytes(b"123456789012345678901234567890", 10)
            .expect("static digits parse");
        assert_eq!(bigint_to_string(&huge), "123456789012345678901234567890");
        // 2^53 is exactly representable as f64 and must round-trip exactly.
        let two53 = BigInt::parse_bytes(b"9007199254740992", 10).expect("static digits parse");
        assert_eq!(bigint_from_f64(9007199254740992.0), Some(two53.clone()));
        assert_eq!(bigint_from_f64(1.5), None);
        assert_eq!(bigint_from_f64(f64::INFINITY), None);
        // 2^53 + 1 has no exact f64 representation: the comparison must be
        // mathematical (BigInt 2^53+1 > f64 2^53), not a lossy f64 round-trip.
        let two53_plus_one =
            BigInt::parse_bytes(b"9007199254740993", 10).expect("static digits parse");
        assert_eq!(
            compare_bigint_f64(&two53_plus_one, 9007199254740992.0),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_bigint_f64(&BigInt::from(1), 1.5),
            Some(std::cmp::Ordering::Less)
        );
        assert_eq!(compare_bigint_f64(&BigInt::from(1), f64::NAN), None);

        assert_eq!(
            string_to_bigint(&JsString::from_str("0x10")),
            Some(BigInt::from(16))
        );
        assert_eq!(
            string_to_bigint(&JsString::from_str("  -42  ")),
            Some(BigInt::from(-42))
        );
        assert_eq!(
            string_to_bigint(&JsString::from_str("")),
            Some(BigInt::ZERO)
        );
        assert_eq!(string_to_bigint(&JsString::from_str("abc")), None);
        assert_eq!(string_to_bigint(&JsString::from_str("-0x10")), None);
    }
}
