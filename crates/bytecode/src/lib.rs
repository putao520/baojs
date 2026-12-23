//! Register bytecode shared by the tier-0 interpreter and future JIT.
//! @trace REQ-PURE-013
//! @trace REQ-PURE-015 exception control flow (per-chunk handler table,
//! `Throw`/`TryPush`/`TryPop`) and object-model execution (`CallMethod`,
//! `Construct`, `InstanceOf`, `LoadThis`). The wire format is documented in
//! `BYTECODE.md`.

use std::io::{self, Cursor, Read};

pub type Register = u32;
pub type ConstantIndex = u32;

#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    Number(f64),
    String(Vec<u16>),
    Boolean(bool),
    Null,
    Undefined,
    /// @trace REQ-PURE-015 canonical limbs of a BigInt literal: the compiler
    /// parses the source literal (radix prefix `0x`/`0o`/`0b` with numeric
    /// separators stripped) into a `num-bigint` BigInt and stores its base-2^32
    /// limbs. The VM reconstructs the BigInt at `Const` time; the constant
    /// stays in the bytecode crate's type system without depending on
    /// `num-bigint`.
    BigInt(Vec<u32>),
}

/// @trace REQ-PURE-015 `cell` marks a binding that is stored in a shared
/// frame cell instead of directly in its register: a local captured by a
/// closure, or a parameter mapped by the `arguments` object. The VM creates
/// the cell at frame entry, routes `LoadReg`/`StoreReg`/`InitReg`/
/// `ResetLexical` through it, and hands `Rc` clones to closures.
#[derive(Clone, Debug)]
pub struct Local {
    pub slot: Register,
    pub mutable: bool,
    pub initially_initialized: bool,
    pub cell: bool,
}

/// Source positions index instructions, rather than byte offsets.
///
/// @trace REQ-PURE-015: `handlers` is the per-chunk exception-handler table.
/// A `TryPush { handler }` instruction pushes the referenced entry onto the
/// frame's runtime handler stack; `Throw` dispatches through that stack
/// (innermost active entry first), which makes nested `try` and re-entrant
/// `try` (for example inside a loop body) correct without static pc scanning.
/// Entries are emitted in source-nesting order (outer try first).
#[derive(Clone, Debug, Default)]
pub struct Chunk {
    pub instructions: Vec<Instruction>,
    pub constants: Vec<Constant>,
    pub lines: Vec<u32>,
    pub registers: u32,
    pub locals: Vec<Local>,
    pub parameters: u32,
    pub strict: bool,
    /// Exception handlers of this chunk, indexed by `TryPush { handler }`.
    /// Empty when the function contains no `try`.
    pub handlers: Vec<Handler>,
    /// @trace REQ-PURE-015 closure captures of this function, in
    /// `GetUpvalue`/`SetUpvalue` index order. `MakeFunction` reads each
    /// source from the creating frame: `Local(slot)` is that frame's cell for
    /// the captured binding, `Upvalue(index)` is a cell this frame itself
    /// captured, and `SelfValue` is the creating frame's function self
    /// binding. Empty for scripts and non-capturing functions.
    pub upvalues: Vec<UpvalueSource>,
    /// @trace REQ-PURE-015 the implicit `arguments` binding's register, when
    /// this function needs the arguments object. The VM builds it at frame
    /// entry, so a closure observing the binding sees the same object.
    pub arguments_slot: Option<Register>,
    /// @trace REQ-PURE-015 for a non-strict function that has the arguments
    /// object: parameter index -> register slot for Annex B mapping. Values
    /// live in the frame's parameter cells, so writes through either side are
    /// visible through the other. Empty in strict functions (no mapping).
    pub parameter_map: Vec<Option<Register>>,
    /// @trace REQ-PURE-015 whether a nested closure captures this function's
    /// self binding (`function g() { ... }`); the frame then materialises a
    /// self cell handed to those closures.
    pub self_capture: bool,
    /// @trace REQ-BAOJS-001 D2 async/await: true for async function bodies.
    /// The VM creates the function's promise at call time and settles it with
    /// the body's completion value or thrown exception; `Await` suspension
    /// points re-enter through the same state-machine dispatch chain a
    /// generator body uses (`is_async` chunks carry `generator_state_slot`).
    /// `false` for every ordinary function and for plain generator bodies.
    pub is_async: bool,
    /// @trace REQ-PURE-015 AC11 the register holding a generator function's
    /// state-machine state. `Some(slot)` marks the chunk as a generator body:
    /// the VM initialises the slot to `0` at frame entry, `Yield` records the
    /// next state in the frame, and a resume re-enters through the entry
    /// dispatch chain that branches on this slot. `None` for every ordinary
    /// function, so calling such a chunk can never produce a generator object.
    pub generator_state_slot: Option<Register>,
    /// @trace REQ-BAOJS-038 `true` for an arrow function chunk (ES2015+).
    /// Arrow functions are not constructible (no `[[Construct]]`, no
    /// `prototype` property), and their `this`/`new.target`/`arguments` are
    /// lexically inherited from the enclosing non-arrow function rather than
    /// bound from the call receiver. The VM plans arrow frames via
    /// `Vm::push_user_frame_meta` and `MakeFunction` builds them without a
    /// prototype object.
    pub is_arrow: bool,
    /// @trace REQ-BAOJS-038 arrow functions capture the creating frame's
    /// lexical `this`, `new.target` and `self` bindings. Each is `Some`
    /// (upvalue index) only when the arrow body references it; the VM installs
    /// them on the arrow frame and never rebinds them from the call receiver.
    pub arrow_this_upvalue: Option<u32>,
    pub arrow_new_target_upvalue: Option<u32>,
    pub arrow_self_upvalue: Option<u32>,
}

/// @trace REQ-PURE-015 where a closure's captured cell comes from at
/// closure-creation time (see `Chunk::upvalues`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpvalueSource {
    /// The creating frame's cell for its own binding at `slot`.
    Local(Register),
    /// The creating frame's own captured cell at `index`.
    Upvalue(u32),
    /// The creating frame's function self binding.
    SelfValue,
    /// @trace REQ-BAOJS-038 the creating frame's lexical `this` binding cell
    /// (ES2015 arrow functions have no own `this`; LoadThis in an arrow frame
    /// reads the captured cell so a stored arrow keeps the `this` of its
    /// creation site).
    This,
    /// @trace REQ-BAOJS-038 the creating frame's `new.target` binding cell
    /// (CreateArrowFunction evaluation captures the lexical `new.target`).
    NewTarget,
}

/// Encodes the upvalue source list (see `Chunk::upvalues`).
/// @trace REQ-PURE-015
pub fn encode_upvalues(upvalues: &[UpvalueSource]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let len = u32::try_from(upvalues.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many upvalues"))?;
    put(&mut out, len)?;
    for source in upvalues {
        match source {
            UpvalueSource::Local(slot) => {
                out.push(0);
                put(&mut out, *slot)?;
            }
            UpvalueSource::Upvalue(index) => {
                out.push(1);
                put(&mut out, *index)?;
            }
            UpvalueSource::SelfValue => out.push(2),
            // @trace REQ-BAOJS-038 arrow functions lexically inherit `this`,
            // `new.target` and `self` from the creating frame; they are
            // captured through synthetic upvalue sources so every arrow chunk
            // carries the same closure shape regardless of how deep the arrow
            // nesting is.
            UpvalueSource::This => out.push(3),
            UpvalueSource::NewTarget => out.push(4),
        }
    }
    Ok(out)
}

/// Decodes an upvalue source list. @trace REQ-PURE-015
pub fn decode_upvalues(bytes: &[u8]) -> Result<Vec<UpvalueSource>, DecodeError> {
    let mut input = Cursor::new(bytes);
    let mut sources = Vec::new();
    if bytes.is_empty() {
        return Ok(sources);
    }
    let count = get(&mut input)? as usize;
    if count > bytes.len().saturating_sub(input.position() as usize) {
        return Err(DecodeError::TooManyArguments);
    }
    for _ in 0..count {
        sources.push(match byte(&mut input)? {
            0 => UpvalueSource::Local(get(&mut input)?),
            1 => UpvalueSource::Upvalue(get(&mut input)?),
            2 => UpvalueSource::SelfValue,
            // @trace REQ-BAOJS-038 arrow lexical environment sources.
            3 => UpvalueSource::This,
            4 => UpvalueSource::NewTarget,
            tag => return Err(DecodeError::UnknownTag(tag)),
        });
    }
    Ok(sources)
}

/// One `try` region: the guarded instructions plus its landing pads.
/// @trace REQ-PURE-015
///
/// Landing-pad contract:
/// - On a matching throw the VM pops this handler, writes the thrown value
///   into `payload` and the number `1` (the `Throw` abrupt-completion code)
///   into `state`, then jumps to `catch` when present, else to `finally`.
/// - A `catch` pad starts with `StoreReg` binding the catch parameter (absent
///   for `catch {}`).
/// - A `finally` pad is entered with `state` already holding the completion
///   code (`0` normal, `1` throw, `2` return); `payload` holds the thrown
///   value or the pending return value. The pad ends with the
///   compiler-emitted dispatch that re-raises, returns, or falls through.
/// - `return` through a `finally` is lowered as `TryPop` + `Const state=2`
///   + `Move payload <- value` + `Jump` to the finally pad, so the pad runs
///   exactly once for every completion kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    /// Landing pad for `catch` (absolute instruction index).
    pub catch: Option<u32>,
    /// Landing pad for `finally` (absolute instruction index).
    pub finally: Option<u32>,
    /// Register receiving the abrupt-completion code (a number).
    pub state: Register,
    /// Register receiving the thrown value.
    pub payload: Register,
    /// @trace REQ-PURE-015 the register carrying the pending return value into
    /// the `finally` pad's RETURN path (the compiler's `retval` register).
    /// The VM arms it when a generator is resumed with `return(value)` while
    /// suspended inside a `try` with a `finally`.
    pub retval: Register,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    /// Function zero is the script entry point.
    pub functions: Vec<Chunk>,
}

