//! Bytecode `Chunk` → Cranelift CLIF → native code.
//!
//! @trace REQ-BAOJS-011 Tier-1 baseline JIT compilation.
//!
//! # Compilation model
//!
//! Tier-1 v1 compiles **straight-line numeric scripts** (no functions, no
//! parameters, no jumps, no cells) into native code through the
//! stack-map-capable path —
//! `Context::compile` → `compiled_code().buffer` → `ModuleReloc::from_mach_reloc`
//! → `JITModule::define_function_bytes`. Widening the subset (back-edges via
//! block parameters, function chunks via typed parameters) is a pure extension
//! of [`chunk_shape_supported`] and the translation arms below; nothing in the
//! tier machine, the GC contract, or the deopt protocol changes.
//!
//! ## Native subset (v1)
//!
//! | bytecode | lowering |
//! |---|---|
//! | `Const` Number/Boolean/Null/Undefined | `f64const` placeholder + static kind |
//! | `Move` / `LoadReg` / `Pop` | register-to-register copy (value + static kind) |
//! | `Binary` Sub/Mul/Div | `fsub`/`fmul`/`fdiv` over ToNumber placeholders |
//! | `Unary` Plus/Minus/Void | identity / `fneg` / `NaN` placeholder |
//! | `Return` / `ReturnUndefined` | box through a helper call and return `0` |
//!
//! Anything else rejects the whole chunk at [`chunk_shape_supported`]; the
//! chunk then stays interpreted for its whole life. There is no partial
//! translation: an instruction either has exact native semantics or the chunk
//! never reaches native code.
//!
//! ## Register model
//!
//! Each bytecode register becomes one CLIF `F64` variable holding the
//! **ToNumber placeholder** of the logical value:
//! `Number(n)` → `n`, `Boolean(b)` → `0`/`1`, `Null` → `0.0`,
//! `Undefined` → `NaN`. Every register starts as `Undefined` (the fresh-frame
//! value: the shape check rejects parameters, cells and the arguments object),
//! so a placeholder is always exactly `ToNumber(value)` and the arithmetic
//! operators are plain IEEE `fsub`/`fmul`/`fdiv` with ECMAScript numeric
//! semantics (NaN propagation, ±Infinity division, null→0, `-0` via `fneg`).
//! Boxing at `Return` uses the statically tracked kind of the returned
//! register (no runtime dispatch, no merge analysis needed in a straight line).
//!
//! ## Frame ABI
//!
//! ```text
//! extern "C" fn(registers: *const Value, count: usize, out: *mut Value) -> i32
//! ```
//!
//! * `registers` — the interpreter frame's own `Vec<Value>` register array.
//!   Native code only **reads** it (entry invariant check); the array is never
//!   written, so every deopt resumes on an untouched, fully owned register set
//!   (each element a genuine `Value` whose `Rc`s are real strong references —
//!   the trial-deletion GC treats the frame as a root exactly as before).
//! * `out` — uninitialised storage; on success (`return 0`) the boxing helper
//!   wrote the completion `Value` there with an ownership assignment.
//! * `-1` — deopt; the `jit_deopt` helper recorded the reason and resume `pc`.
//!
//! ## Helper-call surface
//!
//! Five imported symbols, declared with `Module::declare_function(Linkage::Import)`
//! and resolved at `finalize_definitions` time:
//!
//! * `baojs_jit_check_entry(registers, count) -> i32` — fresh-frame invariant.
//! * `baojs_jit_box_number(out, f64)` / `baojs_jit_box_null(out)` /
//!   `baojs_jit_box_undefined(out)` — ownership-assigning box writes.
//! * `baojs_jit_deopt(status, resume_pc) -> i32` — records the pending deopt and
//!   returns `-1`.
//!
//! No helper allocates, mutates the heap, or can trigger a collection, so no
//! GC safepoint exists inside native code (see `jit/mod.rs` GC contract).

use std::collections::HashMap;

use baojs_bytecode::{BinaryOp, Chunk, Constant, Instruction, UnaryOp};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, UserFuncName, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, isa::OwnedTargetIsa};
use cranelift_control::ControlPlane;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module, ModuleReloc, default_libcall_names};

