//! @trace REQ-PURE-013
//! Hand-written ECMAScript lexer for the P1 grammar. It produces tokens with
//! spans and the `newline_before` flag that ASI and restricted productions
//! need. Regular expression bodies are re-lexed on parser demand because the
//! `/` token is context dependent.

use super::span::{Position, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexError {
    pub message: String,
    pub line: u32,
}

impl LexError {
    fn new(message: impl Into<String>, line: u32) -> Self {
        Self {
            message: message.into(),
            line,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyword {
    Var,
    Const,
    Function,
    Return,
    If,
    Else,
    While,
    Do,
    For,
    In,
    InstanceOf,
    New,
    Delete,
    TypeOf,
    Void,
    This,
    Super,
    Class,
    Extends,
    Switch,
    Case,
    Default,
    Throw,
    Try,
    Catch,
    Finally,
    With,
    Break,
    Continue,
    Debugger,
    Import,
    Export,
    Enum,
    Null,
    True,
    False,
    Let,
}

impl Keyword {
    pub fn text(self) -> &'static str {
        match self {
            Self::Var => "var",
            Self::Const => "const",
            Self::Function => "function",
            Self::Return => "return",
            Self::If => "if",
            Self::Else => "else",
            Self::While => "while",
            Self::Do => "do",
            Self::For => "for",
            Self::In => "in",
            Self::InstanceOf => "instanceof",
            Self::New => "new",
            Self::Delete => "delete",
            Self::TypeOf => "typeof",
            Self::Void => "void",
            Self::This => "this",
            Self::Super => "super",
            Self::Class => "class",
            Self::Extends => "extends",
            Self::Switch => "switch",
            Self::Case => "case",
            Self::Default => "default",
            Self::Throw => "throw",
            Self::Try => "try",
            Self::Catch => "catch",
            Self::Finally => "finally",
            Self::With => "with",
            Self::Break => "break",
            Self::Continue => "continue",
            Self::Debugger => "debugger",
            Self::Import => "import",
            Self::Export => "export",
            Self::Enum => "enum",
            Self::Null => "null",
            Self::True => "true",
            Self::False => "false",
            Self::Let => "let",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Punct {
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Semicolon,
    Comma,
    Dot,
    Question,
    Colon,
    Arrow,
    Ellipsis,
    OptionalChain,
    Eq,
    EqEq,
    EqEqEq,
    NotEq,
    NotEqEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    PlusPlus,
    MinusMinus,
    Shl,
    Shr,
    UShr,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Bang,
    AmpAmp,
    PipePipe,
    QuestionQuestion,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    StarStarEq,
    ShlEq,
    ShrEq,
    UShrEq,
    AmpEq,
    PipeEq,
    CaretEq,
    AmpAmpEq,
    PipePipeEq,
    QuestionQuestionEq,
    Hash,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    Ident(String),
    /// @trace REQ-PURE-015 an identifier spelled with Unicode escapes. It is a
    /// plain identifier everywhere except the contexts whose grammar names a
    /// specific unescaped token (`new.target`, `import.meta`, contextual
    /// keywords such as `async`/`get`/`set`/`of`/`using`).
    EscapedIdent(String),
    Keyword(Keyword),
    Number {
        value: f64,
        legacy: bool,
    },
    /// @trace REQ-PURE-015 a BigInt literal's source text without the trailing
    /// `n`. Radix literals keep their (lowercased) `0x`/`0o`/`0b` prefix;
    /// decimal literals carry bare digits. Numeric separators are stripped.
    BigInt(String),
    String {
        units: Vec<u16>,
        has_escape: bool,
        legacy: bool,
    },
    Template {
        /// @trace REQ-PURE-015 the raw literal chunks between backticks and
        /// `${…}` substitutions, in source order (escapes still raw).
        quasis: Vec<String>,
        /// @trace REQ-PURE-015 the span of each `${…}` substitution, covering
        /// the opening `${` through the matching `}`. The parser re-enters the
        /// source at these spans to parse the substitution expressions.
        substitutions: Vec<Span>,
        /// @trace REQ-PURE-015 a template whose literal portion contains a
        /// NotEscapeSequence. Untagged templates reject these; tagged
        /// templates keep them with an undefined cooked value.
        invalid_escape: bool,
    },
    RegExp {
        pattern: String,
        flags: String,
    },
    PrivateName(String),
    Punct(Punct),
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub newline_before: bool,
}

impl Token {
    pub fn is_punct(&self, punct: Punct) -> bool {
        self.kind == TokenKind::Punct(punct)
    }

    pub fn is_keyword(&self, keyword: Keyword) -> bool {
        self.kind == TokenKind::Keyword(keyword)
    }
}

#[derive(Clone)]
pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    line: u32,
    column: u32,
    pending_newline: bool,
    /// @trace REQ-BAOJS-041 the parser's current async/generator grammar
    /// context. It drives the substitution scanner's `await`/`yield` lexical
    /// goal so a following `/` is re-scanned as a regular expression literal
    /// inside async/generator code but stays division for identifier uses.
    in_async: bool,
    in_generator: bool,
}

pub type LexResult<T> = Result<T, LexError>;

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            line: 1,
            column: 1,
            pending_newline: false,
            in_async: false,
            in_generator: false,
        }
    }

    /// @trace REQ-BAOJS-041 synchronises the parser's enclosing async/generator
    /// context into the lexer before it scans the next token.
    pub fn set_function_context(&mut self, in_async: bool, in_generator: bool) {
        self.in_async = in_async;
        self.in_generator = in_generator;
    }

    pub fn function_context(&self) -> (bool, bool) {
        (self.in_async, self.in_generator)
    }

    fn position(&self) -> Position {
        Position::new(self.line, self.column, self.pos as u32)
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.src[self.pos..].chars().nth(offset)
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        match ch {
            '\n' => {
                // A `\r\n` pair counts as one line terminator; the `\r` already
                // advanced the line counter.
                if !self.src[..self.pos].ends_with("\r\n") {
                    self.line += 1;
                }
                self.column = 1;
            }
            '\r' | '\u{2028}' | '\u{2029}' => {
                self.line += 1;
                self.column = 1;
            }
            _ => self.column += 1,
        }
        Some(ch)
    }

    fn bump_n(&mut self, count: usize) {
        for _ in 0..count {
            self.bump();
        }
    }

    /// Restores the cursor to a recorded position. Used by the parser to
    /// re-scan `/.../` as a regular expression token.
    pub fn reset_to(&mut self, position: Position) {
        self.pos = position.byte_index as usize;
        self.line = position.line;
        self.column = position.column;
        self.pending_newline = false;
    }

    fn skip_trivia(&mut self) -> LexResult<()> {
        loop {
            match self.peek() {
                Some(ch)
                    if matches!(ch, ' ' | '\t' | '\u{0b}' | '\u{0c}' | '\u{feff}' | '\u{a0}') =>
                {
                    self.bump();
                }
                Some(ch) if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') => {
                    self.pending_newline = true;
                    self.bump();
                }
                // ECMAScript WhiteSpace is the explicit list above plus the
                // Unicode Zs category. Rust's `is_whitespace` additionally
                // covers U+0085 (NEL), which is not WhiteSpace in ECMAScript,
                // so it must stay an error character. @trace REQ-PURE-015
                Some(ch) if ch.is_whitespace() && ch != '\u{0085}' => {
                    self.bump();
                }
                Some('/') => match self.peek_at(1) {
                    Some('/') => {
                        self.bump_n(2);
                        while let Some(ch) = self.peek() {
                            if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                                break;
                            }
                            self.bump();
                        }
                    }
                    Some('*') => {
                        let start_line = self.line;
                        self.bump_n(2);
                        let mut closed = false;
                        while let Some(ch) = self.bump() {
                            if ch == '*' && self.peek() == Some('/') {
                                self.bump();
                                closed = true;
                                break;
                            }
                            if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                                self.pending_newline = true;
                            }
                        }
                        if !closed {
                            return Err(LexError::new("unterminated block comment", start_line));
                        }
                    }
                    _ => break,
                },
                Some('#') if self.pos == 0 && self.peek_at(1) == Some('!') => {
                    self.bump_n(2);
                    while let Some(ch) = self.peek() {
                        if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                            break;
                        }
                        self.bump();
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    pub fn next_token(&mut self) -> LexResult<Token> {
        self.skip_trivia()?;
        let newline_before = std::mem::take(&mut self.pending_newline);
        let start = self.position();
        let kind = self.scan_token()?;
        let end = self.position();
        Ok(Token {
            kind,
            span: Span::new(start, end),
            newline_before,
        })
    }

    fn scan_token(&mut self) -> LexResult<TokenKind> {
        let Some(ch) = self.peek() else {
            return Ok(TokenKind::Eof);
        };
        match ch {
            '0'..='9' => self.scan_number(),
            '.' => {
                if matches!(self.peek_at(1), Some('0'..='9')) {
                    self.scan_number()
                } else {
                    self.scan_punct()
                }
            }
            '\'' | '"' => self.scan_string(ch),
            '`' => self.scan_template(),
            '#' => {
                self.bump();
                let (name, _escaped) = self.scan_identifier_word()?;
                if name.is_empty() {
                    return Err(LexError::new(
                        "expected a private name after '#'",
                        self.line,
                    ));
                }
                Ok(TokenKind::PrivateName(name))
            }
            ch if is_identifier_start(ch) => {
                let (word, escaped) = self.scan_identifier_word()?;
                // @trace REQ-PURE-015 an escaped spelling of a ReservedWord is
                // not lexed as a keyword: it flows as `EscapedIdent` and the
                // parser decides keyword-ness positionally. Blanket rejection
                // here would also kill valid IdentifierName uses (property
                // names, member access), so the check is removed. NOTE: the
                // parser's existing position gates cover contextual keywords
                // (async/get/set/of/using/await/yield/let) and strict-mode
                // reserved words; they do NOT cover sloppy-mode ReservedWord
                // spellings in Identifier / BindingIdentifier positions — that
                // gap is reported to the Commander (see 6a-E1 report).
                Ok(self.ident_or_keyword(word, escaped))
            }
            '\\' => {
                // Unicode escape starting an identifier.
                let (word, _escaped) = self.scan_identifier_word()?;
                if word.is_empty() {
                    return Err(LexError::new("unexpected '\\'", self.line));
                }
                // @trace REQ-PURE-015 EscapedIdent flows here; keyword-ness is
                // decided by the parser's position-level gates, not by the lexer.
                Ok(TokenKind::EscapedIdent(word))
            }
            _ => self.scan_punct(),
        }
    }

    fn ident_or_keyword(&self, word: String, escaped: bool) -> TokenKind {
        if escaped {
            return TokenKind::EscapedIdent(word);
        }
        match keyword_for(&word) {
            Some(keyword) => TokenKind::Keyword(keyword),
            None => TokenKind::Ident(word),
        }
    }

    /// @trace REQ-PURE-015 `\uXXXX` / `\u{...}` inside a template cooked
    /// value.

    /// @trace REQ-PURE-015 scanning a template literal. Escape sequences are
    /// validated in place; a NotEscapeSequence marks the token
    /// `invalid_escape` instead of erroring so tagged templates can carry it.
    /// Each `${…}` substitution's span is recorded so the parser can re-enter
    /// the source and parse the substitution expression.
    fn scan_template(&mut self) -> LexResult<TokenKind> {
        let start_line = self.line;
        self.bump(); // backtick
        let mut invalid_escape = false;
        let mut quasis: Vec<String> = Vec::new();
        let mut substitutions = Vec::new();
        let mut quasi_start = self.pos;
        loop {
            let Some(ch) = self.peek() else {
                return Err(LexError::new("unterminated template literal", start_line));
            };
            match ch {
                '`' => {
                    quasis.push(self.src[quasi_start..self.pos].to_owned());
                    self.bump();
                    break;
                }
                '\\' => {
                    self.bump();
                    match self.peek() {
                        None => {
                            return Err(LexError::new("unterminated template literal", start_line));
                        }
                        // @trace REQ-PURE-015 NotEscapeSequence in a template
                        // cooked value: legacy octal digits, 8/9, truncated
                        // \x or \u escapes, out-of-range \u{}.
                        Some('0'..='9') => {
                            invalid_escape = true;
                            self.bump();
                        }
                        Some('x') => {
                            self.bump();
                            for _ in 0..2 {
                                if self.peek().and_then(|c| c.to_digit(16)).is_none() {
                                    invalid_escape = true;
                                    break;
                                }
                                self.bump();
                            }
                        }
                        Some('u') => {
                            self.bump();
                            if self.scan_template_unicode_escape(start_line).is_err() {
                                invalid_escape = true;
                            }
                        }
                        Some(_) => {
                            self.bump();
                        }
                    }
                }
                '$' if self.peek_at(1) == Some('{') => {
                    // Close the current literal chunk before the `${` and
                    // record the substitution span covering the opening `${`
                    // through the matching `}`. `scan_template_substitution`
                    // leaves the cursor just past the closing `}`.
                    let open = self.position();
                    quasis.push(self.src[quasi_start..self.pos].to_owned());
                    self.bump_n(2);
                    self.scan_template_substitution(start_line)?;
                    substitutions.push(Span::new(open, self.position()));
                    quasi_start = self.pos;
                }
                _ => {
                    self.bump();
                }
            }
        }
        Ok(TokenKind::Template {
            quasis,
            substitutions,
            invalid_escape,
        })
    }

    /// @trace REQ-PURE-015 \uXXXX / \u{...} inside a template cooked value.
    /// The `{...}` form must be complete: digits then `}` with a value inside
    /// the Unicode code point range. `Err` marks a NotEscapeSequence.
    fn scan_template_unicode_escape(&mut self, start_line: u32) -> LexResult<()> {
        if self.peek() == Some('{') {
            self.bump();
            let mut value = 0u32;
            let mut any = false;
            while let Some(ch) = self.peek() {
                if ch == '}' {
                    break;
                }
                let Some(digit) = ch.to_digit(16) else {
                    return Err(LexError::new("invalid unicode escape", start_line));
                };
                any = true;
                value = value.saturating_mul(16).saturating_add(digit);
                self.bump();
            }
            if !any || self.peek() != Some('}') || value > 0x10ffff {
                return Err(LexError::new("invalid unicode escape", start_line));
            }
            self.bump();
            return Ok(());
        }
        for _ in 0..4 {
            if self.peek().and_then(|c| c.to_digit(16)).is_none() {
                return Err(LexError::new("invalid unicode escape", start_line));
            }
            self.bump();
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 scans an identifier word and reports whether any
    /// Unicode escape was used. The caller distinguishes a plain `Ident`
    /// (which may become a keyword) from an `EscapedIdent` (which may not).
    fn scan_identifier_word(&mut self) -> LexResult<(String, bool)> {
        let mut word = String::new();
        let mut first = true;
        let mut escaped = false;
        loop {
            let Some(ch) = self.peek() else { break };
            if ch == '\\' {
                // `\uXXXX` / `\u{...}` escape inside an identifier.
                if self.peek_at(1) != Some('u') {
                    if first {
                        return Err(LexError::new("unexpected '\\'", self.line));
                    }
                    break;
                }
                self.bump_n(2);
                let units = self.scan_unicode_escape()?;
                let decoded = if units.len() == 1 {
                    char::from_u32(u32::from(units[0]))
                        .ok_or_else(|| LexError::new("invalid identifier escape", self.line))?
                } else {
                    return Err(LexError::new("invalid identifier escape", self.line));
                };
                let ok = if first {
                    is_identifier_start(decoded)
                } else {
                    is_identifier_continue(decoded)
                };
                if !ok {
                    return Err(LexError::new("invalid identifier escape", self.line));
                }
                word.push(decoded);
                escaped = true;
                first = false;
                continue;
            }
            let ok = if first {
                is_identifier_start(ch)
            } else {
                is_identifier_continue(ch)
            };
            if !ok {
                break;
            }
            word.push(ch);
            self.bump();
            first = false;
        }
        Ok((word, escaped))
    }

    fn scan_number(&mut self) -> LexResult<TokenKind> {
        let first = self.peek().unwrap();
        if first == '0' {
            if let Some(second) = self.peek_at(1) {
                let radix = match second {
                    'x' | 'X' => Some(16),
                    'o' | 'O' => Some(8),
                    'b' | 'B' => Some(2),
                    _ => None,
                };
                if let Some(radix) = radix {
                    // @trace REQ-PURE-015 keep the radix marker so the BigInt
                    // token can carry the full literal text (`0x`/`0o`/`0b`);
                    // the compiler dispatches radix parsing on that prefix.
                    let marker = second.to_ascii_lowercase();
                    self.bump_n(2);
                    return self.scan_radix_number(radix, marker);
                }
            }
        }
        // A leading zero may not be followed by a numeric separator.
        if first == '0' && self.peek_at(1) == Some('_') {
            return Err(LexError::new(
                "numeric separator not allowed after a leading zero",
                self.line,
            ));
        }
        // Legacy octal / non-octal decimal integer literal.
        if first == '0' {
            if matches!(self.peek_at(1), Some('0'..='9')) {
                let mut digits = String::new();
                while let Some(ch) = self.peek() {
                    if ch.is_ascii_digit() {
                        digits.push(ch);
                        self.bump();
                    } else {
                        break;
                    }
                }
                let mut octal = true;
                for ch in digits.chars() {
                    if ch > '7' {
                        octal = false;
                    }
                }
                if self.peek() == Some('_') {
                    return Err(LexError::new(
                        "numeric separator not allowed in a legacy integer literal",
                        self.line,
                    ));
                }
                if self.peek() == Some('.') || matches!(self.peek(), Some('e' | 'E')) {
                    // A leading-zero decimal is a legacy form; strict code
                    // rejects it like the legacy octal form.
                    return self.scan_decimal_remainder(digits, true);
                }
                if self.peek() == Some('n') {
                    return Err(LexError::new("invalid BigInt literal", self.line));
                }
                let value = if octal {
                    let mut value = 0f64;
                    for ch in digits.chars() {
                        value = value * 8.0 + f64::from(ch.to_digit(8).unwrap());
                    }
                    value
                } else {
                    digits.parse::<f64>().unwrap_or(f64::NAN)
                };
                return Ok(TokenKind::Number {
                    value,
                    legacy: true,
                });
            }
        }
        self.scan_decimal_remainder(String::new(), false)
    }

    fn scan_decimal_remainder(&mut self, mut raw: String, legacy: bool) -> LexResult<TokenKind> {
        let start_line = self.line;
        let mut has_dot = raw.contains('.');
        let mut has_exp = raw.contains('e');
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                raw.push(ch);
                self.bump();
                continue;
            }
            if ch == '_' {
                // Numeric separators between two digits only. A separator
                // may not touch a leading zero (`0_1`): the legacy leading
                // zero form has no separator grammar. @trace REQ-PURE-015
                let prev_digit = raw.chars().last().is_some_and(|c| c.is_ascii_digit());
                let next_digit = matches!(self.peek_at(1), Some('0'..='9'));
                if !prev_digit || !next_digit || raw == "0" {
                    return Err(LexError::new("invalid numeric separator", start_line));
                }
                self.bump();
                continue;
            }
            if ch == '.' && !has_dot && !has_exp {
                has_dot = true;
                raw.push('.');
                self.bump();
                continue;
            }
            if matches!(ch, 'e' | 'E') && !has_exp {
                has_exp = true;
                raw.push('e');
                self.bump();
                if matches!(self.peek(), Some('+' | '-')) {
                    let sign = self.bump().unwrap();
                    raw.push(sign);
                }
                if !matches!(self.peek(), Some('0'..='9')) {
                    return Err(LexError::new("missing exponent digits", start_line));
                }
                continue;
            }
            break;
        }
        if raw.is_empty() {
            return Err(LexError::new("expected a number", start_line));
        }
        if self.peek() == Some('n') {
            if has_dot || has_exp || legacy {
                return Err(LexError::new("invalid BigInt literal", start_line));
            }
            self.bump();
            return Ok(TokenKind::BigInt(raw));
        }
        if matches!(self.peek(), Some(ch) if is_identifier_start(ch)) {
            return Err(LexError::new(
                "identifier starts immediately after numeric literal",
                start_line,
            ));
        }
        let value = parse_decimal_literal(&raw);
        Ok(TokenKind::Number { value, legacy })
    }

    /// @trace REQ-PURE-015 scans a `0x`/`0o`/`0b` integer literal. `marker`
    /// is the lowercased radix prefix character (`x`/`o`/`b`); a BigInt form
    /// carries the full literal text including that prefix in its token, so
    /// the compiler can reconstruct the radix (E6b 衔接契约：`BigInt(String)`
    /// 的字符串带 `0x`/`0o`/`0b` 前缀时按该基数解析，无前缀 = 十进制).
    fn scan_radix_number(&mut self, radix: u32, marker: char) -> LexResult<TokenKind> {
        let start_line = self.line;
        let mut raw = String::new();
        let mut value = 0f64;
        while let Some(ch) = self.peek() {
            if ch == '_' {
                let prev_digit = raw.chars().last().is_some_and(|c| c.is_digit(radix));
                let next_digit = self.peek_at(1).is_some_and(|c| c.is_digit(radix));
                if !prev_digit || !next_digit {
                    return Err(LexError::new("invalid numeric separator", start_line));
                }
                self.bump();
                continue;
            }
            let Some(digit) = ch.to_digit(radix) else {
                break;
            };
            raw.push(ch);
            value = value * f64::from(radix) + f64::from(digit);
            self.bump();
        }
        if raw.is_empty() {
            return Err(LexError::new(
                "missing digits in numeric literal",
                start_line,
            ));
        }
        if self.peek() == Some('n') {
            self.bump();
            // Numeric separators stay out of the token text: `0x1_Fn` keeps
            // `0x1F`. The prefix + digits text is the canonical BigInt source.
            let mut text = String::from("0");
            text.push(marker);
            text.push_str(&raw);
            return Ok(TokenKind::BigInt(text));
        }
        if matches!(self.peek(), Some(ch) if is_identifier_start(ch)) {
            return Err(LexError::new(
                "identifier starts immediately after numeric literal",
                start_line,
            ));
        }
        Ok(TokenKind::Number {
            value,
            legacy: false,
        })
    }

    fn scan_string(&mut self, quote: char) -> LexResult<TokenKind> {
        let start_line = self.line;
        self.bump();
        let mut units = Vec::new();
        let mut has_escape = false;
        let mut legacy = false;
        loop {
            let Some(ch) = self.peek() else {
                return Err(LexError::new("unterminated string literal", start_line));
            };
            if ch == quote {
                self.bump();
                return Ok(TokenKind::String {
                    units,
                    has_escape,
                    legacy,
                });
            }
            // @trace REQ-PURE-015 U+2028/U+2029 are legal DoubleStringCharacter
            // / SingleStringCharacter code points (json-superset); only CR and
            // LF terminate a string literal.
            if matches!(ch, '\n' | '\r') {
                return Err(LexError::new(
                    "unescaped line terminator in string literal",
                    start_line,
                ));
            }
            if ch == '\\' {
                self.bump();
                has_escape = true;
                let Some(escaped) = self.peek() else {
                    return Err(LexError::new("unterminated string literal", start_line));
                };
                match escaped {
                    '\n' | '\r' | '\u{2028}' | '\u{2029}' => {
                        self.bump(); // line continuation
                        // @trace REQ-PURE-015 LineTerminatorSequence :: <CR> <LF>
                        // counts as one sequence: consume the LF that follows a CR.
                        if escaped == '\r' && self.peek() == Some('\n') {
                            self.bump();
                        }
                    }
                    'b' => {
                        self.bump();
                        units.push(0x08);
                    }
                    'f' => {
                        self.bump();
                        units.push(0x0c);
                    }
                    'n' => {
                        self.bump();
                        units.push(0x0a);
                    }
                    'r' => {
                        self.bump();
                        units.push(0x0d);
                    }
                    't' => {
                        self.bump();
                        units.push(0x09);
                    }
                    'v' => {
                        self.bump();
                        units.push(0x0b);
                    }
                    '0'..='7' => {
                        let first = escaped;
                        self.bump();
                        let mut value = u32::from(first) - u32::from('0');
                        let mut count = 1;
                        let max = if first <= '3' { 3 } else { 2 };
                        while count < max {
                            match self.peek() {
                                Some(d @ '0'..='7') => {
                                    value = value * 8 + (u32::from(d) - u32::from('0'));
                                    self.bump();
                                    count += 1;
                                }
                                _ => break,
                            }
                        }
                        // @trace REQ-PURE-015 `\0` [lookahead ∉ DecimalDigit] is
                        // a plain character escape valid in strict code; every
                        // other octal form is a LegacyOctalEscapeSequence
                        // (sloppy only, rejected by the parser in strict code).
                        let lone_zero_is_escape = first == '0'
                            && count == 1
                            && !matches!(self.peek(), Some(c) if c.is_ascii_digit());
                        if !lone_zero_is_escape {
                            legacy = true;
                        }
                        units.push(u16::try_from(value & 0xffff).unwrap_or(0));
                    }
                    '8' | '9' => {
                        legacy = true;
                        let ch = self.bump().unwrap();
                        units.push(u16::try_from(u32::from(ch) as u8).unwrap_or(0));
                    }
                    'x' => {
                        self.bump();
                        let mut value = 0u16;
                        for _ in 0..2 {
                            let Some(digit) = self.peek().and_then(|c| c.to_digit(16)) else {
                                return Err(LexError::new(
                                    "invalid hexadecimal escape",
                                    start_line,
                                ));
                            };
                            value = value * 16 + u16::try_from(digit).unwrap_or(0);
                            self.bump();
                        }
                        units.push(value);
                    }
                    'u' => {
                        self.bump();
                        let escaped_units = self.scan_unicode_escape()?;
                        units.extend(escaped_units);
                    }
                    other => {
                        self.bump();
                        let code = u32::from(other);
                        if code >= 0x10000 {
                            let code = code - 0x10000;
                            units.push(u16::try_from(0xd800 + (code >> 10)).unwrap_or(0));
                            units.push(u16::try_from(0xdc00 + (code & 0x3ff)).unwrap_or(0));
                        } else {
                            units.push(u16::try_from(code).unwrap_or(0));
                        }
                    }
                }
                continue;
            }
            self.bump();
            push_char_units(&mut units, ch);
        }
    }

    fn scan_unicode_escape(&mut self) -> LexResult<Vec<u16>> {
        let start_line = self.line;
        if self.peek() == Some('{') {
            self.bump();
            let mut value = 0u32;
            let mut any = false;
            while let Some(ch) = self.peek() {
                if ch == '}' {
                    break;
                }
                let Some(digit) = ch.to_digit(16) else {
                    return Err(LexError::new("invalid unicode escape", start_line));
                };
                any = true;
                value = value.saturating_mul(16).saturating_add(digit);
                self.bump();
            }
            if !any || self.peek() != Some('}') {
                return Err(LexError::new("invalid unicode escape", start_line));
            }
            self.bump();
            if value > 0x10ffff {
                return Err(LexError::new("unicode escape out of range", start_line));
            }
            if value >= 0x10000 {
                let v = value - 0x10000;
                return Ok(vec![
                    u16::try_from(0xd800 + (v >> 10)).unwrap_or(0),
                    u16::try_from(0xdc00 + (v & 0x3ff)).unwrap_or(0),
                ]);
            }
            return Ok(vec![u16::try_from(value).unwrap_or(0)]);
        }
        let mut value = 0u16;
        for _ in 0..4 {
            let Some(digit) = self.peek().and_then(|c| c.to_digit(16)) else {
                return Err(LexError::new("invalid unicode escape", start_line));
            };
            value = value * 16 + u16::try_from(digit).unwrap_or(0);
            self.bump();
        }
        Ok(vec![value])
    }

    /// @trace REQ-BAOJS-041 lexes the inside of a `${…}` substitution with the
    /// ordinary token scanner, so the substitution's closing `}` is found in
    /// lexical context rather than by counting characters. Strings, regular
    /// expression literals, comments and nested template literals are consumed
    /// as whole tokens: every `}`, `{`, `` ` `` or quote they contain is inert
    /// data, and only the punctuator `{`/`}` tokens move the brace stack.
    ///
    /// The `/` re-scan follows the parser's own `relex_regex` rule: a `/` or
    /// `/=` token starts a RegularExpressionLiteral exactly when the previous
    /// token leaves the stream at an expression start (InputElementRegExp).
    /// The previous-token and paren/brace context below reproduce that
    /// condition for the expression grammar, including block statements inside
    /// function bodies and `if`/`while`/`for` heads, so the recorded
    /// substitution end agrees with `Parser::parse_template_substitution`'s
    /// own closing `}`.
    fn scan_template_substitution(&mut self, start_line: u32) -> LexResult<()> {
        // Tokens inside a substitution are throwaway evidence for the outer
        // token stream: their line breaks must not leak into the following
        // template token's `newline_before`. The enclosing async/generator
        // lexical goal is saved for the same reason: nested function bodies
        // inside this substitution may temporarily change it.
        let saved_pending_newline = self.pending_newline;
        let saved_async = self.in_async;
        let saved_generator = self.in_generator;
        self.pending_newline = false;
        let result = self.scan_template_substitution_tokens(start_line);
        self.pending_newline = saved_pending_newline;
        self.in_async = saved_async;
        self.in_generator = saved_generator;
        result
    }

    /// @trace REQ-BAOJS-041 the token loop behind `scan_template_substitution`.
    /// One iteration consumes exactly one token (or one re-scanned regular
    /// expression literal) and updates the substitution's lexical context.
    fn scan_template_substitution_tokens(&mut self, start_line: u32) -> LexResult<()> {
        let mut brace_stack: Vec<TemplateBraceEntry> = Vec::new();
        let mut paren_stack: Vec<TemplateParenKind> = Vec::new();
        let mut bracket_depth = 0usize;
        let mut previous = TemplateSubstitutionToken::Start;
        let mut previous_previous = TemplateSubstitutionToken::Start;
        let mut expression_allowed = true;
        let mut pending_classes: Vec<TemplatePendingClass> = Vec::new();
        let mut pending_function: Option<TemplateFunctionState> = None;
        let mut pending_function_body: Option<(TemplateFunctionState, TemplateSavedContext)> = None;
        let mut pending_arrow_block: Option<TemplateSavedContext> = None;
        let mut pending_arrow_expression: Option<TemplateSavedContext> = None;
        let mut arrow_expression_contexts: Vec<(TemplateSavedContext, usize, usize, usize, usize)> =
            Vec::new();
        let mut pending_arrow_async_from_paren = false;
        loop {
            let token = self.next_token()?;
            let span = token.span;
            let mut kind = token.kind;
            if matches!(kind, TokenKind::Eof) {
                return Err(LexError::new("unterminated template literal", start_line));
            }
            // An arrow expression body ends before a comma/semicolon/colon or
            // a closing delimiter at its own structural depth; restore the
            // enclosing lexical goal before interpreting that delimiter.
            if matches!(
                kind,
                TokenKind::Punct(
                    Punct::Comma
                        | Punct::Semicolon
                        | Punct::Colon
                        | Punct::RParen
                        | Punct::RBrace
                        | Punct::RBracket
                )
            ) {
                while let Some(&(saved, base_braces, base_parens, base_brackets, ternary_depth)) =
                    arrow_expression_contexts.last()
                    && brace_stack.len() <= base_braces
                    && paren_stack.len() <= base_parens
                    && bracket_depth <= base_brackets
                {
                    if matches!(kind, TokenKind::Punct(Punct::Colon)) && ternary_depth > 0 {
                        // A ternary `:` inside the arrow expression body is
                        // still part of that body; only the matching `?`
                        // decrement is needed (the lexical goal stays).
                        if let Some((_, _, _, _, depth)) = arrow_expression_contexts.last_mut() {
                            *depth = depth.saturating_sub(1);
                        }
                        break;
                    }
                    arrow_expression_contexts.pop();
                    self.in_async = saved.is_async;
                    self.in_generator = saved.is_generator;
                }
            }
            if matches!(kind, TokenKind::Punct(Punct::Question)) {
                if let Some((_, _, _, _, depth)) = arrow_expression_contexts.last_mut() {
                    *depth = depth.saturating_add(1);
                }
            }
            if let Some(saved) = pending_arrow_expression.take() {
                if matches!(kind, TokenKind::Punct(Punct::LBrace)) {
                    pending_arrow_block = Some(saved);
                } else {
                    pending_arrow_block = None;
                    arrow_expression_contexts.push((
                        saved,
                        brace_stack.len(),
                        paren_stack.len(),
                        bracket_depth,
                        0,
                    ));
                }
            }
            if !matches!(kind, TokenKind::Punct(Punct::Arrow)) {
                pending_arrow_async_from_paren = false;
            }
            // A function parameter list is followed by its block body; any
            // other token means the pending marker was an ordinary property
            // name or invalid source, so it is discarded and its temporarily
            // switched lexical goal restored.
            if pending_function_body.is_some() && !matches!(kind, TokenKind::Punct(Punct::LBrace)) {
                if let Some((_, saved)) = pending_function_body.take() {
                    self.in_async = saved.is_async;
                    self.in_generator = saved.is_generator;
                }
            }
            // The `function` keyword may only be followed by an optional `*`,
            // an optional name and the parameter list before a pending marker
            // is meaningful; anything else is `function` used as an
            // IdentifierName (for example an object-literal key).
            if pending_function.is_some()
                && !matches!(
                    kind,
                    TokenKind::Ident(_)
                        | TokenKind::EscapedIdent(_)
                        | TokenKind::Keyword(Keyword::Let)
                        | TokenKind::Punct(Punct::Star)
                        | TokenKind::Punct(Punct::LParen)
                )
            {
                pending_function = None;
            }
            if let Some(state) = pending_function.as_mut()
                && matches!(kind, TokenKind::Punct(Punct::Star))
            {
                state.is_generator = true;
            }
            // `for` head separator tracking, mirroring the parser's `parse_for`
            // cover grammar: `for (x of /}/)` RHS starts an expression after
            // `of`, while `for (let of of xs)`, `for (of of xs)` and
            // `for (obj.of of xs)` keep `of` as identifier or member name.
            let mut for_of_separator = false;
            if let Some(paren) = paren_stack.last_mut()
                && let TemplateParenKind::ForHead {
                    phase,
                    brace_depth: base_braces,
                    bracket_depth: base_brackets,
                } = paren
                && *base_braces == brace_stack.len()
                && *base_brackets == bracket_depth
            {
                match phase {
                    TemplateForHeadPhase::Expression => {
                        if matches!(
                            kind,
                            TokenKind::Keyword(Keyword::Var | Keyword::Const | Keyword::Let)
                        ) {
                            // `for (var x of xs)` / `for (let of of xs)`: the
                            // next binding name is not the separator.
                            *phase = TemplateForHeadPhase::ExpectBinding;
                        } else if matches!(&kind, TokenKind::Ident(name) if name == "of")
                            && !expression_allowed
                            && !matches!(previous, TemplateSubstitutionToken::MemberAccess)
                        {
                            // `for (x of /}/)`: previous token ended the
                            // left-hand expression; this `of` is the separator.
                            *phase = TemplateForHeadPhase::AfterSeparator;
                            for_of_separator = true;
                        } else if matches!(kind, TokenKind::Punct(Punct::Semicolon | Punct::Eq))
                            || (matches!(kind, TokenKind::Keyword(Keyword::In))
                                && !matches!(previous, TemplateSubstitutionToken::MemberAccess))
                        {
                            *phase = TemplateForHeadPhase::AfterSeparator;
                        }
                    }
                    TemplateForHeadPhase::ExpectBinding => {
                        if matches!(
                            kind,
                            TokenKind::Ident(_)
                                | TokenKind::EscapedIdent(_)
                                | TokenKind::Keyword(Keyword::Let)
                                | TokenKind::Punct(Punct::LBrace)
                                | TokenKind::Punct(Punct::LBracket)
                        ) {
                            *phase = TemplateForHeadPhase::Expression;
                        } else {
                            *phase = TemplateForHeadPhase::AfterSeparator;
                        }
                    }
                    TemplateForHeadPhase::AfterSeparator => {}
                }
            }
            // A `class` keyword that turns into a property name (`class: 1`)
            // or an invalid class head is dropped at its structural depth.
            if let Some(class) = pending_classes.last().copied()
                && class.brace_depth == brace_stack.len()
                && class.paren_depth == paren_stack.len()
                && class.bracket_depth == bracket_depth
                && matches!(
                    kind,
                    TokenKind::Punct(
                        Punct::Colon
                            | Punct::Comma
                            | Punct::Semicolon
                            | Punct::Eq
                            | Punct::Question
                            | Punct::RParen
                            | Punct::RBrace
                    )
                )
            {
                pending_classes.pop();
            }
            // Object literal / class body member recognition runs before the
            // `/` re-scan decision: a method parameter `(` sets the pending
            // function state, and its body's lexical goal is used below.
            let brace_depth = brace_stack.len();
            let paren_depth = paren_stack.len();
            if let Some(entry) = brace_stack.last_mut()
                && let Some(member) = entry.member_state.as_mut()
                && member.base_braces + 1 == brace_depth
                && member.base_parens == paren_depth
                && member.base_brackets == bracket_depth
                && let Some((is_async, is_generator)) = member.observe(&kind, token.newline_before)
            {
                pending_function = Some(TemplateFunctionState {
                    is_expression: true,
                    is_async,
                    is_generator,
                });
            }
            // A `/` or `/=` token in expression-start position is a regular
            // expression literal. Re-scan from the token start so the
            // pattern's `}`, quote and backtick characters never reach the
            // brace stack or a string scan.
            if expression_allowed
                && matches!(
                    kind,
                    TokenKind::Punct(Punct::Slash) | TokenKind::Punct(Punct::SlashEq)
                )
            {
                self.reset_to(span.start);
                let regex = self.scan_regex()?;
                kind = regex.kind;
            }
            let next = match kind {
                // After `.`/`?.` every IdentifierName is a property name, even
                // when its spelling is a reserved word. Treat it as an operand
                // so a following `/` stays division (`obj.if / 2` and
                // `obj.return / 2` are divisions, not regular expressions).
                TokenKind::Keyword(_)
                    if matches!(previous, TemplateSubstitutionToken::MemberAccess) =>
                {
                    expression_allowed = false;
                    TemplateSubstitutionToken::Operand
                }
                TokenKind::Punct(Punct::LBrace) => {
                    let class_entry = pending_classes.last().copied().filter(|class| {
                        class.brace_depth == brace_stack.len()
                            && class.paren_depth == paren_stack.len()
                            && class.bracket_depth == bracket_depth
                    });
                    let (brace_kind, saved_context) = if let Some(class) = class_entry {
                        pending_classes.pop();
                        let saved = class.saved_context;
                        self.in_async = false;
                        self.in_generator = false;
                        (
                            TemplateBraceKind::ClassBody {
                                is_expression: class.is_expression,
                            },
                            Some(saved),
                        )
                    } else if let Some((state, saved)) = pending_function_body.take() {
                        (
                            TemplateBraceKind::FunctionBody {
                                is_expression: state.is_expression,
                            },
                            Some(saved),
                        )
                    } else if let Some(saved) = pending_arrow_block.take() {
                        (TemplateBraceKind::ArrowBody, Some(saved))
                    } else if matches!(
                        previous,
                        TemplateSubstitutionToken::OpenBrace
                            | TemplateSubstitutionToken::Semicolon
                            | TemplateSubstitutionToken::BlockKeyword
                            | TemplateSubstitutionToken::StaticWord
                            | TemplateSubstitutionToken::BlockClose
                    ) {
                        (TemplateBraceKind::Block, None)
                    } else if expression_allowed {
                        (TemplateBraceKind::Object, None)
                    } else {
                        // A brace after an operand is a destructuring pattern
                        // or invalid source; treating it as a block keeps the
                        // brace accounting correct.
                        (TemplateBraceKind::Block, None)
                    };
                    brace_stack.push(TemplateBraceEntry {
                        kind: brace_kind,
                        saved_context,
                        member_state: match brace_kind {
                            TemplateBraceKind::Object | TemplateBraceKind::ClassBody { .. } => {
                                Some(TemplateMemberState::new(
                                    brace_stack.len(),
                                    paren_stack.len(),
                                    bracket_depth,
                                    matches!(brace_kind, TemplateBraceKind::ClassBody { .. }),
                                ))
                            }
                            _ => None,
                        },
                    });
                    expression_allowed = true;
                    TemplateSubstitutionToken::OpenBrace
                }
                TokenKind::Punct(Punct::RBrace) => {
                    let Some(entry) = brace_stack.pop() else {
                        // The matching `}` closes this substitution; the
                        // cursor is already just past it for `scan_template`.
                        return Ok(());
                    };
                    if let Some(saved) = entry.saved_context {
                        self.in_async = saved.is_async;
                        self.in_generator = saved.is_generator;
                    }
                    expression_allowed = match entry.kind {
                        TemplateBraceKind::Object
                        | TemplateBraceKind::ArrowBody
                        | TemplateBraceKind::ClassBody {
                            is_expression: true,
                        } => false,
                        TemplateBraceKind::Block
                        | TemplateBraceKind::ClassBody {
                            is_expression: false,
                        } => true,
                        TemplateBraceKind::FunctionBody { is_expression } => !is_expression,
                    };
                    if expression_allowed {
                        TemplateSubstitutionToken::BlockClose
                    } else {
                        TemplateSubstitutionToken::Operand
                    }
                }
                TokenKind::Punct(Punct::LParen) => {
                    let saved = TemplateSavedContext {
                        is_async: self.in_async,
                        is_generator: self.in_generator,
                    };
                    let paren_kind = if let Some(state) = pending_function.take() {
                        self.in_async = state.is_async;
                        self.in_generator = state.is_generator;
                        TemplateParenKind::FunctionParams {
                            state,
                            saved_context: saved,
                        }
                    } else if matches!(previous, TemplateSubstitutionToken::AsyncWord)
                        && !matches!(previous_previous, TemplateSubstitutionToken::MemberAccess)
                    {
                        TemplateParenKind::PotentialAsyncArrow
                    } else if matches!(previous, TemplateSubstitutionToken::KeywordFor)
                        || (matches!(previous, TemplateSubstitutionToken::AwaitWord)
                            && matches!(previous_previous, TemplateSubstitutionToken::KeywordFor))
                    {
                        TemplateParenKind::ForHead {
                            phase: TemplateForHeadPhase::Expression,
                            brace_depth: brace_stack.len(),
                            bracket_depth,
                        }
                    } else if matches!(
                        previous,
                        TemplateSubstitutionToken::KeywordIf
                            | TemplateSubstitutionToken::KeywordWhile
                            | TemplateSubstitutionToken::KeywordWith
                            | TemplateSubstitutionToken::KeywordSwitch
                    ) {
                        TemplateParenKind::Control
                    } else {
                        TemplateParenKind::Expression
                    };
                    paren_stack.push(paren_kind);
                    expression_allowed = true;
                    TemplateSubstitutionToken::Operator
                }
                TokenKind::Punct(Punct::RParen) => {
                    match paren_stack.pop().unwrap_or(TemplateParenKind::Expression) {
                        TemplateParenKind::FunctionParams {
                            state,
                            saved_context,
                        } => {
                            pending_function_body = Some((state, saved_context));
                            expression_allowed = false;
                        }
                        TemplateParenKind::PotentialAsyncArrow => {
                            pending_arrow_async_from_paren = true;
                            expression_allowed = false;
                        }
                        TemplateParenKind::ForHead { .. } | TemplateParenKind::Control => {
                            expression_allowed = true;
                        }
                        TemplateParenKind::Expression => expression_allowed = false,
                    }
                    // A control head's closing `)` is followed by a statement,
                    // so a following `{` opens a block body; `BlockKeyword`
                    // carries that statement-start state. Any other `)` ends
                    // an operand expression.
                    if expression_allowed {
                        TemplateSubstitutionToken::BlockKeyword
                    } else {
                        // `(async) => …` ends its expression paren on the
                        // contextual word `async`; clear the previous-token
                        // slot so the `=>` arm does not mistake that word for
                        // the `async x =>` prefix (`previous_previous`).
                        if matches!(previous, TemplateSubstitutionToken::AsyncWord) {
                            previous = TemplateSubstitutionToken::Start;
                        }
                        TemplateSubstitutionToken::Operand
                    }
                }
                TokenKind::Punct(Punct::Arrow) => {
                    let is_async = pending_arrow_async_from_paren
                        || (matches!(previous, TemplateSubstitutionToken::Operand)
                            && matches!(previous_previous, TemplateSubstitutionToken::AsyncWord));
                    pending_arrow_async_from_paren = false;
                    let saved = TemplateSavedContext {
                        is_async: self.in_async,
                        is_generator: self.in_generator,
                    };
                    self.in_async = is_async;
                    self.in_generator = false;
                    pending_arrow_block = None;
                    pending_arrow_expression = Some(saved);
                    expression_allowed = true;
                    TemplateSubstitutionToken::Arrow
                }
                TokenKind::Punct(Punct::Semicolon) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::Semicolon
                }
                TokenKind::Punct(Punct::LBracket) => {
                    bracket_depth += 1;
                    expression_allowed = true;
                    TemplateSubstitutionToken::Operator
                }
                TokenKind::Punct(Punct::RBracket) => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    expression_allowed = false;
                    TemplateSubstitutionToken::Operand
                }
                TokenKind::Punct(Punct::Dot | Punct::OptionalChain) => {
                    expression_allowed = false;
                    TemplateSubstitutionToken::MemberAccess
                }
                TokenKind::Punct(Punct::PlusPlus | Punct::MinusMinus) => {
                    // Prefix and postfix update expressions both end in an
                    // operand position; a following `/` is division.
                    expression_allowed = false;
                    TemplateSubstitutionToken::Operand
                }
                TokenKind::Punct(_) => {
                    // Remaining punctuators are operators, separators or
                    // unary/parenthesizing forms; an expression may start
                    // after every one of them.
                    expression_allowed = true;
                    TemplateSubstitutionToken::Operator
                }
                TokenKind::Keyword(Keyword::If) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::KeywordIf
                }
                TokenKind::Keyword(Keyword::While) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::KeywordWhile
                }
                TokenKind::Keyword(Keyword::For) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::KeywordFor
                }
                TokenKind::Keyword(Keyword::With) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::KeywordWith
                }
                TokenKind::Keyword(Keyword::Switch) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::KeywordSwitch
                }
                TokenKind::Keyword(
                    Keyword::Else | Keyword::Do | Keyword::Try | Keyword::Finally | Keyword::Catch,
                ) => {
                    expression_allowed = true;
                    TemplateSubstitutionToken::BlockKeyword
                }
                TokenKind::Keyword(Keyword::Function) => {
                    // `async function` has the `async` word between the
                    // statement boundary and the keyword, so the
                    // declaration/expression decision looks one token further
                    // back in that case.
                    let position = if matches!(previous, TemplateSubstitutionToken::AsyncWord) {
                        previous_previous
                    } else {
                        previous
                    };
                    let is_expression = !matches!(
                        position,
                        TemplateSubstitutionToken::Semicolon
                            | TemplateSubstitutionToken::OpenBrace
                            | TemplateSubstitutionToken::BlockClose
                            | TemplateSubstitutionToken::BlockKeyword
                    );
                    let is_async = matches!(previous, TemplateSubstitutionToken::AsyncWord);
                    pending_function = Some(TemplateFunctionState {
                        is_expression,
                        is_async,
                        is_generator: false,
                    });
                    expression_allowed = true;
                    TemplateSubstitutionToken::Operator
                }
                TokenKind::Keyword(
                    Keyword::This
                    | Keyword::Super
                    | Keyword::True
                    | Keyword::False
                    | Keyword::Null
                    | Keyword::Let,
                ) => {
                    // Value keywords and the sloppy-mode `let` identifier
                    // end an expression; a following `/` is division.
                    expression_allowed = false;
                    TemplateSubstitutionToken::Operand
                }
                TokenKind::Keyword(Keyword::Class) => {
                    let is_expression = !matches!(
                        previous,
                        TemplateSubstitutionToken::Semicolon
                            | TemplateSubstitutionToken::OpenBrace
                            | TemplateSubstitutionToken::BlockClose
                            | TemplateSubstitutionToken::BlockKeyword
                    );
                    pending_classes.push(TemplatePendingClass {
                        is_expression,
                        saved_context: TemplateSavedContext {
                            is_async: self.in_async,
                            is_generator: self.in_generator,
                        },
                        brace_depth: brace_stack.len(),
                        paren_depth: paren_stack.len(),
                        bracket_depth,
                    });
                    expression_allowed = true;
                    TemplateSubstitutionToken::Operator
                }
                TokenKind::Keyword(_) => {
                    // Every other keyword either takes an expression
                    // (`return`, `throw`, `new`, `typeof`, …) or begins a
                    // statement (`break`, `debugger`, …): a regular expression
                    // may start after it.
                    expression_allowed = true;
                    TemplateSubstitutionToken::Operator
                }
                TokenKind::Ident(name) => {
                    let member = matches!(previous, TemplateSubstitutionToken::MemberAccess);
                    match name.as_str() {
                        "await" if self.in_async && !member => {
                            // ECMA-262 §12.9.6 + §13.2.8: inside async code
                            // `await` introduces an operand expression, so a
                            // following `/` starts a regular expression. It is
                            // still a member property name after `.`/`?.`.
                            expression_allowed = true;
                            if matches!(previous, TemplateSubstitutionToken::KeywordFor) {
                                TemplateSubstitutionToken::AwaitWord
                            } else {
                                TemplateSubstitutionToken::Operator
                            }
                        }
                        "yield" if self.in_generator && !member => {
                            expression_allowed = true;
                            TemplateSubstitutionToken::Operator
                        }
                        "of" if for_of_separator => {
                            expression_allowed = true;
                            TemplateSubstitutionToken::Operator
                        }
                        "static" => {
                            expression_allowed = false;
                            TemplateSubstitutionToken::StaticWord
                        }
                        "async" if !member => {
                            expression_allowed = false;
                            TemplateSubstitutionToken::AsyncWord
                        }
                        "await" => {
                            expression_allowed = false;
                            TemplateSubstitutionToken::AwaitWord
                        }
                        _ => {
                            // Identifier operands (including `of` identifiers
                            // and member names `obj.await`/`obj.yield`) end
                            // an expression; a following `/` is division.
                            expression_allowed = false;
                            TemplateSubstitutionToken::Operand
                        }
                    }
                }
                TokenKind::EscapedIdent(_) => {
                    expression_allowed = false;
                    TemplateSubstitutionToken::Operand
                }
                TokenKind::Number { .. }
                | TokenKind::BigInt(_)
                | TokenKind::String { .. }
                | TokenKind::Template { .. }
                | TokenKind::RegExp { .. }
                | TokenKind::PrivateName(_) => {
                    expression_allowed = false;
                    TemplateSubstitutionToken::Operand
                }
                TokenKind::Eof => {
                    return Err(LexError::new("unterminated template literal", start_line));
                }
            };
            previous_previous = previous;
            previous = next;
        }
    }

    /// Re-scans the current `/` or `/=` token start as a regular expression
    /// literal. The parser calls this when a primary expression is expected.
    pub fn scan_regex(&mut self) -> LexResult<Token> {
        let start = self.position();
        let newline_before = self.pending_newline;
        self.bump(); // '/'
        let start_line = self.line;
        let mut pattern = String::new();
        let mut in_class = false;
        loop {
            let Some(ch) = self.peek() else {
                return Err(LexError::new(
                    "unterminated regular expression literal",
                    start_line,
                ));
            };
            if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                return Err(LexError::new(
                    "unterminated regular expression literal",
                    start_line,
                ));
            }
            match ch {
                '\\' => {
                    pattern.push(ch);
                    self.bump();
                    let Some(escaped) = self.peek() else {
                        return Err(LexError::new(
                            "unterminated regular expression literal",
                            start_line,
                        ));
                    };
                    // @trace REQ-PURE-015 a backslash may not be followed by a
                    // line terminator inside a regular expression literal.
                    if matches!(escaped, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        return Err(LexError::new(
                            "line terminator in regular expression literal",
                            start_line,
                        ));
                    }
                    pattern.push(escaped);
                    self.bump();
                }
                '[' => {
                    in_class = true;
                    pattern.push(ch);
                    self.bump();
                }
                ']' => {
                    in_class = false;
                    pattern.push(ch);
                    self.bump();
                }
                '/' if !in_class => {
                    self.bump();
                    break;
                }
                _ => {
                    pattern.push(ch);
                    self.bump();
                }
            }
        }
        let mut flags = String::new();
        while let Some(ch) = self.peek() {
            if !is_identifier_continue(ch) {
                break;
            }
            flags.push(ch);
            self.bump();
        }
        let allowed = "dgimsuvy";
        for (index, flag) in flags.chars().enumerate() {
            if !allowed.contains(flag) {
                return Err(LexError::new(
                    format!("invalid regular expression flag `{flag}`"),
                    start_line,
                ));
            }
            if flags[..index].contains(flag) {
                return Err(LexError::new(
                    format!("duplicate regular expression flag `{flag}`"),
                    start_line,
                ));
            }
        }
        let end = self.position();
        Ok(Token {
            kind: TokenKind::RegExp { pattern, flags },
            span: Span::new(start, end),
            newline_before,
        })
    }

    fn scan_punct(&mut self) -> LexResult<TokenKind> {
        // Longest match first.
        const THREE: &[(&str, Punct)] = &[
            ("===", Punct::EqEqEq),
            ("!==", Punct::NotEqEq),
            ("**=", Punct::StarStarEq),
            ("<<=", Punct::ShlEq),
            (">>=", Punct::ShrEq),
            ("&&=", Punct::AmpAmpEq),
            ("||=", Punct::PipePipeEq),
            ("??=", Punct::QuestionQuestionEq),
            ("...", Punct::Ellipsis),
        ];
        const FOUR: &[(&str, Punct)] = &[(">>>=", Punct::UShrEq)];
        const TWO: &[(&str, Punct)] = &[
            ("=>", Punct::Arrow),
            ("==", Punct::EqEq),
            ("!=", Punct::NotEq),
            ("<=", Punct::LtEq),
            (">=", Punct::GtEq),
            ("++", Punct::PlusPlus),
            ("--", Punct::MinusMinus),
            ("<<", Punct::Shl),
            (">>", Punct::Shr),
            ("&&", Punct::AmpAmp),
            ("||", Punct::PipePipe),
            ("??", Punct::QuestionQuestion),
            ("+=", Punct::PlusEq),
            ("-=", Punct::MinusEq),
            ("*=", Punct::StarEq),
            ("/=", Punct::SlashEq),
            ("%=", Punct::PercentEq),
            ("&=", Punct::AmpEq),
            ("|=", Punct::PipeEq),
            ("^=", Punct::CaretEq),
            ("**", Punct::StarStar),
        ];
        let rest = &self.src[self.pos..];
        for &(text, punct) in FOUR {
            if rest.starts_with(text) {
                self.bump_n(text.chars().count());
                return Ok(TokenKind::Punct(punct));
            }
        }
        for &(text, punct) in THREE {
            if rest.starts_with(text) {
                self.bump_n(text.chars().count());
                return Ok(TokenKind::Punct(punct));
            }
        }
        // `>>>` must be matched before `>>`.
        if rest.starts_with(">>>") {
            self.bump_n(3);
            return Ok(TokenKind::Punct(Punct::UShr));
        }
        // `?.` is a single token unless followed by a digit (conditional `?`).
        if rest.starts_with("?.") {
            let followed_by_digit = matches!(self.peek_at(2), Some('0'..='9'));
            if !followed_by_digit {
                self.bump_n(2);
                return Ok(TokenKind::Punct(Punct::OptionalChain));
            }
        }
        for &(text, punct) in TWO {
            if rest.starts_with(text) {
                self.bump_n(2);
                return Ok(TokenKind::Punct(punct));
            }
        }
        let punct = match self.bump() {
            Some('{') => Punct::LBrace,
            Some('}') => Punct::RBrace,
            Some('(') => Punct::LParen,
            Some(')') => Punct::RParen,
            Some('[') => Punct::LBracket,
            Some(']') => Punct::RBracket,
            Some(';') => Punct::Semicolon,
            Some(',') => Punct::Comma,
            Some('.') => Punct::Dot,
            Some('?') => Punct::Question,
            Some(':') => Punct::Colon,
            Some('=') => Punct::Eq,
            Some('<') => Punct::Lt,
            Some('>') => Punct::Gt,
            Some('+') => Punct::Plus,
            Some('-') => Punct::Minus,
            Some('*') => Punct::Star,
            Some('/') => Punct::Slash,
            Some('%') => Punct::Percent,
            Some('&') => Punct::Amp,
            Some('|') => Punct::Pipe,
            Some('^') => Punct::Caret,
            Some('~') => Punct::Tilde,
            Some('!') => Punct::Bang,
            Some('#') => Punct::Hash,
            other => {
                return Err(LexError::new(
                    format!("unexpected character {:?}", other.unwrap_or('\0')),
                    self.line,
                ));
            }
        };
        Ok(TokenKind::Punct(punct))
    }
}