macro_rules! byte_enum {
    ($name:ident { $($variant:ident = $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum $name { $($variant = $value),+ }
        impl TryFrom<u8> for $name {
            type Error = DecodeError;
            fn try_from(value: u8) -> Result<Self, Self::Error> {
                match value { $($value => Ok(Self::$variant),)+ other => Err(DecodeError::UnknownTag(other)) }
            }
        }
    };
}

byte_enum!(BinaryOp {
    Add = 0, Sub = 1, Mul = 2, Div = 3, Rem = 4, Pow = 5,
    BitAnd = 6, BitOr = 7, BitXor = 8, Shl = 9, Shr = 10, UShr = 11,
    StrictEq = 12, StrictNe = 13, Less = 14, LessEq = 15, Greater = 16, GreaterEq = 17,
    Equal = 18, NotEqual = 19
});
byte_enum!(UnaryOp { Plus = 0, Minus = 1, Not = 2, BitNot = 3, TypeOf = 4, Void = 5 });

/// Operands are register indices, constant indices or absolute instruction indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Instruction {
    Const {
        dst: Register,
        constant: ConstantIndex,
    },
    LoadReg {
        dst: Register,
        slot: Register,
    },
    StoreReg {
        slot: Register,
        src: Register,
    },
    InitReg {
        slot: Register,
        src: Register,
    },
    Move {
        dst: Register,
        src: Register,
    },
    Binary {
        dst: Register,
        op: BinaryOp,
        lhs: Register,
        rhs: Register,
    },
    Unary {
        dst: Register,
        op: UnaryOp,
        src: Register,
    },
    Jump {
        target: u32,
    },
    JumpIfFalse {
        condition: Register,
        target: u32,
    },
    JumpIfTrue {
        condition: Register,
        target: u32,
    },
    Call {
        dst: Register,
        function: Register,
        args: Vec<Register>,
    },
    Return {
        src: Register,
    },
    Pop {
        src: Register,
    },
    MakeFunction {
        dst: Register,
        function: u32,
    },
    GetGlobal {
        dst: Register,
        name: ConstantIndex,
    },
    SetGlobal {
        name: ConstantIndex,
        src: Register,
    },
    InitGlobal {
        name: ConstantIndex,
        src: Register,
    },
    GetGlobalOrUndefined {
        dst: Register,
        name: ConstantIndex,
    },
    TypeOfGlobal {
        dst: Register,
        name: ConstantIndex,
    },
    LoadSelf {
        dst: Register,
    },
    ReturnUndefined,
    NewObject {
        dst: Register,
    },
    NewArray {
        dst: Register,
        length: u32,
    },
    GetProp {
        dst: Register,
        object: Register,
        name: ConstantIndex,
    },
    SetProp {
        object: Register,
        name: ConstantIndex,
        src: Register,
    },
    GetElem {
        dst: Register,
        object: Register,
        key: Register,
    },
    SetElem {
        object: Register,
        key: Register,
        src: Register,
    },
    /// @trace REQ-BAOJS-038 ECMA-262 §7.3.6 `CreateDataProperty` (a literal's
    /// §13.2.5.5 `CreateDataPropertyOrThrow`): defines an own data property on
    /// `object` under the literal/explicit key `name` with the ordinary
    /// attributes `{ writable: true, enumerable: true, configurable: true }`.
    /// Never consults an inherited accessor: `[[DefineOwnProperty]]` does not
    /// walk the prototype chain, unlike `[[Set]]`, so a prototype setter is
    /// never invoked. Used by object-literal property definitions; `SetProp`
    /// stays the `[[Set]]` write of an assignment expression.
    DefineProp {
        object: Register,
        name: ConstantIndex,
        src: Register,
    },
    /// Computed-key counterpart of `DefineProp` (the key is already a property
    /// key value; its conversion is idempotent on a primitive key).
    DefineElem {
        object: Register,
        key: Register,
        src: Register,
    },
    /// Spec `ToPropertyKey` (§7.1.19) evaluated exactly at the point the
    /// specification performs it: converts `src` and writes the resulting
    /// property-key primitive (String or Symbol) into `dst`. It is emitted
    /// once per computed property reference, right after the key expression,
    /// so the ToPropertyKey conversions inside GetElem/SetElem (idempotent on
    /// a primitive key) never re-run the observable ToPrimitive/ToString
    /// side effects.
    ToPropertyKey {
        dst: Register,
        src: Register,
    },
    DefineGlobal {
        name: ConstantIndex,
        src: Register,
    },
    /// Re-enters a lexical scope. Every listed slot was declared by the scope
    /// that has just been entered, so the binding is fresh: it returns to the
    /// temporal dead zone until its initializer runs. The register is cleared
    /// to `undefined` at the same time, so no value from a previous entry can
    /// be observed through the slot; the tier-1 JIT can lower this to a plain
    /// flag write plus a constant store without changing observable
    /// behaviour.
    ResetLexical {
        slots: Vec<Register>,
    },
    /// Throws `src` as an exception. Dispatch walks the current frame's
    /// runtime handler stack; when no handler remains the frame is unwound and
    /// the exception propagates to the caller. @trace REQ-PURE-015
    Throw {
        src: Register,
    },
    /// Activates the chunk handler table entry named by `handler`. @trace
    /// REQ-PURE-015
    TryPush {
        handler: u32,
    },
    /// Deactivates the innermost active handler of the current frame. Emitted
    /// on every normal exit of a guarded region and on `return` routing.
    /// @trace REQ-PURE-015
    TryPop,
    /// Calls `function` with `this` bound to the value of the `this` register,
    /// implementing method-call receiver binding (`obj.m(...)`). @trace
    /// REQ-PURE-015
    CallMethod {
        dst: Register,
        function: Register,
        this: Register,
        args: Vec<Register>,
    },
    /// Constructs via `new`: creates the instance whose [[Prototype]] comes
    /// from `callee.prototype`, binds it as `this`, and uses the constructor's
    /// object result when one is returned. @trace REQ-PURE-015
    Construct {
        dst: Register,
        callee: Register,
        args: Vec<Register>,
    },
    /// `value instanceof ctor` over the [[Prototype]] chain. @trace
    /// REQ-PURE-015
    InstanceOf {
        dst: Register,
        value: Register,
        ctor: Register,
    },
    // ------------------------------------------------------------------
    // @trace REQ-BAOJS-005 class evaluation, REQ-BAOJS-006 delete operator.
    // ------------------------------------------------------------------
    /// `delete obj.name` / `delete obj[key]` (§13.5.1). Writes a boolean.
    /// `strict` is recorded at compile time: a failed deletion in strict code
    /// is the specified TypeError.
    DeleteProp {
        dst: Register,
        object: Register,
        name: ConstantIndex,
        strict: bool,
    },
    DeleteElem {
        dst: Register,
        object: Register,
        key: Register,
        strict: bool,
    },
    /// §14.6.13 step 11: builds a class `prototype` object. `parent` is the
    /// evaluated heritage (`undefined` for a base class). Base classes link to
    /// %Object.prototype%; a derived class links to `parent.prototype` (or
    /// null when the heritage evaluates to null, or %Object.prototype% when it
    /// is a non-object).
    ClassProto {
        dst: Register,
        parent: Register,
    },
    /// §14.6.13 steps 9-15: builds the branded class constructor function
    /// linked to `proto`, sets `proto.constructor`, sets [[ConstructorKind]]
    /// from `derived`, and links its [[Prototype]] to the parent constructor
    /// (`parent` register) or %Function.prototype%.
    ClassConstructor {
        dst: Register,
        function: u32,
        proto: Register,
        parent: Register,
        derived: bool,
    },
    /// §14.3.7 DefineMethod: builds a method/accessor function whose
    /// [[HomeObject]] is `home` (the class/object prototype or the class
    /// constructor for statics). No `prototype` property is created.
    MakeMethod {
        dst: Register,
        function: u32,
        home: Register,
    },
    /// §12.3.7.1 SuperCall: `super(args)` — constructs the superclass with the
    /// active frame's [[NewTarget]] and binds `this` (§8.1.1.3.1
    /// BindThisValue; a second call is the specified ReferenceError).
    SuperCall {
        dst: Register,
        args: Vec<Register>,
    },
    /// §14.6.13 step 15: the implicit derived constructor forwards its whole
    /// argument list to `super(...)`. `rest` holds the arguments array
    /// (`RestArgs` of the same frame); the superclass is constructed with its
    /// elements and `this` is bound to the result.
    SuperCallRest {
        dst: Register,
        rest: Register,
    },
    /// §12.3.7.3 `super.name`: Get(activeHomeObject.[[PrototypeOf]],
    /// name) with `this` as receiver.
    SuperProp {
        dst: Register,
        name: ConstantIndex,
    },
    /// Computed `super[key]`.
    SuperElem {
        dst: Register,
        key: Register,
    },
    /// §13.3.1 `new.target`: the active frame's [[NewTarget]] or `undefined`.
    LoadNewTarget {
        dst: Register,
    },
    /// Loads the frame's `this` value. @trace REQ-PURE-015
    LoadThis {
        dst: Register,
    },
    /// Replaces the shared cells of the listed captured bindings with fresh
    /// cells holding a copy of the current value. Emitted before a
    /// `for (let …)` increment so each iteration owns its environment
    /// (closures of that iteration keep the cell they captured while the
    /// increment runs on the next iteration's cell). @trace REQ-PURE-015
    FreshCell {
        slots: Vec<Register>,
    },
    /// Reads captured cell `index` of the current frame (a binding of an
    /// enclosing function); TDZ is enforced by the cell metadata.
    /// @trace REQ-PURE-015
    GetUpvalue {
        dst: Register,
        index: u32,
    },
    /// Writes captured cell `index` of the current frame; const/immutable and
    /// TDZ checks are enforced by the cell metadata. @trace REQ-PURE-015
    SetUpvalue {
        index: u32,
        src: Register,
    },
    // ------------------------------------------------------------------
    // @trace REQ-PURE-015 P2 semantics slice (iteration, parameter
    // initialisation, destructuring, function self-binding).
    //
    // Iteration contract: `for-in`/`for-of` are lowered against an eager
    // snapshot object produced by `OwnKeys`/`IterValues`. The engine has no
    // `Symbol.iterator` surface yet, so the snapshot *is* the iteration
    // source; the compiler then drives an explicit index register with the
    // ordinary `GetElem`/`Binary`/`Jump*` instructions, which keeps `break`,
    // `continue` and handler unwinding on the existing paths.
    // ------------------------------------------------------------------
    /// Materialises the own enumerable string keys of `source` as an array,
    /// in property order (array indices ascending, then insertion order).
    /// `for (k in src)` iterates this array. `null`/`undefined` produce an
    /// empty array (spec: no keys). @trace REQ-PURE-015
    OwnKeys {
        dst: Register,
        source: Register,
    },
    /// Materialises the iteration values of `source` as an array:
    /// array/arguments elements (holes included, as `undefined`), string code
    /// points, and — for ordinary objects — the own enumerable property
    /// values. A `null`/`undefined`/number/boolean `source` is a TypeError,
    /// matching the missing `[Symbol.iterator]`. @trace REQ-PURE-015
    IterValues {
        dst: Register,
        source: Register,
    },
    /// Reads parameter `index` of the current frame: the argument actually
    /// passed, or `undefined`. The compiler's parameter prologue consumes it.
    /// @trace REQ-PURE-015
    LoadArg {
        dst: Register,
        index: u32,
    },
    /// Writes the number of arguments actually passed to the current frame.
    /// @trace REQ-PURE-015
    ArgCount {
        dst: Register,
    },
    /// Builds an array from the actual arguments starting at `start`
    /// (the rest-parameter binding). @trace REQ-PURE-015
    RestArgs {
        dst: Register,
        start: u32,
    },
    /// Reads array-pattern element `index` of `source` with iterator
    /// semantics: an array/arguments element (holes are `undefined`), a
    /// string's code unit, or a TypeError when `source` has no array
    /// iterator. @trace REQ-PURE-015
    DestructureElem {
        dst: Register,
        source: Register,
        index: u32,
    },
    /// Copies `source[start..]` into a fresh array (array-pattern rest
    /// element). `source` must be an array or array-like object. @trace
    /// REQ-PURE-015
    ArrayRest {
        dst: Register,
        source: Register,
        start: u32,
    },
    /// Builds a fresh object from `source`'s own enumerable properties whose
    /// key is not listed in the `excluded` array (object-pattern rest
    /// element). @trace REQ-PURE-015
    ObjectRest {
        dst: Register,
        source: Register,
        excluded: Register,
    },
    /// Writes the named function expression's self binding. The binding is
    /// immutable: a strict-mode write is a TypeError, a sloppy-mode write is
    /// silently dropped (ECMA-262 14.1.2, CreateImmutableBinding). @trace
    /// REQ-PURE-015
    SetSelf {
        src: Register,
    },
    /// Jumps when `condition` is `null` or `undefined` (optional-chain
    /// short-circuit and `??=`). @trace REQ-PURE-015
    JumpIfNullish {
        condition: Register,
        target: u32,
    },
    /// Jumps when `condition` is `undefined` (default initialisers in
    /// parameters and destructuring patterns). @trace REQ-PURE-015
    JumpIfUndefined {
        condition: Register,
        target: u32,
    },
    // ------------------------------------------------------------------
    // @trace REQ-PURE-015 AC11 generator slice (D1): state-machine compiled
    // generators. `Yield` suspends the current frame with `value` as the
    // IteratorResult value and records `next_state` so the next `resume`
    // re-enters at the correct switch arm. `GeneratorCreate` wraps a user
    // function into a generator object whose [[Prototype]] is
    // %GeneratorPrototype%.
    // ------------------------------------------------------------------
    /// Suspends the current generator frame. `value` is written into `dst`
    /// as the yielded value; `next_state` is stored into the frame's
    /// `generator_state` field so the next resume jumps to the correct
    /// continuation point. The VM returns `Some(value)` from `run_to`
    /// without popping the frame. @trace REQ-PURE-015
    Yield {
        dst: Register,
        value: Register,
        next_state: u32,
    },
    /// Wraps the user function at chunk index `function` into a generator
    /// object. The resulting value has [[Prototype]] = %GeneratorPrototype%
    /// and carries the closure's captured upvalues. @trace REQ-PURE-015
    GeneratorCreate {
        dst: Register,
        function: u32,
    },
    /// @trace REQ-BAOJS-001 D2 await suspension point (§27.6.3 Await). Sits
    /// at the resume point of an `await` operand: suspends the async frame
    /// until the awaited promise settles, stores the fulfilled value (or
    /// re-raises the rejection) at the continuation, and records `next_state`
    /// so the resume re-enters through the entry dispatch chain. `dst` is the
    /// register that receives the settled value on resume.
    Await {
        dst: Register,
        value: Register,
        next_state: u32,
    },
    /// @trace REQ-BAOJS-002 §7.4.1 GetIterator: reads the well-known
    /// iterator method (this engine's `Symbol.iterator`) from `source` and
    /// calls it with `source` as receiver, writing the iterator object to
    /// `dst`. A source with no callable iterator method is a TypeError.
    GetIterator {
        dst: Register,
        source: Register,
    },
    /// @trace REQ-BAOJS-002 §7.4.2 IteratorStep: calls `iterator.next()` and
    /// writes the resulting IteratorResult object (`{ value, done }`) to
    /// `dst`. The caller reads `.done` and `.value` with ordinary GetProp.
    IteratorNext {
        dst: Register,
        iterator: Register,
    },
    /// @trace REQ-BAOJS-002 §7.4.6 IteratorClose: invokes `iterator.return()`
    /// when present (normal mode propagates its result/error; throw mode
    /// swallows its error so the original throw propagates). Absent method
    /// yields `undefined` in `dst`.
    IteratorClose {
        dst: Register,
        iterator: Register,
        throw_mode: bool,
    },
    /// @trace REQ-BAOJS-002 §7.4.3 GetAsyncIterator: reads
    /// `Symbol.asyncIterator` from `source`, falling back to a synchronous
    /// `Symbol.iterator` whose result is wrapped (`next()` → promise of the
    /// sync result). Writes the async iterator to `dst`; a source with neither
    /// method is a TypeError. Used by `for await (… of …)`.
    GetAsyncIterator {
        dst: Register,
        source: Register,
    },
    /// @trace REQ-BAOJS-002 §27.6.3.8 AsyncIteratorClose: invokes
    /// `iterator.return()` when present; after a successful call the VM itself
    /// awaits the returned value through its `AsyncSuspension` state machine
    /// and resumes the parked async frame (no separate `Await` instruction is
    /// emitted for the close). An absent method yields `undefined` without
    /// awaiting. `throw_mode` mirrors `IteratorClose`.
    AsyncIteratorClose {
        dst: Register,
        iterator: Register,
        throw_mode: bool,
    },
    // @trace REQ-BAOJS-038 ES2015+ arrow function / spread runtime seams.
    /// Appends the values produced by the iteration protocol (`GetIterator` —
    /// GetMethod(`@@iterator`), Call, Object check, cached `next` — then repeated
    /// `IteratorStep`/`IteratorValue`) onto the end of the array in `array`,
    /// starting at its current `length`. `dst` receives the new cursor value
    /// (the array's `length` after the append). No static cap: the number of
    /// appended elements is determined at run time.
    AppendIterable {
        dst: Register,
        array: Register,
        iterable: Register,
    },
    /// Calls `function` with no receiver (bare call) and an argument list
    /// produced from the array in `args` (every element in index order, from
    /// `0` to `length - 1`). Used by spread-argument call sites.
    CallSpread {
        dst: Register,
        function: Register,
        args: Register,
    },
    /// Calls method `function` with `this` bound to `this` and an argument
    /// list produced from the array in `args`. Used by spread-argument method
    /// calls (`obj.m(...a)`).
    CallMethodSpread {
        dst: Register,
        function: Register,
        this: Register,
        args: Register,
    },
    /// Constructs via `new` with an argument list produced from the array in
    /// `args`. Used by `new C(...a)`.
    ConstructSpread {
        dst: Register,
        callee: Register,
        args: Register,
    },
    /// ES2018 `CopyDataProperties(target, source)`: copies every own
    /// enumerable property (string and Symbol keys) of `source` onto `target`
    /// via `CreateDataPropertyOrThrow`-style writes; `null`/`undefined` source
    /// is a no-op. Used by object-literal spread (`{...x}`).
    CopyDataProperties {
        dst: Register,
        source: Register,
    },
}

#[derive(Debug)]
pub enum DecodeError {
    Io(io::Error),
    Leb128(leb128::read::Error),
    UnknownTag(u8),
    OperandOverflow,
    TooManyArguments,
    TooManyLexicalSlots,
    TooManyCellSlots,
}
impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "bytecode: {e}"),
            Self::Leb128(e) => write!(f, "invalid LEB128: {e}"),
            Self::UnknownTag(tag) => write!(f, "unknown bytecode tag {tag}"),
            Self::OperandOverflow => write!(f, "bytecode operand exceeds u32"),
            Self::TooManyArguments => write!(f, "argument count exceeds remaining input"),
            Self::TooManyLexicalSlots => write!(f, "lexical reset count exceeds remaining input"),
            Self::TooManyCellSlots => write!(f, "fresh cell count exceeds remaining input"),
        }
    }
}
impl std::error::Error for DecodeError {}
impl From<io::Error> for DecodeError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<leb128::read::Error> for DecodeError {
    fn from(e: leb128::read::Error) -> Self {
        Self::Leb128(e)
    }
}

