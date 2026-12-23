//! `Intl.NumberFormat` JS binding.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-033
use crate::error::JsError;
use crate::intl::error::{IntlError, UnsupportedReason};
use crate::intl::js_support::{
    cached_bound_function, chain_legacy_instance, coerce_options, create_intl_instance,
    create_intl_instance_call, get_option_string_enum, instance_slot, instance_slot_legacy,
    option_number, option_property, option_string, read_locale_matcher, register, to_js_error,
    unwrap_legacy, with_registered,
};
use crate::intl::number::{
    self, CurrencyDisplay, CurrencySign, NumberFormat, NumberFormatOptions, NumberFormatStyle,
    NumberNotation, NumberRangePart, NumberUseGrouping, RawDigitOptions, RoundingMode, SignDisplay,
    UnitDisplay, validate_currency_code, validate_unit_identifier,
};
use crate::number as numeric;
use crate::object::{JsObject, PropertyKey};
use crate::string::JsString;
use crate::value::{PrimitiveHint, Value};
use crate::vm::Vm;

/// ECMA-402 `ToIntlMathematicalValue` result: an exact decimal string (for
/// String/BigInt finite inputs) or an `f64` for Number and special values.
enum MathematicalValue {
    Float(f64),
    Exact(String),
}

/// ECMA-402 `ToIntlMathematicalValue` (§10.4.1): ToPrimitive with the number
/// hint, then Undefined/Null/Boolean/Number/Symbol/BigInt/String dispatch.
/// BigInt and finite decimal strings retain their exact decimal representation
/// for `NumberFormat::format_str`; invalid strings become NaN and decimal
/// magnitudes at or above the double overflow threshold become Infinity.
fn to_intl_mathematical_value(vm: &mut Vm, value: &Value) -> Result<MathematicalValue, JsError> {
    let primitive = vm.to_primitive(value, PrimitiveHint::Number)?;
    match &primitive {
        Value::Undefined => Ok(MathematicalValue::Float(f64::NAN)),
        Value::Null => Ok(MathematicalValue::Float(0.0)),
        Value::Boolean(flag) => Ok(MathematicalValue::Float(if *flag { 1.0 } else { 0.0 })),
        Value::Number(number) => Ok(MathematicalValue::Float(*number)),
        Value::BigInt(bigint) => Ok(MathematicalValue::Exact(numeric::bigint_to_string(bigint))),
        Value::String(text) => parse_intl_numeric_string(&text.to_lossy_string()),
        Value::Symbol(_) => Err(JsError::type_error(
            "Cannot convert a Symbol value to a number",
        )),
        Value::Object(_) | Value::WeakObject(_) | Value::Function(_) => Err(JsError::internal(
            "ToPrimitive produced a non-primitive value",
        )),
    }
}

enum DecimalParse {
    Invalid,
    Finite(MathematicalValue),
    Infinite(bool),
}

/// Decimal overflow threshold for `ToIntlMathematicalValue`: 2^1024 - 2^970,
/// the midpoint above which decimal strings round to ±Infinity.
const DECIMAL_OVERFLOW_THRESHOLD: &str = "179769313486231580793728971405303415079934132710037826936173778980444968292764750946649017977587207096330286416692887910946555547851940402630657488671505820681908902000708383676273854845817711531764475730270069855571366959622842914819860834936475292719074168444365510704342711559699508093042880177904174497792";

fn parse_intl_numeric_string(raw: &str) -> Result<MathematicalValue, JsError> {
    let trimmed = raw.trim_matches(numeric::is_js_whitespace);
    if trimmed.is_empty() {
        return Ok(MathematicalValue::Float(0.0));
    }
    let (negative, body) = match trimmed.as_bytes().first() {
        Some(b'+') => (false, &trimmed[1..]),
        Some(b'-') => (true, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if body.is_empty() {
        return Ok(MathematicalValue::Float(f64::NAN));
    }
    let has_sign = matches!(trimmed.as_bytes().first(), Some(b'+') | Some(b'-'));
    if body == "Infinity" {
        return Ok(MathematicalValue::Float(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }));
    }
    if body == "NaN" {
        return Ok(MathematicalValue::Float(f64::NAN));
    }
    if let Some((radix, rest)) = radix_prefix(body) {
        let valid = !has_sign
            && !rest.is_empty()
            && rest.bytes().all(|byte| (byte as char).is_digit(radix));
        if !valid {
            return Ok(MathematicalValue::Float(f64::NAN));
        }
        let Some(value) = num_bigint::BigInt::parse_bytes(rest.as_bytes(), radix) else {
            return Ok(MathematicalValue::Float(f64::NAN));
        };
        return Ok(MathematicalValue::Exact(value.to_str_radix(10)));
    }
    match parse_decimal_grammar(negative, body)? {
        DecimalParse::Invalid => Ok(MathematicalValue::Float(f64::NAN)),
        DecimalParse::Finite(value) => Ok(value),
        DecimalParse::Infinite(is_negative) => Ok(MathematicalValue::Float(if is_negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        })),
    }
}

