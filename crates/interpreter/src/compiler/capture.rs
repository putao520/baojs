use super::*;

pub(super) fn contains_eval_or_arguments(items: &[StmtListItem]) -> bool {
    items.iter().any(contains_eval_or_arguments_item)
}

pub(super) fn contains_eval_or_arguments_item(item: &StmtListItem) -> bool {
    match item {
        StmtListItem::Statement(statement) => contains_eval_or_arguments_statement(statement),
        StmtListItem::Declaration(declaration) => match &**declaration {
            Decl::Function(function) => contains_eval_or_arguments(&function.body.body),
            Decl::Lexical(lexical) => lexical.variables().iter().any(|variable| {
                variable
                    .init
                    .as_ref()
                    .map(contains_eval_or_arguments_expr)
                    .unwrap_or(false)
            }),
            Decl::Unsupported(_) => false,
            // @trace REQ-BAOJS-005 a class declaration's heritage and element
            // bodies are real code the capture analysis must see.
            Decl::Class(class) => {
                class
                    .heritage
                    .as_ref()
                    .map(|heritage| contains_eval_or_arguments_expr(heritage))
                    .unwrap_or(false)
                    || class.elements.iter().any(|element| match element {
                        crate::parser::ClassElement::Method(method) => {
                            method.params.params.iter().any(|parameter| {
                                parameter
                                    .init
                                    .as_ref()
                                    .map(contains_eval_or_arguments_expr)
                                    .unwrap_or(false)
                            }) || contains_eval_or_arguments(&method.body.body)
                        }
                        crate::parser::ClassElement::Field(field) => field
                            .init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false),
                        crate::parser::ClassElement::StaticBlock(block) => {
                            contains_eval_or_arguments(&block.statements)
                        }
                    })
            }
        },
    }
}

pub(super) fn contains_eval_or_arguments_statement(statement: &Stmt) -> bool {
    match statement {
        Stmt::Block(block) => contains_eval_or_arguments(&block.statements),
        Stmt::Var(VarDeclaration::Var(variables)) => variables.iter().any(|variable| {
            variable
                .init
                .as_ref()
                .map(contains_eval_or_arguments_expr)
                .unwrap_or(false)
        }),
        Stmt::Expression(expression) => contains_eval_or_arguments_expr(expression),
        Stmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            contains_eval_or_arguments_expr(cond)
                || contains_eval_or_arguments_statement(then_branch)
                || else_branch
                    .as_ref()
                    .map(|branch| contains_eval_or_arguments_statement(branch))
                    .unwrap_or(false)
        }
        Stmt::While { cond, body } => {
            contains_eval_or_arguments_expr(cond) || contains_eval_or_arguments_statement(body)
        }
        Stmt::DoWhile { body, cond } => {
            contains_eval_or_arguments_statement(body) || contains_eval_or_arguments_expr(cond)
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
        } => {
            let init_names = match init {
                Some(ForLoopInitializer::Expression(expression)) => {
                    contains_eval_or_arguments_expr(expression)
                }
                Some(ForLoopInitializer::Pattern(pattern)) => {
                    contains_eval_or_arguments_pattern(pattern)
                }
                Some(ForLoopInitializer::Var(VarDeclaration::Var(variables))) => {
                    variables.iter().any(|variable| {
                        variable
                            .init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false)
                    })
                }
                Some(ForLoopInitializer::Lexical(lexical)) => {
                    lexical.variables().iter().any(|variable| {
                        variable
                            .init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false)
                    })
                }
                None => false,
            };
            init_names
                || cond
                    .as_ref()
                    .map(contains_eval_or_arguments_expr)
                    .unwrap_or(false)
                || step
                    .as_ref()
                    .map(contains_eval_or_arguments_expr)
                    .unwrap_or(false)
                || contains_eval_or_arguments_statement(body)
        }
        Stmt::Switch { value, cases } => {
            contains_eval_or_arguments_expr(value)
                || cases.iter().any(|case| {
                    case.condition
                        .as_ref()
                        .map(contains_eval_or_arguments_expr)
                        .unwrap_or(false)
                        || contains_eval_or_arguments(&case.body)
                })
        }
        Stmt::Return { value } => value
            .as_ref()
            .map(contains_eval_or_arguments_expr)
            .unwrap_or(false),
        Stmt::Throw(expression) => contains_eval_or_arguments_expr(expression),
        Stmt::Labelled { body, .. } => contains_eval_or_arguments_statement(body),
        Stmt::With { object, body } => {
            contains_eval_or_arguments_expr(object) || contains_eval_or_arguments_statement(body)
        }
        Stmt::Try {
            try_block,
            catch_parameter,
            catch_block,
            finally_block,
        } => {
            contains_eval_or_arguments(&try_block.statements)
                || catch_parameter
                    .as_ref()
                    .map(|binding| contains_eval_or_arguments_binding(binding))
                    .unwrap_or(false)
                || catch_block
                    .as_ref()
                    .map(|block| contains_eval_or_arguments(&block.statements))
                    .unwrap_or(false)
                || finally_block
                    .as_ref()
                    .map(|block| contains_eval_or_arguments(&block.statements))
                    .unwrap_or(false)
        }
        Stmt::ForIn { left, right, body }
        | Stmt::ForOf {
            left, right, body, ..
        } => {
            let left = match left {
                ForLoopInitializer::Expression(expression) => {
                    contains_eval_or_arguments_expr(expression)
                }
                ForLoopInitializer::Pattern(pattern) => contains_eval_or_arguments_pattern(pattern),
                ForLoopInitializer::Var(VarDeclaration::Var(variables)) => {
                    variables.iter().any(|variable| {
                        variable
                            .init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false)
                    })
                }
                ForLoopInitializer::Lexical(lexical) => {
                    lexical.variables().iter().any(|variable| {
                        variable
                            .init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false)
                    })
                }
            };
            left || contains_eval_or_arguments_expr(right)
                || contains_eval_or_arguments_statement(body)
        }
        _ => false,
    }
}

