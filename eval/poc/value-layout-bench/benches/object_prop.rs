//! Workload `object-property` — Candidate A vs Candidate B3.
//!
//! Mirrors baojs `--bench-wrapped` (docs/oracle-execution-contract.md): 5 warmup rounds, N=0
//! startup floor (min of 5 samples) subtracted, 3 measured runs, 3-run median ns/op.

use value_layout_bench::{median_three, object_prop, run_three, HeapTable, ValueA, ValueB3};

const ITERS: u64 = 500_000;
const WARMUP: u64 = 5;

fn main() {
    let a = run_three(
        |n| {
            let mut heap = HeapTable::default();
            let _ = object_prop::<ValueA>(n, &mut heap);
        },
        ITERS,
        WARMUP,
    );
    let b = run_three(
        |n| {
            let mut heap = HeapTable::default();
            let _ = object_prop::<ValueB3>(n, &mut heap);
        },
        ITERS,
        WARMUP,
    );

    let (a1, a2, a3) = a.expect("valuea object_prop measurement must be valid");
    let (b1, b2, b3) = b.expect("valueb3 object_prop measurement must be valid");
    let am = median_three(a1, a2, a3);
    let bm = median_three(b1, b2, b3);

    println!(
        "{{\"schema\":\"baojs-value-layout-bench-v1\",\"workload\":\"object-property\",\"candidate\":\"A\",\"runs\":[{a1},{a2},{a3}],\"median_ns_per_op\":{am},\"iterations\":{ITERS}}}"
    );
    println!(
        "{{\"schema\":\"baojs-value-layout-bench-v1\",\"workload\":\"object-property\",\"candidate\":\"B3\",\"runs\":[{b1},{b2},{b3}],\"median_ns_per_op\":{bm},\"iterations\":{ITERS}}}"
    );
}