/// @trace REQ-BAOJS-041 lexical state of a `${…}` substitution's previous
/// token. It drives two decisions the ordinary token scanner cannot make by
/// itself: whether a `/` or `/=` starts a regular expression, and whether a
/// `{` opens an object literal, a block body or a function body.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateSubstitutionToken {
    /// The first token of the substitution: an Expression always starts here.
    Start,
    /// A token that ends an expression (identifier, literal, `]`, `)`, nested
    /// template, regular expression, private name).
    Operand,
    /// A token after which an expression may start (an operator, `,`, `:`,
    /// `?`, unary forms and expression-taking keywords).
    Operator,
    /// An opening `{`; the brace stack records its kind.
    OpenBrace,
    /// The `=>` token.
    Arrow,
    /// A closing `}` of a statement/block body: a statement (and thus a
    /// regular expression literal) may start after it.
    BlockClose,
    /// A `;` token: the next token begins a new statement.
    Semicolon,
    /// The keyword `else`, `do`, `try`, `finally` or `catch`, or the closing
    /// `)` of an `if`/`while`/`for`/`with`/`switch` control head: a `{` opens
    /// a block body.
    BlockKeyword,
    /// The contextual word `static`, which starts a class static block.
    StaticWord,
    /// The contextual word `async`, used to classify `async function`.
    AsyncWord,
    /// The contextual word `await`, used to classify `for await (…)`.
    AwaitWord,
    /// A `.` or `?.` member access: the next token is a property name, not the
    /// start of an expression.
    MemberAccess,
    /// The keyword `if`, `while`, `for`, `with` or `switch`: a following `(`
    /// is a control head whose closing `)` is followed by a statement.
    KeywordIf,
    KeywordWhile,
    KeywordFor,
    KeywordWith,
    KeywordSwitch,
}

