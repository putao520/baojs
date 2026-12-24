# Tier-1 JIT stage B design — 2026-12-24 (task 6.2, REQ-BAOJS-011 / REQ-BAOJS-018)

<!-- @trace REQ-BAOJS-011 -->

Stage A (`ddc84e7`) compiles numeric control flow natively and deopts at every
heap/global/call instruction. The five remaining workloads (`fib-recursion`,
`string-concat`, `array-index`, `object-property`, `function-calls`) deopt
inside their loop bodies every iteration, so native prefixes amortize to ~1×.
Stage B widens the native instruction set to those instructions with a
GC-safe heap-value model and a fast native-call path.

## Measurements to close (v2 stage-A run, `--jit-threshold 0`)

| workload | JIT ns/op | need (10× boa) | need (0.5× SM) |
|---|---:|---:|---:|
| fib-recursion | 12,317,518.8 | ≤ 387,266.8 (46 ns / fib call) | ≤ 925,922.9 |
| string-concat | 173,066.9 | ≤ 5,580.5 (28 ns / concat) | ≤ 54,257.4 |
| array-index | 2,651,389.4 | ≤ 41,745.3 (42 ns / iter) | ≤ 90,492.0 |
| object-property | 758,096.0 | ≤ 15,004.8 (30 ns / iter) | ≤ 34,296.3 |
| function-calls | 900,044.5 | ≤ 22,338.9 (45 ns / iter) | ≤ 74,580.8 |
| bitwise-loop | 25,657.6 | ≤ 8,236.9 (16.5 ns / iter) | pass (2.42×) |

(boa / SM153 ns/op from the same run: fib 3,872,668 / 1,851,846;
string-concat 55,805 / 108,515; array-index 417,453 / 180,984;
object-property 150,048 / 68,593; function-calls 223,389 / 149,162;
bitwise-loop 82,369 / 62,046.)

## 1. Register model v3

- **SSA registers**: static kind ∈ {`Undefined`, `Null`, `Number`, `Boolean`,
  `TypeOfTag(u8)`} — CLIF `F64` var holding the placeholder (stage A model).
  Flush at deopt writes the exact runtime `Value` via `jit_helper_set_register`
  (add: `TypeOfTag` flushes the interned typeof token string; flushable).
- **Slot-resident registers**: any register whose env kind at any reachable
  point is `StringConst(u32)`, `Heap` or `Unknown` (class rule: once a register
  can be non-numeric, it is slot-resident **everywhere**). Its authoritative
  value is the `Value` inside the frame register array; every definition writes
  the slot (numeric SSA results are additionally boxed to the slot via
  `jit_helper_set_register`; heap results are written by the helper itself).
  Slot-resident registers need no deopt flush — the slot is always current.
- Join rules: equal → same; both slot-resident → `Heap`; `StringConst(i)` ∧
  `StringConst(i)` → `StringConst(i)`; numeric-ish ∧ numeric-ish different →
  `Unknown` (slot-resident, forces the class to slot-resident); numeric-ish ∧
  heap → `Heap`.
- `cfg::analyze` therefore no longer rejects on non-flushable kinds; the
  liveness/flushable check remains as an invariant (any residual non-flushable
  kind is a compiler bug: `unreachable!`).

## 2. Frame ABI v3

```text
extern "C" fn(
    registers: *mut Value,        // frame register array (owned Values)
    count: usize,                 // register array length
    out: *mut Value,              // success completion value (ownership write)
    vm: *mut Vm,                  // for helpers that need the VM (may be null in unit tests)
    constants: *const Value,      // preboxed chunk constants (JitCode-owned)
    constant_count: usize,
    cells: *const Option<BindingCellRef>, // frame cell array (null for fast-call frames)
    cell_count: usize,
    upvalues: *const BindingCellRef,      // frame upvalue cells
    upvalue_count: usize,
) -> i32                          // 0 ok, -1 deopt (resume pc recorded), -2 pending throw
```

Helper status codes: `0` ok, `-1` deopt **before any side effect** (the
interpreter re-executes the current pc), `-2` pending JS exception was stored
in `Vm::jit_pending_error` and must propagate (native code returns `-2`
immediately; `run_to` dispatches it like an interpreter `Err`). Every fallible
helper call site branches: `ok → continue`, `-1 → flush SSA regs + jit_deopt(pc)
+ return -1`, `-2 → return -2`.

## 3. Heap values & GC contract

- Heap `Value`s always live in a register-array slot (owned `Value`).
  Helpers take `(registers, slot)` indices, never raw `Value`s that outlive a
  call. Slot writes use ordinary Rust assignment (`*ptr = value`) so the old
  `Value` drops and ownership is exact (Rc external-root rule holds).
- Native code must not trigger GC except through helpers that call
  `Vm::maybe_collect_garbage`. Active fast-call native frames live in
  `JitRuntime::active_frames: Vec<Vec<Value>>` (pooled register arrays); `Vm`'s
  `GcRoot::enumerate_roots` additionally visits every active frame register and
  the current `Vm::frames.last()` registers/cells/upvalues (already visited).
  A helper holds the callee `FunctionRef` clone on the Rust stack for the
  duration of a fast call (external root → its upvalue cells are traced).
- Preboxed chunk constants (`Constant::String`, `BigInt`: `JsString`/`BigInt`
  are Rc leaves, not GC nodes) live in `JitCode.constants: Box<[Value]>` owned
  by `JitRuntime`; `constants` pointer is valid while the JitRuntime lives.

## 4. Fast native call (`Call` / `CallMethod`)

`jit_helper_call(vm, registers, dst, function, this_slot(-1 none), n_args, args_ptr)`:

1. Read callee `Value`. If `Value::Function` with `FunctionKind::User { program,
   index, upvalues }` and the chunk is `fast_call_ok` (structural_ok, no cell
   locals, no `LoadThis`/`LoadSelf`/`LoadArg`/`ArgCount`/`RestArgs`/`LoadNewTarget`/
   `arguments_slot`, not generator/async/arrow) and all passed params are
   `Number` (missing params → undefined → fall back):
   - look up `JitRuntime.tiers[(program, index)]`; first use compiles via
     `JitCompiler::compile_chunk` (threshold semantics preserved; unsupported
     shape → return DEOPT so the interpreter runs the call).
   - pop a register array from the `active_frames` pool, fill `Undefined`,
     set param slots from args (owned clones), push onto `active_frames`;
     call `jit_entry(...)` with `cells=null`, `upvalues` from the callee.
   - status 0 → `*dst = out` (replace), pop/pool the array, return 0.
   - status -1 → the callee deopted at `resume_pc`: copy its registers into a
     real `Frame` (`Vm::make_frame` + `frame.pc = resume_pc`), push and drive
     `run_to(stop_depth)`; result → `*dst`; a JS error → return -2.
   - status -2 → feed the pending error upward: drop/pool the array and return
     -2 without touching `*dst`.
2. Callee `Value::Function(Native)`: run through `Vm::call_sync` (metadata
   helper used by `MakeFunction` lowering); result → `*dst`.
3. Anything else → return -1 (no side effect yet).

`Call` args that are SSA numbers are boxed into their slots before the helper
call so the helper reads all arguments from slots.

`new`/`Construct` stays outside the fast path (not in the frozen workloads).

## 5. Native instruction set additions

