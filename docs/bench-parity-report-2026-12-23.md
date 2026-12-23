# Bench measurement-parity report — 2026-12-23 (task 6.2, REQ-BAOJS-018)

<!-- @trace REQ-BAOJS-018 -->

## Why this report

The 2026-12-17 report measured the baojs side with the legacy `--bench` mode
(one `execute_quiet` per op: compile + `Vm::with_host` full realm install + run,
~1.3ms fixed cost per op on an empty script) while the process-external oracles
(boa-0.22.0, sm153-baseline-153.3.0) run the wrapper loop
`for (__i=0; __i<warmup+iterations; ++__i) { body }` once per process and subtract
the `wrapper(0)` startup floor. The harness now provides `--bench-wrapped`
(commit `69519de`, doc `docs/oracle-execution-contract.md`), which measures the
baojs side with the same wrapper shape: compile once outside the timing window,
K warmups + R samples (minimum) for `startup_ns` and `measured_ns`, then
`ns_per_op = (measured_ns - startup_ns) / iterations`.

The oracle poll interval was also fixed from 10ms to 100µs: the 10ms poll
quantized the 2026-12-17 samples onto a 10ms staircase.

## Farm run

Script: `bao/.claude/run-6-2-parity.sh` → farm container `/outbox/run-6-2-parity.sh`
(`bao/.claude/v-gap-w2-logs/parity-6-2-v1.log`). All gates: `BUILD_RC=0`
`ORACLE_TESTS_RC=0` `BENCH_WRAPPED_RC=0` `BENCH_LEGACY_RC=0` `ORACLE_WRAPPED_RC=0`
`ORACLE_LEGACY_RC=0`. Raw JSONL: `bao/.claude/bench-6-2-parity/`.

## Wrapped parity measurements (baojs vs oracles, ns/op)

| workload | baojs ns/op | boa ns/op | SM153 ns/op | ratio vs boa | ratio vs SM153 |
|---|---:|---:|---:|---:|---:|
| arith-loop | 1,393,624.1 | 140,120.9 | 136,330.3 | 0.1005 | 0.0978 |
| fib-recursion | 14,085,640.9 | 6,961,941.7 | 1,796,683.6 | 0.4943 | 0.1276 |
| string-concat | 172,969.9 | 58,272.3 | 25,693.2 | 0.3369 | 0.1485 |
| array-index | 2,703,773.4 | 384,031.1 | 188,066.5 | 0.1420 | 0.0696 |
| object-property | 715,322.9 | 138,232.5 | 84,564.4 | 0.1932 | 0.1182 |
| bitwise-loop | 530,894.2 | 66,271.0 | 70,192.1 | 0.1248 | 0.1322 |
| function-calls | 993,340.5 | 211,948.8 | 148,381.7 | 0.2134 | 0.1494 |
| compare-branch | 534,568.8 | 121,398.7 | 66,899.3 | 0.2271 | 0.1251 |

All 16 wrapped ratio lines are `gate_pass:false` (gates unchanged: baojs must be
≥10× faster than boa, ≥0.5× SM153 Baseline).

## Wrapped vs legacy baojs side (same farm run)

| workload | legacy --bench ns/op | wrapped ns/op | wrapped / legacy |
|---|---:|---:|---:|
| arith-loop | 3,481,751.8 | 1,393,624.1 | 0.4003 |
| fib-recursion | 16,206,677.5 | 14,085,640.9 | 0.8691 |
| string-concat | 1,230,175.3 | 172,969.9 | 0.1406 |
| array-index | 4,785,963.0 | 2,703,773.4 | 0.5649 |
| object-property | 2,628,751.6 | 715,322.9 | 0.2721 |
| bitwise-loop | 1,781,260.2 | 530,894.2 | 0.2980 |
| function-calls | 2,441,083.7 | 993,340.5 | 0.4069 |
| compare-branch | 1,620,183.1 | 534,568.8 | 0.3299 |

Under the parity shape the baojs side improves 1.15×–7.1× across the eight
workloads (the legacy number includes a full compile + realm install per op;
fib-recursion is the smallest gain at 0.87 because its per-op cost dwarfs the
fixed term).
The remaining gap to the gates is execution-side and is tracked under task 6.2.