/// @trace REQ-BAOJS-041 the kind of one `{` inside a template substitution.
/// Brace kind only affects the lexical state after its matching `}`; brace
/// depth itself is tracked by the stack of these entries.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateBraceKind {
    /// An object literal: its closing `}` ends an expression.
    Object,
    /// A statement/block body: a statement may start after its closing `}`.
    Block,
    /// An arrow function's block body: its closing `}` ends an expression.
    ArrowBody,
    /// A `function` body. `is_expression` distinguishes a function expression
    /// (the closing `}` ends an expression) from a function declaration (a
    /// statement may start after it).
    FunctionBody { is_expression: bool },
    /// A `class` body. `is_expression` distinguishes a class expression (the
    /// closing `}` ends an expression) from a class declaration (a statement
    /// may start after it).
    ClassBody { is_expression: bool },
}

/// @trace REQ-BAOJS-041 scan phase of one object literal / class body member
/// while inside a template substitution. It recognizes `async`/`get`/`set`/
/// `static`/`*` method prefixes so their parameter lists and bodies receive
/// the parser-matching async/generator lexical goal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateMemberPhase {
    /// At a property/element boundary (`{`, `,`, `;`, after a field).
    Start,
    /// Saw `static` (class bodies only); deciding modifier vs field/method name.
    PendingStatic,
    /// Saw `async`; deciding modifier vs property/method name.
    PendingAsync,
    /// Saw `get`/`set`; deciding accessor modifier vs property/method name.
    PendingGetSet,
    /// Saw `*` (generator modifier); awaiting the property name.
    AfterStar { async_: bool, generator: bool },
    /// Saw a property name; awaiting `(` (method), `:`/`=` (value) or a
    /// separator.
    Key { async_: bool, generator: bool },
    /// Inside a property value / class field initializer expression.
    InValue,
}

