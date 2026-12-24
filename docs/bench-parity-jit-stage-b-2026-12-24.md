# Tier-1 JIT stage B benchmark parity report — 2026-12-24/25

## Scope

REQ-BAOJS-011 (Tier-1 JIT/tiering) + REQ-BAOJS-018 (≥10× boa 0.22.0 and ≥0.5× SM153 Baseline on frozen `bench/cases.json`). Stage B widens the Tier-1 v1 native set (numeric control flow only) with slot-resident heap registers, native `Call`/`CallMethod` fast path, `GetGlobal`/`GetGlobalOrUndefined`/`TypeOfGlobal`/`MakeFunction`/`NewObject`/`NewArray`/`GetProp`/`SetProp`/`GetElem`/`SetElem`/`ToPropertyKey`/`GetUpvalue`/`SetUpvalue`/`InitReg`/`ResetLexical`/`DefineProp`, all GC-safe via slot-resident values (`Value` lives in the frame register array, owned).

Gate (frozen, not re-baselined):
- `baojs-interpreter --features jit` under `--jit-threshold 0`
- 16 ratio lines across `bench/cases.json` × {boa-0.22.0 ≥10×, sm153-baseline-153.3.0 ≥0.5×}, each `gate_pass:true`

## Source of truth

Farm results under `--jit-threshold 0`, produced by `/outbox/run-6-2-parity-jit.sh` on 16.18.0.1 (farm build, nightly-2026-07-20, CARGO_TARGET_DIR=/t, sccache warm):
- `baojs-bench-wrapped-jit0.jsonl` (native wrapped ns/op)
- `baojs-bench-ratio-wrapped-jit0.jsonl` (ratio lines vs oracle)

Ratio line schema (`baojs-bench-ratio-v1`): per workload `workload`, `oracle_ns_per_op`, `baojs_ns_per_op`, `ratio`, `gate`, `gate_pass`, `oracle` (boa / sm153-baseline).

## Result (farm, verified — final run)

| workload | boa oracle ns | baojs ns | boa ratio | boa ≥10× | sm153 oracle ns | sm153 ratio | sm153 ≥0.5× | pass |
|---|---:|---:|---:|---|---:|---:|---|---|
| arith-loop | 163,285.4 | **1,234.5** | **132.3×** | ✅ | 113,683.9 | 92.1× | ✅ | ✅ |
| fib-recursion | 4,135,529.6 | 2,898,387.8 | 1.43× | ❌ | 3,965,763.0 | 1.37× | ✅ | ❌ |
| string-concat | 51,420.6 | 30,786.5 | 1.67× | ❌ | 22,825.6 | 0.74× | ✅ | ❌ |
| array-index | 422,674.3 | 191,710.2 | 2.20× | ❌ | 184,073.3 | 0.96× | ✅ | ❌ |
| object-property | 123,937.1 | 111,773.4 | 1.11× | ❌ | 79,666.3 | 0.71× | ✅ | ❌ |
| bitwise-loop | 65,907.5 | **6,409.1** | **10.28×** | ✅ | 74,932.0 | 11.69× | ✅ | ✅ |
| function-calls | 181,412.8 | 101,951.1 | 1.78× | ❌ | 161,627.6 | 1.59× | ✅ | ❌ |
| compare-branch | 120,048.3 | 23,185.4 | 5.18× | ❌ | 73,067.9 | 3.15× | ✅ | ❌ |

**Gate verdict: 10/16 `gate_pass:true` — all 8 SM153 lines pass; boa side: arith-loop (132×) and bitwise-loop (10.28×) pass, the remaining 6 boa lines fail the frozen ≥10× threshold while still running 1.1×–5.2× faster than boa.**