fn radix_prefix(body: &str) -> Option<(u32, &str)> {
    if let Some(rest) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        Some((16, rest))
    } else if let Some(rest) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        Some((8, rest))
    } else if let Some(rest) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        Some((2, rest))
    } else {
        None
    }
}

fn parse_decimal_grammar(negative: bool, body: &str) -> Result<DecimalParse, JsError> {
    let bytes = body.as_bytes();
    let mut index = 0usize;
    let integer_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    let integer_end = index;
    let mut fraction_start = index;
    let mut fraction_end = index;
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        fraction_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        fraction_end = index;
    }
    let digit_count = (integer_end - integer_start) + (fraction_end - fraction_start);
    if digit_count == 0 {
        return Ok(DecimalParse::Invalid);
    }
    let mut exponent: i64 = 0;
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        let exponent_negative =
            if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
                let flag = bytes[index] == b'-';
                index += 1;
                flag
            } else {
                false
            };
        let exponent_start = index;
        let mut magnitude: i64 = 0;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            let digit = i64::from(bytes[index] - b'0');
            magnitude = magnitude
                .checked_mul(10)
                .and_then(|value| value.checked_add(digit))
                .ok_or_else(|| {
                    JsError::range("Intl.NumberFormat decimal exponent exceeds supported precision")
                })?;
            index += 1;
        }
        if index == exponent_start {
            return Ok(DecimalParse::Invalid);
        }
        if magnitude > i64::from(i32::MAX) {
            return Err(JsError::range(
                "Intl.NumberFormat decimal exponent exceeds supported precision",
            ));
        }
        exponent = if exponent_negative {
            -magnitude
        } else {
            magnitude
        };
    }
    if index != bytes.len() {
        return Ok(DecimalParse::Invalid);
    }
    let mut digits = Vec::with_capacity(digit_count);
    digits.extend_from_slice(&bytes[integer_start..integer_end]);
    digits.extend_from_slice(&bytes[fraction_start..fraction_end]);
    let Some(first_nonzero) = digits.iter().position(|byte| *byte != b'0') else {
        let zero = if negative { -0.0 } else { 0.0 };
        return Ok(DecimalParse::Finite(MathematicalValue::Float(zero)));
    };
    let Some(last_nonzero) = digits.iter().rposition(|byte| *byte != b'0') else {
        return Ok(DecimalParse::Invalid);
    };
    let significant = &digits[first_nonzero..=last_nonzero];
    let integer_digits = (integer_end - integer_start) as i64 + exponent - first_nonzero as i64;
    let first_digit_exponent = integer_digits - 1;
    if first_digit_exponent > (DECIMAL_OVERFLOW_THRESHOLD.len() as i64 - 1) {
        return Ok(DecimalParse::Infinite(negative));
    }
    if first_digit_exponent == DECIMAL_OVERFLOW_THRESHOLD.len() as i64 - 1 {
        let mut leading = [b'0'; 309];
        for (slot, digit) in leading.iter_mut().zip(significant.iter()) {
            *slot = *digit;
        }
        let threshold = DECIMAL_OVERFLOW_THRESHOLD.as_bytes();
        if leading.as_slice() >= threshold {
            return Ok(DecimalParse::Infinite(negative));
        }
    }
    let last_digit_exponent = first_digit_exponent - (significant.len() as i64 - 1);
    if first_digit_exponent > i64::from(i16::MAX) || last_digit_exponent < i64::from(i16::MIN) {
        return Err(JsError::range(
            "Intl.NumberFormat decimal magnitude exceeds exact formatting service range",
        ));
    }
    let mut canonical = String::new();
    if negative {
        canonical.push('-');
    }
    if first_digit_exponent >= 0 {
        let integer_len = first_digit_exponent as usize + 1;
        if significant.len() <= integer_len {
            canonical.push_str(std::str::from_utf8(significant).expect("decimal digits are ASCII"));
            for _ in significant.len()..integer_len {
                canonical.push('0');
            }
        } else {
            canonical.push_str(
                std::str::from_utf8(&significant[..integer_len]).expect("decimal digits are ASCII"),
            );
            canonical.push('.');
            canonical.push_str(
                std::str::from_utf8(&significant[integer_len..]).expect("decimal digits are ASCII"),
            );
        }
    } else {
        canonical.push_str("0.");
        for _ in 0..(-first_digit_exponent - 1) {
            canonical.push('0');
        }
        canonical.push_str(std::str::from_utf8(significant).expect("decimal digits are ASCII"));
    }
    Ok(DecimalParse::Finite(MathematicalValue::Exact(canonical)))
}