#[derive(Clone, Copy)]
struct TemplateMemberState {
    base_braces: usize,
    base_parens: usize,
    base_brackets: usize,
    is_class: bool,
    phase: TemplateMemberPhase,
}

impl TemplateMemberState {
    fn new(base_braces: usize, base_parens: usize, base_brackets: usize, is_class: bool) -> Self {
        Self {
            base_braces,
            base_parens,
            base_brackets,
            is_class,
            phase: TemplateMemberPhase::Start,
        }
    }

    /// Observes one token at this object/class body's own structural depth.
    /// Returns `Some((is_async, is_generator))` when the token is `(` starting
    /// a method's parameter list, so its body gets the correct lexical goal.
    fn observe(&mut self, kind: &TokenKind, newline_before: bool) -> Option<(bool, bool)> {
        let is_name = |k: &TokenKind| {
            matches!(
                k,
                TokenKind::Ident(_)
                    | TokenKind::EscapedIdent(_)
                    | TokenKind::Keyword(_)
                    | TokenKind::String { .. }
                    | TokenKind::Number { .. }
                    | TokenKind::BigInt(_)
                    | TokenKind::PrivateName(_)
                    | TokenKind::Punct(Punct::LBracket)
            )
        };
        match self.phase {
            TemplateMemberPhase::Start => {
                match kind {
                    TokenKind::Ident(name) if name == "async" => {
                        self.phase = TemplateMemberPhase::PendingAsync;
                    }
                    TokenKind::Ident(name) if name == "get" || name == "set" => {
                        self.phase = TemplateMemberPhase::PendingGetSet;
                    }
                    TokenKind::Ident(name) if name == "static" && self.is_class => {
                        self.phase = TemplateMemberPhase::PendingStatic;
                    }
                    TokenKind::Punct(Punct::Star) => {
                        self.phase = TemplateMemberPhase::AfterStar {
                            async_: false,
                            generator: true,
                        };
                    }
                    TokenKind::Punct(Punct::Ellipsis) => {
                        self.phase = TemplateMemberPhase::InValue;
                    }
                    _ if is_name(kind) => {
                        self.phase = TemplateMemberPhase::Key {
                            async_: false,
                            generator: false,
                        };
                    }
                    _ => {
                        self.phase = TemplateMemberPhase::Start;
                    }
                }
                None
            }
            TemplateMemberPhase::PendingStatic => match kind {
                TokenKind::Punct(Punct::Star) if !newline_before => {
                    self.phase = TemplateMemberPhase::AfterStar {
                        async_: false,
                        generator: true,
                    };
                    None
                }
                TokenKind::Ident(name) if name == "async" && !newline_before => {
                    self.phase = TemplateMemberPhase::PendingAsync;
                    None
                }
                TokenKind::Ident(name) if (name == "get" || name == "set") && !newline_before => {
                    self.phase = TemplateMemberPhase::PendingGetSet;
                    None
                }
                TokenKind::Punct(Punct::LBrace) if !newline_before => {
                    // A class static block, not a method body: the parent
                    // member state restarts after the block closes.
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                TokenKind::Punct(Punct::LParen) if !newline_before => {
                    // `static() {}` is a method named `static`.
                    self.phase = TemplateMemberPhase::Start;
                    Some((false, false))
                }
                TokenKind::Punct(Punct::Colon | Punct::Eq) => {
                    self.phase = TemplateMemberPhase::InValue;
                    None
                }
                _ if newline_before
                    || matches!(
                        kind,
                        TokenKind::Punct(Punct::Semicolon | Punct::RBrace | Punct::Comma)
                    ) =>
                {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ if is_name(kind) => {
                    self.phase = TemplateMemberPhase::Key {
                        async_: false,
                        generator: false,
                    };
                    None
                }
                _ => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
            },
            TemplateMemberPhase::PendingAsync => match kind {
                TokenKind::Punct(Punct::Star) if !newline_before => {
                    self.phase = TemplateMemberPhase::AfterStar {
                        async_: true,
                        generator: true,
                    };
                    None
                }
                TokenKind::Punct(Punct::LParen) => {
                    // `async() {}` is a method named `async`, not an async
                    // method (the parser's lookahead excludes `(`); the parser
                    // uses is_async=false for that shape.
                    self.phase = TemplateMemberPhase::Start;
                    Some((false, false))
                }
                TokenKind::Punct(Punct::Colon | Punct::Eq) => {
                    self.phase = TemplateMemberPhase::InValue;
                    None
                }
                TokenKind::Punct(Punct::Comma | Punct::Semicolon | Punct::RBrace) => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ if newline_before => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ if is_name(kind) => {
                    self.phase = TemplateMemberPhase::Key {
                        async_: true,
                        generator: false,
                    };
                    None
                }
                _ => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
            },
            TemplateMemberPhase::PendingGetSet => match kind {
                TokenKind::Punct(Punct::LParen) if !newline_before => {
                    self.phase = TemplateMemberPhase::Start;
                    Some((false, false))
                }
                TokenKind::Punct(Punct::Colon | Punct::Eq) => {
                    self.phase = TemplateMemberPhase::InValue;
                    None
                }
                TokenKind::Punct(Punct::Comma | Punct::Semicolon | Punct::RBrace) => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ if newline_before => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ if is_name(kind) => {
                    self.phase = TemplateMemberPhase::Key {
                        async_: false,
                        generator: false,
                    };
                    None
                }
                _ => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
            },
            TemplateMemberPhase::AfterStar { async_, generator } => match kind {
                TokenKind::Punct(Punct::LParen) => {
                    self.phase = TemplateMemberPhase::Start;
                    Some((async_, generator))
                }
                _ if is_name(kind) => {
                    self.phase = TemplateMemberPhase::Key { async_, generator };
                    None
                }
                _ => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
            },
            TemplateMemberPhase::Key { async_, generator } => match kind {
                TokenKind::Punct(Punct::LParen) => {
                    self.phase = TemplateMemberPhase::Start;
                    Some((async_, generator))
                }
                TokenKind::Punct(Punct::Colon | Punct::Eq) => {
                    self.phase = TemplateMemberPhase::InValue;
                    None
                }
                TokenKind::Punct(Punct::Comma | Punct::Semicolon | Punct::RBrace) => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ => None,
            },
            TemplateMemberPhase::InValue => match kind {
                TokenKind::Punct(Punct::Comma | Punct::Semicolon | Punct::RBrace) => {
                    self.phase = TemplateMemberPhase::Start;
                    None
                }
                _ => None,
            },
        }
    }
}

/// @trace REQ-BAOJS-041 one brace-stack entry inside a substitution scan. It
/// records the brace kind, the saved async/generator lexical goal to restore
/// when a function/arrow/class body closes, and the member scan state for an
/// object literal or class body.
#[derive(Clone, Copy)]
struct TemplateBraceEntry {
    kind: TemplateBraceKind,
    saved_context: Option<TemplateSavedContext>,
    member_state: Option<TemplateMemberState>,
}

/// @trace REQ-BAOJS-041 lexical goal of a function body discovered inside a
/// template substitution. `is_expression` controls the brace's expression
/// position after it closes; `is_async` and `is_generator` are the body's
/// `await`/`yield` lexical goal (ECMA-262 §12.9.6 + §13.2.8).
#[derive(Clone, Copy, PartialEq, Eq)]
struct TemplateFunctionState {
    is_expression: bool,
    is_async: bool,
    is_generator: bool,
}

/// @trace REQ-BAOJS-041 the enclosing async/generator lexical goal saved
/// across a function, arrow or class body boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TemplateSavedContext {
    is_async: bool,
    is_generator: bool,
}

/// @trace REQ-BAOJS-041 a `class` keyword waiting for its body `{`; it also
/// carries the enclosing lexical goal to restore after that body closes.
#[derive(Clone, Copy)]
struct TemplatePendingClass {
    is_expression: bool,
    saved_context: TemplateSavedContext,
    brace_depth: usize,
    paren_depth: usize,
    bracket_depth: usize,
}

/// @trace REQ-BAOJS-041 the parser-mirrored scan phase of one `for (…)` head.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateForHeadPhase {
    /// A declaration keyword was seen and one binding name is expected; `of`
    /// here is the binding identifier (`for (let of of xs)`).
    ExpectBinding,
    /// Inside the left-hand expression before a separator. An `of` token is
    /// the separator only when the previous token ended an operand
    /// (`expression_allowed == false`) and it is not a member property
    /// (`obj.of`); a leading `of` (`for (of of xs)`) and an operator-position
    /// `of` (`for (typeof of / 2; ; )`) are identifiers.
    Expression,
    /// The `of` separator (or `;`/`in`) was seen; a later `of` is only an
    /// identifier and cannot separate the head again.
    AfterSeparator,
}

