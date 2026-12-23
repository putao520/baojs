//! Recursive-descent parser for the P1 grammar. It mirrors the surface the
//! compiler consumes: P2+ constructs are still parsed into explicit AST nodes
//! where feasible so the compiler rejects them with an `Unsupported` error
//! instead of a syntax error.

use super::ast::*;
use super::lexer::{Keyword, LexError, Lexer, Punct, Token, TokenKind, keyword_for};
use super::span::{Position, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub line: u32,
}

impl ParseError {
    fn new(message: impl Into<String>, line: u32) -> Self {
        Self {
            message: message.into(),
            line,
        }
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyntaxError: {} (line {})", self.message, self.line)
    }
}

impl From<LexError> for ParseError {
    fn from(error: LexError) -> Self {
        Self {
            message: error.message,
            line: error.line,
        }
    }
}

pub type PResult<T> = Result<T, ParseError>;

const STRICT_RESERVED_WORDS: [&str; 9] = [
    "implements",
    "interface",
    "let",
    "package",
    "private",
    "protected",
    "public",
    "static",
    "yield",
];

const USE_STRICT_UNITS: [u16; 10] = [117, 115, 101, 32, 115, 116, 114, 105, 99, 116];

/// @trace REQ-PURE-015 one private-name environment (ECMA-262
/// AllPrivateNamesValid). `declared` collects `#name` class-element names
/// together with the accessor kind needed by the duplicate rule; `references`
/// collects `.#name` / `#name in obj` uses that must resolve against this
/// environment or an ancestor once the outermost class body is complete.
#[derive(Clone)]
struct PrivateEnv {
    parent: Option<usize>,
    declared: Vec<DeclaredPrivateName>,
    references: Vec<(String, u32)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrivateNameKind {
    NotAccessor,
    Getter,
    Setter,
}

#[derive(Clone)]
struct DeclaredPrivateName {
    name: String,
    kind: PrivateNameKind,
    is_static: bool,
}

#[derive(Clone)]
struct Snapshot<'a> {
    lexer: Lexer<'a>,
    current: Token,
    strict: bool,
    no_in: bool,
    in_function: bool,
    function_depth: usize,
    in_async: bool,
    in_generator: bool,
    in_params: bool,
    in_method: usize,
    in_derived_ctor: bool,
    in_class_static_block: bool,
    in_class_field_init: bool,
    cover_init_count: usize,
    breakable_depth: usize,
    continue_depth: usize,
    labels: Vec<(String, bool)>,
    super_property_allowed: bool,
    field_init_depth: Option<usize>,
    static_block_depth: Option<usize>,
    private_envs: Vec<PrivateEnv>,
    private_env_current: Option<usize>,
    /// @trace REQ-BAOJS-008 speculative parses must not leak module state.
    module_code: bool,
}

pub struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token,
    strict: bool,
    no_in: bool,
    in_function: bool,
    /// @trace REQ-PURE-015 the nesting depth of function-kind contexts
    /// (function declarations/expressions, methods, arrows). Class field
    /// initializers and static blocks sit at depth 0 of their own kind, so
    /// `arguments` and `super` remain illegal inside them.
    function_depth: usize,
    /// @trace REQ-PURE-015 inside an async function/method/arrow body or an
    /// async arrow's parameter list: `await` is an operator, not a name.
    in_async: bool,
    /// @trace REQ-PURE-015 inside a generator body: `yield` is an operator.
    in_generator: bool,
    /// @trace REQ-PURE-015 currently inside a formal parameter list (used for
    /// the strict-mode `eval`/`arguments` parameter rule of methods and for
    /// `await` parameters of async arrows).
    in_params: bool,
    /// @trace REQ-PURE-015 inside a class body: nested class-kind contexts
    /// (methods, accessors, static blocks) push and pop this counter.
    in_method: usize,
    /// @trace REQ-PURE-015 the innermost enclosing function is a derived class
    /// constructor (`super()` is legal there).
    in_derived_ctor: bool,
    /// @trace REQ-PURE-015 `super.prop` is legal only where a HomeObject
    /// exists: class methods, class field initializers, class static blocks
    /// and object-literal methods. Arrows inherit the flag; ordinary nested
    /// functions reset it.
    super_property_allowed: bool,
    /// @trace REQ-PURE-015 inside a class field initializer: `arguments`,
    /// `await`, `yield` and `super()` are illegal (the initializer is not a
    /// function). `field_init_depth` records the enclosing function nesting
    /// depth so a nested ordinary function resets the restriction while an
    /// arrow does not.
    in_class_field_init: bool,
    field_init_depth: Option<usize>,
    /// @trace REQ-PURE-015 inside a `static {}` block: `arguments`, `await`,
    /// `yield`, `return`, unlabelled break/continue and `super()` are illegal.
    in_class_static_block: bool,
    static_block_depth: Option<usize>,
    /// @trace REQ-PURE-015 private-name environments for AllPrivateNamesValid.
    private_envs: Vec<PrivateEnv>,
    private_env_current: Option<usize>,
    /// @trace REQ-PURE-015 duplicate-property-name context depth. The object
    /// literal `__proto__` duplicate rule is checked by the object-literal
    /// parser instead.
    cover_init_count: usize,
    breakable_depth: usize,
    continue_depth: usize,
    labels: Vec<(String, bool)>,
    /// @trace REQ-BAOJS-008 the parser is reading Module text (goal symbol
    /// Module): static import/export declarations and `import.meta` are legal
    /// only here.
    module_code: bool,
}

