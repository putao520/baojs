//! @trace REQ-PURE-013
//! Hand-written lexer + recursive-descent parser with an owned AST. The
//! accepted grammar surface mirrors what `compiler.rs` consumes; P2+
//! constructs are parsed into explicit shapes that the compiler rejects.

mod ast;
mod lexer;
mod parser;
mod span;

#[allow(unused_imports)]
pub use ast::{
    ArrayLiteral, ArrowBody, AssignExpression, AssignOp, AssignTarget, BinaryExpression, BinaryOp,
    Binding, Block, CallExpression, Case, ClassElement, ClassElementName, ClassExpression,
    ClassField, ClassMethod, ClassMethodKind, ConditionalExpression, Decl, Expr, ExprKind,
    ForLoopInitializer, FormalParameter, FormalParameterList, FunctionBody, FunctionDecl,
    FunctionExpression, Identifier, LexicalDecl, Literal, LiteralKind, NewExpression,
    ObjectLiteral, Pattern, PatternElement, PatternProperty, PropertyAccess, PropertyAccessField,
    PropertyDefinition, PropertyName, Script, Stmt, StmtListItem, TemplateLiteral, UnaryExpression,
    UnaryOp, UpdateExpression, UpdateOp, UpdateTarget, VarDeclaration, Variable,
};
#[allow(unused_imports)]
pub use ast::{
    DefaultExport, ExportDeclaration, ExportFromClause, ExportSpecifier, ImportClause,
    ImportDeclaration, ImportSpecifier, Module, ModuleExportName, ModuleItem, ModuleSpecifier,
    NamedExports, NamedImports,
};
#[allow(unused_imports)]
pub use parser::{ParseError, parse_module, parse_script};
#[allow(unused_imports)]
pub use span::{Position, Span};
