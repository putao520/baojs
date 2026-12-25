//! REQ-BAOJS-011 Cranelift JIT/tiering — Tier-1 baseline JIT backend.
//!
//! This module is gated behind the `jit` feature on `baojs-interpreter`
//! (`cargo build -p baojs-interpreter --features jit`). With the feature off
//! nothing here compiles and the crate links no Cranelift code; the
//! interpreter's observable behaviour is unchanged.
//!
//! # Module map
//!
//! *   [`tier`] — per-chunk tier state machine and safe-point decisions.
//! *   [`roots`] — external-root registry for JIT-held `Value`s.
//! *   [`cfg`] — Tier-1 v2 static analysis: register-kind dataflow, basic-
//!     block CFG, per-step `Native`/`Deopt` classification and the
//!     flushable-at-deopt eligibility check.
//! *   [`compiler`] — bytecode `Chunk` → Cranelift CLIF → native code via
//!     `Context::compile` + `JITModule::define_function_bytes` +
//!     `ModuleReloc::from_mach_reloc` (the stack-map-capable path); stage B
//!     lowers slot-resident heap registers and the native call fast path.
//! *   [`deopt`] — Tier-1 Option A deoptimization (`jit_deopt` helper, the
//!     pending-deopt slot and `DeoptReason`).
//! *   [`helpers`] — the runtime helpers called from native code: the entry-
//!     invariant check, the boxing writes, and the property-access seam (the
//!     only path through which native code may ever touch the heap).
//!
//! [`JitRuntime`] is the per-`Vm` driver state (compiler + per-chunk tier
//! registry + configurable promotion threshold). `Vm::enable_jit` creates it
//! and `Vm::jit_safe_point` / `Vm::run_native_chunk` drive native entries;
//! both live in `vm.rs` behind the same feature flag.
//!
//! # Stage B runtime model
//!
//! Stage B keeps heap `Value`s slot-resident: they live in the frame register
//! array, owned and thus GC roots, and runtime helpers take slot indices into
//! that array rather than raw `Value`s that outlive a call. Native fast calls
//! push their callee register array onto [`JitRuntime::active_frames`] (a
//! pool visited by `Vm`'s `GcRoot`), so values held by an in-flight native
//! callee stay reachable. Helpers return status codes: `0` ok, `-1` deopt
//! before any side effect, `-2` pending JS exception stored in `Vm`.
//!
//! # GC contract (REQ-BAOJS-011)
//!
//! The GC is trial-deletion mark-sweep over `Rc` (`crate::gc`): the collector
//! derives roots from `external = strong - internal`, so **every genuine `Rc`
//! clone is a root by construction** and no stack map is required. What the
//! generated code must therefore uphold:
//!
//! 1.  **Owned values only, never bit-copies.** Tier-1 native code operates on
//!     the interpreter frame's own `Vec<Value>` register array; every element
//!     is a real owned `Value` whose `Rc`s keep their nodes alive. Native code
//!     produces a `Value` only through the boxing helpers, which perform an
//!     ownership assignment (`ptr::write` — the previous element is moved out
//!     or the slot was uninitialised).
//! 2.  **No GC trigger inside native code.** Tier-1 emits no allocation and
//!     calls no helper that can collect, so the register array cannot be
//!     observed mid-mutation and no safepoint exists within a native entry.
//!     Tier-2 helpers that allocate must first register any surviving native
//!     temporaries in [`JitRootSet`].
//! 3.  **No direct object mutation.** Native code never touches object
//!     memory; the only heap seam is the property-access helpers, which route
//!     through `Value::set_property` (Proxy traps, accessor setters, `[[Set]]`
//!     invariants, `gc::note_*` write barriers). Tier-1 v2 supports numeric
//!     control flow with partial compilation: instructions outside the native
//!     set (`GetProp`/`SetProp`/`GetElem`/`SetElem`/`Call`/`GetGlobal`/…)
//!     are precise deopt points (register flush + `jit_deopt`), and the
//!     interpreter resumes at the deopt instruction.
//!
//! # Deopt strategy (Tier-1 Option A)
//!
//! Cranelift 0.130.2 has no built-in deoptimization support (verified by
//! source inspection: the literals `deopt`/`deoptimization` are absent from
//! cranelift-codegen / cranelift-jit / cranelift-frontend / cranelift-object
//! 0.130.2; the only primitives are safepoints = non-tail calls, user stack
//! maps — which `JITModule::define_function_with_control_plane` discards and
//! the `Context::compile` + `define_function_bytes` path can read — and
//! exception tables without an unwinder). The implemented scheme is the
//! register-array variant from `docs/cranelift-evaluation.md` §7.2 Option A:
//!
//! *   The compiled function's ABI is
//!     `extern "C" fn(registers: *mut Value, count: usize, out: *mut Value) -> i32`
//!     where `registers` is the interpreter frame's own array.
//! *   [`cfg::analyze`] certifies the chunk's register-kind dataflow; the
//!     instructions outside the native set become **deopt points** (the
//!     generated code flushes every flushable register by kind through
//!     `jit_helper_set_register` before calling `jit_deopt`). Chunks whose
//!     dataflow leaves a non-flushable live register (`Unknown`,
//!     `TypeOfTag`, `StringConst`) at a reachable deopt point, and chunks
//!     with unsupported structural shapes (generators, async, handlers, the
//!     arguments object, mapped or cell parameters), are rejected wholesale
//!     by [`compiler::chunk_shape_supported`].
//! *   Every deopt path (entry-invariant failure, unsupported instruction,
//!     fall-out-of-body) is a **helper-call deopt**: the generated code calls
//!     `jit_deopt(status, resume_pc)` (an imported symbol resolved at module
//!     finalization) and returns `-1`; the driver in `vm.rs` sets
//!     `frame.pc = resume_pc` and the interpreter resumes on the same
//!     register array, whose flushable slots were written back with their
//!     exact `Value` kind (non-flushable kinds cannot be live there).
//! *   The native subset is side-effect free (register arithmetic, local
//!     stores, comparisons, branches and returns), so resuming at
//!     `resume_pc` cannot replay or skip any observable effect.
//!
//! Precise stack-map deopt and OSR are deferred to the arena/GcHandle wave
//! (REQ-009); see `docs/cranelift-evaluation.md` §7-§8.