/// Converts an exact canonical decimal back to `f64` only when the conversion
/// is lossless (`Number::toString` round-trips to the same canonical decimal).
/// A precision-losing conversion returns `None` so the caller can report the
/// missing exact service entry point instead of formatting a truncated value.
fn exact_decimal_as_lossless_f64(canonical: &str) -> Option<f64> {
    let value = canonical.parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        let is_nonzero = canonical
            .bytes()
            .any(|byte| byte.is_ascii_digit() && byte != b'0');
        return if is_nonzero { None } else { Some(value) };
    }
    let rendered = numeric::to_string(value);
    match parse_intl_numeric_string(&rendered).ok()? {
        MathematicalValue::Exact(round_trip) if round_trip == canonical => Some(value),
        MathematicalValue::Float(other) if other == value => Some(value),
        _ => None,
    }
}

fn format_mathematical(
    formatter: &NumberFormat,
    value: MathematicalValue,
) -> Result<String, JsError> {
    match value {
        MathematicalValue::Float(number) => formatter.format(number).map_err(to_js_error),
        MathematicalValue::Exact(canonical) => {
            formatter.format_str(&canonical).map_err(to_js_error)
        }
    }
}

thread_local! {
    static NUMBER_REGISTRY: std::cell::RefCell<Vec<Option<NumberFormat>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn number_format_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: Intl.NumberFormat is a legacy constructor —
    // callable without `new`. AC2: the instance prototype follows NewTarget.
    let new_target = vm.constructing_new_target();
    let object = match &new_target {
        Some(new_target) => create_intl_instance(vm, this, "NumberFormat")?,
        None => create_intl_instance_call(vm, "NumberFormat")?,
    };
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let coerced = coerce_options(vm, arguments.get(1))?;
    let options_arg = Some(&coerced);
    let matcher = read_locale_matcher(vm, options_arg)?;
    let numbering_option = option_string(vm, options_arg, "numberingSystem")?;
    if let Some(numbering_system) = &numbering_option {
        super::locale::validate_unicode_type_option("numberingSystem", numbering_system)
            .map_err(to_js_error)?;
    }
    let requested_ns = numbering_option.as_deref();
    let (resolved_locale, resolved_ns) =
        number::resolve_number_format_locale(&requested, matcher, requested_ns.as_deref())
            .map_err(to_js_error)?;
    let mut options = NumberFormatOptions::default();
    options.locale = resolved_locale;
    options.numbering_system = resolved_ns;
    read_number_options_after_locale(vm, options_arg, &mut options)?;
    let formatter = NumberFormat::new(&options.locale, &options).map_err(to_js_error)?;
    let id = NUMBER_REGISTRY.with(|registry| register(registry, formatter));
    super::js_support::set_instance_slot(&object, id, "Intl.NumberFormat");
    // @trace REQ-BAOJS-037 AC3: ChainNumberFormat installs the fallback symbol
    // on a legacy `this` that is a NumberFormat instance and returns `this`.
    chain_legacy_instance(vm, new_target.as_ref(), this, &object, "NumberFormat")
}

