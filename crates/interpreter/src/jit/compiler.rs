//! Bytecode `Chunk` → Cranelift CLIF → native code (Tier-1 v3, stage B).
//!
//! @trace REQ-BAOJS-011 Tier-1 baseline JIT compilation (stage B).
//!
//! # Compilation model
//!
//! Tier-1 v3 widens the stage-A native set with the slot-resident heap
//! register model and the native fast-call path (design:
//! `docs/jit-stage-b-design.md`). A chunk compiles when [`cfg::structural_ok`]
//! accepts its shape and [`cfg::analyze`] classifies its dataflow; every
//! instruction in the native set lowers to CLIF (numeric SSA arithmetic as in
//! stage A, plus constants, locals, cells, upvalues, globals, property and
//! element access, `MakeFunction`, `NewObject`/`NewArray` and
//! `Call`/`CallMethod` fast calls). Anything outside the set is a deopt point:
//! the generated code flushes the live non-resident registers into the frame
//! register array and returns through `jit_deopt`, and the interpreter resumes
//! at that instruction.
//!
//! ## Register model v3
//!
//! * **SSA registers** (`cfg::RegKind::is_ssa` kinds: Undefined, Null, Number,
//!   Boolean) hold an `F64` placeholder in one CLIF variable per bytecode
//!   register, exactly as in stage A.
//! * **Slot-resident registers** (`Analysis::slot_resident` — any register
//!   whose reachable kind is `StringConst`, `Heap` or `Unknown`) keep their
//!   authoritative `Value` in the frame register array slot. Native writes of
//!   an SSA-typed value into a resident register *also* write the slot (rule
//!   W: `set_register` / `set_register_typeof` / `set_const`), so the slot
//!   never goes stale and no deopt flush is needed for it. Helpers address
//!   operands by slot index; a non-resident SSA operand passed to a helper is
//!   first materialised into its own slot (rule M) with the same helpers.
//! * **Cell locals** route reads/writes through `cell_load`/`cell_store`/
//!   `cell_init`; their register slot is never authoritative.
//!
//! ## Frame ABI (12 params)
//!
//! ```text
//! extern "C" fn(registers: *mut Value, count: usize, out: *mut Value,
//!               vm: *mut c_void, constants: *const Value, constant_count: usize,
//!               cells: *const Option<BindingCellRef>, cell_count: usize,
//!               upvalues: *const BindingCellRef, upvalue_count: usize,
//!               params_f64: *const f64, flags: usize) -> i32
//! ```
//!
//! `registers` is the interpreter frame's (or fast-call pooled) register
//! array, which holds an owned `Value` per slot. `out` receives the owned
//! completion value on success. Return status: `0` success, `-1` deopt
//! (`jit_deopt` recorded the resume pc), `-2` pending JS exception stored in
//! `Vm::jit_pending_error` by the helper that raised it. `params_f64` and
//! `flags` belong to the trusted fast-call entry: when `flags` bit 0 is set
//! the caller has filled the register array with fresh `Undefined` slots plus
//! `Number` parameters and supplied the parameter `f64`s in `params_f64`; the
//! generated code skips the entry guard and lowers each parameter from
//! `params_f64[8 * i]`. With `flags == 0` (interpreter frame entry) the entry
//! guard runs and parameters are read from the register slots through
//! `param_number`.
//!
//! ## Helper imports
//!
//! Every runtime helper is declared from one table ([`HELPERS`]): the symbol
//! name (`baojs_jit_<helper>`), the Rust function in [`crate::jit::helpers`],
//! and the CLIF parameter/return types. Fallible helpers return `i32`; every
//! call site branches `ok / -1 deopt (flush + jit_deopt(pc)) / -2 return -2`.
//! Helpers that allocate (`new_object`, `new_array`, `make_function`) mirror
//! the interpreter arms including `maybe_collect_garbage`; GC safety holds
//! because heap values only live in register slots (owned, GC-rooted) and
//! helpers never retain raw values past a call.
//!
//! # Codegen settings
//!
//! `opt_level = "speed"` (the cranelift 0.130.2 default is `"none"`, which
//! disables the egraph pass), `use_colocated_libcalls = false`,
//! `is_pic = false` (required by `JITModule`).

use std::collections::HashMap;
use std::rc::Rc;

use baojs_bytecode::{BinaryOp, Chunk, Constant, Instruction, UnaryOp};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block, BlockArg, FuncRef, InstBuilder, MemFlags, StackSlotData, StackSlotKind,
    UserFuncName, Value, types,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, isa::OwnedTargetIsa};
use cranelift_control::ControlPlane;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module, ModuleReloc, default_libcall_names};
use num_bigint::{BigInt, Sign};

use crate::jit::cfg;
use crate::jit::cfg::{Analysis, RegKind, StepAction};
use crate::jit::deopt::DeoptReason;
use crate::jit::helpers as helper_fns;
use crate::string::JsString;

/// Opaque handle to a compiled native chunk. `entry` is valid while the owning
/// [`JitCompiler`] lives (the module's memory provider frees on drop).
/// @trace REQ-BAOJS-042 one per-`GetProp`/`SetProp`-site inline-cache slot.
/// `epoch`/`shape_id` guard the layout (the global shape epoch plus the
/// object's shape identity); `offset` is the slot index into the object's
/// inline slots. `shape_id == 0` marks the entry empty.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IcEntry {
    pub epoch: u32,
    pub shape_id: u32,
    pub offset: u32,
}

impl IcEntry {
    /// The empty (never-learned) entry.
    pub const EMPTY: Self = Self {
        epoch: 0,
        shape_id: 0,
        offset: 0,
    };
}

#[derive(Clone, Debug)]
pub struct JitCode {
    /// Raw entry-point address of the compiled chunk.
    pub entry: usize,
    /// Number of `Value` registers the frame hands in.
    pub register_count: usize,
    /// Stable identity of the chunk within its owning compiler.
    pub chunk_id: u32,
    /// Preboxed chunk constants indexed by `ConstantIndex`. Owned here so the
    /// `constants` pointer stays valid for the lifetime of the tier state
    /// (`JitCode` lives in `JitRuntime`, which outlives every native frame).
    pub constants: Rc<[crate::value::Value]>,
    /// @trace REQ-BAOJS-042 per-property-site inline-cache slots, one
    /// `Cell<IcEntry>` per `GetProp`/`SetProp` in the chunk, in bytecode
    /// order. The generated code embeds each site's raw address as a
    /// constant; the `Rc` keeps the buffer alive for the lifetime of the
    /// compiled code (same ownership pattern as `constants`).
    pub ic: Rc<Vec<std::cell::Cell<IcEntry>>>,
}

/// The typed entry pointer of the 12-parameter frame ABI documented at module
/// level.
pub type FrameEntryFn = unsafe extern "C" fn(
    *mut crate::value::Value,
    usize,
    *mut crate::value::Value,
    *mut std::ffi::c_void,
    *const crate::value::Value,
    usize,
    *const Option<crate::value::BindingCellRef>,
    usize,
    *const crate::value::BindingCellRef,
    usize,
    *const f64,
    usize,
) -> i32;

/// Hot fast-call target copyable without cloning the owning [`JitCode`]'s
/// `Rc`-held constants slice. The `constants_ptr`/`constants_len` pair points
/// at the constants array owned by a compiled `JitCode` retained in the
/// owning [`JitCompiler`]'s registry for the lifetime of that compiler.
#[derive(Clone, Copy, Debug)]
pub struct JitCallTarget {
    /// Raw entry-point address of the compiled chunk.
    pub entry: usize,
    /// Number of `Value` registers the frame hands in.
    pub register_count: usize,
    /// Pointer to the preboxed chunk constants.
    pub constants_ptr: *const crate::value::Value,
    /// Length of the preboxed chunk constants.
    pub constants_len: usize,
}

impl JitCallTarget {
    /// Copies the target coordinates of `code` without cloning its constants.
    pub fn from_code(code: &JitCode) -> Self {
        Self {
            entry: code.entry,
            register_count: code.register_count,
            constants_ptr: code.constants.as_ptr(),
            constants_len: code.constants.len(),
        }
    }

    /// The typed entry pointer of this target (12-parameter frame ABI).
    ///
    /// # Safety
    ///
    /// Same contract as [`JitCode::entry_fn`].
    pub unsafe fn entry_fn(self) -> FrameEntryFn {
        // SAFETY: fn pointer and usize have the same representation on every
        // supported host; validity is the caller's contract.
        unsafe { std::mem::transmute::<usize, FrameEntryFn>(self.entry) }
    }
}

impl JitCode {
    /// A null handle (tests that never execute native code).
    pub fn null() -> Self {
        Self {
            entry: 0,
            register_count: 0,
            chunk_id: u32::MAX,
            constants: Rc::from(Vec::new()),
            ic: Rc::new(Vec::new()),
        }
    }

    /// The typed entry pointer of the 12-parameter frame ABI documented at
    /// module level.
    ///
    /// # Safety
    ///
    /// The pointer is only callable while the [`JitCompiler`] that produced it
    /// is alive; `registers` must point to `register_count` initialised
    /// `Value`s for the duration of the call; `out` must point to
    /// uninitialised storage the callee may write on success; `vm` must be the
    /// owning `Vm` (or null in unit tests that never reach VM helpers);
    /// `constants`/`cells`/`upvalues` must stay valid for the call duration;
    /// `params_f64` must point to one `f64` per chunk parameter when `flags`
    /// bit 0 is set (and may be null otherwise).
    pub unsafe fn entry_fn(self) -> FrameEntryFn {
        JitCallTarget::from_code(&self).entry_fn()
    }
}

/// Errors surfaced by Tier-1 compilation. Every variant is a real failure of
/// the compiler; the interpreter keeps executing the chunk in all cases.
#[derive(Debug)]
pub enum JitCompileError {
    /// The host ISA could not be initialised.
    UnsupportedHost(String),
    /// Cranelift error while building/compiling the function.
    Cranelift(String),
    /// The module API rejected a declaration or definition.
    Module(String),
    /// A register index is outside `Chunk::registers`.
    RegisterOutOfRange { register: u32 },
    /// The chunk is outside the Tier-1 shape (see [`chunk_shape_supported`]).
    UnsupportedChunkShape(&'static str),
}

impl std::fmt::Display for JitCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedHost(message) => write!(f, "unsupported host: {message}"),
            Self::Cranelift(message) => write!(f, "cranelift: {message}"),
            Self::Module(message) => write!(f, "module: {message}"),
            Self::RegisterOutOfRange { register } => {
                write!(f, "register {register} out of range")
            }
            Self::UnsupportedChunkShape(reason) => write!(f, "unsupported chunk: {reason}"),
        }
    }
}

/// Static coverage analysis for Tier-1 v3.
///
/// Returns `true` exactly when [`JitCompiler::compile_chunk`] accepts the
/// chunk: the structural gate passes and the register-kind dataflow analysis
/// succeeds. See [`crate::jit::cfg`] for the analysis rules.
pub fn chunk_shape_supported(chunk: &Chunk) -> bool {
    cfg::chunk_supported(chunk)
}

/// CLIF parameter kinds of the imported runtime helpers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PType {
    /// Pointer-sized (`pointer_type`): every `*mut`/`*const`/`usize` parameter.
    Ptr,
    /// `types::I32`: `i32`/`u32` parameters (op codes, tags, function indexes).
    I32,
    /// `types::F64`: `f64` parameters.
    F64,
}

use PType::{F64 as PF64, I32 as PI32, Ptr as PPtr};