use crate::jit::deopt::DeoptReason;
use crate::jit::helpers as helper_fns;

/// Symbol names of the JIT helper imports. Single source for both the
/// `JITBuilder::symbol` registration and the `declare_function` declarations.
pub(crate) mod symbols {
    pub const CHECK_ENTRY: &str = "baojs_jit_check_entry";
    pub const BOX_NUMBER: &str = "baojs_jit_box_number";
    pub const BOX_NULL: &str = "baojs_jit_box_null";
    pub const BOX_UNDEFINED: &str = "baojs_jit_box_undefined";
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

/// Static kind of a register in the native fast path. The placeholder `f64`
/// always equals `ToNumber(kind_value)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegKind {
    Undefined,
    Null,
    Number,
}

impl RegKind {
    /// Placeholder value of a register that holds this kind before any
    /// arithmetic runs on it. `Number` registers are always defined by an
    /// instruction before being read, so their initial placeholder is never
    /// observed.
    fn placeholder(self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null => 0.0,
            Self::Number => f64::NAN,
        }
    }
}

/// Per-chunk static register environment. Registers start as `Undefined` (the
/// fresh-frame value), so a miss means `Undefined`.
type RegEnv = HashMap<u32, RegKind>;

fn kind_of(env: &RegEnv, register: u32) -> RegKind {
    env.get(&register).copied().unwrap_or(RegKind::Undefined)
}

/// Static coverage analysis for Tier-1 v1.
///
/// Returns `true` only when translating the chunk with the numeric fast path
/// is exactly equivalent to interpreting it. The conservative rejections are
/// the honest Tier-1 boundary, not placeholders:
///
/// * generators / async bodies suspend mid-frame (no resumption model),
/// * try regions, parameters, cells, upvalues and the arguments object need
///   frame machinery the native ABI does not carry,
/// * any control flow would require merge analysis of register kinds,
/// * string/BigInt coercion, equality (NaN vs undefined differ from `fcmp`),
///   comparisons (Boolean results need value-kind plumbing), property access,
///   calls and throws need helper semantics not emitted in v1.
pub fn chunk_shape_supported(chunk: &Chunk) -> bool {
    if chunk.generator_state_slot.is_some()
        || chunk.is_async
        || !chunk.handlers.is_empty()
        || chunk.parameters != 0
        || chunk.arguments_slot.is_some()
        || chunk.parameter_map.iter().any(Option::is_some)
        || !chunk.upvalues.is_empty()
        || chunk.self_capture
        || !chunk.locals.is_empty()
    {
        return false;
    }
    chunk
        .instructions
        .iter()
        .all(|instruction| match instruction {
            // `Const` carries a *constant-pool index*; resolve it against the
            // chunk's pool and accept only the numeric-ish constants whose
            // ToNumber placeholder is statically expressible.
            Instruction::Const { constant, .. } => chunk
                .constants
                .get(usize::try_from(*constant).unwrap_or(usize::MAX))
                .is_some_and(|constant| {
                    matches!(
                        constant,
                        Constant::Number(_)
                            | Constant::Boolean(_)
                            | Constant::Null
                            | Constant::Undefined
                    )
                }),
            Instruction::Move { .. } | Instruction::LoadReg { .. } | Instruction::Pop { .. } => {
                true
            }
            Instruction::Binary { op, .. } => {
                matches!(op, BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div)
            }
            Instruction::Unary { op, .. } => {
                matches!(op, UnaryOp::Plus | UnaryOp::Minus | UnaryOp::Void)
            }
            Instruction::Return { .. } | Instruction::ReturnUndefined => true,
            _ => false,
        })
}