pub fn parse_script(source: &str) -> PResult<Script> {
    let mut parser = Parser::new(source, false)?;
    parser.parse_script_inner()
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, in_async: bool) -> PResult<Self> {
        let mut lexer = Lexer::new(source);
        lexer.set_function_context(in_async, false);
        let current = lexer.next_token()?;
        Ok(Self {
            lexer,
            current,
            strict: false,
            no_in: false,
            in_function: false,
            function_depth: 0,
            in_async,
            in_generator: false,
            in_params: false,
            in_method: 0,
            in_derived_ctor: false,
            super_property_allowed: false,
            in_class_field_init: false,
            field_init_depth: None,
            in_class_static_block: false,
            static_block_depth: None,
            private_envs: Vec::new(),
            private_env_current: None,
            cover_init_count: 0,
            breakable_depth: 0,
            continue_depth: 0,
            labels: Vec::new(),
            module_code: false,
        })
    }

    fn line(&self) -> u32 {
        self.current.span.start.line
    }

    fn error(&self, message: impl Into<String>) -> ParseError {
        ParseError::new(message, self.line())
    }

    fn at_punct(&self, punct: Punct) -> bool {
        self.current.is_punct(punct)
    }

    fn at_keyword(&self, keyword: Keyword) -> bool {
        self.current.is_keyword(keyword)
    }

    fn at_ident(&self, name: &str) -> bool {
        match &self.current.kind {
            TokenKind::Ident(word) | TokenKind::EscapedIdent(word) => word == name,
            _ => false,
        }
    }

    /// @trace REQ-PURE-015 a contextual keyword that must be spelled without
    /// Unicode escapes: `async`, `get`, `set`, `of`, `target`, `meta`,
    /// `using`, `await`, `yield`, `let` in identifier position.
    fn at_contextual(&self, name: &str) -> bool {
        matches!(&self.current.kind, TokenKind::Ident(word) if word == name)
    }

    fn at_eof(&self) -> bool {
        matches!(self.current.kind, TokenKind::Eof)
    }

    /// @trace REQ-BAOJS-041 synchronises the parser's grammar context into the
    /// lexer immediately before a token is requested, so template substitution
    /// lexical goals (`await`/`yield` followed by `/`) follow the parser's
    /// real async/generator state rather than a separate word list.
    fn sync_lexer_context(&mut self) {
        self.lexer
            .set_function_context(self.in_async, self.in_generator);
    }

    fn bump(&mut self) -> PResult<()> {
        self.sync_lexer_context();
        self.current = self.lexer.next_token()?;
        Ok(())
    }

    fn eat_punct(&mut self, punct: Punct) -> PResult<bool> {
        if self.at_punct(punct) {
            self.bump()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn eat_keyword(&mut self, keyword: Keyword) -> PResult<bool> {
        if self.at_keyword(keyword) {
            self.bump()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect_punct(&mut self, punct: Punct, what: &str) -> PResult<()> {
        if self.eat_punct(punct)? {
            Ok(())
        } else {
            Err(self.error(format!("expected `{punct:?}` {what}")))
        }
    }

    fn peek(&self) -> PResult<Token> {
        let mut lexer = self.lexer.clone();
        lexer.set_function_context(self.in_async, self.in_generator);
        Ok(lexer.next_token()?)
    }

    fn peek_second(&self) -> PResult<Token> {
        let mut lexer = self.lexer.clone();
        lexer.set_function_context(self.in_async, self.in_generator);
        let _ = lexer.next_token()?;
        Ok(lexer.next_token()?)
    }

    fn snapshot(&self) -> Snapshot<'a> {
        Snapshot {
            lexer: self.lexer.clone(),
            current: self.current.clone(),
            strict: self.strict,
            no_in: self.no_in,
            in_function: self.in_function,
            function_depth: self.function_depth,
            in_async: self.in_async,
            in_generator: self.in_generator,
            in_params: self.in_params,
            in_method: self.in_method,
            in_derived_ctor: self.in_derived_ctor,
            in_class_static_block: self.in_class_static_block,
            in_class_field_init: self.in_class_field_init,
            cover_init_count: self.cover_init_count,
            breakable_depth: self.breakable_depth,
            continue_depth: self.continue_depth,
            labels: self.labels.clone(),
            super_property_allowed: self.super_property_allowed,
            field_init_depth: self.field_init_depth,
            static_block_depth: self.static_block_depth,
            private_envs: self.private_envs.clone(),
            private_env_current: self.private_env_current,
            module_code: self.module_code,
        }
    }

    fn restore(&mut self, snapshot: Snapshot<'a>) {
        self.lexer = snapshot.lexer;
        self.current = snapshot.current;
        self.strict = snapshot.strict;
        self.no_in = snapshot.no_in;
        self.in_function = snapshot.in_function;
        self.function_depth = snapshot.function_depth;
        self.in_async = snapshot.in_async;
        self.in_generator = snapshot.in_generator;
        self.in_params = snapshot.in_params;
        self.in_method = snapshot.in_method;
        self.in_derived_ctor = snapshot.in_derived_ctor;
        self.in_class_static_block = snapshot.in_class_static_block;
        self.in_class_field_init = snapshot.in_class_field_init;
        self.cover_init_count = snapshot.cover_init_count;
        self.breakable_depth = snapshot.breakable_depth;
        self.continue_depth = snapshot.continue_depth;
        self.labels = snapshot.labels;
        self.super_property_allowed = snapshot.super_property_allowed;
        self.field_init_depth = snapshot.field_init_depth;
        self.static_block_depth = snapshot.static_block_depth;
        self.private_envs = snapshot.private_envs;
        self.private_env_current = snapshot.private_env_current;
        self.module_code = snapshot.module_code;
    }

    fn span_since(&self, start: Position) -> Span {
        Span::new(start, self.current.span.start)
    }

    fn expr(&self, kind: ExprKind, start: Position) -> Expr {
        Expr {
            kind,
            span: self.span_since(start),
        }
    }

    fn consume_semicolon(&mut self) -> PResult<()> {
        if self.eat_punct(Punct::Semicolon)? {
            return Ok(());
        }
        if self.at_punct(Punct::RBrace) || self.at_eof() || self.current.newline_before {
            return Ok(());
        }
        Err(self.error("expected `;`"))
    }

    fn relex_regex(&mut self) -> PResult<()> {
        let newline_before = self.current.newline_before;
        let start = self.current.span.start;
        self.lexer.reset_to(start);
        self.sync_lexer_context();
        let mut token = self.lexer.scan_regex()?;
        token.newline_before = newline_before;
        self.current = token;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Script and statement lists
    // ------------------------------------------------------------------

    fn parse_script_inner(&mut self) -> PResult<Script> {
        self.strict = false;
        // @trace REQ-BAOJS-008 the Script goal symbol never admits module
        // syntax, even if a caller reuses a parser instance.
        self.module_code = false;
        let body = self.parse_statement_list(Until::Eof, true, false, true)?;
        if !self.at_eof() {
            return Err(self.error("unexpected token after script body"));
        }
        // @trace REQ-PURE-015 an unconsumed cover-initialized name (`{a = 1}`
        // written as an object literal in expression position) is an early
        // error: it is only valid when the object is reinterpreted as a
        // destructuring pattern.
        if self.cover_init_count != 0 {
            return Err(self.error("cover-initialized name outside a destructuring binding"));
        }
        Ok(Script {
            strict: self.strict,
            body,
        })
    }

    fn parse_statement_list(
        &mut self,
        until: Until,
        top_level_script: bool,
        in_case: bool,
        allow_directives: bool,
    ) -> PResult<Vec<StmtListItem>> {
        let mut items = Vec::new();
        let mut directive_phase = allow_directives;
        // @trace REQ-PURE-015 a Use Strict Directive makes the whole body
        // strict, including legacy escape sequences in earlier prologue
        // string literals.
        let mut prologue_has_legacy_escape = false;
        loop {
            if self.at_eof() {
                break;
            }
            if self.terminator_reached(until) {
                break;
            }
            let item = self.parse_statement_list_item(top_level_script, in_case)?;
            if directive_phase {
                match directive_value(&item) {
                    Some((units, has_escape, legacy)) => {
                        if !has_escape && units.as_slice() == USE_STRICT_UNITS {
                            if prologue_has_legacy_escape {
                                return Err(self.error(
                                    "legacy octal escape is not allowed in a directive prologue \
                                     containing `use strict`",
                                ));
                            }
                            self.strict = true;
                        } else if legacy {
                            prologue_has_legacy_escape = true;
                        }
                    }
                    None => directive_phase = false,
                }
            }
            items.push(item);
        }
        self.check_list_declarations(&items, !top_level_script)?;
        Ok(items)
    }

    fn terminator_reached(&self, until: Until) -> bool {
        match until {
            Until::Eof => self.at_eof(),
            Until::RBrace => self.at_punct(Punct::RBrace),
            Until::Case => {
                self.at_punct(Punct::RBrace)
                    || self.at_keyword(Keyword::Case)
                    || self.at_keyword(Keyword::Default)
            }
        }
    }

    fn parse_statement_list_item(
        &mut self,
        top_level_script: bool,
        in_case: bool,
    ) -> PResult<StmtListItem> {
        let kind = self.current.kind.clone();
        // @trace REQ-PURE-015 a regular expression literal may begin a
        // statement; `parse_primary` re-lexes `/.../`, so the raw pattern text
        // (which may contain backslashes) must not be lexed as a normal token
        // sequence via the speculative `peek()` below.
        if matches!(
            &kind,
            TokenKind::Punct(Punct::Slash) | TokenKind::Punct(Punct::SlashEq)
        ) {
            let statement = self.parse_statement()?;
            return Ok(StmtListItem::Statement(Box::new(statement)));
        }
        let next = self.peek()?;
        let async_function_declaration = matches!(&kind, TokenKind::Ident(name) if name == "async")
            && matches!(&next.kind, TokenKind::Keyword(Keyword::Function))
            && !next.newline_before;
        let using_declaration = matches!(&kind, TokenKind::Ident(name) if name == "using")
            && !next.newline_before
            && matches!(
                &next.kind,
                TokenKind::Ident(_)
                    | TokenKind::EscapedIdent(_)
                    | TokenKind::Punct(Punct::LBracket)
                    | TokenKind::Punct(Punct::LBrace)
            );
        let await_using_declaration = if matches!(&kind, TokenKind::Ident(name) if name == "await")
            && !next.newline_before
            && matches!(&next.kind, TokenKind::Ident(name) if name == "using")
        {
            let second = self.peek_second()?;
            !second.newline_before
                && matches!(
                    &second.kind,
                    TokenKind::Ident(_)
                        | TokenKind::EscapedIdent(_)
                        | TokenKind::Punct(Punct::LBracket)
                        | TokenKind::Punct(Punct::LBrace)
                )
        } else {
            false
        };
        match kind {
            TokenKind::Keyword(Keyword::Function) => {
                let declaration = self.parse_function_declaration(false)?;
                Ok(StmtListItem::Declaration(Box::new(Decl::Function(
                    declaration,
                ))))
            }
            TokenKind::Keyword(Keyword::Var) => {
                let declaration = self.parse_var_declaration(false)?;
                Ok(StmtListItem::Statement(Box::new(Stmt::Var(declaration))))
            }
            TokenKind::Keyword(Keyword::Const) => {
                let declaration = self.parse_let_or_const(false)?;
                Ok(StmtListItem::Declaration(Box::new(Decl::Lexical(
                    declaration,
                ))))
            }
            TokenKind::Keyword(Keyword::Let) => {
                if self.let_binding_ahead()? {
                    let declaration = self.parse_let_or_const(false)?;
                    Ok(StmtListItem::Declaration(Box::new(Decl::Lexical(
                        declaration,
                    ))))
                } else {
                    let statement = self.parse_statement()?;
                    Ok(StmtListItem::Statement(Box::new(statement)))
                }
            }
            _ if async_function_declaration => {
                self.bump()?; // async
                let declaration = self.parse_function_declaration(true)?;
                Ok(StmtListItem::Declaration(Box::new(Decl::Function(
                    declaration,
                ))))
            }
            _ if using_declaration => {
                if top_level_script || in_case {
                    return Err(self.error("using declarations are not allowed here"));
                }
                let declaration = self.parse_using_declaration(false, false)?;
                Ok(StmtListItem::Declaration(Box::new(Decl::Lexical(
                    declaration,
                ))))
            }
            _ if await_using_declaration => {
                if top_level_script || in_case {
                    return Err(self.error("using declarations are not allowed here"));
                }
                let declaration = self.parse_using_declaration(true, false)?;
                Ok(StmtListItem::Declaration(Box::new(Decl::Lexical(
                    declaration,
                ))))
            }
            TokenKind::Keyword(Keyword::Class) => {
                let start = self.current.span.start;
                let (name, heritage, elements) = self.parse_class(true)?;
                let Some(name) = name else {
                    return Err(self.error("a class declaration requires a name"));
                };
                let span = self.span_since(start);
                Ok(StmtListItem::Declaration(Box::new(Decl::Class(
                    crate::parser::ClassExpression {
                        name: Some(name),
                        heritage,
                        elements,
                        span,
                    },
                ))))
            }
            TokenKind::Keyword(Keyword::Import) => {
                if matches!(
                    self.peek()?.kind,
                    TokenKind::Punct(Punct::LParen) | TokenKind::Punct(Punct::Dot)
                ) {
                    let statement = self.parse_statement()?;
                    Ok(StmtListItem::Statement(Box::new(statement)))
                } else {
                    Err(self.error("import declarations are not supported"))
                }
            }
            TokenKind::Keyword(Keyword::Export) => {
                Err(self.error("export declarations are not supported"))
            }
            _ => {
                let statement = self.parse_statement()?;
                Ok(StmtListItem::Statement(Box::new(statement)))
            }
        }
    }

    fn let_binding_ahead(&self) -> PResult<bool> {
        Ok(matches!(
            self.peek()?.kind,
            TokenKind::Ident(_)
                | TokenKind::EscapedIdent(_)
                | TokenKind::Keyword(Keyword::Let)
                | TokenKind::Punct(Punct::LBracket)
                | TokenKind::Punct(Punct::LBrace)
        ))
    }

    fn using_declaration_ahead(&self) -> PResult<bool> {
        let next = self.peek()?;
        Ok(!next.newline_before
            && matches!(
                next.kind,
                TokenKind::Ident(_)
                    | TokenKind::EscapedIdent(_)
                    | TokenKind::Punct(Punct::LBracket)
                    | TokenKind::Punct(Punct::LBrace)
            ))
    }
}

// ---------------------------------------------------------------------------
// @trace REQ-BAOJS-008 Module goal symbol (ECMA-262 2022 §16.2)
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-008 Parse `source` with the Module goal symbol.
///
/// Module code is always strict. Top-level `await` is legal (§16.2
/// StatementListItem[+Await]); the module-level early errors of §16.2.1.1,
/// §16.2.2.1 and §16.2.3.1 are enforced here. Static import/export
/// declarations are only accepted by this entry point; `parse_script` keeps
/// rejecting them.
pub fn parse_module(source: &str) -> PResult<Module> {
    let mut parser = Parser::new(source, true)?;
    parser.parse_module_inner()
}

impl<'a> Parser<'a> {
    fn parse_module_inner(&mut self) -> PResult<Module> {
        self.strict = true;
        self.module_code = true;
        // @trace REQ-BAOJS-008 top-level await: `await` is an operator at the
        // module top level and a reserved binding name there; nested ordinary
        // functions reset the flag through `with_function_context`.
        self.in_async = true;
        let mut body = Vec::new();
        let mut lexical_names: Vec<String> = Vec::new();
        let mut var_names: Vec<String> = Vec::new();
        let mut exported_names: Vec<String> = Vec::new();
        let mut exported_bindings: Vec<String> = Vec::new();
        while !self.at_eof() {
            let item = self.parse_module_item()?;
            module_item_lexical_names(&item, &mut lexical_names);
            module_item_var_names(&item, &mut var_names);
            module_item_exported_names(&item, &mut exported_names);
            module_item_exported_bindings(&item, &mut exported_bindings);
            body.push(item);
        }
        // §16.2.1.1 ModuleBody early errors that need the whole body.
        for (index, name) in lexical_names.iter().enumerate() {
            if lexical_names[..index].contains(name) {
                return Err(self.error(format!("duplicate lexical declaration `{name}`")));
            }
        }
        for name in &lexical_names {
            if var_names.contains(name) {
                return Err(self.error(format!("`{name}` is declared both lexically and with var")));
            }
        }
        for (index, name) in exported_names.iter().enumerate() {
            if exported_names[..index].contains(name) {
                return Err(self.error(format!("duplicate export name `{name}`")));
            }
        }
        for name in &exported_bindings {
            if !lexical_names.contains(name) && !var_names.contains(name) {
                return Err(self.error(format!(
                    "exported binding `{name}` is not declared in the module"
                )));
            }
        }
        Ok(Module { strict: true, body })
    }

    fn parse_module_item(&mut self) -> PResult<ModuleItem> {
        match self.current.kind.clone() {
            TokenKind::Keyword(Keyword::Import) => {
                let next = self.peek()?;
                if matches!(
                    next.kind,
                    TokenKind::Punct(Punct::LParen) | TokenKind::Punct(Punct::Dot)
                ) {
                    let statement = self.parse_statement()?;
                    Ok(ModuleItem::Statement(StmtListItem::Statement(Box::new(
                        statement,
                    ))))
                } else {
                    Ok(ModuleItem::Import(self.parse_import_declaration()?))
                }
            }
            TokenKind::Keyword(Keyword::Export) => {
                Ok(ModuleItem::Export(self.parse_export_declaration()?))
            }
            // @trace REQ-BAOJS-008 `using` declarations stay illegal at the
            // module top level (no enclosing disposal scope), exactly like the
            // script top level.
            _ => Ok(ModuleItem::Statement(
                self.parse_statement_list_item(true, false)?,
            )),
        }
    }

    fn expect_contextual_word(&mut self, word: &str) -> PResult<()> {
        if self.at_contextual(word) {
            self.bump()?;
            Ok(())
        } else {
            Err(self.error(format!("expected `{word}`")))
        }
    }

    fn parse_module_specifier(&mut self) -> PResult<ModuleSpecifier> {
        let TokenKind::String { units, legacy, .. } = self.current.kind.clone() else {
            return Err(self.error("expected a module specifier string"));
        };
        if legacy {
            return Err(self.error("legacy octal escape is not allowed in a module specifier"));
        }
        let span = self.current.span;
        self.bump()?;
        Ok(ModuleSpecifier {
            value: String::from_utf16_lossy(&units),
            span,
        })
    }

    fn parse_import_declaration(&mut self) -> PResult<ImportDeclaration> {
        let start = self.current.span.start;
        self.bump()?; // import
        if matches!(&self.current.kind, TokenKind::String { .. }) {
            let module_request = self.parse_module_specifier()?;
            self.consume_semicolon()?;
            return Ok(ImportDeclaration::SideEffect { module_request });
        }
        let mut default_binding = None;
        let mut namespace_binding = None;
        let mut named_imports = None;
        if self.at_punct(Punct::Star) {
            namespace_binding = Some(self.parse_namespace_import_binding()?);
        } else if self.at_punct(Punct::LBrace) {
            named_imports = Some(self.parse_named_imports()?);
        } else {
            default_binding = Some(self.parse_binding_identifier(false)?);
            if self.eat_punct(Punct::Comma)? {
                if self.at_punct(Punct::Star) {
                    namespace_binding = Some(self.parse_namespace_import_binding()?);
                } else if self.at_punct(Punct::LBrace) {
                    named_imports = Some(self.parse_named_imports()?);
                } else {
                    return Err(self.error("expected `*` or `{` after an import clause"));
                }
            }
        }
        self.expect_contextual_word("from")?;
        let module_request = self.parse_module_specifier()?;
        self.consume_semicolon()?;
        // §16.2.2.1: the BoundNames of an ImportDeclaration are duplicate free.
        let mut names: Vec<String> = Vec::new();
        if let Some(binding) = &default_binding {
            names.push(binding.name.clone());
        }
        if let Some(binding) = &namespace_binding {
            names.push(binding.name.clone());
        }
        if let Some(named) = &named_imports {
            for specifier in &named.specifiers {
                names.push(specifier.local.name.clone());
            }
        }
        for (index, name) in names.iter().enumerate() {
            if names[..index].contains(name) {
                return Err(self.error(format!("duplicate import binding `{name}`")));
            }
        }
        let span = self.span_since(start);
        Ok(ImportDeclaration::Clause {
            clause: ImportClause {
                default_binding,
                namespace_binding,
                named_imports,
            },
            module_request,
            span,
        })
    }

    /// @trace REQ-BAOJS-008 `* as ImportedBinding`.
    fn parse_namespace_import_binding(&mut self) -> PResult<Identifier> {
        self.expect_punct(Punct::Star, "to start a namespace import")?;
        self.expect_contextual_word("as")?;
        self.parse_binding_identifier(false)
    }

    fn parse_named_imports(&mut self) -> PResult<NamedImports> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LBrace, "to start named imports")?;
        let mut specifiers = Vec::new();
        let mut trailing_comma = false;
        loop {
            if self.eat_punct(Punct::RBrace)? {
                break;
            }
            specifiers.push(self.parse_import_specifier()?);
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RBrace, "to close named imports")?;
                break;
            }
            if self.at_punct(Punct::RBrace) {
                trailing_comma = true;
                self.bump()?;
                break;
            }
        }
        Ok(NamedImports {
            specifiers,
            trailing_comma,
            span: self.span_since(start),
        })
    }

    fn parse_import_specifier(&mut self) -> PResult<ImportSpecifier> {
        let start = self.current.span.start;
        let as_follows = matches!(
            &self.current.kind,
            TokenKind::Ident(_) | TokenKind::EscapedIdent(_) | TokenKind::Keyword(_)
        ) && matches!(&self.peek()?.kind, TokenKind::Ident(word) if word == "as");
        if !as_follows && !matches!(&self.current.kind, TokenKind::String { .. }) {
            // Plain `ImportedBinding`: full BindingIdentifier checks apply.
            let local = self.parse_binding_identifier(false)?;
            let imported = ModuleExportName::Name(local.clone());
            return Ok(ImportSpecifier {
                imported,
                local,
                span: self.span_since(start),
            });
        }
        let imported = self.parse_module_export_name()?;
        self.expect_contextual_word("as")?;
        let local = self.parse_binding_identifier(false)?;
        Ok(ImportSpecifier {
            imported,
            local,
            span: self.span_since(start),
        })
    }

    /// @trace REQ-BAOJS-008 `ModuleExportName : IdentifierName | StringLiteral`
    /// (ECMA-262 2022 §16.2). A string name must be well-formed UTF-16.
    fn parse_module_export_name(&mut self) -> PResult<ModuleExportName> {
        match self.current.kind.clone() {
            TokenKind::Ident(name) | TokenKind::EscapedIdent(name) => {
                let span = self.current.span;
                self.bump()?;
                Ok(ModuleExportName::Name(Identifier {
                    name,
                    span: Span::new(span.start, span.start),
                }))
            }
            TokenKind::Keyword(keyword) => {
                let span = self.current.span;
                self.bump()?;
                Ok(ModuleExportName::Name(Identifier {
                    name: keyword.text().to_owned(),
                    span: Span::new(span.start, span.start),
                }))
            }
            TokenKind::String { units, .. } => {
                let Ok(value) = String::from_utf16(&units) else {
                    return Err(self.error("a string export name must be well-formed UTF-16"));
                };
                self.bump()?;
                Ok(ModuleExportName::String(value))
            }
            _ => Err(self.error("expected an identifier or string export name")),
        }
    }

    fn parse_export_declaration(&mut self) -> PResult<ExportDeclaration> {
        let start = self.current.span.start;
        self.bump()?; // export
        if self.at_punct(Punct::Star) {
            self.bump()?;
            let export_from = if self.at_contextual("as") {
                self.bump()?;
                ExportFromClause::Namespace {
                    name: self.parse_module_export_name()?,
                }
            } else {
                ExportFromClause::All
            };
            self.expect_contextual_word("from")?;
            let module_request = self.parse_module_specifier()?;
            self.consume_semicolon()?;
            let span = self.span_since(start);
            return Ok(ExportDeclaration::From {
                export_from,
                module_request,
                span,
            });
        }
        if self.at_punct(Punct::LBrace) {
            let named = self.parse_named_exports()?;
            let span = self.span_since(start);
            if self.at_contextual("from") {
                self.bump()?;
                let module_request = self.parse_module_specifier()?;
                self.consume_semicolon()?;
                let span = self.span_since(start);
                return Ok(ExportDeclaration::From {
                    export_from: ExportFromClause::Named(named),
                    module_request,
                    span,
                });
            }
            self.check_named_exports_references(&named)?;
            self.consume_semicolon()?;
            return Ok(ExportDeclaration::Named { named, span });
        }
        if self.at_keyword(Keyword::Default) {
            self.bump()?;
            // @trace REQ-BAOJS-008 `export default [lookahead ∉ { function,
            // async [no LineTerminator here] function, class }]
            // AssignmentExpression ;` — the lookahead selects the declaration
            // forms; everything else is the expression form.
            let async_function_ahead = matches!(&self.current.kind, TokenKind::Ident(word) if word == "async")
                && {
                    let next = self.peek()?;
                    matches!(next.kind, TokenKind::Keyword(Keyword::Function))
                        && !next.newline_before
                };
            let value = if self.at_keyword(Keyword::Class) {
                let (name, heritage, elements) = self.parse_class(false)?;
                let span = self.span_since(start);
                DefaultExport::Class(ClassExpression {
                    name,
                    heritage,
                    elements,
                    span,
                })
            } else if self.at_keyword(Keyword::Function) {
                DefaultExport::Function(self.parse_default_export_function(false)?)
            } else if async_function_ahead {
                self.bump()?; // async
                DefaultExport::Function(self.parse_default_export_function(true)?)
            } else {
                DefaultExport::Expression(self.parse_assignment()?)
            };
            self.consume_semicolon()?;
            let span = self.span_since(start);
            return Ok(ExportDeclaration::Default { value, span });
        }
        let item = self.parse_statement_list_item(true, false)?;
        // @trace REQ-BAOJS-008 only `export VariableStatement` and
        // `export Declaration` exist; any other statement is a syntax error.
        let is_variable_statement = matches!(&item, StmtListItem::Statement(statement) if matches!(**statement, Stmt::Var(_)));
        if !is_variable_statement && !matches!(item, StmtListItem::Declaration(_)) {
            return Err(self.error("expected a declaration after `export`"));
        }
        let span = self.span_since(start);
        Ok(ExportDeclaration::Declaration { item, span })
    }

    /// @trace REQ-BAOJS-008 `export default function` parses as a Hoistable
    /// Declaration; the shared expression parser therefore always produces
    /// `ExprKind::Function` here. Any other shape is a grammar-invariant
    /// violation, not a recoverable input error.
    fn parse_default_export_function(&mut self, is_async: bool) -> PResult<FunctionExpression> {
        let expression = self.parse_function_expression(is_async)?;
        let span = expression.span;
        match expression.kind {
            ExprKind::Function(function) => Ok(function),
            _ => Err(ParseError::new(
                "export default declaration did not parse to a function",
                span.start.line,
            )),
        }
    }

    fn parse_named_exports(&mut self) -> PResult<NamedExports> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LBrace, "to start named exports")?;
        let mut specifiers = Vec::new();
        let mut trailing_comma = false;
        loop {
            if self.eat_punct(Punct::RBrace)? {
                break;
            }
            let specifier_start = self.current.span.start;
            let local = self.parse_module_export_name()?;
            let exported = if self.at_contextual("as") {
                self.bump()?;
                Some(self.parse_module_export_name()?)
            } else {
                None
            };
            specifiers.push(ExportSpecifier {
                local,
                exported,
                span: self.span_since(specifier_start),
            });
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RBrace, "to close named exports")?;
                break;
            }
            if self.at_punct(Punct::RBrace) {
                trailing_comma = true;
                self.bump()?;
                break;
            }
        }
        Ok(NamedExports {
            specifiers,
            trailing_comma,
            span: self.span_since(start),
        })
    }

    /// @trace REQ-BAOJS-008 §16.2.3.1 early errors for `export { ... };`
    /// without a `from` clause: a string literal is not a valid referenced
    /// binding, and every referenced IdentifierName is treated as an
    /// IdentifierReference (so ReservedWords and `implements`…`static` are
    /// rejected). Nested closures are irrelevant here: a bare NamedExports
    /// has no child grammar.
    fn check_named_exports_references(&self, named: &NamedExports) -> PResult<()> {
        for specifier in &named.specifiers {
            let ModuleExportName::Name(identifier) = &specifier.local else {
                return Err(
                    self.error("a string literal is only valid in `export ... from` named exports")
                );
            };
            self.reject_escaped_reserved_word(&identifier.name)?;
            if keyword_for(&identifier.name).is_some() {
                return Err(self.error(format!(
                    "`{}` is a ReservedWord and cannot be exported as a reference",
                    identifier.name
                )));
            }
            if STRICT_RESERVED_WORDS.contains(&identifier.name.as_str()) {
                return Err(self.error(format!("`{}` is reserved in strict mode", identifier.name)));
            }
            // @trace REQ-BAOJS-008 with the Module goal symbol `await` is a
            // ReservedWord (§12.1 `[+Await]`), so it cannot be referenced.
            if identifier.name == "await" {
                return Err(self.error("`await` is reserved in module code"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    Eof,
    RBrace,
    Case,
}

fn directive_value(item: &StmtListItem) -> Option<(Vec<u16>, bool, bool)> {
    let StmtListItem::Statement(statement) = item else {
        return None;
    };
    let Stmt::Expression(expression) = &**statement else {
        return None;
    };
    let ExprKind::Literal(Literal {
        kind:
            LiteralKind::String {
                units,
                has_escape,
                legacy,
            },
        ..
    }) = &expression.kind
    else {
        return None;
    };
    Some((units.clone(), *has_escape, *legacy))
}

impl<'a> Parser<'a> {
    fn parse_statement(&mut self) -> PResult<Stmt> {
        match self.current.kind.clone() {
            TokenKind::Punct(Punct::LBrace) => Ok(Stmt::Block(self.parse_block()?)),
            TokenKind::Punct(Punct::Semicolon) => {
                self.bump()?;
                Ok(Stmt::Empty)
            }
            TokenKind::Keyword(Keyword::Var) => {
                let declaration = self.parse_var_declaration(false)?;
                Ok(Stmt::Var(declaration))
            }
            TokenKind::Keyword(Keyword::Const) => {
                Err(self.error("lexical declaration is not allowed here"))
            }
            TokenKind::Keyword(Keyword::Let) => {
                if self.let_binding_ahead()? {
                    Err(self.error("lexical declaration is not allowed here"))
                } else {
                    self.parse_expression_statement()
                }
            }
            TokenKind::Keyword(Keyword::If) => self.parse_if(),
            TokenKind::Keyword(Keyword::While) => self.parse_while(),
            TokenKind::Keyword(Keyword::Do) => self.parse_do_while(),
            TokenKind::Keyword(Keyword::For) => self.parse_for(),
            TokenKind::Keyword(Keyword::Switch) => self.parse_switch(),
            TokenKind::Keyword(Keyword::Continue) => {
                self.bump()?;
                let label = self.optional_label()?;
                self.consume_semicolon()?;
                if let Some(label) = &label {
                    let exists = self.labels.iter().any(|(name, _)| name == &label.name);
                    if !exists {
                        return Err(self.error("unknown label in continue statement"));
                    }
                    let is_loop = self
                        .labels
                        .iter()
                        .rev()
                        .find(|(name, _)| name == &label.name)
                        .map(|(_, is_loop)| *is_loop)
                        .unwrap_or(false);
                    if !is_loop {
                        return Err(self.error("continue label must refer to a loop"));
                    }
                } else if self.continue_depth == 0 {
                    return Err(self.error("continue statement outside a loop"));
                }
                Ok(Stmt::Continue { label })
            }
            TokenKind::Keyword(Keyword::Break) => {
                self.bump()?;
                let label = self.optional_label()?;
                self.consume_semicolon()?;
                if let Some(label) = &label {
                    if !self.labels.iter().any(|(name, _)| name == &label.name) {
                        return Err(self.error("unknown label in break statement"));
                    }
                } else if self.breakable_depth == 0 {
                    return Err(self.error("break statement outside a loop or switch"));
                }
                Ok(Stmt::Break { label })
            }
            TokenKind::Keyword(Keyword::Return) => {
                if !self.in_function {
                    return Err(self.error("return statement outside a function"));
                }
                self.bump()?;
                let value = if self.current.newline_before
                    || self.at_punct(Punct::RBrace)
                    || self.at_eof()
                    || self.at_punct(Punct::Semicolon)
                {
                    None
                } else {
                    Some(self.parse_expression()?)
                };
                self.consume_semicolon()?;
                Ok(Stmt::Return { value })
            }
            TokenKind::Keyword(Keyword::Throw) => {
                self.bump()?;
                if self.current.newline_before {
                    return Err(self.error("illegal newline after throw"));
                }
                let value = self.parse_expression()?;
                self.consume_semicolon()?;
                Ok(Stmt::Throw(value))
            }
            TokenKind::Keyword(Keyword::Try) => {
                // @trace REQ-PURE-015: the whole try statement is preserved so
                // the compiler can lower the exception control flow.
                self.bump()?;
                let try_block = self.parse_block()?;
                let mut catch_parameter = None;
                let mut catch_block = None;
                if self.eat_keyword(Keyword::Catch)? {
                    if self.eat_punct(Punct::LParen)? {
                        catch_parameter = Some(Box::new(self.parse_binding_target(false)?));
                        self.expect_punct(Punct::RParen, "after catch parameter")?;
                    }
                    catch_block = Some(self.parse_block()?);
                }
                let finally_block = if self.eat_keyword(Keyword::Finally)? {
                    Some(self.parse_block()?)
                } else {
                    None
                };
                if catch_block.is_none() && finally_block.is_none() {
                    return Err(self.error("missing catch or finally after try"));
                }
                // @trace REQ-PURE-015 early errors (ECMA-262 TryStatement):
                // duplicate catch-parameter binding names; the catch parameter
                // against the catch block's lexically declared names (let,
                // const, using, function and class declarations); and, for a
                // destructuring parameter, against the catch block's var
                // declarations. A simple identifier parameter may shadow
                // `var` declarations (Annex B.3.5 web-compatibility rule), and
                // the try block is a sibling scope, so it has no rules.
                if let (Some(parameter), Some(block)) = (&catch_parameter, &catch_block) {
                    let mut catch_names: Vec<String> = Vec::new();
                    collect_binding_names(parameter, &mut catch_names);
                    for (index, name) in catch_names.iter().enumerate() {
                        if catch_names[..index].contains(name) {
                            return Err(
                                self.error(format!("duplicate catch parameter binding `{name}`"))
                            );
                        }
                    }
                    if let Some(name) = find_catch_lexical_conflict(block, &catch_names) {
                        return Err(self.error(format!(
                            "catch parameter `{name}` conflicts with a lexical declaration in the catch block"
                        )));
                    }
                    if !matches!(**parameter, Binding::Identifier(_))
                        && let Some(name) = find_catch_var_conflict(block, &catch_names)
                    {
                        return Err(self.error(format!(
                            "catch parameter `{name}` conflicts with a var declaration in the catch block"
                        )));
                    }
                }
                Ok(Stmt::Try {
                    try_block,
                    catch_parameter,
                    catch_block,
                    finally_block,
                })
            }
            TokenKind::Keyword(Keyword::With) => {
                if self.strict {
                    return Err(self.error("with statement is not allowed in strict mode"));
                }
                self.bump()?;
                self.expect_punct(Punct::LParen, "after with")?;
                let object = self.parse_expression()?;
                self.expect_punct(Punct::RParen, "after with object")?;
                let body = Box::new(self.parse_statement()?);
                Ok(Stmt::With { object, body })
            }
            TokenKind::Keyword(Keyword::Debugger) => {
                self.bump()?;
                self.consume_semicolon()?;
                Ok(Stmt::Debugger)
            }
            TokenKind::Keyword(Keyword::Function) => {
                Err(self.error("function declaration is not allowed here"))
            }
            TokenKind::Keyword(Keyword::Class) => {
                Err(self.error("class declaration is not allowed here"))
            }
            TokenKind::Ident(name) if name == "async" => {
                let next = self.peek()?;
                if matches!(next.kind, TokenKind::Keyword(Keyword::Function))
                    && !next.newline_before
                {
                    return Err(self.error("function declaration is not allowed here"));
                }
                let label_check = matches!(next.kind, TokenKind::Punct(Punct::Colon));
                if label_check {
                    let label = self.parse_identifier_reference()?;
                    self.expect_punct(Punct::Colon, "after label")?;
                    self.check_label_duplicate(&label.name)?;
                    let is_loop = matches!(
                        self.current.kind,
                        TokenKind::Keyword(Keyword::While)
                            | TokenKind::Keyword(Keyword::Do)
                            | TokenKind::Keyword(Keyword::For)
                    );
                    self.labels.push((label.name.clone(), is_loop));
                    let body = self.parse_statement()?;
                    self.labels.pop();
                    return Ok(Stmt::Labelled {
                        label,
                        body: Box::new(body),
                    });
                }
                let statement = self.parse_expression_statement()?;
                Ok(statement)
            }
            TokenKind::Ident(_) | TokenKind::EscapedIdent(_) => {
                let next = self.peek()?;
                if next.is_punct(Punct::Colon) {
                    let label = self.parse_identifier_reference()?;
                    self.expect_punct(Punct::Colon, "after label")?;
                    self.check_label_duplicate(&label.name)?;
                    let is_loop = matches!(
                        self.current.kind,
                        TokenKind::Keyword(Keyword::While)
                            | TokenKind::Keyword(Keyword::Do)
                            | TokenKind::Keyword(Keyword::For)
                    );
                    self.labels.push((label.name.clone(), is_loop));
                    let body = self.parse_statement()?;
                    self.labels.pop();
                    return Ok(Stmt::Labelled {
                        label,
                        body: Box::new(body),
                    });
                }
                self.parse_expression_statement()
            }
            TokenKind::Keyword(Keyword::Import) => {
                let next = self.peek()?;
                if matches!(
                    next.kind,
                    TokenKind::Punct(Punct::LParen) | TokenKind::Punct(Punct::Dot)
                ) {
                    self.parse_expression_statement()
                } else {
                    Err(self.error("import declarations are not supported"))
                }
            }
            TokenKind::Keyword(Keyword::Export) => {
                Err(self.error("export declarations are not supported"))
            }
            _ => self.parse_expression_statement(),
        }
    }

    fn check_label_duplicate(&mut self, name: &str) -> PResult<()> {
        if self.labels.iter().any(|(existing, _)| existing == name) {
            return Err(self.error(format!("duplicate label `{name}`")));
        }
        Ok(())
    }

    fn parse_expression_statement(&mut self) -> PResult<Stmt> {
        let expression = self.parse_expression()?;
        self.consume_semicolon()?;
        Ok(Stmt::Expression(expression))
    }

    fn parse_block(&mut self) -> PResult<Block> {
        self.expect_punct(Punct::LBrace, "to start a block")?;
        let statements = self.parse_statement_list(Until::RBrace, false, false, false)?;
        self.expect_punct(Punct::RBrace, "to close a block")?;
        Ok(Block { statements })
    }

    fn parse_if(&mut self) -> PResult<Stmt> {
        self.bump()?;
        self.expect_punct(Punct::LParen, "after if")?;
        let cond = self.parse_expression()?;
        self.expect_punct(Punct::RParen, "after if condition")?;
        let then_branch = Box::new(self.parse_statement()?);
        let else_branch = if self.eat_keyword(Keyword::Else)? {
            Some(Box::new(self.parse_statement()?))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_branch,
            else_branch,
        })
    }

    fn parse_while(&mut self) -> PResult<Stmt> {
        self.bump()?;
        self.expect_punct(Punct::LParen, "after while")?;
        let cond = self.parse_expression()?;
        self.expect_punct(Punct::RParen, "after while condition")?;
        let saved_break = self.breakable_depth;
        let saved_continue = self.continue_depth;
        self.breakable_depth += 1;
        self.continue_depth += 1;
        let body = Box::new(self.parse_statement()?);
        self.breakable_depth = saved_break;
        self.continue_depth = saved_continue;
        Ok(Stmt::While { cond, body })
    }

    fn parse_do_while(&mut self) -> PResult<Stmt> {
        self.bump()?;
        let saved_break = self.breakable_depth;
        let saved_continue = self.continue_depth;
        self.breakable_depth += 1;
        self.continue_depth += 1;
        let body = Box::new(self.parse_statement()?);
        self.breakable_depth = saved_break;
        self.continue_depth = saved_continue;
        if !self.eat_keyword(Keyword::While)? {
            return Err(self.error("expected `while` after do body"));
        }
        self.expect_punct(Punct::LParen, "after do")?;
        let cond = self.parse_expression()?;
        self.expect_punct(Punct::RParen, "after do-while condition")?;
        // @trace REQ-PURE-015 ASI rule 1: the preceding token is `)` and the
        // inserted semicolon becomes the do-while's terminating semicolon, so it
        // is inserted even without a newline (e.g. `do break; while (0) x = 42;`).
        if !self.eat_punct(Punct::Semicolon)? {
            // Accept any offending token via ASI; nothing to consume.
        }
        Ok(Stmt::DoWhile { body, cond })
    }

    fn parse_switch(&mut self) -> PResult<Stmt> {
        self.bump()?;
        self.expect_punct(Punct::LParen, "after switch")?;
        let value = self.parse_expression()?;
        self.expect_punct(Punct::RParen, "after switch discriminant")?;
        self.expect_punct(Punct::LBrace, "to start switch cases")?;
        let mut cases = Vec::new();
        let mut default_seen = false;
        let saved_break = self.breakable_depth;
        self.breakable_depth += 1;
        while !self.at_punct(Punct::RBrace) {
            if self.at_eof() {
                return Err(self.error("unexpected end of input inside switch"));
            }
            let condition = if self.eat_keyword(Keyword::Case)? {
                Some(self.parse_expression()?)
            } else if self.eat_keyword(Keyword::Default)? {
                if default_seen {
                    return Err(
                        self.error("a switch statement may only declare one default clause")
                    );
                }
                default_seen = true;
                None
            } else {
                return Err(self.error("expected `case` or `default` in switch"));
            };
            self.expect_punct(Punct::Colon, "after case or default clause")?;
            let body = self.parse_statement_list(Until::Case, false, true, false)?;
            cases.push(Case { condition, body });
        }
        self.breakable_depth = saved_break;
        self.expect_punct(Punct::RBrace, "to close switch")?;
        // @trace REQ-PURE-015 CaseBlock early errors: the case clauses share
        // one lexical scope, so lexical names may not repeat across clauses
        // and may not collide with the block's var-declared names.
        self.check_case_block_declarations(&cases)?;
        Ok(Stmt::Switch { value, cases })
    }

    fn check_case_block_declarations(&self, cases: &[Case]) -> PResult<()> {
        let mut lexical: Vec<String> = Vec::new();
        for case in cases {
            for item in &case.body {
                let StmtListItem::Declaration(declaration) = item else {
                    continue;
                };
                match &**declaration {
                    Decl::Lexical(lexical_decl) => {
                        let mut names = Vec::new();
                        for variable in lexical_decl.variables() {
                            collect_binding_names(&variable.binding, &mut names);
                        }
                        for name in names {
                            if lexical.contains(&name) {
                                return Err(
                                    self.error(format!("duplicate lexical declaration `{name}`"))
                                );
                            }
                            lexical.push(name);
                        }
                    }
                    Decl::Class(class) => {
                        // @trace REQ-BAOJS-005 a class declaration binds its
                        // own name as a lexical in the enclosing scope.
                        let name = class
                            .name
                            .as_ref()
                            .map(|identifier| identifier.name.clone())
                            .expect("class declarations always carry a name");
                        if lexical.contains(&name) {
                            return Err(
                                self.error(format!("duplicate lexical declaration `{name}`"))
                            );
                        }
                        lexical.push(name);
                    }
                    Decl::Function(function) => {
                        if lexical.contains(&function.name.name) {
                            return Err(self.error(format!(
                                "duplicate lexical declaration `{}`",
                                function.name.name
                            )));
                        }
                        lexical.push(function.name.name.clone());
                    }
                    Decl::Unsupported(_) => {}
                }
            }
        }
        let mut vars = Vec::new();
        for case in cases {
            for item in &case.body {
                collect_var_names_item(item, &mut vars, false);
            }
        }
        for name in &lexical {
            if vars.contains(name) {
                return Err(self.error(format!("`{name}` is declared both lexically and with var")));
            }
        }
        Ok(())
    }

    fn optional_label(&mut self) -> PResult<Option<Identifier>> {
        // @trace REQ-PURE-015 `break`/`continue` are restricted productions:
        // no LineTerminator may appear before the label, so `break\nFOR1;`
        // evaluates the break without a label.
        if !self.current.newline_before
            && matches!(
                self.current.kind,
                TokenKind::Ident(_) | TokenKind::EscapedIdent(_)
            )
        {
            Ok(Some(self.parse_identifier_reference()?))
        } else {
            Ok(None)
        }
    }

    fn parse_for(&mut self) -> PResult<Stmt> {
        self.bump()?;
        let mut is_await = false;
        if matches!(&self.current.kind, TokenKind::Ident(name) if name == "await") {
            let next = self.peek()?;
            if next.is_punct(Punct::LParen) {
                // `for await (...)`
                is_await = true;
                self.bump()?;
            }
        }
        if is_await && !self.in_async {
            return Err(self.error("`for await` is only allowed inside an async function"));
        }
        self.expect_punct(Punct::LParen, "after for")?;

        let saved_no_in = self.no_in;
        self.no_in = true;

        let mut init = None;
        let mut for_in_of = None;
        if self.at_punct(Punct::Semicolon) {
            init = None;
        } else if self.at_keyword(Keyword::Var) {
            let declaration = self.parse_var_declaration(true)?;
            if self.at_keyword(Keyword::In) {
                self.bump()?;
                self.no_in = false;
                let right = self.parse_expression()?;
                for_in_of = Some((ForLoopInitializer::Var(declaration), right, true));
            } else if self.at_contextual("of") {
                if declaration_has_initializer_var(&declaration) {
                    return Err(self.error("a for-of head declaration may not have an initializer"));
                }
                self.bump()?;
                self.no_in = false;
                // @trace REQ-PURE-015 the for-of assignment expression is
                // parsed with [+In], so `for (var [x = 'a' in {}] of …)` keeps
                // the `in` inside the pattern's default initializer.
                let saved_head_no_in = self.no_in;
                let _ = saved_head_no_in;
                let right = self.parse_assignment()?;
                for_in_of = Some((ForLoopInitializer::Var(declaration), right, false));
            } else {
                init = Some(ForLoopInitializer::Var(declaration));
            }
        } else if self.at_keyword(Keyword::Const)
            || (self.at_keyword(Keyword::Let) && self.let_binding_ahead()?)
        {
            let declaration = self.parse_let_or_const(true)?;
            if self.at_keyword(Keyword::In) {
                if is_await
                    || declaration_variable_count(&declaration) != 1
                    || declaration_has_initializer_lexical(&declaration)
                {
                    return Err(self.error(
                        "a for-in head declaration must bind exactly one name with no initializer",
                    ));
                }
                self.bump()?;
                self.no_in = false;
                let right = self.parse_expression()?;
                for_in_of = Some((ForLoopInitializer::Lexical(declaration), right, true));
            } else if self.at_contextual("of") {
                if declaration_has_initializer_lexical(&declaration)
                    || declaration_variable_count(&declaration) != 1
                {
                    return Err(self.error(
                        "a for-of head declaration must bind exactly one name with no initializer",
                    ));
                }
                self.bump()?;
                self.no_in = false;
                let right = self.parse_assignment()?;
                for_in_of = Some((ForLoopInitializer::Lexical(declaration), right, false));
            } else {
                init = Some(ForLoopInitializer::Lexical(declaration));
            }
        } else if self.at_contextual("using") && self.using_declaration_ahead()? {
            let declaration = self.parse_using_declaration(false, true)?;
            if self.at_keyword(Keyword::In) {
                return Err(self.error("`using` declarations are not allowed in a for-in head"));
            } else if self.at_contextual("of") {
                if declaration_has_initializer_lexical(&declaration) {
                    return Err(self.error("a for-of head declaration may not have an initializer"));
                }
                self.bump()?;
                self.no_in = false;
                let right = self.parse_assignment()?;
                for_in_of = Some((ForLoopInitializer::Lexical(declaration), right, false));
            } else {
                init = Some(ForLoopInitializer::Lexical(declaration));
            }
        } else {
            // @trace REQ-PURE-015 cover grammar: a brace/bracket-led for head
            // is reparsed as `AssignmentPattern[+In]` when it turns out to be a
            // for-in/of head, so its pattern initializers may contain `in`
            // (`for ({ x = 'x' in {} } of …)`). Parse it with [+In] first and
            // fall back to the original [~In] goal when it is an ordinary `for`
            // initializer or the `in`-separated for-in head.
            let braced_head = self.at_punct(Punct::LBrace) || self.at_punct(Punct::LBracket);
            let snapshot = if braced_head {
                Some(self.snapshot())
            } else {
                None
            };
            if braced_head {
                self.no_in = false;
            }
            let mut expression = self.parse_expression()?;
            let lhs_is_async = matches!(&expression.kind, ExprKind::Identifier(identifier) if identifier.name == "async");
            let for_of_head = self.at_contextual("of") && !lhs_is_async;
            if let (true, Some(snapshot)) = (braced_head && !for_of_head, snapshot) {
                self.restore(snapshot);
                self.no_in = true;
                expression = self.parse_expression()?;
            }
            if self.at_keyword(Keyword::In) {
                let target = self.expression_to_assign_target(expression, true)?;
                self.bump()?;
                let right = self.parse_expression()?;
                for_in_of = Some((target_to_for_head(target), right, true));
            } else if self.at_contextual("of") && !lhs_is_async {
                let target = self.expression_to_assign_target(expression, true)?;
                self.bump()?;
                let right = self.parse_assignment()?;
                for_in_of = Some((target_to_for_head(target), right, false));
            } else {
                init = Some(ForLoopInitializer::Expression(expression));
            }
        }

        if let Some((left, right, is_in)) = for_in_of {
            if is_await && is_in {
                return Err(self.error("`for await` requires an `of` clause"));
            }
            self.no_in = saved_no_in;
            self.expect_punct(Punct::RParen, "after for-in/of header")?;
            let saved_break = self.breakable_depth;
            let saved_continue = self.continue_depth;
            self.breakable_depth += 1;
            self.continue_depth += 1;
            let body = Box::new(self.parse_statement()?);
            self.breakable_depth = saved_break;
            self.continue_depth = saved_continue;
            if let ForLoopInitializer::Lexical(declaration) = &left {
                self.check_for_head_bound_names(declaration, &body)?;
            }
            if is_in {
                return Ok(Stmt::ForIn { left, right, body });
            }
            return Ok(Stmt::ForOf {
                left,
                right,
                body,
                r#await: is_await,
            });
        }

        if is_await {
            return Err(self.error("`for await` requires an `of` clause"));
        }
        if !self.at_punct(Punct::Semicolon) {
            return Err(self.error("expected `;` after for initializer"));
        }
        self.bump()?;
        self.no_in = saved_no_in;
        let cond = if self.at_punct(Punct::Semicolon) {
            None
        } else {
            Some(self.parse_expression()?)
        };
        self.expect_punct(Punct::Semicolon, "after for condition")?;
        let step = if self.at_punct(Punct::RParen) {
            None
        } else {
            Some(self.parse_expression()?)
        };
        self.expect_punct(Punct::RParen, "after for header")?;
        self.no_in = saved_no_in;
        let saved_break = self.breakable_depth;
        let saved_continue = self.continue_depth;
        self.breakable_depth += 1;
        self.continue_depth += 1;
        let body = Box::new(self.parse_statement()?);
        self.breakable_depth = saved_break;
        self.continue_depth = saved_continue;
        if let Some(ForLoopInitializer::Lexical(declaration)) = &init {
            self.check_for_head_bound_names(declaration, &body)?;
        }
        Ok(Stmt::For {
            init,
            cond,
            step,
            body,
        })
    }

    /// @trace REQ-PURE-015 ECMA-262 14.7.1.1: a `for` head's bound names may
    /// not reappear among the statement body's lexically or var-declared
    /// names.
    fn check_for_head_bound_names(&self, declaration: &LexicalDecl, body: &Stmt) -> PResult<()> {
        let mut bound = Vec::new();
        for variable in declaration.variables() {
            collect_binding_names(&variable.binding, &mut bound);
        }
        let mut lexical = Vec::new();
        if let Stmt::Block(block) = body {
            collect_block_lexical_names(block, &mut lexical);
        }
        if let Some(name) = bound.iter().find(|name| lexical.contains(name)) {
            return Err(self.error(format!(
                "for head binding `{name}` conflicts with a lexical declaration in its statement"
            )));
        }
        let mut vars = Vec::new();
        collect_var_names_statement(body, &mut vars);
        if let Some(name) = bound.iter().find(|name| vars.contains(name)) {
            return Err(self.error(format!(
                "for head binding `{name}` conflicts with a var declaration in its statement"
            )));
        }
        Ok(())
    }
}

/// @trace REQ-BAOJS-014 a `for-in`/`for-of` assignment head keeps its
/// DestructuringAssignmentTarget shape: a pattern-headed target is carried as
/// `ForLoopInitializer::Pattern` so the compiler lowers it with `bind_pattern`
/// instead of an expression shape that can only fail to compile.
fn target_to_for_head(target: AssignTarget) -> ForLoopInitializer {
    match target {
        AssignTarget::Identifier(identifier) => ForLoopInitializer::Expression(Expr {
            kind: ExprKind::Identifier(identifier),
            span: Span::new(Position::default(), Position::default()),
        }),
        AssignTarget::Access(access) => ForLoopInitializer::Expression(Expr {
            kind: ExprKind::PropertyAccess(access),
            span: Span::new(Position::default(), Position::default()),
        }),
        AssignTarget::Pattern(pattern) => ForLoopInitializer::Pattern(pattern),
    }
}

impl<'a> Parser<'a> {
    fn parse_var_declaration(&mut self, in_for_header: bool) -> PResult<VarDeclaration> {
        self.bump()?; // var
        let mut variables = Vec::new();
        loop {
            let binding = self.parse_binding_target(false)?;
            let init = if self.eat_punct(Punct::Eq)? {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            variables.push(Variable { binding, init });
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        if !in_for_header {
            self.consume_semicolon()?;
        }
        Ok(VarDeclaration::Var(variables))
    }

    fn parse_let_or_const(&mut self, in_for_header: bool) -> PResult<LexicalDecl> {
        let is_const = self.at_keyword(Keyword::Const);
        self.bump()?; // const or let
        let mut variables = Vec::new();
        let mut names: Vec<String> = Vec::new();
        loop {
            let binding = self.parse_binding_target(true)?;
            let mut binding_names = Vec::new();
            collect_binding_names(&binding, &mut binding_names);
            for name in &binding_names {
                if names.contains(name) {
                    return Err(self.error(format!("duplicate lexical binding `{name}`")));
                }
                names.push(name.clone());
            }
            let init = if self.eat_punct(Punct::Eq)? {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            if is_const && init.is_none() && !in_for_header {
                return Err(self.error("missing initializer in const declaration"));
            }
            variables.push(Variable { binding, init });
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        if !in_for_header {
            self.consume_semicolon()?;
        }
        if is_const {
            Ok(LexicalDecl::Const(variables))
        } else {
            Ok(LexicalDecl::Let(variables))
        }
    }

    fn parse_using_declaration(
        &mut self,
        await_using: bool,
        in_for_header: bool,
    ) -> PResult<LexicalDecl> {
        if await_using {
            self.bump()?; // await
        }
        self.bump()?; // using
        let mut variables = Vec::new();
        let mut names: Vec<String> = Vec::new();
        loop {
            // @trace REQ-PURE-015 `using` declarations only admit a plain
            // BindingIdentifier; a destructuring binding pattern is an early
            // error.
            if self.at_punct(Punct::LBracket) || self.at_punct(Punct::LBrace) {
                return Err(
                    self.error("a using declaration requires a binding identifier, not a pattern")
                );
            }
            let binding = self.parse_binding_target(true)?;
            let mut binding_names = Vec::new();
            collect_binding_names(&binding, &mut binding_names);
            for name in &binding_names {
                if names.contains(name) {
                    return Err(self.error(format!("duplicate lexical binding `{name}`")));
                }
                names.push(name.clone());
            }
            let init = if self.eat_punct(Punct::Eq)? {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            if init.is_none() && !in_for_header {
                return Err(self.error("using declaration requires an initializer"));
            }
            variables.push(Variable { binding, init });
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        if !in_for_header {
            self.consume_semicolon()?;
        }
        Ok(if await_using {
            LexicalDecl::AwaitUsing(variables)
        } else {
            LexicalDecl::Using(variables)
        })
    }

    fn parse_binding_target(&mut self, lexical: bool) -> PResult<Binding> {
        if self.at_punct(Punct::LBracket) {
            Ok(Binding::Pattern(Pattern::Array(
                self.parse_array_binding_pattern(lexical)?,
            )))
        } else if self.at_punct(Punct::LBrace) {
            Ok(Binding::Pattern(Pattern::Object(
                self.parse_object_binding_pattern(lexical)?,
            )))
        } else {
            Ok(Binding::Identifier(self.parse_binding_identifier(lexical)?))
        }
    }

    fn parse_binding_identifier(&mut self, lexical: bool) -> PResult<Identifier> {
        match self.current.kind.clone() {
            TokenKind::Ident(name) | TokenKind::EscapedIdent(name) => {
                // @trace REQ-PURE-015 Identifier : IdentifierName but not
                // ReservedWord (ECMA-262 §12.1). An escaped spelling of a
                // ReservedWord is a valid IdentifierName (object keys/member
                // access below), but in a BindingIdentifier position it is
                // an early error. `let` is the one future-reserved word that
                // is a valid identifier in sloppy code; the strict-mode
                // arm of `check_binding_name` already rejects it there.
                if matches!(self.current.kind, TokenKind::EscapedIdent(_)) {
                    self.reject_escaped_reserved_word(&name)?;
                }
                self.check_binding_name(&name, lexical)?;
                let start = self.current.span.start;
                self.bump()?;
                Ok(Identifier {
                    name,
                    span: Span::new(start, start),
                })
            }
            TokenKind::Keyword(Keyword::Let) => {
                if self.strict || lexical {
                    return Err(self.error("`let` is not a valid binding name here"));
                }
                let start = self.current.span.start;
                self.bump()?;
                Ok(Identifier {
                    name: "let".to_owned(),
                    span: Span::new(start, start),
                })
            }
            _ => Err(self.error("expected a binding identifier")),
        }
    }

    /// @trace REQ-PURE-015 context-sensitive reserved words for a name in
    /// binding or reference position: `await` is reserved in async code, in
    /// class field initializers and in class static blocks; `yield` is
    /// reserved in generator code. The name string is used, so escaped
    /// spellings (`await`) are rejected identically.
    fn check_contextual_name(&self, name: &str) -> PResult<()> {
        if self.in_async && name == "await" {
            return Err(self.error("`await` is reserved in async code"));
        }
        if self.in_generator && name == "yield" {
            return Err(self.error("`yield` is reserved in generator code"));
        }
        if (self.in_class_static_block || self.in_class_field_init) && name == "await" {
            return Err(
                self.error("`await` is not allowed in a class static block or field initializer")
            );
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 `ContainsArguments`: an `arguments` identifier
    /// reference inside a class field initializer or static block is an early
    /// error. The flag is not cleared by nested class bodies (ContainsArguments
    /// recurses through them), and arrows keep it, while an ordinary nested
    /// function resets it.
    fn check_arguments_reference(&self, name: &str) -> PResult<()> {
        if name == "arguments" && (self.in_class_field_init || self.in_class_static_block) {
            return Err(self
                .error("`arguments` is not allowed in a class field initializer or static block"));
        }
        Ok(())
    }

    fn check_binding_name(&self, name: &str, lexical: bool) -> PResult<()> {
        if lexical && name == "let" {
            return Err(self.error("`let` is not a valid lexical binding name"));
        }
        self.check_contextual_name(name)?;
        if self.strict {
            if STRICT_RESERVED_WORDS.contains(&name) {
                return Err(self.error(format!("`{name}` is reserved in strict mode")));
            }
            if name == "eval" || name == "arguments" {
                return Err(self.error(format!("`{name}` cannot be a binding name in strict mode")));
            }
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 `Identifier : IdentifierName but not ReservedWord`
    /// (ECMA-262 §12.1): a spelling with Unicode escapes has the StringValue of
    /// its decoded text, so it is a ReservedWord like any other and is not a
    /// valid Identifier. IdentifierName positions (property names, member
    /// access) keep accepting it through their own arms. `let` is exempt: it
    /// is a valid Identifier in sloppy code, and the lexical/strict gates
    /// reject it where it is reserved.
    fn reject_escaped_reserved_word(&self, name: &str) -> PResult<()> {
        match keyword_for(name) {
            Some(Keyword::Let) | None => Ok(()),
            Some(_) => Err(self.error(format!(
                "`{name}` must not contain unicode escape sequences in an identifier"
            ))),
        }
    }

    fn parse_array_binding_pattern(
        &mut self,
        lexical: bool,
    ) -> PResult<Vec<Option<PatternElement>>> {
        self.expect_punct(Punct::LBracket, "to start an array pattern")?;
        let mut elements = Vec::new();
        loop {
            if self.eat_punct(Punct::RBracket)? {
                break;
            }
            if self.at_punct(Punct::Comma) {
                elements.push(None);
                self.bump()?;
                continue;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let binding = self.parse_binding_target(lexical)?;
                elements.push(Some(PatternElement::Rest(binding)));
                if self.at_punct(Punct::Comma) {
                    return Err(
                        self.error("rest element must be the last element in an array pattern")
                    );
                }
                self.expect_punct(Punct::RBracket, "to close an array pattern")?;
                break;
            }
            let binding = self.parse_binding_target(lexical)?;
            let default_init = if self.eat_punct(Punct::Eq)? {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            elements.push(Some(PatternElement::Single {
                binding,
                default_init,
            }));
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RBracket, "to close an array pattern")?;
                break;
            }
        }
        Ok(elements)
    }

    fn parse_object_binding_pattern(&mut self, lexical: bool) -> PResult<Vec<PatternProperty>> {
        self.expect_punct(Punct::LBrace, "to start an object pattern")?;
        let mut properties = Vec::new();
        loop {
            if self.eat_punct(Punct::RBrace)? {
                break;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let binding = self.parse_binding_target(lexical)?;
                properties.push(PatternProperty::Rest(binding));
                if !self.at_punct(Punct::RBrace) {
                    return Err(
                        self.error("rest element must be the last element in an object pattern")
                    );
                }
                self.bump()?;
                break;
            }
            if self.at_punct(Punct::LBracket) {
                self.bump()?;
                let expression = self.parse_assignment()?;
                self.expect_punct(Punct::RBracket, "to close a computed key")?;
                self.expect_punct(Punct::Colon, "after a computed pattern key")?;
                let value = self.parse_pattern_element(lexical)?;
                properties.push(PatternProperty::Property {
                    key: PropertyName::Computed(expression),
                    value,
                });
            } else if matches!(&self.current.kind, TokenKind::Ident(_))
                || (self.at_keyword(Keyword::Let) && !self.strict)
            {
                let name = match self.current.kind.clone() {
                    TokenKind::Ident(name) => name,
                    TokenKind::Keyword(Keyword::Let) => "let".to_owned(),
                    _ => unreachable!(),
                };
                let start = self.current.span.start;
                self.bump()?;
                if self.eat_punct(Punct::Colon)? {
                    let value = self.parse_pattern_element(lexical)?;
                    properties.push(PatternProperty::Property {
                        key: PropertyName::Literal(name),
                        value,
                    });
                } else {
                    let identifier = Identifier {
                        name: name.clone(),
                        span: Span::new(start, start),
                    };
                    self.check_binding_name(&identifier.name, lexical)?;
                    let default_init = if self.eat_punct(Punct::Eq)? {
                        Some(self.parse_assignment()?)
                    } else {
                        None
                    };
                    properties.push(PatternProperty::Property {
                        key: PropertyName::Literal(name),
                        value: PatternElement::Single {
                            binding: Binding::Identifier(identifier),
                            default_init,
                        },
                    });
                }
            } else {
                let key = self.parse_property_name()?;
                self.expect_punct(Punct::Colon, "after an object pattern key")?;
                let value = self.parse_pattern_element(lexical)?;
                properties.push(PatternProperty::Property { key, value });
            }
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RBrace, "to close an object pattern")?;
                break;
            }
        }
        Ok(properties)
    }

    fn parse_pattern_element(&mut self, lexical: bool) -> PResult<PatternElement> {
        let binding = self.parse_binding_target(lexical)?;
        let default_init = if self.eat_punct(Punct::Eq)? {
            Some(self.parse_assignment()?)
        } else {
            None
        };
        Ok(PatternElement::Single {
            binding,
            default_init,
        })
    }

    fn parse_function_declaration(&mut self, is_async: bool) -> PResult<FunctionDecl> {
        self.bump()?; // function
        let is_generator = self.eat_punct(Punct::Star)?;
        let name = self.parse_binding_identifier(false)?;
        // @trace REQ-PURE-015 an async function may not be named `await`, and
        // a generator may not be named `yield`.
        if is_async && name.name == "await" {
            return Err(self.error("an async function may not be named `await`"));
        }
        if is_generator && name.name == "yield" {
            return Err(self.error("a generator may not be named `yield`"));
        }
        let (params, body) =
            self.with_function_context(is_async, is_generator, false, |parser| {
                let params = parser.parse_formal_parameters()?;
                parser.in_params = false;
                let body = parser.parse_function_body()?;
                Ok((params, body))
            })?;
        let effective_strict = self.strict || body.strict;
        self.validate_function(&params, &body, effective_strict)?;
        // @trace REQ-PURE-015 a function whose body is strict code may not be
        // named `eval` or `arguments` (IsStrictBody rule).
        if body.strict && (name.name == "eval" || name.name == "arguments") {
            return Err(self.error(format!(
                "`{}` is not a valid function name in strict mode",
                name.name
            )));
        }
        Ok(FunctionDecl {
            name,
            params,
            body,
            is_generator,
            is_async,
        })
    }

    /// @trace REQ-PURE-015 runs `f` with the grammar parameters of an ordinary
    /// function kind. Nested ordinary functions reset `super`, `new.target`,
    /// field-initializer and static-block restrictions; arrows inherit them
    /// through `arrow_context` instead.
    fn with_function_context<T>(
        &mut self,
        is_async: bool,
        is_generator: bool,
        is_method: bool,
        f: impl FnOnce(&mut Self) -> PResult<T>,
    ) -> PResult<T> {
        let saved_async = self.in_async;
        let saved_generator = self.in_generator;
        let saved_params = self.in_params;
        let saved_method = self.in_method;
        let saved_derived = self.in_derived_ctor;
        let saved_function_depth = self.function_depth;
        let saved_field_init = self.in_class_field_init;
        let saved_static_block = self.in_class_static_block;
        let saved_super = self.super_property_allowed;
        let saved_field_base = self.field_init_depth;
        let saved_static_base = self.static_block_depth;
        self.in_async = is_async;
        self.in_generator = is_generator;
        self.in_params = true;
        self.in_method = if is_method { 1 } else { 0 };
        self.in_derived_ctor = false;
        self.function_depth = self.function_depth.saturating_add(1);
        self.in_class_field_init = false;
        self.in_class_static_block = false;
        self.field_init_depth = None;
        self.static_block_depth = None;
        self.super_property_allowed = is_method;
        let result = f(self);
        self.in_async = saved_async;
        self.in_generator = saved_generator;
        self.in_params = saved_params;
        self.in_method = saved_method;
        self.in_derived_ctor = saved_derived;
        self.function_depth = saved_function_depth;
        self.in_class_field_init = saved_field_init;
        self.in_class_static_block = saved_static_block;
        self.super_property_allowed = saved_super;
        self.field_init_depth = saved_field_base;
        self.static_block_depth = saved_static_base;
        result
    }

    fn parse_formal_parameters(&mut self) -> PResult<FormalParameterList> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LParen, "to start a parameter list")?;
        let mut params = Vec::new();
        if !self.at_punct(Punct::RParen) {
            loop {
                let param_start = self.current.span.start;
                if self.at_punct(Punct::Ellipsis) {
                    self.bump()?;
                    let binding = self.parse_binding_target(false)?;
                    params.push(FormalParameter {
                        binding,
                        init: None,
                        is_rest: true,
                        span: Span::new(param_start, self.current.span.start),
                    });
                    self.expect_punct(Punct::RParen, "after a rest parameter")?;
                    break;
                }
                let binding = self.parse_binding_target(false)?;
                let init = if self.eat_punct(Punct::Eq)? {
                    Some(self.parse_assignment()?)
                } else {
                    None
                };
                params.push(FormalParameter {
                    binding,
                    init,
                    is_rest: false,
                    span: Span::new(param_start, self.current.span.start),
                });
                if !self.eat_punct(Punct::Comma)? {
                    self.expect_punct(Punct::RParen, "to close a parameter list")?;
                    break;
                }
                if self.at_punct(Punct::RParen) {
                    self.bump()?;
                    break;
                }
            }
        } else {
            self.bump()?;
        }
        Ok(FormalParameterList {
            params,
            span: Span::new(start, self.current.span.start),
        })
    }

    fn parse_function_body(&mut self) -> PResult<FunctionBody> {
        let saved_strict = self.strict;
        let saved_in_function = self.in_function;
        let saved_breakable = self.breakable_depth;
        let saved_continue = self.continue_depth;
        let saved_labels = std::mem::take(&mut self.labels);
        let saved_no_in = self.no_in;
        self.in_function = true;
        self.breakable_depth = 0;
        self.continue_depth = 0;
        self.no_in = false;

        self.expect_punct(Punct::LBrace, "to start a function body")?;
        let mut body = Vec::new();
        let mut directive_phase = true;
        let mut own_strict = false;
        // @trace REQ-PURE-015 legacy escapes in prologue strings conflict with
        // a later `use strict` directive.
        let mut prologue_has_legacy_escape = false;
        while !self.at_punct(Punct::RBrace) {
            if self.at_eof() {
                return Err(self.error("unexpected end of input inside a function body"));
            }
            let item = self.parse_statement_list_item(false, false)?;
            if directive_phase {
                match directive_value(&item) {
                    Some((units, has_escape, legacy)) => {
                        if !has_escape && units.as_slice() == USE_STRICT_UNITS {
                            if prologue_has_legacy_escape {
                                return Err(self.error(
                                    "legacy octal escape is not allowed in a directive prologue \
                                     containing `use strict`",
                                ));
                            }
                            own_strict = true;
                            self.strict = true;
                        } else if legacy {
                            prologue_has_legacy_escape = true;
                        }
                    }
                    None => directive_phase = false,
                }
            }
            body.push(item);
        }
        self.bump()?; // }
        self.check_list_declarations(&body, false)?;

        self.strict = saved_strict;
        self.in_function = saved_in_function;
        self.breakable_depth = saved_breakable;
        self.continue_depth = saved_continue;
        self.labels = saved_labels;
        self.no_in = saved_no_in;
        Ok(FunctionBody {
            strict: own_strict,
            body,
        })
    }

    /// @trace REQ-PURE-015 formal-parameter and function-body early errors.
    /// `unique` marks arrows, whose parameter list is a
    /// UniqueFormalParameters: duplicates are always a SyntaxError there.
    fn validate_function(
        &mut self,
        params: &FormalParameterList,
        body: &FunctionBody,
        effective_strict: bool,
    ) -> PResult<()> {
        self.validate_formals(params, body, effective_strict, false)
    }

    fn validate_formals(
        &mut self,
        params: &FormalParameterList,
        body: &FunctionBody,
        effective_strict: bool,
        unique: bool,
    ) -> PResult<()> {
        let mut names = Vec::new();
        let mut non_simple = false;
        for parameter in &params.params {
            if parameter.is_rest || parameter.init.is_some() || !parameter.is_identifier() {
                non_simple = true;
            }
            collect_binding_names(&parameter.binding, &mut names);
        }
        if effective_strict {
            for name in &names {
                if STRICT_RESERVED_WORDS.contains(&name.as_str()) {
                    return Err(self.error(format!("`{name}` is reserved in strict mode")));
                }
                if name == "eval" || name == "arguments" {
                    return Err(self.error(format!(
                        "`{name}` cannot be a parameter name in strict mode"
                    )));
                }
            }
        }
        if unique || effective_strict || non_simple {
            let mut seen = Vec::new();
            for name in &names {
                if seen.contains(name) {
                    return Err(self.error(format!("duplicate parameter name `{name}`")));
                }
                seen.push(name.clone());
            }
        }
        if body.strict && non_simple {
            return Err(
                self.error("use strict directive is not allowed with a non-simple parameter list")
            );
        }
        let mut lexical = Vec::new();
        for item in &body.body {
            match item {
                StmtListItem::Declaration(declaration) => match &**declaration {
                    Decl::Lexical(lexical_decl) => {
                        for variable in lexical_decl.variables() {
                            collect_binding_names(&variable.binding, &mut lexical);
                        }
                    }
                    // A class declaration binds a lexical name in the
                    // function body, so it may not collide with a parameter.
                    // @trace REQ-BAOJS-005 class declaration collision with a
                    // parameter binding.
                    Decl::Class(class) => lexical.push(
                        class
                            .name
                            .as_ref()
                            .map(|identifier| identifier.name.clone())
                            .expect("class declarations always carry a name"),
                    ),
                    Decl::Function(_) | Decl::Unsupported(_) => {}
                },
                StmtListItem::Statement(_) => {}
            }
        }
        for name in &lexical {
            if names.contains(name) {
                return Err(self.error(format!(
                    "lexical binding `{name}` conflicts with a parameter"
                )));
            }
        }
        Ok(())
    }

    /// @trace REQ-PURE-015 a full ClassTail parse: name, optional heritage and
    /// a real ClassBody with every early-error rule applied. `is_declaration`
    /// selects the binding-name requirement.
    fn parse_class(
        &mut self,
        is_declaration: bool,
    ) -> PResult<(Option<Identifier>, Option<Box<Expr>>, Vec<ClassElement>)> {
        self.bump()?; // class
        // @trace REQ-PURE-015 all parts of a ClassDeclaration/ClassExpression
        // are strict mode code.
        let saved_strict = self.strict;
        self.strict = true;
        let name = if matches!(
            self.current.kind,
            TokenKind::Ident(_) | TokenKind::EscapedIdent(_)
        ) {
            Some(self.parse_binding_identifier(false)?)
        } else {
            None
        };
        if is_declaration && name.is_none() {
            return Err(self.error("a class declaration requires a name"));
        }
        let heritage = if self.eat_keyword(Keyword::Extends)? {
            Some(Box::new(self.parse_lhs_expression()?))
        } else {
            None
        };
        // @trace REQ-PURE-015 class bodies are not async/generator/function
        // frames. The field-initializer/static-block flags stay in place so
        // the Contains rules recurse through nested class definitions.
        let saved_async = self.in_async;
        let saved_generator = self.in_generator;
        let saved_function = self.in_function;
        let saved_method = self.in_method;
        let saved_derived = self.in_derived_ctor;
        let saved_super = self.super_property_allowed;
        let saved_breakable = self.breakable_depth;
        let saved_continue = self.continue_depth;
        let saved_no_in = self.no_in;
        let saved_labels = std::mem::take(&mut self.labels);
        self.in_async = false;
        self.in_generator = false;
        self.in_function = false;
        self.in_method = 0;
        self.in_derived_ctor = false;
        self.super_property_allowed = false;
        self.breakable_depth = 0;
        self.continue_depth = 0;
        self.no_in = false;
        let elements = self.parse_class_body(heritage.is_some())?;
        self.strict = saved_strict;
        self.in_async = saved_async;
        self.in_generator = saved_generator;
        self.in_function = saved_function;
        self.in_method = saved_method;
        self.in_derived_ctor = saved_derived;
        self.super_property_allowed = saved_super;
        self.breakable_depth = saved_breakable;
        self.continue_depth = saved_continue;
        self.no_in = saved_no_in;
        self.labels = saved_labels;
        Ok((name, heritage, elements))
    }

    fn parse_class_body(&mut self, has_heritage: bool) -> PResult<Vec<ClassElement>> {
        self.expect_punct(Punct::LBrace, "to start a class body")?;
        let env = PrivateEnv {
            parent: self.private_env_current,
            declared: Vec::new(),
            references: Vec::new(),
        };
        let env_index = self.private_envs.len();
        self.private_envs.push(env);
        let saved_env = self.private_env_current;
        self.private_env_current = Some(env_index);
        let mut constructor: Option<Span> = None;
        let mut elements: Vec<ClassElement> = Vec::new();
        let mut proto_names: Vec<String> = Vec::new();
        while !self.at_punct(Punct::RBrace) {
            if self.at_eof() {
                return Err(self.error("unexpected end of input inside a class body"));
            }
            if self.eat_punct(Punct::Semicolon)? {
                continue;
            }
            let element =
                self.parse_class_element(&mut constructor, &mut proto_names, has_heritage)?;
            elements.push(element);
        }
        self.bump()?; // }
        self.validate_class_body(&elements, &proto_names, has_heritage)?;
        // @trace REQ-PURE-015 AllPrivateNamesValid is deferred to the
        // outermost class body: an outer class may declare a private name
        // after a nested class body textually ends, and the nested
        // environment's parent chain is only complete then.
        if self.private_envs[env_index].parent.is_none() {
            for index in env_index..self.private_envs.len() {
                let references = std::mem::take(&mut self.private_envs[index].references);
                for (name, line) in references {
                    if !self.private_name_resolves(index, &name) {
                        return Err(ParseError::new(
                            format!("unresolved private name `#{name}`"),
                            line,
                        ));
                    }
                }
            }
            self.private_envs.truncate(env_index);
        }
        self.private_env_current = saved_env;
        Ok(elements)
    }

    fn private_name_resolves(&self, index: usize, name: &str) -> bool {
        let mut current = Some(index);
        while let Some(environment) = current {
            if self.private_envs[environment]
                .declared
                .iter()
                .any(|declared| declared.name == name)
            {
                return true;
            }
            current = self.private_envs[environment].parent;
        }
        false
    }

    /// @trace REQ-PURE-015 records a `.#name` / `#name in obj` reference in the
    /// innermost private-name environment. References outside any class body
    /// are early errors on their own.
    fn record_private_reference(&mut self, name: &str) -> PResult<()> {
        let Some(index) = self.private_env_current else {
            return Err(self.error(format!(
                "private name `#{name}` is only allowed inside a class body"
            )));
        };
        let line = self.line();
        self.private_envs[index]
            .references
            .push((name.to_owned(), line));
        Ok(())
    }

    /// @trace REQ-PURE-015 ClassBody early errors that need the completed
    /// element list: duplicate `constructor` methods, duplicate private names
    /// (getter/setter pairs excepted), and static/prototype name environment
    /// collisions (`static prototype` members are always illegal).
    fn validate_class_body(
        &mut self,
        elements: &[ClassElement],
        proto_names: &[String],
        _has_heritage: bool,
    ) -> PResult<()> {
        let mut constructor_count = 0usize;
        for element in elements {
            let ClassElement::Method(method) = element else {
                continue;
            };
            if !method.is_static
                && let ClassElementName::Literal(name) = &method.name
                && name == "constructor"
            {
                constructor_count += 1;
            }
        }
        if constructor_count > 1 {
            return Err(self.error("a class body may only declare one constructor"));
        }
        // `super()` in a base-class constructor is rejected while the body is
        // parsed (`in_derived_ctor == false`), so no body walk is needed here.
        let mut privates: Vec<DeclaredPrivateName> = Vec::new();
        for element in elements {
            let (element_name, is_static, kind) = match element {
                ClassElement::Method(method) => (
                    &method.name,
                    method.is_static,
                    Some(match method.kind {
                        ClassMethodKind::Getter => PrivateNameKind::Getter,
                        ClassMethodKind::Setter => PrivateNameKind::Setter,
                        ClassMethodKind::Method => PrivateNameKind::NotAccessor,
                    }),
                ),
                ClassElement::Field(field) => (&field.name, field.is_static, None),
                ClassElement::StaticBlock(_) => continue,
            };
            let ClassElementName::Private(private) = element_name else {
                continue;
            };
            if private == "constructor" {
                return Err(self.error("a private name may not be `#constructor`"));
            }
            let kind = kind.unwrap_or(PrivateNameKind::NotAccessor);
            if let Some(existing) = privates
                .iter_mut()
                .find(|existing| existing.name == *private)
            {
                let pair_ok = existing.kind != kind
                    && existing.is_static == is_static
                    && matches!(
                        (existing.kind, kind),
                        (PrivateNameKind::Getter, PrivateNameKind::Setter)
                            | (PrivateNameKind::Setter, PrivateNameKind::Getter)
                    );
                if !pair_ok {
                    return Err(self.error(format!("duplicate private name `#{private}`")));
                }
            } else {
                privates.push(DeclaredPrivateName {
                    name: private.clone(),
                    kind,
                    is_static,
                });
            }
        }
        let _ = proto_names;
        Ok(())
    }

    /// @trace REQ-PURE-015 one ClassElement: a method/accessor, a field, a
    /// static block or an empty element. `constructor` placement rules and
    /// the `static prototype` ban are recorded here and checked by
    /// `validate_class_body`.
    fn parse_class_element(
        &mut self,
        constructor: &mut Option<Span>,
        proto_names: &mut Vec<String>,
        has_heritage: bool,
    ) -> PResult<ClassElement> {
        let start = self.current.span.start;
        let mut is_static = false;
        if self.at_contextual("static")
            && !self.peek()?.newline_before
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::LParen))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Eq))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Semicolon))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::RBrace))
        {
            is_static = true;
            self.bump()?;
        }
        if is_static && self.at_punct(Punct::LBrace) {
            let block = self.parse_class_static_block()?;
            return Ok(ClassElement::StaticBlock(block));
        }
        let mut is_async = false;
        let mut is_generator = false;
        let mut accessor: Option<ClassMethodKind> = None;
        if self.at_punct(Punct::Star) {
            self.bump()?;
            is_generator = true;
        } else if self.at_contextual("async")
            && !self.peek()?.newline_before
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::LParen))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Eq))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Semicolon))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::RBrace))
        {
            self.bump()?;
            is_async = true;
            if self.at_punct(Punct::Star) {
                self.bump()?;
                is_generator = true;
            }
        } else if self.at_contextual("get")
            && !self.peek()?.newline_before
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::LParen))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Eq))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Semicolon))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::RBrace))
        {
            self.bump()?;
            accessor = Some(ClassMethodKind::Getter);
        } else if self.at_contextual("set")
            && !self.peek()?.newline_before
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::LParen))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Eq))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::Semicolon))
            && !matches!(self.peek()?.kind, TokenKind::Punct(Punct::RBrace))
        {
            self.bump()?;
            accessor = Some(ClassMethodKind::Setter);
        }
        let element_name = self.parse_class_element_name()?;
        // @trace REQ-PURE-015 a constructor may not be an accessor, an async
        // method or a generator.
        if !is_static
            && matches!(&element_name, ClassElementName::Literal(name) if name == "constructor")
            && (accessor.is_some() || is_async || is_generator)
        {
            return Err(
                self.error("a constructor may not be an accessor, an async method or a generator")
            );
        }
        let is_named_constructor = matches!(&element_name, ClassElementName::Literal(name) if name == "constructor")
            && !is_static
            && accessor.is_none()
            && !is_async
            && !is_generator;
        if is_named_constructor {
            if self.at_punct(Punct::LParen) {
                if constructor.is_some() {
                    return Err(self.error("a class body may only declare one constructor"));
                }
                *constructor = Some(self.current.span);
                // @trace REQ-PURE-015 the constructor body is the one place
                // `super()` may appear (derived classes only).
                let (params, body) = self.with_function_context(false, false, true, |parser| {
                    parser.in_derived_ctor = has_heritage;
                    let params = parser.parse_formal_parameters()?;
                    parser.in_params = false;
                    let body = parser.parse_function_body()?;
                    Ok((params, body))
                })?;
                let effective_strict = self.strict || body.strict;
                self.validate_formals(&params, &body, effective_strict, true)?;
                let span = self.span_since(start);
                return Ok(ClassElement::Method(ClassMethod {
                    name: element_name,
                    kind: ClassMethodKind::Method,
                    is_static: false,
                    params,
                    body,
                    is_async: false,
                    is_generator: false,
                    span,
                }));
            }
            // `constructor` as a field name is legal.
        }
        if self.at_punct(Punct::LParen) {
            let kind = accessor.unwrap_or(ClassMethodKind::Method);
            let (params, body) =
                self.with_function_context(is_async, is_generator, true, |parser| {
                    let params = parser.parse_formal_parameters()?;
                    parser.in_params = false;
                    let body = parser.parse_function_body()?;
                    Ok((params, body))
                })?;
            match accessor {
                Some(ClassMethodKind::Getter) => {
                    if !params.params.is_empty() {
                        return Err(self.error("a getter must not have parameters"));
                    }
                }
                Some(ClassMethodKind::Setter) => {
                    if params.params.len() != 1 {
                        return Err(self.error("a setter must have exactly one parameter"));
                    }
                    if params.params[0].is_rest {
                        return Err(self.error("a setter parameter may not be a rest parameter"));
                    }
                }
                // `accessor` is only ever set to Getter/Setter above; a plain
                // method still needs its exhaustive arm.
                Some(ClassMethodKind::Method) => {}
                None => {}
            }
            let effective_strict = self.strict || body.strict;
            self.validate_formals(&params, &body, effective_strict, true)?;
            if let ClassElementName::Literal(name) = &element_name {
                if is_static && (name == "prototype") {
                    return Err(self.error("a class element may not be named `prototype`"));
                }
            }
            let _ = proto_names;
            let span = self.span_since(start);
            return Ok(ClassElement::Method(ClassMethod {
                name: element_name,
                kind,
                is_static,
                params,
                body,
                is_async,
                is_generator,
                span,
            }));
        }
        // A field: `name Initializer?`.
        if accessor.is_some() {
            return Err(self.error("a class accessor requires a parameter list"));
        }
        if is_async || is_generator {
            return Err(self.error("a class field cannot be async or a generator"));
        }
        if let ClassElementName::Literal(name) = &element_name {
            if name == "constructor" {
                return Err(self.error("a class field may not be named `constructor`"));
            }
            if is_static && name == "prototype" {
                return Err(self.error("a class element may not be named `prototype`"));
            }
        }
        let init = if self.eat_punct(Punct::Eq)? {
            Some(self.parse_class_field_initializer()?)
        } else {
            None
        };
        self.expect_class_element_terminator()?;
        let span = self.span_since(start);
        Ok(ClassElement::Field(ClassField {
            name: element_name,
            is_static,
            init,
            span,
        }))
    }

    fn expect_class_element_terminator(&mut self) -> PResult<()> {
        if self.eat_punct(Punct::Semicolon)? {
            return Ok(());
        }
        if self.at_punct(Punct::RBrace) || self.at_eof() || self.current.newline_before {
            return Ok(());
        }
        Err(self.error("expected `;` after a class field"))
    }

    /// @trace REQ-PURE-015 a class field initializer runs in a special
    /// context: `arguments`, `await` and `yield` are all illegal, and `super()`
    /// has no home object.
    fn parse_class_field_initializer(&mut self) -> PResult<Expr> {
        let saved_in_function = self.in_function;
        let saved_params = self.in_params;
        let saved_async = self.in_async;
        let saved_generator = self.in_generator;
        let saved_field = self.in_class_field_init;
        let saved_base = self.field_init_depth;
        let saved_derived = self.in_derived_ctor;
        let saved_super = self.super_property_allowed;
        let saved_no_in = self.no_in;
        self.in_function = false;
        self.in_params = false;
        self.in_async = false;
        self.in_generator = false;
        self.in_class_field_init = true;
        self.field_init_depth = Some(self.function_depth);
        self.in_derived_ctor = false;
        self.super_property_allowed = true;
        self.no_in = false;
        let expression = self.parse_assignment();
        self.in_function = saved_in_function;
        self.in_params = saved_params;
        self.in_async = saved_async;
        self.in_generator = saved_generator;
        self.in_class_field_init = saved_field;
        self.field_init_depth = saved_base;
        self.in_derived_ctor = saved_derived;
        self.super_property_allowed = saved_super;
        self.no_in = saved_no_in;
        expression
    }

    /// @trace REQ-PURE-015 a `static {}` block: no `arguments`, `await`,
    /// `yield`, `return`, `super()`, or unlabelled `break`/`continue`.
    fn parse_class_static_block(&mut self) -> PResult<Block> {
        let saved_strict = self.strict;
        self.strict = true;
        let saved_async = self.in_async;
        let saved_generator = self.in_generator;
        let saved_static = self.in_class_static_block;
        let saved_base = self.static_block_depth;
        let saved_derived = self.in_derived_ctor;
        let saved_super = self.super_property_allowed;
        let saved_breakable = self.breakable_depth;
        let saved_continue = self.continue_depth;
        let saved_function = self.in_function;
        let saved_params = self.in_params;
        let saved_no_in = self.no_in;
        let saved_labels = std::mem::take(&mut self.labels);
        self.in_async = false;
        self.in_generator = false;
        self.in_class_static_block = true;
        self.static_block_depth = Some(self.function_depth);
        self.in_derived_ctor = false;
        self.super_property_allowed = true;
        self.breakable_depth = 0;
        self.continue_depth = 0;
        self.in_function = false;
        self.in_params = false;
        self.no_in = false;
        self.labels.clear();
        let block = self.parse_block();
        self.strict = saved_strict;
        self.in_async = saved_async;
        self.in_generator = saved_generator;
        self.in_class_static_block = saved_static;
        self.static_block_depth = saved_base;
        self.in_derived_ctor = saved_derived;
        self.super_property_allowed = saved_super;
        self.breakable_depth = saved_breakable;
        self.continue_depth = saved_continue;
        self.in_function = saved_function;
        self.in_params = saved_params;
        self.no_in = saved_no_in;
        self.labels = saved_labels;
        block
    }

    /// @trace REQ-PURE-015 a class element name: a literal identifier or
    /// keyword, a computed `[expr]`, or a private `#name` recorded in the
    /// enclosing private-name environment.
    fn parse_class_element_name(&mut self) -> PResult<ClassElementName> {
        if let TokenKind::PrivateName(name) = self.current.kind.clone() {
            if name == "constructor" {
                return Err(self.error("a private name may not be `#constructor`"));
            }
            if let Some(index) = self.private_env_current {
                self.private_envs[index].declared.push(DeclaredPrivateName {
                    name: name.clone(),
                    kind: PrivateNameKind::NotAccessor,
                    is_static: false,
                });
            }
            self.bump()?;
            return Ok(ClassElementName::Private(name));
        }
        match self.parse_property_name()? {
            PropertyName::Literal(name) => Ok(ClassElementName::Literal(name)),
            PropertyName::Computed(expression) => Ok(ClassElementName::Computed(expression)),
        }
    }
}

