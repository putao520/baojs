use super::*;

impl Compiler {
    pub(super) fn name_constant(&mut self, name: &str) -> Result<u32, CompileError> {
        Ok(self.state()?.string_constant(name.encode_utf16().collect()))
    }

    pub(super) fn string_constant(&mut self, units: Vec<u16>) -> Result<u32, CompileError> {
        Ok(self.state()?.string_constant(units))
    }

    pub(super) fn number_constant(&mut self, value: f64) -> Result<u32, CompileError> {
        Ok(self.state()?.push_constant(Constant::Number(value)))
    }

    /// @trace REQ-PURE-015 lowers a BigInt literal into the constant pool.
    /// The lexer contract (E6c) is the full source spelling of the digits: an
    /// optional radix prefix (`0x`/`0o`/`0b`, either case) plus numeric
    /// separators. The value is parsed here (never guessed from a bare digit
    /// run), stored as base-2^32 limbs, and deduplicated by canonical decimal
    /// text. A literal is never signed — unary minus is a runtime operation.
    pub(super) fn bigint_constant(&mut self, raw: &str) -> Result<u32, CompileError> {
        let digits: String = raw.chars().filter(|character| *character != '_').collect();
        let (radix, body) = if let Some(rest) = digits
            .strip_prefix("0x")
            .or_else(|| digits.strip_prefix("0X"))
        {
            (16, rest)
        } else if let Some(rest) = digits
            .strip_prefix("0o")
            .or_else(|| digits.strip_prefix("0O"))
        {
            (8, rest)
        } else if let Some(rest) = digits
            .strip_prefix("0b")
            .or_else(|| digits.strip_prefix("0B"))
        {
            (2, rest)
        } else {
            (10, digits.as_str())
        };
        let value = BigInt::parse_bytes(body.as_bytes(), radix).ok_or_else(|| {
            CompileError::internal(format!(
                "invalid BigInt literal `{raw}` (lexer raw text is not a valid radix-{radix} digit run)"
            ))
        })?;
        if value.sign() == Sign::Minus {
            return Err(CompileError::internal(
                "BigInt literal carries a sign; the lexer conveys digits only",
            ));
        }
        let decimal = value.to_str_radix(10);
        let state = self.state()?;
        if let Some(index) = state.bigint_constants.get(&decimal) {
            return Ok(*index);
        }
        let (_, limbs) = value.to_u32_digits();
        let index = state.push_constant(Constant::BigInt(limbs));
        state.bigint_constants.insert(decimal, index);
        Ok(index)
    }
}

/// @trace REQ-PURE-015 cooks a template literal's raw text (the characters
/// between the backticks) into its UTF-16 code units. Untagged templates were
/// already validated by the lexer, so any malformed escape here is an engine
/// invariant break rather than a program error.
pub(super) fn cook_template_literal(inner: &str) -> Result<Vec<u16>, String> {
    let mut units = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let Some(escaped) = chars.next() else {
                    return Err("trailing backslash in a template literal".to_owned());
                };
                match escaped {
                    '\n' | '\u{2028}' | '\u{2029}' => {}
                    '\r' => {
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                    }
                    'b' => units.push(0x08),
                    'f' => units.push(0x0c),
                    'n' => units.push(0x0a),
                    'r' => units.push(0x0d),
                    't' => units.push(0x09),
                    'v' => units.push(0x0b),
                    '0' if !matches!(chars.peek(), Some(c) if c.is_ascii_digit()) => {
                        units.push(0x00)
                    }
                    'x' => {
                        let mut value = 0u16;
                        for _ in 0..2 {
                            let Some(digit) = chars.next().and_then(|c| c.to_digit(16)) else {
                                return Err("invalid \\x escape in a template literal".to_owned());
                            };
                            value = value * 16 + digit as u16;
                        }
                        units.push(value);
                    }
                    'u' => {
                        let escaped_units = cook_unicode_escape(&mut chars)?;
                        units.extend(escaped_units);
                    }
                    other => push_char_units(&mut units, other),
                }
            }
            '\r' => {
                // A `\r\n` pair is one line terminator; raw CR is normalised.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                units.push(0x0a);
            }
            other => push_char_units(&mut units, other),
        }
    }
    Ok(units)
}

