//! Owned-AST -> register bytecode lowering.
//! @trace REQ-PURE-013 Only the P1 surface is accepted;
//! P2 constructs fail closed as `Unsupported` instead of being silently
//! approximated or executed by walking the AST.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use baojs_bytecode::{
    BinaryOp as BcBinaryOp, Chunk, Constant, Handler, Instruction, Local, Program, Register,
    UnaryOp as BcUnaryOp, UpvalueSource,
};
use num_bigint::{BigInt, Sign};

use crate::{Error, ErrorKind, UnsupportedReason};

use crate::parser::{
    self, ArrayLiteral, ArrowBody, AssignExpression, AssignOp, AssignTarget, BinaryExpression,
    BinaryOp, Binding, Block, CallExpression, Case, Decl, Expr, ExprKind, ForLoopInitializer,
    FunctionBody, FunctionDecl, Identifier, LexicalDecl, Literal, LiteralKind, ObjectLiteral,
    Pattern, PatternElement, PatternProperty, PropertyAccess, PropertyAccessField,
    PropertyDefinition, PropertyName, Script, Stmt, StmtListItem, UnaryExpression, UnaryOp,
    UpdateExpression, UpdateOp, UpdateTarget, VarDeclaration,
};

mod capture;
mod class;
mod constants;
mod control;
mod expr;
mod function;
mod generator;
mod names;
mod pattern;
mod scope;
mod stmt;

/// @trace REQ-BAOJS-008 the compiler's view of a compiled module body: the
/// executable program plus a `binding name -> frame register slot` map so the
/// VM can seed the linker's shared `BindingCell`s into the module frame.
pub(crate) struct ModuleCompilation {
    pub program: Rc<Program>,
    pub top_level_slots: HashMap<String, Register>,
}

pub fn compile(source: &str) -> Result<Rc<Program>, Error> {
    let script = parser::parse_script(source)
        .map_err(|error| Error::new(ErrorKind::Parse, format!("{error}")))?;
    let mut compiler = Compiler::new();
    compiler.compile_script(&script).map_err(|error| {
        if error.unsupported {
            Error::unsupported(UnsupportedReason::EngineSurface, error.message)
        } else {
            Error::new(ErrorKind::Internal, error.message)
        }
    })?;
    let functions = compiler
        .into_functions()
        .map_err(|error| Error::new(ErrorKind::Internal, error.message))?;
    Ok(Rc::new(Program { functions }))
}

pub fn parse(source: &str) -> Result<(), Error> {
    parser::parse_script(source)
        .map(|_| ())
        .map_err(|error| Error::new(ErrorKind::Parse, format!("{error}")))
}

/// @trace REQ-BAOJS-014 the result of compiling `Function(parameters, body)`:
/// the synthetic script program (chunk 0 = wrapper script, chunk 1 = the
/// constructed function body) plus the function's ExpectedArgumentCount
/// (§15.2.3 `length`: parameters to the left of the first initializer or
/// rest parameter), which the constructor must install as the function's
/// `length` property.
pub struct DynamicFunction {
    pub program: Rc<Program>,
    pub length: u32,
}

/// @trace REQ-BAOJS-014 the `Function` constructor's parse+compile entry
/// (§20.2.1.1 / §10.2.3 CreateDynamicFunction): the parameter list source is
/// parsed as `FormalParameters` and the body source as `FunctionBody` by
/// wrapping them in a synthetic `(function (<params>)\n{\n<body>\n})`
/// expression in a throwaway script, then compiling exactly like ordinary
/// function code.
///
/// The returned program's entry chunk is the synthetic script; the function
/// being constructed is the chunk at index 1. The body's own directive
/// prologue decides strictness (`inherited_strict` is false because script 0
/// is sloppy). Every identifier the dynamic body references resolves as a
/// global, never against a captured lexical scope (the function chunk has no
/// upvalue sources: it is at script top level and nothing encloses it).
///
/// The synthetic function expression is anonymous: §10.2.3 CreateDynamicFunction
/// makes the constructed function a fresh function with no name binding
/// visible to the body (`anonymous` is only the external `name` property set by
/// the runtime), so a body identifier `anonymous` resolves through the ordinary
/// global rules rather than to a hidden binding.
pub fn compile_dynamic_function(parameters: &str, body: &str) -> Result<DynamicFunction, Error> {
    let source = format!("(function ({parameters}\n) {{\n{body}\n}})\n");
    let script = parser::parse_script(&source)
        .map_err(|error| Error::new(ErrorKind::Parse, format!("{error}")))?;
    // §15.2.3 ExpectedArgumentCount from the parsed parameter list: the
    // number of parameters to the left of the first initializer or rest.
    let length = match script.body.first() {
        Some(StmtListItem::Statement(statement)) => match &**statement {
            Stmt::Expression(expression) => match &expression.kind {
                ExprKind::Parenthesized(inner) => match &inner.kind {
                    ExprKind::Function(function) => u32::try_from(
                        function
                            .params
                            .params
                            .iter()
                            .take_while(|parameter| !parameter.is_rest && parameter.init.is_none())
                            .count(),
                    )
                    .map_err(|_| Error::new(ErrorKind::Internal, "parameter count overflow"))?,
                    _ => {
                        return Err(Error::new(
                            ErrorKind::Internal,
                            "dynamic function wrapper is not a function expression",
                        ));
                    }
                },
                _ => {
                    return Err(Error::new(
                        ErrorKind::Internal,
                        "dynamic function wrapper is not a parenthesized function expression",
                    ));
                }
            },
            _ => {
                return Err(Error::new(
                    ErrorKind::Internal,
                    "dynamic function wrapper is not an expression statement",
                ));
            }
        },
        _ => {
            return Err(Error::new(
                ErrorKind::Internal,
                "dynamic function wrapper script is empty",
            ));
        }
    };
    let mut compiler = Compiler::new();
    compiler.compile_script(&script).map_err(|error| {
        if error.unsupported {
            Error::unsupported(UnsupportedReason::EngineSurface, error.message)
        } else {
            Error::new(ErrorKind::Internal, error.message)
        }
    })?;
    let functions = compiler
        .into_functions()
        .map_err(|error| Error::new(ErrorKind::Internal, error.message))?;
    if functions.len() < 2 {
        return Err(Error::new(
            ErrorKind::Internal,
            "dynamic function compilation did not produce a function chunk",
        ));
    }
    if !functions[1].upvalues.is_empty() {
        return Err(Error::new(
            ErrorKind::Internal,
            "dynamic function body captured an enclosing scope",
        ));
    }
    Ok(DynamicFunction {
        program: Rc::new(Program { functions }),
        length,
    })
}

