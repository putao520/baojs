//! Bytecode `Chunk` → Cranelift CLIF → native code (Tier-1 v2).
//!
//! @trace REQ-BAOJS-011 Tier-1 baseline JIT compilation.
//!
//! # Compilation model
//!
//! Tier-1 v2 compiles a chunk's **numeric control flow** into native code
//! through the stack-map-capable path — `Context::compile` →
//! `compiled_code().buffer` → `ModuleReloc::from_mach_reloc` →
//! `JITModule::define_function_bytes` — using the static analysis from
//! [`crate::jit::cfg`]:
//!
//! *   [`cfg::structural_ok`] rejects chunk shapes that need frame machinery
//!     the native ABI does not carry (generators, async, handlers, the
//!     arguments object, mapped parameters, cells on parameters, out-of-range
//!     registers).
//! *   [`cfg::analyze`] builds the basic-block CFG, computes the register-kind
//!     environment at every reachable instruction, classifies every step as
//!     `Native` or `Deopt`, and verifies that no reachable deopt point leaves
//!     a **non-flushable** register live (otherwise the chunk is rejected
//!     wholesale).
//! *   Instructions the native set covers are lowered to CLIF (arithmetic,
//!     comparisons, bitwise operators via helpers, `typeof`,
//!     `Const`/`Move`/`LoadReg`/`StoreReg`/`Pop`, `Jump`/`JumpIf*`, `Return`).
//! *   Any other instruction is a **deopt point**: before handing control back
//!     to the interpreter the generated code flushes every flushable register
//!     into the frame's register array (by static kind), then calls
//!     `jit_deopt(UnsupportedInstruction, pc)` and returns `-1`; `vm.rs` sets
//!     `frame.pc = pc` and the interpreter resumes on the same register array.
//!
//! ## Native instruction set
//!
//! | bytecode | lowering |
//! |---|---|
//! | `Const` Number/Boolean/Null/Undefined/String | `f64const` placeholder + static kind |
//! | `LoadReg` / `Move` / `StoreReg` / `Pop` | register-to-register copy |
//! | `Binary` Add/Sub/Mul/Div | `fadd`/`fsub`/`fmul`/`fdiv` |
//! | `Binary` Rem/Pow/BitAnd/BitOr/BitXor/Shl/Shr/UShr | helper call (returns f64) |
//! | `Binary` Less/LessEq/Greater/GreaterEq | `fcmp` + `select` to 0/1 placeholder |
//! | `Binary` StrictEq/StrictNe | per-class numeric compare, or constant-folded `typeof`/string compare |
//! | `Unary` Plus/Minus/BitNot/Void/TypeOf/Not | identity/`fneg`/`to_int32`+`bnot`/NaN/constant/truthiness |
//! | `Jump` / `JumpIfFalse` / `JumpIfTrue` | `jump` / `brif` on `fcmp(OrderedNotEqual, x, 0)` |
//! | `Return` / `ReturnUndefined` | box through a helper call and return `0` |
//!
//! Anything else (`Call`, `GetGlobal`, property access, `NewObject`, …) is a
//! deopt point. The chunk still compiles if its dataflow allows flushing every
//! live register at those points.
//!
//! ## Register model
//!
//! Each bytecode register becomes one CLIF `F64` variable holding the
//! **placeholder** of its static [`cfg::RegKind`]:
//! `Number(n)` → `n`, `Boolean(b)` → `0`/`1`, `Null` → `0.0`,
//! `Undefined` → `NaN`, `TypeOfTag`/`StringConst` → `0.0` (the value is not
//! numerically meaningful and can only be consumed by constant-folded
//! operations), `Unknown` → `NaN`. Entry registers are the declared
//! parameters (`Number`, verified by the entry guard) followed by `Undefined`.
//!
//! ## Frame ABI
//!
//! ```text
//! extern "C" fn(registers: *const Value, count: usize, out: *mut Value) -> i32
//! ```
//!
//! * `registers` — the interpreter frame's own `Vec<Value>` register array.
//!   Native code reads it at entry (parameter loads + entry guard) and writes
//!   it only on a deopt flush (through `jit_helper_set_register`, an ordinary
//!   ownership assignment, so every slot still holds a real owned `Value`).
//! * `out` — uninitialised storage; on success (`return 0`) the boxing helper
//!   wrote the completion `Value` there with an ownership assignment.
//! * `-1` — deopt; the `jit_deopt` helper recorded the reason and resume `pc`.
//!
//! ## Helper-call surface
//!
//! Imported symbols declared with `Module::declare_function(Linkage::Import)`
//! and resolved at `finalize_definitions` time (names in [`symbols`]):
//!
//! * `baojs_jit_check_entry(registers, count) -> i32` /
//!   `baojs_jit_check_entry_params(registers, count, params) -> i32` — entry
//!   invariant guard (fresh frame, or first `params` numbers + rest undefined).
//! * `baojs_jit_param_number(registers, index) -> f64` — parameter read after
//!   the guard certified it is a `Number`.
//! * `baojs_jit_box_number(out, f64)` / `baojs_jit_box_boolean(out, i32)` /
//!   `baojs_jit_box_null(out)` / `baojs_jit_box_undefined(out)` —
//!   ownership-assigning box writes.
//! * `baojs_jit_to_int32(f64) -> i32`, `baojs_jit_rem`/`pow`/`bit_and`/
//!   `bit_or`/`bit_xor`/`shl`/`shr`/`ushr` `(f64, f64) -> f64` — numeric
//!   operators Cranelift has no instruction (or no matching JS semantics) for.
//! * `baojs_jit_set_register(registers, slot: usize, value: f64, kind: i32)` —
//!   deopt flush write; `kind` is 0 undefined / 1 null / 2 number / 3 boolean.
//! * `baojs_jit_deopt(status, resume_pc) -> i32` — records the pending deopt
//!   and returns `-1`.
//!
//! No helper allocates, mutates the heap, or can trigger a collection, so no
//! GC safepoint exists inside native code (see `jit/mod.rs` GC contract).

