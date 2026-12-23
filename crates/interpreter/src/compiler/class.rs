//! @trace REQ-BAOJS-005 §14.6.13 ClassDefinitionEvaluation lowering.
//!
//! A class is evaluated as: heritage -> `ClassProto` (the `prototype` object,
//! rooted at `parent.prototype` or %Object.prototype%) -> `ClassConstructor`
//! (the branded constructor function, [[ConstructorKind]] fixed by the
//! heritage) -> one `MakeMethod` per non-constructor method (each carrying its
//! [[HomeObject]]) -> `proto.constructor = C` -> the class binding. The
//! constructor element (when declared) is compiled as a derived/base class
//! constructor frame with the `super()`/`new.target` machinery; the default
//! constructor for a heritage class is `constructor(...args) { super(...args); }`.

use super::*;

impl Compiler {
    /// @trace REQ-BAOJS-005 a class declaration is a lexical binding whose
    /// value is the class expression (§14.6.16 BindingClassDeclarationEvaluation).
    pub(super) fn compile_class_declaration(
        &mut self,
        class: &crate::parser::ClassExpression,
    ) -> Result<(), CompileError> {
        let name = class
            .name
            .as_ref()
            .ok_or_else(|| CompileError::internal("class declaration without a name"))?;
        let binding = self.identifier_name(name);
        // The binding must exist (predeclared as a lexical of the block); a
        // missing binding is an engine contract violation, not a user error.
        let slot = match self.lookup(&binding)? {
            BindingSlot::Local { slot, .. } => slot,
            _ => {
                return Err(CompileError::internal(
                    "class declaration binding is not a lexical local",
                ));
            }
        };
        let value = self.alloc_reg()?;
        self.compile_class_expression(class, value)?;
        self.emit(0, Instruction::InitReg { slot, src: value })?;
        Ok(())
    }

    /// @trace REQ-BAOJS-005 §14.6.13 ClassDefinitionEvaluation. `destination`
    /// receives the constructed class constructor.
    pub(super) fn compile_class_expression(
        &mut self,
        class: &crate::parser::ClassExpression,
        destination: Register,
    ) -> Result<Register, CompileError> {
        // @trace REQ-BAOJS-005 §14.6.1: class bodies are always strict-mode
        // code regardless of the enclosing script/function strictness.
        let saved_strict = self.state_ref()?.strict;
        self.state()?.strict = true;
        let result = self.compile_class_body(class, destination);
        self.state()?.strict = saved_strict;
        result
    }

    fn compile_class_body(
        &mut self,
        class: &crate::parser::ClassExpression,
        destination: Register,
    ) -> Result<Register, CompileError> {
        let class_name = class.name.as_ref().map(|name| self.identifier_name(name));
        // §14.6.13 step 5: evaluate the heritage first (it may reference the
        // class name through the TDZ, which the enclosing binding enforces).
        let heritage = match &class.heritage {
            Some(expression) => self.compile_expr(expression)?,
            None => {
                let register = self.alloc_reg()?;
                let undefined = self.state_ref()?.well_known.undefined;
                self.emit(
                    class.span.start.line,
                    Instruction::Const {
                        dst: register,
                        constant: undefined,
                    },
                )?;
                register
            }
        };
        let derived = class.heritage.is_some();
        // §14.6.13 step 11: the prototype object.
        let prototype = self.alloc_reg()?;
        self.emit(
            class.span.start.line,
            Instruction::ClassProto {
                dst: prototype,
                parent: heritage,
            },
        )?;
        // Split the elements: the constructor method, the methods (instance
        // and static) and any fields/static blocks (ES2022, outside REQ-005).
        let mut constructor: Option<&crate::parser::ClassMethod> = None;
        let mut methods: Vec<&crate::parser::ClassMethod> = Vec::new();
        for element in &class.elements {
            match element {
                crate::parser::ClassElement::Method(method) => {
                    let is_ctor = !method.is_static
                        && method.kind == crate::parser::ClassMethodKind::Method
                        && matches!(&method.name, crate::parser::ClassElementName::Literal(name) if name == "constructor");
                    if is_ctor {
                        constructor = Some(method);
                    } else {
                        methods.push(method);
                    }
                }
                crate::parser::ClassElement::Field(_) => {
                    return Err(CompileError::unsupported(
                        "class field (ES2022; outside the ES2020 slice)",
                    ));
                }
                crate::parser::ClassElement::StaticBlock(_) => {
                    return Err(CompileError::unsupported(
                        "class static block (ES2022; outside the ES2020 slice)",
                    ));
                }
            }
        }
        // Compile the constructor body (or the default constructor).
        let constructor_length = match constructor {
            Some(method) => Self::function_expected_length(&method.params)?,
            None => 0,
        };
        let constructor_index = match constructor {
            Some(method) => self.compile_function(
                &method.params,
                &method.body,
                class_name.clone(),
                false,
                false,
            )?,
            None => self.compile_default_class_constructor(derived, class.span.start.line)?,
        };
        // §14.6.13 steps 9-15: the branded constructor function.
        self.emit(
            class.span.start.line,
            Instruction::ClassConstructor {
                dst: destination,
                function: constructor_index,
                proto: prototype,
                parent: heritage,
                derived,
            },
        )?;
        self.emit_function_metadata_named(
            destination,
            class_name.as_deref().unwrap_or(""),
            constructor_length,
            None,
        )?;
        // §14.6.13 step 16: install `constructor` on the prototype (the class
        // constructor instruction does that) and every method.
        for method in methods {
            self.compile_class_method(method, destination, prototype)?;
        }
        Ok(destination)
    }