pub(super) fn contains_eval_or_arguments_expr(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Identifier(identifier) => {
            identifier.name == "eval" || identifier.name == "arguments"
        }
        ExprKind::Literal(_) => false,
        ExprKind::Array(array) => array.elements.iter().any(|element| {
            element
                .as_ref()
                .map(contains_eval_or_arguments_expr)
                .unwrap_or(false)
        }),
        ExprKind::Object(object) => object.properties.iter().any(|property| match property {
            PropertyDefinition::IdentifierReference(identifier) => {
                identifier.name == "eval" || identifier.name == "arguments"
            }
            PropertyDefinition::Property(_, value) => contains_eval_or_arguments_expr(value),
            PropertyDefinition::Method {
                name, params, body, ..
            }
            | PropertyDefinition::Getter { name, params, body }
            | PropertyDefinition::Setter { name, params, body } => {
                let key_uses = match name {
                    PropertyName::Computed(key) => contains_eval_or_arguments_expr(key),
                    PropertyName::Literal(_) => false,
                };
                key_uses
                    || params.params.iter().any(|parameter| {
                        parameter
                            .init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false)
                    })
                    || contains_eval_or_arguments(&body.body)
            }
            PropertyDefinition::Spread(expression) => contains_eval_or_arguments_expr(expression),
            PropertyDefinition::CoverInitializedName(_, value) => {
                contains_eval_or_arguments_expr(value)
            }
        }),
        ExprKind::Function(function) => contains_eval_or_arguments(&function.body.body),
        ExprKind::PropertyAccess(access) => {
            contains_eval_or_arguments_expr(&access.target)
                || match &access.field {
                    PropertyAccessField::Computed(expression)
                    | PropertyAccessField::OptionalComputed(expression) => {
                        contains_eval_or_arguments_expr(expression)
                    }
                    _ => false,
                }
        }
        ExprKind::Call(call) => {
            contains_eval_or_arguments_expr(&call.callee)
                || call.args.iter().any(contains_eval_or_arguments_expr)
        }
        ExprKind::Assign(assign) => {
            contains_eval_or_arguments_expr(&assign.rhs)
                || match &assign.lhs {
                    AssignTarget::Identifier(identifier) => {
                        identifier.name == "eval" || identifier.name == "arguments"
                    }
                    AssignTarget::Access(access) => {
                        contains_eval_or_arguments_expr(&access.target)
                            || match &access.field {
                                PropertyAccessField::Computed(expression)
                                | PropertyAccessField::OptionalComputed(expression) => {
                                    contains_eval_or_arguments_expr(expression)
                                }
                                _ => false,
                            }
                    }
                    AssignTarget::Pattern(pattern) => contains_eval_or_arguments_pattern(pattern),
                }
        }
        ExprKind::Unary(unary) => contains_eval_or_arguments_expr(&unary.target),
        ExprKind::Update(update) => match &update.target {
            UpdateTarget::Identifier(identifier) => {
                identifier.name == "eval" || identifier.name == "arguments"
            }
            UpdateTarget::Access(access) => {
                contains_eval_or_arguments_expr(&access.target)
                    || match &access.field {
                        PropertyAccessField::Computed(expression)
                        | PropertyAccessField::OptionalComputed(expression) => {
                            contains_eval_or_arguments_expr(expression)
                        }
                        _ => false,
                    }
            }
        },
        ExprKind::Binary(binary) => {
            contains_eval_or_arguments_expr(&binary.lhs)
                || contains_eval_or_arguments_expr(&binary.rhs)
        }
        ExprKind::Conditional(conditional) => {
            contains_eval_or_arguments_expr(&conditional.condition)
                || contains_eval_or_arguments_expr(&conditional.if_true)
                || contains_eval_or_arguments_expr(&conditional.if_false)
        }
        ExprKind::Parenthesized(expression) => contains_eval_or_arguments_expr(expression),
        ExprKind::New(new) => {
            contains_eval_or_arguments_expr(&new.callee)
                || new
                    .args
                    .as_ref()
                    .map(|args| args.iter().any(contains_eval_or_arguments_expr))
                    .unwrap_or(false)
        }
        ExprKind::RegExp(_, _) => false,
        ExprKind::Template(template) => template
            .substitutions
            .iter()
            .any(contains_eval_or_arguments_expr),
        ExprKind::TaggedTemplate(tag, template) => {
            contains_eval_or_arguments_expr(tag)
                || template
                    .substitutions
                    .iter()
                    .any(contains_eval_or_arguments_expr)
        }
        ExprKind::Spread(expression) => contains_eval_or_arguments_expr(expression),
        // @trace REQ-BAOJS-038 an arrow's parameter-default expressions are
        // evaluated in the arrow's own lexical environment; an `arguments`
        // reference there resolves to the enclosing function's binding, so the
        // enclosing function must still materialise its arguments object.
        ExprKind::Arrow(arrow) => {
            arrow.params.iter().any(|parameter| {
                contains_eval_or_arguments_binding(&parameter.binding)
                    || parameter
                        .init
                        .as_ref()
                        .map(contains_eval_or_arguments_expr)
                        .unwrap_or(false)
            }) || match &arrow.body {
                ArrowBody::Expression(expression) => contains_eval_or_arguments_expr(expression),
                ArrowBody::Block(block) => contains_eval_or_arguments(block),
            }
        }
        ExprKind::Class(class) => {
            class
                .heritage
                .as_ref()
                .map(|heritage| contains_eval_or_arguments_expr(heritage))
                .unwrap_or(false)
                || class.elements.iter().any(|element| match element {
                    crate::parser::ClassElement::Method(method) => {
                        contains_eval_or_arguments(&method.body.body)
                            || method.params.params.iter().any(|parameter| {
                                parameter
                                    .init
                                    .as_ref()
                                    .map(contains_eval_or_arguments_expr)
                                    .unwrap_or(false)
                            })
                    }
                    crate::parser::ClassElement::Field(field) => field
                        .init
                        .as_ref()
                        .map(contains_eval_or_arguments_expr)
                        .unwrap_or(false),
                    crate::parser::ClassElement::StaticBlock(block) => {
                        contains_eval_or_arguments(&block.statements)
                    }
                })
        }
        // @trace REQ-BAOJS-005 `super.x`'s computed key is real code.
        ExprKind::SuperProperty(field) => match field {
            PropertyAccessField::Computed(key) | PropertyAccessField::OptionalComputed(key) => {
                contains_eval_or_arguments_expr(key)
            }
            _ => false,
        },
        ExprKind::Optional(expression) => contains_eval_or_arguments_expr(expression),
        ExprKind::NewTarget => false,
        ExprKind::ImportMeta => false,
        ExprKind::SuperCall(arguments) => arguments.iter().any(contains_eval_or_arguments_expr),
        ExprKind::ImportCall(first, second) => {
            contains_eval_or_arguments_expr(first)
                || second
                    .as_ref()
                    .map(|second| contains_eval_or_arguments_expr(second))
                    .unwrap_or(false)
        }
        ExprKind::BinaryInPrivate(_, right) => contains_eval_or_arguments_expr(right),
        ExprKind::Await(expression) => contains_eval_or_arguments_expr(expression),
        ExprKind::Yield(Some(expression), _) => contains_eval_or_arguments_expr(expression),
        ExprKind::Yield(None, _) => false,
        ExprKind::This => false,
        ExprKind::Unsupported(_) => false,
    }
}