fn put(out: &mut Vec<u8>, n: u32) -> io::Result<()> {
    leb128::write::unsigned(out, u64::from(n)).map(|_| ())
}
fn get(input: &mut Cursor<&[u8]>) -> Result<u32, DecodeError> {
    u32::try_from(leb128::read::unsigned(input)?).map_err(|_| DecodeError::OperandOverflow)
}
fn byte(input: &mut Cursor<&[u8]>) -> Result<u8, DecodeError> {
    let mut b = [0];
    input.read_exact(&mut b)?;
    Ok(b[0])
}

fn put_optional_target(out: &mut Vec<u8>, target: Option<u32>) -> io::Result<()> {
    match target {
        Some(target) => {
            out.push(1);
            put(out, target)
        }
        None => {
            out.push(0);
            Ok(())
        }
    }
}

fn get_optional_target(input: &mut Cursor<&[u8]>) -> Result<Option<u32>, DecodeError> {
    match byte(input)? {
        0 => Ok(None),
        1 => Ok(Some(get(input)?)),
        other => Err(DecodeError::UnknownTag(other)),
    }
}

/// Encodes the handler table entry list (see `Chunk::handlers`).
/// @trace REQ-PURE-015
pub fn encode_handlers(handlers: &[Handler]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let len = u32::try_from(handlers.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many handlers"))?;
    put(&mut out, len)?;
    for handler in handlers {
        put_optional_target(&mut out, handler.catch)?;
        put_optional_target(&mut out, handler.finally)?;
        put(&mut out, handler.state)?;
        put(&mut out, handler.payload)?;
        put(&mut out, handler.retval)?;
    }
    Ok(out)
}

/// Decodes a handler table entry list. @trace REQ-PURE-015
pub fn decode_handlers(bytes: &[u8]) -> Result<Vec<Handler>, DecodeError> {
    let mut input = Cursor::new(bytes);
    let mut handlers = Vec::new();
    if bytes.is_empty() {
        return Ok(handlers);
    }
    let count = get(&mut input)? as usize;
    if count > bytes.len().saturating_sub(input.position() as usize) {
        return Err(DecodeError::TooManyArguments);
    }
    for _ in 0..count {
        handlers.push(Handler {
            catch: get_optional_target(&mut input)?,
            finally: get_optional_target(&mut input)?,
            state: get(&mut input)?,
            payload: get(&mut input)?,
            retval: get(&mut input)?,
        });
    }
    Ok(handlers)
}

/// Encodes an instruction stream using unsigned DWARF LEB128 operands.
pub fn encode(instructions: &[Instruction]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for instruction in instructions {
        match instruction {
            Instruction::Const { dst, constant } => {
                out.push(0);
                put(&mut out, *dst)?;
                put(&mut out, *constant)?;
            }
            Instruction::LoadReg { dst, slot } => {
                out.push(1);
                put(&mut out, *dst)?;
                put(&mut out, *slot)?;
            }
            Instruction::StoreReg { slot, src } => {
                out.push(2);
                put(&mut out, *slot)?;
                put(&mut out, *src)?;
            }
            Instruction::InitReg { slot, src } => {
                out.push(3);
                put(&mut out, *slot)?;
                put(&mut out, *src)?;
            }
            Instruction::Move { dst, src } => {
                out.push(4);
                put(&mut out, *dst)?;
                put(&mut out, *src)?;
            }
            Instruction::Binary { dst, op, lhs, rhs } => {
                out.push(5);
                put(&mut out, *dst)?;
                out.push(*op as u8);
                put(&mut out, *lhs)?;
                put(&mut out, *rhs)?;
            }
            Instruction::Unary { dst, op, src } => {
                out.push(6);
                put(&mut out, *dst)?;
                out.push(*op as u8);
                put(&mut out, *src)?;
            }
            Instruction::Jump { target } => {
                out.push(7);
                put(&mut out, *target)?;
            }
            Instruction::JumpIfFalse { condition, target } => {
                out.push(8);
                put(&mut out, *condition)?;
                put(&mut out, *target)?;
            }
            Instruction::JumpIfTrue { condition, target } => {
                out.push(9);
                put(&mut out, *condition)?;
                put(&mut out, *target)?;
            }
            Instruction::Call {
                dst,
                function,
                args,
            } => {
                out.push(10);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
                put_argument_list(&mut out, args)?;
            }
            Instruction::Return { src } => {
                out.push(11);
                put(&mut out, *src)?;
            }
            Instruction::Pop { src } => {
                out.push(12);
                put(&mut out, *src)?;
            }
            Instruction::MakeFunction { dst, function } => {
                out.push(13);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
            }
            Instruction::GetGlobal { dst, name } => {
                out.push(14);
                put(&mut out, *dst)?;
                put(&mut out, *name)?;
            }
            Instruction::SetGlobal { name, src } => {
                out.push(15);
                put(&mut out, *name)?;
                put(&mut out, *src)?;
            }
            Instruction::InitGlobal { name, src } => {
                out.push(16);
                put(&mut out, *name)?;
                put(&mut out, *src)?;
            }
            Instruction::GetGlobalOrUndefined { dst, name } => {
                out.push(17);
                put(&mut out, *dst)?;
                put(&mut out, *name)?;
            }
            Instruction::TypeOfGlobal { dst, name } => {
                out.push(18);
                put(&mut out, *dst)?;
                put(&mut out, *name)?;
            }
            Instruction::LoadSelf { dst } => {
                out.push(19);
                put(&mut out, *dst)?;
            }
            Instruction::ReturnUndefined => out.push(20),
            Instruction::NewObject { dst } => {
                out.push(21);
                put(&mut out, *dst)?;
            }
            Instruction::NewArray { dst, length } => {
                out.push(22);
                put(&mut out, *dst)?;
                put(&mut out, *length)?;
            }
            Instruction::GetProp { dst, object, name } => {
                out.push(23);
                put(&mut out, *dst)?;
                put(&mut out, *object)?;
                put(&mut out, *name)?;
            }
            Instruction::SetProp { object, name, src } => {
                out.push(24);
                put(&mut out, *object)?;
                put(&mut out, *name)?;
                put(&mut out, *src)?;
            }
            Instruction::GetElem { dst, object, key } => {
                out.push(25);
                put(&mut out, *dst)?;
                put(&mut out, *object)?;
                put(&mut out, *key)?;
            }
            Instruction::SetElem { object, key, src } => {
                out.push(26);
                put(&mut out, *object)?;
                put(&mut out, *key)?;
                put(&mut out, *src)?;
            }
            Instruction::DefineGlobal { name, src } => {
                out.push(27);
                put(&mut out, *name)?;
                put(&mut out, *src)?;
            }
            Instruction::ResetLexical { slots } => {
                out.push(28);
                let len = u32::try_from(slots.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "too many lexical slots")
                })?;
                put(&mut out, len)?;
                for slot in slots {
                    put(&mut out, *slot)?;
                }
            }
            // @trace REQ-PURE-015 tags 29..=35
            Instruction::Throw { src } => {
                out.push(29);
                put(&mut out, *src)?;
            }
            Instruction::TryPush { handler } => {
                out.push(30);
                put(&mut out, *handler)?;
            }
            Instruction::TryPop => out.push(31),
            Instruction::CallMethod {
                dst,
                function,
                this,
                args,
            } => {
                out.push(32);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
                put(&mut out, *this)?;
                put_argument_list(&mut out, args)?;
            }
            Instruction::Construct { dst, callee, args } => {
                out.push(33);
                put(&mut out, *dst)?;
                put(&mut out, *callee)?;
                put_argument_list(&mut out, args)?;
            }
            Instruction::InstanceOf { dst, value, ctor } => {
                out.push(34);
                put(&mut out, *dst)?;
                put(&mut out, *value)?;
                put(&mut out, *ctor)?;
            }
            Instruction::LoadThis { dst } => {
                out.push(35);
                put(&mut out, *dst)?;
            }
            // @trace REQ-PURE-015 closure capture tags 36..=38
            Instruction::FreshCell { slots } => {
                out.push(36);
                let len = u32::try_from(slots.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "too many fresh cell slots")
                })?;
                put(&mut out, len)?;
                for slot in slots {
                    put(&mut out, *slot)?;
                }
            }
            Instruction::GetUpvalue { dst, index } => {
                out.push(37);
                put(&mut out, *dst)?;
                put(&mut out, *index)?;
            }
            Instruction::SetUpvalue { index, src } => {
                out.push(38);
                put(&mut out, *index)?;
                put(&mut out, *src)?;
            }
            // @trace REQ-PURE-015 P2 semantics slice tags 39..=46
            Instruction::OwnKeys { dst, source } => {
                out.push(39);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
            }
            Instruction::IterValues { dst, source } => {
                out.push(40);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
            }
            Instruction::LoadArg { dst, index } => {
                out.push(41);
                put(&mut out, *dst)?;
                put(&mut out, *index)?;
            }
            Instruction::ArgCount { dst } => {
                out.push(42);
                put(&mut out, *dst)?;
            }
            Instruction::RestArgs { dst, start } => {
                out.push(43);
                put(&mut out, *dst)?;
                put(&mut out, *start)?;
            }
            Instruction::DestructureElem { dst, source, index } => {
                out.push(44);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
                put(&mut out, *index)?;
            }
            Instruction::ArrayRest { dst, source, start } => {
                out.push(45);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
                put(&mut out, *start)?;
            }
            Instruction::ObjectRest {
                dst,
                source,
                excluded,
            } => {
                out.push(46);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
                put(&mut out, *excluded)?;
            }
            Instruction::SetSelf { src } => {
                out.push(47);
                put(&mut out, *src)?;
            }
            Instruction::JumpIfNullish { condition, target } => {
                out.push(48);
                put(&mut out, *condition)?;
                put(&mut out, *target)?;
            }
            Instruction::JumpIfUndefined { condition, target } => {
                out.push(49);
                put(&mut out, *condition)?;
                put(&mut out, *target)?;
            }
            // @trace REQ-PURE-015 AC11 generator instructions.
            Instruction::Yield {
                dst,
                value,
                next_state,
            } => {
                out.push(50);
                put(&mut out, *dst)?;
                put(&mut out, *value)?;
                put(&mut out, *next_state)?;
            }
            // @trace REQ-PURE-015 AC11 generator object creation. Tag 51 was
            // missing from the encoder (5.1 residual): decode accepted it but
            // no instruction stream could ever carry it, so roundtrip tests
            // that included GeneratorCreate would have failed at encode time.
            Instruction::GeneratorCreate { dst, function } => {
                out.push(51);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
            }
            Instruction::Await {
                dst,
                value,
                next_state,
            } => {
                out.push(52);
                put(&mut out, *dst)?;
                put(&mut out, *value)?;
                put(&mut out, *next_state)?;
            }
            // @trace REQ-BAOJS-002 §7.4 iteration protocol instructions.
            Instruction::GetIterator { dst, source } => {
                out.push(53);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
            }
            Instruction::IteratorNext { dst, iterator } => {
                out.push(54);
                put(&mut out, *dst)?;
                put(&mut out, *iterator)?;
            }
            Instruction::IteratorClose {
                dst,
                iterator,
                throw_mode,
            } => {
                out.push(55);
                put(&mut out, *dst)?;
                put(&mut out, *iterator)?;
                out.push(*throw_mode as u8);
            }
            // @trace REQ-BAOJS-002 async iteration (for-await-of).
            Instruction::GetAsyncIterator { dst, source } => {
                out.push(56);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
            }
            Instruction::AsyncIteratorClose {
                dst,
                iterator,
                throw_mode,
            } => {
                out.push(57);
                put(&mut out, *dst)?;
                put(&mut out, *iterator)?;
                out.push(*throw_mode as u8);
            }
            // @trace REQ-BAOJS-005/REQ-BAOJS-006 tags 58..=66.
            Instruction::DeleteProp {
                dst,
                object,
                name,
                strict,
            } => {
                out.push(58);
                put(&mut out, *dst)?;
                put(&mut out, *object)?;
                put(&mut out, *name)?;
                out.push(*strict as u8);
            }
            Instruction::DeleteElem {
                dst,
                object,
                key,
                strict,
            } => {
                out.push(59);
                put(&mut out, *dst)?;
                put(&mut out, *object)?;
                put(&mut out, *key)?;
                out.push(*strict as u8);
            }
            Instruction::ClassProto { dst, parent } => {
                out.push(60);
                put(&mut out, *dst)?;
                put(&mut out, *parent)?;
            }
            Instruction::ClassConstructor {
                dst,
                function,
                proto,
                parent,
                derived,
            } => {
                out.push(61);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
                put(&mut out, *proto)?;
                put(&mut out, *parent)?;
                out.push(*derived as u8);
            }
            Instruction::MakeMethod {
                dst,
                function,
                home,
            } => {
                out.push(62);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
                put(&mut out, *home)?;
            }
            Instruction::SuperCall { dst, args } => {
                out.push(63);
                put(&mut out, *dst)?;
                put_argument_list(&mut out, args)?;
            }
            Instruction::SuperProp { dst, name } => {
                out.push(64);
                put(&mut out, *dst)?;
                put(&mut out, *name)?;
            }
            Instruction::SuperElem { dst, key } => {
                out.push(65);
                put(&mut out, *dst)?;
                put(&mut out, *key)?;
            }
            Instruction::LoadNewTarget { dst } => {
                out.push(66);
                put(&mut out, *dst)?;
            }
            Instruction::SuperCallRest { dst, rest } => {
                out.push(67);
                put(&mut out, *dst)?;
                put(&mut out, *rest)?;
            }
            // @trace REQ-PURE-015 explicit ToPropertyKey evaluation point.
            Instruction::ToPropertyKey { dst, src } => {
                out.push(68);
                put(&mut out, *dst)?;
                put(&mut out, *src)?;
            }
            // @trace REQ-BAOJS-038 arrow function / spread instructions.
            Instruction::AppendIterable {
                dst,
                array,
                iterable,
            } => {
                out.push(69);
                put(&mut out, *dst)?;
                put(&mut out, *array)?;
                put(&mut out, *iterable)?;
            }
            Instruction::CallSpread {
                dst,
                function,
                args,
            } => {
                out.push(70);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
                put(&mut out, *args)?;
            }
            Instruction::CallMethodSpread {
                dst,
                function,
                this,
                args,
            } => {
                out.push(71);
                put(&mut out, *dst)?;
                put(&mut out, *function)?;
                put(&mut out, *this)?;
                put(&mut out, *args)?;
            }
            Instruction::ConstructSpread { dst, callee, args } => {
                out.push(72);
                put(&mut out, *dst)?;
                put(&mut out, *callee)?;
                put(&mut out, *args)?;
            }
            Instruction::CopyDataProperties { dst, source } => {
                out.push(73);
                put(&mut out, *dst)?;
                put(&mut out, *source)?;
            }
            // @trace REQ-BAOJS-038 CreateDataProperty literal-definition
            // instructions (tags 74..=75).
            Instruction::DefineProp { object, name, src } => {
                out.push(74);
                put(&mut out, *object)?;
                put(&mut out, *name)?;
                put(&mut out, *src)?;
            }
            Instruction::DefineElem { object, key, src } => {
                out.push(75);
                put(&mut out, *object)?;
                put(&mut out, *key)?;
                put(&mut out, *src)?;
            }
        }
    }
    Ok(out)
}