fn read_number_options_after_locale(
    vm: &mut Vm,
    options_arg: Option<&Value>,
    result: &mut NumberFormatOptions,
) -> Result<(), JsError> {
    if let Some(style) = read_enum_option(
        vm,
        options_arg,
        "style",
        &["decimal", "percent", "currency", "unit"],
    )? {
        result.style = match style.as_str() {
            "decimal" => NumberFormatStyle::Decimal,
            "percent" => NumberFormatStyle::Percent,
            "currency" => NumberFormatStyle::Currency,
            "unit" => NumberFormatStyle::Unit,
            _ => unreachable!("style option was validated above"),
        };
    }
    let currency = option_string(vm, options_arg, "currency")?;
    if let Some(code) = &currency {
        validate_currency_code(code).map_err(to_js_error)?;
    } else if result.style == NumberFormatStyle::Currency {
        return Err(to_js_error(IntlError::MissingOption(
            "Currency code is required with currency style".into(),
        )));
    }
    result.currency = currency.map(|code| code.to_ascii_lowercase());
    if let Some(display) = read_enum_option(
        vm,
        options_arg,
        "currencyDisplay",
        &["code", "symbol", "narrowSymbol", "name"],
    )? {
        result.currency_display = match display.as_str() {
            "code" => CurrencyDisplay::Code,
            "symbol" => CurrencyDisplay::Symbol,
            "narrowSymbol" => CurrencyDisplay::NarrowSymbol,
            "name" => CurrencyDisplay::Name,
            _ => unreachable!("currencyDisplay option was validated above"),
        };
    }
    if let Some(sign) =
        read_enum_option(vm, options_arg, "currencySign", &["standard", "accounting"])?
    {
        result.currency_sign = match sign.as_str() {
            "standard" => CurrencySign::Standard,
            "accounting" => CurrencySign::Accounting,
            _ => unreachable!("currencySign option was validated above"),
        };
    }
    let unit = option_string(vm, options_arg, "unit")?;
    if let Some(unit) = &unit {
        validate_unit_identifier(unit).map_err(to_js_error)?;
    } else if result.style == NumberFormatStyle::Unit {
        return Err(to_js_error(IntlError::MissingOption(
            "Invalid unit argument for Intl.NumberFormat() ''".into(),
        )));
    }
    result.unit = unit;
    if let Some(display) =
        read_enum_option(vm, options_arg, "unitDisplay", &["short", "narrow", "long"])?
    {
        result.unit_display = match display.as_str() {
            "short" => UnitDisplay::Short,
            "narrow" => UnitDisplay::Narrow,
            "long" => UnitDisplay::Long,
            _ => unreachable!("unitDisplay option was validated above"),
        };
    }
    let notation_compact = if let Some(notation) = read_enum_option(
        vm,
        options_arg,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
    )? {
        match notation.as_str() {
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
            _ => unreachable!("notation option was validated above"),
        }
    } else {
        false
    };
    read_digit_options_into(vm, options_arg, result)?;
    if let Some(display) = read_enum_option(vm, options_arg, "compactDisplay", &["short", "long"])?
    {
        result.compact_display = display.clone();
        if notation_compact {
            result.notation = if display == "long" {
                NumberNotation::CompactLong
            } else {
                NumberNotation::CompactShort
            };
        }
    } else if notation_compact {
        result.compact_display = "short".to_owned();
    }
    read_use_grouping(vm, options_arg, result)?;
    if let Some(sign_display) = read_enum_option(
        vm,
        options_arg,
        "signDisplay",
        &["auto", "never", "always", "exceptZero", "negative"],
    )? {
        result.sign_display = match sign_display.as_str() {
            "auto" => SignDisplay::Auto,
            "never" => SignDisplay::Never,
            "always" => SignDisplay::Always,
            "exceptZero" => SignDisplay::ExceptZero,
            "negative" => SignDisplay::Negative,
            _ => unreachable!("signDisplay option was validated above"),
        };
    }
    Ok(())
}

fn read_enum_option(
    vm: &mut Vm,
    options: Option<&Value>,
    name: &str,
    allowed: &[&str],
) -> Result<Option<String>, JsError> {
    get_option_string_enum(vm, options, name, allowed)
}