pub(super) fn contains_eval_or_arguments_pattern(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Array(elements) => elements.iter().flatten().any(|element| match element {
            PatternElement::Single {
                binding,
                default_init,
            } => {
                contains_eval_or_arguments_binding(binding)
                    || default_init
                        .as_ref()
                        .map(contains_eval_or_arguments_expr)
                        .unwrap_or(false)
            }
            PatternElement::Rest(binding) => contains_eval_or_arguments_binding(binding),
            PatternElement::Elision => false,
        }),
        Pattern::Object(properties) => properties.iter().any(|property| match property {
            PatternProperty::Property { value, .. } => match value {
                PatternElement::Single {
                    binding,
                    default_init,
                } => {
                    contains_eval_or_arguments_binding(binding)
                        || default_init
                            .as_ref()
                            .map(contains_eval_or_arguments_expr)
                            .unwrap_or(false)
                }
                PatternElement::Rest(binding) => contains_eval_or_arguments_binding(binding),
                PatternElement::Elision => false,
            },
            PatternProperty::Rest(binding) => contains_eval_or_arguments_binding(binding),
        }),
        Pattern::Identifier(identifier) => {
            identifier.name == "eval" || identifier.name == "arguments"
        }
    }
}

pub(super) fn contains_eval_or_arguments_binding(binding: &Binding) -> bool {
    match binding {
        Binding::Identifier(identifier) => {
            identifier.name == "eval" || identifier.name == "arguments"
        }
        Binding::Pattern(pattern) => contains_eval_or_arguments_pattern(pattern),
        Binding::Member(_) => false,
    }
}

// ---------------------------------------------------------------------------
// @trace REQ-PURE-015 closure capture analysis.
//
// The analysis is deliberately a conservative over-approximation of the
// specification's free-variable computation: every identifier appearing inside
// a nested function (at any depth) is recorded, then intersected with the
// current function's own binding names. A nested function that redeclares a
// same-named binding still marks the outer one as captured, which only
// materialises an unused cell — never an observable semantic change.
// ---------------------------------------------------------------------------

/// Records identifier names referenced inside nested functions of the current
/// function body.
pub(super) fn collect_nested_capture_names(items: &[StmtListItem], names: &mut HashSet<String>) {
    for item in items {
        match item {
            StmtListItem::Statement(statement) => walk_capture_statement(statement, names),
            StmtListItem::Declaration(declaration) => match &**declaration {
                Decl::Function(function) => {
                    collect_function_identifiers(&function.body.body, names);
                }
                Decl::Lexical(lexical) => {
                    for variable in lexical.variables() {
                        if let Some(init) = &variable.init {
                            walk_capture_expr(init, names);
                        }
                    }
                }
                Decl::Unsupported(_) => {}
                Decl::Class(class) => {
                    if let Some(heritage) = &class.heritage {
                        walk_capture_expr(heritage, names);
                    }
                    for element in &class.elements {
                        match element {
                            crate::parser::ClassElement::Method(method) => {
                                for parameter in &method.params.params {
                                    collect_parameter_identifiers(parameter, names);
                                }
                                collect_function_identifiers(&method.body.body, names);
                            }
                            crate::parser::ClassElement::Field(field) => {
                                if let Some(init) = &field.init {
                                    walk_capture_expr(init, names);
                                }
                            }
                            crate::parser::ClassElement::StaticBlock(block) => {
                                collect_function_identifiers(&block.statements, names);
                            }
                        }
                    }
                }
            },
        }
    }
}

