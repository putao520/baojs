# value-layout-bench — W1.1 representation microbenchmark carrier

Standalone crate (mirrors `bao/eval/poc/*` convention), zero dependency on the baojs
interpreter crates. Compares two 64-bit `Value` encodings for baojs JIT stage C (D1),
measured on 3 workloads (frozen in `bench/cases.json`) with `ns/op` per the baojs
`--bench-wrapped` methodology (`docs/oracle-execution-contract.md`).

## Candidates

| Candidate | Encoding | Size |
|---|---|---|
| **A** NaN-boxing | `ValueA(u64)` — prefix bits 63..52 = `0xFFF`, 4-bit tag bits 48..51, 48-bit payload (index u32 + generation u16) | 8 B |
| **B3** tag+payload | `#[repr(C,u8)]` enum — tag u8 @ offset 0, payload @ offset 8; heap variants carry `GcHandle { index: u32, generation: u32 }` | 16 B |

Layout constants mirror W1.0 `crates/interpreter/src/value/layout.rs`:
`TAG_OFFSET=0`, `PAYLOAD_OFFSET=8`, `VALUE_B3_SIZE=16`, `TAG_*` = 0..9.

## Workloads

- `arith-loop` (1M iters): `s = s + i*3 - 1` number-heavy body, ~1/7 alloc pressure.
- `object-property` (500k iters): `o.x = o.x + i` — handle copy + property load/store.
- `string-concat` (200k iters): `s = s + "ab"` — append + `Value::String` handle copy, ~1/3 alloc.

## Measurement

`startup_floor`: min of 5 N=0 samples subtracted; 5 warmup runs; 3 measured runs; report 3-run median ns/op (`measure_once` / `run_three` / `median_three` in `src/lib.rs`).

## Run (farm only — E/C agent禁运行 cargo)

```
cargo bench --manifest-path eval/poc/value-layout-bench/Cargo.toml --release
```

or via the bao farm entry point (`~/.local/bin/bao-remote-build`), once the W1.1
implementation lands. Output schema `baojs-value-layout-bench-v1` (JSON lines), one
line per candidate per workload:
`{"schema":..., "workload":..., "candidate":"A\|B3","runs":[...],"median_ns_per_op":...,"iterations":...}`.

Feeds the Candidate-A vs Candidate-B3 decision in design doc §2.4/2.4a.