/// Reads the `SetNumberFormatDigitOptions` option sequence into `result`.
/// Shared by `Intl.NumberFormat` and `Intl.PluralRules`.
pub(crate) fn read_digit_options_into(
    vm: &mut Vm,
    options_arg: Option<&Value>,
    result: &mut NumberFormatOptions,
) -> Result<(), JsError> {
    let minimum_integer = match option_number(vm, options_arg, "minimumIntegerDigits")? {
        None => 1.0,
        Some(value) => {
            if !value.is_finite() || value < 1.0 || value > 21.0 {
                return Err(to_js_error(IntlError::InvalidValue(
                    "minimumIntegerDigits value is out of range".into(),
                )));
            }
            value.floor()
        }
    };
    result.minimum_integer_digits = Some(minimum_integer as u8);
    let raw = RawDigitOptions {
        minimum_fraction_digits: option_number(vm, options_arg, "minimumFractionDigits")?,
        maximum_fraction_digits: option_number(vm, options_arg, "maximumFractionDigits")?,
        minimum_significant_digits: option_number(vm, options_arg, "minimumSignificantDigits")?,
        maximum_significant_digits: option_number(vm, options_arg, "maximumSignificantDigits")?,
    };
    let rounding_increment = match option_number(vm, options_arg, "roundingIncrement")? {
        None => 1.0,
        Some(value) => {
            if !value.is_finite() || value < 1.0 || value > 5000.0 {
                return Err(to_js_error(IntlError::InvalidValue(
                    "roundingIncrement value is out of range".into(),
                )));
            }
            value.floor()
        }
    };
    let increment = rounding_increment as u16;
    if !matches!(
        increment,
        1 | 2 | 5 | 10 | 20 | 25 | 50 | 100 | 200 | 250 | 500 | 1000 | 2000 | 2500 | 5000
    ) {
        return Err(to_js_error(IntlError::InvalidValue(
            "roundingIncrement value is out of range".into(),
        )));
    }
    result.rounding_increment = increment;
    if let Some(mode) = read_enum_option(
        vm,
        options_arg,
        "roundingMode",
        &[
            "ceil",
            "floor",
            "expand",
            "trunc",
            "halfCeil",
            "halfFloor",
            "halfExpand",
            "halfTrunc",
            "halfEven",
        ],
    )? {
        result.rounding_mode = match mode.as_str() {
            "ceil" => RoundingMode::Ceil,
            "floor" => RoundingMode::Floor,
            "expand" => RoundingMode::Expand,
            "trunc" => RoundingMode::Trunc,
            "halfCeil" => RoundingMode::HalfCeil,
            "halfFloor" => RoundingMode::HalfFloor,
            "halfExpand" => RoundingMode::HalfExpand,
            "halfTrunc" => RoundingMode::HalfTrunc,
            "halfEven" => RoundingMode::HalfEven,
            _ => unreachable!("roundingMode option was validated above"),
        };
    }
    if let Some(priority) = read_enum_option(
        vm,
        options_arg,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
    )? {
        result.rounding_priority = priority;
    }
    if let Some(trailing) = read_enum_option(
        vm,
        options_arg,
        "trailingZeroDisplay",
        &["auto", "stripIfInteger"],
    )? {
        result.trailing_zero_display = trailing;
    }
    number::resolve_digit_options(result, raw).map_err(to_js_error)
}

fn read_use_grouping(
    vm: &mut Vm,
    options_arg: Option<&Value>,
    result: &mut NumberFormatOptions,
) -> Result<(), JsError> {
    let compact = matches!(
        result.notation,
        NumberNotation::CompactShort | NumberNotation::CompactLong
    );
    let default = if compact {
        NumberUseGrouping::Min2
    } else {
        NumberUseGrouping::Auto
    };
    let raw = option_property(vm, options_arg, "useGrouping")?;
    result.use_grouping_is_false = false;
    match raw {
        None => result.use_grouping = default,
        Some(Value::Boolean(true)) => result.use_grouping = NumberUseGrouping::Always,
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
            return Err(to_js_error(IntlError::InvalidValue(
                "useGrouping value is out of range".into(),
            )));
        }
        Some(value) => {
            let text = vm.to_string(&value)?.to_lossy_string();
            match text.as_str() {
                "auto" => result.use_grouping = NumberUseGrouping::Auto,
                "always" => result.use_grouping = NumberUseGrouping::Always,
                "min2" => result.use_grouping = NumberUseGrouping::Min2,
                "true" | "false" => result.use_grouping = default,
                "" => {
                    result.use_grouping = NumberUseGrouping::Never;
                    result.use_grouping_is_false = true;
                }
                _ => {
                    return Err(to_js_error(IntlError::InvalidValue(
                        "useGrouping value is out of range".into(),
                    )));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn number_format_format_getter(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let function_prototype = vm.realm_function_prototype();
    // @trace REQ-BAOJS-037 AC3: unwrap the legacy fallback symbol so the
    // `format` accessor works on a legacy-constructed receiver.
    let unwrapped = unwrap_legacy(vm, this, "Intl.NumberFormat")?;
    cached_bound_function(
        unwrapped.as_ref(),
        "Intl.NumberFormat",
        "\u{0}baojs-intl-bound-format",
        number_format_format,
        1.0,
        &function_prototype,
    )
}

pub(crate) fn number_format_format(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // The bound `format` target always receives the unwrapped instance as its
    // bound `this` (the getter's UnwrapNumberFormat already ran); the method
    // itself performs a direct RequireInternalSlot.
    let id = instance_slot(this, "Intl.NumberFormat")?;
    let value = to_intl_mathematical_value(vm, arguments.first().unwrap_or(&Value::Undefined))?;
    let text = NUMBER_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.NumberFormat", |formatter| {
            format_mathematical(formatter, value)
        })
    })??;
    Ok(Value::String(JsString::from_str(&text)))
}