    /// @trace REQ-BAOJS-005 §14.6.13 step 15: the implicit constructor. A base
    /// class's default constructor is empty; a derived class's forwards the
    /// whole argument list to `super()` (`SuperCallRest` carries the rest
    /// array so the engine's call surface needs no spread form).
    fn compile_default_class_constructor(
        &mut self,
        derived: bool,
        line: u32,
    ) -> Result<u32, CompileError> {
        let index = u32::try_from(self.functions.len())
            .map_err(|_| CompileError::internal("function index overflow"))?;
        self.functions.push(None);
        let mut state = FnState::new(true);
        state.self_capture = true;
        self.states.push(state);
        if derived {
            let rest = self.alloc_reg()?;
            self.emit(
                line,
                Instruction::RestArgs {
                    dst: rest,
                    start: 0,
                },
            )?;
            let dst = self.alloc_reg()?;
            self.emit(line, Instruction::SuperCallRest { dst, rest })?;
        }
        self.emit(0, Instruction::ReturnUndefined)?;
        self.finish_state(index)?;
        Ok(index)
    }

    /// @trace REQ-BAOJS-005 §14.3.7/§14.6.13 one non-constructor class method
    /// (instance or static): the method function's [[HomeObject]] is the
    /// prototype object (instance) or the constructor (static).
    fn compile_class_method(
        &mut self,
        method: &crate::parser::ClassMethod,
        class_constructor: Register,
        class_prototype: Register,
    ) -> Result<(), CompileError> {
        if method.kind != crate::parser::ClassMethodKind::Method {
            // @trace REQ-BAOJS-014 class accessor: lower through the same
            // accessor-definition natives an object literal accessor uses,
            // with the store object = [[HomeObject]] (prototype or static
            // constructor).
            if method.is_generator {
                return Err(CompileError::unsupported(
                    "class generator method (ES2020 method slice gap)",
                ));
            }
            let name = match &method.name {
                crate::parser::ClassElementName::Literal(name) => name.clone(),
                crate::parser::ClassElementName::Computed(_) => {
                    return Err(CompileError::unsupported("computed class method name"));
                }
                crate::parser::ClassElementName::Private(_) => {
                    return Err(CompileError::unsupported("private class method (ES2022)"));
                }
            };
            let length = Self::function_expected_length(&method.params)?;
            let index = self.compile_function(
                &method.params,
                &method.body,
                Some(name.clone()),
                false,
                method.is_async,
            )?;
            let home = if method.is_static {
                class_constructor
            } else {
                class_prototype
            };
            let function = self.alloc_reg()?;
            self.emit(
                method.span.start.line,
                Instruction::MakeMethod {
                    dst: function,
                    function: index,
                    home,
                },
            )?;
            let prefix = match method.kind {
                crate::parser::ClassMethodKind::Getter => "get",
                crate::parser::ClassMethodKind::Setter => "set",
                crate::parser::ClassMethodKind::Method => unreachable!(),
            };
            self.emit_function_metadata_named(function, &name, length, Some(prefix))?;
            let key_register = self.alloc_reg()?;
            let key_constant = self.string_constant(name.encode_utf16().collect())?;
            self.emit(
                0,
                Instruction::Const {
                    dst: key_register,
                    constant: key_constant,
                },
            )?;
            let helper = self.alloc_reg()?;
            let sentinel = match method.kind {
                crate::parser::ClassMethodKind::Getter => crate::builtins::DEFINE_GETTER_INTERNAL,
                crate::parser::ClassMethodKind::Setter => crate::builtins::DEFINE_SETTER_INTERNAL,
                crate::parser::ClassMethodKind::Method => unreachable!(),
            };
            let marker = self.name_constant(sentinel)?;
            self.emit(
                0,
                Instruction::GetGlobal {
                    dst: helper,
                    name: marker,
                },
            )?;
            let scratch = self.alloc_reg()?;
            self.emit(
                0,
                Instruction::Call {
                    dst: scratch,
                    function: helper,
                    args: vec![home, key_register, function],
                },
            )?;
            return Ok(());
        }
        if method.is_generator {
            return Err(CompileError::unsupported(
                "class generator method (ES2020 method slice gap)",
            ));
        }
        let name = match &method.name {
            crate::parser::ClassElementName::Literal(name) => name.clone(),
            crate::parser::ClassElementName::Computed(_) => {
                return Err(CompileError::unsupported("computed class method name"));
            }
            crate::parser::ClassElementName::Private(_) => {
                return Err(CompileError::unsupported("private class method (ES2022)"));
            }
        };
        let length = Self::function_expected_length(&method.params)?;
        let index = self.compile_function(
            &method.params,
            &method.body,
            Some(name.clone()),
            false,
            method.is_async,
        )?;
        let home = if method.is_static {
            class_constructor
        } else {
            class_prototype
        };
        let function = self.alloc_reg()?;
        self.emit(
            method.span.start.line,
            Instruction::MakeMethod {
                dst: function,
                function: index,
                home,
            },
        )?;
        self.emit_function_metadata_named(function, &name, length, None)?;
        let store = if method.is_static {
            class_constructor
        } else {
            class_prototype
        };
        let key = self.name_constant(&name)?;
        self.emit(
            method.span.start.line,
            Instruction::SetProp {
                object: store,
                name: key,
                src: function,
            },
        )?;
        Ok(())
    }
}
