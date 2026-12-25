# Design (jit-stage-c-perf-architecture)

## Context

See proposal.md — Why. Stage B (commit fb970a0) gives 10/16 gate lines; the 6 remaining boa lines
are architectural floors verified by the read-only architect consult (2026-12-25) and measured
farm data (`docs/bench-parity-jit-stage-b-2026-12-24.md`):

| line | now | budget |
|---|---:|---:|
| fib-recursion | 347 ns/call | ≤49 ns/call |
| function-calls | 204 ns/call | ≤36 ns/call |
| string-concat | 154 ns/concat | ≤15 ns/concat |
| array-index | 192 ns/elem-op | ≤19 ns/elem-op |
| object-property | 223 ns/iter | ≤12.4 ns/iter |
| compare-branch | 46 ns/iter | ≤24 ns/iter |

Constraints: GC contract (Rc trial-deletion; owned Value = external root; bit-copy forbidden;
heap mutation through write barriers); no BOA crates; no new third-party dependencies; MSRV 1.91 +
Cranelift `=0.130.2` pin; `crates/interpreter` is a single-writer shared domain; JIT/interpreter
bit-equivalence (`jit_differential`) and farm bench zero-regression (>5% regression blocks close).

## Goals / Non-Goals

**Goals**
- Close all 6 remaining boa lines to `gate_pass:true` under the frozen gate (`--jit-threshold 0`,
  no re-baseline).
- Keep semantics exact (new differential cases for shapes/IC/arrays/strings).
- No new dependencies, no MSRV/Cranelift change.

**Non-Goals**
- Pointer compression (needs the 4.1b arena migration that is still user-deferred).
- TurboFan-class optimising IR; full Tier-2 OSR recompilation in this wave (stage C-later).
- Changing benchmark methodology or oracle thresholds.

## Decisions

### D1. Shape model as cacheable layout metadata over the existing property map
`JsObject` gains a `shape: ShapeRef` (shared `Rc<Shape>` per property history; `Shape` holds keys,
offsets, inline-slot count) plus inline slots (`SmallVec<[Value; 4]>`) and an optional butterfly
(`Vec<Value>`) for overflow. The existing `PropertyMap<Value>` (FxHashMap) stays the slow-path
source of truth; shaped fast access reads by offset only when the cached shape matches.
- **Why**: JSC/V8 both use shape identity + offsets and never cache object pointers; keys are
  hash-consed so a shape comparison is an O(1) identity check.
- **Alternative**: keep FxHashMap only and add an offset-free IC — rejected: cannot avoid the
  lookup itself.
- **Risk**: shape must register its Value edges (inline slots + butterfly) with the GC; `GcTrace`
  must trace them; a missed edge would let trial-deletion miscompute `external`.

### D2. Monotonic epoch instead of watchpoints
A process-global `ShapeEpoch: AtomicU32` advances on every layout change (property add/delete,
attribute change, extensibility change, prototype change, elements storage change). Every IC entry
stores `(epoch, shape_id, offset)`; an epoch mismatch is a miss (re-learn).
- **Why**: JSC watchpoints need a global watchpoint registry; an epoch compare is simpler and
  strictly conservative (any change invalidates all entries).
- **Alternative**: per-shape watchpoints — rejected for this wave (more machinery, no gate line
  needs selective invalidation).

### D3. IC slots on JitCode, filled by helpers
`JitCode` gains a `Vec<Cell<IcEntry>>` (one slot per compiled property/element/call site). JIT code
compares the cached epoch/shape and takes the fast path; on a miss it calls the existing helper,
which learns and rewrites the slot.
- **Why**: keeps learning in Rust helpers (no extra CLIF complexity) and mirrors JSC baseline-IC
  patching; the epoch check keeps it self-invalidating.
- **Risk**: single-threaded assumption — baojs executes JS on one thread; `Cell` is sound there.