pub(crate) fn number_format_to_parts(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 §16.3.6 formatToParts: RequireInternalSlot directly (no
    // UnwrapNumberFormat; only resolvedOptions and the format getter unwrap).
    let id = instance_slot(this, "Intl.NumberFormat")?;
    let mathematical =
        to_intl_mathematical_value(vm, arguments.first().unwrap_or(&Value::Undefined))?;
    let parts = NUMBER_REGISTRY.with(|registry| {
        with_registered(
            registry,
            id,
            "Intl.NumberFormat",
            |formatter| match mathematical {
                MathematicalValue::Float(value) => formatter.format_to_parts(value),
                MathematicalValue::Exact(canonical) => formatter.format_str_to_parts(&canonical),
            },
        )
    })??;
    let mut values = Vec::with_capacity(parts.len());
    for part in parts {
        values.push(super::js_support::make_part(
            vm,
            part.part_type,
            &part.value,
        )?);
    }
    super::js_support::make_array(vm, values)
}

pub(crate) fn number_format_format_range(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 §16.3.4 formatRange: RequireInternalSlot directly (no unwrap).
    let id = instance_slot(this, "Intl.NumberFormat")?;
    let start = required_range_argument(vm, arguments.first(), "start")?;
    let end = required_range_argument(vm, arguments.get(1), "end")?;
    let text = NUMBER_REGISTRY
        .with(|registry| {
            with_registered(registry, id, "Intl.NumberFormat", |formatter| {
                format_range_value(formatter, start, end)
            })
        })?
        .map_err(to_js_error)?;
    Ok(Value::String(JsString::from_str(&text)))
}

pub(crate) fn number_format_format_range_to_parts(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // ECMA-402 §16.3.5 formatRangeToParts: RequireInternalSlot directly (no unwrap).
    let id = instance_slot(this, "Intl.NumberFormat")?;
    let start = required_range_argument(vm, arguments.first(), "start")?;
    let end = required_range_argument(vm, arguments.get(1), "end")?;
    let parts = NUMBER_REGISTRY
        .with(|registry| {
            with_registered(registry, id, "Intl.NumberFormat", |formatter| {
                format_range_to_parts_value(formatter, start, end)
            })
        })?
        .map_err(to_js_error)?;
    let mut values = Vec::with_capacity(parts.len());
    for part in parts {
        values.push(make_range_part(
            vm,
            &part.part_type,
            &part.value,
            &part.source,
        )?);
    }
    super::js_support::make_array(vm, values)
}

fn required_range_argument(
    vm: &mut Vm,
    argument: Option<&Value>,
    name: &str,
) -> Result<MathematicalValue, JsError> {
    match argument {
        None | Some(Value::Undefined) => Err(JsError::type_error(format!(
            "Intl.NumberFormat formatRange requires {name} argument"
        ))),
        Some(value) => to_intl_mathematical_value(vm, value),
    }
}

/// Exact mathematical values whose conversion to `f64` is lossless take the
/// existing `f64` service entry points; a precision-losing endpoint is
/// formatted through the exact decimal-string range helpers.
fn mathematical_as_f64(value: &MathematicalValue) -> Option<f64> {
    match value {
        MathematicalValue::Float(number) => Some(*number),
        MathematicalValue::Exact(canonical) => exact_decimal_as_lossless_f64(canonical),
    }
}

fn format_range_value(
    formatter: &NumberFormat,
    start: MathematicalValue,
    end: MathematicalValue,
) -> Result<String, IntlError> {
    if let (Some(start), Some(end)) = (mathematical_as_f64(&start), mathematical_as_f64(&end)) {
        return formatter.format_range(start, end);
    }
    let start = range_endpoint_string(start)?;
    let end = range_endpoint_string(end)?;
    formatter.format_range_str(&start, &end)
}

fn format_range_to_parts_value(
    formatter: &NumberFormat,
    start: MathematicalValue,
    end: MathematicalValue,
) -> Result<Vec<NumberRangePart>, IntlError> {
    if let (Some(start), Some(end)) = (mathematical_as_f64(&start), mathematical_as_f64(&end)) {
        return formatter.format_range_to_parts(start, end);
    }
    let start = range_endpoint_string(start)?;
    let end = range_endpoint_string(end)?;
    formatter.format_range_to_parts_str(&start, &end)
}

fn range_endpoint_string(value: MathematicalValue) -> Result<String, IntlError> {
    match value {
        MathematicalValue::Exact(canonical) => Ok(canonical),
        MathematicalValue::Float(number) => float_decimal_string(number),
    }
}

/// Canonical decimal spelling of a finite `f64` endpoint for the exact
/// decimal-string range helpers: the shortest `Number::toString` decimal,
/// expanded to plain notation (`-0` keeps its negative sign).
fn float_decimal_string(number: f64) -> Result<String, IntlError> {
    if number.is_nan() {
        return Err(IntlError::InvalidValue(
            "startRange/endRange must not be NaN".into(),
        ));
    }
    if number.is_infinite() {
        return Err(IntlError::Unsupported(UnsupportedReason::FormatRange));
    }
    if number == 0.0 {
        return Ok(if number.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        });
    }
    let text = numeric::to_string(number);
    if let Ok(MathematicalValue::Exact(canonical)) = parse_intl_numeric_string(&text) {
        return Ok(canonical);
    }
    unreachable!("finite f64 decimal string must canonicalize to an exact decimal");
}