// ---------------------------------------------------------------------------
// @trace REQ-BAOJS-008 module static semantics (ECMA-262 2022 §16.2.1)
// ---------------------------------------------------------------------------

/// @trace REQ-BAOJS-008 §16.2.1.11 LexicallyDeclaredNames of a ModuleItem:
/// imported bindings count; at the top level of a Module a function
/// declaration is a lexical declaration.
fn module_item_lexical_names(item: &ModuleItem, out: &mut Vec<String>) {
    match item {
        ModuleItem::Import(declaration) => match declaration {
            ImportDeclaration::SideEffect { .. } => {}
            ImportDeclaration::Clause { clause, .. } => {
                if let Some(binding) = &clause.default_binding {
                    out.push(binding.name.clone());
                }
                if let Some(binding) = &clause.namespace_binding {
                    out.push(binding.name.clone());
                }
                if let Some(named) = &clause.named_imports {
                    for specifier in &named.specifiers {
                        out.push(specifier.local.name.clone());
                    }
                }
            }
        },
        ModuleItem::Export(declaration) => match declaration {
            ExportDeclaration::Declaration { item, .. } => match item {
                StmtListItem::Declaration(declaration) => {
                    collect_decl_lexical_names(declaration, out, true);
                }
                StmtListItem::Statement(_) => {}
            },
            ExportDeclaration::Default { value, .. } => match value {
                DefaultExport::Function(function) => {
                    if let Some(name) = &function.name {
                        out.push(name.name.clone());
                    }
                    out.push("*default*".to_owned());
                }
                DefaultExport::Class(class) => {
                    if let Some(name) = &class.name {
                        out.push(name.name.clone());
                    }
                    out.push("*default*".to_owned());
                }
                DefaultExport::Expression(_) => out.push("*default*".to_owned()),
            },
            ExportDeclaration::From { .. } | ExportDeclaration::Named { .. } => {}
        },
        ModuleItem::Statement(item) => match item {
            StmtListItem::Declaration(declaration) => {
                collect_decl_lexical_names(declaration, out, true);
            }
            StmtListItem::Statement(_) => {}
        },
    }
}