use std::collections::HashMap;

use baojs_bytecode::{BinaryOp, Chunk, Constant, Instruction, UnaryOp};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, Block, FuncRef, InstBuilder, UserFuncName, Value, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, isa::OwnedTargetIsa};
use cranelift_control::ControlPlane;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module, ModuleReloc, default_libcall_names};

use crate::jit::cfg;
use crate::jit::cfg::{Analysis, RegKind, StepAction};
use crate::jit::deopt::DeoptReason;
use crate::jit::helpers as helper_fns;

/// Symbol names of the JIT helper imports. Single source for both the
/// `JITBuilder::symbol` registration and the `declare_function` declarations.
pub(crate) mod symbols {
    pub const CHECK_ENTRY: &str = "baojs_jit_check_entry";
    pub const CHECK_ENTRY_PARAMS: &str = "baojs_jit_check_entry_params";
    pub const PARAM_NUMBER: &str = "baojs_jit_param_number";
    pub const BOX_NUMBER: &str = "baojs_jit_box_number";
    pub const BOX_BOOLEAN: &str = "baojs_jit_box_boolean";
    pub const BOX_NULL: &str = "baojs_jit_box_null";
    pub const BOX_UNDEFINED: &str = "baojs_jit_box_undefined";
    pub const TO_INT32: &str = "baojs_jit_to_int32";
    pub const REM: &str = "baojs_jit_rem";
    pub const POW: &str = "baojs_jit_pow";
    pub const BIT_AND: &str = "baojs_jit_bit_and";
    pub const BIT_OR: &str = "baojs_jit_bit_or";
    pub const BIT_XOR: &str = "baojs_jit_bit_xor";
    pub const SHL: &str = "baojs_jit_shl";
    pub const SHR: &str = "baojs_jit_shr";
    pub const USHR: &str = "baojs_jit_ushr";
    pub const SET_REGISTER: &str = "baojs_jit_set_register";
    pub const DEOPT: &str = "baojs_jit_deopt";
}

/// Opaque handle to a compiled native chunk. `entry` is valid while the owning
/// [`JitCompiler`] lives (the module's memory provider frees on drop).
#[derive(Clone, Copy, Debug)]
pub struct JitCode {
    /// Raw entry-point address of the compiled chunk.
    pub entry: usize,
    /// Number of `Value` registers the frame hands in.
    pub register_count: usize,
    /// Stable identity of the chunk within its owning compiler.
    pub chunk_id: u32,
}

impl JitCode {
    /// A null handle (tests that never execute native code).
    pub fn null() -> Self {
        Self {
            entry: 0,
            register_count: 0,
            chunk_id: u32::MAX,
        }
    }