/// The imported-helper table: `(name, CLIF params, CLIF return)`. Parameter
/// order is the CLIF call order and matches the Rust signature order of
/// `jit_helper_<name>` in [`crate::jit::helpers`] exactly (single source; a
/// mismatch fails at link/finalize time, never silently).
static HELPERS: &[(&str, &[PType], &[PType])] = &[
    ("check_entry", &[PPtr, PPtr], &[PI32]),
    ("check_entry_params", &[PPtr, PPtr, PPtr], &[PI32]),
    ("param_number", &[PPtr, PPtr], &[PF64]),
    ("box_number", &[PPtr, PF64], &[]),
    ("box_boolean", &[PPtr, PI32], &[]),
    ("box_null", &[PPtr], &[]),
    ("box_undefined", &[PPtr], &[]),
    ("to_int32", &[PF64], &[PI32]),
    ("rem", &[PF64, PF64], &[PF64]),
    ("pow", &[PF64, PF64], &[PF64]),
    ("bit_and", &[PF64, PF64], &[PF64]),
    ("bit_or", &[PF64, PF64], &[PF64]),
    ("bit_xor", &[PF64, PF64], &[PF64]),
    ("shl", &[PF64, PF64], &[PF64]),
    ("shr", &[PF64, PF64], &[PF64]),
    ("ushr", &[PF64, PF64], &[PF64]),
    ("set_register", &[PPtr, PPtr, PF64, PI32], &[]),
    ("deopt", &[PI32, PI32], &[PI32]),
    ("slot_copy", &[PPtr, PPtr, PPtr], &[]),
    ("set_const", &[PPtr, PPtr, PPtr, PPtr], &[]),
    ("truthy", &[PPtr, PPtr], &[PI32]),
    ("return_slot", &[PPtr, PPtr, PPtr], &[]),
    ("set_register_typeof", &[PPtr, PPtr, PI32], &[]),
    ("box_slot_number", &[PPtr, PPtr, PF64], &[]),
    ("get_upvalue", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("set_upvalue", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("cell_load", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("cell_store", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("cell_init", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("cell_to_number", &[PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("slot_to_number", &[PPtr, PPtr, PPtr], &[PI32]),
    (
        "reset_lexical",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    ("local_init", &[PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("local_initialized", &[PPtr, PPtr], &[PI32]),
    ("box_typeof", &[PPtr, PI32], &[]),
    ("slot_to_f64", &[PPtr, PPtr, PI32, PPtr], &[PI32]),
    ("get_global", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    (
        "get_global_or_undefined",
        &[PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    ("typeof_global", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("make_function", &[PPtr, PPtr, PPtr, PI32], &[PI32]),
    ("new_object", &[PPtr, PPtr, PPtr], &[PI32]),
    ("new_array", &[PPtr, PPtr, PPtr, PI32], &[PI32]),
    ("get_prop", &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("set_prop", &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    (
        "define_prop",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    (
        "get_prop_ic",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    (
        "set_prop_ic",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    ("get_elem", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("set_elem", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("get_elem_array", &[PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("set_elem_array", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("to_property_key", &[PPtr, PPtr, PPtr], &[PI32]),
    ("add", &[PPtr, PPtr, PPtr, PPtr], &[PI32]),
    // @trace REQ-BAOJS-042 G2 fused string/owned-take `Add` + `StoreReg`.
    ("add_take", &[PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    ("binary", &[PPtr, PPtr, PI32, PPtr, PPtr], &[PI32]),
    ("unary", &[PPtr, PPtr, PI32, PPtr], &[PI32]),
    ("ic_read_number", &[PPtr, PPtr, PPtr], &[PI32, PF64]),
    ("ic_write_number", &[PPtr, PPtr, PPtr, PF64], &[PI32]),
    ("array_read_number", &[PPtr, PPtr, PF64], &[PI32, PF64]),
    ("array_length", &[PPtr, PPtr], &[PI32, PF64]),
    (
        "array_write_number",
        &[PPtr, PPtr, PPtr, PF64, PF64],
        &[PI32],
    ),
    (
        "get_global_number",
        &[PPtr, PPtr, PPtr, PPtr],
        &[PI32, PF64],
    ),
    (
        "set_global_number",
        &[PPtr, PPtr, PPtr, PPtr, PF64],
        &[PI32],
    ),
    // @trace REQ-BAOJS-042 D1 value IC: read/write global non-number bindings
    // via same per-site IcEntry slot (epoch+shape_id+offset). Miss deopts to
    // full path get_global/set_global.
    (
        "get_global_value",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    (
        "set_global_value",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
    ("call", &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr], &[PI32]),
    (
        "call_method",
        &[PPtr, PPtr, PPtr, PPtr, PPtr, PPtr, PPtr],
        &[PI32],
    ),
];

/// The registered symbol name of a helper (`baojs_jit_<helper>`).
fn helper_symbol(name: &str) -> String {
    format!("baojs_jit_{name}")
}

/// The raw address of a helper function, resolved from its table name.
fn helper_address(name: &str) -> *const u8 {
    match name {
        "check_entry" => helper_fns::jit_helper_check_entry as *const () as *const u8,
        "check_entry_params" => helper_fns::jit_helper_check_entry_params as *const () as *const u8,
        "param_number" => helper_fns::jit_helper_param_number as *const () as *const u8,
        "box_number" => helper_fns::jit_helper_box_number as *const () as *const u8,
        "box_boolean" => helper_fns::jit_helper_box_boolean as *const () as *const u8,
        "box_null" => helper_fns::jit_helper_box_null as *const () as *const u8,
        "box_undefined" => helper_fns::jit_helper_box_undefined as *const () as *const u8,
        "to_int32" => helper_fns::jit_helper_to_int32 as *const () as *const u8,
        "rem" => helper_fns::jit_helper_rem as *const () as *const u8,
        "pow" => helper_fns::jit_helper_pow as *const () as *const u8,
        "bit_and" => helper_fns::jit_helper_bit_and as *const () as *const u8,
        "bit_or" => helper_fns::jit_helper_bit_or as *const () as *const u8,
        "bit_xor" => helper_fns::jit_helper_bit_xor as *const () as *const u8,
        "shl" => helper_fns::jit_helper_shl as *const () as *const u8,
        "shr" => helper_fns::jit_helper_shr as *const () as *const u8,
        "ushr" => helper_fns::jit_helper_ushr as *const () as *const u8,
        "set_register" => helper_fns::jit_helper_set_register as *const () as *const u8,
        "deopt" => crate::jit::deopt::jit_deopt as *const () as *const u8,
        "slot_copy" => helper_fns::jit_helper_slot_copy as *const () as *const u8,
        "set_const" => helper_fns::jit_helper_set_const as *const () as *const u8,
        "truthy" => helper_fns::jit_helper_truthy as *const () as *const u8,
        "return_slot" => helper_fns::jit_helper_return_slot as *const () as *const u8,
        "set_register_typeof" => {
            helper_fns::jit_helper_set_register_typeof as *const () as *const u8
        }
        "box_slot_number" => helper_fns::jit_helper_box_slot_number as *const () as *const u8,
        "get_upvalue" => helper_fns::jit_helper_get_upvalue as *const () as *const u8,
        "set_upvalue" => helper_fns::jit_helper_set_upvalue as *const () as *const u8,
        "cell_load" => helper_fns::jit_helper_cell_load as *const () as *const u8,
        "cell_store" => helper_fns::jit_helper_cell_store as *const () as *const u8,
        "cell_init" => helper_fns::jit_helper_cell_init as *const () as *const u8,
        "cell_to_number" => helper_fns::jit_helper_cell_to_number as *const () as *const u8,
        "slot_to_number" => helper_fns::jit_helper_slot_to_number as *const () as *const u8,
        "reset_lexical" => helper_fns::jit_helper_reset_lexical as *const () as *const u8,
        "local_init" => helper_fns::jit_helper_local_init as *const () as *const u8,
        "local_initialized" => helper_fns::jit_helper_local_initialized as *const () as *const u8,
        "box_typeof" => helper_fns::jit_helper_box_typeof as *const () as *const u8,
        "slot_to_f64" => helper_fns::jit_helper_slot_to_f64 as *const () as *const u8,
        "get_global" => helper_fns::jit_helper_get_global as *const () as *const u8,
        "get_global_or_undefined" => {
            helper_fns::jit_helper_get_global_or_undefined as *const () as *const u8
        }
        "typeof_global" => helper_fns::jit_helper_typeof_global as *const () as *const u8,
        "make_function" => helper_fns::jit_helper_make_function as *const () as *const u8,
        "new_object" => helper_fns::jit_helper_new_object as *const () as *const u8,
        "new_array" => helper_fns::jit_helper_new_array as *const () as *const u8,
        "get_prop" => helper_fns::jit_helper_get_prop as *const () as *const u8,
        "set_prop" => helper_fns::jit_helper_set_prop as *const () as *const u8,
        "define_prop" => helper_fns::jit_helper_define_prop as *const () as *const u8,
        "get_prop_ic" => helper_fns::jit_helper_get_prop_ic as *const () as *const u8,
        "get_elem_array" => helper_fns::jit_helper_get_elem_array as *const () as *const u8,
        "set_elem_array" => helper_fns::jit_helper_set_elem_array as *const () as *const u8,
        "set_prop_ic" => helper_fns::jit_helper_set_prop_ic as *const () as *const u8,
        "get_elem" => helper_fns::jit_helper_get_elem as *const () as *const u8,
        "set_elem" => helper_fns::jit_helper_set_elem as *const () as *const u8,
        "to_property_key" => helper_fns::jit_helper_to_property_key as *const () as *const u8,
        "add" => helper_fns::jit_helper_add as *const () as *const u8,
        "add_take" => helper_fns::jit_helper_add_take as *const () as *const u8,
        "ic_read_number" => helper_fns::jit_helper_ic_read_number as *const () as *const u8,
        "ic_write_number" => helper_fns::jit_helper_ic_write_number as *const () as *const u8,
        "array_read_number" => helper_fns::jit_helper_array_read_number as *const () as *const u8,
        "array_length" => helper_fns::jit_helper_array_length as *const () as *const u8,
        "array_write_number" => helper_fns::jit_helper_array_write_number as *const () as *const u8,
        "get_global_number" => helper_fns::jit_helper_get_global_number as *const () as *const u8,
        "set_global_number" => helper_fns::jit_helper_set_global_number as *const () as *const u8,
        "get_global_value" => helper_fns::jit_helper_get_global_value as *const () as *const u8,
        "set_global_value" => helper_fns::jit_helper_set_global_value as *const () as *const u8,
        "binary" => helper_fns::jit_helper_binary as *const () as *const u8,
        "unary" => helper_fns::jit_helper_unary as *const () as *const u8,
        "call" => helper_fns::jit_helper_call as *const () as *const u8,
        "call_method" => helper_fns::jit_helper_call_method as *const () as *const u8,
        other => unreachable!("helper table entry without a registered symbol: {other}"),
    }
}

/// Builds the CLIF signature of one helper from its [`PType`] table entry.
fn helper_signature(
    module: &JITModule,
    params: &[PType],
    rets: &[PType],
) -> cranelift_codegen::ir::Signature {
    let pointer = module.target_config().pointer_type();
    let mut signature = module.make_signature();
    for param in params {
        let ty = match param {
            PType::Ptr => pointer,
            PType::I32 => types::I32,
            PType::F64 => types::F64,
        };
        signature.params.push(AbiParam::new(ty));
    }
    for ret in rets {
        let ty = match ret {
            PType::Ptr => pointer,
            PType::I32 => types::I32,
            PType::F64 => types::F64,
        };
        signature.returns.push(AbiParam::new(ty));
    }
    signature
}

/// Imported helper `FuncRef`s for one compiled function, keyed by table name.
struct HelperRefs {
    map: HashMap<&'static str, FuncRef>,
}

impl HelperRefs {
    fn get(&self, name: &'static str) -> FuncRef {
        *self
            .map
            .get(name)
            .expect("helper table and helper refs are built from the same table")
    }
}

/// Tier-1 baseline JIT compiler: owns the Cranelift `JITModule` (one per VM,
/// behind `JitRuntime`) and the registry of compiled chunks.
pub struct JitCompiler {
    module: JITModule,
    context: Context,
    func_ctx: FunctionBuilderContext,
    ids: HashMap<&'static str, FuncId>,
    next_chunk_id: u32,
    compiled: HashMap<u32, JitCode>,
}

impl JitCompiler {
    /// Constructs the compiler with the host ISA and registers every runtime
    /// helper symbol. Fails loudly on an unsupported host (no silent
    /// interpreter fallback pretending to be a JIT).
    pub fn new() -> Result<Self, JitCompileError> {
        let mut flag_builder = settings::builder();
        flag_builder
            .set("use_colocated_libcalls", "false")
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;
        flag_builder
            .set("is_pic", "false")
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;
        flag_builder
            .set("opt_level", "speed")
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;
        let isa_builder = cranelift_native::builder()
            .map_err(|error| JitCompileError::UnsupportedHost(error.to_string()))?;
        let isa: OwnedTargetIsa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;
        let mut jit_builder = JITBuilder::with_isa(isa, default_libcall_names());
        for (name, _, _) in HELPERS {
            jit_builder.symbol(&helper_symbol(name), helper_address(name));
        }
        let mut module = JITModule::new(jit_builder);
        let mut ids = HashMap::new();
        for (name, params, rets) in HELPERS {
            let signature = helper_signature(&module, params, rets);
            let id = module
                .declare_function(&helper_symbol(name), Linkage::Import, &signature)
                .map_err(|error| JitCompileError::Module(error.to_string()))?;
            ids.insert(*name, id);
        }
        Ok(Self {
            module,
            context: Context::new(),
            func_ctx: FunctionBuilderContext::new(),
            ids,
            next_chunk_id: 0,
            compiled: HashMap::new(),
        })
    }

    /// Compiles `chunk` into native code. The chunk is rejected with
    /// [`JitCompileError::UnsupportedChunkShape`] when it is outside the
    /// Tier-1 v3 shape (structural gate or dataflow analysis failure).
    pub fn compile_chunk(&mut self, chunk: &Chunk) -> Result<JitCode, JitCompileError> {
        cfg::structural_ok(chunk).map_err(JitCompileError::UnsupportedChunkShape)?;
        let analysis =
            cfg::analyze(chunk).map_err(|reason| JitCompileError::UnsupportedChunkShape(reason))?;
        let constants: Rc<[crate::value::Value]> = chunk
            .constants
            .iter()
            .map(|constant| match constant {
                Constant::Number(value) => crate::value::Value::Number(*value),
                Constant::String(units) => crate::value::Value::String(JsString::from_utf16(units)),
                Constant::Boolean(value) => crate::value::Value::Boolean(*value),
                Constant::Null => crate::value::Value::Null,
                Constant::Undefined => crate::value::Value::Undefined,
                Constant::BigInt(limbs) => crate::value::Value::BigInt(
                    crate::value::Value::big_int(BigInt::from_slice(Sign::Plus, limbs)),
                ),
            })
            .collect();
        let ic_count = chunk
            .instructions
            .iter()
            .filter(|instruction| {
                matches!(
                    instruction,
                    Instruction::GetGlobal { .. }
                        | Instruction::SetGlobal { .. }
                        | Instruction::GetProp { .. }
                        | Instruction::SetProp { .. }
                )
            })
            .count();
        let ic: Rc<Vec<std::cell::Cell<IcEntry>>> = Rc::new(
            (0..ic_count)
                .map(|_| std::cell::Cell::new(IcEntry::EMPTY))
                .collect(),
        );
        let compiled = self.compile_inner(chunk, &analysis, &constants, Rc::clone(&ic));
        self.context.clear();
        compiled
    }

    fn compile_inner(
        &mut self,
        chunk: &Chunk,
        analysis: &Analysis,
        constants: &Rc<[crate::value::Value]>,
        ic: Rc<Vec<std::cell::Cell<IcEntry>>>,
    ) -> Result<JitCode, JitCompileError> {
        let chunk_id = self.next_chunk_id;
        self.next_chunk_id = self.next_chunk_id.wrapping_add(1).max(1);
        let pointer_type = self.module.target_config().pointer_type();
        let mut signature = self.module.make_signature();
        for _ in 0..12 {
            signature.params.push(AbiParam::new(pointer_type));
        }
        signature.returns.push(AbiParam::new(types::I32));
        let func_id = self
            .module
            .declare_function(
                &format!("baojs_tier1_chunk_{chunk_id}"),
                Linkage::Local,
                &signature,
            )
            .map_err(|error| JitCompileError::Module(error.to_string()))?;
        let mut refs_map = HashMap::new();
        for (name, _, _) in HELPERS {
            let id = self.ids[name];
            let func_ref = self.module.declare_func_in_func(id, &mut self.context.func);
            refs_map.insert(*name, func_ref);
        }
        let refs = HelperRefs { map: refs_map };
        // Note: `declare_func_in_func` mutates `self.context.func` (imports),
        // so the signature/name must be set AFTER it but BEFORE `new`.
        self.context.func.signature = signature.clone();
        self.context.func.name = UserFuncName::user(0, func_id.as_u32());
        let mut builder = FunctionBuilder::new(&mut self.context.func, &mut self.func_ctx);
        let register_count = chunk.registers as usize;
        {
            // Build first: an `Err` (unsupported shape / branch target outside
            // the analyzed blocks) must propagate BEFORE `finalize`, which
            // panics on the half-built function's unfilled blocks.
            let build_result = build_function(
                &mut builder,
                chunk,
                analysis,
                &refs,
                pointer_type,
                register_count,
                ic.as_ptr() as usize,
            );
            if let Err(error) = build_result {
                // Abandon the half-built function and reset the builder
                // context so the *next* compile starts from a clean slate —
                // the frontend's debug asserts reject a dirty context.
                drop(builder);
                self.context.func.clear();
                self.func_ctx = FunctionBuilderContext::new();
                return Err(error);
            }
            builder.seal_all_blocks();
            builder.finalize();
        }
        let mut control_plane = ControlPlane::default();
        self.context
            .compile(self.module.isa(), &mut control_plane)
            .map_err(|error| {
                // Debug of the kind carries the per-location VerifierError
                // details that the Display summary ("Verifier errors") drops.
                JitCompileError::Cranelift(format!("{:?}", error.inner))
            })?;
        let (bytes, alignment, relocs) = {
            let compiled = self
                .context
                .compiled_code()
                .ok_or_else(|| JitCompileError::Cranelift("compile produced no code".to_owned()))?;
            let bytes = compiled.code_buffer().to_vec();
            let alignment = u64::from(compiled.buffer.alignment);
            let relocs: Vec<ModuleReloc> = compiled
                .buffer
                .relocs()
                .iter()
                .map(|reloc| ModuleReloc::from_mach_reloc(reloc, &self.context.func, func_id))
                .collect();
            (bytes, alignment, relocs)
        };
        self.module
            .define_function_bytes(func_id, alignment, &bytes, &relocs)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;
        self.module
            .finalize_definitions()
            .map_err(|error| JitCompileError::Module(error.to_string()))?;
        let entry = self.module.get_finalized_function(func_id) as usize;
        self.module.clear_context(&mut self.context);
        let code = JitCode {
            entry,
            register_count,
            chunk_id,
            constants: Rc::clone(constants),
            ic,
        };
        self.compiled.insert(chunk_id, code.clone());
        Ok(code)
    }
}

/// The static peephole decisions computed once per chunk in
/// [`compute_c3_w2a_peepholes`] and consumed by [`lower_native`].
struct Peepholes {
    /// Consumer pc -> { forwarded operand register R -> source slot S }.
    load_forward: HashMap<usize, HashMap<u32, u32>>,
    /// `LoadReg` pcs whose `slot_copy` FFI was elided.
    skip_loadreg: std::collections::HashSet<usize>,
    /// Deopt resume pc -> ordered `(R, S)` slot repairs to emit after flush.
    deopt_repairs: HashMap<usize, Vec<(u32, u32)>>,
    /// Consumer pc -> `(ToPropertyKey.dst K, ToPropertyKey.src S, t_k pc)`.
    topk_elided: HashMap<usize, (u32, u32, usize)>,
    /// Elided `ToPropertyKey` pcs.
    skip_topk: std::collections::HashSet<usize>,
}

/// True when `instruction` reads `r` as a read-only operand of one of the
/// native consumer arms whose lowering honours `load_forward`. Returns the
/// list of registers forwarded by this instruction (empty if it does not
/// consume any forwarded operand).
fn forwarded_read_operands(instruction: &Instruction) -> Vec<u32> {
    match instruction {
        Instruction::GetProp { object, .. } => vec![*object],
        Instruction::SetProp { object, src, .. } | Instruction::DefineProp { object, src, .. } => {
            vec![*object, *src]
        }
        Instruction::Binary { lhs, rhs, .. } => vec![*lhs, *rhs],
        Instruction::Unary { src, .. } | Instruction::ToPropertyKey { src, .. } => vec![*src],
        Instruction::GetElem { object, key, .. } => vec![*object, *key],
        Instruction::SetElem {
            object, key, src, ..
        } => vec![*object, *key, *src],
        _ => Vec::new(),
    }
}

/// Counts total uses and defs of `r` across the whole chunk. Used to prove a
/// temporary is single-use and single-def (hence dead after its sole consumer
/// regardless of control flow, including backward jumps).
fn reg_uses_and_defs(chunk: &Chunk, r: u32) -> (usize, usize) {
    let mut uses = Vec::new();
    let mut defs = Vec::new();
    let mut use_count = 0usize;
    let mut def_count = 0usize;
    for instruction in &chunk.instructions {
        fusion_uses_defs(instruction, &mut uses, &mut defs);
        for &u in &uses {
            if u == r {
                use_count += 1;
            }
        }
        for &d in &defs {
            if d == r {
                def_count += 1;
            }
        }
    }
    (use_count, def_count)
}

/// True when lowering `pc` cannot deopt (no fallible helper call, no
/// `StepAction::Deopt`). Only such instructions may sit between an elided
/// `ToPropertyKey` and its consumer: a deopt in between would resume at a pc
/// after the `ToPropertyKey`, where the interpreter would read the stale
/// `K` slot.
fn instruction_infallible(chunk: &Chunk, analysis: &Analysis, pc: usize) -> bool {
    if analysis.action[pc] != StepAction::Native {
        return false;
    }
    match &chunk.instructions[pc] {
        Instruction::Const { .. } | Instruction::Pop { .. } => true,
        Instruction::LoadReg { slot, .. } | Instruction::Move { src: slot, .. } => {
            !is_cell_local(chunk, *slot)
        }
        Instruction::StoreReg { slot, .. } => !is_cell_local(chunk, *slot),
        Instruction::Binary { op, lhs, rhs, .. } => {
            let l = analysis.env_at[pc][*lhs as usize];
            let r = analysis.env_at[pc][*rhs as usize];
            (l.is_numeric_like() && r.is_numeric_like())
                || (matches!(op, BinaryOp::StrictEq | BinaryOp::StrictNe)
                    && matches!(
                        (l, r),
                        (RegKind::TypeOfTag(_), RegKind::StringConst(_))
                            | (RegKind::StringConst(_), RegKind::TypeOfTag(_))
                            | (RegKind::StringConst(_), RegKind::StringConst(_))
                    ))
        }
        _ => false,
    }
}

/// Static peepholes for C3-W2a:
/// - **A (LoadReg slot forwarding)**: when a `LoadReg { dst: R, slot: S }`
///   feeds exactly one read-only consumer in the same block within 8
///   instructions, no instruction between them uses or defines `S` or `R`,
///   the consumer is not a block start (no external jump can enter it), and
///   `R` is dead after the consumer, skip the `slot_copy` FFI and read `S`
///   directly in the consumer. Deopt resume points in `p+1..=consumer`
///   receive `(R, S)` slot repairs (valid because `S` is unchanged there).
/// - **B (Number `ToPropertyKey` elision)**: when `ToPropertyKey { dst: K,
///   src: S }` with `env[S] == Number` feeds a `GetElem`/`SetElem` key `K`
///   within 1–3 instructions in the same block, with no intervening def/use
///   of `K` or `S`, no later use of `K`, and a non-block-start consumer,
///   elide the helper and let the consumer read `S` directly. Any deopt from
///   the consumer resumes at the `ToPropertyKey` pc so the interpreter
///   re-materialises `K`.
fn compute_c3_w2a_peepholes(chunk: &Chunk, analysis: &Analysis) -> Peepholes {
    let mut out = Peepholes {
        load_forward: HashMap::new(),
        skip_loadreg: std::collections::HashSet::new(),
        deopt_repairs: HashMap::new(),
        topk_elided: HashMap::new(),
        skip_topk: std::collections::HashSet::new(),
    };
    let registers = chunk.registers as usize;
    let n = chunk.instructions.len();
    let mut uses = Vec::new();
    let mut defs = Vec::new();

    // --- A: LoadReg forwarding ---
    for (p, instruction) in chunk.instructions.iter().enumerate() {
        let Instruction::LoadReg { dst: r, slot: s } = instruction else {
            continue;
        };
        if is_cell_local(chunk, *s)
            || *r as usize >= registers
            || *s as usize >= registers
            || analysis.action[p] != StepAction::Native
        {
            continue;
        }
        let block = analysis.block_of[p];
        if block == usize::MAX || block >= analysis.blocks.len() {
            continue;
        }
        let end = analysis.blocks[block].end.min(p + 9).min(n);
        for consumer in (p + 1)..end {
            let operands = forwarded_read_operands(&chunk.instructions[consumer]);
            if !operands.contains(r) {
                continue;
            }
            // The consumer must not be a block start: a jump from elsewhere
            // could enter it with a different S.
            if analysis.block_of[consumer] != block || consumer == analysis.blocks[block].start {
                continue;
            }
            // A fusion-matching `Add` consumer (`add_take`) requires its lhs
            // register to stay distinct from `take_slot`; leave it alone.
            if let Instruction::Binary {
                dst: f_dst,
                op: BinaryOp::Add,
                lhs: f_lhs,
                rhs: f_rhs,
            } = &chunk.instructions[consumer]
                && add_take_fusion_slot(chunk, consumer, *f_dst, *f_lhs, *f_rhs).is_some()
            {
                break;
            }
            // Nothing between p and consumer may use or define S or R.
            let mut clean = true;
            for mid in (p + 1)..consumer {
                fusion_uses_defs(&chunk.instructions[mid], &mut uses, &mut defs);
                if uses.contains(s) || uses.contains(r) || defs.contains(s) || defs.contains(r) {
                    clean = false;
                    break;
                }
            }
            if !clean {
                break;
            }
            // R must be single-def at p and single-use at this consumer so
            // it is dead after the consumer under any control flow.
            let (uses_r, defs_r) = reg_uses_and_defs(chunk, *r);
            if uses_r != 1 || defs_r != 1 {
                break;
            }
            out.skip_loadreg.insert(p);
            out.load_forward.entry(consumer).or_default().insert(*r, *s);
            // Deopt resume points in p+1..=consumer still need R=S.
            for repair_pc in (p + 1)..=consumer {
                out.deopt_repairs
                    .entry(repair_pc)
                    .or_default()
                    .push((*r, *s));
            }
            break;
        }
    }

    // --- B: Number ToPropertyKey elision ---
    for (t, instruction) in chunk.instructions.iter().enumerate() {
        let Instruction::ToPropertyKey { dst: k, src: s } = instruction else {
            continue;
        };
        if analysis.action[t] != StepAction::Native || *k as usize >= registers {
            continue;
        }
        // Apply Task A forwarding at t to obtain the effective Number source.
        let eff_s = out
            .load_forward
            .get(&t)
            .and_then(|map| map.get(s))
            .copied()
            .unwrap_or(*s);
        if eff_s as usize >= registers
            || is_cell_local(chunk, eff_s)
            || *k == eff_s
            || *k == *s
            || !matches!(analysis.env_at[t][eff_s as usize], RegKind::Number)
        {
            continue;
        }
        let block = analysis.block_of[t];
        if block == usize::MAX || block >= analysis.blocks.len() {
            continue;
        }
        let end = analysis.blocks[block].end.min(t + 4).min(n);
        for consumer in (t + 1)..end {
            let is_elem = matches!(
                chunk.instructions[consumer],
                Instruction::GetElem { key, .. } | Instruction::SetElem { key, .. } if key == *k
            );
            if !is_elem {
                continue;
            }
            if analysis.block_of[consumer] != block || consumer == analysis.blocks[block].start {
                continue;
            }
            // The consumer itself must be fully lowered natively: if it were
            // a `StepAction::Deopt` point, the interpreter would resume at the
            // consumer pc with the elided `K` still unmaterialised.
            if analysis.action[consumer] != StepAction::Native {
                continue;
            }
            let mut clean = true;
            for mid in (t + 1)..consumer {
                fusion_uses_defs(&chunk.instructions[mid], &mut uses, &mut defs);
                if uses.contains(k)
                    || uses.contains(&eff_s)
                    || defs.contains(k)
                    || defs.contains(&eff_s)
                    || !instruction_infallible(chunk, analysis, mid)
                {
                    clean = false;
                    break;
                }
            }
            let (uses_k, defs_k) = reg_uses_and_defs(chunk, *k);
            if !clean || uses_k != 1 || defs_k != 1 {
                break;
            }
            out.skip_topk.insert(t);
            out.topk_elided.insert(consumer, (*k, eff_s, t));
            break;
        }
    }

    out
}

/// Lowers the whole chunk body (stage-B v3): entry parameter loads + guard,
/// one CLIF block per reachable bytecode block, per-instruction lowering with
/// slot-resident materialisation (rule M) and slot-shadow writes (rule W),
/// deferred deopt/throw slow paths, and the fall-through deopt.
///
/// Borrow discipline (stage-A): every value passed into a `builder.ins()`
/// call is computed into a local first — no `builder`-using expression may
/// appear inside another `builder` method's argument list, and no closure
/// captures `builder`.
fn build_function(
    builder: &mut FunctionBuilder<'_>,
    chunk: &Chunk,
    analysis: &Analysis,
    refs: &HelperRefs,
    pointer_type: types::Type,
    register_count: usize,
    ic_base: usize,
) -> Result<(), JitCompileError> {
    let entry_block = builder.create_block();
    builder.switch_to_block(entry_block);
    builder.append_block_params_for_function_params(entry_block);
    let block_params = builder.block_params(entry_block).to_vec();
    let registers_param = block_params[0];
    let count_param = block_params[1];
    let out_param = block_params[2];
    let vm_param = block_params[3];
    let constants_param = block_params[4];
    let cells_param = block_params[6];
    let cell_count_param = block_params[7];
    let upvalues_param = block_params[8];
    let upvalue_count_param = block_params[9];
    let params_f64_param = block_params[10];
    let flags_param = block_params[11];
    let _ = block_params[5]; // constant_count: unused by the generated code

    if analysis.blocks.is_empty() {
        // An empty instruction stream: the interpreter reports an out-of-range
        // pc; the deopt with resume pc 0 reproduces that error path. The
        // register array already holds the true entry values, so no flush.
        let deopt_block = builder.create_block();
        builder.ins().jump(deopt_block, &[]);
        builder.switch_to_block(deopt_block);
        emit_deopt_return(builder, refs, DeoptReason::UnsupportedInstruction, 0);
        return Ok(());
    }

    // One SSA variable per bytecode register; the fresh-frame placeholder
    // (`undefined` → NaN) is defined in the entry block, which dominates every
    // reachable block. Every write of an SSA-typed value keeps the var in
    // sync (rule W for slot-resident destinations), so the var is readable
    // whenever the static kind is SSA.
    let mut vars: Vec<Variable> = Vec::with_capacity(register_count);
    for _ in 0..register_count {
        let var = builder.declare_var(types::F64);
        let placeholder = undefined_placeholder(builder);
        builder.def_var(var, placeholder);
        vars.push(var);
    }
    // Fast-call trust flag: bit 0 set means the caller prepared a fresh frame
    // (all registers `Undefined` plus `Number` parameters) and handed the
    // parameter `f64`s in `params_f64`, so the entry guard is unnecessary and
    // each parameter is loaded straight from its `params_f64` slot.
    let one_usize = slot_i(builder, pointer_type, 1);
    let trusted_bits = builder.ins().band(flags_param, one_usize);
    let zero_usize = slot_i(builder, pointer_type, 0);
    let trusted = builder
        .ins()
        .icmp(IntCC::NotEqual, trusted_bits, zero_usize);

    let entry_deopt_block = builder.create_block();
    let fallthrough_deopt_block = builder.create_block();
    let clif_blocks: Vec<Block> = (0..analysis.blocks.len())
        .map(|_| builder.create_block())
        .collect();
    let first_block = clif_blocks[0];

    let peepholes = compute_c3_w2a_peepholes(chunk, analysis);
    let ctx = Ctx {
        chunk,
        analysis,
        refs,
        registers_param,
        out_param,
        vm_param,
        constants_param,
        cells_param,
        cell_count_param,
        upvalues_param,
        upvalue_count_param,
        pointer_type,
        vars: &vars,
        status_var: builder.declare_var(types::I32),
        slow_paths: std::cell::RefCell::new(Vec::new()),
        throw_block: builder.create_block(),
        ic_base,
        ic_next: std::cell::Cell::new(0),
        obj_layout: helper_fns::object_layout(),
        load_forward: peepholes.load_forward,
        skip_loadreg: peepholes.skip_loadreg,
        deopt_repairs: peepholes.deopt_repairs,
        topk_elided: peepholes.topk_elided,
        skip_topk: peepholes.skip_topk,
    };
    let zero_status = iconst_i32(builder, 0);
    builder.def_var(ctx.status_var, zero_status);

    // Entry dispatch: the fast-call driver sets `flags` bit 0 after filling the
    // register array with fresh `Undefined` slots plus `Number` parameters and
    // handing the parameter `f64`s in `params_f64`. The trusted path skips the
    // entry invariant guard; the untrusted (interpreter) path keeps the
    // original guard so it can deopt on a mismatched fresh frame. The two
    // parameter-loading paths merge at `params_block` and converge to
    // `first_block`.
    let trusted_block = builder.create_block();
    let guard_block = builder.create_block();
    let params_block = builder.create_block();
    builder
        .ins()
        .brif(trusted, trusted_block, &[], guard_block, &[]);

    // Trusted path: jump into the shared parameter dispatch.
    builder.switch_to_block(trusted_block);
    builder.ins().jump(params_block, &[]);

    // Guarded path (interpreter frame entry): parameters are Numbers and every
    // other register is Undefined (fresh frame). A failed guard deopts with
    // resume pc 0 — sound because native code has not modified any state at
    // this point, and the driver rejects the chunk so no retry loop forms.
    builder.switch_to_block(guard_block);
    let guard_status = if chunk.parameters == 0 {
        let call = builder
            .ins()
            .call(refs.get("check_entry"), &[registers_param, count_param]);
        builder.inst_results(call)[0]
    } else {
        let params = slot_i(builder, pointer_type, chunk.parameters as usize);
        let call = builder.ins().call(
            refs.get("check_entry_params"),
            &[registers_param, count_param, params],
        );
        builder.inst_results(call)[0]
    };
    let zero = iconst_i32(builder, 0);
    let guard_ok = builder.ins().icmp(IntCC::Equal, guard_status, zero);
    builder
        .ins()
        .brif(guard_ok, params_block, &[], entry_deopt_block, &[]);

    builder.switch_to_block(entry_deopt_block);
    emit_deopt_return(builder, refs, DeoptReason::EntryInvariant, 0);

    // Parameter register dispatch. On the trusted path each parameter is a
    // direct `params_f64[8 * i]` load; on the guarded path it is read from the
    // frame register slot by `param_number`. The two arms merge through an
    // `F64` block parameter, mirroring the `BinaryOp::Rem`
    // int_block/helper_block/merge_block diamond.
    builder.switch_to_block(params_block);
    for index in 0..chunk.parameters as usize {
        let trusted_param_block = builder.create_block();
        let helper_param_block = builder.create_block();
        let merge_param_block = builder.create_block();
        builder.append_block_param(merge_param_block, types::F64);
        builder
            .ins()
            .brif(trusted, trusted_param_block, &[], helper_param_block, &[]);

        builder.switch_to_block(trusted_param_block);
        let offset = (8 * index) as i32;
        let loaded = builder
            .ins()
            .load(types::F64, MemFlags::trusted(), params_f64_param, offset);
        builder
            .ins()
            .jump(merge_param_block, &[BlockArg::from(loaded)]);

        builder.switch_to_block(helper_param_block);
        let slot = slot_i(builder, pointer_type, index);
        let call = builder
            .ins()
            .call(refs.get("param_number"), &[registers_param, slot]);
        let value = builder.inst_results(call)[0];
        builder
            .ins()
            .jump(merge_param_block, &[BlockArg::from(value)]);

        builder.switch_to_block(merge_param_block);
        let merged = builder.block_params(merge_param_block)[0];
        builder.def_var(vars[index], merged);
    }
    builder.ins().jump(first_block, &[]);

    let n = chunk.instructions.len();
    for (block_index, block) in analysis.blocks.iter().enumerate() {
        builder.switch_to_block(clif_blocks[block_index]);
        let mut terminated = false;
        for pc in block.start..block.end {
            if analysis.action[pc] == StepAction::Deopt {
                emit_flush(builder, &ctx, pc);
                emit_deopt_repairs(builder, &ctx, pc);
                emit_deopt_return(
                    builder,
                    refs,
                    DeoptReason::UnsupportedInstruction,
                    i32::try_from(pc).unwrap_or(i32::MAX),
                );
                terminated = true;
                break;
            }
            if lower_native(builder, &ctx, pc, &clif_blocks, fallthrough_deopt_block)? {
                terminated = true;
                break;
            }
        }
        if terminated {
            continue;
        }
        // Fall through to the next bytecode block, or off the end of the
        // instruction stream (the interpreter reports an out-of-range pc).
        if block.end < n {
            let next_index = analysis.block_of[block.end];
            if next_index == usize::MAX {
                return Err(JitCompileError::UnsupportedChunkShape(
                    "fall-through leads to an unanalyzed block",
                ));
            }
            builder.ins().jump(clif_blocks[next_index], &[]);
        } else {
            builder.ins().jump(fallthrough_deopt_block, &[]);
        }
    }

    builder.switch_to_block(fallthrough_deopt_block);
    emit_deopt_repairs(builder, &ctx, n);
    let resume_pc = i32::try_from(n).unwrap_or(i32::MAX);
    emit_deopt_return(
        builder,
        refs,
        DeoptReason::UnsupportedInstruction,
        resume_pc,
    );

    fill_slow_paths(builder, &ctx, refs);
    Ok(())
}

/// The per-function lowering context shared by every instruction arm.
struct Ctx<'a> {
    chunk: &'a Chunk,
    analysis: &'a Analysis,
    refs: &'a HelperRefs,
    registers_param: Value,
    out_param: Value,
    vm_param: Value,
    constants_param: Value,
    cells_param: Value,
    cell_count_param: Value,
    upvalues_param: Value,
    upvalue_count_param: Value,
    pointer_type: types::Type,
    vars: &'a [Variable],
    /// Status of the last fallible helper call (`0` ok, `-1` deopt, `-2`
    /// throw); read by the deferred slow-path blocks.
    status_var: Variable,
    /// `(resume_pc, slow_check_block, deopt_block)` triples deferred from every
    /// fallible helper call site. `resume_pc` is normally the instruction pc,
    /// but may point earlier when a `ToPropertyKey` was elided (C3-W2a B).
    slow_paths: std::cell::RefCell<Vec<(usize, Block, Block)>>,
    /// Shared `return -2` block for pending JS exceptions.
    throw_block: Block,
    /// Base address of this function's IC slot array (0 when none). Per-site
    /// pointers are `ic_base + site_index * size_of::<Cell<IcEntry>>()`.
    ic_base: usize,
    /// Per-function counter assigning IC site indices in bytecode order.
    ic_next: std::cell::Cell<usize>,
    /// Process-stable runtime-measured layout constants for CLIF inline guards.
    obj_layout: &'static helper_fns::JitObjectLayout,
    /// C3-W2a A: consumer pc -> { forwarded operand register R -> source slot S }.
    load_forward: HashMap<usize, HashMap<u32, u32>>,
    /// C3-W2a A: LoadReg pcs whose `slot_copy` FFI was elided.
    skip_loadreg: std::collections::HashSet<usize>,
    /// C3-W2a A: deopt pc -> ordered `(R, S)` slot repairs to emit after flush.
    deopt_repairs: HashMap<usize, Vec<(u32, u32)>>,
    /// C3-W2a B: consumer pc -> `(ToPropertyKey.dst K, ToPropertyKey.src S, t_k pc)`.
    topk_elided: HashMap<usize, (u32, u32, usize)>,
    /// C3-W2a B: elided `ToPropertyKey` pcs.
    skip_topk: std::collections::HashSet<usize>,
}

impl Ctx<'_> {
    /// A register index as a pointer-width CLIF value.
    fn slot(&self, builder: &mut FunctionBuilder<'_>, register: u32) -> Value {
        slot_i(builder, self.pointer_type, register as usize)
    }

    /// C3-W2a A: effective register to read at `pc` after applying
    /// `skip_loadreg` forwarding (`load_forward` maps a forwarded register R
    /// onto its authoritative slot S); returns `register` unchanged when no
    /// forward applies at `pc`.
    fn forwarded_register(&self, pc: usize, register: u32) -> u32 {
        self.load_forward
            .get(&pc)
            .and_then(|map| map.get(&register))
            .copied()
            .unwrap_or(register)
    }
}

/// Zero placeholder of an SSA register: `Undefined` (ToNumber = NaN).
fn undefined_placeholder(builder: &mut FunctionBuilder<'_>) -> Value {
    builder.ins().f64const(RegKind::Undefined.placeholder())
}

/// `iconst(pointer_type, slot)`: a register index as a pointer-width value.
fn slot_i(builder: &mut FunctionBuilder<'_>, pointer_type: types::Type, slot: usize) -> Value {
    builder.ins().iconst(pointer_type, slot as i64)
}

/// `iconst(types::I32, value)`.
fn iconst_i32(builder: &mut FunctionBuilder<'_>, value: i32) -> Value {
    builder.ins().iconst(types::I32, i64::from(value))
}

/// Whether `slot` is a declared cell local of `chunk`.
fn is_cell_local(chunk: &Chunk, slot: u32) -> bool {
    chunk
        .locals
        .iter()
        .any(|local| local.slot == slot && local.cell)
}

/// The kind a register holds after the instruction at `pc` executes: the
/// post-step environment the lowering uses to classify results and writes.
fn env_after_step(chunk: &Chunk, analysis: &Analysis, pc: usize) -> Vec<RegKind> {
    let mut after = analysis.env_at[pc].clone();
    cfg::step(chunk, &chunk.instructions[pc], &mut after);
    after
}

/// Emits every deferred slow path: the shared `return -2` throw block and one
/// `status == -1 → flush + jit_deopt(pc) → return -1` block per call site.
fn fill_slow_paths(builder: &mut FunctionBuilder<'_>, ctx: &Ctx<'_>, refs: &HelperRefs) {
    builder.switch_to_block(ctx.throw_block);
    let threw = iconst_i32(builder, -2);
    builder.ins().return_(&[threw]);
    for (resume_pc, slow_check, deopt_block) in ctx.slow_paths.borrow().iter() {
        builder.switch_to_block(*slow_check);
        let status = builder.use_var(ctx.status_var);
        let minus_one = iconst_i32(builder, -1);
        let is_deopt = builder.ins().icmp(IntCC::Equal, status, minus_one);
        builder
            .ins()
            .brif(is_deopt, *deopt_block, &[], ctx.throw_block, &[]);
        builder.switch_to_block(*deopt_block);
        emit_flush(builder, ctx, *resume_pc);
        emit_deopt_repairs(builder, ctx, *resume_pc);
        emit_deopt_return(
            builder,
            refs,
            DeoptReason::UnsupportedInstruction,
            i32::try_from(*resume_pc).unwrap_or(i32::MAX),
        );
    }
}

/// Flushes every non-slot-resident register from its CLIF variable into the
/// frame register array before a deopt: SSA numeric-like kinds write their
/// exact placeholder through `set_register`, `TypeOfTag` writes the interned
/// typeof token through `set_register_typeof`. Slot-resident registers need
/// no flush — the frame slot is authoritative (rule W keeps it current).
fn emit_flush(builder: &mut FunctionBuilder<'_>, ctx: &Ctx<'_>, pc: usize) {
    for (register, kind) in ctx.analysis.env_at[pc].iter().enumerate() {
        if ctx.analysis.slot_resident[register] {
            continue;
        }
        match *kind {
            RegKind::Undefined | RegKind::Null | RegKind::Number | RegKind::Boolean => {
                let tag = kind.tag_code().expect("numeric kinds carry a tag");
                let value = builder.use_var(ctx.vars[register]);
                let slot = ctx.slot(builder, register as u32);
                let tag_value = iconst_i32(builder, tag);
                builder.ins().call(
                    ctx.refs.get("set_register"),
                    &[ctx.registers_param, slot, value, tag_value],
                );
            }
            RegKind::TypeOfTag(tag) => {
                let slot = ctx.slot(builder, register as u32);
                let tag_value = iconst_i32(builder, i32::from(tag));
                builder.ins().call(
                    ctx.refs.get("set_register_typeof"),
                    &[ctx.registers_param, slot, tag_value],
                );
            }
            // StringConst/Heap/Unknown imply slot-resident (is_slot), so a
            // non-resident register never holds them.
            RegKind::StringConst(_) | RegKind::Heap | RegKind::Unknown => {
                unreachable!("slot-resident kind on a non-resident register at pc {pc}")
            }
        }
    }
}

/// Emit the helper-call deopt sequence: `jit_deopt(status, resume_pc)` records
/// the pending deopt in a thread-local and returns `-1`, which is forwarded as
/// the native function's return value.
fn emit_deopt_return(
    builder: &mut FunctionBuilder<'_>,
    refs: &HelperRefs,
    reason: DeoptReason,
    resume_pc: i32,
) {
    let status = iconst_i32(builder, reason.status_code());
    let resume = iconst_i32(builder, resume_pc);
    let call = builder.ins().call(refs.get("deopt"), &[status, resume]);
    let result = builder.inst_results(call)[0];
    builder.ins().return_(&[result]);
}

/// Shared tail of a fallible helper call: record the status, branch
/// `status == 0 → continue`, otherwise to the per-pc slow path (`-1` deopts
/// the frame, `-2` returns the pending JS exception).
fn finish_fallible(
    builder: &mut FunctionBuilder<'_>,
    ctx: &Ctx<'_>,
    pc: usize,
    call: cranelift_codegen::ir::Inst,
) {
    finish_fallible_at(builder, ctx, pc, None, call);
}

/// Same as [`finish_fallible`] with an explicit deopt `resume_pc` override:
/// used when an elided `ToPropertyKey` must be re-executed by the interpreter
/// on the slow path (C3-W2a B).
fn finish_fallible_at(
    builder: &mut FunctionBuilder<'_>,
    ctx: &Ctx<'_>,
    pc: usize,
    resume_override: Option<usize>,
    call: cranelift_codegen::ir::Inst,
) {
    let status = builder.inst_results(call)[0];
    builder.def_var(ctx.status_var, status);
    let zero = iconst_i32(builder, 0);
    let ok = builder.ins().icmp(IntCC::Equal, status, zero);
    let ok_block = builder.create_block();
    let slow_check = builder.create_block();
    builder.ins().brif(ok, ok_block, &[], slow_check, &[]);
    ctx.slow_paths.borrow_mut().push((
        resume_override.unwrap_or(pc),
        slow_check,
        builder.create_block(),
    ));
    builder.switch_to_block(ok_block);
}

/// @trace REQ-BAOJS-042 D2a W2.1-lite: inline Number-slot `GetProp` fast path.
///
/// Emits the IC-hit guard chain straight into CLIF: IC entry (shape_id != 0,
/// offset != u32::MAX) -> object slot tag == TAG_OBJECT -> RefCell borrow flag
/// == 0 -> Shape.id == cached shape_id -> global shape epoch == cached epoch ->
/// offset < slots.len() -> slot tag == TAG_NUMBER. Each failed check branches
/// to `miss_block` (the caller runs the ordinary `get_prop_ic` helper there).
/// On hit the f64 payload is loaded from slots[offset], written to dst's SSA
/// var and stored (tag + f64) directly into the dst frame slot, then jumps
/// to `done_block`. All offsets come from the runtime-measured JitObjectLayout.
fn emit_inline_getprop_guard(
    builder: &mut FunctionBuilder<'_>,
    ctx: &Ctx<'_>,
    dst: u32,
    object_slot: Value,
    ic_ptr: Value,
    miss_block: Block,
    done_block: Block,
) {
    let layout = ctx.obj_layout;
    let ptr_t = ctx.pointer_type;
    let trusted = MemFlags::trusted();
    let zero32 = iconst_i32(builder, 0);
    let minus_one = iconst_i32(builder, -1);
    let zero_ptr = builder.ins().iconst(ptr_t, 0);
    let value_size_v = builder.ins().iconst(ptr_t, layout.value_size as i64);
    let tag_off_v = builder.ins().iconst(ptr_t, layout.tag_off as i64);
    let payload_off_v = builder.ins().iconst(ptr_t, layout.payload_off as i64);
    let tag_object_v = iconst_i32(builder, layout.tag_object as i32);
    let tag_number_v = iconst_i32(builder, layout.tag_number as i32);

    // IC entry (#[repr(C)] epoch@0, shape_id@4, offset@8).
    let ic_epoch = builder.ins().load(types::I32, trusted, ic_ptr, 0);
    let four_v = builder.ins().iconst(ptr_t, 4);
    let ic_shape_addr = builder.ins().iadd(ic_ptr, four_v);
    let ic_shape = builder.ins().load(types::I32, trusted, ic_shape_addr, 0);
    let eight_v = builder.ins().iconst(ptr_t, 8);
    let ic_offset_addr = builder.ins().iadd(ic_ptr, eight_v);
    let ic_offset = builder.ins().load(types::I32, trusted, ic_offset_addr, 0);

    // Guard 1: shape_id != 0.
    let c1 = builder.ins().icmp(IntCC::NotEqual, ic_shape, zero32);
    let ok1 = builder.create_block();
    builder.ins().brif(c1, ok1, &[], miss_block, &[]);
    builder.switch_to_block(ok1);
    // Guard 2: offset != u32::MAX.
    let c2 = builder.ins().icmp(IntCC::NotEqual, ic_offset, minus_one);
    let ok2 = builder.create_block();
    builder.ins().brif(c2, ok2, &[], miss_block, &[]);
    builder.switch_to_block(ok2);
    // Guard 3: object slot tag == TAG_OBJECT.
    let obj_byte = builder.ins().imul(object_slot, value_size_v);
    let obj_base = builder.ins().iadd(ctx.registers_param, obj_byte);
    let obj_tag_addr = builder.ins().iadd(obj_base, tag_off_v);
    let obj_tag_i8 = builder.ins().load(types::I8, trusted, obj_tag_addr, 0);
    let obj_tag = builder.ins().uextend(types::I32, obj_tag_i8);
    let c3 = builder.ins().icmp(IntCC::Equal, obj_tag, tag_object_v);
    let ok3 = builder.create_block();
    builder.ins().brif(c3, ok3, &[], miss_block, &[]);
    builder.switch_to_block(ok3);
    // Guard 4: RefCell borrow flag == 0.
    let obj_payload_addr = builder.ins().iadd(obj_base, payload_off_v);
    let payload = builder.ins().load(ptr_t, trusted, obj_payload_addr, 0);
    let rcbox_off_v = builder.ins().iconst(ptr_t, layout.rcbox_value_off as i64);
    let refcell = builder.ins().iadd(payload, rcbox_off_v);
    let borrow_off_v = builder
        .ins()
        .iconst(ptr_t, layout.refcell_borrow_off as i64);
    let borrow_addr = builder.ins().iadd(refcell, borrow_off_v);
    let borrow = builder.ins().load(ptr_t, trusted, borrow_addr, 0);
    let c4 = builder.ins().icmp(IntCC::Equal, borrow, zero_ptr);
    let ok4 = builder.create_block();
    builder.ins().brif(c4, ok4, &[], miss_block, &[]);
    builder.switch_to_block(ok4);
    // Guard 5: Shape.id == ic.shape_id.
    let refcell_value_off_v = builder.ins().iconst(ptr_t, layout.refcell_value_off as i64);
    let obj_data = builder.ins().iadd(refcell, refcell_value_off_v);
    let shape_field_off_v = builder.ins().iconst(ptr_t, layout.shape_field_off as i64);
    let shape_field_addr = builder.ins().iadd(obj_data, shape_field_off_v);
    let shape_ptr = builder.ins().load(ptr_t, trusted, shape_field_addr, 0);
    let shape_rcbox_off_v = builder
        .ins()
        .iconst(ptr_t, layout.shape_rcbox_value_off as i64);
    let shape_data = builder.ins().iadd(shape_ptr, shape_rcbox_off_v);
    let shape_id_off_v = builder.ins().iconst(ptr_t, layout.shape_id_off as i64);
    let shape_id_addr = builder.ins().iadd(shape_data, shape_id_off_v);
    let shape_id = builder.ins().load(types::I32, trusted, shape_id_addr, 0);
    let c5 = builder.ins().icmp(IntCC::Equal, shape_id, ic_shape);
    let ok5 = builder.create_block();
    builder.ins().brif(c5, ok5, &[], miss_block, &[]);
    builder.switch_to_block(ok5);
    // Guard 6: global epoch == ic.epoch.
    let epoch_addr = builder.ins().iconst(ptr_t, layout.epoch_addr as i64);
    let epoch = builder.ins().load(types::I32, trusted, epoch_addr, 0);
    let c6 = builder.ins().icmp(IntCC::Equal, epoch, ic_epoch);
    let ok6 = builder.create_block();
    builder.ins().brif(c6, ok6, &[], miss_block, &[]);
    builder.switch_to_block(ok6);
    // Guard 7: offset < slots.len().
    let slots_field_off_v = builder.ins().iconst(ptr_t, layout.slots_field_off as i64);
    let slots_vec = builder.ins().iadd(obj_data, slots_field_off_v);
    let vec_ptr_off_v = builder.ins().iconst(ptr_t, layout.vec_ptr_off as i64);
    let slots_ptr_addr = builder.ins().iadd(slots_vec, vec_ptr_off_v);
    let slots_ptr = builder.ins().load(ptr_t, trusted, slots_ptr_addr, 0);
    let vec_len_off_v = builder.ins().iconst(ptr_t, layout.vec_len_off as i64);
    let len_addr = builder.ins().iadd(slots_vec, vec_len_off_v);
    let slots_len = builder.ins().load(ptr_t, trusted, len_addr, 0);
    let offset_wide = builder.ins().uextend(ptr_t, ic_offset);
    let c7 = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, offset_wide, slots_len);
    let ok7 = builder.create_block();
    builder.ins().brif(c7, ok7, &[], miss_block, &[]);
    builder.switch_to_block(ok7);
    // Guard 8: slot tag == TAG_NUMBER.
    let slot_byte = builder.ins().imul(offset_wide, value_size_v);
    let slot_addr = builder.ins().iadd(slots_ptr, slot_byte);
    let slot_tag_addr = builder.ins().iadd(slot_addr, tag_off_v);
    let slot_tag_i8 = builder.ins().load(types::I8, trusted, slot_tag_addr, 0);
    let slot_tag = builder.ins().uextend(types::I32, slot_tag_i8);
    let c8 = builder.ins().icmp(IntCC::Equal, slot_tag, tag_number_v);
    let hit_block = builder.create_block();
    builder.ins().brif(c8, hit_block, &[], miss_block, &[]);
    builder.switch_to_block(hit_block);
    // HIT: f64 from slots[offset] -> dst var + dst frame slot (tag + f64).
    let payload_src = builder.ins().iadd(slot_addr, payload_off_v);
    let value = builder.ins().load(types::F64, trusted, payload_src, 0);
    builder.def_var(ctx.vars[dst as usize], value);
    let dst_idx = ctx.slot(builder, dst);
    let dst_byte = builder.ins().imul(dst_idx, value_size_v);
    let dst_base = builder.ins().iadd(ctx.registers_param, dst_byte);
    let dst_tag_addr = builder.ins().iadd(dst_base, tag_off_v);
    let tag_i8 = builder.ins().ireduce(types::I8, tag_number_v);
    builder.ins().store(trusted, tag_i8, dst_tag_addr, 0);
    let dst_payload_addr = builder.ins().iadd(dst_base, payload_off_v);
    builder.ins().store(trusted, value, dst_payload_addr, 0);
    builder.ins().jump(done_block, &[]);
}

/// Emits the deferred `slot_copy` repairs for an elided `LoadReg` (C3-W2a A).
/// Called AFTER [`emit_flush`] so a non-slot-resident source slot already holds
/// its freshly flushed authoritative value.
fn emit_deopt_repairs(builder: &mut FunctionBuilder<'_>, ctx: &Ctx<'_>, pc: usize) {
    let Some(repairs) = ctx.deopt_repairs.get(&pc) else {
        return;
    };
    for &(r, s) in repairs {
        let dst_slot = ctx.slot(builder, r);
        let src_slot = ctx.slot(builder, s);
        builder.ins().call(
            ctx.refs.get("slot_copy"),
            &[ctx.registers_param, dst_slot, src_slot],
        );
    }
}

/// Local mirror of `cfg::instruction_uses_defs` (cfg.rs is outside this
/// file's write domain): pushes the registers an instruction reads/writes with
/// the same conservative semantics (unknown instructions count every operand
/// as a use, no def). Used solely by [`add_take_fusion_slot`].
fn fusion_uses_defs(instruction: &Instruction, uses: &mut Vec<u32>, defs: &mut Vec<u32>) {
    uses.clear();
    defs.clear();
    match instruction {
        Instruction::Const { dst, .. } => defs.push(*dst),
        Instruction::LoadReg { dst, slot } => {
            uses.push(*slot);
            defs.push(*dst);
        }
        Instruction::Move { dst, src } | Instruction::Unary { dst, src, .. } => {
            uses.push(*src);
            defs.push(*dst);
        }
        Instruction::StoreReg { slot, src } | Instruction::InitReg { slot, src } => {
            uses.push(*src);
            defs.push(*slot);
        }
        Instruction::Binary { dst, lhs, rhs, .. } => {
            uses.push(*lhs);
            uses.push(*rhs);
            defs.push(*dst);
        }
        Instruction::Jump { .. } | Instruction::ReturnUndefined => {}
        Instruction::JumpIfFalse { condition, .. } | Instruction::JumpIfTrue { condition, .. } => {
            uses.push(*condition);
        }
        Instruction::Call {
            dst,
            function,
            args,
        } => {
            uses.push(*function);
            uses.extend(args.iter().copied());
            defs.push(*dst);
        }
        Instruction::CallMethod {
            dst,
            function,
            this,
            args,
        } => {
            uses.push(*function);
            uses.push(*this);
            uses.extend(args.iter().copied());
            defs.push(*dst);
        }
        Instruction::Return { src }
        | Instruction::SetGlobal { src, .. }
        | Instruction::InitGlobal { src, .. }
        | Instruction::DefineGlobal { src, .. }
        | Instruction::Throw { src }
        | Instruction::SetUpvalue { src, .. } => uses.push(*src),
        Instruction::Pop { src } => defs.push(*src),
        Instruction::MakeFunction { dst, .. }
        | Instruction::GetGlobal { dst, .. }
        | Instruction::GetGlobalOrUndefined { dst, .. }
        | Instruction::TypeOfGlobal { dst, .. }
        | Instruction::LoadSelf { dst }
        | Instruction::NewObject { dst }
        | Instruction::NewArray { dst, .. }
        | Instruction::GetUpvalue { dst, .. } => defs.push(*dst),
        Instruction::GetProp { dst, object, .. } => {
            uses.push(*object);
            defs.push(*dst);
        }
        Instruction::SetProp { object, src, .. } | Instruction::DefineProp { object, src, .. } => {
            uses.push(*object);
            uses.push(*src);
        }
        Instruction::GetElem { dst, object, key } => {
            uses.push(*object);
            uses.push(*key);
            defs.push(*dst);
        }
        Instruction::SetElem {
            object, key, src, ..
        }
        | Instruction::DefineElem { object, key, src } => {
            uses.push(*object);
            uses.push(*key);
            uses.push(*src);
        }
        Instruction::ToPropertyKey { dst, src } => {
            uses.push(*src);
            defs.push(*dst);
        }
        Instruction::ResetLexical { slots } => defs.extend(slots.iter().copied()),
        _ => {
            // Conservative fallback for every other instruction: every
            // register operand is a use (no defs), matching cfg.rs.
            let mut operands = Vec::new();
            collect_instruction_registers(instruction, &mut operands);
            uses.extend(operands);
        }
    }
}

/// Conservative register-operand collection for the `fusion_uses_defs`
/// fallback (mirrors `cfg::instruction_registers` without accessing its
/// private implementation).
fn collect_instruction_registers(instruction: &Instruction, out: &mut Vec<u32>) {
    match instruction {
        Instruction::Const { dst, .. }
        | Instruction::MakeFunction { dst, .. }
        | Instruction::GetGlobal { dst, .. }
        | Instruction::GetGlobalOrUndefined { dst, .. }
        | Instruction::TypeOfGlobal { dst, .. }
        | Instruction::LoadSelf { dst }
        | Instruction::NewObject { dst }
        | Instruction::NewArray { dst, .. }
        | Instruction::GetUpvalue { dst, .. }
        | Instruction::SuperProp { dst, .. }
        | Instruction::LoadNewTarget { dst }
        | Instruction::LoadThis { dst }
        | Instruction::LoadArg { dst, .. }
        | Instruction::ArgCount { dst }
        | Instruction::RestArgs { dst, .. }
        | Instruction::GeneratorCreate { dst, .. } => out.push(*dst),
        Instruction::ReturnUndefined | Instruction::Jump { .. } | Instruction::TryPop => {}
        Instruction::LoadReg { dst, slot }
        | Instruction::Move { dst, src: slot }
        | Instruction::Unary { dst, src: slot, .. }
        | Instruction::GetProp {
            dst, object: slot, ..
        }
        | Instruction::ToPropertyKey { dst, src: slot }
        | Instruction::SuperElem { dst, key: slot }
        | Instruction::ClassProto { dst, parent: slot }
        | Instruction::OwnKeys { dst, source: slot }
        | Instruction::IterValues { dst, source: slot }
        | Instruction::CopyDataProperties { dst, source: slot }
        | Instruction::GetIterator { dst, source: slot }
        | Instruction::SuperCallRest { dst, rest: slot } => {
            out.push(*dst);
            out.push(*slot);
        }
        Instruction::StoreReg { slot, src }
        | Instruction::InitReg { slot, src }
        | Instruction::Binary {
            dst: slot,
            lhs: src,
            ..
        } => {
            out.push(*slot);
            out.push(*src);
        }
        Instruction::JumpIfFalse { condition, .. }
        | Instruction::JumpIfTrue { condition, .. }
        | Instruction::JumpIfNullish { condition, .. }
        | Instruction::JumpIfUndefined { condition, .. } => out.push(*condition),
        Instruction::Call {
            dst,
            function,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.extend(args.iter().copied());
        }
        Instruction::CallSpread {
            dst,
            function,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.push(*args);
        }
        Instruction::CallMethod {
            dst,
            function,
            this,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.push(*this);
            out.extend(args.iter().copied());
        }
        Instruction::CallMethodSpread {
            dst,
            function,
            this,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.push(*this);
            out.push(*args);
        }
        Instruction::Return { src }
        | Instruction::Pop { src }
        | Instruction::SetGlobal { src, .. }
        | Instruction::InitGlobal { src, .. }
        | Instruction::DefineGlobal { src, .. }
        | Instruction::Throw { src }
        | Instruction::SetUpvalue { src, .. }
        | Instruction::SetSelf { src } => out.push(*src),
        Instruction::SetProp { object, src, .. } | Instruction::DefineProp { object, src, .. } => {
            out.push(*object);
            out.push(*src);
        }
        Instruction::GetElem { dst, object, key } => {
            out.push(*dst);
            out.push(*object);
            out.push(*key);
        }
        Instruction::SetElem {
            object, key, src, ..
        }
        | Instruction::DefineElem { object, key, src } => {
            out.push(*object);
            out.push(*key);
            out.push(*src);
        }
        Instruction::ToPropertyKey { dst, src } => {
            out.push(*dst);
            out.push(*src);
        }
        Instruction::ResetLexical { slots } => out.extend(slots.iter().copied()),
        _ => {}
    }
}

/// Detects the fused `add_take` shape for `BinaryOp::Add`:
/// `LoadReg { dst: lhs, slot: S }` ... `Binary { dst, op: Add, lhs, rhs }`
/// `StoreReg { slot: S, src: dst }`.
///
/// Every guard must hold: the immediately following instruction stores `dst`
/// back into `S`; `S` is not a cell local; `dst`, `lhs`, `S`, `rhs` are all
/// distinct; and within the 8 instructions preceding `pc` the nearest
/// definition of `lhs` is `LoadReg { dst: lhs, slot: S }` with no intervening
/// use or def of `S` or `lhs`. Returns `Some(S)` (the local slot index, which
/// equals the frame register index) only when fusion is sound.
fn add_take_fusion_slot(chunk: &Chunk, pc: usize, dst: u32, lhs: u32, rhs: u32) -> Option<u32> {
    let Instruction::StoreReg { slot: s, src } = chunk.instructions.get(pc + 1)? else {
        return None;
    };
    if *src != dst || dst == lhs || *s == dst || *s == lhs || *s == rhs || is_cell_local(chunk, *s)
    {
        return None;
    }
    let mut uses = Vec::new();
    let mut defs = Vec::new();
    let start = pc.saturating_sub(8);
    for i in (start..pc).rev() {
        let instruction = &chunk.instructions[i];
        if let Instruction::LoadReg {
            dst: loaded_dst,
            slot: loaded_slot,
        } = instruction
            && *loaded_dst == lhs
            && *loaded_slot == *s
        {
            return Some(*s);
        }
        fusion_uses_defs(instruction, &mut uses, &mut defs);
        if uses.contains(s) || uses.contains(&lhs) || defs.contains(s) || defs.contains(&lhs) {
            return None;
        }
    }
    None
}

/// Lowers one `Native`-classified instruction at `pc`; returns `true` when the
/// CLIF block is terminated (jump/branch/return).
fn lower_native(
    builder: &mut FunctionBuilder<'_>,
    ctx: &Ctx<'_>,
    pc: usize,
    clif_blocks: &[Block],
    fallthrough_deopt_block: Block,
) -> Result<bool, JitCompileError> {
    let chunk = ctx.chunk;
    let analysis = ctx.analysis;
    let pointer_type = ctx.pointer_type;
    let instruction = &chunk.instructions[pc];
    let env = &analysis.env_at[pc];
    let after = env_after_step(chunk, analysis, pc);

    match instruction {
        Instruction::Const { dst, constant } => {
            match chunk.constants.get(*constant as usize) {
                Some(Constant::String(_)) | Some(Constant::BigInt(_)) => {
                    // Heap/StringConst destination: the preboxed constant is
                    // cloned into the frame slot; the ghost var keeps its
                    // entry placeholder so every flush still defines it.
                    let dst_slot = ctx.slot(builder, *dst);
                    let index = slot_i(builder, pointer_type, *constant as usize);
                    builder.ins().call(
                        ctx.refs.get("set_const"),
                        &[ctx.registers_param, dst_slot, ctx.constants_param, index],
                    );
                }
                Some(_) => {
                    let value = match &chunk.constants[*constant as usize] {
                        Constant::Number(number) => builder.ins().f64const(*number),
                        Constant::Boolean(flag) => {
                            builder.ins().f64const(if *flag { 1.0 } else { 0.0 })
                        }
                        Constant::Null => builder.ins().f64const(RegKind::Null.placeholder()),
                        Constant::Undefined => undefined_placeholder(builder),
                        _ => unreachable!("string/bigint handled above"),
                    };
                    builder.def_var(ctx.vars[*dst as usize], value);
                    // Rule W: a slot-resident destination also receives the
                    // exact runtime value so the slot stays authoritative
                    // and its var stays in sync.
                    if analysis.slot_resident[*dst as usize] {
                        let kind = after[*dst as usize];
                        let tag = kind.tag_code().expect("constant defines a tagged kind");
                        let dst_slot = ctx.slot(builder, *dst);
                        let tag_value = iconst_i32(builder, tag);
                        builder.ins().call(
                            ctx.refs.get("set_register"),
                            &[ctx.registers_param, dst_slot, value, tag_value],
                        );
                    }
                }
                None => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "constant index out of range",
                    ));
                }
            }
            Ok(false)
        }
        Instruction::LoadReg { dst, slot } | Instruction::Move { dst, src: slot } => {
            let dst_register = *dst;
            let src_register = *slot;
            let src_kind = env[src_register as usize];
            if is_cell_local(chunk, src_register) {
                // Cell read: cell_load writes the heap value into the
                // destination slot; the destination is always slot-resident.
                let dst_slot = ctx.slot(builder, dst_register);
                let src_slot = ctx.slot(builder, src_register);
                let call = builder.ins().call(
                    ctx.refs.get("cell_load"),
                    &[
                        ctx.registers_param,
                        ctx.cells_param,
                        ctx.cell_count_param,
                        dst_slot,
                        src_slot,
                    ],
                );
                finish_fallible(builder, ctx, pc, call);
            } else if ctx.skip_loadreg.contains(&pc) {
                // C3-W2a A: the sole consumer reads from S directly and R is
                // dead afterwards. Skip the `slot_copy` FFI; if any deopt
                // happens at/after the consumer, `emit_deopt_repairs` will
                // materialise R=S from the (already flushed) S slot.
                let value = builder.use_var(ctx.vars[src_register as usize]);
                builder.def_var(ctx.vars[dst_register as usize], value);
            } else if analysis.slot_resident[dst_register as usize] {
                // Rule W/M: the destination slot receives the source value
                // and the var stays in sync for SSA-classified kinds.
                ensure_in_slot_raw(builder, ctx, src_register, src_kind);
                let dst_slot = ctx.slot(builder, dst_register);
                let src_slot = ctx.slot(builder, src_register);
                builder.ins().call(
                    ctx.refs.get("slot_copy"),
                    &[ctx.registers_param, dst_slot, src_slot],
                );
                let value = builder.use_var(ctx.vars[src_register as usize]);
                builder.def_var(ctx.vars[dst_register as usize], value);
            } else {
                // Non-resident destination: the value is the CLIF var (SSA
                // kinds copy the var; a TypeOfTag copy is a placeholder —
                // its flush writes the token from the destination's own tag,
                // which is the same tag).
                let value = builder.use_var(ctx.vars[src_register as usize]);
                builder.def_var(ctx.vars[dst_register as usize], value);
            }
            Ok(false)
        }
        Instruction::StoreReg { slot, src } => {
            let dst_register = *slot;
            let src_register = *src;
            let src_kind = env[src_register as usize];
            if is_cell_local(chunk, dst_register) {
                ensure_in_slot_raw(builder, ctx, src_register, src_kind);
                let dst_slot = ctx.slot(builder, dst_register);
                let src_slot = ctx.slot(builder, src_register);
                let call = builder.ins().call(
                    ctx.refs.get("cell_store"),
                    &[
                        ctx.registers_param,
                        ctx.cells_param,
                        ctx.cell_count_param,
                        dst_slot,
                        src_slot,
                    ],
                );
                finish_fallible(builder, ctx, pc, call);
            } else if analysis.slot_resident[dst_register as usize] {
                ensure_in_slot_raw(builder, ctx, src_register, src_kind);
                let dst_slot = ctx.slot(builder, dst_register);
                let src_slot = ctx.slot(builder, src_register);
                builder.ins().call(
                    ctx.refs.get("slot_copy"),
                    &[ctx.registers_param, dst_slot, src_slot],
                );
                // Keep the var in sync (rule W): reads that take the SSA path
                // (`Binary` numeric fast path, etc.) go through it.
                let value = builder.use_var(ctx.vars[src_register as usize]);
                builder.def_var(ctx.vars[dst_register as usize], value);
            } else {
                // Non-resident destination: the var is authoritative and the
                // source kind is SSA or TypeOfTag (slot kinds make the
                // destination slot-resident).
                let value = builder.use_var(ctx.vars[src_register as usize]);
                builder.def_var(ctx.vars[dst_register as usize], value);
            }
            Ok(false)
        }
        Instruction::InitReg { slot, src } => {
            let dst_register = *slot;
            let src_register = *src;
            ensure_in_slot_raw(builder, ctx, src_register, env[src_register as usize]);
            let dst_slot = ctx.slot(builder, dst_register);
            let src_slot = ctx.slot(builder, src_register);
            let call = if is_cell_local(chunk, dst_register) {
                builder.ins().call(
                    ctx.refs.get("cell_init"),
                    &[
                        ctx.registers_param,
                        ctx.cells_param,
                        ctx.cell_count_param,
                        dst_slot,
                        src_slot,
                    ],
                )
            } else {
                builder.ins().call(
                    ctx.refs.get("local_init"),
                    &[ctx.vm_param, ctx.registers_param, dst_slot, src_slot],
                )
            };
            finish_fallible(builder, ctx, pc, call);
            // Sync the var (rule W) whenever the source kind is SSA; the
            // helper's slot write is the authority for resident destinations
            // and the var read-back is what SSA-path consumers expect.
            let value = builder.use_var(ctx.vars[src_register as usize]);
            builder.def_var(ctx.vars[dst_register as usize], value);
            Ok(false)
        }
        Instruction::ResetLexical { slots } => {
            if slots.is_empty() {
                return Ok(false);
            }
            // The helper replaces cell slots with fresh uninitialized cells
            // and clears non-cell registers; the slot list travels through a
            // stack slot of `u32`s.
            let reset_slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (4 * slots.len()) as u32,
                2,
            ));
            for (offset, slot) in slots.iter().enumerate() {
                let value = iconst_i32(builder, *slot as i32);
                builder
                    .ins()
                    .stack_store(value, reset_slot, (4 * offset) as i32);
            }
            let reset_ptr = builder.ins().stack_addr(pointer_type, reset_slot, 0);
            let n_value = slot_i(builder, pointer_type, slots.len());
            let call = builder.ins().call(
                ctx.refs.get("reset_lexical"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    ctx.cells_param,
                    ctx.cell_count_param,
                    reset_ptr,
                    n_value,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            // After a reset every listed register is Undefined in both the
            // slot and the var.
            for slot in slots {
                let placeholder = undefined_placeholder(builder);
                builder.def_var(ctx.vars[*slot as usize], placeholder);
            }
            Ok(false)
        }
        Instruction::Pop { src } => {
            let register = *src;
            let placeholder = undefined_placeholder(builder);
            builder.def_var(ctx.vars[register as usize], placeholder);
            if analysis.slot_resident[register as usize] {
                // kind 0 is Undefined.
                let slot = ctx.slot(builder, register);
                let placeholder = undefined_placeholder(builder);
                let undefined_kind = iconst_i32(builder, 0);
                builder.ins().call(
                    ctx.refs.get("set_register"),
                    &[ctx.registers_param, slot, placeholder, undefined_kind],
                );
            }
            Ok(false)
        }
        Instruction::Binary { dst, op, lhs, rhs } => {
            let dst_register = *dst;
            let raw_lhs = *lhs;
            let raw_rhs = *rhs;
            let lhs = ctx.forwarded_register(pc, raw_lhs);
            let rhs = ctx.forwarded_register(pc, raw_rhs);
            let fusion_eligible = lhs == raw_lhs && rhs == raw_rhs;
            let left_kind = env[lhs as usize];
            let right_kind = env[rhs as usize];
            // SSA fast path (stage A numeric lowering plus the typeof/string
            // fold) or a compile-time fold; both leave a CLIF value in the
            // var, so a slot-resident destination is shadowed with rule W.
            let foldable = matches!(op, BinaryOp::StrictEq | BinaryOp::StrictNe)
                && matches!(
                    (left_kind, right_kind),
                    (RegKind::TypeOfTag(_), RegKind::StringConst(_))
                        | (RegKind::StringConst(_), RegKind::TypeOfTag(_))
                        | (RegKind::StringConst(_), RegKind::StringConst(_))
                );
            if left_kind.is_numeric_like() && right_kind.is_numeric_like() || foldable {
                let left = builder.use_var(ctx.vars[lhs as usize]);
                let right = builder.use_var(ctx.vars[rhs as usize]);
                let result = lower_binary(
                    builder, chunk, op, left_kind, right_kind, left, right, ctx.refs,
                )?;
                builder.def_var(ctx.vars[dst_register as usize], result);
                if analysis.slot_resident[dst_register as usize] {
                    let kind = after[dst_register as usize];
                    let tag = kind.tag_code().expect("binary result carries a tag");
                    let dst_slot = ctx.slot(builder, dst_register);
                    let tag_value = iconst_i32(builder, tag);
                    builder.ins().call(
                        ctx.refs.get("set_register"),
                        &[ctx.registers_param, dst_slot, result, tag_value],
                    );
                }
                return Ok(false);
            }
            // Helper path: materialise both operands and call `add` (string
            // concat) or `binary`; the destination kind is Heap so the ghost
            // var is never read.
            ensure_in_slot_raw(builder, ctx, lhs, left_kind);
            ensure_in_slot_raw(builder, ctx, rhs, right_kind);
            let dst_slot = ctx.slot(builder, dst_register);
            let lhs_slot = ctx.slot(builder, lhs);
            let rhs_slot = ctx.slot(builder, rhs);
            // `add_take` fusion is judged on the raw registers: a forwarded
            // operand would alias the take slot (the fusion guard requires
            // four distinct slots), and A already excludes fusion-matching
            // consumers.
            let fused = if fusion_eligible {
                add_take_fusion_slot(chunk, pc, dst_register, lhs, rhs)
            } else {
                None
            };
            let call = if matches!(op, BinaryOp::Add) {
                if let Some(take_slot) = fused {
                    let take_slot_value = ctx.slot(builder, take_slot);
                    builder.ins().call(
                        ctx.refs.get("add_take"),
                        &[
                            ctx.registers_param,
                            dst_slot,
                            lhs_slot,
                            rhs_slot,
                            take_slot_value,
                        ],
                    )
                } else {
                    builder.ins().call(
                        ctx.refs.get("add"),
                        &[ctx.registers_param, dst_slot, lhs_slot, rhs_slot],
                    )
                }
            } else {
                let op_code = iconst_i32(builder, *op as u8 as i32);
                builder.ins().call(
                    ctx.refs.get("binary"),
                    &[ctx.registers_param, dst_slot, op_code, lhs_slot, rhs_slot],
                )
            };
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::Unary { dst, op, src } => {
            let dst_register = *dst;
            let src = ctx.forwarded_register(pc, *src);
            let src_kind = env[src as usize];
            let result_is_heap = match src_kind {
                RegKind::Undefined | RegKind::Null | RegKind::Number | RegKind::Boolean => false,
                RegKind::TypeOfTag(_) => matches!(op, UnaryOp::TypeOf),
                RegKind::StringConst(_) => !matches!(op, UnaryOp::Not),
                RegKind::Heap | RegKind::Unknown => true,
            };
            if !result_is_heap {
                // Stage-A path: a CLIF value in the var, plus the rule W
                // slot shadow (TypeOfTag writes the token, numbers/booleans
                // write a tagged f64).
                let operand = builder.use_var(ctx.vars[src as usize]);
                let result = lower_unary(builder, chunk, op, src_kind, operand, ctx.refs)?;
                builder.def_var(ctx.vars[dst_register as usize], result);
                if analysis.slot_resident[dst_register as usize] {
                    let kind = after[dst_register as usize];
                    match kind {
                        RegKind::TypeOfTag(tag) => {
                            let dst_slot = ctx.slot(builder, dst_register);
                            let tag_value = iconst_i32(builder, i32::from(tag));
                            builder.ins().call(
                                ctx.refs.get("set_register_typeof"),
                                &[ctx.registers_param, dst_slot, tag_value],
                            );
                        }
                        _ => {
                            let tag = kind.tag_code().expect("unary result carries a tag");
                            let dst_slot = ctx.slot(builder, dst_register);
                            let tag_value = iconst_i32(builder, tag);
                            builder.ins().call(
                                ctx.refs.get("set_register"),
                                &[ctx.registers_param, dst_slot, result, tag_value],
                            );
                        }
                    }
                }
                return Ok(false);
            }
            // Helper path: materialise the source, apply `unary` on the slot;
            // the destination kind is Heap so the ghost var is never read.
            ensure_in_slot_raw(builder, ctx, src, src_kind);
            let dst_slot = ctx.slot(builder, dst_register);
            let src_slot = ctx.slot(builder, src);
            let op_code = iconst_i32(builder, *op as u8 as i32);
            let call = builder.ins().call(
                ctx.refs.get("unary"),
                &[ctx.registers_param, dst_slot, op_code, src_slot],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::Jump { target } => {
            let taken = branch_block(analysis, clif_blocks, *target as usize)?;
            builder.ins().jump(taken, &[]);
            Ok(true)
        }
        Instruction::JumpIfFalse { condition, target }
        | Instruction::JumpIfTrue { condition, target } => {
            let truthy_target = matches!(instruction, Instruction::JumpIfTrue { .. });
            let taken = branch_block(analysis, clif_blocks, *target as usize)?;
            // The fall-through edge continues at the next instruction, or off
            // the end of the stream (reproducing the interpreter's out-of-range
            // pc error through the fall-through deopt).
            let next_block = if pc + 1 < chunk.instructions.len() {
                let index = analysis.block_of[pc + 1];
                if index == usize::MAX {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "branch fall-through leads to an unanalyzed block",
                    ));
                }
                clif_blocks[index]
            } else {
                fallthrough_deopt_block
            };
            let cond_register = *condition;
            let cond_kind = env[cond_register as usize];
            if analysis.slot_resident[cond_register as usize] {
                // The frame slot is authoritative: the helper decides
                // truthiness.
                let cond_slot = ctx.slot(builder, cond_register);
                let flag_call = builder
                    .ins()
                    .call(ctx.refs.get("truthy"), &[ctx.registers_param, cond_slot]);
                let flag_value = builder.inst_results(flag_call)[0];
                let zero = iconst_i32(builder, 0);
                let truthy_flag = builder.ins().icmp(IntCC::NotEqual, flag_value, zero);
                emit_truthy_branch(builder, truthy_flag, truthy_target, taken, next_block);
                return Ok(true);
            }
            match cond_kind {
                RegKind::Number | RegKind::Boolean => {
                    let value = builder.use_var(ctx.vars[cond_register as usize]);
                    let zero = builder.ins().f64const(0.0);
                    let truthy_flag = builder.ins().fcmp(FloatCC::OrderedNotEqual, value, zero);
                    emit_truthy_branch(builder, truthy_flag, truthy_target, taken, next_block);
                    Ok(true)
                }
                // `null`/`undefined` are falsy; a typeof token string is
                // truthy — constant branches, no helper needed.
                RegKind::Null | RegKind::Undefined | RegKind::TypeOfTag(_) => {
                    if truthy_target {
                        builder.ins().jump(taken, &[]);
                    } else {
                        builder.ins().jump(next_block, &[]);
                    }
                    Ok(true)
                }
                RegKind::StringConst(_) | RegKind::Heap | RegKind::Unknown => {
                    unreachable!("slot-resident kinds are handled through the truthy helper")
                }
            }
        }
        Instruction::Return { src } => {
            let src_register = *src;
            let kind = env[src_register as usize];
            if analysis.slot_resident[src_register as usize] {
                let src_slot = ctx.slot(builder, src_register);
                builder.ins().call(
                    ctx.refs.get("return_slot"),
                    &[ctx.registers_param, src_slot, ctx.out_param],
                );
                let zero = iconst_i32(builder, 0);
                builder.ins().return_(&[zero]);
            } else {
                let value = builder.use_var(ctx.vars[src_register as usize]);
                emit_boxed_return(builder, kind, Some(value), ctx.out_param, ctx.refs);
            }
            Ok(true)
        }
        Instruction::ReturnUndefined => {
            builder
                .ins()
                .call(ctx.refs.get("box_undefined"), &[ctx.out_param]);
            let zero = iconst_i32(builder, 0);
            builder.ins().return_(&[zero]);
            Ok(true)
        }
        Instruction::GetGlobal { dst, name } => {
            let name_idx = slot_i(builder, pointer_type, *name as usize);
            let dst_slot = ctx.slot(builder, *dst);
            // One per-site IcEntry slot (ic_base + site * size_of::<Cell<IcEntry>>),
            // shared by all three tiers of the downgrade chain.
            let site = ctx.ic_next.get();
            ctx.ic_next.set(site + 1);
            let ic_addr = ctx.ic_base + site * std::mem::size_of::<std::cell::Cell<IcEntry>>();
            let ic_ptr = builder.ins().iconst(pointer_type, ic_addr as i64);

            // Tier 1: numeric global IC (f64 stays in SSA on hit, shadowed into
            // the frame slot by `set_register` with the Number tag).
            let num_call = builder.ins().call(
                ctx.refs.get("get_global_number"),
                &[ctx.vm_param, ctx.constants_param, name_idx, ic_ptr],
            );
            let num_status = builder.inst_results(num_call)[0];
            let num_value = builder.inst_results(num_call)[1];
            let zero_status = iconst_i32(builder, 0);
            let num_ok = builder.ins().icmp(IntCC::Equal, num_status, zero_status);
            let num_hit = builder.create_block();
            let value_ic_block = builder.create_block();
            let done_block = builder.create_block();
            builder
                .ins()
                .brif(num_ok, num_hit, &[], value_ic_block, &[]);
            builder.switch_to_block(num_hit);
            builder.def_var(ctx.vars[*dst as usize], num_value);
            let tag_const = iconst_i32(builder, RegKind::Number.tag_code().expect("number tag"));
            builder.ins().call(
                ctx.refs.get("set_register"),
                &[ctx.registers_param, dst_slot, num_value, tag_const],
            );
            builder.ins().jump(done_block, &[]);

            // Tier 2: value IC — the helper reads any shaped global binding
            // through its cached shape offset into `dst_slot`, or returns -1
            // (miss) without side effects so the full path runs below.
            builder.switch_to_block(value_ic_block);
            let val_call = builder.ins().call(
                ctx.refs.get("get_global_value"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    dst_slot,
                    ctx.constants_param,
                    name_idx,
                    ic_ptr,
                ],
            );
            let val_status = builder.inst_results(val_call)[0];
            let val_ok = builder.ins().icmp(IntCC::Equal, val_status, zero_status);
            let full_block = builder.create_block();
            builder.ins().brif(val_ok, done_block, &[], full_block, &[]);

            // Tier 3: full `get_global` path (also learns/relearns the IC).
            builder.switch_to_block(full_block);
            let call = builder.ins().call(
                ctx.refs.get("get_global"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    dst_slot,
                    ctx.constants_param,
                    name_idx,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            builder.ins().jump(done_block, &[]);
            builder.switch_to_block(done_block);
            Ok(false)
        }
        Instruction::GetGlobalOrUndefined { dst, name }
        | Instruction::TypeOfGlobal { dst, name } => {
            let helper: &'static str =
                if matches!(instruction, Instruction::GetGlobalOrUndefined { .. }) {
                    "get_global_or_undefined"
                } else {
                    "typeof_global"
                };
            let name_idx = slot_i(builder, pointer_type, *name as usize);
            let dst_slot = ctx.slot(builder, *dst);
            let call = builder.ins().call(
                ctx.refs.get(helper),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    dst_slot,
                    ctx.constants_param,
                    name_idx,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::MakeFunction { dst, function } => {
            let index = iconst_i32(builder, *function as i32);
            let dst_slot = ctx.slot(builder, *dst);
            let call = builder.ins().call(
                ctx.refs.get("make_function"),
                &[ctx.vm_param, ctx.registers_param, dst_slot, index],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::NewObject { dst } => {
            let dst_slot = ctx.slot(builder, *dst);
            let call = builder.ins().call(
                ctx.refs.get("new_object"),
                &[ctx.vm_param, ctx.registers_param, dst_slot],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::NewArray { dst, length } => {
            let length = iconst_i32(builder, *length as i32);
            let dst_slot = ctx.slot(builder, *dst);
            let call = builder.ins().call(
                ctx.refs.get("new_array"),
                &[ctx.vm_param, ctx.registers_param, dst_slot, length],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::GetProp { dst, object, name } => {
            let object = ctx.forwarded_register(pc, *object);
            ensure_in_slot_raw(builder, ctx, object, env[object as usize]);
            let name_idx = slot_i(builder, pointer_type, *name as usize);
            let dst_slot = ctx.slot(builder, *dst);
            let object_slot = ctx.slot(builder, object);
            let site = ctx.ic_next.get();
            ctx.ic_next.set(site + 1);
            let ic_addr = ctx.ic_base + site * std::mem::size_of::<std::cell::Cell<IcEntry>>();
            let ic_ptr = builder.ins().iconst(pointer_type, ic_addr as i64);
            let miss_block = builder.create_block();
            let done_block = builder.create_block();
            emit_inline_getprop_guard(
                builder,
                ctx,
                *dst,
                object_slot,
                ic_ptr,
                miss_block,
                done_block,
            );
            builder.switch_to_block(miss_block);
            let call = builder.ins().call(
                ctx.refs.get("get_prop_ic"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    dst_slot,
                    object_slot,
                    ctx.constants_param,
                    name_idx,
                    ic_ptr,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            builder.ins().jump(done_block, &[]);
            builder.switch_to_block(done_block);
            Ok(false)
        }
        Instruction::SetProp { object, name, src } => {
            let object = ctx.forwarded_register(pc, *object);
            let src = ctx.forwarded_register(pc, *src);
            ensure_in_slot_raw(builder, ctx, object, env[object as usize]);
            ensure_in_slot_raw(builder, ctx, src, env[src as usize]);
            let name_idx = slot_i(builder, pointer_type, *name as usize);
            let object_slot = ctx.slot(builder, object);
            let src_slot = ctx.slot(builder, src);
            let site = ctx.ic_next.get();
            ctx.ic_next.set(site + 1);
            let ic_addr = ctx.ic_base + site * std::mem::size_of::<std::cell::Cell<IcEntry>>();
            let ic_ptr = builder.ins().iconst(pointer_type, ic_addr as i64);
            let call = builder.ins().call(
                ctx.refs.get("set_prop_ic"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    object_slot,
                    ctx.constants_param,
                    name_idx,
                    src_slot,
                    ic_ptr,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::DefineProp { object, name, src } => {
            let object = ctx.forwarded_register(pc, *object);
            let src = ctx.forwarded_register(pc, *src);
            ensure_in_slot_raw(builder, ctx, object, env[object as usize]);
            ensure_in_slot_raw(builder, ctx, src, env[src as usize]);
            let name_idx = slot_i(builder, pointer_type, *name as usize);
            let object_slot = ctx.slot(builder, object);
            let src_slot = ctx.slot(builder, src);
            let call = builder.ins().call(
                ctx.refs.get("define_prop"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    object_slot,
                    ctx.constants_param,
                    name_idx,
                    src_slot,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::GetElem { dst, object, key } => {
            let topk = ctx.topk_elided.get(&pc).copied();
            let resume_override = topk.map(|(_, _, t_pc)| t_pc);
            let object = ctx.forwarded_register(pc, *object);
            // C3-W2a B: an elided Number `ToPropertyKey` consumer reads the
            // original Number source register S as its key.
            let key = match topk {
                Some((_, s, _)) => s,
                None => ctx.forwarded_register(pc, *key),
            };
            ensure_in_slot_raw(builder, ctx, object, env[object as usize]);
            let object_slot = ctx.slot(builder, object);
            let key_kind = env[key as usize];
            let done_block = builder.create_block();

            // Stage C D5: `a.length` with a statically-constant "length" key on
            // an Array receiver (the workhorse shape of every loop bound).
            if !key_kind.is_numeric_like() {
                if let RegKind::StringConst(key_index) = key_kind {
                    let is_length_key = matches!(
                        chunk.constants.get(key_index as usize),
                        Some(Constant::String(bytes)) if *bytes == vec![b'l' as u16, b'e' as u16, b'n' as u16, b'g' as u16, b't' as u16, b'h' as u16]
                    );
                    if is_length_key {
                        let len_call = builder.ins().call(
                            ctx.refs.get("array_length"),
                            &[ctx.registers_param, object_slot],
                        );
                        let len_status = builder.inst_results(len_call)[0];
                        let len_value = builder.inst_results(len_call)[1];
                        let zero_status = iconst_i32(builder, 0);
                        let ok = builder.ins().icmp(IntCC::Equal, len_status, zero_status);
                        let ok_block = builder.create_block();
                        let miss_block = builder.create_block();
                        builder.ins().brif(ok, ok_block, &[], miss_block, &[]);
                        builder.switch_to_block(ok_block);
                        builder.def_var(ctx.vars[*dst as usize], len_value);
                        let dst_slot = ctx.slot(builder, *dst);
                        let tag_const =
                            iconst_i32(builder, RegKind::Number.tag_code().expect("number tag"));
                        builder.ins().call(
                            ctx.refs.get("set_register"),
                            &[ctx.registers_param, dst_slot, len_value, tag_const],
                        );
                        builder.ins().jump(done_block, &[]);
                        builder.switch_to_block(miss_block);
                    }
                }
            }

            // Stage C D3 (ToPropertyKey numeric key exemption): only a static
            // `Number` register carries a real f64 index in its SSA var; the
            // other numeric-like kinds hold placeholder values. f64 flows
            // straight in (no key slot materialisation / set_register).
            if matches!(key_kind, RegKind::Number) {
                let key_value = builder.use_var(ctx.vars[key as usize]);
                let fast_call = builder.ins().call(
                    ctx.refs.get("array_read_number"),
                    &[ctx.registers_param, object_slot, key_value],
                );
                let fast_status = builder.inst_results(fast_call)[0];
                let fast_value = builder.inst_results(fast_call)[1];
                let zero_status = iconst_i32(builder, 0);
                let ok = builder.ins().icmp(IntCC::Equal, fast_status, zero_status);
                let ok_block = builder.create_block();
                let miss_block = builder.create_block();
                builder.ins().brif(ok, ok_block, &[], miss_block, &[]);
                builder.switch_to_block(ok_block);
                builder.def_var(ctx.vars[*dst as usize], fast_value);
                let dst_slot = ctx.slot(builder, *dst);
                let tag_const =
                    iconst_i32(builder, RegKind::Number.tag_code().expect("number tag"));
                builder.ins().call(
                    ctx.refs.get("set_register"),
                    &[ctx.registers_param, dst_slot, fast_value, tag_const],
                );
                builder.ins().jump(done_block, &[]);
                builder.switch_to_block(miss_block);
            }

            ensure_in_slot_raw(builder, ctx, key, env[key as usize]);
            let dst_slot = ctx.slot(builder, *dst);
            let key_slot = ctx.slot(builder, key);
            let array_call = builder.ins().call(
                ctx.refs.get("get_elem_array"),
                &[ctx.registers_param, dst_slot, object_slot, key_slot],
            );
            let array_status = builder.inst_results(array_call)[0];
            let zero_status = iconst_i32(builder, 0);
            let array_ok = builder.ins().icmp(IntCC::Equal, array_status, zero_status);
            let generic_block = builder.create_block();
            let next_block = builder.create_block();
            builder
                .ins()
                .brif(array_ok, next_block, &[], generic_block, &[]);
            builder.switch_to_block(generic_block);
            let call = builder.ins().call(
                ctx.refs.get("get_elem"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    dst_slot,
                    object_slot,
                    key_slot,
                ],
            );
            finish_fallible_at(builder, ctx, pc, resume_override, call);
            builder.ins().jump(next_block, &[]);
            builder.switch_to_block(next_block);
            builder.ins().jump(done_block, &[]);
            builder.switch_to_block(done_block);
            Ok(false)
        }
        Instruction::SetElem { object, key, src } => {
            let topk = ctx.topk_elided.get(&pc).copied();
            let resume_override = topk.map(|(_, _, t_pc)| t_pc);
            let object = ctx.forwarded_register(pc, *object);
            let src = ctx.forwarded_register(pc, *src);
            // C3-W2a B: an elided Number `ToPropertyKey` consumer reads the
            // original Number source register S as its key.
            let key = match topk {
                Some((_, s, _)) => s,
                None => ctx.forwarded_register(pc, *key),
            };
            ensure_in_slot_raw(builder, ctx, object, env[object as usize]);
            let object_slot = ctx.slot(builder, object);
            let done_block = builder.create_block();
            // Stage C D5: when key and src are statically-Number SSA registers
            // the f64s flow straight into the array-number writer (no slot
            // materialisation, no set_register for either operand). A Number
            // store carries no Rc edge, so no barrier is needed on this path.
            if matches!(env[key as usize], RegKind::Number)
                && matches!(env[src as usize], RegKind::Number)
            {
                let key_value = builder.use_var(ctx.vars[key as usize]);
                let src_value = builder.use_var(ctx.vars[src as usize]);
                let fast_call = builder.ins().call(
                    ctx.refs.get("array_write_number"),
                    &[
                        ctx.vm_param,
                        ctx.registers_param,
                        object_slot,
                        key_value,
                        src_value,
                    ],
                );
                let fast_status = builder.inst_results(fast_call)[0];
                let zero_status = iconst_i32(builder, 0);
                let ok = builder.ins().icmp(IntCC::Equal, fast_status, zero_status);
                let ok_block = builder.create_block();
                let miss_block = builder.create_block();
                builder.ins().brif(ok, ok_block, &[], miss_block, &[]);
                builder.switch_to_block(ok_block);
                builder.ins().jump(done_block, &[]);
                builder.switch_to_block(miss_block);
            }
            ensure_in_slot_raw(builder, ctx, key, env[key as usize]);
            ensure_in_slot_raw(builder, ctx, src, env[src as usize]);
            let key_slot = ctx.slot(builder, key);
            let src_slot = ctx.slot(builder, src);
            let array_call = builder.ins().call(
                ctx.refs.get("set_elem_array"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    object_slot,
                    key_slot,
                    src_slot,
                ],
            );
            let array_status = builder.inst_results(array_call)[0];
            let zero_status = iconst_i32(builder, 0);
            let array_ok = builder.ins().icmp(IntCC::Equal, array_status, zero_status);
            let generic_block = builder.create_block();
            let done_block = builder.create_block();
            builder
                .ins()
                .brif(array_ok, done_block, &[], generic_block, &[]);
            builder.switch_to_block(generic_block);
            let call = builder.ins().call(
                ctx.refs.get("set_elem"),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    object_slot,
                    key_slot,
                    src_slot,
                ],
            );
            finish_fallible_at(builder, ctx, pc, resume_override, call);
            builder.ins().jump(done_block, &[]);
            builder.switch_to_block(done_block);
            Ok(false)
        }
        Instruction::ToPropertyKey { dst, src } => {
            if ctx.skip_topk.contains(&pc) {
                // C3-W2a B: a Number-key ToPropertyKey immediately before a
                // matching GetElem/SetElem. The consumer reads S directly and
                // any deopt from the consumer resumes at this pc (the
                // interpreter re-executes ToPropertyKey so K is materialised).
                return Ok(false);
            }
            let src = ctx.forwarded_register(pc, *src);
            ensure_in_slot_raw(builder, ctx, src, env[src as usize]);
            let dst_slot = ctx.slot(builder, *dst);
            let src_slot = ctx.slot(builder, src);
            let call = builder.ins().call(
                ctx.refs.get("to_property_key"),
                &[ctx.registers_param, dst_slot, src_slot],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::GetUpvalue { dst, index } => {
            let index = slot_i(builder, pointer_type, *index as usize);
            let dst_slot = ctx.slot(builder, *dst);
            let call = builder.ins().call(
                ctx.refs.get("get_upvalue"),
                &[
                    ctx.registers_param,
                    dst_slot,
                    ctx.upvalues_param,
                    ctx.upvalue_count_param,
                    index,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::SetUpvalue { index, src } => {
            ensure_in_slot_raw(builder, ctx, *src, env[*src as usize]);
            let index = slot_i(builder, pointer_type, *index as usize);
            let src_slot = ctx.slot(builder, *src);
            let call = builder.ins().call(
                ctx.refs.get("set_upvalue"),
                &[
                    ctx.registers_param,
                    src_slot,
                    ctx.upvalues_param,
                    ctx.upvalue_count_param,
                    index,
                ],
            );
            finish_fallible(builder, ctx, pc, call);
            Ok(false)
        }
        Instruction::Call {
            dst,
            function,
            args,
        } => {
            lower_call(builder, ctx, pc, "call", None, *dst, *function, args)?;
            Ok(false)
        }
        Instruction::CallMethod {
            dst,
            function,
            this,
            args,
        } => {
            lower_call(
                builder,
                ctx,
                pc,
                "call_method",
                Some(*this),
                *dst,
                *function,
                args,
            )?;
            Ok(false)
        }
        _ => Err(JitCompileError::UnsupportedChunkShape(
            "instruction outside the native set",
        )),
    }
}

/// Emits a conditional branch on a computed truthiness: `truthy_target` picks
/// the taken edge, the else edge is the fall-through block.
fn emit_truthy_branch(
    builder: &mut FunctionBuilder<'_>,
    truthy: Value,
    truthy_target: bool,
    taken: Block,
    next: Block,
) {
    if truthy_target {
        builder.ins().brif(truthy, taken, &[], next, &[]);
    } else {
        builder.ins().brif(truthy, next, &[], taken, &[]);
    }
}

/// Returns the CLIF block of bytecode block `pc` belongs to.
fn branch_block(
    analysis: &Analysis,
    clif_blocks: &[Block],
    pc: usize,
) -> Result<Block, JitCompileError> {
    let index =
        analysis
            .block_of
            .get(pc)
            .copied()
            .ok_or(JitCompileError::UnsupportedChunkShape(
                "branch target out of range",
            ))?;
    if index == usize::MAX {
        return Err(JitCompileError::UnsupportedChunkShape(
            "branch target outside analyzed blocks",
        ));
    }
    Ok(clif_blocks[index])
}

/// Lowers `Call`/`CallMethod`: every operand is materialised into its slot,
/// the argument register indices travel through a stack slot of `u32`s, and
/// the helper dispatches through `Vm::jit_fast_call`.
fn lower_call(
    builder: &mut FunctionBuilder<'_>,
    ctx: &Ctx<'_>,
    pc: usize,
    helper: &'static str,
    this: Option<u32>,
    dst: u32,
    function: u32,
    args: &[u32],
) -> Result<(), JitCompileError> {
    let env = &ctx.analysis.env_at[pc];
    for register in std::iter::once(function)
        .chain(this)
        .chain(args.iter().copied())
    {
        ensure_in_slot_raw(builder, ctx, register, env[register as usize]);
    }
    let function_slot = ctx.slot(builder, function);
    let dst_slot = ctx.slot(builder, dst);
    let (args_ptr, n_args) = if args.is_empty() {
        let null_ptr = builder.ins().iconst(ctx.pointer_type, 0);
        (null_ptr, 0usize)
    } else {
        let args_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (4 * args.len()) as u32,
            2,
        ));
        for (offset, arg) in args.iter().enumerate() {
            let value = iconst_i32(builder, *arg as i32);
            builder
                .ins()
                .stack_store(value, args_slot, (4 * offset) as i32);
        }
        let ptr = builder.ins().stack_addr(ctx.pointer_type, args_slot, 0);
        (ptr, args.len())
    };
    let n_args_value = slot_i(builder, ctx.pointer_type, n_args);
    let call = match this {
        Some(receiver) => {
            let this_slot = ctx.slot(builder, receiver);
            builder.ins().call(
                ctx.refs.get(helper),
                &[
                    ctx.vm_param,
                    ctx.registers_param,
                    dst_slot,
                    function_slot,
                    this_slot,
                    n_args_value,
                    args_ptr,
                ],
            )
        }
        None => builder.ins().call(
            ctx.refs.get(helper),
            &[
                ctx.vm_param,
                ctx.registers_param,
                dst_slot,
                function_slot,
                n_args_value,
                args_ptr,
            ],
        ),
    };
    finish_fallible(builder, ctx, pc, call);
    Ok(())
}

/// Materialises `register`'s current value into its frame slot (rule M) when
/// the register is not slot-resident; the slot is authoritative otherwise.
fn ensure_in_slot_raw(
    builder: &mut FunctionBuilder<'_>,
    ctx: &Ctx<'_>,
    register: u32,
    kind: RegKind,
) {
    if ctx.analysis.slot_resident[register as usize] {
        return;
    }
    let slot = ctx.slot(builder, register);
    match kind {
        RegKind::Undefined | RegKind::Null | RegKind::Number | RegKind::Boolean => {
            let tag = kind.tag_code().expect("numeric kinds carry a tag");
            let value = builder.use_var(ctx.vars[register as usize]);
            let tag_value = iconst_i32(builder, tag);
            builder.ins().call(
                ctx.refs.get("set_register"),
                &[ctx.registers_param, slot, value, tag_value],
            );
        }
        RegKind::TypeOfTag(tag) => {
            let tag_value = iconst_i32(builder, i32::from(tag));
            builder.ins().call(
                ctx.refs.get("set_register_typeof"),
                &[ctx.registers_param, slot, tag_value],
            );
        }
        RegKind::StringConst(index) => {
            let index = slot_i(builder, ctx.pointer_type, index as usize);
            builder.ins().call(
                ctx.refs.get("set_const"),
                &[ctx.registers_param, slot, ctx.constants_param, index],
            );
        }
        RegKind::Heap | RegKind::Unknown => {
            unreachable!("slot-resident kind on a non-resident register ({register})")
        }
    }
}

/// Emits the ownership-assigning boxing helper call for a `Return` of `kind`,
/// then `return 0` (success).
fn emit_boxed_return(
    builder: &mut FunctionBuilder<'_>,
    kind: RegKind,
    value: Option<Value>,
    out_param: Value,
    refs: &HelperRefs,
) {
    match kind {
        RegKind::Number => {
            let operand = value.unwrap_or_else(|| builder.ins().f64const(f64::NAN));
            builder
                .ins()
                .call(refs.get("box_number"), &[out_param, operand]);
        }
        RegKind::Boolean => {
            let operand = value.unwrap_or_else(|| builder.ins().f64const(0.0));
            let flag = builder.ins().fcvt_to_sint_sat(types::I32, operand);
            builder
                .ins()
                .call(refs.get("box_boolean"), &[out_param, flag]);
        }
        RegKind::Null => {
            builder.ins().call(refs.get("box_null"), &[out_param]);
        }
        RegKind::Undefined => {
            builder.ins().call(refs.get("box_undefined"), &[out_param]);
        }
        // Slot-resident kinds return through `return_slot` (the frame slot is
        // authoritative); no other kind is reachable in this arm.
        RegKind::Unknown | RegKind::TypeOfTag(_) | RegKind::StringConst(_) | RegKind::Heap => {
            unreachable!("native Return never has a slot-resident kind")
        }
    }
    let zero = builder.ins().iconst(types::I32, 0);
    builder.ins().return_(&[zero]);
}

/// Converts an `i8` condition into the 0/1 `f64` boolean placeholder.
fn select_bool(builder: &mut FunctionBuilder<'_>, condition: Value) -> Value {
    let one = builder.ins().f64const(1.0);
    let zero = builder.ins().f64const(0.0);
    builder.ins().select(condition, one, zero)
}

fn call_binary_helper(
    builder: &mut FunctionBuilder<'_>,
    helper: FuncRef,
    left: Value,
    right: Value,
) -> Value {
    let call = builder.ins().call(helper, &[left, right]);
    builder.inst_results(call)[0]
}

fn call_int_helper(builder: &mut FunctionBuilder<'_>, helper: FuncRef, value: Value) -> Value {
    let call = builder.ins().call(helper, &[value]);
    builder.inst_results(call)[0]
}

/// The strict-equality class of an SSA numeric-like kind. Each variant is a
/// separate class so `true === 1` (different classes, different placeholder
/// ranges) never compares equal through the f64 path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrictClass {
    Undefined,
    Null,
    Number,
    Boolean,
}

fn strict_class(kind: RegKind) -> StrictClass {
    match kind {
        RegKind::Number => StrictClass::Number,
        RegKind::Boolean => StrictClass::Boolean,
        RegKind::Null => StrictClass::Null,
        RegKind::Undefined => StrictClass::Undefined,
        RegKind::Unknown | RegKind::TypeOfTag(_) | RegKind::StringConst(_) | RegKind::Heap => {
            unreachable!("strict_class is only queried for numeric-like kinds")
        }
    }
}

/// Lowers a `Native`-classified `Binary` operation to its placeholder result.
/// Only the stage-A SSA/fold shapes reach this helper (the caller routes every
/// other shape to the helper path with slot operands).
/// `ToInt32(x)` with the design-§8 inline fast path: a finite double in
/// `[-2^31, 2^31)` converts exactly through `fcvt_to_sint_sat` (the guard is
/// sound because saturation only differs from truncation outside the range);
/// anything else (NaN, ±∞, out-of-range) delegates to `jit_helper_to_int32`.
fn lower_to_int32(builder: &mut FunctionBuilder<'_>, refs: &HelperRefs, value: Value) -> Value {
    let neg_bound = builder.ins().f64const(-2_147_483_648.0);
    let pos_bound = builder.ins().f64const(2_147_483_648.0);
    let ge = builder
        .ins()
        .fcmp(FloatCC::GreaterThanOrEqual, value, neg_bound);
    let lt = builder.ins().fcmp(FloatCC::LessThan, value, pos_bound);
    let in_range = builder.ins().band(ge, lt);
    let fast_block = builder.create_block();
    let slow_block = builder.create_block();
    let merge_block = builder.create_block();
    builder.append_block_param(merge_block, types::I32);
    builder
        .ins()
        .brif(in_range, fast_block, &[], slow_block, &[]);
    builder.switch_to_block(fast_block);
    let fast = builder.ins().fcvt_to_sint_sat(types::I32, value);
    let arg = BlockArg::from(fast);
    builder.ins().jump(merge_block, &[arg]);
    builder.switch_to_block(slow_block);
    let slow_call = builder.ins().call(refs.get("to_int32"), &[value]);
    let slow = builder.inst_results(slow_call)[0];
    let arg = BlockArg::from(slow);
    builder.ins().jump(merge_block, &[arg]);
    builder.switch_to_block(merge_block);
    builder.block_params(merge_block)[0]
}

fn lower_binary(
    builder: &mut FunctionBuilder<'_>,
    chunk: &Chunk,
    op: &BinaryOp,
    left_kind: RegKind,
    right_kind: RegKind,
    left: Value,
    right: Value,
    refs: &HelperRefs,
) -> Result<Value, JitCompileError> {
    if left_kind.is_numeric_like() && right_kind.is_numeric_like() {
        return match op {
            BinaryOp::Add => Ok(builder.ins().fadd(left, right)),
            BinaryOp::Sub => Ok(builder.ins().fsub(left, right)),
            BinaryOp::Mul => Ok(builder.ins().fmul(left, right)),
            BinaryOp::Div => Ok(builder.ins().fdiv(left, right)),
            BinaryOp::Rem => {
                // Integer remainder fast path (stage C design §4.2 E / §4.3):
                // Guard (both operands): integral (fcvt roundtrip through I32) and
                // strictly inside (-2^31, 2^31) — the strict lower bound excludes
                // i32::MIN so `srem` never traps on the INT_MIN/-1 quotient
                // overflow that only `sdiv` documents; the roundtrip rejects
                // NaN/±∞/non-integers (saturation would not roundtrip). The
                // divisor must additionally be nonzero because `srem` traps on a
                // zero divisor. When all pass, `srem` on the exact i32 operands
                // equals IEEE fmod bit-for-bit for nonzero remainders; `fcopysign`
                // then copies the dividend's sign onto ±0 so the zero remainder
                // matches fmod semantics exactly. Any failed guard — NaN/±∞/
                // non-integer/out-of-range/zero divisor/INT_MIN dividend — falls
                // back to the helper (fmod).
                let neg_bound = builder.ins().f64const(-2_147_483_648.0);
                let pos_bound = builder.ins().f64const(2_147_483_648.0);
                let left_ge = builder.ins().fcmp(FloatCC::GreaterThan, left, neg_bound);
                let left_lt = builder.ins().fcmp(FloatCC::LessThan, left, pos_bound);
                let left_in_range = builder.ins().band(left_ge, left_lt);
                let right_ge = builder.ins().fcmp(FloatCC::GreaterThan, right, neg_bound);
                let right_lt = builder.ins().fcmp(FloatCC::LessThan, right, pos_bound);
                let right_in_range = builder.ins().band(right_ge, right_lt);

                let left_i32 = builder.ins().fcvt_to_sint_sat(types::I32, left);
                let right_i32 = builder.ins().fcvt_to_sint_sat(types::I32, right);
                let left_roundtrip = builder.ins().fcvt_from_sint(types::F64, left_i32);
                let right_roundtrip = builder.ins().fcvt_from_sint(types::F64, right_i32);
                let left_roundtrip_ok = builder.ins().fcmp(FloatCC::Equal, left_roundtrip, left);
                let right_roundtrip_ok = builder.ins().fcmp(FloatCC::Equal, right_roundtrip, right);
                let right_is_zero = builder.ins().f64const(0.0);
                let divisor_nonzero = builder.ins().fcmp(FloatCC::NotEqual, right, right_is_zero);

                let left_ok = builder.ins().band(left_in_range, left_roundtrip_ok);
                let right_ok = builder.ins().band(right_in_range, right_roundtrip_ok);
                let both_ok = builder.ins().band(left_ok, right_ok);
                let fast = builder.ins().band(both_ok, divisor_nonzero);

                let int_block = builder.create_block();
                let helper_block = builder.create_block();
                let merge_block = builder.create_block();
                builder.append_block_param(merge_block, types::F64);
                builder.ins().brif(fast, int_block, &[], helper_block, &[]);
                builder.switch_to_block(int_block);
                let rem_i32 = builder.ins().srem(left_i32, right_i32);
                let rem_f64 = builder.ins().fcvt_from_sint(types::F64, rem_i32);
                // IEEE fmod keeps the dividend's sign: a zero remainder must
                // be -0.0 when the dividend is -0.0 or negative, and srem/
                // fcvt_from_sint alone would emit +0.0. fcopysign is a no-op
                // for nonzero remainders, so the result stays exact for every
                // case in the guard domain (0.0 % 2 -> +0.0, -0.0 % 2 -> -0.0).
                let fast_result = builder.ins().fcopysign(rem_f64, left);
                builder
                    .ins()
                    .jump(merge_block, &[BlockArg::from(fast_result)]);
                builder.switch_to_block(helper_block);
                let helper_result = call_binary_helper(builder, refs.get("rem"), left, right);
                builder
                    .ins()
                    .jump(merge_block, &[BlockArg::from(helper_result)]);
                builder.switch_to_block(merge_block);
                Ok(builder.block_params(merge_block)[0])
            }
            BinaryOp::Pow => Ok(call_binary_helper(builder, refs.get("pow"), left, right)),
            BinaryOp::BitAnd => {
                let li = lower_to_int32(builder, refs, left);
                let ri = lower_to_int32(builder, refs, right);
                let banded = builder.ins().band(li, ri);
                Ok(builder.ins().fcvt_from_sint(types::F64, banded))
            }
            BinaryOp::BitOr => {
                let li = lower_to_int32(builder, refs, left);
                let ri = lower_to_int32(builder, refs, right);
                let bored = builder.ins().bor(li, ri);
                Ok(builder.ins().fcvt_from_sint(types::F64, bored))
            }
            BinaryOp::BitXor => {
                let li = lower_to_int32(builder, refs, left);
                let ri = lower_to_int32(builder, refs, right);
                let xored = builder.ins().bxor(li, ri);
                Ok(builder.ins().fcvt_from_sint(types::F64, xored))
            }
            BinaryOp::Shl => {
                let li = lower_to_int32(builder, refs, left);
                let ri = lower_to_int32(builder, refs, right);
                let mask = iconst_i32(builder, 31);
                let shift = builder.ins().band(ri, mask);
                let shifted = builder.ins().ishl(li, shift);
                Ok(builder.ins().fcvt_from_sint(types::F64, shifted))
            }
            BinaryOp::Shr => {
                let li = lower_to_int32(builder, refs, left);
                let ri = lower_to_int32(builder, refs, right);
                let mask = iconst_i32(builder, 31);
                let shift = builder.ins().band(ri, mask);
                let shifted = builder.ins().sshr(li, shift);
                Ok(builder.ins().fcvt_from_sint(types::F64, shifted))
            }
            BinaryOp::UShr => {
                let li = lower_to_int32(builder, refs, left);
                let ri = lower_to_int32(builder, refs, right);
                let mask = iconst_i32(builder, 31);
                let shift = builder.ins().band(ri, mask);
                let shifted = builder.ins().ushr(li, shift);
                Ok(builder.ins().fcvt_from_uint(types::F64, shifted))
            }
            BinaryOp::Less | BinaryOp::LessEq | BinaryOp::Greater | BinaryOp::GreaterEq => {
                let code = match op {
                    BinaryOp::Less => FloatCC::LessThan,
                    BinaryOp::LessEq => FloatCC::LessThanOrEqual,
                    BinaryOp::Greater => FloatCC::GreaterThan,
                    BinaryOp::GreaterEq => FloatCC::GreaterThanOrEqual,
                    _ => unreachable!("numeric comparison arm only"),
                };
                let condition = builder.ins().fcmp(code, left, right);
                Ok(select_bool(builder, condition))
            }
            BinaryOp::StrictEq | BinaryOp::StrictNe => {
                let want_equal = matches!(op, BinaryOp::StrictEq);
                let left_class = strict_class(left_kind);
                if left_class != strict_class(right_kind) {
                    return Ok(bool_placeholder(builder, !want_equal));
                }
                match left_class {
                    StrictClass::Undefined | StrictClass::Null => {
                        Ok(bool_placeholder(builder, want_equal))
                    }
                    StrictClass::Number | StrictClass::Boolean => {
                        // `StrictNe` uses `FloatCC::NotEqual` (UN|LT|GT), the
                        // exact complement of `Equal` (EQ), so NaN compares
                        // unequal to everything, as in ECMAScript.
                        let code = if want_equal {
                            FloatCC::Equal
                        } else {
                            FloatCC::NotEqual
                        };
                        let condition = builder.ins().fcmp(code, left, right);
                        Ok(select_bool(builder, condition))
                    }
                }
            }
            BinaryOp::Equal | BinaryOp::NotEqual => Err(JitCompileError::UnsupportedChunkShape(
                "abstract equality outside native set",
            )),
        };
    }

    // Non-numeric operands: only StrictEq/StrictNe over typeof-token /
    // string-constant combinations are folded here.
    match (&left_kind, &right_kind) {
        (RegKind::TypeOfTag(tag), RegKind::StringConst(index))
        | (RegKind::StringConst(index), RegKind::TypeOfTag(tag)) => {
            let equal = cfg::type_of_tag_equals_string(chunk, *tag, *index).ok_or(
                JitCompileError::UnsupportedChunkShape(
                    "type-of comparison constant is not a string",
                ),
            )?;
            let result = match op {
                BinaryOp::StrictEq => equal,
                BinaryOp::StrictNe => !equal,
                _ => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "non-numeric operator outside native set",
                    ));
                }
            };
            Ok(bool_placeholder(builder, result))
        }
        (RegKind::StringConst(left_index), RegKind::StringConst(right_index)) => {
            let left_string = match chunk.constants.get(*left_index as usize) {
                Some(Constant::String(units)) => units,
                _ => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "string comparison constant is not a string",
                    ));
                }
            };
            let right_string = match chunk.constants.get(*right_index as usize) {
                Some(Constant::String(units)) => units,
                _ => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "string comparison constant is not a string",
                    ));
                }
            };
            let equal = left_string == right_string;
            let result = match op {
                BinaryOp::StrictEq => equal,
                BinaryOp::StrictNe => !equal,
                _ => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "non-numeric operator outside native set",
                    ));
                }
            };
            Ok(bool_placeholder(builder, result))
        }
        _ => Err(JitCompileError::UnsupportedChunkShape(
            "non-numeric operator outside native set",
        )),
    }
}

/// Lowers a `Native`-classified `Unary` operation to its placeholder result.
/// Only the stage-A shapes reach this helper: numeric-like operands (all
/// operators), StringConst/TypeOfTag with `Not`, and Void (a NaN placeholder)
/// whose result kind is not Heap — the caller gates on the result kind.
fn lower_unary(
    builder: &mut FunctionBuilder<'_>,
    chunk: &Chunk,
    op: &UnaryOp,
    kind: RegKind,
    operand: Value,
    refs: &HelperRefs,
) -> Result<Value, JitCompileError> {
    match op {
        UnaryOp::Plus => {
            // The placeholder already equals ToNumber(value) for every
            // numeric-like kind.
            Ok(operand)
        }
        UnaryOp::Minus => Ok(builder.ins().fneg(operand)),
        UnaryOp::Not => match kind {
            RegKind::Undefined | RegKind::Null | RegKind::Number | RegKind::Boolean => {
                let zero = builder.ins().f64const(0.0);
                let truthy = builder.ins().fcmp(FloatCC::OrderedNotEqual, operand, zero);
                let falsy_placeholder = builder.ins().f64const(0.0);
                let true_placeholder = builder.ins().f64const(1.0);
                Ok(builder
                    .ins()
                    .select(truthy, falsy_placeholder, true_placeholder))
            }
            RegKind::StringConst(index) => {
                let empty = match chunk.constants.get(index as usize) {
                    Some(Constant::String(units)) => units.is_empty(),
                    _ => {
                        return Err(JitCompileError::UnsupportedChunkShape(
                            "not operand is not a string constant",
                        ));
                    }
                };
                Ok(bool_placeholder(builder, empty))
            }
            // A non-empty `typeof` token string is truthy; the token is never
            // the empty string.
            RegKind::TypeOfTag(_) => Ok(bool_placeholder(builder, false)),
            RegKind::Unknown | RegKind::Heap => Err(JitCompileError::UnsupportedChunkShape(
                "unknown not operand",
            )),
        },
        UnaryOp::BitNot => {
            let int = lower_to_int32(builder, refs, operand);
            let inverted = builder.ins().bnot(int);
            Ok(builder.ins().fcvt_from_sint(types::F64, inverted))
        }
        UnaryOp::Void => Ok(builder.ins().f64const(f64::NAN)),
        UnaryOp::TypeOf => Ok(builder.ins().f64const(0.0)),
    }
}

/// Converts a compile-time boolean into the 0/1 `f64` placeholder.
fn bool_placeholder(builder: &mut FunctionBuilder<'_>, value: bool) -> Value {
    builder.ins().f64const(if value { 1.0 } else { 0.0 })
}

// APPEND-ANCHOR