fn collect_decl_lexical_names(declaration: &Decl, out: &mut Vec<String>, top_level: bool) {
    match declaration {
        Decl::Lexical(lexical) => {
            for variable in lexical.variables() {
                collect_binding_names(&variable.binding, out);
            }
        }
        Decl::Class(class) => out.push(
            class
                .name
                .as_ref()
                .map(|identifier| identifier.name.clone())
                .expect("class declarations always carry a name"),
        ),
        Decl::Function(function) if top_level => out.push(function.name.name.clone()),
        Decl::Function(_) | Decl::Unsupported(_) => {}
    }
}

/// @trace REQ-BAOJS-008 §16.2.1.13 VarDeclaredNames of a ModuleItem: only
/// `export VariableStatement` contributes, plus var names nested in top-level
/// statements.
fn module_item_var_names(item: &ModuleItem, out: &mut Vec<String>) {
    match item {
        ModuleItem::Export(ExportDeclaration::Declaration { item, .. }) => {
            collect_var_names_item(item, out, false);
        }
        // @trace REQ-BAOJS-008 at the top level of a Module a function
        // declaration is lexical (§16.2.1.11 Note 2), so only `var`
        // statements and nested var declarations feed VarDeclaredNames.
        ModuleItem::Statement(StmtListItem::Statement(statement)) => {
            collect_var_names_statement(statement, out);
        }
        ModuleItem::Statement(StmtListItem::Declaration(_))
        | ModuleItem::Import(_)
        | ModuleItem::Export(
            ExportDeclaration::From { .. }
            | ExportDeclaration::Named { .. }
            | ExportDeclaration::Default { .. },
        ) => {}
    }
}

/// @trace REQ-BAOJS-008 §16.2.1.6 ExportedNames of a ModuleItem.
fn module_item_exported_names(item: &ModuleItem, out: &mut Vec<String>) {
    let ModuleItem::Export(declaration) = item else {
        return;
    };
    match declaration {
        ExportDeclaration::From { export_from, .. } => match export_from {
            ExportFromClause::All => {}
            ExportFromClause::Namespace { name } => out.push(name.value()),
            ExportFromClause::Named(named) => {
                out.extend(named.specifiers.iter().map(ExportSpecifier::export_name));
            }
        },
        ExportDeclaration::Named { named, .. } => {
            out.extend(named.specifiers.iter().map(ExportSpecifier::export_name));
        }
        ExportDeclaration::Declaration { item, .. } => {
            let mut names = Vec::new();
            match item {
                StmtListItem::Declaration(declaration) => {
                    collect_decl_lexical_names(declaration, &mut names, true);
                }
                StmtListItem::Statement(statement) => {
                    if let Stmt::Var(declaration) = &**statement {
                        for variable in declaration.variables() {
                            collect_binding_names(&variable.binding, &mut names);
                        }
                    }
                }
            }
            out.extend(names);
        }
        ExportDeclaration::Default { .. } => out.push("default".to_owned()),
    }
}

/// @trace REQ-BAOJS-008 §16.2.1.5 ExportedBindings of a ModuleItem: the
/// locally bound names explicitly mapped by the module's ExportedNames.
fn module_item_exported_bindings(item: &ModuleItem, out: &mut Vec<String>) {
    let ModuleItem::Export(declaration) = item else {
        return;
    };
    match declaration {
        ExportDeclaration::Named { named, .. } => {
            for specifier in &named.specifiers {
                out.push(specifier.local.value());
            }
        }
        ExportDeclaration::Declaration { item, .. } => match item {
            StmtListItem::Declaration(declaration) => {
                collect_decl_lexical_names(declaration, out, true);
            }
            StmtListItem::Statement(statement) => {
                if let Stmt::Var(declaration) = &**statement {
                    for variable in declaration.variables() {
                        collect_binding_names(&variable.binding, out);
                    }
                }
            }
        },
        ExportDeclaration::Default { value, .. } => {
            match value {
                DefaultExport::Function(function) => {
                    if let Some(name) = &function.name {
                        out.push(name.name.clone());
                    }
                }
                DefaultExport::Class(class) => {
                    if let Some(name) = &class.name {
                        out.push(name.name.clone());
                    }
                }
                DefaultExport::Expression(_) => {}
            }
            out.push("*default*".to_owned());
        }
        ExportDeclaration::From { .. } => {}
    }
}

fn collect_binding_names(binding: &Binding, out: &mut Vec<String>) {
    match binding {
        Binding::Identifier(identifier) => out.push(identifier.name.clone()),
        Binding::Pattern(pattern) => collect_pattern_names(pattern, out),
        Binding::Member(_) => {}
    }
}

fn collect_pattern_names(pattern: &Pattern, out: &mut Vec<String>) {
    match pattern {
        Pattern::Array(elements) => {
            for element in elements.iter().flatten() {
                match element {
                    PatternElement::Single { binding, .. } => collect_binding_names(binding, out),
                    PatternElement::Rest(binding) => collect_binding_names(binding, out),
                    PatternElement::Elision => {}
                }
            }
        }
        Pattern::Object(properties) => {
            for property in properties {
                match property {
                    PatternProperty::Property { value, .. } => match value {
                        PatternElement::Single { binding, .. } => {
                            collect_binding_names(binding, out)
                        }
                        PatternElement::Rest(binding) => collect_binding_names(binding, out),
                        PatternElement::Elision => {}
                    },
                    PatternProperty::Rest(binding) => collect_binding_names(binding, out),
                }
            }
        }
        Pattern::Identifier(identifier) => out.push(identifier.name.clone()),
    }
}