/// @trace REQ-BAOJS-041 the kind of one `(` inside a template substitution.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateParenKind {
    /// `if`/`while`/`with`/`switch` head: after `)` a statement begins.
    Control,
    /// `for (…)` head (including `for await (…)`): tracks the `of` separator
    /// so a following `/` is a regular expression literal in the RHS, while
    /// `of` identifiers and member names stay operands.
    ForHead {
        phase: TemplateForHeadPhase,
        brace_depth: usize,
        bracket_depth: usize,
    },
    /// A `function` parameter list: after `)` its block body follows, with the
    /// body's async/generator lexical goal and the enclosing goal to restore.
    FunctionParams {
        state: TemplateFunctionState,
        saved_context: TemplateSavedContext,
    },
    /// A parenthesized list following `async` that may turn out to be an
    /// async arrow's parameter list when `=>` follows its `)`.
    PotentialAsyncArrow,
    /// Any other parenthesized expression: after `)` an expression ends.
    Expression,
}

fn push_char_units(units: &mut Vec<u16>, ch: char) {
    let code = u32::from(ch);
    if code >= 0x10000 {
        let v = code - 0x10000;
        units.push(u16::try_from(0xd800 + (v >> 10)).unwrap_or(0));
        units.push(u16::try_from(0xdc00 + (v & 0x3ff)).unwrap_or(0));
    } else {
        units.push(u16::try_from(code).unwrap_or(0));
    }
}