pub(super) fn walk_capture_items(items: &[StmtListItem], names: &mut HashSet<String>) {
    collect_nested_capture_names(items, names);
}

pub(super) fn walk_capture_statement(statement: &Stmt, names: &mut HashSet<String>) {
    match statement {
        Stmt::Block(block) => walk_capture_items(&block.statements, names),
        Stmt::Var(VarDeclaration::Var(variables)) => {
            for variable in variables {
                if let Some(init) = &variable.init {
                    walk_capture_expr(init, names);
                }
            }
        }
        Stmt::Empty | Stmt::Debugger | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Expression(expression) => walk_capture_expr(expression, names),
        Stmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            walk_capture_expr(cond, names);
            walk_capture_statement(then_branch, names);
            if let Some(else_branch) = else_branch {
                walk_capture_statement(else_branch, names);
            }
        }
        Stmt::While { cond, body } => {
            walk_capture_expr(cond, names);
            walk_capture_statement(body, names);
        }
        Stmt::DoWhile { body, cond } => {
            walk_capture_statement(body, names);
            walk_capture_expr(cond, names);
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
        } => {
            walk_capture_initializer(init.as_ref(), names);
            if let Some(cond) = cond {
                walk_capture_expr(cond, names);
            }
            if let Some(step) = step {
                walk_capture_expr(step, names);
            }
            walk_capture_statement(body, names);
        }
        Stmt::ForIn { left, right, body }
        | Stmt::ForOf {
            left, right, body, ..
        } => {
            walk_capture_initializer(Some(left), names);
            walk_capture_expr(right, names);
            walk_capture_statement(body, names);
        }
        Stmt::Switch { value, cases } => {
            walk_capture_expr(value, names);
            for case in cases {
                if let Some(condition) = &case.condition {
                    walk_capture_expr(condition, names);
                }
                walk_capture_items(&case.body, names);
            }
        }
        Stmt::Return { value } => {
            if let Some(value) = value {
                walk_capture_expr(value, names);
            }
        }
        Stmt::Labelled { body, .. } => walk_capture_statement(body, names),
        Stmt::Throw(expression) => walk_capture_expr(expression, names),
        Stmt::Try {
            try_block,
            catch_parameter: _,
            catch_block,
            finally_block,
        } => {
            walk_capture_items(&try_block.statements, names);
            if let Some(catch_block) = catch_block {
                walk_capture_items(&catch_block.statements, names);
            }
            if let Some(finally_block) = finally_block {
                walk_capture_items(&finally_block.statements, names);
            }
        }
        Stmt::With { object, body } => {
            walk_capture_expr(object, names);
            walk_capture_statement(body, names);
        }
        Stmt::Unsupported(_) => {}
    }
}

pub(super) fn walk_capture_initializer(
    init: Option<&ForLoopInitializer>,
    names: &mut HashSet<String>,
) {
    let Some(init) = init else { return };
    match init {
        ForLoopInitializer::Expression(expression) => walk_capture_expr(expression, names),
        // @trace REQ-BAOJS-014 pattern-head identifiers are assignment-target
        // references to enclosing bindings, so a nested function's for-in/of
        // head captures them like an expression head does.
        ForLoopInitializer::Pattern(pattern) => collect_pattern_references(pattern, names),
        ForLoopInitializer::Var(VarDeclaration::Var(variables)) => {
            for variable in variables {
                if let Some(init) = &variable.init {
                    walk_capture_expr(init, names);
                }
            }
        }
        ForLoopInitializer::Lexical(lexical) => {
            for variable in lexical.variables() {
                if let Some(init) = &variable.init {
                    walk_capture_expr(init, names);
                }
            }
        }
    }
}