### D4. Thin fast call — no per-call allocation
Remove the `Vec::with_capacity(n_args)` allocation in `jit_helper_call`/`call_method`; pass the
argument slot indices through the caller's stack frame, reuse a pre-sized callee register array
from the spare pool without resize, and cache the callee `JitCode` entry pointer per call site
(program pointer + index) in the call IC slot.
- **Why**: `read_call_args` allocation + `active_frames` resize + tier-map lookup is the ~350ns
  measured floor; the thin path targets ≤49ns/call.
- **Risk**: register-array pooling must not alias the caller's array (the stage-B active/spare
  split already encodes this invariant; keep it).

### D5. Array element fast path stays in a thin helper first
Specialise `get_elem`/`set_elem` on `ObjectKind::Array` with a thin helper (no PropertyKey
construction, direct `Vec<Option<Value>>` index); only upgrade to an inline bounds-check + pointer
when the helper path measures short of the ≤19ns budget (needs an unsafe/GC-safety argument).
- **Why**: design-discipline stage-3 rule — prefer the safe alternative that reaches the target.

### D6. Integer remainder fast path (guard + srem)
`%` emits: guard `trunc(x) == x && |x| < 2^31` for both operands → `srem` → `fcvt_from_sint`;
otherwise call `jit_helper_rem`. Matches ECMA-262 % semantics outside the guard through the
helper (design stage-B §8, deferred last wave).

### D7. String concat — in-place tail append for uniquely-owned rope tails
`JsString::concat` keeps the rope; when the left rope's right spine leaf is a flat `Vec<u16>`
with `Rc::strong_count == 1` and spare capacity, append in place instead of allocating a new
node. Short literals (`"ab"`) can additionally use a small intern table.
- **Why**: the 154ns concat is one `Rc` allocation (~40–60ns floor) + node churn; in-place tail
  append removes per-iteration allocation for the bench shape (`s = s + "ab"`).

### D8. Ordering by gate lines closed per unit of work
1. **W-P0**: D6 (integer rem → compare-branch) — smallest change, closest line (5.18× →10×).
2. **W-P1**: D4 (thin fast call + call IC → fib-recursion, function-calls).
3. **W-P2**: D1+D2+D3 (shape + epoch + IC → object-property; also helps array/global lookups).
4. **W-P3**: D5 (array element fast path → array-index).
5. **W-P4**: D7 (string concat → string-concat).
Each wave is a separate farm parity checkpoint; order may be adjusted by measured effect.

## Risks / Trade-offs

- [Shape memory layout change ripples to `gc.rs` (# edges)] → trace inline slots + butterfly
  through `GcTrace`, add soak + differential tests before closing W-P2.
- [IC stale read after a layout change] → monotonic epoch: any change bumps it; miss is
  re-learned via the helper; differential test for add/delete/defineProperty.
- [Unsafe array pointer fast path] → stay on the thin-helper version until the measured budget
  forces the inline pointer path (D5).
- [Register-array aliasing in the thin fast call] → preserve the stage-B active/spare split
  invariant; keep `jit_park_registers`.
- [Bench regression on already-passing lines] → farm zero-regression gate (>5% blocks close).

## Migration Plan

1. W-P0 lands D6 only (compiler-only change, differential already covers `%`).
2. W-P1 lands the thin fast call; keep the old helper path as the deopt/slow path.
3. W-P2 lands shape + epoch + IC (shape.rs new module, object/value/gc wiring, JitCode IC slots);
   rollback = revert to the FxHashMap-only path (shape used purely as a cache key).
4. W-P3/W-P4 land array/string fast paths behind measured farm checks.

## Open Questions

- Whether the shape-model memory layout change proves profitable enough to keep as the primary
  storage (vs. shape-as-cache-key over the hash-map) — measured at W-P2.
- Whether any line still short of budget after D1–D7 needs a Tier-2 OSR wave (deferred, not in
  this change's task list until measured).