pub fn compile_module(source: &str) -> Result<Rc<Program>, Error> {
    compile_module_ast(
        &parser::parse_module(source)
            .map_err(|error| Error::new(ErrorKind::Parse, format!("{error}")))?,
    )
    .map(|compiled| compiled.program)
}

pub fn compile_module_ast(module: &crate::parser::Module) -> Result<ModuleCompilation, Error> {
    let mut compiler = Compiler::new();
    let (top_level_slots, has_tla) = compiler.compile_module_body(module).map_err(|error| {
        if error.unsupported {
            Error::unsupported(UnsupportedReason::EngineSurface, error.message)
        } else {
            Error::new(ErrorKind::Internal, error.message)
        }
    })?;
    let functions = compiler
        .into_functions()
        .map_err(|error| Error::new(ErrorKind::Internal, error.message))?;
    let _ = has_tla;
    Ok(ModuleCompilation {
        program: Rc::new(Program { functions }),
        top_level_slots,
    })
}

#[derive(Debug)]
struct CompileError {
    unsupported: bool,
    message: String,
}

impl CompileError {
    fn unsupported(message: impl Into<String>) -> Self {
        Self {
            unsupported: true,
            message: message.into(),
        }
    }
    fn internal(message: impl Into<String>) -> Self {
        Self {
            unsupported: false,
            message: message.into(),
        }
    }
}

/// @trace REQ-PURE-015 how a destructuring/parameter binding is written:
/// a freshly declared lexical binding initialises its slot (`InitReg`), while
/// `var` declarations and assignment patterns store into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BindMode {
    Initialize,
    Store,
}