fn put_argument_list(out: &mut Vec<u8>, args: &[Register]) -> io::Result<()> {
    let len = u32::try_from(args.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many arguments"))?;
    put(out, len)?;
    for arg in args {
        put(out, *arg)?;
    }
    Ok(())
}

fn get_argument_list(
    input: &mut Cursor<&[u8]>,
    remaining: usize,
) -> Result<Vec<Register>, DecodeError> {
    let count = get(input)? as usize;
    if count > remaining.saturating_sub(input.position() as usize) {
        return Err(DecodeError::TooManyArguments);
    }
    let mut args = Vec::with_capacity(count);
    for _ in 0..count {
        args.push(get(input)?);
    }
    Ok(args)
}

/// Decodes a complete stream; invalid opcodes, truncated data and overflow are errors.
pub fn decode(bytes: &[u8]) -> Result<Vec<Instruction>, DecodeError> {
    let mut input = Cursor::new(bytes);
    let mut instructions = Vec::new();
    while (input.position() as usize) < bytes.len() {
        let instruction = match byte(&mut input)? {
            0 => Instruction::Const {
                dst: get(&mut input)?,
                constant: get(&mut input)?,
            },
            1 => Instruction::LoadReg {
                dst: get(&mut input)?,
                slot: get(&mut input)?,
            },
            2 => Instruction::StoreReg {
                slot: get(&mut input)?,
                src: get(&mut input)?,
            },
            3 => Instruction::InitReg {
                slot: get(&mut input)?,
                src: get(&mut input)?,
            },
            4 => Instruction::Move {
                dst: get(&mut input)?,
                src: get(&mut input)?,
            },
            5 => Instruction::Binary {
                dst: get(&mut input)?,
                op: byte(&mut input)?.try_into()?,
                lhs: get(&mut input)?,
                rhs: get(&mut input)?,
            },
            6 => Instruction::Unary {
                dst: get(&mut input)?,
                op: byte(&mut input)?.try_into()?,
                src: get(&mut input)?,
            },
            7 => Instruction::Jump {
                target: get(&mut input)?,
            },
            8 => Instruction::JumpIfFalse {
                condition: get(&mut input)?,
                target: get(&mut input)?,
            },
            9 => Instruction::JumpIfTrue {
                condition: get(&mut input)?,
                target: get(&mut input)?,
            },
            10 => {
                let dst = get(&mut input)?;
                let function = get(&mut input)?;
                let args = get_argument_list(&mut input, bytes.len())?;
                Instruction::Call {
                    dst,
                    function,
                    args,
                }
            }
            11 => Instruction::Return {
                src: get(&mut input)?,
            },
            12 => Instruction::Pop {
                src: get(&mut input)?,
            },
            13 => Instruction::MakeFunction {
                dst: get(&mut input)?,
                function: get(&mut input)?,
            },
            14 => Instruction::GetGlobal {
                dst: get(&mut input)?,
                name: get(&mut input)?,
            },
            15 => Instruction::SetGlobal {
                name: get(&mut input)?,
                src: get(&mut input)?,
            },
            16 => Instruction::InitGlobal {
                name: get(&mut input)?,
                src: get(&mut input)?,
            },
            17 => Instruction::GetGlobalOrUndefined {
                dst: get(&mut input)?,
                name: get(&mut input)?,
            },
            18 => Instruction::TypeOfGlobal {
                dst: get(&mut input)?,
                name: get(&mut input)?,
            },
            19 => Instruction::LoadSelf {
                dst: get(&mut input)?,
            },
            20 => Instruction::ReturnUndefined,
            21 => Instruction::NewObject {
                dst: get(&mut input)?,
            },
            22 => Instruction::NewArray {
                dst: get(&mut input)?,
                length: get(&mut input)?,
            },
            23 => Instruction::GetProp {
                dst: get(&mut input)?,
                object: get(&mut input)?,
                name: get(&mut input)?,
            },
            24 => Instruction::SetProp {
                object: get(&mut input)?,
                name: get(&mut input)?,
                src: get(&mut input)?,
            },
            25 => Instruction::GetElem {
                dst: get(&mut input)?,
                object: get(&mut input)?,
                key: get(&mut input)?,
            },
            26 => Instruction::SetElem {
                object: get(&mut input)?,
                key: get(&mut input)?,
                src: get(&mut input)?,
            },
            27 => Instruction::DefineGlobal {
                name: get(&mut input)?,
                src: get(&mut input)?,
            },
            28 => {
                let count = get(&mut input)? as usize;
                if count > bytes.len().saturating_sub(input.position() as usize) {
                    return Err(DecodeError::TooManyLexicalSlots);
                }
                let mut slots = Vec::with_capacity(count);
                for _ in 0..count {
                    slots.push(get(&mut input)?);
                }
                Instruction::ResetLexical { slots }
            }
            // @trace REQ-PURE-015 tags 29..=35
            29 => Instruction::Throw {
                src: get(&mut input)?,
            },
            30 => Instruction::TryPush {
                handler: get(&mut input)?,
            },
            31 => Instruction::TryPop,
            32 => {
                let dst = get(&mut input)?;
                let function = get(&mut input)?;
                let this = get(&mut input)?;
                let args = get_argument_list(&mut input, bytes.len())?;
                Instruction::CallMethod {
                    dst,
                    function,
                    this,
                    args,
                }
            }
            33 => {
                let dst = get(&mut input)?;
                let callee = get(&mut input)?;
                let args = get_argument_list(&mut input, bytes.len())?;
                Instruction::Construct { dst, callee, args }
            }
            34 => Instruction::InstanceOf {
                dst: get(&mut input)?,
                value: get(&mut input)?,
                ctor: get(&mut input)?,
            },
            35 => Instruction::LoadThis {
                dst: get(&mut input)?,
            },
            // @trace REQ-PURE-015 closure capture tags 36..=38
            36 => {
                let count = get(&mut input)? as usize;
                if count > bytes.len().saturating_sub(input.position() as usize) {
                    return Err(DecodeError::TooManyCellSlots);
                }
                let mut slots = Vec::with_capacity(count);
                for _ in 0..count {
                    slots.push(get(&mut input)?);
                }
                Instruction::FreshCell { slots }
            }
            37 => Instruction::GetUpvalue {
                dst: get(&mut input)?,
                index: get(&mut input)?,
            },
            38 => Instruction::SetUpvalue {
                index: get(&mut input)?,
                src: get(&mut input)?,
            },
            39 => Instruction::OwnKeys {
                dst: get(&mut input)?,
                source: get(&mut input)?,
            },
            40 => Instruction::IterValues {
                dst: get(&mut input)?,
                source: get(&mut input)?,
            },
            41 => Instruction::LoadArg {
                dst: get(&mut input)?,
                index: get(&mut input)?,
            },
            42 => Instruction::ArgCount {
                dst: get(&mut input)?,
            },
            43 => Instruction::RestArgs {
                dst: get(&mut input)?,
                start: get(&mut input)?,
            },
            44 => Instruction::DestructureElem {
                dst: get(&mut input)?,
                source: get(&mut input)?,
                index: get(&mut input)?,
            },
            45 => Instruction::ArrayRest {
                dst: get(&mut input)?,
                source: get(&mut input)?,
                start: get(&mut input)?,
            },
            46 => Instruction::ObjectRest {
                dst: get(&mut input)?,
                source: get(&mut input)?,
                excluded: get(&mut input)?,
            },
            47 => Instruction::SetSelf {
                src: get(&mut input)?,
            },
            48 => Instruction::JumpIfNullish {
                condition: get(&mut input)?,
                target: get(&mut input)?,
            },
            49 => Instruction::JumpIfUndefined {
                condition: get(&mut input)?,
                target: get(&mut input)?,
            },
            // @trace REQ-PURE-015 AC11 generator instructions.
            50 => Instruction::Yield {
                dst: get(&mut input)?,
                value: get(&mut input)?,
                next_state: get(&mut input)?,
            },
            51 => Instruction::GeneratorCreate {
                dst: get(&mut input)?,
                function: get(&mut input)?,
            },
            // @trace REQ-BAOJS-001 D2 await suspension point.
            52 => Instruction::Await {
                dst: get(&mut input)?,
                value: get(&mut input)?,
                next_state: get(&mut input)?,
            },
            // @trace REQ-BAOJS-002 §7.4 iteration protocol instructions.
            53 => Instruction::GetIterator {
                dst: get(&mut input)?,
                source: get(&mut input)?,
            },
            54 => Instruction::IteratorNext {
                dst: get(&mut input)?,
                iterator: get(&mut input)?,
            },
            55 => Instruction::IteratorClose {
                dst: get(&mut input)?,
                iterator: get(&mut input)?,
                throw_mode: byte(&mut input)? != 0,
            },
            // @trace REQ-BAOJS-002 async iteration (for-await-of).
            56 => Instruction::GetAsyncIterator {
                dst: get(&mut input)?,
                source: get(&mut input)?,
            },
            57 => Instruction::AsyncIteratorClose {
                dst: get(&mut input)?,
                iterator: get(&mut input)?,
                throw_mode: byte(&mut input)? != 0,
            },
            // @trace REQ-BAOJS-005/REQ-BAOJS-006 tags 58..=66.
            58 => Instruction::DeleteProp {
                dst: get(&mut input)?,
                object: get(&mut input)?,
                name: get(&mut input)?,
                strict: byte(&mut input)? != 0,
            },
            59 => Instruction::DeleteElem {
                dst: get(&mut input)?,
                object: get(&mut input)?,
                key: get(&mut input)?,
                strict: byte(&mut input)? != 0,
            },
            60 => Instruction::ClassProto {
                dst: get(&mut input)?,
                parent: get(&mut input)?,
            },
            61 => Instruction::ClassConstructor {
                dst: get(&mut input)?,
                function: get(&mut input)?,
                proto: get(&mut input)?,
                parent: get(&mut input)?,
                derived: byte(&mut input)? != 0,
            },
            62 => Instruction::MakeMethod {
                dst: get(&mut input)?,
                function: get(&mut input)?,
                home: get(&mut input)?,
            },
            63 => {
                let dst = get(&mut input)?;
                let args = get_argument_list(&mut input, bytes.len())?;
                Instruction::SuperCall { dst, args }
            }
            64 => Instruction::SuperProp {
                dst: get(&mut input)?,
                name: get(&mut input)?,
            },
            65 => Instruction::SuperElem {
                dst: get(&mut input)?,
                key: get(&mut input)?,
            },
            66 => Instruction::LoadNewTarget {
                dst: get(&mut input)?,
            },
            67 => Instruction::SuperCallRest {
                dst: get(&mut input)?,
                rest: get(&mut input)?,
            },
            // @trace REQ-PURE-015 explicit ToPropertyKey evaluation point.
            68 => Instruction::ToPropertyKey {
                dst: get(&mut input)?,
                src: get(&mut input)?,
            },
            // @trace REQ-BAOJS-038 arrow function / spread instructions.
            69 => Instruction::AppendIterable {
                dst: get(&mut input)?,
                array: get(&mut input)?,
                iterable: get(&mut input)?,
            },
            70 => Instruction::CallSpread {
                dst: get(&mut input)?,
                function: get(&mut input)?,
                args: get(&mut input)?,
            },
            71 => Instruction::CallMethodSpread {
                dst: get(&mut input)?,
                function: get(&mut input)?,
                this: get(&mut input)?,
                args: get(&mut input)?,
            },
            72 => Instruction::ConstructSpread {
                dst: get(&mut input)?,
                callee: get(&mut input)?,
                args: get(&mut input)?,
            },
            73 => Instruction::CopyDataProperties {
                dst: get(&mut input)?,
                source: get(&mut input)?,
            },
            // @trace REQ-BAOJS-038 CreateDataProperty literal-definition
            // instructions (tags 74..=75).
            74 => Instruction::DefineProp {
                object: get(&mut input)?,
                name: get(&mut input)?,
                src: get(&mut input)?,
            },
            75 => Instruction::DefineElem {
                object: get(&mut input)?,
                key: get(&mut input)?,
                src: get(&mut input)?,
            },
            tag => return Err(DecodeError::UnknownTag(tag)),
        };
        instructions.push(instruction);
    }
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leb128_instruction_roundtrip() {
        let input = vec![
            Instruction::Const {
                dst: 128,
                constant: 624485,
            },
            Instruction::Call {
                dst: 2,
                function: 3,
                args: vec![0, 127, 128],
            },
            Instruction::Return { src: 2 },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(&bytes[..7], &[0, 0x80, 1, 0xe5, 0x8e, 0x26, 10]);
        assert_eq!(decode(&bytes).unwrap(), input);
    }
    #[test]
    fn object_and_global_instructions_roundtrip() {
        let input = vec![
            Instruction::NewObject { dst: 0 },
            Instruction::NewArray {
                dst: 1,
                length: 300,
            },
            Instruction::SetProp {
                object: 0,
                name: 2,
                src: 1,
            },
            Instruction::GetElem {
                dst: 3,
                object: 1,
                key: 4,
            },
            Instruction::SetElem {
                object: 1,
                key: 4,
                src: 3,
            },
            Instruction::GetGlobalOrUndefined { dst: 5, name: 2 },
            Instruction::TypeOfGlobal { dst: 6, name: 2 },
            Instruction::LoadSelf { dst: 7 },
            Instruction::ReturnUndefined,
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
    }

    #[test]
    fn malformed_stream_rejected() {
        assert!(decode(&[255]).is_err());
        assert!(decode(&[0, 0x80]).is_err());
        assert!(decode(&[10, 0, 0, 2, 0]).is_err());
        assert!(decode(&[28]).is_err());
    }

    #[test]
    fn every_instruction_roundtrips_in_one_stream() {
        let input = vec![
            Instruction::Const {
                dst: 1,
                constant: 2,
            },
            Instruction::LoadReg { dst: 3, slot: 4 },
            Instruction::StoreReg { slot: 5, src: 6 },
            Instruction::InitReg { slot: 7, src: 8 },
            Instruction::Move { dst: 9, src: 10 },
            Instruction::Binary {
                dst: 11,
                op: BinaryOp::Add,
                lhs: 12,
                rhs: 13,
            },
            Instruction::Unary {
                dst: 14,
                op: UnaryOp::TypeOf,
                src: 15,
            },
            Instruction::Jump { target: 16 },
            Instruction::JumpIfFalse {
                condition: 17,
                target: 18,
            },
            Instruction::JumpIfTrue {
                condition: 19,
                target: 20,
            },
            Instruction::Call {
                dst: 21,
                function: 22,
                args: vec![23, 24],
            },
            Instruction::Return { src: 25 },
            Instruction::Pop { src: 26 },
            Instruction::MakeFunction {
                dst: 27,
                function: 28,
            },
            Instruction::GetGlobal { dst: 29, name: 30 },
            Instruction::SetGlobal { name: 31, src: 32 },
            Instruction::InitGlobal { name: 33, src: 34 },
            Instruction::GetGlobalOrUndefined { dst: 35, name: 36 },
            Instruction::TypeOfGlobal { dst: 37, name: 38 },
            Instruction::LoadSelf { dst: 39 },
            Instruction::ReturnUndefined,
            Instruction::NewObject { dst: 40 },
            Instruction::NewArray {
                dst: 41,
                length: 42,
            },
            Instruction::GetProp {
                dst: 43,
                object: 44,
                name: 45,
            },
            Instruction::SetProp {
                object: 46,
                name: 47,
                src: 48,
            },
            Instruction::GetElem {
                dst: 49,
                object: 50,
                key: 51,
            },
            Instruction::SetElem {
                object: 52,
                key: 53,
                src: 54,
            },
            Instruction::DefineGlobal { name: 55, src: 56 },
            Instruction::ResetLexical {
                slots: vec![57, 58],
            },
            Instruction::ToPropertyKey { dst: 59, src: 60 },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
    }

    /// @trace REQ-PURE-015 new exception/object-model instructions roundtrip.
    #[test]
    fn exception_and_object_model_instructions_roundtrip() {
        let input = vec![
            Instruction::Throw { src: 1 },
            Instruction::TryPush { handler: 2 },
            Instruction::TryPop,
            Instruction::CallMethod {
                dst: 3,
                function: 4,
                this: 5,
                args: vec![6, 7],
            },
            Instruction::Construct {
                dst: 8,
                callee: 9,
                args: vec![10],
            },
            Instruction::InstanceOf {
                dst: 11,
                value: 12,
                ctor: 13,
            },
            Instruction::LoadThis { dst: 14 },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
    }

    /// @trace REQ-PURE-015 P2 semantics slice: iteration, parameter and
    /// destructuring instructions roundtrip through the wire format.
    #[test]
    fn p2_semantics_instructions_roundtrip() {
        let input = vec![
            Instruction::OwnKeys { dst: 1, source: 2 },
            Instruction::IterValues { dst: 3, source: 4 },
            Instruction::LoadArg { dst: 5, index: 6 },
            Instruction::ArgCount { dst: 7 },
            Instruction::RestArgs { dst: 8, start: 9 },
            Instruction::DestructureElem {
                dst: 10,
                source: 11,
                index: 12,
            },
            Instruction::ArrayRest {
                dst: 13,
                source: 14,
                start: 15,
            },
            Instruction::ObjectRest {
                dst: 16,
                source: 17,
                excluded: 18,
            },
            Instruction::SetSelf { src: 19 },
            Instruction::JumpIfNullish {
                condition: 20,
                target: 21,
            },
            Instruction::JumpIfUndefined {
                condition: 22,
                target: 23,
            },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
    }

    /// @trace REQ-PURE-015 AC11 generator instructions roundtrip through the
    /// wire format.
    #[test]
    fn generator_and_async_instructions_roundtrip() {
        let input = vec![
            Instruction::Yield {
                dst: 1,
                value: 2,
                next_state: 3,
            },
            Instruction::GeneratorCreate {
                dst: 4,
                function: 5,
            },
            Instruction::Await {
                dst: 6,
                value: 7,
                next_state: 8,
            },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
        // Stable wire tags: Yield 50, GeneratorCreate 51, Await 52. Each
        // instruction here is its tag byte followed by one LEB128 byte per
        // register, so the tags sit at offsets 0 (Yield, 4 bytes), 4
        // (GeneratorCreate, 3 bytes) and 7 (Await). ToPropertyKey was added
        // at tag 68 (after SuperCallRest 67), so none of these tags shift.
        assert_eq!(bytes[0], 50);
        assert_eq!(bytes[4], 51);
        assert_eq!(bytes[7], 52);
    }

    /// @trace REQ-BAOJS-005/REQ-BAOJS-006 class evaluation, super and delete
    /// instructions roundtrip through the wire format (tags 58..=66).
    #[test]
    fn class_super_and_delete_instructions_roundtrip() {
        let input = vec![
            Instruction::DeleteProp {
                dst: 1,
                object: 2,
                name: 3,
                strict: true,
            },
            Instruction::DeleteElem {
                dst: 4,
                object: 5,
                key: 6,
                strict: false,
            },
            Instruction::ClassProto { dst: 7, parent: 8 },
            Instruction::ClassConstructor {
                dst: 9,
                function: 10,
                proto: 11,
                parent: 12,
                derived: true,
            },
            Instruction::MakeMethod {
                dst: 13,
                function: 14,
                home: 15,
            },
            Instruction::SuperCall {
                dst: 16,
                args: vec![17, 18],
            },
            Instruction::SuperProp { dst: 19, name: 20 },
            Instruction::SuperElem { dst: 21, key: 22 },
            Instruction::LoadNewTarget { dst: 23 },
            Instruction::SuperCallRest { dst: 24, rest: 25 },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
        assert_eq!(bytes[0], 58);
    }

    /// @trace REQ-BAOJS-002 §7.4 iteration-protocol instructions roundtrip
    /// through the wire format, including both IteratorClose modes.
    #[test]
    fn iteration_protocol_instructions_roundtrip() {
        let input = vec![
            Instruction::GetIterator { dst: 1, source: 2 },
            Instruction::IteratorNext {
                dst: 3,
                iterator: 4,
            },
            Instruction::IteratorClose {
                dst: 5,
                iterator: 6,
                throw_mode: false,
            },
            Instruction::IteratorClose {
                dst: 7,
                iterator: 8,
                throw_mode: true,
            },
            Instruction::GetAsyncIterator { dst: 9, source: 10 },
            Instruction::AsyncIteratorClose {
                dst: 11,
                iterator: 12,
                throw_mode: false,
            },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
        // Stable wire tags: GetIterator 53, IteratorNext 54, IteratorClose 55,
        // GetAsyncIterator 56, AsyncIteratorClose 57. Each instruction's byte
        // offset: GetIterator 3 bytes (0..=2), IteratorNext 3 (3..=5),
        // IteratorClose 4 (6..=9 and 10..=13), GetAsyncIterator 3 (14..=16),
        // AsyncIteratorClose 4 (17..=20).
        assert_eq!(bytes[0], 53);
        assert_eq!(bytes[3], 54);
        assert_eq!(bytes[6], 55);
        assert_eq!(bytes[10], 55);
        assert_eq!(bytes[14], 56);
        assert_eq!(bytes[17], 57);
    }

    /// @trace REQ-PURE-015 handler table roundtrip, including absent pads.
    #[test]
    fn handler_table_roundtrips() {
        let handlers = vec![
            Handler {
                catch: Some(4),
                finally: Some(9),
                state: 1,
                payload: 2,
                retval: 7,
            },
            Handler {
                catch: None,
                finally: Some(7),
                state: 3,
                payload: 4,
                retval: 8,
            },
            Handler {
                catch: Some(11),
                finally: None,
                state: 5,
                payload: 6,
                retval: 9,
            },
        ];
        let bytes = encode_handlers(&handlers).unwrap();
        assert_eq!(decode_handlers(&bytes).unwrap(), handlers);
    }

    /// @trace REQ-PURE-015 closure capture instructions and upvalue sources
    /// roundtrip, including the fresh-cell count and all source kinds.
    #[test]
    fn closure_capture_instruction_and_upvalue_roundtrip() {
        let input = vec![
            Instruction::FreshCell {
                slots: vec![1, 2, 3],
            },
            Instruction::GetUpvalue { dst: 4, index: 0 },
            Instruction::SetUpvalue { index: 1, src: 5 },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);

        let sources = vec![
            UpvalueSource::Local(7),
            UpvalueSource::Upvalue(2),
            UpvalueSource::SelfValue,
        ];
        let bytes = encode_upvalues(&sources).unwrap();
        assert_eq!(decode_upvalues(&bytes).unwrap(), sources);
    }

    /// @trace REQ-BAOJS-038 arrow function / spread instructions roundtrip
    /// through the wire format (tags 69..=73).
    #[test]
    fn arrow_and_spread_instructions_roundtrip() {
        let input = vec![
            Instruction::AppendIterable {
                dst: 1,
                array: 2,
                iterable: 3,
            },
            Instruction::CallSpread {
                dst: 4,
                function: 5,
                args: 6,
            },
            Instruction::CallMethodSpread {
                dst: 7,
                function: 8,
                this: 9,
                args: 10,
            },
            Instruction::ConstructSpread {
                dst: 11,
                callee: 12,
                args: 13,
            },
            Instruction::CopyDataProperties {
                dst: 14,
                source: 15,
            },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
        assert_eq!(bytes[0], 69);
    }

    /// @trace REQ-BAOJS-038 CreateDataProperty literal-definition
    /// instructions roundtrip through the wire format (tags 74..=75).
    #[test]
    fn create_data_property_instructions_roundtrip() {
        let input = vec![
            Instruction::DefineProp {
                object: 1,
                name: 2,
                src: 3,
            },
            Instruction::DefineElem {
                object: 4,
                key: 5,
                src: 6,
            },
        ];
        let bytes = encode(&input).unwrap();
        assert_eq!(decode(&bytes).unwrap(), input);
        assert_eq!(bytes[0], 74);
    }
}
