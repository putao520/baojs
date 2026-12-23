// baojs bytecode format v1
// @trace REQ-PURE-013

baojs executes a register bytecode: every operand is a register index, a constant
index or an absolute instruction index. There is no operand stack; the interpreter
and the future Cranelift tier-1 JIT (P3) read this same instruction set.

## Encoding

An instruction is one opcode byte followed by its operands. Every register,
constant, target and argument count is encoded as an unsigned DWARF LEB128
sequence (the `leb128` crate, DWARF 4 appendix C). Opcode tags are fixed:

| tag | instruction | operands (LEB128 unless noted) |
|-----|-------------|-------------------------------|
| 0 | Const | dst, constant |
| 1 | LoadReg | dst, slot |
| 2 | StoreReg | slot, src |
| 3 | InitReg | slot, src |
| 4 | Move | dst, src |
| 5 | Binary | dst, opcode byte, lhs, rhs |
| 6 | Unary | dst, opcode byte, src |
| 7 | Jump | target |
| 8 | JumpIfFalse | condition, target |
| 9 | JumpIfTrue | condition, target |
| 10 | Call | dst, function, arg count, args… |
| 11 | Return | src |
| 12 | Pop | src |
| 13 | MakeFunction | dst, function index |
| 14 | GetGlobal | dst, name constant |
| 15 | SetGlobal | name constant, src |
| 16 | InitGlobal | name constant, src |
| 17 | GetGlobalOrUndefined | dst, name constant |
| 18 | TypeOfGlobal | dst, name constant |
| 19 | LoadSelf | dst |
| 20 | ReturnUndefined | — |
| 21 | NewObject | dst |
| 22 | NewArray | dst, length |
| 23 | GetProp | dst, object, name constant |
| 24 | SetProp | object, name constant, src |
| 25 | GetElem | dst, object, key |
| 26 | SetElem | object, key, src |
| 27 | DefineGlobal | name constant, src |
| 28 | ResetLexical | count, slots… (LEB128 each) |

Binary opcodes: Add 0, Sub 1, Mul 2, Div 3, Rem 4, Pow 5, BitAnd 6, BitOr 7,
BitXor 8, Shl 9, Shr 10, UShr 11, StrictEq 12, StrictNe 13, Less 14, LessEq 15,
Greater 16, GreaterEq 17, Equal 18, NotEqual 19.
Unary opcodes: Plus 0, Minus 1, Not 2, BitNot 3, TypeOf 4, Void 5.

A `Chunk` (one function) is the instruction vector, the constant pool
(`Number`/UTF-16 `String`/`Boolean`/`Null`/`Undefined`), a per-instruction
source line table, the register count and the local table. A `Program` is a
function vector where function 0 is the script entry point. Jump targets are
absolute instruction indices, not byte offsets.

Decoding rejects unknown opcode tags, truncated operand bytes, operands that do
not fit in u32, and argument counts larger than the remaining input.

## Layout rules

The compiler assigns each local variable, temporary and argument its own
register slot; registers never alias across live ranges within one function.
`InitReg`/`InitGlobal` mark a binding initialized for the first time;
`StoreReg`/`SetGlobal` rebind an already initialized binding. `LoadReg` checks
the local table for TDZ (`let`/`const` before initialization) and `StoreReg`
checks immutability, so `const` assignment fails at runtime on the executed
path rather than at compile time.

`ResetLexical` is emitted at the entry point of every source-level block
(`{…}`), a `for (let …)` header, and a `switch` CaseBlock. It lists the
slots of all lexical bindings predeclared for that scope. On each execution of
the scope the instruction marks those slots uninitialized and writes
`Undefined` into the corresponding registers, so the next `InitReg` succeeds
and the temporal dead zone is re-established. `const` bindings are handled
identically: the reset restores TDZ and a subsequent `StoreReg` is rejected.
Parameters and `var` slots are never reset because they are function-scoped
and not part of any block's lexical declaration list.

## Exception control flow (@trace REQ-PURE-015)

A `Chunk` carries an additional `handlers: Vec<Handler>` table (compiled per
function). A `Handler` is `{ catch: Option<u32>, finally: Option<u32>,
state: Register, payload: Register }` with absolute instruction indices. The
VM maintains a runtime handler stack per frame; a `TryPush { handler }`
instruction (tag 30) pushes the referenced entry onto that stack, and
`TryPop` (tag 31) pops it. `Throw { src }` (tag 29) reads `src`, then
dispatches: it pops the innermost active handler of the current frame and
jumps to its `catch` landing pad when present, otherwise to `finally`. When a
frame has no active handler the frame is unwound (its return destination is
not written) and dispatch continues in the caller; when no frame remains the
thrown value escapes as the program result.