pub mod cfg;
pub mod compiler;
pub mod deopt;
pub mod helpers;
pub mod roots;
pub mod tier;

pub use compiler::{
    FrameEntryFn, JitCallTarget, JitCode, JitCompileError, JitCompiler, chunk_shape_supported,
};
pub use deopt::{DeoptPayload, DeoptReason, jit_deopt, take_pending_deopt};
pub use helpers::{
    HelperStatus, jit_helper_box_null, jit_helper_box_number, jit_helper_box_undefined,
    jit_helper_check_entry, jit_helper_get_property, jit_helper_set_property,
};
pub use roots::JitRootSet;
pub use tier::{TIER_PROMOTE_THRESHOLD, TierDecision, TierState};

use std::collections::HashMap;
use std::rc::Rc;

use baojs_bytecode::Program;

use crate::value::Value;

/// Per-`Vm` JIT driver state. Created only by `Vm::enable_jit`; `None` means
/// the VM is a pure interpreter (the default, and the only mode when the
/// `jit` feature is off at compile time).
pub(crate) struct JitRuntime {
    /// The Cranelift compiler and its compiled-code registry.
    pub(crate) compiler: JitCompiler,
    /// Interpreted-entry threshold that triggers Tier-1 compilation.
    pub(crate) threshold: u32,
    /// Per-chunk tier states, keyed by the program `Rc` identity and the chunk
    /// index. The `Rc<Program>` is retained so the pointer key can never be
    /// reused by a different program while its tier state is registered.
    pub(crate) tiers: HashMap<(usize, u32), (Rc<Program>, Rc<TierState>)>,
    /// Native entries executed since `enable_jit` (observability).
    pub(crate) native_executions: u64,
    /// Native fast-call register arrays currently executing on the native
    /// entry stack (GC roots while a native callee runs). Strictly LIFO: each
    /// nesting level pushes exactly one array before entering native code and
    /// pops it after return, so a callee never acquires the caller's array.
    pub(crate) active_frames: Vec<Vec<Value>>,
    /// Pooled spare register arrays awaiting reuse. They hold no live `Value`s
    /// (cleared on release) and are therefore not GC roots.
    pub(crate) spare_frames: Vec<Vec<Value>>,
    /// Last successful fast-call compile cache: `(program_ptr, chunk_index,
    /// copyable target)`. The target copies the compiled entry/register-count/
    /// constants pointer coordinates without cloning the `JitCode`'s `Rc`-held
    /// constants slice, so the fast-call hot path allocates nothing and clones
    /// nothing. The pointers stay valid for the life of the owning `JitCompiler`
    /// (it retains every compiled `JitCode` in its registry; entries are never
    /// removed). fib/function-calls hot loops repeatedly call the same function
    /// on the same program, so this avoids a tier-map lock + Rc clone on every
    /// call.
    pub(crate) last_call: Option<(*const u8, u32, crate::jit::compiler::JitCallTarget)>,
}

impl JitRuntime {
    pub(crate) fn new(threshold: u32) -> Result<Self, JitCompileError> {
        Ok(Self {
            compiler: JitCompiler::new()?,
            threshold,
            tiers: HashMap::new(),
            native_executions: 0,
            active_frames: Vec::new(),
            spare_frames: Vec::new(),
            last_call: None,
        })
    }

    /// Tier state of `(program, index)`, created on first use.
    pub(crate) fn tier_state(&mut self, program: &Rc<Program>, index: u32) -> Rc<TierState> {
        let key = (Rc::as_ptr(program) as usize, index);
        Rc::clone(
            &self
                .tiers
                .entry(key)
                .or_insert_with(|| (program.clone(), Rc::new(TierState::new())))
                .1,
        )
    }
}
