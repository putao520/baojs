# Bench parity + Tier-1 JIT stage-A report — 2026-12-23 (task 6.2, REQ-BAOJS-018)

<!-- @trace REQ-BAOJS-018 -->

Farm run: `bao/.claude/v-gap-w2-logs/parity-jit-6-2-v2.log` → container `/outbox/run-6-2-parity-jit.sh` (same script as `bao/.claude/run-6-2-parity-jit.sh`).
Raw JSONL: `bao/.claude/bench-6-2-parity/baojs-bench-{wrapped,ratio}-wrapped-jit{,0}.jsonl` (the `-jit0` files are `--jit-threshold 0` JIT-enabled; the `-jit` files are interpreter-only).

Run gates: `BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`;
`jit_differential` 15 passed / 0 failed / 0 ignored (`bao/.claude/v-gap-w2-logs/jit-v2-tests-2.log`); `oracle_bench` 39 passed / 0 failed.

## What Tier-1 v2 stage A adds

- `crates/interpreter/src/jit/cfg.rs`: register-kind dataflow + basic-block CFG + per-step `Native`/`Deopt` classification + flushable-at-deopt liveness gate (`cfg::analyze`, `cfg::chunk_supported`).
- `crates/interpreter/src/jit/compiler.rs`: CFG lowering (numeric arithmetic/comparisons/bitwise helpers, `typeof` constant folding, branches, locals, params, `Return` boxing) and partial compilation: anything outside the native set is a deopt point that flushes flushable registers by kind (`jit_helper_set_register`) then `jit_deopt(UnsupportedInstruction, pc)`; the interpreter resumes at that pc.
- `crates/interpreter/src/jit/helpers.rs`: new helpers (`check_entry_params`, `param_number`, `box_boolean`, `to_int32`, `rem/pow/bit_*`, `set_register`).
- `crates/interpreter/src/vm.rs`: `jit_safe_point` enters native code at any frame with `pc == 0` (including frames with a call destination).
- `crates/harness`: `--bench-wrapped --jit-threshold N` enables JIT on the wrapped bench VMs and records `jit_threshold` in the wrapped line.

## JIT-enabled wrapped measurements (`--bench-wrapped --jit-threshold 0`)

| workload | baojs JIT ns/op | baojs interp ns/op | JIT speedup | ratio vs boa (JIT) | ratio vs SM153 (JIT) | gate_pass (boa/sm) |
|---|---:|---:|---:|---:|---:|---|
| arith-loop | 8,445.8 | 1,681,603.5 | 199.11x | 18.4055 | 9.6454 | True/True |
| fib-recursion | 12,317,518.8 | 13,196,757.2 | 1.07x | 0.3144 | 0.1503 | False/False |
| string-concat | 173,066.9 | 168,213.7 | 0.97x | 0.3224 | 0.6270 | False/True |
| array-index | 2,651,389.4 | 2,532,404.6 | 0.96x | 0.1574 | 0.0683 | False/False |
| object-property | 758,096.0 | 704,644.6 | 0.93x | 0.1979 | 0.0905 | False/False |
| bitwise-loop | 25,657.6 | 501,771.4 | 19.56x | 3.2103 | 2.4182 | False/True |
| function-calls | 900,044.5 | 936,686.4 | 1.04x | 0.2482 | 0.1657 | False/False |
| compare-branch | 12,002.2 | 515,230.2 | 42.93x | 10.2171 | 5.3163 | True/True |

Gate passes: 6/16 ratio lines `gate_pass:true` (gates unchanged: baojs >= 10x boa, baojs >= 0.5x SM153).

## Per-workload interpretation (honest boundary of stage A)

- **arith-loop** (18.41x boa, 9.65x SM153, both gates pass): the wrapper loop is pure numeric arithmetic and all of it runs natively after the first promotion.
- **compare-branch** (10.22x boa, 5.32x SM153, both gates pass): comparison/`%`/branch loop compiles natively.
- **bitwise-loop** (3.21x boa, 2.42x SM153; SM153 gate passes): numeric loop with `^`/`<<` helper calls compiles natively.
- **string-concat** (0.32x boa, 0.63x SM153 at the 0.5 gate): loop contains `GetGlobal`/`GetProp`/`CallMethod` per iteration and deopts; the interpreter-side number is 173µs vs 168µs interpreted (JIT does not help), and the SM153 oracle line in this run read 108.5µs (vs 24.6µs in the earlier parity run) — the SM153 string gate pass here is oracle-side variation, not a JIT gain; do not count it as closed.
- **fib-recursion** (0.31x boa, 0.15x SM153): each `fib` call frame has params and deopts at `GetUpvalue`/`Call`; the native prologue runs but the recursive body stays interpreted, and each call re-enters native at pc 0 only to deopt again.
- **array-index / object-property / function-calls** (0.16x–0.25x boa, 0.07x–0.17x SM153): their loops contain `NewArray`/`NewObject`/`GetProp`/`SetProp`/`Call` deopt points; a deopt resumes in the interpreter for the remainder of the chunk, so one deopt per iteration makes the native prefix amortize to ~1x.

Stage A therefore closes 2 of the 8 workloads against both gates (arith-loop, compare-branch) and adds a SM153-gate pass on bitwise-loop; the gate remains FAIL overall and is not re-baselined. The remaining 5 workloads need stage B (native lowering for property/array/global/call or loop-internal native re-entry).

## Oracle side of this run (same farm run, `--bench-oracle`)

| workload | boa ns/op | SM153 ns/op |
|---|---:|---:|
| arith-loop | 155,449.1 | 81,463.4 |
| fib-recursion | 3,872,668.3 | 1,851,845.8 |
| string-concat | 55,805.0 | 108,514.8 |
| array-index | 417,452.8 | 180,984.0 |
| object-property | 150,048.4 | 68,592.6 |
| bitwise-loop | 82,369.5 | 62,045.5 |
| function-calls | 223,389.1 | 149,161.6 |
| compare-branch | 122,627.8 | 63,807.3 |

Oracle values vary run-to-run (e.g. SM153 string-concat 108.5µs here vs 24.6µs in the earlier parity run, SM153 fib 1.85ms vs 2.31ms); the ratio lines above are computed within this run only.
