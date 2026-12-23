//! @trace REQ-PURE-013
//! Owned AST. `Expr` carries its span so the compiler can recover source line
//! numbers for the bytecode line table.

use super::span::Span;

#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub strict: bool,
    pub body: Vec<StmtListItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtListItem {
    Statement(Box<Stmt>),
    Declaration(Box<Decl>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decl {
    Function(FunctionDecl),
    Lexical(LexicalDecl),
    /// @trace REQ-BAOJS-005 a class declaration lowers exactly like a class
    /// expression bound to the declared name; the name is carried inside the
    /// `ClassExpression` (always present for a declaration).
    Class(ClassExpression),
    Unsupported(String),
}

/// @trace REQ-BAOJS-008 Module goal symbol (ECMA-262 2022 §16.2).
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub strict: bool,
    pub body: Vec<ModuleItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModuleItem {
    Import(ImportDeclaration),
    Export(ExportDeclaration),
    Statement(StmtListItem),
}

/// @trace REQ-BAOJS-008 ECMA-262 2022 §16.2.2 ImportDeclaration.
#[derive(Clone, Debug, PartialEq)]
pub enum ImportDeclaration {
    /// `import "mod";` creates no ImportEntry record.
    SideEffect { module_request: ModuleSpecifier },
    /// `import <clause> from "mod";`
    Clause {
        clause: ImportClause,
        module_request: ModuleSpecifier,
        span: Span,
    },
}

/// `ImportedDefaultBinding ("," (NameSpaceImport | NamedImports))?`
#[derive(Clone, Debug, PartialEq)]
pub struct ImportClause {
    pub default_binding: Option<Identifier>,
    pub namespace_binding: Option<Identifier>,
    pub named_imports: Option<NamedImports>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NamedImports {
    pub specifiers: Vec<ImportSpecifier>,
    pub trailing_comma: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportSpecifier {
    /// `ModuleExportName` on the left of `as`, or the sole `ImportedBinding`.
    pub imported: ModuleExportName,
    pub local: Identifier,
    pub span: Span,
}

/// @trace REQ-BAOJS-008 ES2022 §16.2.1 `ModuleExportName : IdentifierName |
/// StringLiteral`.
#[derive(Clone, Debug, PartialEq)]
pub enum ModuleExportName {
    Name(Identifier),
    String(String),
}

impl ModuleExportName {
    pub fn value(&self) -> String {
        match self {
            Self::Name(identifier) => identifier.name.clone(),
            Self::String(value) => value.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModuleSpecifier {
    pub value: String,
    pub span: Span,
}

/// @trace REQ-BAOJS-008 ECMA-262 2022 §16.2.3 ExportDeclaration.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportDeclaration {
    /// `export ExportFromClause FromClause ;`
    From {
        export_from: ExportFromClause,
        module_request: ModuleSpecifier,
        span: Span,
    },
    /// `export NamedExports ;`
    Named { named: NamedExports, span: Span },
    /// `export VariableStatement` / `export Declaration`
    Declaration { item: StmtListItem, span: Span },
    /// `export default HoistableDeclaration | ClassDeclaration | AssignmentExpression ;`
    Default { value: DefaultExport, span: Span },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExportFromClause {
    /// `*`
    All,
    /// `* as ModuleExportName`
    Namespace { name: ModuleExportName },
    /// `NamedExports`
    Named(NamedExports),
}

#[derive(Clone, Debug, PartialEq)]
pub struct NamedExports {
    pub specifiers: Vec<ExportSpecifier>,
    pub trailing_comma: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportSpecifier {
    /// The referenced binding (or the remote import name when `from` is
    /// present); `exported` is `None` for the `IdentifierName` form.
    pub local: ModuleExportName,
    pub exported: Option<ModuleExportName>,
    pub span: Span,
}

impl ExportSpecifier {
    pub fn export_name(&self) -> String {
        match &self.exported {
            Some(name) => name.value(),
            None => self.local.value(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DefaultExport {
    Function(FunctionExpression),
    Class(ClassExpression),
    Expression(Expr),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FunctionDecl {
    pub name: Identifier,
    pub params: FormalParameterList,
    pub body: FunctionBody,
    pub is_generator: bool,
    pub is_async: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FunctionBody {
    pub strict: bool,
    pub body: Vec<StmtListItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormalParameterList {
    pub params: Vec<FormalParameter>,
    pub span: Span,
}

impl FormalParameterList {
    pub fn has_arguments(&self) -> bool {
        self.params.iter().any(|p| match &p.binding {
            Binding::Identifier(id) => id.name == "arguments",
            _ => false,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormalParameter {
    pub binding: Binding,
    pub init: Option<Expr>,
    pub is_rest: bool,
    pub span: Span,
}

impl FormalParameter {
    pub fn is_identifier(&self) -> bool {
        matches!(self.binding, Binding::Identifier(_))
    }
    pub fn init(&self) -> Option<&Expr> {
        self.init.as_ref()
    }
    pub fn is_rest_param(&self) -> bool {
        self.is_rest
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Binding {
    Identifier(Identifier),
    Pattern(Pattern),
    /// Member-expression assignment target inside a destructuring pattern.
    Member(PropertyAccess),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    Array(Vec<Option<PatternElement>>),
    Object(Vec<PatternProperty>),
    Identifier(Identifier),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatternElement {
    Single {
        binding: Binding,
        default_init: Option<Expr>,
    },
    Rest(Binding),
    Elision,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatternProperty {
    Property {
        key: PropertyName,
        value: PatternElement,
    },
    Rest(Binding),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LexicalDecl {
    Let(Vec<Variable>),
    Const(Vec<Variable>),
    Using(Vec<Variable>),
    AwaitUsing(Vec<Variable>),
}

impl LexicalDecl {
    pub fn variables(&self) -> &[Variable] {
        match self {
            Self::Let(v) | Self::Const(v) | Self::Using(v) | Self::AwaitUsing(v) => v,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub binding: Binding,
    pub init: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VarDeclaration {
    Var(Vec<Variable>),
}

impl VarDeclaration {
    pub fn variables(&self) -> &[Variable] {
        match self {
            Self::Var(v) => v,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Block(Block),
    Var(VarDeclaration),
    Empty,
    Debugger,
    Expression(Expr),
    If {
        cond: Expr,
        then_branch: Box<Stmt>,
        else_branch: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
    },
    For {
        init: Option<ForLoopInitializer>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
    },
    ForIn {
        left: ForLoopInitializer,
        right: Expr,
        body: Box<Stmt>,
    },
    ForOf {
        left: ForLoopInitializer,
        right: Expr,
        body: Box<Stmt>,
        r#await: bool,
    },
    Switch {
        value: Expr,
        cases: Vec<Case>,
    },
    Continue {
        label: Option<Identifier>,
    },
    Break {
        label: Option<Identifier>,
    },
    Return {
        value: Option<Expr>,
    },
    Labelled {
        label: Identifier,
        body: Box<Stmt>,
    },
    Throw(Expr),
    /// @trace REQ-PURE-015 `try`/`catch`/`finally`. The parser requires at
    /// least one of `catch_block`/`finally_block`. `catch {` without a
    /// binding is represented by `catch_parameter == None`.
    Try {
        try_block: Block,
        catch_parameter: Option<Box<Binding>>,
        catch_block: Option<Block>,
        finally_block: Option<Block>,
    },
    With {
        object: Expr,
        body: Box<Stmt>,
    },
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ForLoopInitializer {
    Expression(Expr),
    /// @trace REQ-BAOJS-014 the for-in/of assignment head is a
    /// DestructuringAssignmentTarget (`for ([a, b] of ...)`); the parser keeps
    /// the AssignmentPattern so the compiler can lower it through
    /// `bind_pattern` instead of an expression shape that can only fail.
    Pattern(Pattern),
    Var(VarDeclaration),
    Lexical(LexicalDecl),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub statements: Vec<StmtListItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub condition: Option<Expr>,
    pub body: Vec<StmtListItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Identifier {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LiteralKind {
    String {
        units: Vec<u16>,
        has_escape: bool,
        legacy: bool,
    },
    Num(f64),
    /// @trace REQ-PURE-015 BigInt literal source text without the trailing `n`:
    /// radix literals keep their `0x`/`0o`/`0b` prefix (the compiler dispatches
    /// radix parsing on it); decimal literals carry bare digits.
    BigInt(String),
    Bool(bool),
    Null,
    Undefined,
    RegExp {
        pattern: String,
        flags: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Literal {
    pub kind: LiteralKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn span(&self) -> Span {
        self.span
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Identifier(Identifier),
    Literal(Literal),
    Array(ArrayLiteral),
    Object(ObjectLiteral),
    Function(FunctionExpression),
    PropertyAccess(PropertyAccess),
    Call(CallExpression),
    Assign(AssignExpression),
    Unary(UnaryExpression),
    Update(UpdateExpression),
    Binary(BinaryExpression),
    Conditional(ConditionalExpression),
    Parenthesized(Box<Expr>),
    This,
    New(NewExpression),
    RegExp(String, String),
    Template(TemplateLiteral),
    TaggedTemplate(Box<Expr>, TemplateLiteral),
    Spread(Box<Expr>),
    Arrow(ArrowFunction),
    Class(ClassExpression),
    Optional(Box<Expr>),
    NewTarget,
    ImportMeta,
    SuperCall(Vec<Expr>),
    /// @trace REQ-BAOJS-005 §12.3.7.3 `super.x` / `super[x]`. The field shape
    /// is the member access's; the base is the active [[HomeObject]] chain,
    /// resolved at run time.
    SuperProperty(PropertyAccessField),
    /// @trace REQ-PURE-015 dynamic import: `import(x)`. The parser checks the
    /// strict grammar (one or two arguments, no spread, no `new` callee) before
    /// handing the shape to the compiler, which still rejects the runtime
    /// face. `import.meta` is rejected outright because this parser only reads
    /// Script text.
    ImportCall(Box<Expr>, Option<Box<Expr>>),
    BinaryInPrivate(String, Box<Expr>),
    Await(Box<Expr>),
    Yield(Option<Box<Expr>>, bool),
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArrayLiteral {
    pub elements: Vec<Option<Expr>>,
    pub trailing_comma_spread: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectLiteral {
    pub properties: Vec<PropertyDefinition>,
    pub trailing_comma_after_spread: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PropertyDefinition {
    IdentifierReference(Identifier),
    Property(PropertyName, Expr),
    /// @trace REQ-PURE-015 object method definition. Carries the full parameter
    /// list and body so the compiler can lower it to a function closure assigned
    /// to the property key. Mirrors `ClassMethod` shape.
    Method {
        name: PropertyName,
        params: FormalParameterList,
        body: FunctionBody,
        is_async: bool,
        is_generator: bool,
    },
    Spread(Box<Expr>),
    CoverInitializedName(Identifier, Expr),
    /// @trace REQ-PURE-015 object getter. Carries body (params are validated
    /// empty at parse time but kept structurally uniform with Method).
    Getter {
        name: PropertyName,
        params: FormalParameterList,
        body: FunctionBody,
    },
    /// @trace REQ-PURE-015 object setter. Carries the single parameter and body.
    Setter {
        name: PropertyName,
        params: FormalParameterList,
        body: FunctionBody,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PropertyName {
    Literal(String),
    Computed(Expr),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FunctionExpression {
    pub name: Option<Identifier>,
    pub params: FormalParameterList,
    pub body: FunctionBody,
    pub is_generator: bool,
    pub is_async: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PropertyAccess {
    pub target: Box<Expr>,
    pub field: PropertyAccessField,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PropertyAccessField {
    Const(String),
    Computed(Box<Expr>),
    OptionalConst(String),
    OptionalComputed(Box<Expr>),
    /// @trace REQ-PURE-015 private name access (`this.#x`) inside a class
    /// body. The compiler does not implement private names, so any such
    /// access stays Unsupported at compile time.
    Private(String),
    OptionalPrivate(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallExpression {
    pub callee: Box<Expr>,
    pub args: Vec<Expr>,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssignExpression {
    pub op: AssignOp,
    pub lhs: AssignTarget,
    pub rhs: Box<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
    PowAssign,
    ShlAssign,
    ShrAssign,
    UShrAssign,
    BitAndAssign,
    BitXorAssign,
    BitOrAssign,
    LogicalAndAssign,
    LogicalOrAssign,
    CoalesceAssign,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AssignTarget {
    Identifier(Identifier),
    Access(PropertyAccess),
    Pattern(Pattern),
}

#[derive(Clone, Debug, PartialEq)]
pub struct UnaryExpression {
    pub op: UnaryOp,
    pub target: Box<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnaryOp {
    Plus,
    Minus,
    Not,
    BitNot,
    TypeOf,
    Void,
    Delete,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UpdateExpression {
    pub op: UpdateOp,
    pub target: UpdateTarget,
    pub prefix: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdateOp {
    Increment,
    Decrement,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateTarget {
    Identifier(Identifier),
    Access(PropertyAccess),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BinaryExpression {
    pub op: BinaryOp,
    pub lhs: Box<Expr>,
    pub rhs: Box<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Less,
    LessEq,
    Greater,
    GreaterEq,
    Equal,
    NotEqual,
    StrictEqual,
    StrictNotEqual,
    In,
    InstanceOf,
    LogicalAnd,
    LogicalOr,
    Coalesce,
    Comma,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConditionalExpression {
    pub condition: Box<Expr>,
    pub if_true: Box<Expr>,
    pub if_false: Box<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewExpression {
    pub callee: Box<Expr>,
    pub args: Option<Vec<Expr>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TemplateLiteral {
    /// @trace REQ-PURE-015 the literal text chunks between backticks and
    /// `${…}` substitutions, in source order. There is always exactly one more
    /// chunk than there are substitutions.
    pub quasis: Vec<String>,
    /// @trace REQ-PURE-015 the parsed `${…}` substitution expressions.
    pub substitutions: Vec<Expr>,
    /// @trace REQ-PURE-015 the literal portion contains a NotEscapeSequence,
    /// so its cooked value is undefined. Untagged templates reject this at
    /// parse time; tagged templates carry it to the (unsupported) runtime.
    pub invalid_escape: bool,
    pub span: Span,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ArrowFunction {
    pub params: Vec<FormalParameter>,
    pub body: ArrowBody,
    pub is_async: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ArrowBody {
    Expression(Box<Expr>),
    Block(Vec<StmtListItem>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClassExpression {
    pub name: Option<Identifier>,
    pub heritage: Option<Box<Expr>>,
    pub elements: Vec<ClassElement>,
    pub span: Span,
}

/// @trace REQ-PURE-015 one `ClassBody` element. Class definitions are still an
/// Unsupported surface at compile time; the parser keeps the full shape so
/// every early error (constructor placement, private-name environments,
/// `super` and field-initializer restrictions) is decided before lowering.
#[derive(Clone, Debug, PartialEq)]
pub enum ClassElement {
    Method(ClassMethod),
    Field(ClassField),
    StaticBlock(Block),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClassMethod {
    pub name: ClassElementName,
    pub kind: ClassMethodKind,
    pub is_static: bool,
    pub params: FormalParameterList,
    pub body: FunctionBody,
    pub is_async: bool,
    pub is_generator: bool,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassMethodKind {
    Method,
    Getter,
    Setter,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClassField {
    pub name: ClassElementName,
    pub is_static: bool,
    pub init: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClassElementName {
    Literal(String),
    Computed(Expr),
    Private(String),
}

/// @trace REQ-PURE-015 object-literal method definitions and template literals
/// now carry their full shape on the AST; these tests pin that shape from the
/// parsing layer (the compiler and parser tests exercise execution/early
/// errors).
#[cfg(test)]
mod tests {
    use crate::parser::{
        Expr, ExprKind, ObjectLiteral, PropertyDefinition, PropertyName, Stmt, StmtListItem,
        TemplateLiteral, parse_script,
    };

    fn sole_expression(source: &str) -> Expr {
        let script = parse_script(source).expect("test input must parse");
        assert_eq!(script.body.len(), 1);
        match script.body.into_iter().next().unwrap() {
            StmtListItem::Statement(statement) => match *statement {
                Stmt::Expression(expression) => expression,
                other => panic!("expected an expression statement, got {other:?}"),
            },
            other => panic!("expected an expression statement, got {other:?}"),
        }
    }

    fn object_of(source: &str) -> ObjectLiteral {
        let expression = sole_expression(source);
        let ExprKind::Parenthesized(inner) = expression.kind else {
            panic!("test input must be a parenthesized object literal");
        };
        let ExprKind::Object(object) = inner.kind else {
            panic!("test input must be a parenthesized object literal");
        };
        object
    }

    #[test]
    fn object_method_carries_params_and_body() {
        let object = object_of("({ m(a, b) { return a + b; } })");
        assert_eq!(object.properties.len(), 1);
        match &object.properties[0] {
            PropertyDefinition::Method {
                name: PropertyName::Literal(name),
                params,
                body,
                is_async,
                is_generator,
            } => {
                assert_eq!(name, "m");
                assert_eq!(params.params.len(), 2);
                assert_eq!(body.body.len(), 1);
                assert!(!is_async);
                assert!(!is_generator);
            }
            other => panic!("expected a method definition, got {other:?}"),
        }
    }

    #[test]
    fn object_computed_method_carries_name_expression() {
        let object = object_of("({ [key]() { return 1; } })");
        match &object.properties[0] {
            PropertyDefinition::Method {
                name: PropertyName::Computed(key),
                params,
                body,
                ..
            } => {
                assert!(matches!(key.kind, ExprKind::Identifier(_)));
                assert!(params.params.is_empty());
                assert_eq!(body.body.len(), 1);
            }
            other => panic!("expected a computed method, got {other:?}"),
        }
    }

    #[test]
    fn object_getter_and_setter_carry_full_shape() {
        let object = object_of("({ get x() { return 1; }, set x(v) {} })");
        assert_eq!(object.properties.len(), 2);
        match &object.properties[0] {
            PropertyDefinition::Getter {
                name: PropertyName::Literal(name),
                params,
                body,
            } => {
                assert_eq!(name, "x");
                assert!(params.params.is_empty());
                assert_eq!(body.body.len(), 1);
            }
            other => panic!("expected a getter, got {other:?}"),
        }
        match &object.properties[1] {
            PropertyDefinition::Setter {
                name: PropertyName::Literal(name),
                params,
                body,
            } => {
                assert_eq!(name, "x");
                assert_eq!(params.params.len(), 1);
                assert!(body.body.is_empty());
            }
            other => panic!("expected a setter, got {other:?}"),
        }
    }

    #[test]
    fn template_literal_carries_quasis_and_substitutions() {
        let expression = sole_expression("`a${1} b${2}c`;");
        let ExprKind::Template(TemplateLiteral {
            quasis,
            substitutions,
            invalid_escape,
            ..
        }) = expression.kind
        else {
            panic!("expected a template literal");
        };
        assert_eq!(quasis, vec!["a", " b", "c"]);
        assert_eq!(substitutions.len(), 2);
        assert!(!invalid_escape);
    }

    #[test]
    fn template_literal_with_single_substitution() {
        let expression = sole_expression("`${\"x\"}`;");
        let ExprKind::Template(TemplateLiteral {
            quasis,
            substitutions,
            ..
        }) = expression.kind
        else {
            panic!("expected a template literal");
        };
        assert_eq!(quasis, vec!["", ""]);
        assert_eq!(substitutions.len(), 1);
    }

    #[test]
    fn tagged_template_carries_substitution_expressions() {
        let expression = sole_expression("tag`a${b}c`;");
        let ExprKind::TaggedTemplate(
            tag,
            TemplateLiteral {
                quasis,
                substitutions,
                ..
            },
        ) = expression.kind
        else {
            panic!("expected a tagged template");
        };
        assert!(matches!(tag.kind, ExprKind::Identifier(_)));
        assert_eq!(quasis, vec!["a", "c"]);
        assert_eq!(substitutions.len(), 1);
        assert!(matches!(substitutions[0].kind, ExprKind::Identifier(_)));
    }
}