/// @trace REQ-PURE-015 a link in an optional chain, kept only long enough to
/// lower the whole chain with a single short-circuit landing pad.
enum ChainLink<'a> {
    Property(&'a PropertyAccess),
    Call(&'a CallExpression),
}

enum LogicalKey {
    Named(u32),
    Computed(Register),
}

#[derive(Clone, Copy, Debug)]
enum BindingSlot {
    Local {
        slot: Register,
        mutable: bool,
    },
    /// @trace REQ-PURE-015 a binding owned by an enclosing function, read and
    /// written through the current frame's upvalue cell `index`.
    Upvalue {
        index: u32,
    },
    SelfValue,
    Global,
}

/// @trace REQ-PURE-015 update-expression store destination and member key shape.
#[derive(Clone, Copy)]
enum UpdateStore {
    SelfValue,
    Local { slot: Register },
    Upvalue { index: u32 },
    Global { name: u32 },
    Member { object: Register, key: UpdateKey },
}

#[derive(Clone, Copy)]
enum UpdateKey {
    Named(u32),
    Computed(Register),
}

/// @trace REQ-PURE-015 compile-time shape of one `try` region. `state` and
/// `payload` are frame-lifetime registers the VM writes on exception
/// dispatch or `return` routing; `retval` carries the pending return value;
/// `pending_jumps` are `Jump`s to this region's `finally` pad recorded before
/// the pad's instruction index is known.
struct TryContext {
    handler_index: usize,
    has_finally: bool,
    /// One live runtime handler per context. `false` while compiling the
    /// `catch` body of a `finally`-less block: the VM already popped that
    /// handler when it dispatched to the catch pad.
    handler_live: bool,
    state: Register,
    retval: Register,
    finally_handler: Option<usize>,
    pending_jumps: Vec<usize>,
}

/// @trace REQ-PURE-015 a handler-table entry whose landing pads are patched as
/// the catch/finally sections are laid out. Targets are instruction indices
/// until `finish_state` converts them to the wire format.
struct HandlerBuilder {
    catch_target: Option<usize>,
    finally_target: Option<usize>,
    state: Register,
    payload: Register,
    /// @trace REQ-PURE-015 AC11 the context's pending-return register, carried
    /// into the wire handler entry so a generator resumed with return(value)
    /// can arm the finally pad's RETURN path.
    retval: Register,
}

/// @trace REQ-PURE-015 a loop/switch scope: pending `break`/`continue` jumps
/// plus the lexical nesting depth at push time. A `break`/`continue` whose
/// current depth differs from the recorded depth would leave a guarded
/// region, which this slice rejects explicitly (see `compile_break`).
#[derive(Default)]
struct BreakScope {
    jumps: Vec<usize>,
    finally_depth: usize,
    try_depth: usize,
    /// @trace REQ-PURE-015 labels attached to this `break`/`continue` target.
    /// A labelled statement's labels are inherited by the loop it labels, so
    /// `continue outer` inside a nested loop finds the outer loop's scope.
    labels: Vec<String>,
    /// @trace REQ-BAOJS-002 the iterator register of a `for-of`/`for-await-of`
    /// loop whose body is being compiled. A `break`/`continue`/`return` that
    /// leaves this loop emits `IteratorClose` for it before jumping, which is
    /// how §13.7.5.13 IteratorClose-on-break is honoured without wrapping the
    /// body in a `finally` region (this engine rejects `break` across a
    /// `finally` boundary, so an explicit close at each abrupt exit is the
    /// correct lowering). `None` for `for-in`, `switch` and plain loops.
    iterator_close: Option<IteratorCloseScope>,
}

/// @trace REQ-BAOJS-002 how an abrupt exit closes a `for-of` iterator:
/// the register holding the iterator and whether the loop is async (so the
/// exit emits `AsyncIteratorClose` vs `IteratorClose`).
#[derive(Clone, Copy)]
struct IteratorCloseScope {
    iterator: Register,
    is_await: bool,
}

#[derive(Default)]
struct WellKnown {
    undefined: u32,
    null: u32,
    true_value: u32,
    false_value: u32,
}

struct FnState {
    blocks: Vec<HashMap<String, BindingSlot>>,
    all_names: HashSet<String>,
    hoisted_functions: HashSet<String>,
    global_names: HashSet<String>,
    uses_arguments: bool,
    strict: bool,
    self_name: Option<String>,
    instructions: Vec<Instruction>,
    lines: Vec<u32>,
    constants: Vec<Constant>,
    string_constants: HashMap<Vec<u16>, u32>,
    /// @trace REQ-PURE-015 BigInt constants deduplicated by their canonical
    /// decimal text (see `Constant::BigInt`); the VM parses this text at
    /// `Const` time.
    bigint_constants: HashMap<String, u32>,
    well_known: WellKnown,
    registers: Register,
    locals: Vec<Local>,
    parameters: u32,
    break_stack: Vec<BreakScope>,
    continue_stack: Vec<BreakScope>,
    try_stack: Vec<TryContext>,
    handlers: Vec<HandlerBuilder>,
    /// @trace REQ-PURE-015 own binding names referenced from inside a nested
    /// function; their slots are materialised as shared cells.
    captured_names: HashSet<String>,
    /// @trace REQ-PURE-015 upvalue slot name -> index in `upvalue_sources`.
    upvalue_names: HashMap<String, u32>,
    /// @trace REQ-PURE-015 captured cells this function reads from its parent.
    upvalue_sources: Vec<UpvalueSource>,
    /// @trace REQ-PURE-015 a nested closure captures this function's self
    /// binding, so the frame needs a self cell.
    self_capture: bool,
    /// @trace REQ-PURE-015 the implicit `arguments` binding's register.
    arguments_slot: Option<Register>,
    /// @trace REQ-PURE-015 parameter index -> slot for Annex B mapping.
    parameter_map: Vec<Option<Register>>,
    /// @trace REQ-PURE-015 parameters become cells because the arguments
    /// object maps them (non-strict functions that need the object).
    mapped_parameters: bool,
    /// @trace REQ-PURE-015 AC11 generator state-machine data: `true` when this
    /// function is declared `function*`; the state slot and dispatch chain are
    /// emitted in `compile_function` and every `yield`/`yield*` records a new
    /// state.
    generator: bool,
    /// @trace REQ-BAOJS-001 D2 async/await: `true` when this function is
    /// declared `async function`. The same state-machine lowering is used:
    /// the dispatch chain is emitted for async bodies as well and every
    /// `await` records a new state (`Instruction::Await`). `yield` remains
    /// gated on `generator`, `await` on `is_async`, so neither form leaks
    /// into the other function kind.
    is_async: bool,
    generator_state_slot: Option<Register>,
    generator_state_next: u32,
    generator_arms: Vec<Option<usize>>,
    generator_entry_jump: Option<usize>,
    pending_labels: Vec<String>,
    /// @trace REQ-BAOJS-038 true for an arrow-function chunk: it has no own
    /// `this`/`arguments`/`new.target` (the VM inherits them from the creating
    /// frame through synthetic upvalue cells) and is not constructible.
    is_arrow: bool,
    /// @trace REQ-BAOJS-038 the upvalue slots carrying the captured lexical
    /// `this`, `new.target` and `self` bindings of an arrow function. They are
    /// recorded on the chunk so the VM can install the captured cells on the
    /// arrow frame without re-reading the call receiver.
    arrow_this_upvalue: Option<u32>,
    arrow_new_target_upvalue: Option<u32>,
    arrow_self_upvalue: Option<u32>,
    /// @trace REQ-PURE-015 the register holding a script's completion value.
    /// Each top-level `ExpressionStatement` moves its value here, and the
    /// script ends with `Return { src: completion_register }`. `None` for
    /// functions and modules, which keep `Pop` + `ReturnUndefined`.
    completion_register: Option<Register>,
}

impl FnState {
    fn new(strict: bool) -> Self {
        let mut state = Self {
            blocks: vec![HashMap::new()],
            all_names: HashSet::new(),
            hoisted_functions: HashSet::new(),
            global_names: HashSet::new(),
            uses_arguments: false,
            strict,
            self_name: None,
            instructions: Vec::new(),
            lines: Vec::new(),
            constants: Vec::new(),
            string_constants: HashMap::new(),
            bigint_constants: HashMap::new(),
            well_known: WellKnown::default(),
            registers: 0,
            locals: Vec::new(),
            parameters: 0,
            break_stack: Vec::new(),
            continue_stack: Vec::new(),
            try_stack: Vec::new(),
            handlers: Vec::new(),
            captured_names: HashSet::new(),
            upvalue_names: HashMap::new(),
            upvalue_sources: Vec::new(),
            self_capture: false,
            arguments_slot: None,
            parameter_map: Vec::new(),
            mapped_parameters: false,
            generator: false,
            is_async: false,
            generator_state_slot: None,
            generator_state_next: 0,
            generator_arms: Vec::new(),
            generator_entry_jump: None,
            pending_labels: Vec::new(),
            is_arrow: false,
            arrow_this_upvalue: None,
            arrow_new_target_upvalue: None,
            arrow_self_upvalue: None,
            completion_register: None,
        };
        let undefined = state.push_constant(Constant::Undefined);
        let null = state.push_constant(Constant::Null);
        let true_value = state.push_constant(Constant::Boolean(true));
        let false_value = state.push_constant(Constant::Boolean(false));
        state.well_known.undefined = undefined;
        state.well_known.null = null;
        state.well_known.true_value = true_value;
        state.well_known.false_value = false_value;
        state
    }

    fn push_constant(&mut self, constant: Constant) -> u32 {
        let index = self.constants.len() as u32;
        self.constants.push(constant);
        index
    }

    fn string_constant(&mut self, units: Vec<u16>) -> u32 {
        if let Some(index) = self.string_constants.get(&units) {
            return *index;
        }
        let index = self.push_constant(Constant::String(units.clone()));
        self.string_constants.insert(units, index);
        index
    }
}

struct Compiler {
    states: Vec<FnState>,
    functions: Vec<Option<Chunk>>,
    /// @trace REQ-PURE-015 the next tagged-template site id. It is unique
    /// within one compiled program, and the runtime pairs it with the program
    /// identity so two scripts of the same realm never share a [[TemplateMap]]
    /// entry (§13.2.8.4 step 3.1 compares Parse Nodes).
    template_sites: u32,
}

impl Compiler {
    fn new() -> Self {
        Self {
            states: Vec::new(),
            functions: Vec::new(),
            template_sites: 0,
        }
    }

    fn into_functions(mut self) -> Result<Vec<Chunk>, CompileError> {
        let mut functions = Vec::with_capacity(self.functions.len());
        for function in self.functions.drain(..) {
            functions.push(function.ok_or_else(|| CompileError::internal("unfinished function"))?);
        }
        Ok(functions)
    }

    fn state(&mut self) -> Result<&mut FnState, CompileError> {
        self.states
            .last_mut()
            .ok_or_else(|| CompileError::internal("no active function"))
    }

    fn state_ref(&self) -> Result<&FnState, CompileError> {
        self.states
            .last()
            .ok_or_else(|| CompileError::internal("no active function"))
    }

    fn emit(&mut self, line: u32, instruction: Instruction) -> Result<usize, CompileError> {
        let state = self.state()?;
        let index = state.instructions.len();
        state.lines.push(line);
        state.instructions.push(instruction);
        Ok(index)
    }

    fn emit_expr(
        &mut self,
        expression: &Expr,
        instruction: Instruction,
    ) -> Result<usize, CompileError> {
        self.emit(expression.span.start.line, instruction)
    }

    fn here(&mut self) -> Result<usize, CompileError> {
        Ok(self.state()?.instructions.len())
    }

    fn patch(&mut self, index: usize, target: usize) -> Result<(), CompileError> {
        let target =
            u32::try_from(target).map_err(|_| CompileError::internal("jump target overflow"))?;
        let state = self.state()?;
        match state.instructions.get_mut(index) {
            Some(Instruction::Jump { target: slot })
            | Some(Instruction::JumpIfFalse { target: slot, .. })
            | Some(Instruction::JumpIfTrue { target: slot, .. })
            | Some(Instruction::JumpIfNullish { target: slot, .. })
            | Some(Instruction::JumpIfUndefined { target: slot, .. }) => {
                *slot = target;
                Ok(())
            }
            _ => Err(CompileError::internal("patch target is not a jump")),
        }
    }

    fn alloc_reg(&mut self) -> Result<Register, CompileError> {
        let state = self.state()?;
        let register = state.registers;
        state.registers = state
            .registers
            .checked_add(1)
            .ok_or_else(|| CompileError::internal("register overflow"))?;
        Ok(register)
    }

    fn alloc_regs(&mut self, count: usize) -> Result<Register, CompileError> {
        let count =
            u32::try_from(count).map_err(|_| CompileError::internal("register overflow"))?;
        let state = self.state()?;
        let start = state.registers;
        state.registers = state
            .registers
            .checked_add(count)
            .ok_or_else(|| CompileError::internal("register overflow"))?;
        Ok(start)
    }

    fn alloc_local(&mut self, mutable: bool, initialized: bool) -> Result<Register, CompileError> {
        let slot = self.alloc_reg()?;
        self.state()?.locals.push(Local {
            slot,
            mutable,
            initially_initialized: initialized,
            // @trace REQ-PURE-015 parameters with Annex B mapping become cells
            // at frame entry; ordinary parameters stay register-resident.
            cell: false,
        });
        Ok(slot)
    }

    fn identifier_name(&self, identifier: &Identifier) -> String {
        identifier.name.clone()
    }

    /// @trace REQ-BAOJS-038 appends one synthetic lexical-capture upvalue to
    /// the current (arrow) state and returns its index. The source is resolved
    /// against the creating frame at `MakeFunction` time (`This` and
    /// `NewTarget` read the frame's binding cells, `SelfValue` its self cell),
    /// so a stored arrow keeps the `this`/`new.target`/`self` of its creation
    /// site no matter which frame later calls it.
    fn push_arrow_lexical_upvalue(&mut self, source: UpvalueSource) -> Result<u32, CompileError> {
        let state = self.state()?;
        let index = u32::try_from(state.upvalue_sources.len())
            .map_err(|_| CompileError::internal("arrow capture index overflow"))?;
        state.upvalue_sources.push(source);
        Ok(index)
    }

    fn finish_state(&mut self, index: u32) -> Result<(), CompileError> {
        let state = self
            .states
            .pop()
            .ok_or_else(|| CompileError::internal("missing function state"))?;
        if !state.try_stack.is_empty() {
            return Err(CompileError::internal(
                "function finished with an unterminated try region",
            ));
        }
        // @trace REQ-PURE-015: handler targets are patched as the pads are
        // laid out, so an unpatched (zero) target here would mean a pad that
        // was never emitted.
        for (entry, handler) in state.handlers.iter().enumerate() {
            let set = handler.catch_target.is_some() || handler.finally_target.is_some();
            if !set {
                return Err(CompileError::internal(format!(
                    "handler {entry} has neither a catch nor a finally landing pad"
                )));
            }
        }
        let handlers = state
            .handlers
            .iter()
            .map(|handler| {
                Ok(Handler {
                    catch: handler
                        .catch_target
                        .map(|target| u32::try_from(target))
                        .transpose()
                        .map_err(|_| CompileError::internal("handler target overflow"))?,
                    finally: handler
                        .finally_target
                        .map(|target| u32::try_from(target))
                        .transpose()
                        .map_err(|_| CompileError::internal("handler target overflow"))?,
                    state: handler.state,
                    payload: handler.payload,
                    retval: handler.retval,
                })
            })
            .collect::<Result<Vec<Handler>, CompileError>>()?;
        let chunk = Chunk {
            instructions: state.instructions,
            constants: state.constants,
            lines: state.lines,
            registers: state.registers,
            locals: state.locals,
            parameters: state.parameters,
            strict: state.strict,
            handlers,
            // @trace REQ-PURE-015 closure capture wire data.
            upvalues: state.upvalue_sources,
            arguments_slot: state.arguments_slot,
            parameter_map: state.parameter_map,
            self_capture: state.self_capture,
            // @trace REQ-BAOJS-001 D2 async body marker: the VM settles the
            // function's promise with the body completion.
            is_async: state.is_async,
            // @trace REQ-PURE-015 AC11 generator state-machine slot.
            generator_state_slot: state.generator_state_slot,
            // @trace REQ-BAOJS-038 arrow-function marker and lexical captures.
            is_arrow: state.is_arrow,
            arrow_this_upvalue: state.arrow_this_upvalue,
            arrow_new_target_upvalue: state.arrow_new_target_upvalue,
            arrow_self_upvalue: state.arrow_self_upvalue,
        };
        let slot = self
            .functions
            .get_mut(index as usize)
            .ok_or_else(|| CompileError::internal("function slot out of range"))?;
        *slot = Some(chunk);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{ErrorKind, HostHooks, Vm};

    struct Recording {
        lines: Rc<RefCell<Vec<String>>>,
    }

    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.lines.borrow_mut().push(line.to_owned());
        }
    }

    fn run(source: &str) -> Result<Vec<String>, crate::Error> {
        let program = super::compile(source)?;
        let lines = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::with_host(
            program,
            Box::new(Recording {
                lines: lines.clone(),
            }),
        );
        vm.run().map_err(crate::map_runtime)?;
        Ok(std::mem::take(&mut *lines.borrow_mut()))
    }

    #[test]
    fn object_method_compiles_and_executes() {
        let output = run("var o = { m(a, b) { return a + b; } }; console.log(o.m(1, 2));")
            .expect("object method should compile and execute");
        assert_eq!(output, vec!["3".to_owned()]);
    }

    #[test]
    fn object_method_captures_outer_binding() {
        let output = run(
            "function mk() { let x = 7; return { m() { return x; } }; } console.log(mk().m());",
        )
        .expect("capturing method should compile and execute");
        assert_eq!(output, vec!["7".to_owned()]);
    }

    #[test]
    fn template_substitution_compiles_and_executes() {
        let output = run("console.log(`a${1} b${2}c`);").expect("template should compile");
        assert_eq!(output, vec!["a1 b2c".to_owned()]);
        let output = run("console.log(`${\"x\"}`);").expect("template should compile");
        assert_eq!(output, vec!["x".to_owned()]);
    }

    #[test]
    fn template_substitution_evaluates_in_source_order() {
        let output = run("var i = 0; console.log(`${++i}${++i}${++i}`); console.log(i);")
            .expect("template should compile");
        assert_eq!(output, vec!["123".to_owned(), "3".to_owned()]);
    }

    // @trace REQ-PURE-015 tagged templates compile and execute: the tag
    // receives the template object (cooked strings + `raw`) then the
    // substitution values; a member tag keeps its receiver.
    #[test]
    fn tagged_template_compiles_and_executes() {
        let output = run(
            "function tag(strings, a) { return strings.raw[0] + '|' + strings.length + '|' + a + '|' + strings[1]; } console.log(tag`x${7}y`);",
        )
        .expect("tagged template must compile and execute");
        assert_eq!(output, vec!["x|2|7|y".to_owned()]);
        // The cooked value decodes escapes; the raw value keeps the source.
        let output = run(
            "function tag(strings) { return strings[0].length + '|' + strings.raw[0].length; } console.log(tag`a\\tb`);",
        )
        .expect("cooked and raw chunks must compile and execute");
        assert_eq!(output, vec!["3|4".to_owned()]);
        // A member tag is invoked with its receiver.
        let output = run(
            "var o = { name: 'n', tag(strings) { return this.name; } }; console.log(o.tag`x`);",
        )
        .expect("a member tag must compile and execute");
        assert_eq!(output, vec!["n".to_owned()]);
        // An invalid escape keeps its source text as the raw value while the
        // cooked entry is `undefined`.
        let output = run(
            "function tag(strings) { return strings[0] === undefined && strings.raw[0] === '\\\\x1'; } console.log(tag`\\x1`);",
        )
        .expect("tagged invalid escape must compile and execute");
        assert_eq!(output, vec!["true".to_owned()]);
        // The same site returns one template object across evaluations
        // (§13.2.8.4 step 3.1).
        let output = run(
            "function tag(strings) { return strings; } function f() { return tag`x`; } console.log(f() === f());",
        )
        .expect("same-site tagged template must reuse the template object");
        assert_eq!(output, vec!["true".to_owned()]);
        // @trace REQ-PURE-015 frozen template objects: sloppy writes to
        // `t[0]` and `t.length` are both ignored (single-chunk template `xy`:
        // the element stays "xy" and length stays 1); a strict write raises a
        // TypeError (SetIntegrityLevel steps 13/15).
        let output = run(
            "function tag(strings) { return strings; } var t = tag`xy`; t[0] = 'z'; t.length = 0; console.log(t[0] + '|' + t.length);",
        )
        .expect("a sloppy write to a frozen template object must be ignored");
        assert_eq!(output, vec!["xy|1".to_owned()]);
        let output = run(
            "\"use strict\"; function tag(strings) { return strings; } var t = tag`xy`; try { t[0] = 'z'; } catch (e) { console.log(e instanceof TypeError); }",
        )
        .expect("a strict write to a frozen template object must throw");
        assert_eq!(output, vec!["true".to_owned()]);
        // @trace REQ-PURE-015 the observed integrity level: the template
        // object is frozen (§20.1.2.12 — every own descriptor non-writable,
        // non-configurable, `[[Extensible]]` false), a *new* property on it is
        // rejected by the same strict/sloppy rule as a descriptor violation,
        // and an ordinary array is not frozen.
        let output = run(
            "function tag(strings) { return strings; } var t = tag`x`; console.log(Object.isFrozen(t), Object.isSealed(t));",
        )
        .expect("a frozen template object must report isFrozen/isSealed true");
        assert_eq!(output, vec!["true true".to_owned()]);
        let output = run(
            "function tag(strings) { return strings; } var t = tag`x`; t.foo = 1; console.log(Object.isFrozen(t), t.foo);",
        )
        .expect("a sloppy property addition on a frozen template must be ignored");
        assert_eq!(output, vec!["true undefined".to_owned()]);
        let output = run("console.log(Object.isFrozen([]), Object.isSealed({}));")
            .expect("ordinary objects must report integrity level false");
        assert_eq!(output, vec!["false false".to_owned()]);
    }

    // @trace REQ-PURE-015 plain array destructuring reads through `Get`; the
    // element read must not hold the object borrow across `get_property`.
    #[test]
    fn array_destructuring_reads_elements() {
        let output = run("var [a, b, c] = [1, 2]; console.log(a + '|' + b + '|' + c);")
            .expect("array destructuring must compile and execute");
        assert_eq!(output, vec!["1|2|undefined".to_owned()]);
        let output = run("var { x } = { x: 7 }; console.log(x);")
            .expect("object destructuring must compile and execute");
        assert_eq!(output, vec!["7".to_owned()]);
    }

    // @trace REQ-PURE-015 the `in` operator compiles and executes: an own and
    // an inherited key are present, an absent key is not, and a nullish or
    // primitive right operand raises the §13.10.1 step-5 TypeError before any
    // key conversion.
    #[test]
    fn in_operator_compiles_and_executes() {
        let output = run(
            "var o = { a: 1 }; var arr = [0]; console.log('a' in o, 'b' in o, 0 in arr, 1 in arr, 'toString' in o);",
        )
        .expect("the `in` operator must compile and execute");
        assert_eq!(output, vec!["true false true false true".to_owned()]);
        let output = run(
            "try { 'x' in null; } catch (e) { console.log(e instanceof TypeError); } try { 'x' in 1; } catch (e) { console.log(e instanceof TypeError); } try { 'length' in 'abc'; } catch (e) { console.log(e instanceof TypeError); }",
        )
        .expect("the `in` operator TypeError cases must compile");
        assert_eq!(
            output,
            vec!["true".to_owned(), "true".to_owned(), "true".to_owned()]
        );
    }

    // @trace REQ-PURE-015 the array hole follows the ordinary `Get` in every
    // path: a plain read, `for-of` iteration, array-pattern element and rest
    // all produce an inherited index value, and `undefined` when no ancestor
    // carries one.
    #[test]
    fn array_hole_reads_through_the_prototype_chain() {
        let output = run(
            "var a = [1, , 3]; console.log(a[1]); var s = ''; for (var v of a) { s = s + v; } console.log(s); var [x, y] = a; console.log(y); var [, ...rest] = a; console.log(rest[0]);",
        )
        .expect("array hole paths must compile and execute");
        assert_eq!(
            output,
            vec![
                "undefined".to_owned(),
                "1undefined3".to_owned(),
                "undefined".to_owned(),
                "undefined".to_owned()
            ]
        );
        let output = run(
            "Array.prototype[1] = 42; var a = [1, , 3]; console.log(a[1]); var s = ''; for (var v of a) { s = s + v; } console.log(s); var [x, y] = a; console.log(y); var [, ...rest] = a; console.log(rest[0]);",
        )
        .expect("inherited hole values must compile and execute");
        assert_eq!(
            output,
            vec![
                "42".to_owned(),
                "1423".to_owned(),
                "42".to_owned(),
                "42".to_owned()
            ]
        );
    }

    #[test]
    fn object_accessor_getter_and_setter_execute() {
        // @trace REQ-BAOJS-014 object literal accessor: the getter runs on a
        // property read and the setter runs on a property write.
        let output = run(
            "var o = { get x() { return 1; }, set x(v) { this.seen = v; } }; console.log(o.x); o.x = 7; console.log(o.seen);",
        )
        .expect("the object accessor literal must compile and execute");
        assert_eq!(output, vec!["1".to_owned(), "7".to_owned()]);
    }

    #[test]
    fn object_accessor_setter_runs_with_receiver() {
        // @trace REQ-BAOJS-014: a setter's `this` is the receiver object, and
        // an accessor property may be defined by getter/setter pair where the
        // getter reads the state the setter stores.
        let output = run(
            "var o = { _v: 0, get x() { return this._v; }, set x(v) { this._v = v; } }; o.x = 5; console.log(o.x);",
        )
        .expect("the object accessor must compile and execute");
        assert_eq!(output, vec!["5".to_owned()]);
    }

    #[test]
    fn object_accessor_computed_name_and_nested_closure() {
        // @trace REQ-BAOJS-014: a computed accessor name (including one whose
        // key expression runs array join via `+`) and a getter closing over
        // the enclosing lexical binding.
        let output = run(
            "var _; var s; var obj = { get [[_ = 'str' + 'ing']]() { return 'get ' + _.length; }, set [[_ = 'str' + 'ing']](p) { s = p; } }; console.log(obj['string']); obj['string'] = 'x'; console.log(s);",
        )
        .expect("the computed accessor name must compile and execute");
        assert_eq!(output, vec!["get 6".to_owned(), "x".to_owned()]);
        let output = run(
            "function f() { var local = 9; return { get v() { return local; } }; } console.log(f().v);",
        )
        .expect("the capturing accessor must compile and execute");
        assert_eq!(output, vec!["9".to_owned()]);
        // @trace REQ-BAOJS-014 a getter-only property rejects a strict write
        // with TypeError and ignores a sloppy write.
        let output = run(
            "\"use strict\"; var o = { get x() { return 1; } }; try { o.x = 2; } catch (e) { console.log(e instanceof TypeError); }",
        )
        .expect("getter-only strict write must compile");
        assert_eq!(output, vec!["true".to_owned()]);
        let output = run("var o = { get x() { return 1; } }; o.x = 2; console.log(o.x);")
            .expect("sloppy getter-only write must compile");
        assert_eq!(output, vec!["1".to_owned()]);
    }

    #[test]
    fn class_accessor_instance_and_static() {
        // @trace REQ-BAOJS-014 class accessors (instance on the prototype,
        // static on the constructor function) lower through the same
        // accessor-definition natives and dispatch getters/setters with the
        // receiver.
        let output = run(
            "class C { constructor(v) { this._v = v; } get v() { return this._v; } set v(x) { this._v = x; } static get tag() { return this._t; } static set tag(x) { this._t = x; } } \
             var c = new C(1); console.log(c.v); c.v = 5; console.log(c.v); C.tag = 'X'; console.log(C.tag); console.log(C._t);",
        )
        .expect("class accessors must compile and execute");
        assert_eq!(
            output,
            vec![
                "1".to_owned(),
                "5".to_owned(),
                "X".to_owned(),
                "X".to_owned()
            ]
        );
    }

    #[test]
    fn for_of_destructuring_assignment_targets_execute() {
        // @trace REQ-BAOJS-014 for-of assignment head with a destructuring
        // target: array/object patterns, defaults, nested patterns, rest,
        // property-reference targets and elision all bind through the same
        // DestructuringAssignmentEvaluation as an assignment expression.
        let output = run("var x, y, z; for ([x, y, z] of [[1, 2, 3]]) { console.log(x, y, z); }")
            .expect("for-of array destructuring target must compile and execute");
        assert_eq!(output, vec!["1 2 3".to_owned()]);
        let output = run("var x; for ({ x } of [{ x: 7 }]) { console.log(x); }")
            .expect("for-of object destructuring target must compile and execute");
        assert_eq!(output, vec!["7".to_owned()]);
        let output = run("var x; var c = 0; for ([x = 12] of [[]]) { c++; } console.log(x, c);")
            .expect("for-of default initializer must compile and execute");
        assert_eq!(output, vec!["12 1".to_owned()]);
        let output =
            run("var x, y; for ([x, ...y] of [[1, 2, 3]]) { console.log(x, y.length, y[1]); }")
                .expect("for-of rest element must compile and execute");
        assert_eq!(output, vec!["1 2 3".to_owned()]);
        let output = run("var o = {}; for ([o.y] of [[4]]) { console.log(o.y); }")
            .expect("for-of property-reference target must compile and execute");
        assert_eq!(output, vec!["4".to_owned()]);
        let output = run("var x, y; for ([...[x, y]] of [[null]]) { console.log(x, y); }")
            .expect("for-of nested rest pattern must compile and execute");
        assert_eq!(output, vec!["null undefined".to_owned()]);
        let output = run(
            "var c = 0; for ([,] of [[]]) { c++; } for ({} of [{ x: 1 }]) { c++; } console.log(c);",
        )
        .expect("for-of elision and empty object pattern must compile and execute");
        assert_eq!(output, vec!["2".to_owned()]);
        // @trace REQ-BAOJS-014 sloppy-mode unresolvable assignment target: the
        // pattern store goes through SetGlobal, creating the global binding.
        let output = run("for ([unresolvableName] of [[]]) { } console.log(unresolvableName);")
            .expect("for-of sloppy unresolvable target must compile and execute");
        assert_eq!(output, vec!["undefined".to_owned()]);
    }

    #[test]
    fn function_constructor_creates_global_scoped_function() {
        // @trace REQ-BAOJS-014 the Function constructor builds a callable
        // function in global scope; sloppy bodies receive the global this and
        // strict bodies receive undefined.
        let output = run("var f = Function('return typeof this;'); console.log(f());")
            .expect("sloppy Function constructor must compile and execute");
        assert_eq!(output, vec!["object".to_owned()]);
        let output =
            run("var f = Function('\"use strict\"; return typeof this;'); console.log(f());")
                .expect("strict Function constructor must compile and execute");
        assert_eq!(output, vec!["undefined".to_owned()]);
        let output = run(
            "var f = Function('a', 'b', 'return a + b;'); console.log(f(2, 3)); console.log(f.length);",
        )
        .expect("parameterized Function constructor must compile and execute");
        assert_eq!(output, vec!["5".to_owned(), "2".to_owned()]);
        // The dynamic body is compiled in global scope: an enclosing
        // function's local binding is not visible from it.
        let output = run(
            "function g() { var y = 1; var f = Function('return typeof y;'); return f(); } console.log(g());",
        )
        .expect("Function constructor body must resolve global scope");
        assert_eq!(output, vec!["undefined".to_owned()]);
        let output = run("var f = Function('return 1;'); console.log(f.name);")
            .expect("Function constructor name property must be anonymous");
        assert_eq!(output, vec!["anonymous".to_owned()]);
        // @trace REQ-BAOJS-014 a strict dynamic function's own property set
        // must not include `caller`/`arguments` in for-in (the strict poison
        // properties are absent from enumeration).
        let output = run(
            "var foo = Function(\"'use strict';\"); var ok = true; for (var k in foo) { if (k === 'caller' || k === 'arguments') { ok = false; } } console.log(ok);",
        )
        .expect("for-in over a Function-constructed function must compile");
        assert_eq!(output, vec!["true".to_owned()]);
    }

    #[test]
    fn for_init_var_pattern_hoists_bindings() {
        // @trace REQ-PURE-015 `for (var [x, y, z] = …; …)` must hoist the
        // pattern-bound names; before the fix they resolved as globals and
        // strict reads raised ReferenceError.
        let output = run("for (var [x, y, z] = [1, 2, 3]; ; ) { break; } console.log(x + y + z);")
            .expect("for-init var pattern must compile and execute");
        assert_eq!(output, vec!["6".to_owned()]);
    }

    #[test]
    fn update_expression_preserves_bigint() {
        // @trace REQ-PURE-015 UpdateExpression uses ToNumeric, so `x++` on a
        // BigInt adds `1n` instead of going through the BigInt-rejecting
        // ToNumber (Unary Plus).
        let output = run("var x = 0n; console.log(x++); console.log(x);")
            .expect("bigint postfix increment must compile and execute");
        assert_eq!(output, vec!["0".to_owned(), "1".to_owned()]);
        let output = run("var o = { y: 2n }; o.y--; console.log(o.y);")
            .expect("bigint member decrement must compile and execute");
        assert_eq!(output, vec!["1".to_owned()]);
        let output = run("var n = 1; console.log(n++); console.log(n);")
            .expect("number increment stays spec-correct");
        assert_eq!(output, vec!["1".to_owned(), "2".to_owned()]);
    }

    #[test]
    fn anonymous_function_named_evaluation() {
        // @trace REQ-PURE-015 SetFunctionName for assignment targets and
        // destructuring default initializers.
        let output = run("var fn; fn = function () {}; console.log(fn.name);")
            .expect("assignment NamedEvaluation must compile");
        assert_eq!(output, vec!["fn".to_owned()]);
        let output = run("var fn; [fn = function () {}] = []; console.log(fn.name);")
            .expect("destructuring default NamedEvaluation must compile");
        assert_eq!(output, vec!["fn".to_owned()]);
        let output = run("function f(a = function () {}) { return a.name; } console.log(f());")
            .expect("parameter default NamedEvaluation must compile");
        assert_eq!(output, vec!["a".to_owned()]);
    }

    #[test]
    fn function_length_is_expected_argument_count() {
        // @trace REQ-PURE-015 Function.length = ExpectedArgumentCount.
        let output =
            run("function af(...a) {} function bf(a, ...b) {} function cf(a, b = 1,) {} console.log(af.length + ',' + bf.length + ',' + cf.length);")
                .expect("function length must compile");
        assert_eq!(output, vec!["0,1,1".to_owned()]);
    }

    #[test]
    fn legacy_octal_escape_runs_in_sloppy_mode() {
        // @trace REQ-PURE-015 legacy octal escapes are valid (sloppy) string
        // escapes: `\0` is NUL and `\08` is NUL followed by literal `8`.
        let output = run("console.log('\\0'.length + ',' + '\\08'.length);")
            .expect("legacy octal escapes must compile and execute");
        assert_eq!(output, vec!["1,2".to_owned()]);
    }

    #[test]
    fn sloppy_function_name_binding_write_is_ignored() {
        // @trace REQ-PURE-015 CreateImmutableBinding(name, false): a sloppy
        // write to the function-name binding is silently ignored.
        let output = run(
            "var func = function f() { inner = function () { f = null; }; }; var inner; func(); inner(); console.log('ok');",
        )
        .expect("sloppy write to the self binding must be ignored, not throw");
        assert_eq!(output, vec!["ok".to_owned()]);
    }
}