/// @trace REQ-PURE-015 IdentifierStart is `$`, `_` and UnicodeIDStart. ZWNJ
/// (U+200C) and ZWJ (U+200D) are IdentifierPart only, and U+2E2F (VERTICAL
/// TILDE) was removed from UnicodeIDStart/ID_Continue, so none of the three
/// may begin an identifier (in either its literal or escaped spelling).
pub fn is_identifier_start(ch: char) -> bool {
    ch != '\u{2e2f}' && (ch == '$' || ch == '_' || ch.is_alphabetic())
}

pub fn is_identifier_continue(ch: char) -> bool {
    ch != '\u{2e2f}'
        && (ch == '$'
            || ch == '_'
            || ch.is_alphanumeric()
            || ch == '\u{200c}'
            || ch == '\u{200d}'
            || matches!(ch, '\u{0300}'..='\u{036f}'))
}

pub fn keyword_for(word: &str) -> Option<Keyword> {
    Some(match word {
        "var" => Keyword::Var,
        "const" => Keyword::Const,
        "function" => Keyword::Function,
        "return" => Keyword::Return,
        "if" => Keyword::If,
        "else" => Keyword::Else,
        "while" => Keyword::While,
        "do" => Keyword::Do,
        "for" => Keyword::For,
        "in" => Keyword::In,
        "instanceof" => Keyword::InstanceOf,
        "new" => Keyword::New,
        "delete" => Keyword::Delete,
        "typeof" => Keyword::TypeOf,
        "void" => Keyword::Void,
        "this" => Keyword::This,
        "super" => Keyword::Super,
        "class" => Keyword::Class,
        "extends" => Keyword::Extends,
        "switch" => Keyword::Switch,
        "case" => Keyword::Case,
        "default" => Keyword::Default,
        "throw" => Keyword::Throw,
        "try" => Keyword::Try,
        "catch" => Keyword::Catch,
        "finally" => Keyword::Finally,
        "with" => Keyword::With,
        "break" => Keyword::Break,
        "continue" => Keyword::Continue,
        "debugger" => Keyword::Debugger,
        "import" => Keyword::Import,
        "export" => Keyword::Export,
        "enum" => Keyword::Enum,
        "null" => Keyword::Null,
        "true" => Keyword::True,
        "false" => Keyword::False,
        "let" => Keyword::Let,
        _ => return None,
    })
}