    /// The typed entry pointer of the frame ABI documented at module level.
    ///
    /// # Safety
    ///
    /// The pointer is only callable while the [`JitCompiler`] that produced it
    /// is alive; `registers` must point to `register_count` initialised
    /// `Value`s for the duration of the call; `out` must point to uninitialised
    /// storage the callee may write.
    pub unsafe fn entry_fn(
        self,
    ) -> unsafe extern "C" fn(*const crate::value::Value, usize, *mut crate::value::Value) -> i32
    {
        // SAFETY: fn pointer and usize have the same representation on every
        // supported host; validity is the caller's contract.
        unsafe {
            std::mem::transmute::<
                usize,
                unsafe extern "C" fn(
                    *const crate::value::Value,
                    usize,
                    *mut crate::value::Value,
                ) -> i32,
            >(self.entry)
        }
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

/// Static coverage analysis for Tier-1 v2.
///
/// Returns `true` exactly when [`JitCompiler::compile_chunk`] accepts the
/// chunk: the structural gate passes and the register-kind dataflow analysis
/// succeeds (every deopt point has only flushable live registers). See
/// [`crate::jit::cfg`] for the analysis rules.
pub fn chunk_shape_supported(chunk: &Chunk) -> bool {
    cfg::chunk_supported(chunk)
}

/// The Tier-1 compiler: owns one Cranelift `JITModule`, the reusable
/// `Context`/`FunctionBuilderContext`, the declared helper imports, and the
/// compiled-code registry.
pub struct JitCompiler {
    module: JITModule,
    ctx: Context,
    func_ctx: FunctionBuilderContext,
    check_entry: FuncId,
    check_entry_params: FuncId,
    param_number: FuncId,
    box_number: FuncId,
    box_boolean: FuncId,
    box_null: FuncId,
    box_undefined: FuncId,
    to_int32: FuncId,
    rem: FuncId,
    pow: FuncId,
    bit_and: FuncId,
    bit_or: FuncId,
    bit_xor: FuncId,
    shl: FuncId,
    shr: FuncId,
    ushr: FuncId,
    set_register: FuncId,
    deopt: FuncId,
    next_chunk_id: u32,
    compiled: HashMap<u32, JitCode>,
}

impl JitCompiler {
    /// Create a compiler for the host ISA. Fails loudly when the host is
    /// unsupported (no silent interpreter fallback pretending to be a JIT).
    pub fn new() -> Result<Self, JitCompileError> {
        let mut flag_builder = settings::builder();
        // JIT requires non-PIC code and long-range libcalls
        // (`JITModule::new` asserts `is_pic == false`).
        flag_builder
            .set("use_colocated_libcalls", "false")
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;
        flag_builder
            .set("is_pic", "false")
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;
        let isa_builder = cranelift_native::builder()
            .map_err(|message| JitCompileError::UnsupportedHost(message.to_owned()))?;
        let isa: OwnedTargetIsa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|error| JitCompileError::Cranelift(error.to_string()))?;

        let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
        builder.symbol(
            symbols::CHECK_ENTRY,
            helper_fns::jit_helper_check_entry as *const () as *const u8,
        );
        builder.symbol(
            symbols::CHECK_ENTRY_PARAMS,
            helper_fns::jit_helper_check_entry_params as *const () as *const u8,
        );
        builder.symbol(
            symbols::PARAM_NUMBER,
            helper_fns::jit_helper_param_number as *const () as *const u8,
        );
        builder.symbol(
            symbols::BOX_NUMBER,
            helper_fns::jit_helper_box_number as *const () as *const u8,
        );
        builder.symbol(
            symbols::BOX_BOOLEAN,
            helper_fns::jit_helper_box_boolean as *const () as *const u8,
        );
        builder.symbol(
            symbols::BOX_NULL,
            helper_fns::jit_helper_box_null as *const () as *const u8,
        );
        builder.symbol(
            symbols::BOX_UNDEFINED,
            helper_fns::jit_helper_box_undefined as *const () as *const u8,
        );
        builder.symbol(
            symbols::TO_INT32,
            helper_fns::jit_helper_to_int32 as *const () as *const u8,
        );
        builder.symbol(
            symbols::REM,
            helper_fns::jit_helper_rem as *const () as *const u8,
        );
        builder.symbol(
            symbols::POW,
            helper_fns::jit_helper_pow as *const () as *const u8,
        );
        builder.symbol(
            symbols::BIT_AND,
            helper_fns::jit_helper_bit_and as *const () as *const u8,
        );
        builder.symbol(
            symbols::BIT_OR,
            helper_fns::jit_helper_bit_or as *const () as *const u8,
        );
        builder.symbol(
            symbols::BIT_XOR,
            helper_fns::jit_helper_bit_xor as *const () as *const u8,
        );
        builder.symbol(
            symbols::SHL,
            helper_fns::jit_helper_shl as *const () as *const u8,
        );
        builder.symbol(
            symbols::SHR,
            helper_fns::jit_helper_shr as *const () as *const u8,
        );
        builder.symbol(
            symbols::USHR,
            helper_fns::jit_helper_ushr as *const () as *const u8,
        );
        builder.symbol(
            symbols::SET_REGISTER,
            helper_fns::jit_helper_set_register as *const () as *const u8,
        );
        builder.symbol(
            symbols::DEOPT,
            crate::jit::deopt::jit_deopt as *const () as *const u8,
        );
        let mut module = JITModule::new(builder);

        // Helper imports share the module-wide declaration table.
        let pointer = module.target_config().pointer_type();

        let mut check_entry_sig = module.make_signature();
        check_entry_sig.params.push(AbiParam::new(pointer));
        check_entry_sig.params.push(AbiParam::new(pointer));
        check_entry_sig.returns.push(AbiParam::new(types::I32));
        let check_entry = module
            .declare_function(symbols::CHECK_ENTRY, Linkage::Import, &check_entry_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut check_params_sig = module.make_signature();
        check_params_sig.params.push(AbiParam::new(pointer));
        check_params_sig.params.push(AbiParam::new(pointer));
        check_params_sig.params.push(AbiParam::new(pointer));
        check_params_sig.returns.push(AbiParam::new(types::I32));
        let check_entry_params = module
            .declare_function(
                symbols::CHECK_ENTRY_PARAMS,
                Linkage::Import,
                &check_params_sig,
            )
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut param_number_sig = module.make_signature();
        param_number_sig.params.push(AbiParam::new(pointer));
        param_number_sig.params.push(AbiParam::new(pointer));
        param_number_sig.returns.push(AbiParam::new(types::F64));
        let param_number = module
            .declare_function(symbols::PARAM_NUMBER, Linkage::Import, &param_number_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut box_number_sig = module.make_signature();
        box_number_sig.params.push(AbiParam::new(pointer));
        box_number_sig.params.push(AbiParam::new(types::F64));
        let box_number = module
            .declare_function(symbols::BOX_NUMBER, Linkage::Import, &box_number_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut box_boolean_sig = module.make_signature();
        box_boolean_sig.params.push(AbiParam::new(pointer));
        box_boolean_sig.params.push(AbiParam::new(types::I32));
        let box_boolean = module
            .declare_function(symbols::BOX_BOOLEAN, Linkage::Import, &box_boolean_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut box_value_sig = module.make_signature();
        box_value_sig.params.push(AbiParam::new(pointer));
        let box_null = module
            .declare_function(symbols::BOX_NULL, Linkage::Import, &box_value_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;
        let box_undefined = module
            .declare_function(symbols::BOX_UNDEFINED, Linkage::Import, &box_value_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut to_int32_sig = module.make_signature();
        to_int32_sig.params.push(AbiParam::new(types::F64));
        to_int32_sig.returns.push(AbiParam::new(types::I32));
        let to_int32 = module
            .declare_function(symbols::TO_INT32, Linkage::Import, &to_int32_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut binary_helper_sig = module.make_signature();
        binary_helper_sig.params.push(AbiParam::new(types::F64));
        binary_helper_sig.params.push(AbiParam::new(types::F64));
        binary_helper_sig.returns.push(AbiParam::new(types::F64));
        let rem = declare_binary_helper(&mut module, symbols::REM, &binary_helper_sig)?;
        let pow = declare_binary_helper(&mut module, symbols::POW, &binary_helper_sig)?;
        let bit_and = declare_binary_helper(&mut module, symbols::BIT_AND, &binary_helper_sig)?;
        let bit_or = declare_binary_helper(&mut module, symbols::BIT_OR, &binary_helper_sig)?;
        let bit_xor = declare_binary_helper(&mut module, symbols::BIT_XOR, &binary_helper_sig)?;
        let shl = declare_binary_helper(&mut module, symbols::SHL, &binary_helper_sig)?;
        let shr = declare_binary_helper(&mut module, symbols::SHR, &binary_helper_sig)?;
        let ushr = declare_binary_helper(&mut module, symbols::USHR, &binary_helper_sig)?;

        let mut set_register_sig = module.make_signature();
        set_register_sig.params.push(AbiParam::new(pointer));
        set_register_sig.params.push(AbiParam::new(pointer));
        set_register_sig.params.push(AbiParam::new(types::F64));
        set_register_sig.params.push(AbiParam::new(types::I32));
        let set_register = module
            .declare_function(symbols::SET_REGISTER, Linkage::Import, &set_register_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut deopt_sig = module.make_signature();
        deopt_sig.params.push(AbiParam::new(types::I32));
        deopt_sig.params.push(AbiParam::new(types::I32));
        deopt_sig.returns.push(AbiParam::new(types::I32));
        let deopt = module
            .declare_function(symbols::DEOPT, Linkage::Import, &deopt_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        Ok(Self {
            module,
            ctx: Context::new(),
            func_ctx: FunctionBuilderContext::new(),
            check_entry,
            check_entry_params,
            param_number,
            box_number,
            box_boolean,
            box_null,
            box_undefined,
            to_int32,
            rem,
            pow,
            bit_and,
            bit_or,
            bit_xor,
            shl,
            shr,
            ushr,
            set_register,
            deopt,
            next_chunk_id: 0,
            compiled: HashMap::new(),
        })
    }

    /// Compile `chunk` (which must satisfy [`chunk_shape_supported`]) into
    /// native code and return its handle. The entry pointer stays valid until
    /// the compiler is dropped.
    pub fn compile_chunk(&mut self, chunk: &Chunk) -> Result<JitCode, JitCompileError> {
        cfg::structural_ok(chunk).map_err(JitCompileError::UnsupportedChunkShape)?;
        let analysis = cfg::analyze(chunk).map_err(JitCompileError::UnsupportedChunkShape)?;
        let register_count = usize::try_from(chunk.registers)
            .map_err(|_| JitCompileError::UnsupportedChunkShape("register count overflow"))?;
        let chunk_id = self.next_chunk_id;
        self.next_chunk_id = self
            .next_chunk_id
            .checked_add(1)
            .ok_or(JitCompileError::UnsupportedChunkShape("chunk id overflow"))?;

        let result = self.compile_chunk_inner(chunk, &analysis, register_count, chunk_id);
        if result.is_err() {
            // Reset the Cranelift scratch state so a failed compilation cannot
            // leak partial IR into the next one.
            self.ctx.clear();
            self.func_ctx = FunctionBuilderContext::new();
        }
        let code = result?;
        self.compiled.insert(chunk_id, code);
        Ok(code)
    }

    fn compile_chunk_inner(
        &mut self,
        chunk: &Chunk,
        analysis: &Analysis,
        register_count: usize,
        chunk_id: u32,
    ) -> Result<JitCode, JitCompileError> {
        // Signature: extern "C" fn(*const Value, usize, *mut Value) -> i32.
        let pointer_type = self.module.target_config().pointer_type();
        let mut signature = self.module.make_signature();
        signature.params.push(AbiParam::new(pointer_type));
        signature.params.push(AbiParam::new(pointer_type));
        signature.params.push(AbiParam::new(pointer_type));
        signature.returns.push(AbiParam::new(types::I32));

        let name = format!("baojs_chunk_{chunk_id}");
        let func_id: FuncId = self
            .module
            .declare_function(&name, Linkage::Local, &signature)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        self.ctx.func.signature = signature;
        self.ctx.func.name = UserFuncName::user(0, func_id.as_u32());

        // Helper references are declared against `self.ctx.func` before the
        // `FunctionBuilder` takes the borrow, so no later code needs a second
        // borrow of the module.
        let refs = HelperRefs {
            check_entry: self.declare_helper_ref(self.check_entry),
            check_entry_params: self.declare_helper_ref(self.check_entry_params),
            param_number: self.declare_helper_ref(self.param_number),
            box_number: self.declare_helper_ref(self.box_number),
            box_boolean: self.declare_helper_ref(self.box_boolean),
            box_null: self.declare_helper_ref(self.box_null),
            box_undefined: self.declare_helper_ref(self.box_undefined),
            to_int32: self.declare_helper_ref(self.to_int32),
            rem: self.declare_helper_ref(self.rem),
            pow: self.declare_helper_ref(self.pow),
            bit_and: self.declare_helper_ref(self.bit_and),
            bit_or: self.declare_helper_ref(self.bit_or),
            bit_xor: self.declare_helper_ref(self.bit_xor),
            shl: self.declare_helper_ref(self.shl),
            shr: self.declare_helper_ref(self.shr),
            ushr: self.declare_helper_ref(self.ushr),
            set_register: self.declare_helper_ref(self.set_register),
            deopt: self.declare_helper_ref(self.deopt),
        };
        let mut builder = FunctionBuilder::new(&mut self.ctx.func, &mut self.func_ctx);
        build_function(
            &mut builder,
            chunk,
            analysis,
            &refs,
            pointer_type,
            register_count,
        )?;
        builder.seal_all_blocks();
        builder.finalize();

        // Compile and install through the stack-map-capable path: compile with
        // the module's target ISA (disjoint-field borrows: `&mut self.ctx`,
        // `&self.module`), read the emitted bytes and machine relocs, turn the
        // relocs into module relocs, then `define_function_bytes`. The owned
        // `bytes`/`relocs` end the `Context` borrow before the module call.
        let mut control_plane = ControlPlane::default();
        self.ctx
            .compile(self.module.isa(), &mut control_plane)
            .map_err(|error| JitCompileError::Cranelift(error.inner.to_string()))?;
        let (bytes, alignment, relocs) = {
            let compiled = self
                .ctx
                .compiled_code()
                .ok_or_else(|| JitCompileError::Cranelift("compile produced no code".to_owned()))?;
            let bytes = compiled.code_buffer().to_vec();
            let alignment = u64::from(compiled.buffer.alignment);
            let relocs: Vec<ModuleReloc> = compiled
                .buffer
                .relocs()
                .iter()
                .map(|reloc| ModuleReloc::from_mach_reloc(reloc, &self.ctx.func, func_id))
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
        self.module.clear_context(&mut self.ctx);

        Ok(JitCode {
            entry,
            register_count,
            chunk_id,
        })
    }

    fn declare_helper_ref(&mut self, helper: FuncId) -> FuncRef {
        self.module.declare_func_in_func(helper, &mut self.ctx.func)
    }

    /// Number of chunks compiled so far.
    pub fn compiled_chunks(&self) -> usize {
        self.compiled.len()
    }
}

fn declare_binary_helper(
    module: &mut JITModule,
    name: &str,
    signature: &cranelift_codegen::ir::Signature,
) -> Result<FuncId, JitCompileError> {
    module
        .declare_function(name, Linkage::Import, signature)
        .map_err(|error| JitCompileError::Module(error.to_string()))
}

/// In-function references to every imported helper, resolved once per
/// compiled function before the [`FunctionBuilder`] takes its borrow.
struct HelperRefs {
    check_entry: FuncRef,
    check_entry_params: FuncRef,
    param_number: FuncRef,
    box_number: FuncRef,
    box_boolean: FuncRef,
    box_null: FuncRef,
    box_undefined: FuncRef,
    to_int32: FuncRef,
    rem: FuncRef,
    pow: FuncRef,
    bit_and: FuncRef,
    bit_or: FuncRef,
    bit_xor: FuncRef,
    shl: FuncRef,
    shr: FuncRef,
    ushr: FuncRef,
    set_register: FuncRef,
    deopt: FuncRef,
}

/// Lowers the whole chunk body: entry parameter loads + guard, one CLIF block
/// per reachable bytecode block, deopt flushes, and the fall-through deopt.
fn build_function(
    builder: &mut FunctionBuilder<'_>,
    chunk: &Chunk,
    analysis: &Analysis,
    refs: &HelperRefs,
    pointer_type: types::Type,
    register_count: usize,
) -> Result<(), JitCompileError> {
    let n = chunk.instructions.len();
    let entry_block = builder.create_block();
    builder.switch_to_block(entry_block);
    builder.append_block_params_for_function_params(entry_block);
    let registers_param = builder.block_params(entry_block)[0];
    let count_param = builder.block_params(entry_block)[1];
    let out_param = builder.block_params(entry_block)[2];

    // One CLIF variable per bytecode register; the fresh-frame placeholder
    // (`undefined` → NaN) is defined in the entry block, which dominates every
    // reachable block.
    let undefined_placeholder = builder.ins().f64const(RegKind::Undefined.placeholder());
    let mut vars: Vec<Variable> = Vec::with_capacity(register_count);
    for _ in 0..register_count {
        let var = builder.declare_var(types::F64);
        builder.def_var(var, undefined_placeholder);
        vars.push(var);
    }

    if analysis.blocks.is_empty() {
        // An empty instruction stream: the interpreter reports an out-of-range
        // pc; the deopt with resume pc 0 reproduces that error path.
        let empty_deopt = builder.create_block();
        builder.ins().jump(empty_deopt, &[]);
        builder.switch_to_block(empty_deopt);
        emit_deopt_return(builder, refs.deopt, DeoptReason::UnsupportedInstruction, 0);
        return Ok(());
    }

    // Parameter registers: read the Number values the entry guard certifies.
    for index in 0..chunk.parameters as usize {
        let slot = builder.ins().iconst(pointer_type, index as i64);
        let call = builder
            .ins()
            .call(refs.param_number, &[registers_param, slot]);
        let value = builder.inst_results(call)[0];
        builder.def_var(vars[index], value);
    }

    let mut clif_blocks: Vec<Block> = Vec::with_capacity(analysis.blocks.len());
    for _ in 0..analysis.blocks.len() {
        clif_blocks.push(builder.create_block());
    }
    let entry_deopt_block = builder.create_block();
    let fallthrough_deopt_block = builder.create_block();

    // Entry invariant guard: parameters are Numbers and every other register
    // is Undefined (fresh frame). A failed guard deopts with resume pc 0 —
    // sound because native code has not modified any state at this point, and
    // the driver rejects the chunk so no retry loop forms.
    let guard_status = if chunk.parameters == 0 {
        let call = builder
            .ins()
            .call(refs.check_entry, &[registers_param, count_param]);
        builder.inst_results(call)[0]
    } else {
        let params = builder
            .ins()
            .iconst(pointer_type, i64::from(chunk.parameters));
        let call = builder.ins().call(
            refs.check_entry_params,
            &[registers_param, count_param, params],
        );
        builder.inst_results(call)[0]
    };
    let zero_i32 = builder.ins().iconst(types::I32, 0);
    let guard_ok = builder.ins().icmp(IntCC::Equal, guard_status, zero_i32);
    let first_block = clif_blocks[0];
    builder
        .ins()
        .brif(guard_ok, first_block, &[], entry_deopt_block, &[]);

    builder.switch_to_block(entry_deopt_block);
    emit_deopt_return(builder, refs.deopt, DeoptReason::EntryInvariant, 0);

    for (block_index, block) in analysis.blocks.iter().enumerate() {
        builder.switch_to_block(clif_blocks[block_index]);
        let mut terminated = false;
        for pc in block.start..block.end {
            let instruction = &chunk.instructions[pc];
            if analysis.action[pc] == StepAction::Deopt {
                emit_flush(
                    builder,
                    analysis,
                    pc,
                    refs,
                    registers_param,
                    pointer_type,
                    &vars,
                );
                emit_deopt_return(
                    builder,
                    refs.deopt,
                    DeoptReason::UnsupportedInstruction,
                    i32::try_from(pc).unwrap_or(i32::MAX),
                );
                terminated = true;
                break;
            }
            lower_native(
                builder,
                chunk,
                analysis,
                pc,
                instruction,
                refs,
                out_param,
                &vars,
                &clif_blocks,
                fallthrough_deopt_block,
            )?;
            if matches!(
                instruction,
                Instruction::Jump { .. }
                    | Instruction::JumpIfFalse { .. }
                    | Instruction::JumpIfTrue { .. }
                    | Instruction::Return { .. }
                    | Instruction::ReturnUndefined
            ) {
                terminated = true;
                break;
            }
        }
        if !terminated {
            if block.end < n {
                let next_index = analysis.block_of[block.end];
                if next_index == usize::MAX {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "fall-through leads to an unanalyzed block",
                    ));
                }
                builder.ins().jump(clif_blocks[next_index], &[]);
            } else {
                // Falling out of the instruction stream: the interpreter
                // reports an out-of-range pc; resume exactly there.
                builder.ins().jump(fallthrough_deopt_block, &[]);
            }
        }
    }

    builder.switch_to_block(fallthrough_deopt_block);
    let resume_pc = i32::try_from(n).unwrap_or(i32::MAX);
    emit_deopt_return(
        builder,
        refs.deopt,
        DeoptReason::UnsupportedInstruction,
        resume_pc,
    );
    Ok(())
}

/// Static strict-equality class of a flushable kind. `Null` and `Undefined`
/// are distinct classes: their placeholders (`0.0` vs `NaN`) must never be
/// compared through `fcmp` against a different class (e.g. `null === 0` is
/// false even though both placeholders read `0.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrictClass {
    Number,
    Boolean,
    Null,
    Undefined,
}

fn strict_class(kind: RegKind) -> StrictClass {
    match kind {
        RegKind::Number => StrictClass::Number,
        RegKind::Boolean => StrictClass::Boolean,
        RegKind::Null => StrictClass::Null,
        RegKind::Undefined => StrictClass::Undefined,
        // cfg classifies any non-numeric-like strict-equality operand as a
        // deopt point, so `strict_class` is never queried for those kinds.
        RegKind::Unknown | RegKind::TypeOfTag(_) | RegKind::StringConst(_) => {
            unreachable!("strict_class is only queried for numeric-like kinds")
        }
    }
}

fn bool_placeholder(builder: &mut FunctionBuilder<'_>, flag: bool) -> Value {
    builder.ins().f64const(if flag { 1.0 } else { 0.0 })
}

/// Lowers one `Native`-classified instruction at `pc`.
#[allow(clippy::too_many_arguments)]
fn lower_native(
    builder: &mut FunctionBuilder<'_>,
    chunk: &Chunk,
    analysis: &Analysis,
    pc: usize,
    instruction: &Instruction,
    refs: &HelperRefs,
    out_param: Value,
    vars: &[Variable],
    clif_blocks: &[Block],
    fallthrough_deopt_block: Block,
) -> Result<(), JitCompileError> {
    let env = &analysis.env_at[pc];
    match instruction {
        Instruction::Const { dst, constant } => {
            let value = match chunk.constants.get(*constant as usize) {
                Some(Constant::Number(number)) => builder.ins().f64const(*number),
                Some(Constant::Boolean(flag)) => {
                    builder.ins().f64const(if *flag { 1.0 } else { 0.0 })
                }
                Some(Constant::Null) => builder.ins().f64const(0.0),
                Some(Constant::Undefined) => builder.ins().f64const(f64::NAN),
                Some(Constant::String(_)) => builder.ins().f64const(0.0),
                Some(Constant::BigInt(_)) | None => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "constant outside the native set",
                    ));
                }
            };
            builder.def_var(vars[*dst as usize], value);
            Ok(())
        }
        Instruction::LoadReg { dst, slot } | Instruction::Move { dst, src: slot } => {
            let value = builder.use_var(vars[*slot as usize]);
            builder.def_var(vars[*dst as usize], value);
            Ok(())
        }
        Instruction::StoreReg { slot, src } => {
            let value = builder.use_var(vars[*src as usize]);
            builder.def_var(vars[*slot as usize], value);
            Ok(())
        }
        Instruction::Pop { src } => {
            let value = builder.ins().f64const(RegKind::Undefined.placeholder());
            builder.def_var(vars[*src as usize], value);
            Ok(())
        }
        Instruction::Binary { dst, op, lhs, rhs } => {
            let left = builder.use_var(vars[*lhs as usize]);
            let right = builder.use_var(vars[*rhs as usize]);
            let left_kind = env[*lhs as usize];
            let right_kind = env[*rhs as usize];
            let result =
                lower_binary(builder, chunk, op, left_kind, right_kind, left, right, refs)?;
            builder.def_var(vars[*dst as usize], result);
            Ok(())
        }
        Instruction::Unary { dst, op, src } => {
            let operand = builder.use_var(vars[*src as usize]);
            let kind = env[*src as usize];
            let result = lower_unary(builder, chunk, op, kind, operand, refs)?;
            builder.def_var(vars[*dst as usize], result);
            Ok(())
        }
        Instruction::Jump { target } => {
            let target = branch_block(analysis, clif_blocks, *target as usize)?;
            builder.ins().jump(target, &[]);
            Ok(())
        }
        Instruction::JumpIfFalse { condition, target }
        | Instruction::JumpIfTrue { condition, target } => {
            let truthy_target = matches!(instruction, Instruction::JumpIfTrue { .. });
            let condition_value = builder.use_var(vars[*condition as usize]);
            let kind = env[*condition as usize];
            let taken = branch_block(analysis, clif_blocks, *target as usize)?;
            // The fall-through edge continues at the next instruction, or off
            // the end of the stream (reproducing the interpreter's
            // out-of-range-pc error through the fall-through deopt).
            let fallthrough = if pc + 1 < chunk.instructions.len() {
                branch_block(analysis, clif_blocks, pc + 1)?
            } else {
                fallthrough_deopt_block
            };
            match kind {
                RegKind::Number | RegKind::Boolean => {
                    let zero = builder.ins().f64const(0.0);
                    let truthy =
                        builder
                            .ins()
                            .fcmp(FloatCC::OrderedNotEqual, condition_value, zero);
                    if truthy_target {
                        builder.ins().brif(truthy, taken, &[], fallthrough, &[]);
                    } else {
                        builder.ins().brif(truthy, fallthrough, &[], taken, &[]);
                    }
                }
                RegKind::Null | RegKind::Undefined => {
                    // `null` and `undefined` are falsy: JumpIfFalse always
                    // takes the target, JumpIfTrue always falls through.
                    if truthy_target {
                        builder.ins().jump(fallthrough, &[]);
                    } else {
                        builder.ins().jump(taken, &[]);
                    }
                }
                _ => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "non-flushable branch condition",
                    ));
                }
            }
            Ok(())
        }
        Instruction::Return { src } => {
            let kind = env[*src as usize];
            let value = builder.use_var(vars[*src as usize]);
            emit_boxed_return(builder, kind, Some(value), out_param, refs);
            Ok(())
        }
        Instruction::ReturnUndefined => {
            emit_boxed_return(builder, RegKind::Undefined, None, out_param, refs);
            Ok(())
        }
        _ => Err(JitCompileError::UnsupportedChunkShape(
            "instruction outside the native set",
        )),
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

/// Lowers a `Native`-classified `Binary` operation to its placeholder result.
#[allow(clippy::too_many_arguments)]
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
            BinaryOp::Rem => Ok(call_binary_helper(builder, refs.rem, left, right)),
            BinaryOp::Pow => Ok(call_binary_helper(builder, refs.pow, left, right)),
            BinaryOp::BitAnd => Ok(call_binary_helper(builder, refs.bit_and, left, right)),
            BinaryOp::BitOr => Ok(call_binary_helper(builder, refs.bit_or, left, right)),
            BinaryOp::BitXor => Ok(call_binary_helper(builder, refs.bit_xor, left, right)),
            BinaryOp::Shl => Ok(call_binary_helper(builder, refs.shl, left, right)),
            BinaryOp::Shr => Ok(call_binary_helper(builder, refs.shr, left, right)),
            BinaryOp::UShr => Ok(call_binary_helper(builder, refs.ushr, left, right)),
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
                    StrictClass::Null | StrictClass::Undefined => {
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

    // Non-numeric operands: cfg only classifies StrictEq/StrictNe over
    // `TypeOfTag`/`StringConst` combinations as native.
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

/// Lowers a `Native`-classified `Unary` operation to its placeholder result.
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
                // `!truthy` is the boolean 0 (false); `!falsy` is 1 (true).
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
            RegKind::Unknown => Err(JitCompileError::UnsupportedChunkShape(
                "unknown not operand",
            )),
        },
        UnaryOp::BitNot => {
            let int = call_int_helper(builder, refs.to_int32, operand);
            let inverted = builder.ins().bnot(int);
            Ok(builder.ins().fcvt_from_sint(types::F64, inverted))
        }
        UnaryOp::Void => Ok(builder.ins().f64const(f64::NAN)),
        UnaryOp::TypeOf => Ok(builder.ins().f64const(0.0)),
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
            builder.ins().call(refs.box_number, &[out_param, operand]);
        }
        RegKind::Boolean => {
            let operand = value.unwrap_or_else(|| builder.ins().f64const(0.0));
            let flag = builder.ins().fcvt_to_sint_sat(types::I32, operand);
            builder.ins().call(refs.box_boolean, &[out_param, flag]);
        }
        RegKind::Null => {
            builder.ins().call(refs.box_null, &[out_param]);
        }
        RegKind::Undefined => {
            builder.ins().call(refs.box_undefined, &[out_param]);
        }
        // cfg classifies a Return of a non-flushable kind as a deopt point, so
        // no native Return can observe these kinds.
        RegKind::Unknown | RegKind::TypeOfTag(_) | RegKind::StringConst(_) => {
            unreachable!("native Return never has a non-flushable kind")
        }
    }
    let zero = builder.ins().iconst(types::I32, 0);
    builder.ins().return_(&[zero]);
}

/// Flushes every register whose static kind is flushable from its CLIF
/// variable back into the frame's register array before a deopt.
///
/// Non-flushable kinds (`Unknown`, `TypeOfTag`, `StringConst`) have no
/// runtime representation the helper can rebuild; `cfg::analyze` certifies
/// that none of them is live at a deopt point, so skipping them is sound.
#[allow(clippy::too_many_arguments)]
fn emit_flush(
    builder: &mut FunctionBuilder<'_>,
    analysis: &Analysis,
    pc: usize,
    refs: &HelperRefs,
    registers_param: Value,
    pointer_type: types::Type,
    vars: &[Variable],
) {
    for (slot, kind) in analysis.env_at[pc].iter().enumerate() {
        let Some(tag) = kind.tag_code() else {
            continue;
        };
        let value = builder.use_var(vars[slot]);
        let slot_value = builder.ins().iconst(pointer_type, slot as i64);
        let kind_value = builder.ins().iconst(types::I32, i64::from(tag));
        builder.ins().call(
            refs.set_register,
            &[registers_param, slot_value, value, kind_value],
        );
    }
}

/// Emit the helper-call deopt sequence: `jit_deopt(status, resume_pc)` records
/// the pending deopt in a thread-local and returns `-1`, which is forwarded as
/// the native function's return value.
fn emit_deopt_return(
    builder: &mut FunctionBuilder<'_>,
    deopt: FuncRef,
    reason: DeoptReason,
    resume_pc: i32,
) {
    let status = builder
        .ins()
        .iconst(types::I32, i64::from(reason.status_code()));
    let resume = builder.ins().iconst(types::I32, i64::from(resume_pc));
    let call = builder.ins().call(deopt, &[status, resume]);
    let result = builder.inst_results(call)[0];
    builder.ins().return_(&[result]);
}

/// Convenience: compile a chunk from a program function index.
pub fn compile_program_chunk(
    compiler: &mut JitCompiler,
    program: &std::rc::Rc<baojs_bytecode::Program>,
    index: u32,
) -> Result<JitCode, JitCompileError> {
    let chunk =
        program
            .functions
            .get(index as usize)
            .ok_or(JitCompileError::UnsupportedChunkShape(
                "function index out of range",
            ))?;
    compiler.compile_chunk(chunk)
}
