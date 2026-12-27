//! Workload `arith-loop` — Candidate A (NaN-boxed 8B ValueA) vs Candidate B3 (16B repr(C,u8)
//! ValueB3 + GcHandle payload).
//!
//! Mirrors baojs `--bench-wrapped` (docs/oracle-execution-contract.md): 5 warmup rounds, N=0
//! startup floor (min of 5 samples) subtracted, 3 measured runs, 3-run median ns/op.

use value_layout_bench::{arith_loop, median_three, run_three, HeapTable, ValueA, ValueB3};

const ITERS: u64 = 1_000_000;
const WARMUP: u64 = 5;

fn main() {
    let mut heap_a = HeapTable::default();
    let a = run_three(
        |n| {
            let _ = arith_loop::<ValueA>(n, &mut heap_a);
        },
        ITERS,
        WARMUP,
    );
    let mut heap_b = HeapTable::default();
    let b = run_three(
        |n| {
            let _ = arith_loop::<ValueB3>(n, &mut heap_b);
        },
        ITERS,
        WARMUP,
    );

    let (a1, a2, a3) = a.expect("valuea arith_loop measurement must be valid");
    let (b1, b2, b3) = b.expect("valueb3 arith_loop measurement must be valid");
    let am = median_three(a1, a2, a3);
    let bm = median_three(b1, b2, b3);

    println!(
        "{{\"schema\":\"baojs-value-layout-bench-v1\",\"workload\":\"arith-loop\",\"candidate\":\"A\",\"runs\":[{a1},{a2},{a3}],\"median_ns_per_op\":{am},\"iterations\":{ITERS}}}"
    );
    println!(
        "{{\"schema\":\"baojs-value-layout-bench-v1\",\"workload\":\"arith-loop\",\"candidate\":\"B3\",\"runs\":[{b1},{b2},{b3}],\"median_ns_per_op\":{bm},\"iterations\":{ITERS}}}"
    );
}
