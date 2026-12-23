# Bench report — task 6.2 (REQ-BAOJS-018-AC01)

<!-- @trace REQ-BAOJS-018 -->

Date: 2026-12-17. Host: farm 16.18.0.1, container `bao-build:ubuntu24`,
nightly-2026-07-20, release profile. Single run (`v-final4-6-2.log`), the
same container runs every gate.

## Oracles

| id | build | notes |
|---|---|---|
| `boa-0.22.0` | `boa_cli 0.22.0` (crates.io), `cargo build --release --locked` in farm project `baojs-oracle-boa-*`, isolated `CARGO_TARGET_DIR=/oracle/boa-cli/target` | process-external; never in the baojs dep graph (`BOA_HITS=0` verified on `cargo tree -p baojs-interpreter`) |
| `sm153-baseline-153.3.0` | `sm153-baseline-oracle` scratch host linking `bao-mozjs =0.24.8` (same crate as the bao main repo), `JS_SetGlobalJitCompilerOption`: `ION_ENABLE=0`, `BASELINE_INTERPRETER_ENABLE=0`, `BASELINE_ENABLE=1`, read-back verified | process-external C++ SpiderMonkey 153.3.0 Baseline tier; user ruling 2026-12-17 keeps it as an external oracle (reference only) |

Execution contract: `docs/oracle-execution-contract.md` (process wall clock,
startup floor = minimum of 5 warmed-up `N=0` spawns, `startup-noise` floor
0.2 ms, hard timeout 60 s, fail-closed statuses, schemas
`baojs-bench-oracle-v1` / `baojs-bench-ratio-v1`).

## Measurements

`ns_per_op` per side; `ratio = oracle_ns_per_op / baojs_ns_per_op` (a ratio
below 1 means baojs is slower). Workloads: frozen `bench/cases.json`
(200 iterations / 20 warmup, fib-recursion 100). baojs side is the in-process
`--bench` line from the same container run.

| workload | baojs ms | boa ms | SM153 ms | ratio vs boa | ratio vs SM153 | status |
|---|---:|---:|---:|---:|---:|---|
| arith-loop | 2.448 | 0.152 | 0.101 | 0.062 | 0.041 | ok/ok |
| array-index | 4.085 | 0.453 | 0.202 | 0.111 | 0.049 | ok/ok |
| bitwise-loop | 1.214 | 0.051 | 0.051 | 0.042 | 0.042 | ok/ok |
| compare-branch | 1.220 | 0.102 | 0.202 | 0.084 | 0.166 | ok/ok |
| fib-recursion | 10.622 | 6.169 | 1.819 | 0.581 | 0.171 | ok/ok |
| function-calls | 1.421 | 0.252 | 0.203 | 0.177 | 0.143 | ok/ok |
| object-property | 1.560 | 0.152 | 0.102 | 0.098 | 0.065 | ok/ok |
| string-concat | 0.610 | 0.051 | — | 0.084 | — | ok/startup-noise |

`string-concat` SM153: measured−startup = 53,427 ns < 0.2 ms noise floor
(the Baseline tier flattens the 200-iteration concat), so the harness emits
`status":"startup-noise"` with no ratio — fail-closed, not fabricated.

## Gate verdict (REQ-BAOJS-018-AC01)

| gate | requirement | measured (best case) | pass |
|---|---|---|---|
| vs boa | baojs ≥ 10× faster (ratio ≥ 10.0) | 0.581 (fib-recursion); all others ≤ 0.177 | **false** |
| vs SM153 Baseline | baojs ≥ 0.5× (ratio ≥ 0.5) | 0.171 (fib-recursion); all others ≤ 0.166 | **false** |

All 15 computed ratio lines are `gate_pass:false`. The raw JSONL is
`outbox/baojs-bench-ratio-6-2.jsonl` (farm). **The gate is not re-baselined**: the
measured state is that baojs is currently 1.7×–24× slower than boa and
5.8×–24× slower than the SM153 Baseline tier on the frozen workloads, and
closing that gap is the remaining work of 6.2, not a measurement change.

## Provenance

- Gate run: `outbox/v-final4-6-2.log` — BUILD_RC=0 (221), TREE_RC=0 (223),
  BOA_HITS=0 (224), TESTS_RC=0 (1171), T262_RC=0 (1174, positive 1201/0/0,
  parse_negative 4250/0), BENCH_RC=0 (1176), ORACLE_RC=0 (1218), SOAK_RC=0
  (1262, 209→209), `===DONE===` (1263).
- Test counts: interpreter lib 436 passed/0 failed, intl 56/0,
  oracle_bench 27/0, intl_semantics 5/0, harness 10/0, iteration_completions
  87/0, module_semantics 21/0, bytecode 11/0.
- Both oracle binaries in `outbox/oracle/`; builds reproducible from
  `oracle/boa-cli/` and `oracle/sm153/` (scratch projects, outside the baojs
  workspace).