impl<'a> Parser<'a> {
    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn parse_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let mut expression = self.parse_assignment()?;
        while self.eat_punct(Punct::Comma)? {
            let rhs = self.parse_assignment()?;
            let span = self.span_since(start);
            expression = Expr {
                kind: ExprKind::Binary(BinaryExpression {
                    op: BinaryOp::Comma,
                    lhs: Box::new(expression),
                    rhs: Box::new(rhs),
                }),
                span,
            };
        }
        Ok(expression)
    }

    fn parse_assignment(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        if let Some(arrow) = self.try_parse_arrow()? {
            return Ok(arrow);
        }
        if self.in_generator && self.at_contextual("yield") {
            if self.in_params {
                return Err(self.error("yield expression is not allowed in formal parameters"));
            }
            return self.parse_yield_expression();
        }
        let lhs = self.parse_conditional()?;
        let op = match self.current.kind {
            TokenKind::Punct(Punct::Eq) => Some(AssignOp::Assign),
            TokenKind::Punct(Punct::PlusEq) => Some(AssignOp::AddAssign),
            TokenKind::Punct(Punct::MinusEq) => Some(AssignOp::SubAssign),
            TokenKind::Punct(Punct::StarEq) => Some(AssignOp::MulAssign),
            TokenKind::Punct(Punct::SlashEq) => Some(AssignOp::DivAssign),
            TokenKind::Punct(Punct::PercentEq) => Some(AssignOp::RemAssign),
            TokenKind::Punct(Punct::StarStarEq) => Some(AssignOp::PowAssign),
            TokenKind::Punct(Punct::ShlEq) => Some(AssignOp::ShlAssign),
            TokenKind::Punct(Punct::ShrEq) => Some(AssignOp::ShrAssign),
            TokenKind::Punct(Punct::UShrEq) => Some(AssignOp::UShrAssign),
            TokenKind::Punct(Punct::AmpEq) => Some(AssignOp::BitAndAssign),
            TokenKind::Punct(Punct::CaretEq) => Some(AssignOp::BitXorAssign),
            TokenKind::Punct(Punct::PipeEq) => Some(AssignOp::BitOrAssign),
            TokenKind::Punct(Punct::AmpAmpEq) => Some(AssignOp::LogicalAndAssign),
            TokenKind::Punct(Punct::PipePipeEq) => Some(AssignOp::LogicalOrAssign),
            TokenKind::Punct(Punct::QuestionQuestionEq) => Some(AssignOp::CoalesceAssign),
            _ => None,
        };
        let Some(op) = op else {
            return Ok(lhs);
        };
        let allow_pattern = matches!(op, AssignOp::Assign);
        self.bump()?;
        let rhs = Box::new(self.parse_assignment()?);
        let lhs = self.expression_to_assign_target(lhs, allow_pattern)?;
        let span = self.span_since(start);
        Ok(Expr {
            kind: ExprKind::Assign(AssignExpression { op, lhs, rhs }),
            span,
        })
    }

    fn try_parse_arrow(&mut self) -> PResult<Option<Expr>> {
        let snapshot = self.snapshot();
        if self.at_contextual("async") {
            let next = self.peek()?;
            let no_newline = !next.newline_before;
            let looks_like_arrow = no_newline
                && (matches!(next.kind, TokenKind::Ident(_) | TokenKind::EscapedIdent(_))
                    || next.is_punct(Punct::LParen));
            if looks_like_arrow {
                let start = self.current.span.start;
                self.bump()?; // async
                match self.arrow_after_async(start) {
                    Ok(Some(expression)) => return Ok(Some(expression)),
                    _ => {
                        self.restore(snapshot.clone());
                    }
                }
            }
        }
        let snapshot = self.snapshot();
        if matches!(
            self.current.kind,
            TokenKind::Ident(_) | TokenKind::EscapedIdent(_)
        ) {
            let next = self.peek()?;
            if next.is_punct(Punct::Arrow) && !next.newline_before {
                let start = self.current.span.start;
                let name = self.parse_identifier_reference()?;
                let saved_async = self.in_async;
                let saved_generator = self.in_generator;
                self.in_async = false;
                self.in_generator = false;
                self.expect_punct(Punct::Arrow, "after an arrow parameter")?;
                let params = vec![FormalParameter {
                    binding: Binding::Identifier(name),
                    init: None,
                    is_rest: false,
                    span: Span::new(start, start),
                }];
                let body = self.parse_arrow_body(&params, false)?;
                self.in_async = saved_async;
                self.in_generator = saved_generator;
                return Ok(Some(self.expr(
                    ExprKind::Arrow(ArrowFunction {
                        params,
                        body,
                        is_async: false,
                    }),
                    start,
                )));
            }
        }
        if self.at_punct(Punct::LParen) {
            let start = self.current.span.start;
            match self.parse_arrow_parameters_context() {
                Ok(params) => {
                    if self.at_punct(Punct::Arrow) && !self.current.newline_before {
                        let saved_async = self.in_async;
                        let saved_generator = self.in_generator;
                        self.in_async = false;
                        self.in_generator = false;
                        self.bump()?;
                        let body = self.parse_arrow_body(&params, false)?;
                        self.in_async = saved_async;
                        self.in_generator = saved_generator;
                        return Ok(Some(self.expr(
                            ExprKind::Arrow(ArrowFunction {
                                params,
                                body,
                                is_async: false,
                            }),
                            start,
                        )));
                    }
                    self.restore(snapshot.clone());
                }
                Err(_) => {
                    self.restore(snapshot.clone());
                }
            }
        }
        Ok(None)
    }

    fn arrow_after_async(&mut self, start: Position) -> PResult<Option<Expr>> {
        let saved_async = self.in_async;
        let saved_generator = self.in_generator;
        self.in_async = true;
        self.in_generator = false;
        let result = self.arrow_after_async_inner(start);
        self.in_async = saved_async;
        self.in_generator = saved_generator;
        result
    }

    fn arrow_after_async_inner(&mut self, start: Position) -> PResult<Option<Expr>> {
        if matches!(self.current.kind, TokenKind::Ident(_)) {
            let next = self.peek()?;
            if next.is_punct(Punct::Arrow) && !next.newline_before {
                let name = self.parse_identifier_reference()?;
                self.expect_punct(Punct::Arrow, "after an arrow parameter")?;
                let params = vec![FormalParameter {
                    binding: Binding::Identifier(name),
                    init: None,
                    is_rest: false,
                    span: Span::new(start, start),
                }];
                let body = self.parse_arrow_body(&params, true)?;
                return Ok(Some(self.expr(
                    ExprKind::Arrow(ArrowFunction {
                        params,
                        body,
                        is_async: true,
                    }),
                    start,
                )));
            }
            return Ok(None);
        }
        if self.at_punct(Punct::LParen) {
            let params = self.parse_arrow_parameters_context()?;
            if self.at_punct(Punct::Arrow) && !self.current.newline_before {
                self.bump()?;
                let body = self.parse_arrow_body(&params, true)?;
                return Ok(Some(self.expr(
                    ExprKind::Arrow(ArrowFunction {
                        params,
                        body,
                        is_async: true,
                    }),
                    start,
                )));
            }
            return Ok(None);
        }
        Ok(None)
    }

    fn parse_arrow_parameters(&mut self) -> PResult<Vec<FormalParameter>> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LParen, "to start arrow parameters")?;
        let mut params = Vec::new();
        if self.eat_punct(Punct::RParen)? {
            return Ok(params);
        }
        loop {
            let param_start = self.current.span.start;
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let binding = self.parse_binding_target(false)?;
                params.push(FormalParameter {
                    binding,
                    init: None,
                    is_rest: true,
                    span: Span::new(param_start, self.current.span.start),
                });
                self.expect_punct(Punct::RParen, "after a rest parameter")?;
                break;
            }
            let binding = self.parse_binding_target(false)?;
            let init = if self.eat_punct(Punct::Eq)? {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            params.push(FormalParameter {
                binding,
                init,
                is_rest: false,
                span: Span::new(param_start, start),
            });
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RParen, "to close arrow parameters")?;
                break;
            }
        }
        Ok(params)
    }

    fn parse_arrow_body(
        &mut self,
        params: &[FormalParameter],
        is_async: bool,
    ) -> PResult<ArrowBody> {
        if self.at_punct(Punct::LBrace) {
            // @trace REQ-PURE-015 arrow bodies reset break/continue/labels and
            // their own strict directive, but inherit `super`, `new.target`,
            // field-initializer/static-block and async/generator context.
            let saved_async = self.in_async;
            let saved_generator = self.in_generator;
            let saved_params = self.in_params;
            let saved_function = self.in_function;
            let saved_breakable = self.breakable_depth;
            let saved_continue = self.continue_depth;
            let saved_no_in = self.no_in;
            let saved_labels = std::mem::take(&mut self.labels);
            self.in_async = is_async;
            self.in_generator = false;
            self.in_params = false;
            self.in_function = true;
            self.breakable_depth = 0;
            self.continue_depth = 0;
            self.no_in = false;
            let body = self.parse_function_body()?;
            self.in_async = saved_async;
            self.in_generator = saved_generator;
            self.in_params = saved_params;
            self.in_function = saved_function;
            self.breakable_depth = saved_breakable;
            self.continue_depth = saved_continue;
            self.no_in = saved_no_in;
            self.labels = saved_labels;
            let effective_strict = self.strict || body.strict;
            let list = FormalParameterList {
                params: params.to_vec(),
                span: Span::new(Position::default(), Position::default()),
            };
            self.validate_formals(&list, &body, effective_strict, true)?;
            Ok(ArrowBody::Block(body.body))
        } else {
            let saved_async = self.in_async;
            let saved_generator = self.in_generator;
            let saved_params = self.in_params;
            let saved_no_in = self.no_in;
            self.in_async = is_async;
            self.in_generator = false;
            self.in_params = false;
            self.no_in = false;
            let expression = self.parse_assignment()?;
            self.in_async = saved_async;
            self.in_generator = saved_generator;
            self.in_params = saved_params;
            self.no_in = saved_no_in;
            let list = FormalParameterList {
                params: params.to_vec(),
                span: Span::new(Position::default(), Position::default()),
            };
            let body = FunctionBody {
                strict: false,
                body: Vec::new(),
            };
            self.validate_formals(&list, &body, self.strict, true)?;
            Ok(ArrowBody::Expression(Box::new(expression)))
        }
    }

    fn parse_arrow_parameters_context(&mut self) -> PResult<Vec<FormalParameter>> {
        let saved_params = self.in_params;
        let saved_no_in = self.no_in;
        self.in_params = true;
        self.no_in = false;
        let result = self.parse_arrow_parameters();
        self.in_params = saved_params;
        self.no_in = saved_no_in;
        result
    }

    fn parse_yield_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?; // yield
        if self.current.newline_before {
            return Ok(self.expr(ExprKind::Yield(None, false), start));
        }
        if self.at_punct(Punct::Star) {
            self.bump()?;
            let argument = self.parse_assignment()?;
            return Ok(self.expr(ExprKind::Yield(Some(Box::new(argument)), true), start));
        }
        // `yield` alone is only legal when the next token cannot begin an
        // expression; otherwise parse the argument.
        if self.at_punct(Punct::Semicolon)
            || self.at_punct(Punct::RBrace)
            || self.at_punct(Punct::RParen)
            || self.at_punct(Punct::RBracket)
            || self.at_punct(Punct::Comma)
            || self.at_eof()
            || self.at_keyword(Keyword::In)
        {
            return Ok(self.expr(ExprKind::Yield(None, false), start));
        }
        let argument = self.parse_assignment()?;
        Ok(self.expr(ExprKind::Yield(Some(Box::new(argument)), false), start))
    }

    fn parse_conditional(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let condition = self.parse_short_circuit()?;
        if self.eat_punct(Punct::Question)? {
            // @trace REQ-PURE-015 grammar: `? AssignmentExpression[+In]`, so the
            // true branch always allows the `in` operator even when the outer
            // context forbids it (e.g. inside a `for` header).
            let saved_no_in = self.no_in;
            self.no_in = false;
            let if_true = Box::new(self.parse_assignment()?);
            self.no_in = saved_no_in;
            self.expect_punct(Punct::Colon, "in a conditional expression")?;
            let if_false = Box::new(self.parse_assignment()?);
            let span = self.span_since(start);
            return Ok(Expr {
                kind: ExprKind::Conditional(ConditionalExpression {
                    condition: Box::new(condition),
                    if_true,
                    if_false,
                }),
                span,
            });
        }
        Ok(condition)
    }

    fn parse_short_circuit(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let mut lhs = self.parse_bitwise_or()?;
        loop {
            let op = match self.current.kind {
                TokenKind::Punct(Punct::AmpAmp) => BinaryOp::LogicalAnd,
                TokenKind::Punct(Punct::PipePipe) => BinaryOp::LogicalOr,
                _ => break,
            };
            self.bump()?;
            let rhs = self.parse_bitwise_or()?;
            let span = self.span_since(start);
            lhs = Expr {
                kind: ExprKind::Binary(BinaryExpression {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }),
                span,
            };
        }
        if self.at_punct(Punct::QuestionQuestion) {
            if is_short_circuit(&lhs) {
                return Err(self.error("cannot mix `??` with `&&`/`||` without parentheses"));
            }
            while self.eat_punct(Punct::QuestionQuestion)? {
                let rhs = self.parse_bitwise_or()?;
                if is_short_circuit(&rhs) {
                    return Err(self.error("cannot mix `??` with `&&`/`||` without parentheses"));
                }
                let span = self.span_since(start);
                lhs = Expr {
                    kind: ExprKind::Binary(BinaryExpression {
                        op: BinaryOp::Coalesce,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                    }),
                    span,
                };
            }
            if matches!(
                self.current.kind,
                TokenKind::Punct(Punct::AmpAmp) | TokenKind::Punct(Punct::PipePipe)
            ) {
                return Err(self.error("cannot mix `??` with `&&`/`||` without parentheses"));
            }
        }
        Ok(lhs)
    }

    fn parse_bitwise_or(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(Self::parse_bitwise_xor, &[(Punct::Pipe, BinaryOp::BitOr)])
    }

    fn parse_bitwise_xor(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(Self::parse_bitwise_and, &[(Punct::Caret, BinaryOp::BitXor)])
    }

    fn parse_bitwise_and(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(Self::parse_equality, &[(Punct::Amp, BinaryOp::BitAnd)])
    }

    fn parse_equality(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(
            Self::parse_relational,
            &[
                (Punct::EqEq, BinaryOp::Equal),
                (Punct::NotEq, BinaryOp::NotEqual),
                (Punct::EqEqEq, BinaryOp::StrictEqual),
                (Punct::NotEqEq, BinaryOp::StrictNotEqual),
            ],
        )
    }

    fn parse_binary_chain(
        &mut self,
        next: fn(&mut Self) -> PResult<Expr>,
        operators: &[(Punct, BinaryOp)],
    ) -> PResult<Expr> {
        let start = self.current.span.start;
        let mut lhs = next(self)?;
        loop {
            let Some((_, op)) = operators
                .iter()
                .find(|(punct, _)| self.at_punct(*punct))
                .cloned()
            else {
                break;
            };
            self.bump()?;
            let rhs = next(self)?;
            let span = self.span_since(start);
            lhs = Expr {
                kind: ExprKind::Binary(BinaryExpression {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_relational(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        // @trace REQ-PURE-015 RelationalExpression : PrivateIdentifier in
        // ShiftExpression. The production lives at this precedence level, so a
        // private name may not appear as a nested expression start.
        if let TokenKind::PrivateName(name) = self.current.kind.clone() {
            self.record_private_reference(&name)?;
            if self.no_in {
                return Err(self.error("a private name is only valid as `#name in object`"));
            }
            self.bump()?;
            if !self.at_keyword(Keyword::In) {
                return Err(self.error("a private name is only valid as `#name in object`"));
            }
            self.bump()?; // in
            let rhs = self.parse_shift()?;
            let span = self.span_since(start);
            return Ok(Expr {
                kind: ExprKind::BinaryInPrivate(name, Box::new(rhs)),
                span,
            });
        }
        let mut lhs = self.parse_shift()?;
        loop {
            let op = match self.current.kind {
                TokenKind::Punct(Punct::Lt) => BinaryOp::Less,
                TokenKind::Punct(Punct::LtEq) => BinaryOp::LessEq,
                TokenKind::Punct(Punct::Gt) => BinaryOp::Greater,
                TokenKind::Punct(Punct::GtEq) => BinaryOp::GreaterEq,
                TokenKind::Keyword(Keyword::In) if !self.no_in => BinaryOp::In,
                TokenKind::Keyword(Keyword::InstanceOf) => BinaryOp::InstanceOf,
                _ => break,
            };
            self.bump()?;
            let rhs = self.parse_shift()?;
            let span = self.span_since(start);
            lhs = Expr {
                kind: ExprKind::Binary(BinaryExpression {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(
            Self::parse_additive,
            &[
                (Punct::Shl, BinaryOp::Shl),
                (Punct::Shr, BinaryOp::Shr),
                (Punct::UShr, BinaryOp::UShr),
            ],
        )
    }

    fn parse_additive(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(
            Self::parse_multiplicative,
            &[(Punct::Plus, BinaryOp::Add), (Punct::Minus, BinaryOp::Sub)],
        )
    }

    fn parse_multiplicative(&mut self) -> PResult<Expr> {
        self.parse_binary_chain(
            Self::parse_exponent,
            &[
                (Punct::Star, BinaryOp::Mul),
                (Punct::Slash, BinaryOp::Div),
                (Punct::Percent, BinaryOp::Rem),
            ],
        )
    }

    fn parse_exponent(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let lhs = self.parse_unary()?;
        if self.at_punct(Punct::StarStar) {
            let invalid_lhs = match &lhs.kind {
                ExprKind::Unary(_) => true,
                ExprKind::Await(_) => true,
                ExprKind::Update(update) => update.prefix,
                _ => false,
            };
            if invalid_lhs {
                return Err(self.error("unary expression cannot be the left operand of `**`"));
            }
            self.bump()?;
            let rhs = self.parse_exponent()?;
            let span = self.span_since(start);
            return Ok(Expr {
                kind: ExprKind::Binary(BinaryExpression {
                    op: BinaryOp::Pow,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }),
                span,
            });
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        if self.in_async && self.at_contextual("await") {
            if self.in_params {
                return Err(self.error("await expression is not allowed in formal parameters"));
            }
            self.bump()?; // await
            let target = Box::new(self.parse_unary()?);
            return Ok(self.expr(ExprKind::Await(target), start));
        }
        let op = match self.current.kind {
            TokenKind::Punct(Punct::Plus) => Some(UnaryOp::Plus),
            TokenKind::Punct(Punct::Minus) => Some(UnaryOp::Minus),
            TokenKind::Punct(Punct::Bang) => Some(UnaryOp::Not),
            TokenKind::Punct(Punct::Tilde) => Some(UnaryOp::BitNot),
            TokenKind::Keyword(Keyword::TypeOf) => Some(UnaryOp::TypeOf),
            TokenKind::Keyword(Keyword::Void) => Some(UnaryOp::Void),
            TokenKind::Keyword(Keyword::Delete) => Some(UnaryOp::Delete),
            _ => None,
        };
        if let Some(op) = op {
            self.bump()?;
            let target = Box::new(self.parse_unary()?);
            if matches!(op, UnaryOp::Delete)
                && self.strict
                && (delete_target_is_identifier(&target) || delete_target_is_private(&target))
            {
                return Err(self
                    .error("delete of an unqualified identifier or private name in strict mode"));
            }
            let span = self.span_since(start);
            return Ok(Expr {
                kind: ExprKind::Unary(UnaryExpression { op, target }),
                span,
            });
        }
        self.parse_update()
    }

    fn parse_update(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        if self.at_punct(Punct::PlusPlus) || self.at_punct(Punct::MinusMinus) {
            let op = if self.at_punct(Punct::PlusPlus) {
                UpdateOp::Increment
            } else {
                UpdateOp::Decrement
            };
            self.bump()?;
            let operand = self.parse_unary()?;
            let target = self.expr_to_update_target(operand)?;
            return Ok(self.expr(
                ExprKind::Update(UpdateExpression {
                    op,
                    target,
                    prefix: true,
                }),
                start,
            ));
        }
        let expression = self.parse_lhs_expression()?;
        if !self.current.newline_before {
            if self.at_punct(Punct::PlusPlus) || self.at_punct(Punct::MinusMinus) {
                let op = if self.at_punct(Punct::PlusPlus) {
                    UpdateOp::Increment
                } else {
                    UpdateOp::Decrement
                };
                self.bump()?;
                let target = self.expr_to_update_target(expression)?;
                return Ok(self.expr(
                    ExprKind::Update(UpdateExpression {
                        op,
                        target,
                        prefix: false,
                    }),
                    start,
                ));
            }
        }
        Ok(expression)
    }
}
fn is_short_circuit(expression: &Expr) -> bool {
    matches!(
        expression.kind,
        ExprKind::Binary(BinaryExpression {
            op: BinaryOp::LogicalAnd | BinaryOp::LogicalOr,
            ..
        })
    )
}

fn delete_target_is_identifier(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Identifier(_) => true,
        ExprKind::Parenthesized(inner) => delete_target_is_identifier(inner),
        _ => false,
    }
}

/// @trace REQ-PURE-015 `delete` of a private-name member is an early error in
/// strict mode code (class bodies are always strict).
fn delete_target_is_private(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::PropertyAccess(access) => {
            matches!(
                access.field,
                PropertyAccessField::Private(_) | PropertyAccessField::OptionalPrivate(_)
            ) || delete_target_is_private(&access.target)
        }
        ExprKind::Parenthesized(inner) => delete_target_is_private(inner),
        _ => false,
    }
}
impl<'a> Parser<'a> {
    fn parse_lhs_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let expression = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()?
        } else {
            self.parse_primary()?
        };
        self.parse_call_member_tail(expression, start)
    }

    fn parse_call_member_tail(&mut self, mut expression: Expr, start: Position) -> PResult<Expr> {
        let mut saw_optional = false;
        loop {
            if matches!(
                &expression.kind,
                ExprKind::ImportCall(_, _) | ExprKind::SuperCall(_) | ExprKind::ImportMeta
            ) && self.at_punct(Punct::OptionalChain)
            {
                // @trace REQ-PURE-015 an optional chain may not tail
                // `import(…)`, `import.meta` or `super(…)`.
                return Err(
                    self.error("an optional chain is not allowed after import() or super()")
                );
            }
            if self.at_punct(Punct::Dot) {
                self.bump()?;
                let field = self.parse_member_field(false)?;
                let span = self.span_since(start);
                expression = Expr {
                    kind: ExprKind::PropertyAccess(PropertyAccess {
                        target: Box::new(expression),
                        field,
                    }),
                    span,
                };
            } else if self.at_punct(Punct::LBracket) {
                self.bump()?;
                let key = self.parse_expression()?;
                self.expect_punct(Punct::RBracket, "to close an element access")?;
                let span = self.span_since(start);
                expression = Expr {
                    kind: ExprKind::PropertyAccess(PropertyAccess {
                        target: Box::new(expression),
                        field: PropertyAccessField::Computed(Box::new(key)),
                    }),
                    span,
                };
            } else if self.at_punct(Punct::LParen) {
                let args = self.parse_arguments()?;
                let span = self.span_since(start);
                expression = Expr {
                    kind: ExprKind::Call(CallExpression {
                        callee: Box::new(expression),
                        args,
                        optional: false,
                    }),
                    span,
                };
            } else if self.at_punct(Punct::OptionalChain) {
                saw_optional = true;
                self.bump()?;
                if self.at_punct(Punct::LParen) {
                    let args = self.parse_arguments()?;
                    let span = self.span_since(start);
                    expression = Expr {
                        kind: ExprKind::Call(CallExpression {
                            callee: Box::new(expression),
                            args,
                            optional: true,
                        }),
                        span,
                    };
                } else if self.at_punct(Punct::LBracket) {
                    self.bump()?;
                    let key = self.parse_expression()?;
                    self.expect_punct(Punct::RBracket, "to close an element access")?;
                    let span = self.span_since(start);
                    expression = Expr {
                        kind: ExprKind::PropertyAccess(PropertyAccess {
                            target: Box::new(expression),
                            field: PropertyAccessField::OptionalComputed(Box::new(key)),
                        }),
                        span,
                    };
                } else {
                    let field = self.parse_member_field(true)?;
                    let span = self.span_since(start);
                    expression = Expr {
                        kind: ExprKind::PropertyAccess(PropertyAccess {
                            target: Box::new(expression),
                            field,
                        }),
                        span,
                    };
                }
            } else if matches!(self.current.kind, TokenKind::Template { .. }) {
                if saw_optional {
                    // @trace REQ-PURE-015 an optional chain may not be the tag
                    // of a template literal.
                    return Err(
                        self.error("an optional chain cannot be followed by a template literal")
                    );
                }
                let template = self.parse_template_literal()?;
                let span = Span::new(start, template.span.end);
                expression = Expr {
                    kind: ExprKind::TaggedTemplate(Box::new(expression), template),
                    span,
                };
            } else {
                break;
            }
        }
        Ok(expression)
    }

    fn parse_template_literal(&mut self) -> PResult<TemplateLiteral> {
        let TokenKind::Template {
            quasis,
            substitutions,
            invalid_escape,
        } = self.current.kind.clone()
        else {
            return Err(self.error("expected a template literal"));
        };
        let span = self.current.span;
        self.bump()?;
        let expressions = self.parse_template_substitutions(&substitutions)?;
        Ok(TemplateLiteral {
            quasis,
            substitutions: expressions,
            invalid_escape,
            span,
        })
    }

    /// @trace REQ-PURE-015 parses the expressions of a template literal's
    /// `${…}` substitutions by re-entering the lexed source at the recorded
    /// span of each substitution. The main lexer/current-token state is saved
    /// before the first re-entry and restored afterwards, so the token stream
    /// continues after the whole template. The `[~In]` grammar parameter is
    /// cleared inside `${…}`: the substitution is brace-delimited, so the
    /// `for`-head ambiguity that `no_in` protects against cannot arise.
    fn parse_template_substitutions(&mut self, substitutions: &[Span]) -> PResult<Vec<Expr>> {
        let saved_lexer = self.lexer.clone();
        let saved_current = self.current.clone();
        let saved_no_in = self.no_in;
        let mut expressions = Vec::with_capacity(substitutions.len());
        let mut error = None;
        for substitution in substitutions {
            match self.parse_template_substitution(*substitution) {
                Ok(expression) => expressions.push(expression),
                Err(parse_error) => {
                    error = Some(parse_error);
                    break;
                }
            }
        }
        self.lexer = saved_lexer;
        self.current = saved_current;
        self.no_in = saved_no_in;
        match error {
            Some(parse_error) => Err(parse_error),
            None => Ok(expressions),
        }
    }

    fn parse_template_substitution(&mut self, span: Span) -> PResult<Expr> {
        // The substitution span starts at the `${` opening sequence, so the
        // expression text begins two ASCII bytes later.
        let content_start = Position::new(
            span.start.line,
            span.start.column.saturating_add(2),
            span.start.byte_index.saturating_add(2),
        );
        let mut lexer = self.lexer.clone();
        lexer.reset_to(content_start);
        lexer.set_function_context(self.in_async, self.in_generator);
        let token = lexer.next_token()?;
        self.lexer = lexer;
        self.current = token;
        self.no_in = false;
        let expression = self.parse_expression()?;
        // @trace REQ-PURE-015 fail closed when the lexer's brace matching
        // disagreed with the parsed substitution boundary (for example a
        // regex literal containing `}`): the parser's own closing `}` token
        // must be exactly the one the lexer recorded.
        let closing = self.current.span.start;
        if !self.at_punct(Punct::RBrace)
            || closing.byte_index.saturating_add(1) != span.end.byte_index
        {
            return Err(self.error("expected `}` to close a template substitution"));
        }
        Ok(expression)
    }

    fn parse_new_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?; // new
        if self.at_punct(Punct::Dot) {
            self.bump()?;
            // @trace REQ-PURE-015 `new.target` requires the unescaped
            // contextual `target` token and an enclosing function.
            if !self.at_contextual("target") {
                return Err(self.error("expected `target` after `new.`"));
            }
            self.bump()?;
            if !self.new_target_allowed() {
                return Err(self.error("`new.target` is only allowed inside a function"));
            }
            return Ok(self.expr(ExprKind::NewTarget, start));
        }
        let mut callee = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()?
        } else {
            self.parse_primary()?
        };
        // @trace REQ-PURE-015 `new import(...)`, `new import.meta` and
        // `new new.target` are not valid callee forms.
        if matches!(
            callee.kind,
            ExprKind::ImportCall(_, _) | ExprKind::ImportMeta | ExprKind::NewTarget
        ) {
            return Err(self.error("`new` callee cannot be `import` or `new.target`"));
        }
        loop {
            if self.at_punct(Punct::Dot) {
                self.bump()?;
                let field = self.parse_member_field(false)?;
                callee = Expr {
                    kind: ExprKind::PropertyAccess(PropertyAccess {
                        target: Box::new(callee),
                        field,
                    }),
                    span: self.span_since(start),
                };
            } else if self.at_punct(Punct::LBracket) {
                self.bump()?;
                let key = self.parse_expression()?;
                self.expect_punct(Punct::RBracket, "to close an element access")?;
                let span = self.span_since(start);
                callee = Expr {
                    kind: ExprKind::PropertyAccess(PropertyAccess {
                        target: Box::new(callee),
                        field: PropertyAccessField::Computed(Box::new(key)),
                    }),
                    span,
                };
            } else {
                break;
            }
        }
        let args = if self.at_punct(Punct::LParen) {
            Some(self.parse_arguments()?)
        } else {
            None
        };
        // @trace REQ-PURE-015 an optional chain is not part of a `new` callee
        // until arguments have been supplied: `new a?.b` is invalid, while
        // `new a()?.b` is an optional access on the constructed object.
        if args.is_none() && self.at_punct(Punct::OptionalChain) {
            return Err(self.error("an optional chain is not allowed in a `new` callee"));
        }
        Ok(self.expr(
            ExprKind::New(NewExpression {
                callee: Box::new(callee),
                args,
            }),
            start,
        ))
    }

    /// @trace REQ-PURE-015 `new.target` is only legal inside an ordinary
    /// function body (including methods and arrows that inherit one): never at
    /// script top level or inside a class field initializer/static block.
    fn new_target_allowed(&self) -> bool {
        if self.function_depth == 0 {
            return false;
        }
        if let Some(base) = self.field_init_depth
            && self.function_depth == base
        {
            return false;
        }
        if let Some(base) = self.static_block_depth
            && self.function_depth == base
        {
            return false;
        }
        true
    }

    /// @trace REQ-PURE-015 a member name after `.` or `?.`: an identifier,
    /// any keyword, or — inside a private-name environment — a private name.
    /// The optional flag records `?.` chains for the private-access shape.
    fn parse_member_field(&mut self, optional: bool) -> PResult<PropertyAccessField> {
        match self.current.kind.clone() {
            TokenKind::Ident(name) | TokenKind::EscapedIdent(name) => {
                self.bump()?;
                Ok(if optional {
                    PropertyAccessField::OptionalConst(name)
                } else {
                    PropertyAccessField::Const(name)
                })
            }
            TokenKind::Keyword(keyword) => {
                self.bump()?;
                let name = keyword.text().to_owned();
                Ok(if optional {
                    PropertyAccessField::OptionalConst(name)
                } else {
                    PropertyAccessField::Const(name)
                })
            }
            TokenKind::PrivateName(name) => {
                self.record_private_reference(&name)?;
                self.bump()?;
                Ok(if optional {
                    PropertyAccessField::OptionalPrivate(name)
                } else {
                    PropertyAccessField::Private(name)
                })
            }
            _ => Err(self.error("expected a property name after `.`")),
        }
    }

    fn parse_member_name(&mut self) -> PResult<String> {
        match self.current.kind.clone() {
            TokenKind::Ident(name) | TokenKind::EscapedIdent(name) => {
                self.bump()?;
                Ok(name)
            }
            TokenKind::Keyword(keyword) => {
                self.bump()?;
                Ok(keyword.text().to_owned())
            }
            TokenKind::PrivateName(name) => {
                self.record_private_reference(&name)?;
                self.bump()?;
                Ok(name)
            }
            _ => Err(self.error("expected a property name after `.`")),
        }
    }

    /// @trace REQ-PURE-015 ImportCall grammar: `import ( AssignmentExpression
    /// [, AssignmentExpression] )`, with a trailing comma allowed and a spread
    /// argument rejected (a spread is not an AssignmentExpression).
    fn parse_dynamic_import_arguments(&mut self) -> PResult<(Expr, Option<Expr>)> {
        self.expect_punct(Punct::LParen, "to start import() arguments")?;
        if self.at_punct(Punct::RParen) {
            return Err(self.error("import() requires an argument"));
        }
        if self.at_punct(Punct::Ellipsis) {
            return Err(self.error("a spread argument is not allowed in import()"));
        }
        let first = self.parse_assignment()?;
        let mut second = None;
        if self.eat_punct(Punct::Comma)? && !self.at_punct(Punct::RParen) {
            if self.at_punct(Punct::Ellipsis) {
                return Err(self.error("a spread argument is not allowed in import()"));
            }
            second = Some(self.parse_assignment()?);
            if self.eat_punct(Punct::Comma)? && !self.at_punct(Punct::RParen) {
                return Err(self.error("import() takes at most two arguments"));
            }
        }
        self.expect_punct(Punct::RParen, "to close import()")?;
        Ok((first, second))
    }

    fn parse_arguments(&mut self) -> PResult<Vec<Expr>> {
        self.expect_punct(Punct::LParen, "to start arguments")?;
        let mut args = Vec::new();
        while !self.at_punct(Punct::RParen) {
            if self.at_eof() {
                return Err(self.error("unexpected end of input in arguments"));
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let target = self.parse_assignment()?;
                let span = self.span_since(self.current.span.start);
                args.push(Expr {
                    kind: ExprKind::Spread(Box::new(target)),
                    span,
                });
            } else {
                args.push(self.parse_assignment()?);
            }
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
            if self.at_punct(Punct::RParen) {
                break;
            }
        }
        self.expect_punct(Punct::RParen, "to close arguments")?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        match self.current.kind.clone() {
            TokenKind::Ident(name) => {
                if name == "async" {
                    let next = self.peek()?;
                    if matches!(next.kind, TokenKind::Keyword(Keyword::Function))
                        && !next.newline_before
                    {
                        self.bump()?; // async
                        return self.parse_function_expression(true);
                    }
                }
                let identifier = self.parse_identifier_reference()?;
                Ok(self.expr(ExprKind::Identifier(identifier), start))
            }
            TokenKind::EscapedIdent(_) => {
                let identifier = self.parse_identifier_reference()?;
                Ok(self.expr(ExprKind::Identifier(identifier), start))
            }
            TokenKind::Keyword(Keyword::Null) => {
                let span = self.current.span;
                self.bump()?;
                Ok(Expr {
                    kind: ExprKind::Literal(Literal {
                        kind: LiteralKind::Null,
                        span,
                    }),
                    span,
                })
            }
            TokenKind::Keyword(Keyword::True) => {
                let span = self.current.span;
                self.bump()?;
                Ok(Expr {
                    kind: ExprKind::Literal(Literal {
                        kind: LiteralKind::Bool(true),
                        span,
                    }),
                    span,
                })
            }
            TokenKind::Keyword(Keyword::False) => {
                let span = self.current.span;
                self.bump()?;
                Ok(Expr {
                    kind: ExprKind::Literal(Literal {
                        kind: LiteralKind::Bool(false),
                        span,
                    }),
                    span,
                })
            }
            TokenKind::Keyword(Keyword::This) => {
                self.bump()?;
                Ok(self.expr(ExprKind::This, start))
            }
            TokenKind::Keyword(Keyword::Super) => {
                if self.in_params {
                    return Err(self.error("`super` is not allowed in formal parameters"));
                }
                self.bump()?;
                if self.at_punct(Punct::LParen) {
                    if !self.in_derived_ctor {
                        return Err(
                            self.error("`super()` is only allowed in a derived class constructor")
                        );
                    }
                    let args = self.parse_arguments()?;
                    return Ok(self.expr(ExprKind::SuperCall(args), start));
                }
                if !self.super_property_allowed {
                    return Err(self.error(
                        "`super` property access is only allowed in a method, class field initializer \
                         or static block",
                    ));
                }
                if self.at_punct(Punct::Dot) {
                    self.bump()?; // .
                    if matches!(self.current.kind, TokenKind::PrivateName(_)) {
                        return Err(self.error("`super` may not access a private name"));
                    }
                    let field = self.parse_member_field(false)?;
                    let expression = self.expr(ExprKind::SuperProperty(field), start);
                    // @trace REQ-BAOJS-005 `super.m(...)` is a method call on
                    // the super base with `this` as receiver, so the call tail
                    // wraps this node in an ordinary Call production.
                    return self.parse_call_member_tail(expression, start);
                }
                if self.at_punct(Punct::LBracket) {
                    self.bump()?; // [
                    let key = self.parse_expression()?;
                    self.expect_punct(Punct::RBracket, "to close a super element access")?;
                    let expression = self.expr(
                        ExprKind::SuperProperty(PropertyAccessField::Computed(Box::new(key))),
                        start,
                    );
                    return self.parse_call_member_tail(expression, start);
                }
                Err(self.error("`super` is only valid in a class or object method"))
            }
            TokenKind::Keyword(Keyword::Function) => self.parse_function_expression(false),
            TokenKind::Keyword(Keyword::Class) => self.parse_class_expression(),
            TokenKind::Keyword(Keyword::Import) => {
                self.bump()?;
                if self.at_punct(Punct::LParen) {
                    let (first, second) = self.parse_dynamic_import_arguments()?;
                    return Ok(self.expr(
                        ExprKind::ImportCall(Box::new(first), second.map(Box::new)),
                        start,
                    ));
                }
                if self.at_punct(Punct::Dot) {
                    self.bump()?;
                    // @trace REQ-BAOJS-008 `import.meta` exists only in Module
                    // code (ECMA-262 2022 §16.2.1.6.3 / §13.3.12 host hook).
                    // The contextual word must be spelled without escapes.
                    if !self.at_contextual("meta") {
                        return Err(self.error("expected `meta` after `import.`"));
                    }
                    if !self.module_code {
                        return Err(self.error("`import.meta` is only allowed in module code"));
                    }
                    self.bump()?;
                    return Ok(self.expr(ExprKind::ImportMeta, start));
                }
                Err(self.error("import declarations are not supported"))
            }
            TokenKind::Keyword(Keyword::Let) => {
                let identifier = self.parse_identifier_reference()?;
                Ok(self.expr(ExprKind::Identifier(identifier), start))
            }
            TokenKind::Number { value, legacy } => {
                if legacy && self.strict {
                    return Err(self.error("legacy octal literal is not allowed in strict mode"));
                }
                let span = self.current.span;
                self.bump()?;
                Ok(Expr {
                    kind: ExprKind::Literal(Literal {
                        kind: LiteralKind::Num(value),
                        span,
                    }),
                    span,
                })
            }
            TokenKind::BigInt(raw) => {
                let span = self.current.span;
                self.bump()?;
                Ok(Expr {
                    kind: ExprKind::Literal(Literal {
                        kind: LiteralKind::BigInt(raw),
                        span,
                    }),
                    span,
                })
            }
            TokenKind::String {
                units,
                has_escape,
                legacy,
            } => {
                if legacy && self.strict {
                    return Err(self.error("legacy octal escape is not allowed in strict mode"));
                }
                let span = self.current.span;
                self.bump()?;
                Ok(Expr {
                    kind: ExprKind::Literal(Literal {
                        kind: LiteralKind::String {
                            units,
                            has_escape,
                            legacy,
                        },
                        span,
                    }),
                    span,
                })
            }
            TokenKind::Template {
                quasis,
                substitutions,
                invalid_escape,
            } => {
                if invalid_escape {
                    return Err(self.error("invalid escape sequence in untagged template literal"));
                }
                let span = self.current.span;
                self.bump()?;
                let expressions = self.parse_template_substitutions(&substitutions)?;
                Ok(Expr {
                    kind: ExprKind::Template(TemplateLiteral {
                        quasis,
                        substitutions: expressions,
                        invalid_escape: false,
                        span,
                    }),
                    span,
                })
            }
            TokenKind::PrivateName(_) => {
                Err(self.error("a private name is only valid as `#name in object`"))
            }
            TokenKind::Punct(Punct::LParen) => {
                self.bump()?;
                if self.at_punct(Punct::RParen) {
                    return Err(self.error("empty parentheses are not an expression"));
                }
                // Parentheses reset the `[~In]` grammar parameter used in
                // `for` initializers.
                let saved_no_in = self.no_in;
                self.no_in = false;
                let inner_result = self.parse_expression();
                self.no_in = saved_no_in;
                let inner = Box::new(inner_result?);
                self.expect_punct(Punct::RParen, "to close a parenthesized expression")?;
                Ok(self.expr(ExprKind::Parenthesized(inner), start))
            }
            TokenKind::Punct(Punct::LBracket) => self.parse_array_literal(),
            TokenKind::Punct(Punct::LBrace) => self.parse_object_literal(),
            TokenKind::Punct(Punct::Slash) | TokenKind::Punct(Punct::SlashEq) => {
                self.relex_regex()?;
                let TokenKind::RegExp { pattern, flags } = self.current.kind.clone() else {
                    return Err(self.error("expected a regular expression literal"));
                };
                // @trace REQ-PURE-015 early validation of the pattern text.
                let line = self.current.span.start.line;
                let unicode = flags.contains('u') || flags.contains('v');
                if let Err(message) = regexp_validate_pattern(&pattern, unicode) {
                    return Err(ParseError::new(message, line));
                }
                self.bump()?;
                Ok(self.expr(ExprKind::RegExp(pattern, flags), start))
            }
            TokenKind::Eof => Err(self.error("unexpected end of input")),
            other => Err(self.error(format!("unexpected token {other:?}"))),
        }
    }

    fn parse_identifier_reference(&mut self) -> PResult<Identifier> {
        match self.current.kind.clone() {
            TokenKind::Ident(name) | TokenKind::EscapedIdent(name) => {
                // @trace REQ-PURE-015 IdentifierReference, label and break/
                // continue label all route here (parse_statement label arms,
                // optional_label): an escaped ReservedWord spelling is an
                // early error (§12.1 StringValue rule).
                if matches!(self.current.kind, TokenKind::EscapedIdent(_)) {
                    self.reject_escaped_reserved_word(&name)?;
                }
                self.check_contextual_name(&name)?;
                self.check_arguments_reference(&name)?;
                if self.strict && STRICT_RESERVED_WORDS.contains(&name.as_str()) {
                    return Err(self.error(format!("`{name}` is reserved in strict mode")));
                }
                let start = self.current.span.start;
                self.bump()?;
                Ok(Identifier {
                    name,
                    span: Span::new(start, start),
                })
            }
            TokenKind::Keyword(Keyword::Let) => {
                if self.strict {
                    return Err(self.error("`let` is reserved in strict mode"));
                }
                let start = self.current.span.start;
                self.bump()?;
                Ok(Identifier {
                    name: "let".to_owned(),
                    span: Span::new(start, start),
                })
            }
            _ => Err(self.error("expected an identifier")),
        }
    }

    fn check_identifier_reference_strict(&self, identifier: &Identifier) -> PResult<()> {
        if self.strict && STRICT_RESERVED_WORDS.contains(&identifier.name.as_str()) {
            return Err(self.error(format!("`{}` is reserved in strict mode", identifier.name)));
        }
        Ok(())
    }

    fn parse_property_name(&mut self) -> PResult<PropertyName> {
        match self.current.kind.clone() {
            TokenKind::Ident(name) | TokenKind::EscapedIdent(name) => {
                self.bump()?;
                Ok(PropertyName::Literal(name))
            }
            TokenKind::Keyword(keyword) => {
                self.bump()?;
                Ok(PropertyName::Literal(keyword.text().to_owned()))
            }
            TokenKind::String { units, legacy, .. } => {
                if legacy && self.strict {
                    return Err(self.error("legacy octal escape is not allowed in strict mode"));
                }
                self.bump()?;
                Ok(PropertyName::Literal(String::from_utf16_lossy(&units)))
            }
            TokenKind::Number { value, legacy } => {
                if legacy && self.strict {
                    return Err(self.error("legacy octal literal is not allowed in strict mode"));
                }
                self.bump()?;
                Ok(PropertyName::Literal(crate::number::to_string(value)))
            }
            TokenKind::BigInt(raw) => {
                self.bump()?;
                Ok(PropertyName::Literal(raw))
            }
            TokenKind::Punct(Punct::LBracket) => {
                self.bump()?;
                let expression = self.parse_assignment()?;
                self.expect_punct(Punct::RBracket, "to close a computed property name")?;
                Ok(PropertyName::Computed(expression))
            }
            TokenKind::PrivateName(_) => {
                Err(self.error("private property names are not supported"))
            }
            _ => Err(self.error("expected a property name")),
        }
    }

    fn parse_function_expression(&mut self, is_async: bool) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?; // function
        let is_generator = self.eat_punct(Punct::Star)?;
        let name = if matches!(
            self.current.kind,
            TokenKind::Ident(_) | TokenKind::EscapedIdent(_)
        ) || (self.at_keyword(Keyword::Let) && !self.strict)
        {
            Some(self.parse_binding_identifier(false)?)
        } else {
            None
        };
        // @trace REQ-PURE-015 an async function may not be named `await`, and
        // a generator may not be named `yield`.
        if let Some(name) = &name {
            if is_async && name.name == "await" {
                return Err(self.error("an async function may not be named `await`"));
            }
            if is_generator && name.name == "yield" {
                return Err(self.error("a generator may not be named `yield`"));
            }
        }
        let (params, body) =
            self.with_function_context(is_async, is_generator, false, |parser| {
                let params = parser.parse_formal_parameters()?;
                parser.in_params = false;
                let body = parser.parse_function_body()?;
                Ok((params, body))
            })?;
        let effective_strict = self.strict || body.strict;
        self.validate_formals(&params, &body, effective_strict, false)?;
        // @trace REQ-PURE-015 a function whose body is strict code may not be
        // named `eval` or `arguments` (IsStrictBody rule).
        if let Some(name) = &name
            && body.strict
            && (name.name == "eval" || name.name == "arguments")
        {
            return Err(self.error(format!(
                "`{}` is not a valid function name in strict mode",
                name.name
            )));
        }
        Ok(self.expr(
            ExprKind::Function(FunctionExpression {
                name,
                params,
                body,
                is_generator,
                is_async,
            }),
            start,
        ))
    }

    fn parse_class_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let (name, heritage, elements) = self.parse_class(false)?;
        let span = self.span_since(start);
        Ok(Expr {
            kind: ExprKind::Class(ClassExpression {
                name,
                heritage,
                elements,
                span,
            }),
            span,
        })
    }

    fn parse_array_literal(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LBracket, "to start an array literal")?;
        let mut elements = Vec::new();
        let mut trailing_comma_spread = false;
        loop {
            if self.eat_punct(Punct::RBracket)? {
                break;
            }
            if self.at_punct(Punct::Comma) {
                elements.push(None);
                self.bump()?;
                continue;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let target = self.parse_assignment()?;
                let span = self.span_since(self.current.span.start);
                elements.push(Some(Expr {
                    kind: ExprKind::Spread(Box::new(target)),
                    span,
                }));
                if self.eat_punct(Punct::Comma)? {
                    if self.at_punct(Punct::RBracket) {
                        trailing_comma_spread = true;
                        self.bump()?;
                        break;
                    }
                    continue;
                }
                self.expect_punct(Punct::RBracket, "to close an array literal")?;
                break;
            }
            let expression = self.parse_assignment()?;
            elements.push(Some(expression));
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RBracket, "to close an array literal")?;
                break;
            }
        }
        let span = self.span_since(start);
        Ok(Expr {
            kind: ExprKind::Array(ArrayLiteral {
                elements,
                trailing_comma_spread,
                span,
            }),
            span,
        })
    }

    fn parse_object_literal(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LBrace, "to start an object literal")?;
        let mut properties = Vec::new();
        let mut trailing_comma_after_spread = false;
        let mut proto_seen = false;
        loop {
            if self.eat_punct(Punct::RBrace)? {
                break;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let target = self.parse_assignment()?;
                properties.push(PropertyDefinition::Spread(Box::new(target)));
                if self.eat_punct(Punct::Comma)? {
                    if self.at_punct(Punct::RBrace) {
                        trailing_comma_after_spread = true;
                        self.bump()?;
                        break;
                    }
                    continue;
                }
                self.expect_punct(Punct::RBrace, "to close an object literal")?;
                break;
            }
            let property = self.parse_object_property()?;
            // @trace REQ-PURE-015 a duplicate `__proto__` data property is an
            // early error (the initial definition is exempt).
            match &property {
                PropertyDefinition::Property(PropertyName::Literal(name), _)
                    if name == "__proto__" =>
                {
                    if proto_seen {
                        return Err(self.error("duplicate `__proto__` data property"));
                    }
                    proto_seen = true;
                }
                _ => {}
            }
            properties.push(property);
            if !self.eat_punct(Punct::Comma)? {
                self.expect_punct(Punct::RBrace, "to close an object literal")?;
                break;
            }
        }
        let span = self.span_since(start);
        Ok(Expr {
            kind: ExprKind::Object(ObjectLiteral {
                properties,
                trailing_comma_after_spread,
                span,
            }),
            span,
        })
    }

    fn parse_object_property(&mut self) -> PResult<PropertyDefinition> {
        let mut method_prefix = false;
        let mut is_getter = false;
        let mut is_setter = false;
        let mut is_async = false;
        let mut is_generator = false;
        if self.at_punct(Punct::Star) {
            self.bump()?;
            method_prefix = true;
            is_generator = true;
        } else if self.at_contextual("async") {
            let next = self.peek()?;
            let is_key = !next.newline_before
                && !matches!(
                    next.kind,
                    TokenKind::Punct(
                        Punct::Colon | Punct::Comma | Punct::RBrace | Punct::LParen | Punct::Eq
                    )
                );
            if is_key {
                self.bump()?;
                method_prefix = true;
                is_async = true;
                if self.at_punct(Punct::Star) {
                    self.bump()?;
                    is_generator = true;
                }
            }
        } else if self.at_contextual("get") || self.at_contextual("set") {
            let next = self.peek()?;
            let is_key = !next.newline_before
                && !matches!(
                    next.kind,
                    TokenKind::Punct(
                        Punct::Colon | Punct::Comma | Punct::RBrace | Punct::LParen | Punct::Eq
                    )
                );
            if is_key {
                is_getter = self.at_contextual("get");
                is_setter = self.at_contextual("set");
                self.bump()?;
                method_prefix = true;
            }
        }
        let shorthand_candidate = matches!(
            &self.current.kind,
            TokenKind::Ident(_) | TokenKind::EscapedIdent(_)
        ) || (self.at_keyword(Keyword::Let) && !self.strict);
        let key_was_escaped_ident = matches!(self.current.kind, TokenKind::EscapedIdent(_));
        let key_start = self.current.span.start;
        let key = self.parse_property_name()?;
        if method_prefix || self.at_punct(Punct::LParen) {
            // @trace REQ-PURE-015 a method's parameter list is a
            // UniqueFormalParameters context: duplicates are always an early
            // error regardless of strict mode. `super()` is not legal in an
            // object method, but `super.prop` is.
            let (params, body) =
                self.with_function_context(is_async, is_generator, true, |parser| {
                    let params = parser.parse_formal_parameters()?;
                    parser.in_params = false;
                    let body = parser.parse_function_body()?;
                    Ok((params, body))
                })?;
            if is_getter && !params.params.is_empty() {
                return Err(self.error("a getter must not have parameters"));
            }
            if is_setter {
                if params.params.len() != 1 {
                    return Err(self.error("a setter must have exactly one parameter"));
                }
                if params.params[0].is_rest {
                    return Err(self.error("a setter parameter may not be a rest parameter"));
                }
            }
            let effective_strict = self.strict || body.strict;
            self.validate_formals(&params, &body, effective_strict, true)?;
            // @trace REQ-PURE-015 the full method shape (parameter list and
            // body) is kept on the AST so the compiler can lower the definition
            // to a function closure; previously only the key survived.
            return Ok(if is_getter {
                PropertyDefinition::Getter {
                    name: key,
                    params,
                    body,
                }
            } else if is_setter {
                PropertyDefinition::Setter {
                    name: key,
                    params,
                    body,
                }
            } else {
                PropertyDefinition::Method {
                    name: key,
                    params,
                    body,
                    is_async,
                    is_generator,
                }
            });
        }
        if self.eat_punct(Punct::Colon)? {
            let value = self.parse_assignment()?;
            return Ok(PropertyDefinition::Property(key, value));
        }
        let PropertyName::Literal(name) = key else {
            return Err(self.error("a computed property cannot be a shorthand property"));
        };
        if !shorthand_candidate {
            return Err(self.error("a string or numeric literal cannot be a shorthand property"));
        }
        // @trace REQ-PURE-015 the shorthand form is an IdentifierReference
        // (and the cover-initialized form an assignment target), so an
        // escaped ReservedWord spelling is an early error here; the
        // `key: value` form above is an IdentifierName position and stays
        // legal.
        if key_was_escaped_ident {
            self.reject_escaped_reserved_word(&name)?;
        }
        let identifier = Identifier {
            name,
            span: Span::new(key_start, key_start),
        };
        self.check_identifier_reference_strict(&identifier)?;
        self.check_contextual_name(&identifier.name)?;
        if self.eat_punct(Punct::Eq)? {
            let value = self.parse_assignment()?;
            // @trace REQ-PURE-015 a cover-initialized name is only valid when
            // the enclosing object literal is later reinterpreted as a
            // destructuring pattern; the counter is checked at script end.
            self.cover_init_count += 1;
            return Ok(PropertyDefinition::CoverInitializedName(identifier, value));
        }
        Ok(PropertyDefinition::IdentifierReference(identifier))
    }
}