fn parse_decimal_literal(raw: &str) -> f64 {
    let mut normalized = raw.to_owned();
    if normalized.starts_with('.') {
        normalized.insert(0, '0');
    }
    if let Some(index) = normalized.find('e') {
        let (mantissa, exponent) = normalized.split_at(index);
        let mut mantissa = mantissa.to_owned();
        if mantissa.ends_with('.') {
            mantissa.push('0');
        }
        normalized = format!("{}{}", mantissa, exponent);
    } else if normalized.ends_with('.') {
        normalized.push('0');
    }
    normalized.parse::<f64>().unwrap_or(f64::NAN)
}

// @trace REQ-PURE-015 escaped-reserved-word positioning: an identifier spelled
// with Unicode escapes is an EscapedIdent token, and only the parser's
// position-level gates decide where an escaped ReservedWord is illegal. The
// two former blanket lexer checks ("keywords must not contain unicode escape
// sequences") were removed because IdentifierName positions (object keys,
// member access, class field names) accept escaped reserved words.
#[cfg(test)]
mod escaped_keyword_tests {
    use super::*;
    use crate::parser::parse_script;

    fn lex(src: &str) -> Vec<TokenKind> {
        let mut lexer = Lexer::new(src);
        let mut kinds = Vec::new();
        loop {
            let token = lexer.next_token().expect("lexing should succeed");
            let done = token.kind == TokenKind::Eof;
            kinds.push(token.kind);
            if done {
                return kinds;
            }
        }
    }