| instruction | lowering |
|---|---|
| `Const` String/BigInt | `jit_helper_set_const(registers, dst, constants, idx)` (clone constant into slot); dst becomes slot-resident |
| `Const` numeric/bool/null/undef | existing SSA; if dst class slot-resident, also `set_register` shadow write |
| `LoadReg`/`Move`/`StoreReg` | SSA↔SSA existing; slot↔slot `jit_helper_slot_copy(registers, dst, src)`; cell slots `jit_helper_cell_load/store(registers, cells, slot, ...)` (TDZ → deopt); SSA→slot `set_register`; slot→SSA (numeric kind static) `jit_helper_slot_to_number` only when static kind numeric |
| `InitReg` | local: initialized flag in frame locals — only non-cell locals are initialized at frame entry in compiled chunks; cell: `jit_helper_cell_init(cells, slot, registers, src_slot)` (`binding already initialized` → deopt) |
| `ResetLexical` | cell slots: replace `cells[slot]` with fresh uninitialized cell; non-cell: write `Undefined` + shadow; implemented via `jit_helper_reset_lexical(registers, cells, slots_ptr, n)` |
| `MakeFunction` | `jit_helper_make_function(vm, registers, dst, function_index)` mirroring the `MakeFunction` arm (frame's program/index/upvalues from Vm frame; closure + prototype object + GC register) |
| `GetGlobal` | `jit_helper_get_global(vm, registers, dst, constants, name_idx)` (internal-callee markers + global map; missing → `ReferenceError` deopt) |
| `GetGlobalOrUndefined`/`TypeOfGlobal` | same helper family |
| `GetProp` | `jit_helper_get_prop(vm, registers, dst, obj_slot, constants, name_idx)`: fast path plain own data property + prototype chain data property on ordinary objects/arrays/functions; accessor/proxy/primitive → `-1` (no side effect). Array `length` fast path returns Number `Value` |
| `SetProp` | `jit_helper_set_prop(...)`: fast path own writable data property on ordinary object (no accessor on chain, extensible); else `-1` |
| `GetElem` | `jit_helper_get_elem(vm, registers, dst, obj_slot, key_slot)`: fast path array/ObjectKind::Array index (integer Number key or array-index String) and `length`; else `-1` |
| `SetElem` | `jit_helper_set_elem(...)`: fast path array index growth within capacity; else `-1` |
| `ToPropertyKey` | `jit_helper_to_property_key(vm, dp, constants, dst, src)`: Number integer → interned canonical string (`0..=4095` static table), String → clone; else `-1` |
| `NewObject`/`NewArray` | `jit_helper_new_object(vm, registers, dst)` / `new_array(vm, registers, dst, len)` mirroring VM arms (includes `maybe_collect_garbage`) |
| `GetUpvalue`/`SetUpvalue` | `jit_helper_get_upvalue(registers, dst, upvalues, index)` / `set_upvalue(...)`; TDZ/immutable → `-1` |
| `Binary` | numeric-like SSA fast path unchanged; StringConst/Heap `Add` fast path `jit_helper_add` (both String → rope concat; both Number → fadd-equivalent; else `-1`); generic `jit_helper_binary(vm, dp, op, dst, lhs, rhs)` fast path Number/Number and String comparisons, else `-1` (never performs user code) |
| `Unary` | SSA unchanged; `jit_helper_unary(vm, dp, op, dst, src)` (Number fast paths, typeof of boxed, truthiness); else `-1` |
| `JumpIfFalse`/`JumpIfTrue` on slot register | `jit_helper_truthy(registers, slot) -> i32` |
| `Return` of slot register | `jit_helper_return_slot(registers, src, out)` (clone into out), return 0 |
| `Call`/`CallMethod` | `jit_helper_call`/`jit_helper_call_method` (§4) |
| other (tail `console.log`, `CallMethod` on globals, etc.) | stay deopt points (outside hot loops, executed once) |

`D` in `jit_helper_dp` = `vm, registers, dst, src...` argument bundle; every
helper signature is a flat C ABI list (Cranelift has no structs across calls).

## 6. String representation (rope concat)

`JsString` becomes `Rc<StrCell>`:
`Flat(Vec<u16>)` or `Rope { left: JsString, right: JsString, len: usize, depth: u32, flat: RefCell<Option<Rc<[u16]>>> }`.
`concat` allocates a `Rope` node in O(1); when `depth > 64` the concatenation
flattens into a `Flat` copy (bounds depth and lets `as_utf16` stay cheap for
long chains). `as_utf16()` flattens lazily (idempotent, caches
`Rc<[u16]>`; pointer stable once set) and returns `&[u16]`; `PartialEq`/`Hash`
compare content; `len()/is_empty()/array_index()` read the cached length. Only
`string.rs` internals change; every external caller keeps using `as_utf16()`.

## 7. Cranelift codegen settings

`settings::builder()` gets `opt_level = "speed"` (cranelift 0.130.2 default is
`"none"` — egraph pass disabled). Verified from `cranelift-codegen`
`settings.rs`.

## 8. Integer fast paths (bitwise-loop slack)

`ToInt32` inline fast path for bitwise/shift helpers: `x` finite and
`-2147483648.0 ≤ x < 2147483648.0` → `fcvt_to_sint_sat` (exact); otherwise call
the existing `jit_helper_to_int32`. For `Shl/Shr/UShr` shift count is
`ToUint32(y) & 31` (same guard, `fcvt_from_uint` path). Cuts bitwise-loop from
2 helper calls (~50 ns/iter) to ~10 ns/iter.

## 9. Acceptance

- `cargo test -p baojs-interpreter --features jit --test jit_differential`
  (new stage-B differential tests per workload: JIT vs interpreter exact
  output + `jit_native_executions` > 0) + all existing interpreter tests.
- Farm `--bench-wrapped --jit-threshold 0` + `--bench-oracle` single run:
  every one of the 16 ratio lines `gate_pass:true`.
- Update `docs/bench-parity-jit-stage-b-2026-12-24.md` with raw JSONL; tick
  tasks.md 6.2 only when the above is green.

## Implementation notes (2026-12-24, as landed)

- **Slot-resident registers need no entry write**: the frame register array (interpreter frame or fast-call pooled array) already holds the authoritative `Value` at entry (params are the arguments, every other register is `undefined` per the entry guard). A native write of an SSA-typed value into a slot-resident register *also* writes the slot (`set_register` / `set_register_typeof` / `set_const`), so the slot stays authoritative and no flush is needed for it at a deopt.
- **Materialisation rule**: helpers address operands by register index; a non-resident SSA operand is first written into its own frame slot with the same slot-write helpers, then passed by index (the stale slot is harmless because the interpreter only reads it after a deopt, where the flush writes the same value).
- **Fast-call eligibility excludes `InitReg` / `ResetLexical`**: their helpers set the local initialized flag through `Vm::frames.last()`, which is the *caller* frame during a fast call (the callee has no interpreter frame until a deopt reconstructs one).
- **Deopt inside a fast call**: `run_jit_fast_call` pops the pooled register array, `resume_fast_call` rebuilds a `Frame` from it (`make_frame`, registers overwritten, params re-bound, `pc = resume_pc`) and drives `run_to`; a `resume_pc == 0` deopt rejects the chunk and the caller executes the call in the interpreter (no side effect happened).
- **Status `-2`**: `run_native_chunk` returns `JitOutcome::Threw(error)` and `run_to` dispatches it exactly like an interpreter `Err(error)`.

## Appendix A — frozen interface (single source for all stage-B executors)

### A.1 `JitCode` (jit/compiler.rs, `Clone` — no longer `Copy`)

```rust
pub struct JitCode {
    pub entry: usize,
    pub register_count: usize,
    pub chunk_id: u32,
    pub constants: std::rc::Rc<[crate::value::Value]>, // preboxed chunk constants, indexed by ConstantIndex
}
impl JitCode {
    pub fn null() -> Self; // entry 0, register_count 0, chunk_id u32::MAX, constants empty
    pub unsafe fn entry_fn(self) -> unsafe extern "C" fn(
        *mut crate::value::Value, usize, *mut crate::value::Value, *mut std::ffi::c_void,
        *const crate::value::Value, usize, *const Option<crate::value::BindingCellRef>, usize,
        *const crate::value::BindingCellRef, usize,
    ) -> i32;
}
```

### A.2 Native entry ABI (10 params)

```
fn(registers: *mut Value, count: usize, out: *mut Value, vm: *mut c_void,
   constants: *const Value, constant_count: usize,
   cells: *const Option<BindingCellRef>, cell_count: usize,
   upvalues: *const BindingCellRef, upvalue_count: usize) -> i32
```

Return: `0` success (`out` holds owned completion); `-1` deopt (pending
`jit_deopt(status, resume_pc)` consumed by driver); `-2` pending JS exception
stored in `Vm::jit_pending_error` (driver dispatches it).

### A.3 `JitRuntime` (jit/mod.rs) and `Vm` additions (vm.rs)

```rust
// jit/mod.rs
pub(crate) struct JitRuntime {
    pub(crate) compiler: JitCompiler,
    pub(crate) threshold: u32,
    pub(crate) tiers: HashMap<(usize, u32), (Rc<Program>, Rc<TierState>)>,
    pub(crate) native_executions: u64,
    pub(crate) active_frames: Vec<Vec<Value>>, // native fast-call frames (GC roots), pooled
}

// vm.rs (impl Vm, #[cfg(feature = "jit")] unless noted)
jit_pending_error: Option<JsError>,   // Vm field, #[cfg(feature = "jit")]

pub(crate) fn jit_store_pending_error(&mut self, error: JsError);   // sets field, no return
pub(crate) fn jit_take_pending_error(&mut self) -> Option<JsError>;
/// Fast-call entry used by jit_helper_call / jit_helper_call_method.
/// Returns 0 (wrote *dst), -1 (no side effect; interpreter must execute the Call),
/// -2 (pending error stored via jit_store_pending_error / propagation).
pub(crate) fn jit_fast_call(&mut self, callee: &Value, receiver: Option<&Value>,
                            args: &[Value], dst: &mut Value) -> i32;
/// MakeFunction body: creates the closure for chunk `function_index` of the
/// current frame's program (frame's program, realm, upvalues source collection,
/// prototype object for non-arrow). Returns 0 (wrote *dst) or -2.
pub(crate) fn jit_make_function(&mut self, function_index: u32, dst: &mut Value) -> i32;
/// Compiles/obtains the native entry for `chunk` if `chunk` is fast-call
/// eligible; None when the interpreter must run the call instead.
pub(crate) fn jit_compile_for_call(&mut self, program: &Rc<Program>, index: u32) -> Option<JitCode>;
/// Global / typeof / MakeFunction primitives used by jit/helpers.rs.
pub(crate) fn jit_lookup_global(&self, name: &JsString) -> Option<Value>;
pub(crate) fn jit_lookup_global_or_undefined(&self, name: &JsString) -> Value;
pub(crate) fn jit_typeof_global(&mut self, name: &JsString) -> Value;
/// Sets frame.locals[slot].initialized (ResetLexical/InitReg helpers); -1 if not a local.
pub(crate) fn jit_set_local_initialized(&mut self, slot: usize, initialized: bool) -> i32;
```

Fast-call eligibility (enforced by `jit_compile_for_call`): `structural_ok` passes,
no cell locals, non-arrow/non-async/non-generator/handlers empty/arguments_slot
none, and `cfg::analyze(chunk)` yields `StepAction::Native` for **every**
instruction (no deopt points inside a fast-call chunk; a helper failure after
partial execution is resumed by the interpreter from `resume_pc` on a
reconstructed Frame inside `jit_fast_call`, not by re-executing the Call).

`Vm::enumerate_roots` (GcRoot impl for Vm) must also visit every `Value` of
every `jit.active_frames` register vector and every `Value` in the top frame's
registers when JIT is enabled (the top frame is lifted out of `self` only via
raw pointer; `enumerate_roots` receives `&self`, so `self.frames` and
`self.jit.active_frames` are directly readable).

The run loop's `jit_safe_point` passes the top frame's `cells`
(`as_ptr(), len()`) and `upvalues` (`as_ptr(), len()`), `code.constants.as_ptr()`,
`code.constants.len()`, `self as *mut Vm as *mut c_void`. On status `-2` the
driver returns the stored error so `run_to` runs its ordinary
`dispatch_exception(&error, stop_depth)` path (a `JitOutcome::Threw(JsError)`
variant handled in `run_to` exactly like the interpreter `Err(error)` arm).

`resume_pc == 0` handling stays as stage A (reject the chunk). A rejected chunk
is never compiled again; `jit_compile_for_call` returns `None` for rejected
tiers.

`jit_fast_call` behaviour:
- callee `Value::Function` with `FunctionKind::User { program, index, upvalues }`,
  chunk eligible (see A.4): obtain `JitCode` via `jit_compile_for_call` (None →
  return -1). Build a fresh register vector of `code.register_count`
  `Value::Undefined` from `active_frames` (pop or `Vec::new`), set slots
  `0..min(args.len(), chunk.parameters)` to `args[i].clone()` ONLY when every
  passed param value is `Value::Number` and `args.len() <= chunk.parameters`
  (otherwise return -1 before side effects); push onto `active_frames`; call
  entry with `cells = null` (`0`), `upvalues = upvalues.as_ptr()/len`, `vm`,
  `constants`. status 0: write `*dst = out`, pop frame, return 0. status -1:
  take pending deopt; build a real `Frame` via `Self::make_frame(...)` with
  `program`, `index`, `[]` arguments → override `frame.registers = regs (owned)`
  and param slots from args (numbers), `frame.pc = resume_pc`; push frame;
  `run_to(frame_index)` → Ok(Some(v)) → `*dst = v`, 0; Ok(None)/Err(throwable) → store
  pending error → -2 (unreachable Ok(None) → store internal error). status -2:
  pop frame, return -2 (pending error already stored by the callee's driver).
- callee `Value::Function` with `FunctionKind::Native(_)`: call
  `self.call_sync(callee, receiver.cloned().unwrap_or(Value::Undefined), args.to_vec())`
  → Ok(v) → `*dst = v`, 0; Err(e) → store pending error, -2.
- anything else → -1 (no side effect).

Fast-call eligibility of a chunk (checked in `jit_compile_for_call`):
`cfg::structural_ok(chunk).is_ok()` AND no cell locals (`chunk.locals.iter().all(|l| !l.cell)`)
AND no `LoadThis`/`LoadSelf`/`LoadNewTarget`/`LoadArg`/`ArgCount`/`RestArgs`/
`FreshCell`/`ResetLexical-with-cell`/`GetUpvalue`-unsupported etc. — concretely:
every instruction in the chunk belongs to the supported native set per
`cfg::analyze` (a deopt point anywhere is allowed only if its resume works:
the interpreter resuming at `resume_pc` on the reconstructed Frame must be
equivalent; `LoadThis` on a fast-call frame would return `undefined` instead of
the caller's receiver, so `LoadThis` is NOT fast-call eligible; `LoadArg` etc.
not eligible; `arguments_slot` already rejected by structural_ok). Also
`!chunk.is_arrow && !chunk.is_async && chunk.generator_state_slot.is_none()`.
`GetUpvalue`/`SetUpvalue` ARE eligible (upvalues are passed).

### A.4 Helper symbols (jit/helpers.rs `extern "C"`, `#[unsafe(no_mangle)]`)

All return `i32` status (`0` ok, `-1` deopt-before-side-effect, `-2` pending
error stored). Raw pointer conventions: `registers: *mut Value`,
`constants: *const Value`, `cells: *const Option<BindingCellRef>`,
`upvalues: *const BindingCellRef`, `vm: *mut c_void`. Helpers that need `Vm`
cast `vm` to `&mut Vm`; they read/write register slots via raw-pointer helper
fns (never hold a `&mut Value` slice across a `&mut Vm` method call).

- existing: `check_entry`, `check_entry_params`, `param_number`, `box_number`,
  `box_boolean`, `box_null`, `box_undefined`, `to_int32`, `rem`, `pow`, `bit_and`,
  `bit_or`, `bit_xor`, `shl`, `shr`, `ushr`, `set_register`, `deopt`
- new pure-register:
  - `jit_helper_slot_copy(registers, dst, src) -> ()` (`registers[dst] = registers[src].clone()`)
  - `jit_helper_set_const(registers, dst, constants, index) -> ()` (clone constant into slot)
  - `jit_helper_truthy(registers, slot) -> i32` (0/1)
  - `jit_helper_return_slot(registers, src, out) -> ()` (`*out = registers[src].clone()`)
  - `jit_helper_get_upvalue(registers, dst, upvalues, count, index) -> i32`
    (TDZ / out-of-range → `-1`; `-1` is deopt; `register[dst] = cell.value.clone()`)
  - `jit_helper_set_upvalue(registers, src, upvalues, count, index) -> i32`
    (TDZ → -1; immutable → -1 (let the interpreter throw); else `note_cell_edge` + write)
  - `jit_helper_cell_load(registers, cells, count, dst, slot) -> i32` (cell → `registers[dst]`, TDZ → -1)
  - `jit_helper_cell_store(registers, cells, count, slot, src) -> i32` (TDZ → -1; immutable → -1; write with `note_cell_edge`)
  - `jit_helper_cell_init(registers, cells, count, slot, src) -> i32` (already init → -1; else init + `note_cell_edge`)
  - `jit_helper_cell_to_ssa(registers, cells, count, slot, out_f64: *mut f64) -> i32`
    (loads cell value; only `Value::Number` → `*out_f64`; TDZ/other → -1)
  - `jit_helper_slot_to_ssa(registers, slot, out_f64: *mut f64) -> i32` (only Number → -1 else)
  - `jit_helper_reset_lexical(registers, cells, cell_count, slots: *const u32, n: usize) -> i32`
    (for each slot: if cell exists → fresh uninitialized cell (register_cell); else `registers[slot] = Undefined`; returns 0)
- new VM helpers:
  - `jit_helper_get_global(vm, registers, dst, constants, name_idx) -> i32`
    (internal-callee markers + `globals.get`; missing → `-1` so interpreter raises ReferenceError)
  - `jit_helper_get_global_or_undefined(vm, registers, dst, constants, name_idx) -> i32` (always 0)
  - `jit_helper_typeof_global(vm, registers, dst, constants, name_idx) -> i32` (always 0)
  - `jit_helper_make_function(vm, registers, dst, function_index) -> i32`
  - `jit_helper_new_object(vm, registers, dst) -> i32`
  - `jit_helper_new_array(vm, registers, dst, length) -> i32`
  - `jit_helper_get_prop(vm, registers, dst, object_slot, constants, name_idx) -> i32`
  - `jit_helper_set_prop(vm, registers, object_slot, constants, name_idx, src_slot) -> i32`
  - `jit_helper_get_elem(vm, registers, dst, object_slot, key_slot) -> i32`
  - `jit_helper_set_elem(vm, registers, object_slot, key_slot, src_slot) -> i32`
  - `jit_helper_to_property_key(vm, registers, dst, src_slot) -> i32`
  - `jit_helper_get_global_prop` not needed (composed from GetGlobal + GetProp)
  - `jit_helper_add(vm, registers, dst, lhs_slot, rhs_slot) -> i32` (fast path:
    both `String` → rope `concat`; both `Number` → f64 add; else -1)
  - `jit_helper_binary(vm, registers, dst, op: i32, lhs_slot, rhs_slot) -> i32`
    (op codes = `BinaryOp as i32`; fast path Number operands for all ops and
    String comparisons for Less/LessEq/Greater/GreaterEq/StrictEq/StrictNe/Add;
    anything requiring user code → -1)
  - `jit_helper_unary(vm, registers, dst, op: i32, src_slot) -> i32` (op = `UnaryOp as i32`; Number/Boolean/Undefined/Null/String/TypeOf fast paths; else -1)
  - `jit_helper_call(vm, registers, dst, function_slot, n_args, args_ptr: *const u32) -> i32`
  - `jit_helper_call_method(vm, registers, dst, function_slot, this_slot, n_args, args_ptr: *const u32) -> i32`
  - `jit_helper_box_to_slot` is `set_register`.

Fast-path property rules (helpers, exactness first):
- `get_prop`: receiver slot `Value::Object(o)` where `o.borrow().collection.is_none()`;
  key = constant string `PropertyKey::from_string(name)`. Walk own data
  property (`kind == Ordinary`: `properties.get(&key)` — but must exclude the
  case where `accessors` contains key; if `accessors.contains_key(&key)` → -1).
  Arrays: `Index`/`length` handled like `JsObject::get` (`elements`/len), plus
  `properties.get`; accessor present → -1. Prototype walk while next is
  `PrototypeValue::Object(p)` with `p.collection.is_none()` and no accessor for
  the key: own data property hit → return `Value::Object(o)` for the hit (the
  receiver is `o`). Hit on a prototype function or accessor → -1. Miss reaching
  `None` → `Value::Undefined`. Receiver `Value::Function(f)` with no accessor: own
  `properties.get(&key)` clone; proto walk as above; missing → -1 (Function.prototype
  methods may involve accessors — safe to deopt). Primitive/nullish receivers → -1.
- `set_prop`: receiver slot `Value::Object(o)`, `collection.is_none()`, `kind ==
  Ordinary` (arrays/arguments → -1 for named props; `SetElem` handles indices),
  `o.extensible == true`, no own accessor for key, chain has no accessor for key
  (`own_accessor_on_chain` is `&self` and cheap enough — call it; if Some → -1),
  `attributes.get(&key)` absent or writable, and `property_is_read_only` false
  (covered by chain attrs check: walk chain for own property with non-writable
  attr → -1). Then `gc::note_edge` with receiver & value, insert into
  `properties` (preserving `property_order` first-insertion: push key if new),
  remove from `accessors` (it is absent), set default attributes? Ordinary
  assignment creates a property with `{writable:true, enumerable:true,
  configurable:true}` — stored in `attributes` map — mirror `set_property_checked`
  exactly: actually `set_property_checked` ends with `target.set_property(key,
  value)` → `object.borrow_mut().set(key, value)` (which does NOT insert
  attributes; unset attr means writable via `.is_some_and`). So just replicate:
  `note_edge`, `object.borrow_mut().set(key, value)`.
- `get_elem`: object slot `Value::Object(o)`, `collection.is_none()`; key: if
  `Value::Number(n)` integer in `0..=u32::MAX-1` finite → `PropertyKey::Index(n
  as u32)`; if `Value::String(s)` → `PropertyKey::from_string(s)`; else -1.
  `kind == Array(elements)`: `Index(i)` in bounds → `elements[i].clone()` if
  `Some(v)`; if `None` (hole) → -1; out of bounds → -1 (prototype could have
  it — actually missing index → walk chain; keep it simple: out-of-bounds →
  -1); `length` → Number(len). Non-array ordinary: fall back to same chain walk
  as get_prop (no accessor check skipped). Any accessor on chain or
  collection/proxy → -1.
- `set_elem`: object slot `Value::Object(o)`, `collection.is_none()`, `kind ==
  Array(elements)`, no own accessor/attrs on key, extensible; key integer
  `Index(i)` (Number or String) with `i < MAX_ARRAY_LENGTH (1_000_000)` and
  either `i < elements.len()` or (extensible... arrays are extensible) — also
  check no inherited setter on chain (walk chain accessors → -1); grow
  `elements.resize(i+1, None)`, store `Some(value.clone())`. Note: arrays have
  `note_edge` too: `gc::note_edge(&Value::Object(o.clone()), &value)`. Then write.
- `to_property_key`: Number integer `0..=u32::MAX` (non-negative finite
  integral, `-0.0` → "0") → canonical decimal string; String → clone; else -1.
  Canonical decimal: `format!("{}", i as u64)` then `JsString::from_str`
  (allocation acceptable) — or interned static table; simple format is fine.
- `add`: both `Value::String` → `Value::String(a.concat(&b))`; both Number →
  f64 add; else -1.
- `binary` op mapping uses `BinaryOp` import from baojs_bytecode; for
  Less/LessEq/Greater/GreaterEq with Number operands use plain f64 comparisons
  (NaN → false for all four, matching `less`/`greater_equal` via
  compare_numeric? verify: interpreter `less` uses `compare_numeric` → NaN →
  None → false); StrictEq/StrictNe use `Value::strict_equals`; Add as above;
  numeric arithmetic/bitwise on Numbers mirror the SSA helpers (to_int32 etc.);
  String+String for comparisons uses `as_utf16()` lexicographic like VM.
  Everything else → -1.
- `unary`: Plus/Minus/BitNot/Not/Void/TypeOf on Number/Boolean/Undefined/Null
  mirror `Vm::unary`/SSA helpers; other kinds → -1.

`mgc` note: helpers calling `maybe_collect_garbage` (new_object/new_array/make_function)
must hold no Rust locals that are heap Values except those reachable through
`registers` slots (which are GC roots). `jit_fast_call` keeps the callee clone
on the Rust stack (external root, sound).

### A.4b exact helper signatures (Rust, `extern "C"`, `#[unsafe(no_mangle)]`)

`P = *mut Value` for registers param, `V = *const Value` for constants; pointer type in CLIF is `pointer_type` (I64 on x86_64).
All helpers below are registered in `JitCompiler::new` with `builder.symbol(name, fn as *const () as *const u8)` and declared with matching CLIF signatures. Parameter order in the table IS the CLIF call argument order.

Existing (unchanged): check_entry(registers,count)->i32; check_entry_params(registers,count,params)->i32; param_number(registers,index)->f64; box_number(out,f64); box_boolean(out,i32); box_null(out); box_undefined(out); to_int32(f64)->i32; rem/pow/bit_and/bit_or/bit_xor/shl/shr/ushr(f64,f64)->f64; set_register(registers,slot,value,kind) (extend kind: 4 = typeof string for tag value in `value` bits as i32? NO — add separate helper `set_register_typeof(registers, slot, tag: i32)` that writes `Value::String(JsString::from_str(token))` for tag 0..3); deopt(status,resume_pc)->i32.

New helpers (all `unsafe extern "C"`, null-pointer guarded fail-closed returning -1 where status i32):

| symbol name | Rust signature (param order) | CLIF param types |
|---|---|---|
| `baojs_jit_slot_copy` | `(registers: *mut Value, dst: usize, src: usize)` | ptr,ptr,ptr |
| `baojs_jit_set_const` | `(registers: *mut Value, dst: usize, constants: *const Value, index: usize)` | ptr,ptr,ptr,ptr |
| `baojs_jit_truthy` | `(registers: *const Value, slot: usize) -> i32` | ptr,ptr -> i32 |
| `baojs_jit_return_slot` | `(registers: *const Value, src: usize, out: *mut Value)` | ptr,ptr,ptr |
| `baojs_jit_set_register_typeof` | `(registers: *mut Value, slot: usize, tag: i32)` | ptr,ptr,i32 |
| `baojs_jit_box_slot_number` | `(registers: *mut Value, slot: usize, value: f64)` = writes Value::Number into slot (same as set_register kind 2) | ptr,ptr,f64 |
| `baojs_jit_get_upvalue` | `(registers: *mut Value, dst: usize, upvalues: *const BindingCellRef, count: usize, index: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_set_upvalue` | `(registers: *const Value, src: usize, upvalues: *const BindingCellRef, count: usize, index: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_cell_load` | `(registers: *mut Value, cells: *const Option<BindingCellRef>, count: usize, dst: usize, slot: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_cell_store` | `(registers: *const Value, cells: *const Option<BindingCellRef>, count: usize, slot: usize, src: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_cell_init` | `(registers: *const Value, cells: *const Option<BindingCellRef>, count: usize, slot: usize, src: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_cell_to_number` | `(cells: *const Option<BindingCellRef>, count: usize, slot: usize, out: *mut f64) -> i32` | ptr,ptr,ptr,ptr |
| `baojs_jit_slot_to_number` | `(registers: *const Value, slot: usize, out: *mut f64) -> i32` | ptr,ptr,ptr |
| `baojs_jit_slot_to_f64` | `(registers: *const Value, slot: usize, kind: i32, out: *mut f64) -> i32` (kind 0 undef→NaN, 1 null→0.0, 2 number, 3 boolean→0/1; mismatch → -1) | ptr,ptr,i32,ptr |
| `baojs_jit_reset_lexical` | `(vm: *mut c_void, registers: *mut Value, cells: *mut Option<BindingCellRef>, cell_count: usize, slots: *const u32, n: usize) -> i32` | ptr,ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_local_init` | `(vm: *mut c_void, registers: *mut Value, slot: usize, src: usize) -> i32` (copy + set initialized true) | ptr,ptr,ptr,ptr |
| `baojs_jit_local_initialized` | `(vm: *mut c_void, slot: usize) -> i32` | ptr,ptr |
| `baojs_jit_box_typeof` | `(out: *mut Value, tag: i32)` (writes typeof token string) | ptr,i32 |
| `baojs_jit_get_global` | `(vm: *mut c_void, registers: *mut Value, dst: usize, constants: *const Value, name_idx: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_get_global_or_undefined` | same params `-> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_typeof_global` | same params `-> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_make_function` | `(vm: *mut c_void, registers: *mut Value, dst: usize, function_index: u32) -> i32` | ptr,ptr,ptr,i32 |
| `baojs_jit_new_object` | `(vm: *mut c_void, registers: *mut Value, dst: usize) -> i32` | ptr,ptr,ptr |
| `baojs_jit_new_array` | `(vm: *mut c_void, registers: *mut Value, dst: usize, length: u32) -> i32` | ptr,ptr,ptr,i32 |
| `baojs_jit_get_prop` | `(vm: *mut c_void, registers: *mut Value, dst: usize, object_slot: usize, constants: *const Value, name_idx: usize) -> i32` | ptr,ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_set_prop` | `(vm: *mut c_void, registers: *const Value, object_slot: usize, constants: *const Value, name_idx: usize, src_slot: usize) -> i32` | ptr,ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_define_prop` | same as set_prop (`-> i32`) | ptr,ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_get_elem` | `(vm: *mut c_void, registers: *mut Value, dst: usize, object_slot: usize, key_slot: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_set_elem` | `(vm: *mut c_void, registers: *const Value, object_slot: usize, key_slot: usize, src_slot: usize) -> i32` | ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_to_property_key` | `(registers: *mut Value, dst: usize, src_slot: usize) -> i32` | ptr,ptr,ptr |
| `baojs_jit_add` | `(registers: *mut Value, dst: usize, lhs_slot: usize, rhs_slot: usize) -> i32` | ptr,ptr,ptr,ptr |
| `baojs_jit_binary` | `(registers: *mut Value, dst: usize, op: i32, lhs_slot: usize, rhs_slot: usize) -> i32` | ptr,ptr,ptr,i32,ptr,ptr |
| `baojs_jit_unary` | `(registers: *mut Value, dst: usize, op: i32, src_slot: usize) -> i32` | ptr,ptr,ptr,i32,ptr |
| `baojs_jit_call` | `(vm: *mut c_void, registers: *mut Value, dst: usize, function_slot: usize, n_args: usize, args_ptr: *const u32) -> i32` | ptr,ptr,ptr,ptr,ptr,ptr |
| `baojs_jit_call_method` | `(vm: *mut c_void, registers: *mut Value, dst: usize, function_slot: usize, this_slot: usize, n_args: usize, args_ptr: *const u32) -> i32` | ptr,ptr,ptr,ptr,ptr,ptr,ptr |

Notes:
- `args_ptr` is a stack-allocated array of `u32` slot indices emitted by the compiler (create via `builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, n*4, 2))` + `stack_store` i32 per element + `stack_addr`), or `0` (null) when n_args == 0.
- Helpers with `vm` param that is null return -1 (unit tests never call them with vm null except pointer-guard tests).
- `jit_helper_make_function` uses the VM's current frame (top of `vm.frames`) same as `MakeFunction` arm.
- `jit_helper_call`/`call_method`: read callee from `registers[function_slot]`, receiver from `registers[this_slot]` (call_method), args from `registers[args_ptr[i]]` as owned clones (Vec<Value>), then the A.3 `jit_fast_call` logic. For non-fast-call fallback return -1 BEFORE any side effect (no pushing frames, no calls). `Native` callees run through `call_sync` (side effects allowed; if Err → `jit_store_pending_error` and return -2).
- Status meanings: 0 ok; -1 deopt (NO side effect performed and register array unchanged except helper's documented writes — to make this hold, helpers validate everything before writing `*dst`; for fallible property reads compute result first then write); -2 pending error stored via Vm::jit_store_pending_error (for Native calls that threw) — caller must return -2.
- `jit_helper_set_const` clones `constants[index]` into `registers[dst]`.
- All slot writes use `*registers.add(slot) = value` (drops old Value).

### A.5 `cfg.rs` v3 (jit/cfg.rs)

- `RegKind { Undefined, Null, Number, Boolean, TypeOfTag(u8), StringConst(u32), Heap, Unknown }`.
  `is_numeric_like` = Undefined|Null|Number|Boolean; `is_ssa` = numeric-like;
  `is_slot` = StringConst|Heap|Unknown; `join(a,b)`: equal → a; both `is_slot`
  → Heap; both numeric-like → Unknown; otherwise Heap. (`TypeOfTag` joins only
  with itself → else Heap? keep TypeOfTag only internal: join(TypeOfTag, other)
  → Heap.)
- `Analysis` adds `slot_resident: Vec<bool>` (per register: true iff any
  reachable env_at[pc][slot].is_slot(); computed after fixpoint) and
  `entry_env`: regs 0..parameters = Number, rest Undefined (unchanged).
  Entry guard checks params are Number and the rest Undefined (unchanged).
  Because registers that become slot-resident later may be SSA at entry, the
  compiler must materialize entry values into slots for slot-resident
  registers at function entry: emit `set_register` in entry block for every
  slot-resident register using its entry kind (param numbers via `param_number`,
  others Undefined). That makes slot authoritative from entry onward.
- `step()` updates:
  - `Const`: String → `StringConst(idx)`; BigInt → `Heap`; numeric/bool/null/undef
    → SSA kind (unchanged).
  - `LoadReg/Move`: dst inherits src kind whatever it is (slot kinds allowed now);
    also all slot-resident registers are handled in compiler via slot ops.
  - `StoreReg`: local must be mutable+initially_initialized (cell locals allowed →
    cell store lowering; immutable → Deopt); env[slot] = env[src].
  - `InitReg`: allowed (local slot); env[slot] = env[src].
  - `Pop`: local slots → Deopt (unchanged); else env = Undefined.
  - `ResetLexical`: allowed for slots that are locals with `!initially_initialized`;
    env[slot] = Undefined (uninitialized). (Only non-cell or cell both; cell
    reset handled by helper; non-cell writes Undefined.)
  - `Binary`: both numeric-like → existing result kinds (Add/Sub/... → Number;
    comparisons → Boolean; Equal/NotEqual → Deopt). Add when either side is
    StringConst/Heap/Unknown → `Heap` (native via jit_helper_add; slot-resident).
    Other ops with non-numeric-like operand (comparisons/StrictEq/StrictNe
    generic) → result Boolean? Use `Heap` → slot-resident & helper
    `jit_helper_binary`; result kind `Heap`? Boolean could be SSA but simpler:
    result `Heap` (slot-resident) for generic ops; keep the constant-folded
    typeof/string compare paths only when both are `StringConst`/`TypeOfTag`
    (no slots). For mixed TypeOfTag/StringConst keep existing folding.
  - `Unary`: numeric-like → existing; others → `Heap` result via
    `jit_helper_unary` (op lowered on slot). TypeOf on Heap/Unknown →
    `Heap`? typeof token — make result `Heap` slot-resident (helper writes
    the token string); keep TypeOfTag SSA only for numeric kinds.
  - `JumpIfFalse/JumpIfTrue`: condition SSA numeric-like/Number/Boolean as now
    (Null/Undefined constant); StringConst/Heap/Unknown → `jit_helper_truthy`
    (slot-resident).
  - `Return`: SSA passthrough; slot → `jit_helper_return_slot`.
  - New native instructions: `GetGlobal`, `GetGlobalOrUndefined`, `TypeOfGlobal`,
    `MakeFunction`, `NewObject`, `NewArray`, `GetProp`, `SetProp`, `GetElem`,
    `SetElem`, `ToPropertyKey`, `Call`, `CallMethod`, `GetUpvalue`, `SetUpvalue`,
    `InitReg`, `ResetLexical`, `DefineProp` (fast path = set_prop-like own data
    definition via `define_data_property_checked` only for plain objects;
    can instead stay Deopt if simpler — object-property workload uses DefineProp
    only once per literal before the loop; it's fine as Deopt point at pc 8/9 if
    the loop body afterwards is all native... BUT after a deopt at pc 8 the
    interpreter resumes at pc 8 and never re-enters native (run loop only enters at
    pc==0!). **Critical**: a deopt ends native execution for the rest of the
    frame; the frame stays interpreted until it returns. For the workloads, every
    instruction inside the loops MUST be native. Object-literal DefineProp at
    pc 8 is before the loop; if it deopts at pc 8, the whole remainder of the
    chunk is interpreted → object-property would fail the gate! So DefineProp
    must be native too (fast path via helper `jit_helper_define_prop`:
    plain object own data property, no accessor, extensible; insert with
    attributes ordinary; mirror `define_data_property_checked`).
    Also `NewObject` in the loop (workload: `var o = { x: 0 }` inside outer loop
    iteration: pc 6 NewObject, pc 7 Const, pc 8 DefineProp, pc 9 StoreReg).
    And `InitReg` (function-calls chunk1 pc 12 InitReg slot 7 for `function inc`).
    And `ResetLexical` pc 6. And `MakeFunction` pc 7. And `GetGlobal` pc 10
    (`console`? no—`Object`? wait: pc 10 `GetGlobal dst 11 name 8` = "JSObject"?
    Whatever: MakeFunction lowering then JSObject wrapper? The generated code
    for function declarations creates a closure then registers... whatever it is,
    GetGlobal must be native.
    And `Call` pc 11 (`JSObject(...)`?); `GetProp`/`CallMethod` for console.log
    after loops can stay Deopt because after the loop the frame is done: deopt at
    pc 49+ → interpreter finishes → fine. But careful: outer wrapper loop
    `for __i < total` — the inner `body` is inside the same chunk; deopt after
    the loops is at `console.log` which runs between iterations of wrapper loop!
    Look at dump: chunk 1 is the `(function(){ ... console.log(...) })` body:
    the wrapper loop is chunk 0? Chunk 0 is script: MakeFunction 2 (the IIFE),
    Const args, GetGlobal console (unused?), Call JSObject(...)... call wrapper.
    Actually chunk 1 has the `for __i` loop (pc 0..5 init, pc 6..48 body, pc 49..63 console.log + ReturnUndefined). After the loop ends, pc 49..63 executes console.log ONCE then returns. So a deopt there is fine (no re-entry).
    BUT the `for __i` wrapper loop is pc 2..48 (Jump target 2 at pc 48), containing body inline: body instructions at pc 6..47 including NewObject/DefineProp/GetGlobal etc. All inside loop → all must be native.
    For object-property: loop pc 2..48 outer wrapper loop? Wait: chunk 1 = IIFE = `for (__i...) { body } console.log(...)`. So everything 0..48 is the wrapper loop; `body` = case source: initializes + its own while loop. All inside the wrapper loop → every instruction in 0..48 must be native, including `NewObject`, `DefineProp`, `CallMethod` console.log? console.log is at 49..62 outside. Good.
    For function-calls: pc 6 ResetLexical, 7 MakeFunction, 10 GetGlobal, 11 Call (JSObject ...), 12 InitReg. All inside wrapper loop → must be native.
    For fib-recursion: wrapper loop contains `function fib(n) {...}; var r = fib(18);` → pc 6 ResetLexical(6), 7 MakeFunction(2), 10 GetGlobal(8), 11 Call(JSObject...), 12 InitReg, 13 LoadReg slot6, 15 Call(fib)(n=18). Chunk 2 (fib): LoadReg, Const, Binary Less, JumpIfFalse, LoadReg, Return, GetUpvalue×2, LoadReg, Const, Sub, Call, ..., Binary Add, Return. All native including `GetUpvalue` and `Call`.
    So `Call` must be native and fast, `MakeFunction`, `ResetLexical`, `InitReg`, `GetGlobal`, `DefineProp`, `NewObject`, `NewArray`, `GetProp`, `SetProp`, `GetElem`, `SetElem`, `ToPropertyKey`, `GetUpvalue`, `CallMethod` (console.log calls can deopt safely — they're outside loops; but Jet? CallMethod also used in body? no).
- `structural_ok` relaxations: allow `GetUpvalue`/`SetUpvalue` (chunk.upvalues non-empty OK). Keep generators/async/handlers/arguments_slot/mapped params rejected; parameter locals must still be mutable non-cell initially_initialized (fast-call requires non-cell everywhere, but normal compilation may have cell params? keep stage A rule: params must be non-cell mutable init). `structural_ok` checks chunk.locals slots; cell locals allowed (except params must not be cell? keep: parameters must be mutable, !cell, initially_initialized).
- Liveness/flush check: keep as invariant assertion (non-flushable kinds are now flushable via slot-resident or TypeOfTag flush). If after v3 no non-flushable exists, `non_flushable` is empty and the check becomes a no-op; add flush of TypeOfTag (runtime string) at deopt: `jit_helper_set_register` kind 4 = typeof token by tag.
```

