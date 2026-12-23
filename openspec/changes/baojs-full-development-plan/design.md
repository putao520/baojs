# Design

## Context

See `proposal.md` - Why. Current state: P1/P2 static delivery + farm V29 baseline (positive 1,073/1,201, fail 34, engine-surface 94, parse-negative 4,250/0; interpreter 160/0; BOA_HITS=0). PRD/SPEC now populated (14 PRD-REQ, 19 SPEC REQ, 12 DM concepts); audits clean (prd_coverage PASS 0 missing, spec_grounding PASS 0 orphans). Hard constraint: no cargo build/test/clippy/bench within waves; single farm run at wave end; no bao main-tree edits (servo integration is P5 constitution-level, separate ruling).

## Goals / Non-Goals

**Goals**
- Turn the baojs subproject into a contract-driven, concurrently executable engineering program: every slice has a unique REQ id, file-domain owner, acceptance criterion, and DAG edge.
- Preserve V29 language baseline and zero BOA dependency as hard regression gates.
- Keep compiler.rs/vm.rs/builtins.rs/bytecode/lib.rs/harness/main.rs single-owner at any time (shared write-domain rule).

**Non-Goals**
- No servo/bao main-tree integration in this change (P5 separate ruling).
- No new external JS engine dependency (Boa family banned by user ruling 2026-12-09).
- No DNS API or new ECMAScript edition beyond the existing baseline (only ES2020 semantics per parent PRD-REQ-PURE-010 AC06).
- No production deployment or publish in this change.

## Decisions

1. **PRD layer uses only user-verbatim-anchored PRD-REQs (14 items)**; each is either directly named by a user ruling (self-develop MOZJS / ban BOA / generators-async / engine-surface / Rc→GcHandle arena / GC v1+soak / SOP) or the user's 2026-12-12 AskUserQuestion answer (ES2020 语义面 / Intl+模块+异步 / Cranelift JIT / servo接入+嵌入ABI评估 / ≥10×boa且≥0.5×SM153 / 全量test262语料). SPEC layer (19 REQs) details engineering semantics and derives from PRD-REQ via `allowNewCapability + derived authority + skipReason` (documented derivation). Rationale: authority gate requires strong user anchor for new capability legislation; engineering translation of a ratified product requirement is a sanctioned derived write, not self-legislation.

2. **DAG topology (shared write domains single-owner)**:
```
D1 (in-flight generator WIP, exclusive owner of vm.rs/compiler.rs)
 └─> REQ-002 (iteration protocol)
 └─> D2/REQ-001 (Promise/async/microtask, reuses D1 state machine)
REQ-010 (compiler modularization, post-D1, exclusive owner)
 └─> REQ-001, REQ-002, REQ-004, REQ-005, REQ-008 (compiler integration)
REQ-001 └─> REQ-002 (asyncIterator/for-await-of)  └─> REQ-008 (dynamic import/TLA)
REQ-002 (sync) └─> REQ-003 (Map/Set iteration)
REQ-009 (GC arena) └─> REQ-003 (WeakRef)  └─> REQ-006 (Proxy target/handler roots)  └─> REQ-011 (JIT object repr/roots)
REQ-010 └─> REQ-011 (bytecode stability)
REQ-004/REQ-007 (independent modules) └─> integration step (builtins/parser/compiler wiring, serial)
REQ-012 (read-only evaluation) — no blocking edges
```
   - Window A (now): D1 continues; PRD/SPEC/OpenSpec planning + read-only research only (no edits to vm.rs/compiler.rs).
   - Window B: REQ-010 modularization (single owner); all compiler-semantic REQs wait.
   - Window C: independent modules (RegExp core, Intl service, REQ-012 evaluation) in parallel; wiring serial.
   - Window D: REQ-009 GC infrastructure (exclusive; no Proxy/WeakRef/JIT concurrently).
   - Window E: REQ-011 JIT (requires D+B); integration point single writer.
   - Window F: REQ-008 modules (requires REQ-001); integration serial.

