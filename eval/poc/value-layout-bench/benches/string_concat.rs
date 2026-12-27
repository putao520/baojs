//! Workload `string-concat` — Candidate A vs Candidate B3.
//!
//! Mirrors baojs `--bench-wrapped` (docs/oracle-execution-contract.md): 5 warmup rounds, N=0
//! startup floor (min of 5 samples) subtracted, 3 measured runs, 3-run median ns/op.
//!
//! Discriminating direction: kept as-is; string handle copy + rope append dominate so the
//! slot width difference shows (2026-12-27 farm run: B3 ≥ A, 13 vs 17 ns/op).

use std::hint::black_box;
use value_layout_bench::{median_three, run_three, string_concat, HeapTable, ValueA, ValueB3};

const ITERS: u64 = 200_000;
const WARMUP: u64 = 5;

fn main() {
    let a = run_three(
        |n| {
            let mut heap = HeapTable::default();
            let r = string_concat::<ValueA>(n, &mut heap);
            black_box(r);
        },
        ITERS,
        WARMUP,
    );
    let b = run_three(
        |n| {
            let mut heap = HeapTable::default();
            let r = string_concat::<ValueB3>(n, &mut heap);
            black_box(r);
        },
        ITERS,
        WARMUP,
    );

    let (a1, a2, a3) = a.expect("valuea string_concat measurement must be valid");
    let (b1, b2, b3) = b.expect("valueb3 string_concat measurement must be valid");
    let am = median_three(a1, a2, a3);
    let bm = median_three(b1, b2, b3);

    println!(
        "{{\"schema\":\"baojs-value-layout-bench-v1\",\"workload\":\"string-concat\",\"candidate\":\"A\",\"runs\":[{a1},{a2},{a3}],\"median_ns_per_op\":{am},\"iterations\":{ITERS}}}"
    );
    println!(
        "{{\"schema\":\"baojs-value-layout-bench-v1\",\"workload\":\"string-concat\",\"candidate\":\"B3\",\"runs\":[{b1},{b2},{b3}],\"median_ns_per_op\":{bm},\"iterations\":{ITERS}}}"
    );
}