/// The Tier-1 compiler: owns one Cranelift `JITModule`, the reusable
/// `Context`/`FunctionBuilderContext`, the declared helper imports, and the
/// compiled-code registry.
pub struct JitCompiler {
    module: JITModule,
    ctx: Context,
    func_ctx: FunctionBuilderContext,
    check_entry: FuncId,
    box_number: FuncId,
    box_null: FuncId,
    box_undefined: FuncId,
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
            symbols::BOX_NUMBER,
            helper_fns::jit_helper_box_number as *const () as *const u8,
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
            symbols::DEOPT,
            crate::jit::deopt::jit_deopt as *const () as *const u8,
        );
        let mut module = JITModule::new(builder);

        // The five helper imports share the module-wide declaration table.
        let pointer = module.target_config().pointer_type();

        let mut check_entry_sig = module.make_signature();
        check_entry_sig.params.push(AbiParam::new(pointer));
        check_entry_sig.params.push(AbiParam::new(pointer));
        check_entry_sig.returns.push(AbiParam::new(types::I32));
        let check_entry = module
            .declare_function(symbols::CHECK_ENTRY, Linkage::Import, &check_entry_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut box_number_sig = module.make_signature();
        box_number_sig.params.push(AbiParam::new(pointer));
        box_number_sig.params.push(AbiParam::new(types::F64));
        let box_number = module
            .declare_function(symbols::BOX_NUMBER, Linkage::Import, &box_number_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;

        let mut box_value_sig = module.make_signature();
        box_value_sig.params.push(AbiParam::new(pointer));
        let box_null = module
            .declare_function(symbols::BOX_NULL, Linkage::Import, &box_value_sig)
            .map_err(|error| JitCompileError::Module(error.to_string()))?;
        let box_undefined = module
            .declare_function(symbols::BOX_UNDEFINED, Linkage::Import, &box_value_sig)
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
            box_number,
            box_null,
            box_undefined,
            deopt,
            next_chunk_id: 0,
            compiled: HashMap::new(),
        })
    }

    /// Compile `chunk` (which must satisfy [`chunk_shape_supported`]) into
    /// native code and return its handle. The entry pointer stays valid until
    /// the compiler is dropped.
    pub fn compile_chunk(&mut self, chunk: &Chunk) -> Result<JitCode, JitCompileError> {
        if !chunk_shape_supported(chunk) {
            return Err(JitCompileError::UnsupportedChunkShape(
                "chunk is outside the Tier-1 numeric straight-line subset",
            ));
        }
        let register_count = usize::try_from(chunk.registers)
            .map_err(|_| JitCompileError::UnsupportedChunkShape("register count overflow"))?;
        let chunk_id = self.next_chunk_id;
        self.next_chunk_id = self
            .next_chunk_id
            .checked_add(1)
            .ok_or(JitCompileError::UnsupportedChunkShape("chunk id overflow"))?;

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
        let check_ref = self
            .module
            .declare_func_in_func(self.check_entry, &mut self.ctx.func);
        let box_number_ref = self
            .module
            .declare_func_in_func(self.box_number, &mut self.ctx.func);
        let box_null_ref = self
            .module
            .declare_func_in_func(self.box_null, &mut self.ctx.func);
        let box_undefined_ref = self
            .module
            .declare_func_in_func(self.box_undefined, &mut self.ctx.func);
        let deopt_ref = self
            .module
            .declare_func_in_func(self.deopt, &mut self.ctx.func);
        let mut builder = FunctionBuilder::new(&mut self.ctx.func, &mut self.func_ctx);

        let entry_block = builder.create_block();
        builder.switch_to_block(entry_block);
        builder.append_block_params_for_function_params(entry_block);
        let registers_param = builder.block_params(entry_block)[0];
        let count_param = builder.block_params(entry_block)[1];
        let out_param = builder.block_params(entry_block)[2];

        // One CLIF variable per bytecode register, initialised to the
        // fresh-frame placeholder (`undefined` → NaN).
        let mut value_vars: Vec<Variable> = Vec::with_capacity(register_count);
        let initial_value = builder.ins().f64const(RegKind::Undefined.placeholder());
        for _ in 0..register_count {
            let value = builder.declare_var(types::F64);
            builder.def_var(value, initial_value);
            value_vars.push(value);
        }

        let body_block = builder.create_block();
        let entry_deopt_block = builder.create_block();
        let fallthrough_deopt_block = builder.create_block();

        // Entry invariant guard: the frame must be fresh (every register
        // `undefined`). A failed guard deopts with resume pc 0 — sound because
        // native code has not modified any state at this point.
        let check_call = builder
            .ins()
            .call(check_ref, &[registers_param, count_param]);
        let check_status = builder.inst_results(check_call)[0];
        let zero32 = builder.ins().iconst(types::I32, 0);
        let entry_ok = builder.ins().icmp(IntCC::Equal, check_status, zero32);
        builder
            .ins()
            .brif(entry_ok, body_block, &[], entry_deopt_block, &[]);

        // Body: translate the straight-line instruction sequence.
        builder.switch_to_block(body_block);
        let mut env: RegEnv = HashMap::new();
        let mut terminated = false;
        for instruction in &chunk.instructions {
            if terminated {
                // Bytecode after an unconditional `Return` is dead; the
                // interpreter never reaches it either.
                break;
            }
            match instruction {
                Instruction::Const { dst, constant } => {
                    let slot = checked_slot(*dst, register_count)?;
                    // `Const` names a constant-pool entry; the shape check has
                    // already certified the pool entry is numeric-ish.
                    let constant_value = chunk
                        .constants
                        .get(usize::try_from(*constant).unwrap_or(usize::MAX))
                        .ok_or(JitCompileError::UnsupportedChunkShape(
                            "constant index out of range",
                        ))?;
                    let (kind, number) = match constant_value {
                        Constant::Number(number) => (RegKind::Number, *number),
                        Constant::Boolean(flag) => (RegKind::Number, if *flag { 1.0 } else { 0.0 }),
                        Constant::Null => (RegKind::Null, 0.0),
                        Constant::Undefined => (RegKind::Undefined, f64::NAN),
                        Constant::String(_) | Constant::BigInt(_) => {
                            return Err(JitCompileError::UnsupportedChunkShape(
                                "non-numeric Const requires interpreter fallback",
                            ));
                        }
                    };
                    let value = builder.ins().f64const(number);
                    builder.def_var(value_vars[slot], value);
                    env.insert(*dst, kind);
                }
                Instruction::Move { dst, src } | Instruction::LoadReg { dst, slot: src } => {
                    let dst_slot = checked_slot(*dst, register_count)?;
                    let src_slot = checked_slot(*src, register_count)?;
                    let value = builder.use_var(value_vars[src_slot]);
                    builder.def_var(value_vars[dst_slot], value);
                    env.insert(*dst, kind_of(&env, *src));
                }
                Instruction::Pop { src } => {
                    let slot = checked_slot(*src, register_count)?;
                    let value = builder.ins().f64const(RegKind::Undefined.placeholder());
                    builder.def_var(value_vars[slot], value);
                    env.insert(*src, RegKind::Undefined);
                }
                Instruction::Binary { dst, op, lhs, rhs } => {
                    let dst_slot = checked_slot(*dst, register_count)?;
                    let lhs_slot = checked_slot(*lhs, register_count)?;
                    let rhs_slot = checked_slot(*rhs, register_count)?;
                    let left = builder.use_var(value_vars[lhs_slot]);
                    let right = builder.use_var(value_vars[rhs_slot]);
                    let result = match op {
                        BinaryOp::Sub => builder.ins().fsub(left, right),
                        BinaryOp::Mul => builder.ins().fmul(left, right),
                        BinaryOp::Div => builder.ins().fdiv(left, right),
                        _ => {
                            return Err(JitCompileError::UnsupportedChunkShape(
                                "binary operator outside the numeric fast path",
                            ));
                        }
                    };
                    builder.def_var(value_vars[dst_slot], result);
                    env.insert(*dst, RegKind::Number);
                }
                Instruction::Unary { dst, op, src } => {
                    let dst_slot = checked_slot(*dst, register_count)?;
                    match op {
                        UnaryOp::Void => {
                            let value = builder.ins().f64const(RegKind::Undefined.placeholder());
                            builder.def_var(value_vars[dst_slot], value);
                            env.insert(*dst, RegKind::Undefined);
                        }
                        UnaryOp::Plus | UnaryOp::Minus => {
                            let src_slot = checked_slot(*src, register_count)?;
                            let operand = builder.use_var(value_vars[src_slot]);
                            let result = if op == &UnaryOp::Plus {
                                // The placeholder is already `ToNumber(value)`,
                                // and ToNumber is idempotent on numbers.
                                operand
                            } else {
                                // `fneg` (not `fsub(0, x)`) so `-0` keeps its
                                // sign, matching ECMAScript unary minus.
                                builder.ins().fneg(operand)
                            };
                            builder.def_var(value_vars[dst_slot], result);
                            env.insert(*dst, RegKind::Number);
                        }
                        UnaryOp::Not | UnaryOp::BitNot | UnaryOp::TypeOf => {
                            return Err(JitCompileError::UnsupportedChunkShape(
                                "unary operator outside the numeric fast path",
                            ));
                        }
                    }
                }
                Instruction::Return { src } => {
                    let slot = checked_slot(*src, register_count)?;
                    let kind = kind_of(&env, *src);
                    let operand = if kind == RegKind::Number {
                        Some(builder.use_var(value_vars[slot]))
                    } else {
                        None
                    };
                    emit_box_return(
                        &mut builder,
                        out_param,
                        operand,
                        kind,
                        box_number_ref,
                        box_null_ref,
                        box_undefined_ref,
                    );
                    terminated = true;
                }
                Instruction::ReturnUndefined => {
                    emit_box_return(
                        &mut builder,
                        out_param,
                        None,
                        RegKind::Undefined,
                        box_number_ref,
                        box_null_ref,
                        box_undefined_ref,
                    );
                    terminated = true;
                }
                _ => {
                    return Err(JitCompileError::UnsupportedChunkShape(
                        "instruction outside the Tier-1 subset",
                    ));
                }
            }
        }
        if !terminated {
            // A chunk that falls out of its instruction stream makes the
            // interpreter report an out-of-range pc; the deopt below resumes
            // exactly there so that behaviour is reproduced unchanged.
            builder.ins().jump(fallthrough_deopt_block, &[]);
        }

        // Entry-guard deopt: nothing executed, resume at pc 0.
        builder.switch_to_block(entry_deopt_block);
        emit_deopt_return(&mut builder, deopt_ref, DeoptReason::EntryInvariant, 0);

        // Fall-through deopt: resume past the last instruction.
        builder.switch_to_block(fallthrough_deopt_block);
        let resume_pc = i32::try_from(chunk.instructions.len()).unwrap_or(i32::MAX);
        emit_deopt_return(
            &mut builder,
            deopt_ref,
            DeoptReason::UnsupportedInstruction,
            resume_pc,
        );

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

        let code = JitCode {
            entry,
            register_count,
            chunk_id,
        };
        self.compiled.insert(chunk_id, code);
        Ok(code)
    }

    /// Number of chunks compiled so far.
    pub fn compiled_chunks(&self) -> usize {
        self.compiled.len()
    }
}