3. **Shared write-domain rule**: at any moment exactly one owner for `vm.rs`, `compiler.rs`, `builtins.rs`, `bytecode/src/lib.rs`, `crates/harness/src/main.rs`. The earlier "D2 + RegExp + iteration in parallel" plan is explicitly rejected (D2 and iteration both contend vm.rs/compiler.rs).

4. **GC root completeness**: root enumeration must cover every frame field including suspended continuation frames; any new Value variant (including BigInt leaf) must be registered at construction; leak detection via `$262.gc()` + soak `final_active <= first_round_active + 8`.

5. **Microtask checkpoint** per HTML §8.1.7.3: reentrancy guard, loop until queue empty (including microtasks enqueued during the loop), drain at script-end checkpoint and `run_to` return points — not on every nested call return.

6. **Generator `yield*` must use lazy iterator protocol** (current eager snapshot is a known gap to fix in REQ-002): normal/throw/return completion forwarding, IteratorClose on premature exit.

## Risks / Trade-offs

- [Risk] D1 in-flight WIP touches vm.rs/compiler.rs and may conflict with later modularization → Mitigation: D1 must close (rustfmt + static self-check only, no cargo) before REQ-010 starts; WIP preserved, no rollback.
- [Risk] 19 SPEC REQs all `unknown` status (no test coverage yet) → Mitigation: test coverage is V-wave work; not a design defect; tracked in tasks.
- [Risk] `authority` waivers (allowNewCapability + skipReason) used for SPEC REQ derivation → Mitigation: each waiver's skipReason documents the parent PRD-REQ anchor; PRD layer holds real user authority; SPEC layer is engineering translation.
- [Risk] Cranelift version/ICU4X version not yet pinned → Mitigation: REQ-011/007 mark "经专研确认" as acceptance criterion; no version number written into design until researched.
- [Risk] All `≥70%` sub-domain thresholds and Proxy/Intl/Modules ranges remain design-suggested values pending user freeze → Mitigation: recorded as open questions; SPEC REQ criteria use "冻结子集 + 对拍" not fixed numbers.
- [Risk] 35 scaffold warnings (timing/controlflow attr-order) → Mitigation: cosmetic; will be cleaned when REQs are upgraded to real content; not blocking.

## Migration Plan

1. D1 closes (WIP preserved, rustfmt clean).
2. REQ-010 compiler modularization (single owner).
3. Windows B/C/D/E/F per DAG.
4. V-wave single farm run: build → bytecode/interpreter/harness tests → test262 (5,451 list) → bench → soak.
5. commit only after all gates green; commit message carries REQ anchors.

## Open Questions

**Resolved by user rulings 2026-12-12 (AskUserQuestion receipts, ts=1797062504704):**
- ~~Proxy/Reflect support tier matrix.~~ → Full ES2020, no tiering (REQ-BAOJS-006 updated; superseding REQ-BAOJS-022 removed as duplicate).
- ~~Intl first-batch API set and ICU4X 2.3 version pinning confirmation.~~ → Full ES2020, no first-batch subset (REQ-BAOJS-007 updated; REQ-BAOJS-023 removed as duplicate). ICU4X 2.3 remains design input only; version pin still requires per-task research before implementation.
- ~~Sub-domain test262 thresholds and ≥70% freeze values.~~ → Invalidated: full-corpus inventory precedes any denominator (REQ-BAOJS-021/019); no ratio may be treated as a pass line before the denominator is fixed. The 5,451-entry list is a regression gate only.

**Still open (genuinely deferrable):**
- Modules loader scope and TLA inclusion.
- Whether DNS enters product scope (currently only evaluation per parent PRD-REQ-PURE-010 AC06).
- Whether performance targets (≥10× boa, ≥0.5× SM153) remain as goals or get re-baselined after farm bench attribution (task 8.4).

These are genuinely deferrable to the implementation wave without changing specs/approach/task breakdown.