pub(super) fn walk_capture_expr(expression: &Expr, names: &mut HashSet<String>) {
    match &expression.kind {
        ExprKind::Identifier(_) | ExprKind::Literal(_) => {}
        ExprKind::Array(array) => {
            for element in array.elements.iter().flatten() {
                walk_capture_expr(element, names);
            }
        }
        ExprKind::Object(object) => {
            for property in &object.properties {
                match property {
                    PropertyDefinition::IdentifierReference(_) => {}
                    PropertyDefinition::Property(name, value) => {
                        if let PropertyName::Computed(key) = name {
                            walk_capture_expr(key, names);
                        }
                        walk_capture_expr(value, names);
                    }
                    PropertyDefinition::Method {
                        name, params, body, ..
                    }
                    | PropertyDefinition::Getter { name, params, body }
                    | PropertyDefinition::Setter { name, params, body } => {
                        if let PropertyName::Computed(key) = name {
                            walk_capture_expr(key, names);
                        }
                        for parameter in &params.params {
                            collect_parameter_identifiers(parameter, names);
                        }
                        collect_function_identifiers(&body.body, names);
                    }
                    PropertyDefinition::Spread(expression) => walk_capture_expr(expression, names),
                    PropertyDefinition::CoverInitializedName(_, value) => {
                        walk_capture_expr(value, names);
                    }
                }
            }
        }
        ExprKind::Function(function) => {
            collect_function_identifiers(&function.body.body, names);
            for parameter in &function.params.params {
                collect_parameter_identifiers(parameter, names);
            }
        }
        ExprKind::PropertyAccess(access) => {
            walk_capture_expr(&access.target, names);
            if let PropertyAccessField::Computed(field)
            | PropertyAccessField::OptionalComputed(field) = &access.field
            {
                walk_capture_expr(field, names);
            }
        }
        ExprKind::Call(call) => {
            walk_capture_expr(&call.callee, names);
            for argument in &call.args {
                walk_capture_expr(argument, names);
            }
        }
        ExprKind::Assign(assign) => {
            walk_capture_expr(&assign.rhs, names);
            match &assign.lhs {
                AssignTarget::Identifier(_) => {}
                AssignTarget::Access(access) => {
                    walk_capture_expr(&access.target, names);
                    if let PropertyAccessField::Computed(field)
                    | PropertyAccessField::OptionalComputed(field) = &access.field
                    {
                        walk_capture_expr(field, names);
                    }
                }
                AssignTarget::Pattern(pattern) => collect_pattern_references(pattern, names),
            }
        }
        ExprKind::Unary(unary) => walk_capture_expr(&unary.target, names),
        ExprKind::Update(update) => match &update.target {
            UpdateTarget::Identifier(_) => {}
            UpdateTarget::Access(access) => {
                walk_capture_expr(&access.target, names);
                if let PropertyAccessField::Computed(field)
                | PropertyAccessField::OptionalComputed(field) = &access.field
                {
                    walk_capture_expr(field, names);
                }
            }
        },
        ExprKind::Binary(binary) => {
            walk_capture_expr(&binary.lhs, names);
            walk_capture_expr(&binary.rhs, names);
        }
        ExprKind::Conditional(conditional) => {
            walk_capture_expr(&conditional.condition, names);
            walk_capture_expr(&conditional.if_true, names);
            walk_capture_expr(&conditional.if_false, names);
        }
        ExprKind::Parenthesized(expression) => walk_capture_expr(expression, names),
        ExprKind::This => {}
        ExprKind::New(new) => {
            walk_capture_expr(&new.callee, names);
            if let Some(args) = &new.args {
                for argument in args {
                    walk_capture_expr(argument, names);
                }
            }
        }
        ExprKind::RegExp(_, _) => {}
        ExprKind::Template(template) => {
            for substitution in &template.substitutions {
                walk_capture_expr(substitution, names);
            }
        }
        ExprKind::TaggedTemplate(tag, template) => {
            walk_capture_expr(tag, names);
            for substitution in &template.substitutions {
                walk_capture_expr(substitution, names);
            }
        }
        ExprKind::Spread(expression) => walk_capture_expr(expression, names),
        // @trace REQ-BAOJS-038 arrow functions are closures: a parameter
        // default initializer and a parameter binding pattern's default /
        // computed-key expressions are references to enclosing bindings (the
        // arrow's own parameter names are not), and the body resolves its free
        // identifiers (including the enclosing `arguments`) against enclosing
        // scopes. Walking the arrow via `collect_function_identifiers` treats
        // every identifier as a nested-closure reference, which is the
        // conservative over-approximation the capture analysis uses at every
        // nesting level.
        ExprKind::Arrow(arrow) => {
            for parameter in &arrow.params {
                collect_parameter_identifiers(parameter, names);
            }
            match &arrow.body {
                ArrowBody::Expression(expression) => collect_identifiers_expr(expression, names),
                ArrowBody::Block(items) => collect_function_identifiers(items, names),
            }
        }
        ExprKind::Class(class) => {
            if let Some(heritage) = &class.heritage {
                walk_capture_expr(heritage, names);
            }
            for element in &class.elements {
                match element {
                    crate::parser::ClassElement::Method(method) => {
                        for parameter in &method.params.params {
                            collect_parameter_identifiers(parameter, names);
                        }
                        collect_function_identifiers(&method.body.body, names);
                    }
                    crate::parser::ClassElement::Field(field) => {
                        if let Some(init) = &field.init {
                            walk_capture_expr(init, names);
                        }
                    }
                    crate::parser::ClassElement::StaticBlock(block) => {
                        collect_function_identifiers(&block.statements, names);
                    }
                }
            }
        }
        ExprKind::SuperProperty(field) => {
            if let PropertyAccessField::Computed(key) | PropertyAccessField::OptionalComputed(key) =
                field
            {
                walk_capture_expr(key, names);
            }
        }
        ExprKind::Optional(expression) => walk_capture_expr(expression, names),
        ExprKind::NewTarget | ExprKind::ImportMeta => {}
        ExprKind::SuperCall(arguments) => {
            for argument in arguments {
                walk_capture_expr(argument, names);
            }
        }
        ExprKind::ImportCall(first, second) => {
            walk_capture_expr(first, names);
            if let Some(second) = second {
                walk_capture_expr(second, names);
            }
        }
        ExprKind::BinaryInPrivate(_, right) => walk_capture_expr(right, names),
        ExprKind::Await(expression) => walk_capture_expr(expression, names),
        ExprKind::Yield(Some(expression), _) => walk_capture_expr(expression, names),
        ExprKind::Yield(None, _) => {}
        ExprKind::Unsupported(_) => {}
    }
}