pub(super) fn cook_unicode_escape(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Result<Vec<u16>, String> {
    if chars.peek() == Some(&'{') {
        chars.next();
        let mut value = 0u32;
        let mut any = false;
        while let Some(ch) = chars.peek().copied() {
            if ch == '}' {
                break;
            }
            let Some(digit) = ch.to_digit(16) else {
                return Err("invalid unicode escape in a template literal".to_owned());
            };
            any = true;
            value = value.saturating_mul(16).saturating_add(digit);
            chars.next();
        }
        if !any || chars.next() != Some('}') || value > 0x10ffff {
            return Err("invalid unicode escape in a template literal".to_owned());
        }
        let mut units = Vec::new();
        push_codepoint_units(&mut units, value);
        return Ok(units);
    }
    let mut value = 0u16;
    for _ in 0..4 {
        let Some(digit) = chars.next().and_then(|c| c.to_digit(16)) else {
            return Err("invalid unicode escape in a template literal".to_owned());
        };
        value = value * 16 + digit as u16;
    }
    Ok(vec![value])
}

pub(super) fn push_codepoint_units(units: &mut Vec<u16>, value: u32) {
    if value >= 0x10000 {
        let v = value - 0x10000;
        units.push(u16::try_from(0xd800 + (v >> 10)).unwrap_or(0));
        units.push(u16::try_from(0xdc00 + (v & 0x3ff)).unwrap_or(0));
    } else {
        units.push(u16::try_from(value).unwrap_or(0));
    }
}

pub(super) fn push_char_units(units: &mut Vec<u16>, ch: char) {
    push_codepoint_units(units, u32::from(ch));
}

/// @trace REQ-PURE-015 the cooked value of one tagged-template chunk. A chunk
/// that contains a NotEscapeSequence has an `undefined` cooked value
/// (ECMA-262 12.8.6 TemplateLiteral, TV static semantics), so the scan
/// rejects (`None`) instead of guessing a decoded string. The scan mirrors the
/// lexer's NotEscapeSequence rules with the one specified exception: `\0` not
/// followed by a decimal digit is a valid NUL escape, while a legacy octal
/// digit sequence (`\1`..`\9`, `\0` followed by a digit), a `\x` with fewer
/// than two hex digits, or a `\u` that fails the Unicode escape grammar make
/// the whole chunk cook to `undefined`.
pub(super) fn cook_tagged_quasi(inner: &str) -> Option<Vec<u16>> {
    let mut units = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let escaped = chars.next()?;
                match escaped {
                    '0' if !matches!(chars.peek(), Some(c) if c.is_ascii_digit()) => {
                        units.push(0x00)
                    }
                    '0'..='9' => return None,
                    '\n' | '\u{2028}' | '\u{2029}' => {}
                    '\r' => {
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                    }
                    'b' => units.push(0x08),
                    'f' => units.push(0x0c),
                    'n' => units.push(0x0a),
                    'r' => units.push(0x0d),
                    't' => units.push(0x09),
                    'v' => units.push(0x0b),
                    'x' => {
                        let mut value = 0u16;
                        for _ in 0..2 {
                            let digit = chars.next().and_then(|c| c.to_digit(16))?;
                            value = value * 16 + u16::try_from(digit).ok()?;
                        }
                        units.push(value);
                    }
                    'u' => {
                        let escaped_units = cook_unicode_escape(&mut chars).ok()?;
                        units.extend(escaped_units);
                    }
                    other => push_char_units(&mut units, other),
                }
            }
            '\r' => {
                // A `\r\n` pair is one line terminator; raw CR is normalised.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                units.push(0x0a);
            }
            other => push_char_units(&mut units, other),
        }
    }
    Some(units)
}

/// @trace REQ-PURE-015 the raw value of one tagged-template chunk: the source
/// text with only the LineTerminatorSequence normalisation applied (a `\r\n`
/// pair and a bare `\r` become a single `<LF>`, ECMA-262 12.8.6 TRV), and no
/// escape decoding. A chunk is stored by the lexer as its exact source text,
/// so this is a pure normalisation pass.
pub(super) fn template_raw_value(inner: &str) -> Vec<u16> {
    let mut units = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                units.push(0x0a);
            }
            other => push_char_units(&mut units, other),
        }
    }
    units
}