fn checked_slot(register: u32, register_count: usize) -> Result<usize, JitCompileError> {
    let slot =
        usize::try_from(register).map_err(|_| JitCompileError::RegisterOutOfRange { register })?;
    if slot >= register_count {
        return Err(JitCompileError::RegisterOutOfRange { register });
    }
    Ok(slot)
}

/// Emit the boxing helper call for `kind`, then `return 0` (success).
fn emit_box_return(
    builder: &mut FunctionBuilder<'_>,
    out_param: cranelift_codegen::ir::Value,
    number_value: Option<cranelift_codegen::ir::Value>,
    kind: RegKind,
    box_number: cranelift_codegen::ir::FuncRef,
    box_null: cranelift_codegen::ir::FuncRef,
    box_undefined: cranelift_codegen::ir::FuncRef,
) {
    match kind {
        RegKind::Number => {
            let operand =
                number_value.expect("a Number-kind return always carries its placeholder value");
            builder.ins().call(box_number, &[out_param, operand]);
        }
        RegKind::Null => {
            builder.ins().call(box_null, &[out_param]);
        }
        RegKind::Undefined => {
            builder.ins().call(box_undefined, &[out_param]);
        }
    }
    let zero = builder.ins().iconst(types::I32, 0);
    builder.ins().return_(&[zero]);
}

/// Emit the helper-call deopt sequence: `jit_deopt(status, resume_pc)` records
/// the pending deopt in a thread-local and returns `-1`, which is forwarded as
/// the native function's return value.
fn emit_deopt_return(
    builder: &mut FunctionBuilder<'_>,
    deopt: cranelift_codegen::ir::FuncRef,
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