/// Collects every identifier referenced anywhere inside a nested function
/// subtree (including deeper nested functions).
pub(super) fn collect_function_identifiers(items: &[StmtListItem], names: &mut HashSet<String>) {
    for item in items {
        match item {
            StmtListItem::Statement(statement) => collect_identifiers_statement(statement, names),
            StmtListItem::Declaration(declaration) => match &**declaration {
                Decl::Function(function) => {
                    collect_function_identifiers(&function.body.body, names);
                    for parameter in &function.params.params {
                        collect_parameter_identifiers(parameter, names);
                    }
                }
                Decl::Lexical(lexical) => {
                    for variable in lexical.variables() {
                        if let Some(init) = &variable.init {
                            collect_identifiers_expr(init, names);
                        }
                    }
                }
                Decl::Unsupported(_) => {}
                Decl::Class(class) => {
                    if let Some(heritage) = &class.heritage {
                        collect_identifiers_expr(heritage, names);
                    }
                    for element in &class.elements {
                        match element {
                            crate::parser::ClassElement::Method(method) => {
                                for parameter in &method.params.params {
                                    collect_parameter_identifiers(parameter, names);
                                }
                                collect_function_identifiers(&method.body.body, names);
                            }
                            crate::parser::ClassElement::Field(field) => {
                                if let Some(init) = &field.init {
                                    collect_identifiers_expr(init, names);
                                }
                            }
                            crate::parser::ClassElement::StaticBlock(block) => {
                                collect_function_identifiers(&block.statements, names);
                            }
                        }
                    }
                }
            },
        }
    }
}

pub(super) fn collect_identifiers_statement(statement: &Stmt, names: &mut HashSet<String>) {
    match statement {
        Stmt::Block(block) => collect_function_identifiers(&block.statements, names),
        Stmt::Var(VarDeclaration::Var(variables)) => {
            for variable in variables {
                if let Some(init) = &variable.init {
                    collect_identifiers_expr(init, names);
                }
            }
        }
        Stmt::Empty | Stmt::Debugger | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Expression(expression) => collect_identifiers_expr(expression, names),
        Stmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_identifiers_expr(cond, names);
            collect_identifiers_statement(then_branch, names);
            if let Some(else_branch) = else_branch {
                collect_identifiers_statement(else_branch, names);
            }
        }
        Stmt::While { cond, body } => {
            collect_identifiers_expr(cond, names);
            collect_identifiers_statement(body, names);
        }
        Stmt::DoWhile { body, cond } => {
            collect_identifiers_statement(body, names);
            collect_identifiers_expr(cond, names);
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
        } => {
            collect_identifiers_initializer(init.as_ref(), names);
            if let Some(cond) = cond {
                collect_identifiers_expr(cond, names);
            }
            if let Some(step) = step {
                collect_identifiers_expr(step, names);
            }
            collect_identifiers_statement(body, names);
        }
        Stmt::ForIn { left, right, body }
        | Stmt::ForOf {
            left, right, body, ..
        } => {
            collect_identifiers_initializer(Some(left), names);
            collect_identifiers_expr(right, names);
            collect_identifiers_statement(body, names);
        }
        Stmt::Switch { value, cases } => {
            collect_identifiers_expr(value, names);
            for case in cases {
                if let Some(condition) = &case.condition {
                    collect_identifiers_expr(condition, names);
                }
                collect_function_identifiers(&case.body, names);
            }
        }
        Stmt::Return { value } => {
            if let Some(value) = value {
                collect_identifiers_expr(value, names);
            }
        }
        Stmt::Labelled { body, .. } => collect_identifiers_statement(body, names),
        Stmt::Throw(expression) => collect_identifiers_expr(expression, names),
        Stmt::Try {
            try_block,
            catch_parameter: _,
            catch_block,
            finally_block,
        } => {
            collect_function_identifiers(&try_block.statements, names);
            if let Some(catch_block) = catch_block {
                collect_function_identifiers(&catch_block.statements, names);
            }
            if let Some(finally_block) = finally_block {
                collect_function_identifiers(&finally_block.statements, names);
            }
        }
        Stmt::With { object, body } => {
            collect_identifiers_expr(object, names);
            collect_identifiers_statement(body, names);
        }
        Stmt::Unsupported(_) => {}
    }
}

pub(super) fn collect_identifiers_initializer(
    init: Option<&ForLoopInitializer>,
    names: &mut HashSet<String>,
) {
    let Some(init) = init else { return };
    match init {
        ForLoopInitializer::Expression(expression) => collect_identifiers_expr(expression, names),
        // @trace REQ-BAOJS-014 a for-in/of pattern head is an assignment target:
        // its identifiers are references to existing bindings, so they take
        // part in capture analysis like identifiers inside an expression.
        ForLoopInitializer::Pattern(pattern) => collect_pattern_references(pattern, names),
        ForLoopInitializer::Var(VarDeclaration::Var(variables)) => {
            for variable in variables {
                if let Some(init) = &variable.init {
                    collect_identifiers_expr(init, names);
                }
            }
        }
        ForLoopInitializer::Lexical(lexical) => {
            for variable in lexical.variables() {
                if let Some(init) = &variable.init {
                    collect_identifiers_expr(init, names);
                }
            }
        }
    }
}