impl<'a> Parser<'a> {
    fn expression_to_assign_target(
        &mut self,
        expression: Expr,
        allow_pattern: bool,
    ) -> PResult<AssignTarget> {
        match expression.kind {
            ExprKind::Identifier(identifier) => {
                self.check_assignment_target_name(&identifier)?;
                Ok(AssignTarget::Identifier(identifier))
            }
            ExprKind::PropertyAccess(access) => {
                self.check_assignment_access(&access)?;
                Ok(AssignTarget::Access(access))
            }
            ExprKind::Parenthesized(inner) => self.expression_to_assign_target(*inner, false),
            ExprKind::Array(literal) if allow_pattern => Ok(AssignTarget::Pattern(
                self.array_literal_to_pattern(literal)?,
            )),
            ExprKind::Object(literal) if allow_pattern => Ok(AssignTarget::Pattern(
                self.object_literal_to_pattern(literal)?,
            )),
            _ => Err(self.error("invalid assignment target")),
        }
    }

    fn check_assignment_target_name(&self, identifier: &Identifier) -> PResult<()> {
        if self.strict && (identifier.name == "eval" || identifier.name == "arguments") {
            return Err(self.error(format!(
                "cannot assign to `{}` in strict mode",
                identifier.name
            )));
        }
        Ok(())
    }

