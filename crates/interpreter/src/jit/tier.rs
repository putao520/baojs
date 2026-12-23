//! Tier state machine: interpreter → Tier-1 promotion bookkeeping.
//!
//! @trace REQ-BAOJS-011 tier state machine / safe points.
//!
//! One [`TierState`] is attached per bytecode `Chunk`. The interpreter keeps
//! them in a registry keyed by chunk identity (`Vm`-side map, the
//! smallest-intrusion choice allowed by the dispatch contract).
//!
//! # Safe points
//!
//! A safe point is any position where the interpreter is at a well-defined
//! resume point. The VM consults the tier machine at:
//!
//! *   function entry (`pc == 0` of a chunk) — the only JIT entry point in
//!     Tier-1 v1, because chunks with control flow are shape-rejected,
//! *   loop headers and `Await`/`Yield` suspension points — these become safe
//!     points as soon as the supported shape grows to include jumps; the
//!     tier machine contract is identical.
//!
//! A deopt resumes at the instruction index recorded by the `jit_deopt`
//! helper, so the tier machine never needs frame state of its own — the
//! register array in the frame is the single source of truth.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Default number of interpreted entries before Tier-1 compilation triggers.
/// The dispatch contract fixes "a configurable threshold, default ~1000"; the
/// `Vm` driver carries the configurable copy.
pub const TIER_PROMOTE_THRESHOLD: u32 = 1000;

/// What the interpreter should do at a safe point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TierDecision {
    /// Keep interpreting; the counter has not reached the threshold yet (or
    /// the chunk was rejected and will never promote).
    ContinueInterpreting,
    /// Threshold crossed and no code installed — the caller should compile the
    /// chunk (`super::compiler::compile_chunk`) and then install the result
    /// with [`TierState::install_jit_code`].
    Promote,
    /// Compiled code is installed — the caller may enter native code instead of
    /// interpreting the next instruction.
    ExecuteJit,
    /// A compiled chunk must return to the interpreter.
    Deopt,
}

/// Per-chunk tier bookkeeping.
#[derive(Debug)]
pub struct TierState {
    /// Interpreted entries since the last tier transition.
    interpreted_count: AtomicU32,
    /// Once promoted, the compiled native code handle.
    jit_code: Mutex<Option<super::compiler::JitCode>>,
    /// Set when the chunk was shape-rejected or failed to compile; prevents
    /// repeating the attempt at every safe point.
    rejected: AtomicBool,
}

impl TierState {
    /// Fresh state for a newly loaded chunk.
    pub fn new() -> Self {
        Self {
            interpreted_count: AtomicU32::new(0),
            jit_code: Mutex::new(None),
            rejected: AtomicBool::new(false),
        }
    }

    /// Safe-point entry: record one interpreted entry and decide the next move.
    /// Lock-free on the interpreting hot path — the mutex is only consulted
    /// once the threshold has already been crossed.
    pub fn record_interpretation(&self, threshold: u32) -> TierDecision {
        if self.rejected.load(Ordering::Relaxed) {
            return TierDecision::ContinueInterpreting;
        }
        let previous = self.interpreted_count.fetch_add(1, Ordering::Relaxed);
        if previous >= threshold {
            if self.jit_code().is_some() {
                TierDecision::ExecuteJit
            } else {
                TierDecision::Promote
            }
        } else {
            TierDecision::ContinueInterpreting
        }
    }

    /// Read the installed native code handle, if any.
    pub fn jit_code(&self) -> Option<super::compiler::JitCode> {
        self.jit_code
            .lock()
            .expect("tier state mutex poisoned")
            .clone()
    }

    /// Install the compiled code of a successful promotion. A second install is
    /// a tier-machine logic error and fails loudly rather than silently
    /// overwriting a handle native frames may still be executing.
    pub fn install_jit_code(&self, code: super::compiler::JitCode) {
        let mut slot = self.jit_code.lock().expect("tier state mutex poisoned");
        assert!(
            slot.is_none(),
            "TierState::install_jit_code: chunk already has installed code"
        );
        *slot = Some(code);
        // Keep the counter at the threshold: later safe points report
        // ExecuteJit without recompiling.
        self.interpreted_count
            .store(TIER_PROMOTE_THRESHOLD, Ordering::Relaxed);
    }

    /// Tier-down: drop the code handle and reset the counter so the chunk is
    /// interpreted again. Returns the decision to hand back to the run loop.
    pub fn deopt(&self) -> TierDecision {
        let mut slot = self.jit_code.lock().expect("tier state mutex poisoned");
        *slot = None;
        self.rejected.store(false, Ordering::Relaxed);
        self.interpreted_count.store(0, Ordering::Relaxed);
        TierDecision::Deopt
    }

    /// Permanently reject promotion for this chunk. Used when the chunk shape
    /// is unsupported (deterministically) or a runtime deopt proved the native
    /// model wrong for it; a rejected chunk is interpreted for its whole life.
    pub fn reject(&self) {
        let mut slot = self.jit_code.lock().expect("tier state mutex poisoned");
        *slot = None;
        self.rejected.store(true, Ordering::Relaxed);
    }

    /// Whether promotion was permanently rejected.
    pub fn is_rejected(&self) -> bool {
        self.rejected.load(Ordering::Relaxed)
    }
}

impl Default for TierState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn below_threshold_keeps_interpreting() {
        let state = TierState::new();
        for _ in 0..TIER_PROMOTE_THRESHOLD {
            assert_eq!(
                state.record_interpretation(TIER_PROMOTE_THRESHOLD),
                TierDecision::ContinueInterpreting
            );
        }
        assert_eq!(
            state.record_interpretation(TIER_PROMOTE_THRESHOLD),
            TierDecision::Promote
        );
    }

    #[test]
    fn threshold_zero_promotes_immediately() {
        let state = TierState::new();
        assert_eq!(state.record_interpretation(0), TierDecision::Promote);
    }

    #[test]
    fn installed_code_reports_execute_jit() {
        let state = TierState::new();
        for _ in 0..TIER_PROMOTE_THRESHOLD {
            let _ = state.record_interpretation(TIER_PROMOTE_THRESHOLD);
        }
        state.install_jit_code(super::super::compiler::JitCode::null());
        assert_eq!(
            state.record_interpretation(TIER_PROMOTE_THRESHOLD),
            TierDecision::ExecuteJit
        );
    }

    #[test]
    fn deopt_resets_counter_and_drops_code() {
        let state = TierState::new();
        for _ in 0..TIER_PROMOTE_THRESHOLD {
            let _ = state.record_interpretation(TIER_PROMOTE_THRESHOLD);
        }
        state.install_jit_code(super::super::compiler::JitCode::null());
        assert_eq!(state.deopt(), TierDecision::Deopt);
        assert!(state.jit_code().is_none());
        assert_eq!(
            state.record_interpretation(TIER_PROMOTE_THRESHOLD),
            TierDecision::ContinueInterpreting
        );
    }

    #[test]
    #[should_panic(expected = "already has installed code")]
    fn double_install_panics() {
        let state = TierState::new();
        state.install_jit_code(super::super::compiler::JitCode::null());
        state.install_jit_code(super::super::compiler::JitCode::null());
    }

    #[test]
    fn rejected_chunk_never_promotes() {
        let state = TierState::new();
        state.reject();
        assert!(state.is_rejected());
        assert_eq!(
            state.record_interpretation(0),
            TierDecision::ContinueInterpreting
        );
        assert!(state.jit_code().is_none());
    }
}