pub(super) fn collect_identifiers_expr(expression: &Expr, names: &mut HashSet<String>) {
    match &expression.kind {
        ExprKind::Identifier(identifier) => {
            names.insert(identifier.name.clone());
        }
        ExprKind::Literal(_) => {}
        ExprKind::Array(array) => {
            for element in array.elements.iter().flatten() {
                collect_identifiers_expr(element, names);
            }
        }
        ExprKind::Object(object) => {
            for property in &object.properties {
                match property {
                    PropertyDefinition::IdentifierReference(identifier) => {
                        names.insert(identifier.name.clone());
                    }
                    PropertyDefinition::Property(name, value) => {
                        if let PropertyName::Computed(key) = name {
                            collect_identifiers_expr(key, names);
                        }
                        collect_identifiers_expr(value, names);
                    }
                    PropertyDefinition::Spread(expression) => {
                        collect_identifiers_expr(expression, names)
                    }
                    PropertyDefinition::CoverInitializedName(identifier, value) => {
                        names.insert(identifier.name.clone());
                        collect_identifiers_expr(value, names);
                    }
                    PropertyDefinition::Method {
                        name, params, body, ..
                    }
                    | PropertyDefinition::Getter { name, params, body }
                    | PropertyDefinition::Setter { name, params, body } => {
                        if let PropertyName::Computed(key) = name {
                            collect_identifiers_expr(key, names);
                        }
                        for parameter in &params.params {
                            collect_parameter_identifiers(parameter, names);
                        }
                        collect_function_identifiers(&body.body, names);
                    }
                }
            }
        }
        ExprKind::Function(function) => {
            collect_function_identifiers(&function.body.body, names);
            for parameter in &function.params.params {
                collect_parameter_identifiers(parameter, names);
            }
        }
        ExprKind::PropertyAccess(access) => {
            collect_identifiers_expr(&access.target, names);
            if let PropertyAccessField::Computed(field)
            | PropertyAccessField::OptionalComputed(field) = &access.field
            {
                collect_identifiers_expr(field, names);
            }
        }
        ExprKind::Call(call) => {
            collect_identifiers_expr(&call.callee, names);
            for argument in &call.args {
                collect_identifiers_expr(argument, names);
            }
        }
        ExprKind::Assign(assign) => {
            collect_identifiers_expr(&assign.rhs, names);
            match &assign.lhs {
                AssignTarget::Identifier(identifier) => {
                    names.insert(identifier.name.clone());
                }
                AssignTarget::Access(access) => {
                    collect_identifiers_expr(&access.target, names);
                    if let PropertyAccessField::Computed(field)
                    | PropertyAccessField::OptionalComputed(field) = &access.field
                    {
                        collect_identifiers_expr(field, names);
                    }
                }
                AssignTarget::Pattern(pattern) => collect_pattern_references(pattern, names),
            }
        }
        ExprKind::Unary(unary) => collect_identifiers_expr(&unary.target, names),
        ExprKind::Update(update) => match &update.target {
            UpdateTarget::Identifier(identifier) => {
                names.insert(identifier.name.clone());
            }
            UpdateTarget::Access(access) => {
                collect_identifiers_expr(&access.target, names);
                if let PropertyAccessField::Computed(field)
                | PropertyAccessField::OptionalComputed(field) = &access.field
                {
                    collect_identifiers_expr(field, names);
                }
            }
        },
        ExprKind::Binary(binary) => {
            collect_identifiers_expr(&binary.lhs, names);
            collect_identifiers_expr(&binary.rhs, names);
        }
        ExprKind::Conditional(conditional) => {
            collect_identifiers_expr(&conditional.condition, names);
            collect_identifiers_expr(&conditional.if_true, names);
            collect_identifiers_expr(&conditional.if_false, names);
        }
        ExprKind::Parenthesized(expression) => collect_identifiers_expr(expression, names),
        ExprKind::This => {}
        ExprKind::New(new) => {
            collect_identifiers_expr(&new.callee, names);
            if let Some(args) = &new.args {
                for argument in args {
                    collect_identifiers_expr(argument, names);
                }
            }
        }
        ExprKind::RegExp(_, _) => {}
        ExprKind::Template(template) => {
            for substitution in &template.substitutions {
                collect_identifiers_expr(substitution, names);
            }
        }
        ExprKind::TaggedTemplate(tag, template) => {
            collect_identifiers_expr(tag, names);
            for substitution in &template.substitutions {
                collect_identifiers_expr(substitution, names);
            }
        }
        ExprKind::Spread(expression) => collect_identifiers_expr(expression, names),
        ExprKind::Arrow(arrow) => {
            for parameter in &arrow.params {
                collect_parameter_identifiers(parameter, names);
            }
            match &arrow.body {
                ArrowBody::Expression(expression) => collect_identifiers_expr(expression, names),
                ArrowBody::Block(items) => collect_function_identifiers(items, names),
            }
        }
        ExprKind::Class(class) => {
            if let Some(heritage) = &class.heritage {
                collect_identifiers_expr(heritage, names);
            }
            for element in &class.elements {
                match element {
                    crate::parser::ClassElement::Method(method) => {
                        for parameter in &method.params.params {
                            collect_parameter_identifiers(parameter, names);
                        }
                        collect_function_identifiers(&method.body.body, names);
                    }
                    crate::parser::ClassElement::Field(field) => {
                        if let Some(init) = &field.init {
                            collect_identifiers_expr(init, names);
                        }
                    }
                    crate::parser::ClassElement::StaticBlock(block) => {
                        collect_function_identifiers(&block.statements, names);
                    }
                }
            }
        }
        ExprKind::SuperProperty(field) => {
            if let PropertyAccessField::Computed(key) | PropertyAccessField::OptionalComputed(key) =
                field
            {
                collect_identifiers_expr(key, names);
            }
        }
        ExprKind::Optional(expression) => collect_identifiers_expr(expression, names),
        ExprKind::NewTarget | ExprKind::ImportMeta => {}
        ExprKind::SuperCall(arguments) => {
            for argument in arguments {
                collect_identifiers_expr(argument, names);
            }
        }
        ExprKind::ImportCall(first, second) => {
            collect_identifiers_expr(first, names);
            if let Some(second) = second {
                collect_identifiers_expr(second, names);
            }
        }
        ExprKind::BinaryInPrivate(_, right) => collect_identifiers_expr(right, names),
        ExprKind::Await(expression) => collect_identifiers_expr(expression, names),
        ExprKind::Yield(Some(expression), _) => collect_identifiers_expr(expression, names),
        ExprKind::Yield(None, _) => {}
        ExprKind::Unsupported(_) => {}
    }
}