Landing-pad contract:
- `catch` pad: the VM has written the thrown value into `payload` and the
  number `1` into `state` (the `Throw` abrupt-completion code). The pad
  begins with `StoreReg { slot: catch_param, src: payload }` for a named
  binding, or with no binding for `catch {}`.
- `finally` pad: the VM has written the completion code into `state`
  (`0` normal, `1` throw, `2` return) and the thrown value or pending return
  value into `payload`; the pad runs its body and ends with the
  compiler-emitted dispatch (throw `payload` when `state == 1`, return
  `payload` when `state == 2`, fall through otherwise). A `return` routed
  through a `finally` is lowered as `TryPop` + `Const state=2` +
  `Move payload <- value` + `Jump` to the finally pad, so the pad runs once
  for every completion kind; `break`/`continue` through a `finally` are
  fail-closed `Unsupported` in this slice.

`TryPush`/`TryPop` are balanced by the compiler on every guarded exit,
including `return` routing. Nested `try` works without static pc scanning
because the VM dispatches through the runtime stack (innermost active entry
first). Re-entrant `try` inside a loop pushes a fresh entry each iteration,
so the table is indexed, not scanned.

Additional object-model opcodes (@trace REQ-PURE-015):

| tag | instruction | operands |
|-----|-------------|----------|
| 29 | Throw | src |
| 30 | TryPush | handler index |
| 31 | TryPop | — |
| 32 | CallMethod | dst, function, this, arg count, args… |
| 33 | Construct | dst, callee, arg count, args… |
| 34 | InstanceOf | dst, value, ctor |
| 35 | LoadThis | dst |

`CallMethod` binds the receiver (the value of the `this` register) as the
callable's `this` for method calls (`obj.m(...)`). `Construct` creates the
instance whose [[Prototype]] comes from `callee.prototype` (falling back to
`Object.prototype` when it is not an object), binds it as `this`, and uses
the constructor's object result when one is returned. `InstanceOf` walks the
`value`'s [[Prototype]] chain for `ctor.prototype` identity. `LoadThis`
materialises the current frame's `this` value (global object in sloppy
top-level scripts, `undefined` in strict mode, the receiver for methods, the
instance for `new`).

The handler table uses the same LEB128 encoding as instruction operands
(`encode_handlers`/`decode_handlers`). The upvalue source table uses the same
unsigned LEB128 operand encoding (`encode_upvalues`/`decode_upvalues`).

## Closure capture model (REQ-PURE-015)

A function that is referenced by a nested function is lowered as `MakeFunction`. Its `Chunk` carries an `upvalues: Vec<UpvalueSource>` list, which the VM resolves against the creating frame at closure-creation time:

- `UpvalueSource::Local(slot)` — the creating frame's cell for its own binding at `slot`.
- `UpvalueSource::Upvalue(index)` — the creating frame's own captured cell at `index`.
- `UpvalueSource::SelfValue` — the creating frame's function self binding.

The closure shares those cells with the defining scope, so reads and writes observe each other.

### Upvalue source encoding

| tag | source | operands |
|-----|--------|----------|
| 0 | `Local` | slot |
| 1 | `Upvalue` | index |
| 2 | `SelfValue` | — |

### Additional opcodes

| tag | instruction | operands | semantics |
|-----|-------------|----------|-----------|
| 36 | `FreshCell` | count, slots… | replaces each listed captured cell with a fresh cell holding a copy of the current value; used before a `for (let …)` increment so the body's closures keep the cell they captured |
| 37 | `GetUpvalue` | dst, index | reads captured cell `index` of the current frame (TDZ enforced by the cell) |
| 38 | `SetUpvalue` | index, src | writes captured cell `index` of the current frame (TDZ/const enforced by the cell) |

### Additional chunk fields

- `upvalues: Vec<UpvalueSource>` — closure captures.
- `arguments_slot: Option<Register>` — the implicit `arguments` binding register, when the function needs the arguments object.
- `parameter_map: Vec<Option<Register>>` — parameter index → register slot for Annex B mapping (empty in strict functions).
- `self_capture: bool` — whether a nested closure captures this function's self binding.
- `Local.cell: bool` — whether the binding lives in a shared frame cell.

### `arguments` object

A function that references `arguments` (and is not shadowed by a function-scope binding named `arguments`) gets an `arguments` object at frame entry. In non-strict frames mapped parameters share cells with the object, so writes through `arguments[i]` and through the parameter are visible in both directions (Annex B); strict frames store a snapshot and do not map. `Object.prototype.toString.call(arguments)` returns `[object Arguments]`.