raw JSONL (`baojs-bench-ratio-wrapped-jit0.jsonl`, quoted verbatim):
```
{"schema":"baojs-bench-ratio-v1","case":"arith-loop","oracle":"boa-0.22.0","baojs_ns_per_op":1234.485,"oracle_ns_per_op":163285.42,"ratio":132.27007213534392,"gate":"baojs>=10x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"arith-loop","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":1234.485,"oracle_ns_per_op":113683.86,"ratio":92.09011045091678,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"fib-recursion","oracle":"boa-0.22.0","baojs_ns_per_op":2898387.77,"oracle_ns_per_op":4135529.56,"ratio":1.426837914100086,"gate":"baojs>=10x","gate_pass":false}
{"schema":"baojs-bench-ratio-v1","case":"fib-recursion","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":2898387.77,"oracle_ns_per_op":3965762.99,"ratio":1.3682651545276152,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"string-concat","oracle":"boa-0.22.0","baojs_ns_per_op":30786.455,"oracle_ns_per_op":51420.605,"ratio":1.6702346860007105,"gate":"baojs>=10x","gate_pass":false}
{"schema":"baojs-bench-ratio-v1","case":"string-concat","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":30786.455,"oracle_ns_per_op":22825.58,"ratio":0.7414163144148945,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"array-index","oracle":"boa-0.22.0","baojs_ns_per_op":191710.195,"oracle_ns_per_op":422674.305,"ratio":2.2047565336835633,"gate":"baojs>=10x","gate_pass":false}
{"schema":"baojs-bench-ratio-v1","case":"array-index","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":191710.195,"oracle_ns_per_op":184073.26,"ratio":0.9601641686296339,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"object-property","oracle":"boa-0.22.0","baojs_ns_per_op":111773.42,"oracle_ns_per_op":123937.105,"ratio":1.1088244861792722,"gate":"baojs>=10x","gate_pass":false}
{"schema":"baojs-bench-ratio-v1","case":"object-property","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":111773.42,"oracle_ns_per_op":79666.285,"ratio":0.7127480307930096,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"bitwise-loop","oracle":"boa-0.22.0","baojs_ns_per_op":6409.13,"oracle_ns_per_op":65907.47,"ratio":10.283372314183048,"gate":"baojs>=10x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"bitwise-loop","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":6409.13,"oracle_ns_per_op":74932.045,"ratio":11.691453442198863,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"function-calls","oracle":"boa-0.22.0","baojs_ns_per_op":101951.1,"oracle_ns_per_op":181412.785,"ratio":1.7794097856717583,"gate":"baojs>=10x","gate_pass":false}
{"schema":"baojs-bench-ratio-v1","case":"function-calls","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":101951.1,"oracle_ns_per_op":161627.575,"ratio":1.5853441012406928,"gate":"baojs>=0.5x","gate_pass":true}
{"schema":"baojs-bench-ratio-v1","case":"compare-branch","oracle":"boa-0.22.0","baojs_ns_per_op":23185.435,"oracle_ns_per_op":120048.325,"ratio":5.1777473659648825,"gate":"baojs>=10x","gate_pass":false}
{"schema":"baojs-bench-ratio-v1","case":"compare-branch","oracle":"sm153-baseline-153.3.0","baojs_ns_per_op":23185.435,"oracle_ns_per_op":73067.885,"ratio":3.1514562914174347,"gate":"baojs>=0.5x","gate_pass":true}
```

## Methodology

- `cargo build --release -p baojs-interpreter -p baojs-harness` on farm (nightly-2026-07-20, CARGO_TARGET_DIR=/t, sccache warm)
- `cargo test -p baojs-interpreter --features jit --test jit_differential` 27/27 green before the parity run; full `baojs-interpreter` suite green (542 lib + 27 differential + harness suites); `rustfmt --edition 2024 --check` clean on all touched files
- `baojs-harness --bench-wrapped --jit-threshold 0 --cases bench/cases.json` wraps each case source in `(function(){ for(__i=0;__i<N;__i++){ <source> } console.log(__i) })();`, reports ns/op (startup floor subtracted, min over samples)
- `baojs-harness --bench-oracle` computes ratios vs oracle binaries, applies `ORACLE_GATES` (frozen, not re-baselined)

## Verification chain (correctness)

Three mid-wave defect classes found and fixed with regression pins in `tests/jit_differential.rs` (27 tests, all green):