/// Collects identifier references in binding patterns (default initializers),
/// never the declared binding names themselves.
pub(super) fn collect_binding_identifiers(binding: &Binding, names: &mut HashSet<String>) {
    match binding {
        Binding::Identifier(_) => {}
        Binding::Pattern(pattern) => collect_pattern_identifiers(pattern, names),
        Binding::Member(access) => {
            collect_identifiers_expr(&access.target, names);
            if let PropertyAccessField::Computed(field)
            | PropertyAccessField::OptionalComputed(field) = &access.field
            {
                collect_identifiers_expr(field, names);
            }
        }
    }
}

pub(super) fn collect_pattern_identifiers(pattern: &Pattern, names: &mut HashSet<String>) {
    match pattern {
        Pattern::Array(elements) => {
            for element in elements.iter().flatten() {
                match element {
                    PatternElement::Single {
                        binding,
                        default_init,
                    } => {
                        collect_binding_identifiers(binding, names);
                        if let Some(init) = default_init {
                            collect_identifiers_expr(init, names);
                        }
                    }
                    PatternElement::Rest(binding) => collect_binding_identifiers(binding, names),
                    PatternElement::Elision => {}
                }
            }
        }
        Pattern::Object(properties) => {
            for property in properties {
                match property {
                    PatternProperty::Property { key: _, value } => match value {
                        PatternElement::Single {
                            binding,
                            default_init,
                        } => {
                            collect_binding_identifiers(binding, names);
                            if let Some(init) = default_init {
                                collect_identifiers_expr(init, names);
                            }
                        }
                        PatternElement::Rest(binding) => {
                            collect_binding_identifiers(binding, names)
                        }
                        PatternElement::Elision => {}
                    },
                    PatternProperty::Rest(binding) => collect_binding_identifiers(binding, names),
                }
            }
        }
        Pattern::Identifier(_) => {}
    }
}

/// @trace REQ-BAOJS-014 collects every identifier referenced by a for-in/of
/// assignment-pattern head. Unlike a declaration pattern (whose bound names
/// declare fresh bindings), each binding identifier here is a reference to an
/// existing variable, so capture analysis must see it exactly like an
/// identifier inside an expression; default initializers, computed keys and
/// member-target spines contribute their own referenced identifiers.
pub(super) fn collect_pattern_references(pattern: &Pattern, names: &mut HashSet<String>) {
    match pattern {
        Pattern::Identifier(identifier) => {
            names.insert(identifier.name.clone());
        }
        Pattern::Array(elements) => {
            for element in elements.iter().flatten() {
                match element {
                    PatternElement::Single {
                        binding,
                        default_init,
                    } => {
                        collect_binding_references(binding, names);
                        if let Some(init) = default_init {
                            collect_identifiers_expr(init, names);
                        }
                    }
                    PatternElement::Rest(binding) => collect_binding_references(binding, names),
                    PatternElement::Elision => {}
                }
            }
        }
        Pattern::Object(properties) => {
            for property in properties {
                match property {
                    PatternProperty::Property { key, value } => {
                        if let PropertyName::Computed(key) = key {
                            collect_identifiers_expr(key, names);
                        }
                        match value {
                            PatternElement::Single {
                                binding,
                                default_init,
                            } => {
                                collect_binding_references(binding, names);
                                if let Some(init) = default_init {
                                    collect_identifiers_expr(init, names);
                                }
                            }
                            PatternElement::Rest(binding) => {
                                collect_binding_references(binding, names)
                            }
                            PatternElement::Elision => {}
                        }
                    }
                    PatternProperty::Rest(binding) => collect_binding_references(binding, names),
                }
            }
        }
    }
}

fn collect_binding_references(binding: &Binding, names: &mut HashSet<String>) {
    match binding {
        Binding::Identifier(identifier) => {
            names.insert(identifier.name.clone());
        }
        Binding::Pattern(pattern) => collect_pattern_references(pattern, names),
        Binding::Member(access) => {
            collect_identifiers_expr(&access.target, names);
            if let PropertyAccessField::Computed(field)
            | PropertyAccessField::OptionalComputed(field) = &access.field
            {
                collect_identifiers_expr(field, names);
            }
        }
    }
}

pub(super) fn collect_parameter_identifiers(
    parameter: &crate::parser::FormalParameter,
    names: &mut HashSet<String>,
) {
    collect_binding_identifiers(&parameter.binding, names);
    if let Some(init) = &parameter.init {
        collect_identifiers_expr(init, names);
    }
}