    fn check_assignment_access(&self, access: &PropertyAccess) -> PResult<()> {
        if matches!(
            access.field,
            PropertyAccessField::OptionalConst(_)
                | PropertyAccessField::OptionalComputed(_)
                | PropertyAccessField::OptionalPrivate(_)
        ) {
            return Err(self.error("an optional chain cannot be an assignment target"));
        }
        self.check_assignment_optional_target(&access.target)
    }

    /// @trace REQ-PURE-015 an optional chain anywhere in the target spine makes
    /// the whole member chain an invalid assignment/update target.
    fn check_assignment_optional_target(&self, expression: &Expr) -> PResult<()> {
        match &expression.kind {
            ExprKind::PropertyAccess(access) => {
                if matches!(
                    access.field,
                    PropertyAccessField::OptionalConst(_)
                        | PropertyAccessField::OptionalComputed(_)
                        | PropertyAccessField::OptionalPrivate(_)
                ) {
                    return Err(self.error("an optional chain cannot be an assignment target"));
                }
                self.check_assignment_optional_target(&access.target)
            }
            ExprKind::Call(call) if call.optional => {
                Err(self.error("an optional chain cannot be an assignment target"))
            }
            ExprKind::Parenthesized(inner) => self.check_assignment_optional_target(inner),
            _ => Ok(()),
        }
    }

    fn expr_to_update_target(&mut self, expression: Expr) -> PResult<UpdateTarget> {
        // @trace REQ-PURE-015 IsValidSimpleAssignmentTarget recurses through
        // ParenthesizedExpression, so `((y))++` is as valid as `(y)++`; every
        // parenthesized layer is transparent to the update target.
        let mut expression = expression;
        while let ExprKind::Parenthesized(inner) = expression.kind {
            expression = *inner;
        }
        match expression.kind {
            ExprKind::Identifier(identifier) => {
                self.check_assignment_target_name(&identifier)?;
                Ok(UpdateTarget::Identifier(identifier))
            }
            ExprKind::PropertyAccess(access) => {
                self.check_assignment_access(&access)?;
                Ok(UpdateTarget::Access(access))
            }
            _ => Err(self.error("invalid update target")),
        }
    }

    /// Parses only binding-shaped destructuring targets: literals, nested
    /// patterns, defaults and rest, without member-expression targets.
    fn expression_to_binding(&mut self, expression: Expr) -> PResult<Binding> {
        match expression.kind {
            ExprKind::Identifier(identifier) => {
                self.check_binding_name(&identifier.name, false)?;
                Ok(Binding::Identifier(identifier))
            }
            ExprKind::PropertyAccess(access) => {
                self.check_assignment_access(&access)?;
                Ok(Binding::Member(access))
            }
            ExprKind::Parenthesized(inner) => self.expression_to_binding(*inner),
            ExprKind::Array(literal) => {
                Ok(Binding::Pattern(self.array_literal_to_pattern(literal)?))
            }
            ExprKind::Object(literal) => {
                Ok(Binding::Pattern(self.object_literal_to_pattern(literal)?))
            }
            _ => Err(self.error("invalid assignment target")),
        }
    }

    fn assign_target_to_binding(&mut self, target: AssignTarget) -> PResult<Binding> {
        match target {
            AssignTarget::Identifier(identifier) => Ok(Binding::Identifier(identifier)),
            AssignTarget::Access(access) => Ok(Binding::Member(access)),
            AssignTarget::Pattern(pattern) => Ok(Binding::Pattern(pattern)),
        }
    }

    fn array_literal_to_pattern(&mut self, literal: ArrayLiteral) -> PResult<Pattern> {
        if literal.trailing_comma_spread {
            return Err(self.error("a rest element may not have a trailing comma"));
        }
        let mut elements = Vec::new();
        let mut rest_seen = false;
        for element in literal.elements {
            if rest_seen {
                return Err(self.error("rest element must be the last element in an array pattern"));
            }
            match element {
                None => elements.push(None),
                Some(Expr {
                    kind: ExprKind::Spread(inner),
                    ..
                }) => {
                    rest_seen = true;
                    let binding = self.expression_to_binding(*inner)?;
                    elements.push(Some(PatternElement::Rest(binding)));
                }
                Some(Expr {
                    kind: ExprKind::Assign(assign),
                    ..
                }) if matches!(assign.op, AssignOp::Assign) => {
                    let binding = self.assign_target_to_binding(assign.lhs)?;
                    elements.push(Some(PatternElement::Single {
                        binding,
                        default_init: Some(*assign.rhs),
                    }));
                }
                Some(expression) => {
                    let binding = self.expression_to_binding(expression)?;
                    elements.push(Some(PatternElement::Single {
                        binding,
                        default_init: None,
                    }));
                }
            }
        }
        Ok(Pattern::Array(elements))
    }

    fn object_literal_to_pattern(&mut self, literal: ObjectLiteral) -> PResult<Pattern> {
        if literal.trailing_comma_after_spread {
            return Err(self.error("a rest element may not have a trailing comma"));
        }
        let mut properties = Vec::new();
        let mut rest_seen = false;
        for property in literal.properties {
            if rest_seen {
                return Err(
                    self.error("rest element must be the last element in an object pattern")
                );
            }
            match property {
                PropertyDefinition::IdentifierReference(identifier) => {
                    self.check_binding_name(&identifier.name, false)?;
                    properties.push(PatternProperty::Property {
                        key: PropertyName::Literal(identifier.name.clone()),
                        value: PatternElement::Single {
                            binding: Binding::Identifier(identifier),
                            default_init: None,
                        },
                    });
                }
                PropertyDefinition::Property(key, value) => {
                    let element = match value {
                        Expr {
                            kind: ExprKind::Assign(assign),
                            ..
                        } if matches!(assign.op, AssignOp::Assign) => PatternElement::Single {
                            binding: self.assign_target_to_binding(assign.lhs)?,
                            default_init: Some(*assign.rhs),
                        },
                        expression => PatternElement::Single {
                            binding: self.expression_to_binding(expression)?,
                            default_init: None,
                        },
                    };
                    properties.push(PatternProperty::Property {
                        key,
                        value: element,
                    });
                }
                PropertyDefinition::CoverInitializedName(identifier, default) => {
                    self.check_binding_name(&identifier.name, false)?;
                    // @trace REQ-PURE-015 the cover-initialized name was
                    // consumed as a destructuring binding, so it is no longer
                    // an unconsumed cover grammar.
                    self.cover_init_count = self.cover_init_count.saturating_sub(1);
                    properties.push(PatternProperty::Property {
                        key: PropertyName::Literal(identifier.name.clone()),
                        value: PatternElement::Single {
                            binding: Binding::Identifier(identifier),
                            default_init: Some(default),
                        },
                    });
                }
                PropertyDefinition::Spread(inner) => {
                    rest_seen = true;
                    let binding = self.expression_to_binding(*inner)?;
                    properties.push(PatternProperty::Rest(binding));
                }
                PropertyDefinition::Method { .. }
                | PropertyDefinition::Getter { .. }
                | PropertyDefinition::Setter { .. } => {
                    return Err(
                        self.error("a method definition is not valid in a destructuring pattern")
                    );
                }
            }
        }
        Ok(Pattern::Object(properties))
    }

    fn check_list_declarations(&self, items: &[StmtListItem], block_level: bool) -> PResult<()> {
        // @trace REQ-PURE-015 LexicallyDeclaredNames: let/const/using bindings
        // and class declarations are always lexical; a function declaration is
        // lexical inside a block/case list but var-scoped at the top level of
        // a script or function body.
        let mut lexical: Vec<String> = Vec::new();
        for item in items {
            let StmtListItem::Declaration(declaration) = item else {
                continue;
            };
            match &**declaration {
                Decl::Lexical(lexical_decl) => {
                    let mut names = Vec::new();
                    for variable in lexical_decl.variables() {
                        collect_binding_names(&variable.binding, &mut names);
                    }
                    for name in names {
                        if lexical.contains(&name) {
                            return Err(
                                self.error(format!("duplicate lexical declaration `{name}`"))
                            );
                        }
                        lexical.push(name);
                    }
                }
                Decl::Class(class) => {
                    let name = class
                        .name
                        .as_ref()
                        .map(|identifier| identifier.name.clone())
                        .expect("class declarations always carry a name");
                    if lexical.contains(&name) {
                        return Err(self.error(format!("duplicate lexical declaration `{name}`")));
                    }
                    lexical.push(name);
                }
                Decl::Function(function) if block_level => {
                    if lexical.contains(&function.name.name) {
                        return Err(self.error(format!(
                            "duplicate lexical declaration `{}`",
                            function.name.name
                        )));
                    }
                    lexical.push(function.name.name.clone());
                }
                Decl::Function(_) | Decl::Unsupported(_) => {}
            }
        }
        let mut vars = Vec::new();
        for item in items {
            collect_var_names_item(item, &mut vars, !block_level);
        }
        for name in &lexical {
            if vars.contains(name) {
                return Err(self.error(format!("`{name}` is declared both lexically and with var")));
            }
        }
        Ok(())
    }
}

/// @trace REQ-PURE-015 collects VarDeclaredNames. `include_functions` is true
/// only for the direct list of a script/function body, where function
/// declarations are var-scoped; inside blocks and case lists they are lexical
/// and therefore never var-declared names.
/// @trace REQ-PURE-015 helpers for for-in/of head validation. A for-of head
/// declaration may not carry an initializer, and a for-in lexical head must
/// bind exactly one name with no initializer.
fn declaration_has_initializer_var(declaration: &VarDeclaration) -> bool {
    match declaration {
        VarDeclaration::Var(variables) => variables.iter().any(|variable| variable.init.is_some()),
    }
}

fn declaration_has_initializer_lexical(declaration: &LexicalDecl) -> bool {
    match declaration {
        LexicalDecl::Let(variables)
        | LexicalDecl::Const(variables)
        | LexicalDecl::Using(variables)
        | LexicalDecl::AwaitUsing(variables) => {
            variables.iter().any(|variable| variable.init.is_some())
        }
    }
}

fn declaration_variable_count(declaration: &LexicalDecl) -> usize {
    match declaration {
        LexicalDecl::Let(variables)
        | LexicalDecl::Const(variables)
        | LexicalDecl::Using(variables)
        | LexicalDecl::AwaitUsing(variables) => variables.len(),
    }
}

fn collect_var_names_item(item: &StmtListItem, vars: &mut Vec<String>, include_functions: bool) {
    match item {
        StmtListItem::Statement(statement) => collect_var_names_statement(statement, vars),
        StmtListItem::Declaration(declaration) => {
            if include_functions && let Decl::Function(function) = &**declaration {
                vars.push(function.name.name.clone());
            }
        }
    }
}

fn collect_var_names_statement(statement: &Stmt, vars: &mut Vec<String>) {
    match statement {
        Stmt::Var(declaration) => collect_var_declaration_names(declaration, vars),
        Stmt::Block(block) => {
            for item in &block.statements {
                collect_var_names_item(item, vars, false);
            }
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_var_names_statement(then_branch, vars);
            if let Some(else_branch) = else_branch {
                collect_var_names_statement(else_branch, vars);
            }
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
            collect_var_names_statement(body, vars);
        }
        Stmt::For { init, body, .. } => {
            if let Some(ForLoopInitializer::Var(declaration)) = init {
                collect_var_declaration_names(declaration, vars);
            }
            collect_var_names_statement(body, vars);
        }
        Stmt::ForIn { left, body, .. } | Stmt::ForOf { left, body, .. } => {
            if let ForLoopInitializer::Var(declaration) = left {
                collect_var_declaration_names(declaration, vars);
            }
            collect_var_names_statement(body, vars);
        }
        Stmt::Switch { cases, .. } => {
            for case in cases {
                for item in &case.body {
                    collect_var_names_item(item, vars, false);
                }
            }
        }
        Stmt::Labelled { body, .. } | Stmt::With { body, .. } => {
            collect_var_names_statement(body, vars);
        }
        // @trace REQ-PURE-015: `var` declarations inside try/catch/finally are
        // function-scoped and take part in the var/lexical conflict checks.
        Stmt::Try {
            try_block,
            catch_block,
            finally_block,
            ..
        } => {
            for item in &try_block.statements {
                collect_var_names_item(item, vars, false);
            }
            if let Some(catch_block) = catch_block {
                for item in &catch_block.statements {
                    collect_var_names_item(item, vars, false);
                }
            }
            if let Some(finally_block) = finally_block {
                for item in &finally_block.statements {
                    collect_var_names_item(item, vars, false);
                }
            }
        }
        _ => {}
    }
}

fn collect_var_declaration_names(declaration: &VarDeclaration, vars: &mut Vec<String>) {
    match declaration {
        VarDeclaration::Var(variables) => {
            for variable in variables {
                collect_binding_names(&variable.binding, vars);
            }
        }
    }
}

/// Names lexically declared at the top level of a block: `let`/`const`/`using`
/// bindings, class declarations and function declarations.
/// @trace REQ-PURE-015
fn collect_block_lexical_names(block: &Block, out: &mut Vec<String>) {
    for item in &block.statements {
        match item {
            StmtListItem::Declaration(declaration) => match &**declaration {
                Decl::Lexical(declaration) => {
                    for variable in declaration.variables() {
                        collect_binding_names(&variable.binding, out);
                    }
                }
                Decl::Function(function) => out.push(function.name.name.clone()),
                Decl::Class(class) => out.push(
                    class
                        .name
                        .as_ref()
                        .map(|identifier| identifier.name.clone())
                        .expect("class declarations always carry a name"),
                ),
                Decl::Unsupported(_) => {}
            },
            StmtListItem::Statement(_) => {}
        }
    }
}

/// Reports whether any of `catch_names` conflicts with a lexically declared
/// name of `block`. @trace REQ-PURE-015
fn find_catch_lexical_conflict(block: &Block, catch_names: &[String]) -> Option<String> {
    let mut lexical: Vec<String> = Vec::new();
    collect_block_lexical_names(block, &mut lexical);
    catch_names
        .iter()
        .find(|name| lexical.contains(name))
        .cloned()
}

/// Reports whether any of `catch_names` conflicts with a `var`/function name
/// declared in `block`. @trace REQ-PURE-015
fn find_catch_var_conflict(block: &Block, catch_names: &[String]) -> Option<String> {
    let mut vars: Vec<String> = Vec::new();
    for item in &block.statements {
        collect_var_names_item(item, &mut vars, false);
    }
    catch_names.iter().find(|name| vars.contains(name)).cloned()
}

// ---------------------------------------------------------------------------
// @trace REQ-PURE-015 stricter regular-expression pattern validation
// ---------------------------------------------------------------------------
// @trace REQ-PURE-015 stricter regular-expression pattern validation
// ---------------------------------------------------------------------------
//
// The runtime engine for regular expressions belongs to a later slice; the
// parser only rejects the shapes ECMA-262 defines as early errors. This
// scanner is deliberately conservative: it accepts every well-formed pattern
// shape it does not need to inspect and rejects only: unbalanced groups,
// invalid/duplicate named capture groups, quantifiers with nothing to repeat,
// out-of-order braced quantifier bounds, quantified lookbehind assertions,
// unicode-mode lone braces and identity escapes, and character-class range
// errors.