fn make_range_part(
    vm: &mut Vm,
    part_type: &str,
    value: &str,
    source: &str,
) -> Result<Value, JsError> {
    let prototype = vm.realm_object_prototype();
    let object = JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("type"),
            Value::String(JsString::from_str(part_type)),
        )?;
        borrowed.set(
            PropertyKey::from_str("value"),
            Value::String(JsString::from_str(value)),
        )?;
        borrowed.set(
            PropertyKey::from_str("source"),
            Value::String(JsString::from_str(source)),
        )?;
    }
    Ok(Value::Object(object))
}

pub(crate) fn number_format_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot_legacy(vm, this, "Intl.NumberFormat")?;
    let options = NUMBER_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.NumberFormat", |formatter| {
            formatter.options().clone()
        })
    })?;
    let prototype = vm.realm_object_prototype();
    let object = JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        set_string(&mut borrowed, "locale", &options.locale)?;
        set_string(
            &mut borrowed,
            "numberingSystem",
            if options.numbering_system.is_empty() {
                "latn"
            } else {
                &options.numbering_system
            },
        )?;
        set_string(
            &mut borrowed,
            "style",
            match options.style {
                NumberFormatStyle::Decimal => "decimal",
                NumberFormatStyle::Percent => "percent",
                NumberFormatStyle::Currency => "currency",
                NumberFormatStyle::Unit => "unit",
            },
        )?;
        if options.style == NumberFormatStyle::Currency {
            if let Some(currency) = &options.currency {
                set_string(&mut borrowed, "currency", &currency.to_ascii_uppercase())?;
            }
            set_string(
                &mut borrowed,
                "currencyDisplay",
                match options.currency_display {
                    CurrencyDisplay::Symbol => "symbol",
                    CurrencyDisplay::NarrowSymbol => "narrowSymbol",
                    CurrencyDisplay::Code => "code",
                    CurrencyDisplay::Name => "name",
                },
            )?;
            set_string(
                &mut borrowed,
                "currencySign",
                match options.currency_sign {
                    CurrencySign::Standard => "standard",
                    CurrencySign::Accounting => "accounting",
                },
            )?;
        }
        if options.style == NumberFormatStyle::Unit {
            if let Some(unit) = &options.unit {
                set_string(&mut borrowed, "unit", unit)?;
            }
            set_string(
                &mut borrowed,
                "unitDisplay",
                match options.unit_display {
                    UnitDisplay::Short => "short",
                    UnitDisplay::Narrow => "narrow",
                    UnitDisplay::Long => "long",
                },
            )?;
        }
        set_number(
            &mut borrowed,
            "minimumIntegerDigits",
            f64::from(options.minimum_integer_digits.unwrap_or(1)),
        )?;
        if let Some(value) = options.minimum_fraction_digits {
            set_number(&mut borrowed, "minimumFractionDigits", f64::from(value))?;
        }
        if let Some(value) = options.maximum_fraction_digits {
            set_number(&mut borrowed, "maximumFractionDigits", f64::from(value))?;
        }
        if let Some(value) = options.minimum_significant_digits {
            set_number(&mut borrowed, "minimumSignificantDigits", f64::from(value))?;
        }
        if let Some(value) = options.maximum_significant_digits {
            set_number(&mut borrowed, "maximumSignificantDigits", f64::from(value))?;
        }
        if options.use_grouping_is_false || options.use_grouping == NumberUseGrouping::Never {
            borrowed.set(PropertyKey::from_str("useGrouping"), Value::Boolean(false))?;
        } else {
            set_string(
                &mut borrowed,
                "useGrouping",
                match options.use_grouping {
                    NumberUseGrouping::Auto => "auto",
                    NumberUseGrouping::Always => "always",
                    NumberUseGrouping::Min2 => "min2",
                    NumberUseGrouping::Never => "auto",
                },
            )?;
        }
        let notation_string = match options.notation {
            NumberNotation::Standard => "standard",
            NumberNotation::Scientific => "scientific",
            NumberNotation::Engineering => "engineering",
            NumberNotation::CompactShort | NumberNotation::CompactLong => "compact",
        };
        set_string(&mut borrowed, "notation", notation_string)?;
        if matches!(
            options.notation,
            NumberNotation::CompactShort | NumberNotation::CompactLong
        ) {
            set_string(&mut borrowed, "compactDisplay", &options.compact_display)?;
        }
        set_string(
            &mut borrowed,
            "signDisplay",
            match options.sign_display {
                SignDisplay::Auto => "auto",
                SignDisplay::Never => "never",
                SignDisplay::Always => "always",
                SignDisplay::ExceptZero => "exceptZero",
                SignDisplay::Negative => "negative",
            },
        )?;
        set_number(
            &mut borrowed,
            "roundingIncrement",
            f64::from(options.rounding_increment),
        )?;
        set_string(
            &mut borrowed,
            "roundingMode",
            match options.rounding_mode {
                RoundingMode::Ceil => "ceil",
                RoundingMode::Floor => "floor",
                RoundingMode::Expand => "expand",
                RoundingMode::Trunc => "trunc",
                RoundingMode::HalfCeil => "halfCeil",
                RoundingMode::HalfFloor => "halfFloor",
                RoundingMode::HalfExpand => "halfExpand",
                RoundingMode::HalfTrunc => "halfTrunc",
                RoundingMode::HalfEven => "halfEven",
            },
        )?;
        set_string(
            &mut borrowed,
            "roundingPriority",
            if options.rounding_priority.is_empty() {
                "auto"
            } else {
                &options.rounding_priority
            },
        )?;
        set_string(
            &mut borrowed,
            "trailingZeroDisplay",
            if options.trailing_zero_display.is_empty() {
                "auto"
            } else {
                &options.trailing_zero_display
            },
        )?;
    }
    Ok(Value::Object(object))
}

fn set_string(object: &mut crate::object::JsObject, key: &str, value: &str) -> Result<(), JsError> {
    object.set(
        PropertyKey::from_str(key),
        Value::String(JsString::from_str(value)),
    )
}

fn set_number(object: &mut crate::object::JsObject, key: &str, value: f64) -> Result<(), JsError> {
    object.set(PropertyKey::from_str(key), Value::Number(value))
}
