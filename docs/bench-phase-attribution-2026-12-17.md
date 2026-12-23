# Bench phase attribution — 2026-12-17 (task 8.4)

<!-- @trace REQ-BAOJS-018 -->

## Scope

Task 8.4 requires separating compile-only from execute-only before judging the
P2/P1 end-to-end benchmark regression (P1 baseline `bench/baseline.json`,
measured 2026-12-10 on farm 16.18.0.1, metric = compile+execute end-to-end).

The carrier is the new `--bench-phases` mode in `crates/harness/src/main.rs`
(schema `baojs-bench-phase-v1`). It emits three independent wall-clock lines per
workload:

| phase | timed region | excluded |
|---|---|---|
| `compile` | `baojs_interpreter::compile(source)` only | VM creation, execution |
| `execute` | `Vm::with_host(program, NullHost)` + `Vm::run()` | per-round `compile` (outside the timing window) |
| `compile+execute` | `compile` + `Vm::with_host` + `Vm::run` | — |

Warmup runs all three real phase paths before measurement. `iterations == 0`
fails closed (refuses to divide by zero). `--bench`, `--bench-phases`,
`--soak`, `--test262-root` are mutually exclusive; the legacy `--bench` path is
unchanged.

## Farm evidence

- Carrier script: `bao/.claude/run-bench-phases.sh` → farm container
  `/outbox/run-bench-phases.sh` (release build, then `--bench-phases`, then
  legacy `--bench`).
- Log: `bao/.claude/v-farm-baojs-bench-phases-v2.log`
  - `BUILD_RC=0` (line 220)
  - 24 phase JSON lines (lines 222–245, 8 workloads × 3 phases), all
    `"status":"ok"`, all `ns_per_op > 0`
  - `BENCH_PHASES_RC=0` (line 246)
  - 8 legacy JSON lines (lines 248–255), schema unchanged, all `"status":"ok"`
  - `BENCH_LEGACY_RC=0` (line 256), `===DONE===` (line 257)
- Default V single path with the harness change present:
  `bao/.claude/v-farm-baojs-bench-phases-v1.log` → wrapper `RUNV_RC=0`
  (`tasks/b72xwwbcb.output`), log gates BUILD_RC=0 (223), TREE_RC=0 (225),
  BOA_HITS=0 (226), TESTS_RC=0 (1118), T262_RC=0 (1121), BENCH_RC=0 (1131),
  SOAK_RC=0 (1142), `===DONE===` (1143); test counts identical to V16/V17.

## Measurements (ns/op, single farm run)

| workload | compile | execute | compile+execute | compile share of total | execute share of total | P2/P1 (legacy / P1 baseline) |
|---|---:|---:|---:|---:|---:|---:|
| arith-loop | 19,415.32 | 3,819,149.91 | 3,075,825.60 | 0.63% | 124.17% | 1.606× |
| fib-recursion | 34,407.02 | 12,596,627.63 | 11,019,940.84 | 0.31% | 114.31% | 1.994× |
| string-concat | 18,028.65 | 508,601.14 | 568,115.50 | 3.17% | 89.52% | 2.344× |
| array-index | 44,320.00 | 3,990,347.76 | 3,906,418.54 | 1.13% | 102.15% | 1.423× |
| object-property | 22,142.20 | 1,336,386.51 | 1,379,212.84 | 1.61% | 96.89% | 1.868× |
| bitwise-loop | 19,473.29 | 1,084,061.36 | 1,233,024.76 | 1.58% | 87.92% | 1.877× |
| function-calls | 28,602.19 | 1,320,118.60 | 1,435,348.51 | 1.99% | 91.97% | 1.965× |
| compare-branch | 27,716.67 | 1,085,949.45 | 1,220,310.68 | 2.27% | 88.99% | 1.951× |

Sources: phase columns from log lines 222–245; legacy end-to-end from lines
248–255; P1 baseline from `bench/baseline.json` (`measured: true`, farm
2026-12-10).

## Attribution conclusion

1. **Compile cost is not the driver.** Compile-only is 0.31%–3.17% of the
   compile+execute total on every workload (largest: string-concat 3.17%).
   Removing compile entirely can change nothing more than that share; the
   observed P2/P1 end-to-end ratios (1.42×–2.34×) are therefore **execution-side**,
   not parser/compiler-cost inflation.
2. **Execute-only is of the same order as the end-to-end total** on all eight
   workloads (87.9%–124.2%), confirming `Vm::with_host + Vm::run` carries
   essentially all of the cost in these workloads.
3. **No performance recovery work is implied or performed by this task.**
   Task 6.2 (≥10× boa, ≥0.5× SM153 Baseline) remains open.

## Honest observations / boundaries

- The three phases are independent wall-clock runs; `compile+execute` is NOT
  asserted to equal `compile-only + execute-only` (documented at
  `run_bench_phases`). In three workloads the execute-only sample exceeds the
  compile+execute sample (arith-loop 124.17%, fib-recursion 114.31%,
  array-index 102.15%); this is run-to-run farm variance (the fib-recursion
  legacy reading across consecutive farm runs in this session ranged from
  11.55 ms (default V chain, `v-farm-baojs-bench-phases-v1.log`) to 11.72 ms
  here, and V17 recorded 13.58 ms; the P2/P1 ratio also differs from the
  2026-12-12 baseline document, e.g. fib 2.282× vs 1.994×). Attribution relies
  on the compile share magnitude (≤3.17%), which is robust to this variance,
  not on arithmetic additivity.
- Legacy `--bench` semantics are unchanged (same JSON schema, same fields); the
  2026-12-12 documented P2/P1 ratios remain historical reference values.
- The farm run used the same image/toolchain/profile as the P1 baseline
  (`bao-build:ubuntu24`, nightly-2026-07-20, release).