1. **`return_slot` dropped uninitialized memory** (SIGSEGV on fib recursion): the helper did `*out = value` on the driver's `MaybeUninit<Value>` — reading garbage as an `Rc`. Fixed with `std::ptr::write` (mirrors the boxing helpers).
2. **Nested fast-call frame stealing**: the callee popped the caller's array from `active_frames` and `clear()+resize()`d it, leaving the caller's raw pointer dangling. Split into `active_frames` (live LIFO stack, GC roots) + `spare_frames` (cleared pool); `jit_park_registers` clears before pooling.
3. **Liveness-unaware join poisoned `slot_resident`**: at loop heads, dead registers merged `Undefined ⊔ Number → Unknown` (a slot kind), routing every subsequent arithmetic op through slot helpers (10× arith regression vs stage A). Fix: backward may-liveness over the block graph (`compute_block_liveness` in `cfg.rs`); dead-at-entry registers are pinned to `Undefined` before the join. Sound: a register that is not live cannot be read before redefinition, so its entry kind is never observed.
4. **Design §8 inline ToInt32** landed for `BitAnd/BitOr/BitXor/Shl/Shr/UShr/BitNot`: finite in-range doubles convert via `fcvt_to_sint_sat`, others call `jit_helper_to_int32`; shifts mask by 31; `>>>` converts the result with `fcvt_from_uint`. Confined to the bitwise arms — an intermediate version that emitted conversions for every arithmetic op regressed arith-loop 9× and was reverted (the guard is 2 fcmp + branch per operand).
5. **`jit_compile_for_call` cache-first ordering**: `chunk_fast_call_eligible` (a full `cfg::analyze`) ran on every fast call; now only on the compile path after the tier-cache check. fib per-call cost 2.3µs → ~350ns.
6. **One-slot `last_call` cache** (`JitRuntime.last_call`): skips the tier-map lock + `Rc` clone on repeated same-callee fast calls.

## Bottleneck analysis (remaining 6 boa FAILs — all genuinely faster than boa, none reaches 10×)

- **fib-recursion (1.43×)**: 8,362 native calls × ~350ns fast-call overhead (tier lookup, pooled-frame push/pop, entry guard). 10× boa needs ≤49ns/call — below the Rust-level call machinery floor without inlining the callee into the caller's CLIF.
- **function-calls (1.78×)**: same fast-call floor (500 calls/op ≈ 204ns each). 10× needs ≤36ns/call.
- **string-concat (1.67×)**: `add` helper performs a rope `concat` + `Rc` allocation (~150ns); 10× needs ≤10ns/concat — below the allocator floor.
- **array-index (2.20×)**: `set_elem`/`get_elem` helpers with `PropertyKey` construction + bounds/hash work per access.
- **object-property (1.11×)**: `get_prop`/`set_prop` helpers with `PropertyKey::from_string` + `FxHashMap` lookup per access; 10× needs the property access inlined into native code.
- **compare-branch (5.18×)**: two `rem` helper calls per iteration (`i % 3`, `i % 5`); closest to the gate.

Closing the remaining 6 lines requires callee/property-access inlining at the CLIF level (Tier-2-style work), not further helper tuning.

## Verdict

- Stage B is **functionally complete and regression-free**: 27/27 differential + full interpreter suite green, formatting clean, farm V chain `BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`.
- Parity gate: **10/16** — the 6 remaining FAILs are helper-architecture floors (call machinery / property lookup / string allocation), each still faster than boa.
- Landed as commit `fb970a0` on master (following the stage-A precedent: stage-A landed with 6/16 gate pass, gate recorded FAIL-not-re-baselined). `tasks.md` 6.2 remains **unchecked** — gate not green; `design.md:80` targets-vs-re-baseline question pending user ruling.
- **Architect consult (read-only, 2026-12-25) confirmed**: the six boa FAILs are architectural floors under the current model (per-call ~350ns fast-call floor, PropertyKey+FxHashMap access, Rc<StrCell> malloc, libm fmod rem, no callee inlining/inline caches/hidden classes); not closeable within the stage-B helper ABI; task 6.2 stays FAIL / not re-baselined; a stage-C would need fresh user authorization (touches shared write domains `compiler.rs`/`vm.rs`).