    // A whole-token escaped spelling of a ReservedWord is not a keyword at
    // lex time; it flows as EscapedIdent.
    #[test]
    fn escaped_keyword_spelling_lexes_as_escaped_ident() {
        let bs = char::from_u32(0x5C).unwrap();
        let src = format!("{}u0069f", bs);
        assert_eq!(lex(&src)[0], TokenKind::EscapedIdent("if".to_owned()));
        let src = format!("v{}u0061r", bs);
        assert_eq!(lex(&src)[0], TokenKind::EscapedIdent("var".to_owned()));
        let src = format!("{}u006eull", bs);
        assert_eq!(lex(&src)[0], TokenKind::EscapedIdent("null".to_owned()));
    }

    // Object keys and member access are IdentifierName positions: both the
    // plain keyword spelling and the escaped spelling are legal there.
    #[test]
    fn escaped_keyword_is_valid_identifier_name() {
        // Unescaped keywords lex as Keyword tokens and parse as property names.
        assert!(parse_script("var obj = { var: 1 };").is_ok());
        assert!(parse_script("obj.if;").is_ok());
        assert!(parse_script("var x = {}; x.var = 1;").is_ok());
        // Escaped keyword spellings are IdentifierNames too.
        let bs = char::from_u32(0x5C).unwrap();
        let src = format!("var obj = {{ {}u0069f: 2, {}u0076ar: 3 }};", bs, bs);
        assert!(parse_script(&src).is_ok());
        let src = format!("var x = {{}}; x.{}u0069f = 1;", bs);
        assert!(parse_script(&src).is_ok());
        let kinds = lex("var obj = { var: 1 };");
        assert_eq!(kinds[0], TokenKind::Keyword(Keyword::Var));
        assert_eq!(kinds[4], TokenKind::Keyword(Keyword::Var));
    }

    // The `let` lexical-binding restriction still applies to escaped spellings
    // through the parser's name-based gate.
    #[test]
    fn escaped_let_in_lexical_binding_is_rejected() {
        let bs = char::from_u32(0x5C).unwrap();
        let src = format!("let l{}u0065t = 1;", bs);
        assert!(parse_script(&src).is_err());
        let src = format!("const l{}u0065t = 1;", bs);
        assert!(parse_script(&src).is_err());
    }

    // An escape that cannot form an identifier part is still a lex error, and
    // the escaped-keyword relaxation must not swallow malformed escapes.
    #[test]
    fn malformed_identifier_escape_still_errors() {
        let bs = char::from_u32(0x5C).unwrap();
        let s = format!("{}u00", bs);
        assert!(Lexer::new(&s).next_token().is_err());
        let s = format!("{}u{{}}", bs);
        assert!(Lexer::new(&s).next_token().is_err());
        let s = format!("{}u006", bs);
        assert!(Lexer::new(&s).next_token().is_err());
    }
}

/// @trace REQ-PURE-015 template substitution span recording.
#[cfg(test)]
mod template_span_tests {
    use super::*;

    #[test]
    fn template_records_quasis_and_substitution_spans() {
        let src = "`a${1} b${2}c`";
        let mut lexer = Lexer::new(src);
        let token = lexer.next_token().expect("lexing should succeed");
        match token.kind {
            TokenKind::Template {
                quasis,
                substitutions,
                invalid_escape,
            } => {
                assert_eq!(quasis, vec!["a", " b", "c"]);
                assert_eq!(substitutions.len(), 2);
                assert!(!invalid_escape);
                assert_eq!(
                    &src[substitutions[0].start.byte_index as usize
                        ..substitutions[0].end.byte_index as usize],
                    "${1}"
                );
                assert_eq!(
                    &src[substitutions[1].start.byte_index as usize
                        ..substitutions[1].end.byte_index as usize],
                    "${2}"
                );
            }
            other => panic!("expected a Template token, got {other:?}"),
        }
    }

    #[test]
    fn template_without_substitution_has_one_quasi() {
        let src = "`hello`";
        let mut lexer = Lexer::new(src);
        let token = lexer.next_token().expect("lexing should succeed");
        match token.kind {
            TokenKind::Template {
                quasis,
                substitutions,
                ..
            } => {
                assert_eq!(quasis, vec!["hello"]);
                assert!(substitutions.is_empty());
            }
            other => panic!("expected a Template token, got {other:?}"),
        }
    }

    #[test]
    fn template_nested_substitution_span_covers_outer() {
        let src = "`a${`b${1}c`}d`";
        let mut lexer = Lexer::new(src);
        let token = lexer.next_token().expect("lexing should succeed");
        match token.kind {
            TokenKind::Template { substitutions, .. } => {
                assert_eq!(substitutions.len(), 1);
                assert_eq!(
                    &src[substitutions[0].start.byte_index as usize
                        ..substitutions[0].end.byte_index as usize],
                    "${`b${1}c`}"
                );
            }
            other => panic!("expected a Template token, got {other:?}"),
        }
    }

    // @trace REQ-PURE-015 radix BigInt literals keep their (lowercased) prefix
    // in the token text; separators are stripped. This is the E6b compiler
    // contract: prefix dispatch of radix parsing.
    #[test]
    fn radix_bigint_keeps_prefix_and_strips_separators() {
        fn big_int_token(src: &str) -> String {
            let mut lexer = Lexer::new(src);
            let token = lexer.next_token().expect("lexing should succeed");
            match token.kind {
                TokenKind::BigInt(text) => text,
                other => panic!("expected a BigInt token, got {other:?}"),
            }
        }
        assert_eq!(big_int_token("0x1Fn"), "0x1F");
        assert_eq!(big_int_token("0X1Fn"), "0x1F");
        assert_eq!(big_int_token("0o777n"), "0o777");
        assert_eq!(big_int_token("0B1010n"), "0b1010");
        assert_eq!(big_int_token("0x1_Fn"), "0x1F");
        // Decimal BigInts stay bare digits.
        assert_eq!(big_int_token("123n"), "123");
    }
}