#[derive(Clone, Copy, PartialEq, Eq)]
enum RegexpGroupKind {
    Normal,
    Lookahead,
    Lookbehind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RegexpClassAtom {
    Char(char),
    Set,
}

fn regexp_identifier_start(ch: char) -> bool {
    ch != '\u{2e2f}' && (ch == '$' || ch == '_' || ch.is_alphabetic())
}

fn regexp_identifier_continue(ch: char) -> bool {
    regexp_identifier_start(ch)
        || ch == '\u{200c}'
        || ch == '\u{200d}'
        || ch.is_alphanumeric()
        || matches!(ch, '\u{0300}'..='\u{036f}')
}

fn regexp_escape_allowed(ch: char, in_class: bool) -> bool {
    matches!(
        ch,
        'd' | 'D'
            | 's'
            | 'S'
            | 'w'
            | 'W'
            | 'b'
            | 'B'
            | 'f'
            | 'n'
            | 'r'
            | 't'
            | 'v'
            | 'c'
            | 'x'
            | 'u'
            | 'p'
            | 'P'
            | 'k'
            | '0'
            | '^'
            | '$'
            | '\\'
            | '.'
            | '*'
            | '+'
            | '?'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '|'
            | '/'
    ) || (in_class && ch == '-')
}

fn regexp_unicode_char(chars: &[char], mut index: usize) -> Result<(usize, char), String> {
    debug_assert_eq!(chars.get(index), Some(&'u'));
    index += 1;
    let value;
    if chars.get(index) == Some(&'{') {
        index += 1;
        let mut digits = String::new();
        while let Some(&ch) = chars.get(index) {
            if ch == '}' {
                break;
            }
            if !ch.is_ascii_hexdigit() {
                return Err("invalid unicode escape".to_owned());
            }
            digits.push(ch);
            index += 1;
        }
        if digits.is_empty() || chars.get(index) != Some(&'}') {
            return Err("invalid unicode escape".to_owned());
        }
        index += 1;
        value = u32::from_str_radix(&digits, 16)
            .map_err(|_| "unicode escape out of range".to_owned())?;
    } else {
        let mut digits = String::new();
        for _ in 0..4 {
            let Some(&ch) = chars.get(index) else {
                return Err("invalid unicode escape".to_owned());
            };
            if !ch.is_ascii_hexdigit() {
                return Err("invalid unicode escape".to_owned());
            }
            digits.push(ch);
            index += 1;
        }
        value =
            u32::from_str_radix(&digits, 16).map_err(|_| "invalid unicode escape".to_owned())?;
    }
    let decoded = char::from_u32(value).ok_or_else(|| "invalid unicode escape".to_owned())?;
    Ok((index, decoded))
}

fn regexp_braced_quantifier(chars: &[char], index: usize) -> Option<(usize, u64, Option<u64>)> {
    let mut scan = index + 1;
    let mut lower = String::new();
    while let Some(&ch) = chars.get(scan) {
        if ch.is_ascii_digit() {
            lower.push(ch);
            scan += 1;
        } else {
            break;
        }
    }
    if lower.is_empty() {
        return None;
    }
    let min: u64 = lower.parse().ok()?;
    if chars.get(scan) == Some(&'}') {
        return Some((scan + 1, min, Some(min)));
    }
    if chars.get(scan) != Some(&',') {
        return None;
    }
    scan += 1;
    if chars.get(scan) == Some(&'}') {
        return Some((scan + 1, min, None));
    }
    let mut upper = String::new();
    while let Some(&ch) = chars.get(scan) {
        if ch.is_ascii_digit() {
            upper.push(ch);
            scan += 1;
        } else {
            break;
        }
    }
    if upper.is_empty() || chars.get(scan) != Some(&'}') {
        return None;
    }
    let max: u64 = upper.parse().ok()?;
    Some((scan + 1, min, Some(max)))
}

fn regexp_group_name(chars: &[char], index: usize) -> Result<(usize, String), String> {
    let mut scan = index;
    let mut name = String::new();
    while let Some(&ch) = chars.get(scan) {
        if ch == '>' {
            return Ok((scan + 1, name));
        }
        if ch == '\\' {
            if chars.get(scan + 1) != Some(&'u') {
                return Err("invalid group specifier escape".to_owned());
            }
            let (next, decoded) = regexp_unicode_char(chars, scan + 1)?;
            name.push(decoded);
            scan = next;
            continue;
        }
        name.push(ch);
        scan += 1;
    }
    Err("unterminated group specifier".to_owned())
}

fn regexp_class_atom(
    chars: &[char],
    index: usize,
    unicode: bool,
) -> Result<(usize, RegexpClassAtom), String> {
    let ch = chars[index];
    if ch != '\\' {
        return Ok((index + 1, RegexpClassAtom::Char(ch)));
    }
    let Some(&escaped) = chars.get(index + 1) else {
        return Err("unterminated character class".to_owned());
    };
    if matches!(escaped, 'd' | 'D' | 's' | 'S' | 'w' | 'W') {
        return Ok((index + 2, RegexpClassAtom::Set));
    }
    if escaped == 'u' {
        let (next, decoded) = regexp_unicode_char(chars, index + 1)?;
        return Ok((next, RegexpClassAtom::Char(decoded)));
    }
    if escaped == 'x' {
        let high = chars.get(index + 2).and_then(|ch| ch.to_digit(16));
        let low = chars.get(index + 3).and_then(|ch| ch.to_digit(16));
        let (Some(high), Some(low)) = (high, low) else {
            return Err("invalid hexadecimal escape".to_owned());
        };
        let value = high * 16 + low;
        let decoded =
            char::from_u32(value).ok_or_else(|| "invalid hexadecimal escape".to_owned())?;
        return Ok((index + 4, RegexpClassAtom::Char(decoded)));
    }
    if escaped == 'c' {
        let Some(&letter) = chars.get(index + 2) else {
            return Err("invalid control escape".to_owned());
        };
        if !letter.is_ascii_alphabetic() {
            return Err("invalid control escape".to_owned());
        }
        let value = (letter as u32) % 32;
        let decoded = char::from_u32(value).ok_or_else(|| "invalid control escape".to_owned())?;
        return Ok((index + 3, RegexpClassAtom::Char(decoded)));
    }
    if unicode {
        if escaped.is_ascii_digit() {
            return Err("decimal escape in a unicode-mode character class".to_owned());
        }
        if !regexp_escape_allowed(escaped, true) {
            return Err(format!(
                "invalid identity escape `\\{escaped}` in unicode mode"
            ));
        }
    }
    let decoded = if escaped == 'b' { '\u{8}' } else { escaped };
    Ok((index + 2, RegexpClassAtom::Char(decoded)))
}

fn regexp_scan_class(chars: &[char], mut index: usize, unicode: bool) -> Result<usize, String> {
    if chars.get(index) == Some(&'^') {
        index += 1;
    }
    loop {
        let Some(&ch) = chars.get(index) else {
            return Err("unterminated character class".to_owned());
        };
        if ch == ']' {
            return Ok(index + 1);
        }
        let (next, atom) = regexp_class_atom(chars, index, unicode)?;
        index = next;
        if chars.get(index) == Some(&'-') && chars.get(index + 1) != Some(&']') {
            index += 1;
            let (next, second) = regexp_class_atom(chars, index, unicode)?;
            index = next;
            if unicode {
                if atom == RegexpClassAtom::Set || second == RegexpClassAtom::Set {
                    return Err("class escape used as a range bound in unicode mode".to_owned());
                }
                if let (RegexpClassAtom::Char(lower), RegexpClassAtom::Char(upper)) = (atom, second)
                    && upper < lower
                {
                    return Err("range out of order in character class".to_owned());
                }
            }
        }
    }
}

fn regexp_validate_pattern(pattern: &str, unicode: bool) -> Result<(), String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut index = 0usize;
    let mut groups: Vec<RegexpGroupKind> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut k_references: Vec<Option<String>> = Vec::new();
    let mut bare_k_count: usize = 0;
    let mut quantifiable = false;
    let mut last_quantifier = false;
    let mut lazy = false;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                index += 1;
                let Some(&escaped) = chars.get(index) else {
                    return Err("trailing backslash".to_owned());
                };
                if unicode && !regexp_escape_allowed(escaped, false) {
                    return Err(format!(
                        "invalid identity escape `\\{escaped}` in unicode mode"
                    ));
                }
                match escaped {
                    'u' => {
                        let (next, _) = regexp_unicode_char(&chars, index)?;
                        index = next;
                    }
                    'x' => {
                        let high = chars.get(index + 1).and_then(|ch| ch.to_digit(16));
                        let low = chars.get(index + 2).and_then(|ch| ch.to_digit(16));
                        if high.is_none() || low.is_none() {
                            return Err("invalid hexadecimal escape".to_owned());
                        }
                        index += 3;
                    }
                    'c' => {
                        let Some(&letter) = chars.get(index + 1) else {
                            return Err("invalid control escape".to_owned());
                        };
                        if !letter.is_ascii_alphabetic() {
                            return Err("invalid control escape".to_owned());
                        }
                        index += 2;
                    }
                    'k' => {
                        // @trace REQ-PURE-015 A named backreference is only
                        // valid when the referenced group actually exists and
                        // the reference is syntactically complete. The final
                        // existence check is deferred to the end of the scan so
                        // forward references can resolve. A bare `\k` without
                        // `<` is an Annex B IdentityEscape in non-unicode
                        // patterns; unicode mode rejects it outright.
                        if chars.get(index + 1) == Some(&'<') {
                            let mut end = index + 2;
                            while end < chars.len() && chars[end] != '>' {
                                end += 1;
                            }
                            if end >= chars.len() {
                                k_references.push(None);
                                index += 1;
                            } else {
                                let name: String = chars[index + 2..end].iter().collect();
                                let valid = {
                                    let mut name_chars = name.chars();
                                    let first = name_chars.next().unwrap_or('\0');
                                    regexp_identifier_start(first)
                                        && name_chars.all(regexp_identifier_continue)
                                };
                                if name.is_empty() || !valid {
                                    k_references.push(None);
                                    index += 1;
                                } else {
                                    k_references.push(Some(name));
                                    index = end + 1;
                                }
                            }
                        } else if unicode {
                            return Err("invalid identity escape `\\k` in unicode mode".to_owned());
                        } else {
                            bare_k_count += 1;
                            index += 1;
                        }
                    }
                    '0'..='9' if unicode => {
                        return Err("decimal escape in a unicode-mode pattern".to_owned());
                    }
                    _ => index += 1,
                }
                quantifiable = true;
                last_quantifier = false;
            }
            '[' => {
                index = regexp_scan_class(&chars, index + 1, unicode)?;
                quantifiable = true;
                last_quantifier = false;
            }
            '(' => {
                groups.push(RegexpGroupKind::Normal);
                quantifiable = false;
                last_quantifier = false;
                index += 1;
                if chars.get(index) == Some(&'?') {
                    index += 1;
                    match chars.get(index) {
                        Some('=') | Some('!') => {
                            if let Some(group) = groups.last_mut() {
                                *group = RegexpGroupKind::Lookahead;
                            }
                            index += 1;
                        }
                        Some(':') => index += 1,
                        Some('<') => {
                            if chars.get(index + 1) == Some(&'=')
                                || chars.get(index + 1) == Some(&'!')
                            {
                                if let Some(group) = groups.last_mut() {
                                    *group = RegexpGroupKind::Lookbehind;
                                }
                                index += 2;
                            } else {
                                let (next, name) = regexp_group_name(&chars, index + 1)?;
                                index = next;
                                if name.is_empty() {
                                    return Err("empty group specifier".to_owned());
                                }
                                let mut name_chars = name.chars();
                                let first = name_chars.next().unwrap_or('\0');
                                if !regexp_identifier_start(first)
                                    || !name_chars.all(regexp_identifier_continue)
                                {
                                    return Err(format!("invalid group specifier name `{name}`"));
                                }
                                if names.contains(&name) {
                                    return Err(format!("duplicate group specifier name `{name}`"));
                                }
                                names.push(name);
                            }
                        }
                        Some(_) => {
                            // Inline modifiers `(?ims-ims: pattern)`.
                            let mut scan = index;
                            let mut adding = true;
                            let mut add: Vec<char> = Vec::new();
                            let mut remove: Vec<char> = Vec::new();
                            loop {
                                match chars.get(scan) {
                                    Some(':') => {
                                        scan += 1;
                                        break;
                                    }
                                    Some('-') if adding => {
                                        adding = false;
                                        scan += 1;
                                    }
                                    Some(&flag) if matches!(flag, 'i' | 'm' | 's') => {
                                        if adding {
                                            if add.contains(&flag) {
                                                return Err("duplicate group modifier".to_owned());
                                            }
                                            add.push(flag);
                                        } else {
                                            if remove.contains(&flag) {
                                                return Err("duplicate group modifier".to_owned());
                                            }
                                            remove.push(flag);
                                        }
                                        scan += 1;
                                    }
                                    _ => {
                                        return Err("invalid group modifier syntax".to_owned());
                                    }
                                }
                            }
                            if add.is_empty() && remove.is_empty() {
                                return Err("empty group modifier set".to_owned());
                            }
                            for flag in &add {
                                if remove.contains(flag) {
                                    return Err(
                                        "a group modifier may not be both added and removed"
                                            .to_owned(),
                                    );
                                }
                            }
                            index = scan;
                        }
                        None => return Err("unterminated group".to_owned()),
                    }
                }
            }
            ')' => {
                match groups.pop() {
                    Some(RegexpGroupKind::Normal) => quantifiable = true,
                    Some(RegexpGroupKind::Lookahead) => quantifiable = !unicode,
                    Some(RegexpGroupKind::Lookbehind) => quantifiable = false,
                    None => {
                        if unicode {
                            return Err("unmatched `)`".to_owned());
                        }
                        quantifiable = true;
                    }
                }
                last_quantifier = false;
                index += 1;
            }
            '|' => {
                quantifiable = false;
                last_quantifier = false;
                index += 1;
            }
            '^' | '$' => {
                quantifiable = false;
                last_quantifier = false;
                index += 1;
            }
            '*' | '+' => {
                if !quantifiable {
                    return Err("nothing to repeat".to_owned());
                }
                quantifiable = false;
                last_quantifier = true;
                lazy = false;
                index += 1;
            }
            '?' => {
                if last_quantifier && !lazy {
                    lazy = true;
                    index += 1;
                    continue;
                }
                if !quantifiable {
                    return Err("nothing to repeat".to_owned());
                }
                quantifiable = false;
                last_quantifier = true;
                lazy = false;
                index += 1;
            }
            '{' => {
                if let Some((next, lower, upper)) = regexp_braced_quantifier(&chars, index) {
                    if !quantifiable {
                        return Err("nothing to repeat".to_owned());
                    }
                    if let Some(upper) = upper
                        && upper < lower
                    {
                        return Err("numbers out of order in a braced quantifier".to_owned());
                    }
                    quantifiable = false;
                    last_quantifier = true;
                    lazy = false;
                    index = next;
                } else {
                    if unicode {
                        return Err("invalid braced quantifier in unicode mode".to_owned());
                    }
                    quantifiable = true;
                    last_quantifier = false;
                    index += 1;
                }
            }
            '}' => {
                if unicode {
                    return Err("lone `}` in a unicode-mode pattern".to_owned());
                }
                quantifiable = true;
                last_quantifier = false;
                index += 1;
            }
            _ => {
                quantifiable = true;
                last_quantifier = false;
                index += 1;
            }
        }
    }
    if !groups.is_empty() {
        return Err("unterminated group".to_owned());
    }
    // @trace REQ-PURE-015 Deferred named-backreference check: every `\k<name>`
    // must reference a declared group; a syntactically incomplete reference is
    // an early error in both modes. Once the pattern declares named groups, a
    // bare `\k` is no longer the Annex B IdentityEscape and is an early error.
    if bare_k_count > 0 && !names.is_empty() {
        return Err("incomplete named backreference".to_owned());
    }
    if unicode || !names.is_empty() {
        for reference in k_references {
            let Some(name) = reference else {
                return Err("incomplete named backreference".to_owned());
            };
            if !names.contains(&name) {
                return Err(format!("unknown group name `{name}`"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_duplicate_constructor_is_parse_error() {
        assert!(parse_script("class C { constructor() {} constructor() {} }").is_err());
    }

    #[test]
    fn class_base_constructor_rejects_super_call() {
        assert!(parse_script("class C { constructor() { super(); } }").is_err());
    }

    #[test]
    fn class_field_named_constructor_is_parse_error() {
        assert!(parse_script("class C { constructor; }").is_err());
    }

    #[test]
    fn object_method_rejects_duplicate_parameters() {
        assert!(parse_script("var o = { m(a, a) {} };").is_err());
    }

    #[test]
    fn dynamic_import_requires_at_least_one_argument() {
        assert!(parse_script("import();").is_err());
    }

    #[test]
    fn dynamic_import_rejects_new_callee() {
        assert!(parse_script("new import('x');").is_err());
    }

    #[test]
    fn switch_cross_case_lexical_redeclaration_is_error() {
        assert!(parse_script("switch (0) { case 1: let x; default: let x; }").is_err());
    }

    #[test]
    fn block_scope_rejects_function_redeclaration() {
        assert!(parse_script("{ function f() {} function f() {} }").is_err());
    }

    #[test]
    fn for_await_requires_async_context() {
        assert!(parse_script("for await (let x of []) {}").is_err());
    }

    #[test]
    fn for_of_head_rejects_initializer() {
        assert!(parse_script("for (let x = 1 of []) {}").is_err());
    }

    #[test]
    fn async_function_rejects_await_parameter() {
        assert!(parse_script("async function f(a = await 1) {}").is_err());
    }

    #[test]
    fn generator_rejects_yield_parameter() {
        assert!(parse_script("function *g(x = yield 1) {}").is_err());
    }

    #[test]
    fn super_call_outside_derived_constructor_errors() {
        assert!(parse_script("class C { method() { super(); } }").is_err());
    }

    #[test]
    fn super_property_outside_class_errors() {
        assert!(parse_script("super.x;").is_err());
    }

    #[test]
    fn import_meta_is_not_allowed_in_scripts() {
        assert!(parse_script("import.meta;").is_err());
    }

    #[test]
    fn new_target_outside_function_errors() {
        assert!(parse_script("new.target;").is_err());
    }

    #[test]
    fn untagged_template_invalid_escape_errors() {
        assert!(parse_script("var x = `\\u{zzzz}`;").is_err());
    }

    #[test]
    fn string_prologue_legacy_escape_before_use_strict_errors() {
        assert!(parse_script("function f() { \"\\1\"; \"use strict\"; }").is_err());
    }

    #[test]
    fn regexp_invalid_braced_quantifier_errors() {
        assert!(parse_script("/{2}/;").is_err());
    }

    #[test]
    fn private_name_outside_class_errors() {
        assert!(parse_script("#x in {};").is_err());
    }

    #[test]
    fn escaped_async_modifier_is_not_recognized() {
        assert!(parse_script("var C = class { a\\u0073ync value() {} };").is_err());
    }

    // @trace REQ-PURE-015 named capture groups: dangling/incomplete `\k<...>`
    // references are early errors; complete references to declared groups and
    // non-unicode identity escapes stay valid.
    #[test]
    fn regexp_named_backreference_environment() {
        assert!(parse_script("/(?<a>a)\\k<ab>/u;").is_err());
        assert!(parse_script("/(?<ab>a)\\k<a>/u;").is_err());
        assert!(parse_script("/\\k<a>(?<ab>a)/u;").is_err());
        assert!(parse_script("/\\k<a>(?<b>x)/;").is_err());
        assert!(parse_script("/(?<a>.)\\k<a/u;").is_err());
        assert!(parse_script("/(?<a>.)\\k<>/;").is_err());
        assert!(parse_script("/(?<a>.)\\k/;").is_err());
        assert!(parse_script("/\\k/u;").is_err());
        assert!(parse_script("/(?<a>.)\\k<a>/u;").is_ok());
        assert!(parse_script("/(?<a>.)\\k<a>/;").is_ok());
        let result = parse_script("/\\k/;");
        if let Err(error) = &result {
            panic!("unexpected rejection of bare \\k: {error}");
        }
        assert!(result.is_ok());
    }

    // @trace REQ-PURE-015 `using` declarations admit only a binding
    // identifier, never a destructuring pattern.
    #[test]
    fn using_binding_pattern_is_error() {
        assert!(parse_script("{ using [] = null; }").is_err());
        assert!(parse_script("{ using x = null, {} = null; }").is_err());
        assert!(parse_script("async function f() { await using {} = null; }").is_err());
        assert!(parse_script("{ using x = null; }").is_ok());
    }

    // @trace REQ-PURE-015 for-head bound names may not reappear in the body.
    #[test]
    fn for_head_bound_names_in_statement_checked() {
        assert!(parse_script("for (let x; false; ) { var x; }").is_err());
        assert!(parse_script("for (const x = 0; false; ) { var x; }").is_err());
        assert!(parse_script("for (let x in {}) { var x; }").is_err());
        assert!(parse_script("for (const x in {}) { var x; }").is_err());
        assert!(parse_script("for (let x of []) { var x; }").is_err());
        assert!(parse_script("for (const x of []) { var x; }").is_err());
        assert!(parse_script("for (let x;; ) { let x; }").is_err());
        assert!(parse_script("for (let x of []) { x; }").is_ok());
    }

    // @trace REQ-PURE-015 `for (async of ...)` is not a valid for-of head.
    #[test]
    fn for_of_async_lhs_is_error() {
        assert!(parse_script("var async; for (async of [1]) ;").is_err());
        assert!(parse_script("var async; for (async of [1]) {}").is_err());
        assert!(parse_script("for (x of []) ;").is_ok());
    }

    // @trace REQ-PURE-015 a function whose body is strict code may not be
    // named `eval` or `arguments`.
    #[test]
    fn function_name_strict_body_is_error() {
        assert!(parse_script("function arguments() { 'use strict'; }").is_err());
        assert!(parse_script("function eval() { 'use strict'; }").is_err());
        assert!(parse_script("(function arguments() { 'use strict'; });").is_err());
        assert!(parse_script("(function eval() { 'use strict'; });").is_err());
        assert!(parse_script("function arguments() {}").is_ok());
    }

    // @trace REQ-PURE-015 no LineTerminator is allowed before `=>`.
    #[test]
    fn arrow_line_terminator_before_arrow_is_error() {
        assert!(parse_script("var af = ()\n=> {};").is_err());
        assert!(parse_script("var af = ()\n=> x;").is_err());
        assert!(parse_script("var af = x\n=> x;").is_err());
        assert!(parse_script("var af = () => {};").is_ok());
    }

    // @trace REQ-PURE-015 a private getter/setter pair must agree on staticness.
    #[test]
    fn private_accessor_static_mismatch_is_error() {
        assert!(parse_script("class C { get #f() {} static set #f(v) {} }").is_err());
        assert!(parse_script("class C { static get #f() {} set #f(v) {} }").is_err());
        assert!(parse_script("class C { set #f(v) {} static get #f() {} }").is_err());
        assert!(parse_script("class C { static set #f(v) {} get #f() {} }").is_err());
        assert!(parse_script("class C { get #f() {} set #f(v) {} }").is_ok());
        assert!(parse_script("class C { static get #f() {} static set #f(v) {} }").is_ok());
    }

    // @trace REQ-PURE-015 duplicate `__proto__` data properties are early
    // errors; computed/method forms are not data properties.
    #[test]
    fn duplicate_proto_property_is_error() {
        assert!(parse_script("({ __proto__: null, '__proto__': null });").is_err());
        assert!(parse_script("({ __proto__: null, other: null });").is_ok());
        assert!(parse_script("({ __proto__: null, ['__proto__']: null });").is_ok());
    }

    // @trace REQ-PURE-015 a cover-initialized name must be consumed by a
    // destructuring reinterpretation.
    #[test]
    fn cover_initialized_name_outside_pattern_is_error() {
        assert!(parse_script("({ a = 1 });").is_err());
        assert!(parse_script("[{ a = 1 }] = [];").is_ok());
    }

    // @trace REQ-PURE-015 the private-name `in` production lives at the
    // relational precedence level only.
    #[test]
    fn nested_private_name_in_is_error() {
        assert!(parse_script("class C { #x; m() { #x in #x in this; } }").is_err());
        assert!(parse_script("class C { #x; m() { return #x in this; } }").is_ok());
    }

    // @trace REQ-PURE-015 a switch statement may declare only one default.
    #[test]
    fn duplicate_switch_default_is_error() {
        assert!(parse_script("switch (0) { default: ; default: ; }").is_err());
        assert!(parse_script("switch (0) { default: ; }").is_ok());
    }

    // @trace REQ-PURE-015 Identifier : IdentifierName but not ReservedWord
    // (ECMA-262 §12.1): an escaped spelling of a ReservedWord is still a
    // ReservedWord by StringValue, so BindingIdentifier positions reject it.
    #[test]
    fn escaped_reserved_word_binding_positions_are_errors() {
        // The unescaped spelling is a Keyword token and was already rejected;
        // pin it alongside the escaped spelling this slice adds.
        assert!(parse_script("var if = 1;").is_err());
        let b = char::from_u32(0x5C).unwrap();
        assert!(parse_script(&format!("var {b}u0069f = 1;")).is_err());
        assert!(parse_script(&format!("function {b}u0069f() {{}}")).is_err());
        assert!(parse_script(&format!("function f({b}u0069f) {{}}")).is_err());
        assert!(parse_script(&format!("try {{}} catch ({b}u0069f) {{}}")).is_err());
        assert!(parse_script(&format!("var {b}u006eull = 1;")).is_err());
        assert!(parse_script(&format!("var {b}u0074rue = 1;")).is_err());
        assert!(parse_script(&format!("var {b}u0065num = 1;")).is_err());
        assert!(parse_script(&format!("class {b}u0069f {{}}")).is_err());
    }

    // @trace REQ-PURE-015 IdentifierReference and label positions reject an
    // escaped ReservedWord spelling; `let` stays valid in sloppy code (it is
    // not a ReservedWord there) and is rejected by the strict/lexical gates.
    #[test]
    fn escaped_reserved_word_reference_and_label_are_errors() {
        let b = char::from_u32(0x5C).unwrap();
        assert!(parse_script(&format!("{b}u0069f;")).is_err());
        assert!(parse_script("if: while (true) { break if; }").is_err());
        assert!(parse_script(&format!("{b}u0069f: while (true) {{ break {b}u0069f; }}")).is_err());
        assert!(parse_script(&format!("var l{b}u0065t = 1; l{b}u0065t;")).is_ok());
        assert!(parse_script(&format!("l{b}u0065t: while (true) {{ break l{b}u0065t; }}")).is_ok());
        assert!(parse_script(&format!("\"use strict\"; var l{b}u0065t = 1;")).is_err());
        assert!(parse_script(&format!("let l{b}u0065t = 1;")).is_err());
    }

    // @trace REQ-PURE-015 the object-literal shorthand is an
    // IdentifierReference (cover-initialized names included), so an escaped
    // ReservedWord spelling is an early error there.
    #[test]
    fn escaped_reserved_word_shorthand_property_is_error() {
        let b = char::from_u32(0x5C).unwrap();
        assert!(parse_script(&format!("var x = {{ {b}u0069f }};")).is_err());
        assert!(parse_script(&format!("var {b}u0069f = 1; var x = {{ {b}u0069f }};")).is_err());
        assert!(parse_script(&format!("({{ {b}u0069f = 1 }} = {{ if: 1 }});")).is_err());
    }

    // @trace REQ-PURE-015 IdentifierName positions keep accepting escaped
    // ReservedWord spellings (property names, member access, binding-pattern
    // keys); these are the regression pins for the 6a-E1 positive family.
    #[test]
    fn escaped_reserved_word_identifier_name_positions_are_valid() {
        let b = char::from_u32(0x5C).unwrap();
        assert!(parse_script("var obj = { var: 1 };").is_ok());
        assert!(parse_script("obj.if;").is_ok());
        assert!(parse_script(&format!("var x = {{ {b}u0069f: 2, {b}u0076ar: 3 }};")).is_ok());
        assert!(parse_script(&format!("var o = {{}}; o.{b}u0069f = 1;")).is_ok());
        assert!(parse_script(&format!("var {{ {b}u0069f: y }} = {{ if: 5 }};")).is_ok());
        assert!(parse_script(&format!("var x = {{ {b}u0065num: 1 }};")).is_ok());
    }

    // @trace REQ-PURE-015 template substitutions are parsed from the recorded
    // `${…}` spans; the surrounding literal chunks stay raw text.
    #[test]
    fn template_literal_with_substitution_parses() {
        assert!(parse_script("var x = `a${1} b${2}c`;").is_ok());
        assert!(parse_script("var x = `${ \"x\" }`;").is_ok());
        assert!(parse_script("var x = tag`a${b}c`;").is_ok());
    }

    #[test]
    fn template_literal_invalid_substitution_is_parse_error() {
        assert!(parse_script("var x = `a${}`;").is_err());
        assert!(parse_script("var x = `a${1 +}`;").is_err());
    }

    // @trace REQ-PURE-015 object method definitions keep their parameter list
    // and body in the AST; the parser-level early errors (getter/setter arity)
    // stay in force.
    #[test]
    fn object_method_shapes_parse() {
        assert!(parse_script("var o = { m(a, b) { return a + b; } };").is_ok());
        assert!(parse_script("var o = { *m() {} };").is_ok());
        assert!(parse_script("var o = { async m() {} };").is_ok());
        assert!(parse_script("var o = { get x() { return 1; } };").is_ok());
        assert!(parse_script("var o = { set x(v) {} };").is_ok());
    }

    #[test]
    fn update_target_unwraps_nested_parentheses() {
        assert!(parse_script("(y)++;").is_ok());
        assert!(parse_script("((y))++;").is_ok());
        assert!(parse_script("((y))--;").is_ok());
    }

    #[test]
    fn do_while_asi_same_line() {
        assert!(parse_script("var x; do break; while (0) x = 42;").is_ok());
        assert!(parse_script("x = 0; do do do; while (x) while (x) while (x) x = 39;").is_ok());
    }

    #[test]
    fn conditional_true_branch_allows_in() {
        assert!(parse_script("for (true ? '' in cond1() : cond2(); false; ) ;").is_ok());
    }

    #[test]
    fn for_of_destructuring_init_in() {
        assert!(
            parse_script(
                "var prop; var counter = 0; for ({ prop = 'x' in {} } of [{}]) { counter += 1; }"
            )
            .is_ok()
        );
        assert!(
            parse_script(
                "var x; var counter = 0; for ([ x = 'x' in {} ] of [[]]) { counter += 1; }"
            )
            .is_ok()
        );
    }

    #[test]
    fn let_identifier_in_for_head() {
        assert!(parse_script("var let; let = 1; for ( let; ; ) break;").is_ok());
        assert!(parse_script("var let; let = 3; for ( let = 3; ; ) break;").is_ok());
    }

    #[test]
    fn legacy_octal_escape_sloppy() {
        assert!(parse_script("var x = '\\0';").is_ok());
        assert!(parse_script("var x = '\\08';").is_ok());
        assert!(parse_script("var x = '\\10';").is_ok());
    }

    #[test]
    fn string_line_continuation_crlf() {
        assert!(parse_script("var x = \"\\\r\n\";").is_ok());
    }

    #[test]
    fn break_label_restricted_production() {
        assert!(parse_script("while (true) { break\nfoo; }").is_ok());
    }

    #[test]
    fn template_substitution_respects_nested_braces() {
        assert!(parse_script("var x = `a${{ b: 1 }.b}c`;").is_ok());
    }

    // @trace REQ-BAOJS-008 Module goal symbol: every import/export form of
    // ECMA-262 2022 §16.2 parses under `parse_module` and stays a syntax
    // error under `parse_script`.
    #[test]
    fn module_imports_parse() {
        assert!(parse_module("import \"side-effect\";").is_ok());
        assert!(parse_module("import v from \"m\";").is_ok());
        assert!(parse_module("import * as ns from \"m\";").is_ok());
        assert!(parse_module("import { a } from \"m\";").is_ok());
        assert!(parse_module("import { a as b } from \"m\";").is_ok());
        assert!(parse_module("import v, * as ns from \"m\";").is_ok());
        assert!(parse_module("import v, { a } from \"m\";").is_ok());
        assert!(parse_module("import { a, } from \"m\";").is_ok());
        assert!(parse_module("import { \"a b\" as ab } from \"m\";").is_ok());
        assert!(parse_module("import {} from \"m\";").is_ok());
        assert!(parse_script("import v from \"m\";").is_err());
        assert!(parse_script("import \"m\";").is_err());
    }

    #[test]
    fn module_exports_parse() {
        assert!(parse_module("var a; export { a };").is_ok());
        assert!(parse_module("var a; export { a as b };").is_ok());
        assert!(parse_module("var a; export { a as \"x y\" };").is_ok());
        assert!(parse_module("export { a } from \"m\";").is_ok());
        assert!(parse_module("export * from \"m\";").is_ok());
        assert!(parse_module("export * as ns from \"m\";").is_ok());
        assert!(parse_module("export * as \"n s\" from \"m\";").is_ok());
        assert!(parse_module("export var v;").is_ok());
        assert!(parse_module("export let l = 1; export const c = 2;").is_ok());
        assert!(parse_module("export function f() {}").is_ok());
        assert!(parse_module("export class C {}").is_ok());
        assert!(parse_module("export default 42;").is_ok());
        assert!(parse_module("export default function () {}").is_ok());
        assert!(parse_module("export default function f() {}").is_ok());
        assert!(parse_module("export default async function () {}").is_ok());
        assert!(parse_module("export default class {}").is_ok());
        assert!(parse_module("export { };").is_ok());
        assert!(parse_script("export { a };").is_err());
        assert!(parse_script("export * from \"m\";").is_err());
    }

    #[test]
    fn module_early_errors() {
        // §16.2.2.1 duplicate import bound names.
        assert!(parse_module("import { a, a } from \"m\";").is_err());
        assert!(parse_module("import a, { a } from \"m\";").is_err());
        assert!(parse_module("import a, * as a from \"m\";").is_err());
        // §16.2.3.1 NamedExports references are IdentifierReferences.
        assert!(parse_module("export { if };").is_err());
        assert!(parse_module("var a; export { a as if };").is_ok());
        assert!(parse_module("export { \"s\" };").is_err());
        assert!(parse_module("export { a as b, a as b };").is_err());
        // §16.2.1.1 duplicate lexical names / lexical-vs-var clashes.
        assert!(parse_module("let a; let a;").is_err());
        assert!(parse_module("import { a } from \"m\"; let a;").is_err());
        assert!(parse_module("let a; var a;").is_err());
        assert!(parse_module("let a; { var a; }").is_err());
        // §16.2.1.1 duplicate ExportedNames (including two export defaults).
        assert!(parse_module("export default 1; export default 2;").is_err());
        assert!(parse_module("var a; export { a, a };").is_err());
        assert!(parse_module("export const a = 1; export { a };").is_err());
        // §16.2.1.1 ExportedBindings must be declared locally.
        assert!(parse_module("export { undeclared };").is_err());
        assert!(parse_module("var a; export { a };").is_ok());
        // Reserved-word bindings stay reserved in module code.
        assert!(parse_module("import { a as if } from \"m\";").is_err());
        assert!(parse_module("var await;").is_err());
    }

    #[test]
    fn module_import_meta_and_top_level_await() {
        assert!(parse_module("import.meta;").is_ok());
        assert!(parse_script("import.meta;").is_err());
        assert!(parse_module("import.meta.url;").is_ok());
        assert!(parse_module("await 1;").is_ok());
        assert!(parse_module("let x = await p;").is_ok());
        assert!(parse_module("for await (const x of xs) {}").is_ok());
        assert!(parse_module("var await;").is_err());
        // @trace REQ-BAOJS-008 `import(` stays a dynamic import expression in
        // module code and is not confused with a declaration.
        assert!(parse_module("import(\"m\");").is_ok());
        // Module code is strict: `with` is rejected even without a directive.
        assert!(parse_module("with (o) {}").is_err());
        // `await` inside a non-async nested function keeps its old meaning.
        assert!(parse_module("function f() { var await = 1; }").is_ok());
        assert!(parse_module("function f() { await 1; }").is_err());
    }

    #[test]
    fn module_body_mixes_items_and_statements() {
        let module = parse_module("import \"m\";\nlet x = 1;\nexport { x };\nexport default x;\n")
            .expect("mixed module must parse");
        assert!(module.strict);
        assert_eq!(module.body.len(), 4);
    }

    #[test]
    fn module_shapes_carry_specifier_details() {
        let module = parse_module("import { \"a b\" as ab, c } from \"mod\";").expect("must parse");
        let ModuleItem::Import(ImportDeclaration::Clause {
            clause,
            module_request,
            ..
        }) = &module.body[0]
        else {
            panic!("expected an import clause");
        };
        assert_eq!(module_request.value, "mod");
        let named = clause.named_imports.as_ref().expect("named imports");
        assert_eq!(named.specifiers.len(), 2);
        assert_eq!(named.specifiers[0].imported.value(), "a b");
        assert_eq!(named.specifiers[0].local.name, "ab");
        assert_eq!(named.specifiers[1].imported.value(), "c");
        assert_eq!(named.specifiers[1].local.name, "c");
    }
}
