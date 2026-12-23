//! REQ-BAOJS-018 process-external oracle execution contract tests
//! (`docs/oracle-execution-contract.md`, `--bench-oracle` mode).
//!
//! Coverage:
//!  - wrapper generation (`for (var __i = 0; __i < N; __i++)` over
//!    `warmup + iterations`, N = 0 startup probe, console.log result probe);
//!  - startup-floor aggregation: minimum over R N=0 samples, K throwaway
//!    warm-up spawns before both the startup and measured phases
//!    (`--oracle-startup-warmup` default 2, `--oracle-startup-reps` default 5,
//!    0 reps rejected), and `startup_reps` echoed on the oracle line;
//!  - startup-noise floor (`--oracle-noise-floor-ms` default 0.2): a delta
//!    below the floor is status `startup-noise` with `delta_ns` echoed and no
//!    ratio computed;
//!  - startup-floor subtraction pure function
//!    `ns_per_op = (measured - startup) / iterations`;
//!  - fail-closed statuses `oracle-missing`, `timeout`, `error` (with stderr
//!    tail) and `startup-dominated`;
//!  - ratio aggregation refusing non-ok or missing baojs lines
//!    (`not-computed` + `gate_pass: false`);
//!  - ratio direction `oracle / baojs`, gate literals/thresholds per oracle id
//!    and exact boundary values (10.0 / 0.5 pass);
//!  - `--bench-wrapped` CLI parsing/exclusions, its `wrapped_ns_per_op`
//!    status boundaries (dominated / noise / ok) and output compatibility
//!    with `parse_baojs_bench`.
//!
//! `baojs-harness` is a binary-only crate (`src/main.rs`, no lib target and
//! `Cargo.toml` is outside this task's write domain), so the pure helpers are
//! exercised through a `#[path]` include of the binary root. Process-level
//! tests spawn the real `baojs-harness` binary with dummy `sh` oracle scripts
//! written into per-test temp directories: those scripts inspect `$1` (the
//! generated wrapper path) and exit 0 / sleep past the timeout / exit 3, so
//! neither timing nor wrapper generation is mocked.
//!
//! Tests are written, not executed, in this wave (V-wave runs them on farm).

use std::path::Path;

#[allow(dead_code)]
#[path = "../src/main.rs"]
mod harness;

use harness::{
    build_oracle_ratio_line, oracle_gate, oracle_id, oracle_noise_floor_check, oracle_ns_per_op,
    oracle_startup_min, oracle_stderr_tail, oracle_wrapper_script, parse_args_from,
    parse_baojs_bench, wrapped_ns_per_op,
};

#[test]
fn wrapper_script_contains_inner_loop_probe_and_total_iterations() {
    let source = "var result = 1 + 2;";
    let warmup = 20usize;
    let iterations = 200usize;
    let total = warmup + iterations;
    let script = oracle_wrapper_script(source, total);

    assert!(script.starts_with("(function () {\n"), "script: {script}");
    assert!(
        script.contains(&format!("for (var __i = 0; __i < {total}; __i++) {{")),
        "inner loop must run warmup + iterations = {total}: {script}"
    );
    assert!(script.contains(source), "source body missing: {script}");
    assert!(
        script.contains(
            "console.log(JSON.stringify(typeof result !== \"undefined\" ? result : null));"
        ),
        "liveness probe missing: {script}"
    );
    assert!(
        script.trim_end().ends_with("})();"),
        "outer IIFE must close: {script}"
    );

    // Startup probe: same wrapper with N = 0 (empty loop execution).
    let startup = oracle_wrapper_script(source, 0);
    assert!(
        startup.contains("for (var __i = 0; __i < 0; __i++) {"),
        "startup probe wrapper must use N=0: {startup}"
    );
}

#[test]
fn ns_per_op_subtracts_startup_and_divides_by_iterations() {
    assert_eq!(oracle_ns_per_op(1_000_000, 200_000, 100), Some(8_000.0));
    let fractional = oracle_ns_per_op(10, 1, 4).expect("not startup-dominated");
    assert!((fractional - 2.25).abs() < f64::EPSILON);
    // measured < startup is startup-dominated: no fabricated ns/op value.
    assert_eq!(oracle_ns_per_op(100, 101, 10), None);
    // Equal timestamps are not startup-dominated; zero elapsed -> 0 ns/op.
    assert_eq!(oracle_ns_per_op(500, 500, 10), Some(0.0));
    // Divide-by-zero fails closed.
    assert_eq!(oracle_ns_per_op(1_000, 500, 0), None);
}

#[test]
fn oracle_startup_min_picks_minimum_and_rejects_empty() {
    assert_eq!(oracle_startup_min(&[]), None);
    assert_eq!(oracle_startup_min(&[42]), Some(42));
    // First sample is cold (619ms in the 2026-12-17 farm run); the minimum
    // discards it in favour of the warm sample.
    assert_eq!(
        oracle_startup_min(&[619_000_000, 10_000_000, 12_000_000, 9_800_000, 11_000_000]),
        Some(9_800_000)
    );
    assert_eq!(oracle_startup_min(&[7, 7, 9]), Some(7));
}

#[test]
fn oracle_noise_floor_check_covers_default_boundary_below_and_f64_precision() {
    // Default floor 0.2 ms = 200_000 ns; strictly below is noise.
    let startup = 1_000_000u64;
    assert!(oracle_noise_floor_check(startup + 199_999, startup, 0.2));
    assert!(!oracle_noise_floor_check(startup + 200_000, startup, 0.2));
    assert!(!oracle_noise_floor_check(startup + 200_001, startup, 0.2));
    // 0.2 ms must not collapse to an integer-millisecond floor of 0.
    assert!(oracle_noise_floor_check(startup + 100_000, startup, 0.2));
    // Sub-millisecond f64 floors convert to ns without truncating to ms.
    assert!(oracle_noise_floor_check(499, 0, 0.0005));
    assert!(!oracle_noise_floor_check(500, 0, 0.0005));
    assert!(!oracle_noise_floor_check(501, 0, 0.0005));
    // Fractional-nanosecond threshold keeps f64 precision.
    assert!(oracle_noise_floor_check(1_000, 1_000, 0.0000005));
    assert!(!oracle_noise_floor_check(1_001, 1_000, 0.0000005));
    // Zero floor disables the guard; negative / non-finite floors fail closed.
    assert!(!oracle_noise_floor_check(5_000, 5_000, 0.0));
    assert!(!oracle_noise_floor_check(1_000_000, 0, 0.0));
    assert!(oracle_noise_floor_check(5_000, 5_000, -0.1));
    assert!(oracle_noise_floor_check(5_000, 5_000, f64::NAN));
}

fn oracle_cli_args(extra: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = [
        "--bench-oracle",
        "--cases",
        "cases.json",
        "--boa",
        "boa-0.22.0",
        "--baojs-bench",
        "bench.jsonl",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect();
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    args
}

fn cli_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn cli_bench_wrapped_defaults_false_and_parses_with_cases() {
    let plain = parse_args_from(cli_args(&["--bench", "--cases", "cases.json"]))
        .expect("plain --bench args");
    assert!(!plain.bench_wrapped);

    let oracle = parse_args_from(oracle_cli_args(&[])).expect("default oracle args");
    assert!(!oracle.bench_wrapped);

    let wrapped = parse_args_from(cli_args(&[
        "--bench-wrapped",
        "--cases",
        "wrapped-cases.json",
    ]))
    .expect("--bench-wrapped with cases");
    assert!(wrapped.bench_wrapped);

    let defaults = parse_args_from(cli_args(&["--bench-wrapped"]))
        .expect("--bench-wrapped alone uses default cases");
    assert!(defaults.bench_wrapped);
    assert_eq!(wrapped.jit_threshold, None);
    assert_eq!(defaults.jit_threshold, None);
}

#[test]
fn cli_bench_wrapped_jit_threshold_parses_and_requires_wrapped_mode() {
    let with_jit = parse_args_from(cli_args(&["--bench-wrapped", "--jit-threshold", "0"]))
        .expect("--bench-wrapped --jit-threshold 0");
    assert!(with_jit.bench_wrapped);
    assert_eq!(with_jit.jit_threshold, Some(0));

    let with_value = parse_args_from(cli_args(&[
        "--bench-wrapped",
        "--cases",
        "cases.json",
        "--jit-threshold",
        "1000",
    ]))
    .expect("--bench-wrapped --jit-threshold 1000");
    assert_eq!(with_value.jit_threshold, Some(1000));

    let missing = parse_args_from(cli_args(&["--bench-wrapped", "--jit-threshold"]))
        .err()
        .expect("missing --jit-threshold value must fail");
    assert!(
        missing.contains("--jit-threshold needs a value"),
        "error: {missing}"
    );

    let invalid = parse_args_from(cli_args(&["--bench-wrapped", "--jit-threshold", "x"]))
        .err()
        .expect("non-numeric --jit-threshold must fail");
    assert!(
        invalid.contains("invalid --jit-threshold"),
        "error: {invalid}"
    );

    let negative = parse_args_from(cli_args(&["--bench-wrapped", "--jit-threshold", "-1"]))
        .err()
        .expect("negative --jit-threshold must fail");
    assert!(
        negative.contains("invalid --jit-threshold"),
        "error: {negative}"
    );

    let outside_wrapped = parse_args_from(cli_args(&["--jit-threshold", "0"]))
        .err()
        .expect("--jit-threshold requires --bench-wrapped");
    assert!(
        outside_wrapped.contains("require --bench-wrapped"),
        "error: {outside_wrapped}"
    );

    let with_bench = parse_args_from(cli_args(&["--bench", "--jit-threshold", "0"]))
        .err()
        .expect("--jit-threshold with --bench must fail");
    assert!(
        with_bench.contains("require --bench-wrapped"),
        "error: {with_bench}"
    );
}

#[test]
fn cli_bench_wrapped_is_mutually_exclusive_with_other_modes() {
    let conflicts: [&[&str]; 5] = [
        &["--bench-wrapped", "--bench"],
        &["--bench-wrapped", "--bench-phases"],
        &["--bench-wrapped", "--soak", "soak.js"],
        &["--bench-wrapped", "--test262-root", "/tmp/test262"],
        &[
            "--bench-wrapped",
            "--bench-oracle",
            "--baojs-bench",
            "bench.jsonl",
            "--boa",
            "boa-0.22.0",
        ],
    ];
    for args in conflicts {
        let error = parse_args_from(cli_args(args))
            .err()
            .unwrap_or_else(|| panic!("expected conflict for {args:?}"));
        assert!(
            error.contains("mutually exclusive"),
            "args {args:?} error: {error}"
        );
    }
}

#[test]
fn cli_bench_wrapped_accepts_startup_flags_and_rejects_oracle_only_flags() {
    let options = parse_args_from(cli_args(&[
        "--bench-wrapped",
        "--cases",
        "cases.json",
        "--oracle-startup-warmup",
        "1",
        "--oracle-startup-reps",
        "3",
        "--oracle-noise-floor-ms",
        "0.5",
    ]))
    .expect("wrapped startup flags");
    assert_eq!(options.oracle_startup_warmup, 1);
    assert_eq!(options.oracle_startup_reps, 3);
    assert_eq!(options.oracle_noise_floor_ms, 0.5);

    let error = parse_args_from(cli_args(&["--bench-wrapped", "--oracle-startup-reps", "0"]))
        .err()
        .expect("zero reps must be rejected in wrapped mode");
    assert!(
        error.contains("--oracle-startup-reps must be at least 1"),
        "error: {error}"
    );

    let error = parse_args_from(cli_args(&[
        "--bench-wrapped",
        "--oracle-noise-floor-ms",
        "-0.1",
    ]))
    .err()
    .expect("negative noise floor must be rejected in wrapped mode");
    assert!(
        error.contains("--oracle-noise-floor-ms must be a finite non-negative number"),
        "error: {error}"
    );

    let error = parse_args_from(cli_args(&["--bench-wrapped", "--boa", "boa-0.22.0"]))
        .err()
        .expect("--boa requires --bench-oracle even with --bench-wrapped");
    assert!(error.contains("require --bench-oracle"), "error: {error}");

    // Existing startup-flag rejection outside both modes is unchanged.
    let error = parse_args_from(cli_args(&["--bench", "--oracle-startup-warmup", "1"]))
        .err()
        .expect("startup flags still require an oracle/wrapped mode");
    assert!(error.contains("require --bench-oracle"), "error: {error}");
}

#[test]
fn wrapped_ns_per_op_covers_dominated_noise_and_ok_boundaries() {
    // measured < startup: startup-dominated with no delta and no ns_per_op.
    assert_eq!(
        wrapped_ns_per_op(100, 101, 10, 0.2),
        ("startup-dominated", None::<u64>, None::<f64>)
    );
    // Delta strictly below the floor: startup-noise, delta echoed, no ns/op.
    let noise = wrapped_ns_per_op(1_199_999, 1_000_000, 10, 0.2);
    assert_eq!(noise, ("startup-noise", Some(199_999u64), None::<f64>));
    // Exact floor value is a real measurement (not noise).
    let exact_floor = wrapped_ns_per_op(1_200_000, 1_000_000, 10, 0.2);
    assert_eq!(exact_floor, ("ok", Some(200_000u64), Some(20_000.0f64)));
    // Normal value: ns_per_op = (measured - startup) / iterations.
    let ok = wrapped_ns_per_op(1_000_000, 200_000, 100, 0.2);
    assert_eq!(ok, ("ok", Some(800_000u64), Some(8_000.0f64)));
    // Zero floor disables the noise guard; negative/NaN floors fail closed.
    assert_eq!(
        wrapped_ns_per_op(1_000_000, 200_000, 100, 0.0),
        ("ok", Some(800_000u64), Some(8_000.0f64))
    );
    assert_eq!(wrapped_ns_per_op(10_000, 0, 10, -0.1).0, "startup-noise");
    assert_eq!(
        wrapped_ns_per_op(10_000, 0, 10, f64::NAN).0,
        "startup-noise"
    );
    // Zero iterations never yields ok (callers reject iterations=0 first).
    assert_eq!(
        wrapped_ns_per_op(1_000_000, 0, 0, 0.0),
        ("error", None, None)
    );
}

#[test]
fn parse_baojs_bench_consumes_bench_wrapped_schema_lines() {
    let input = concat!(
        "{\"schema\":\"baojs-bench-wrapped-v1\",\"case\":\"ok-case\",\"iterations\":200,\"warmup\":20,\"startup_reps\":5,\"measured_ns\":1000,\"startup_ns\":200,\"delta_ns\":800,\"ns_per_op\":4.0,\"metric\":\"wrapped\",\"status\":\"ok\"}\n",
        "{\"schema\":\"baojs-bench-wrapped-v1\",\"case\":\"noise-case\",\"iterations\":200,\"warmup\":20,\"startup_reps\":5,\"measured_ns\":1000,\"startup_ns\":900,\"delta_ns\":100,\"ns_per_op\":null,\"metric\":\"wrapped\",\"status\":\"startup-noise\"}\n",
        "{\"schema\":\"baojs-bench-wrapped-v1\",\"case\":\"dominated-case\",\"iterations\":200,\"warmup\":20,\"startup_reps\":5,\"measured_ns\":100,\"startup_ns\":200,\"ns_per_op\":null,\"metric\":\"wrapped\",\"status\":\"startup-dominated\"}\n"
    );
    let parsed = parse_baojs_bench(input).expect("wrapped lines must parse");
    assert_eq!(parsed.get("ok-case"), Some(&Some(4.0)));
    assert_eq!(parsed.get("noise-case"), Some(&None));
    assert_eq!(parsed.get("dominated-case"), Some(&None));
}

#[test]
fn cli_startup_options_default_to_two_warmups_and_five_reps() {
    let options = parse_args_from(oracle_cli_args(&[])).expect("default oracle args");
    assert_eq!(options.oracle_startup_warmup, 2);
    assert_eq!(options.oracle_startup_reps, 5);
}

#[test]
fn cli_startup_options_override_and_reject_zero_reps() {
    let options = parse_args_from(oracle_cli_args(&[
        "--oracle-startup-warmup",
        "0",
        "--oracle-startup-reps",
        "3",
    ]))
    .expect("override oracle args");
    assert_eq!(options.oracle_startup_warmup, 0);
    assert_eq!(options.oracle_startup_reps, 3);

    let error = parse_args_from(oracle_cli_args(&["--oracle-startup-reps", "0"]))
        .err()
        .expect("zero reps must be rejected");
    assert!(
        error.contains("--oracle-startup-reps must be at least 1"),
        "error: {error}"
    );

    let error = parse_args_from(
        ["--bench", "--oracle-startup-warmup", "1"]
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect::<Vec<String>>(),
    )
    .err()
    .expect("startup flags require --bench-oracle");
    assert!(error.contains("require --bench-oracle"), "error: {error}");
}

#[test]
fn cli_noise_floor_default_override_rejections_and_oracle_mode_requirement() {
    let options = parse_args_from(oracle_cli_args(&[])).expect("default oracle args");
    assert_eq!(options.oracle_noise_floor_ms, 0.2);

    let options = parse_args_from(oracle_cli_args(&["--oracle-noise-floor-ms", "0"]))
        .expect("zero noise floor disables the guard");
    assert_eq!(options.oracle_noise_floor_ms, 0.0);

    let options = parse_args_from(oracle_cli_args(&["--oracle-noise-floor-ms", "1.5"]))
        .expect("override noise floor");
    assert_eq!(options.oracle_noise_floor_ms, 1.5);

    let error = parse_args_from(oracle_cli_args(&["--oracle-noise-floor-ms", "-0.1"]))
        .err()
        .expect("negative noise floor must be rejected");
    assert!(
        error.contains("--oracle-noise-floor-ms must be a finite non-negative number"),
        "error: {error}"
    );

    let error = parse_args_from(oracle_cli_args(&["--oracle-noise-floor-ms", "NaN"]))
        .err()
        .expect("NaN noise floor must be rejected");
    assert!(error.contains("--oracle-noise-floor-ms"), "error: {error}");

    let error = parse_args_from(
        ["--bench", "--oracle-noise-floor-ms", "0.2"]
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect::<Vec<String>>(),
    )
    .err()
    .expect("noise floor requires --bench-oracle");
    assert!(error.contains("require --bench-oracle"), "error: {error}");
}

#[test]
fn oracle_id_uses_binary_file_name_and_unknown_id_fails_closed() {
    assert_eq!(
        oracle_id(Path::new("/outbox/oracle/boa-0.22.0")).expect("oracle id"),
        "boa-0.22.0"
    );
    assert_eq!(
        oracle_id(Path::new("/outbox/oracle/sm153-baseline-153.3.0")).expect("oracle id"),
        "sm153-baseline-153.3.0"
    );
    assert!(oracle_id(Path::new("/")).is_err());

    assert_eq!(
        oracle_gate("boa-0.22.0").expect("boa gate"),
        ("baojs>=10x", 10.0)
    );
    assert_eq!(
        oracle_gate("sm153-baseline-153.3.0").expect("sm153 gate"),
        ("baojs>=0.5x", 0.5)
    );
    assert!(oracle_gate("unknown-oracle").is_err());
}

#[test]
fn ratio_aggregation_is_fail_closed_when_either_side_is_not_ok() {
    let oracle_not_ok =
        build_oracle_ratio_line("arith-loop", "boa-0.22.0", None, Some(100.0)).expect("ratio line");
    assert_eq!(oracle_not_ok.status, Some("not-computed"));
    assert!(!oracle_not_ok.gate_pass);
    assert_eq!(oracle_not_ok.ratio, None);
    assert_eq!(oracle_not_ok.baojs_ns_per_op, Some(100.0));
    assert_eq!(oracle_not_ok.oracle_ns_per_op, None);
    assert_eq!(oracle_not_ok.gate, "baojs>=10x");

    let baojs_missing =
        build_oracle_ratio_line("arith-loop", "boa-0.22.0", Some(500.0), None).expect("ratio line");
    assert_eq!(baojs_missing.status, Some("not-computed"));
    assert!(!baojs_missing.gate_pass);
    assert_eq!(baojs_missing.ratio, None);

    let both_missing = build_oracle_ratio_line("arith-loop", "sm153-baseline-153.3.0", None, None)
        .expect("ratio line");
    assert_eq!(both_missing.status, Some("not-computed"));
    assert!(!both_missing.gate_pass);
    assert_eq!(both_missing.gate, "baojs>=0.5x");

    // A non-positive baojs denominator is refused rather than producing
    // infinity/NaN.
    let zero_baojs = build_oracle_ratio_line("arith-loop", "boa-0.22.0", Some(10.0), Some(0.0))
        .expect("ratio line");
    assert_eq!(zero_baojs.status, Some("not-computed"));
    assert!(!zero_baojs.gate_pass);
    assert_eq!(zero_baojs.ratio, None);
}

#[test]
fn ratio_direction_gate_literals_and_exact_boundaries() {
    // boa gate: ratio = oracle / baojs; exact 10.0 passes.
    let exact_boa = build_oracle_ratio_line("case-a", "boa-0.22.0", Some(1000.0), Some(100.0))
        .expect("ratio line");
    assert_eq!(exact_boa.ratio, Some(10.0));
    assert_eq!(exact_boa.gate, "baojs>=10x");
    assert_eq!(exact_boa.status, None);
    assert_eq!(exact_boa.oracle_ns_per_op, Some(1000.0));
    assert_eq!(exact_boa.baojs_ns_per_op, Some(100.0));
    assert!(exact_boa.gate_pass);

    let below_boa = build_oracle_ratio_line("case-a", "boa-0.22.0", Some(999.0), Some(100.0))
        .expect("ratio line");
    assert!(below_boa.ratio.is_some_and(|ratio| ratio < 10.0));
    assert_eq!(below_boa.status, None);
    assert!(!below_boa.gate_pass);

    // sm153 gate: exact 0.5 passes.
    let exact_sm153 = build_oracle_ratio_line(
        "case-a",
        "sm153-baseline-153.3.0",
        Some(500.0),
        Some(1000.0),
    )
    .expect("ratio line");
    assert_eq!(exact_sm153.ratio, Some(0.5));
    assert_eq!(exact_sm153.gate, "baojs>=0.5x");
    assert_eq!(exact_sm153.status, None);
    assert!(exact_sm153.gate_pass);

    let below_sm153 = build_oracle_ratio_line(
        "case-a",
        "sm153-baseline-153.3.0",
        Some(499.0),
        Some(1000.0),
    )
    .expect("ratio line");
    assert!(below_sm153.ratio.is_some_and(|ratio| ratio < 0.5));
    assert_eq!(below_sm153.status, None);
    assert!(!below_sm153.gate_pass);
}

#[test]
fn parse_baojs_bench_keeps_only_ok_lines_eligible() {
    let input = concat!(
        "{\"case\":\"ok-case\",\"iterations\":1,\"ns_per_op\":123.5,\"status\":\"ok\"}\n",
        "\n",
        "{\"case\":\"error-case\",\"ns_per_op\":10.0,\"status\":\"error\"}\n",
        "{\"case\":\"zero-case\",\"ns_per_op\":0.0,\"status\":\"ok\"}\n",
        "{\"case\":\"no-status\",\"ns_per_op\":5.0}\n"
    );
    let parsed = parse_baojs_bench(input).expect("parse baojs bench");
    assert_eq!(parsed.get("ok-case"), Some(&Some(123.5)));
    assert_eq!(parsed.get("error-case"), Some(&None));
    assert_eq!(parsed.get("zero-case"), Some(&None));
    assert_eq!(parsed.get("no-status"), Some(&None));
    assert_eq!(parsed.get("missing-case"), None);

    assert!(parse_baojs_bench("not json\n").is_err());
    let duplicate = concat!(
        "{\"case\":\"dup\",\"ns_per_op\":1.0,\"status\":\"ok\"}\n",
        "{\"case\":\"dup\",\"ns_per_op\":2.0,\"status\":\"ok\"}\n"
    );
    assert!(parse_baojs_bench(duplicate).is_err());
}

#[test]
fn stderr_tail_is_bounded_to_last_chars() {
    assert_eq!(oracle_stderr_tail(b"  \n"), None);
    assert_eq!(
        oracle_stderr_tail(b"dummy oracle exploded\n"),
        Some("dummy oracle exploded".to_owned())
    );
    let long = "a".repeat(600);
    let tail = oracle_stderr_tail(long.as_bytes()).expect("non-empty tail");
    assert_eq!(tail.chars().count(), 512);
    assert_eq!(tail, "a".repeat(512));
}

#[cfg(unix)]
mod process {
    use std::env;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQUENCE: AtomicU64 = AtomicU64::new(0);
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = env::temp_dir().join(format!(
                "baojs-harness-oracle-test-{}-{timestamp}-{sequence}-{label}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create oracle test temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn shell_quote(text: &str) -> String {
        format!("'{}'", text.replace('\'', "'\\''"))
    }

    fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write dummy oracle");
        let mut permissions = fs::metadata(&path)
            .expect("dummy oracle metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod dummy oracle");
        path
    }

    fn write_file(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, content).expect("write test file");
        path
    }

    fn path_str(path: &Path) -> &str {
        path.to_str().expect("test path must be UTF-8")
    }

    fn run_harness(args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_baojs-harness"))
            .args(args)
            .output()
            .expect("run baojs-harness binary")
    }

    fn parse_jsonl(bytes: &[u8]) -> Vec<serde_json::Value> {
        let text = String::from_utf8_lossy(bytes);
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("output line must be JSON"))
            .collect()
    }

    fn lines_of_schema(lines: &[serde_json::Value], schema: &str) -> Vec<serde_json::Value> {
        lines
            .iter()
            .filter(|line| line.get("schema").and_then(|value| value.as_str()) == Some(schema))
            .cloned()
            .collect()
    }

    fn cases_json(cases: &[(&str, usize, usize, &str)]) -> String {
        let entries: Vec<serde_json::Value> = cases
            .iter()
            .map(|(name, warmup, iterations, source)| {
                serde_json::json!({
                    "name": name,
                    "warmup": warmup,
                    "iterations": iterations,
                    "source": source,
                })
            })
            .collect();
        serde_json::json!({
            "schema": "baojs-bench-v1",
            "measured": false,
            "cases": entries,
        })
        .to_string()
    }

    /// Dummy oracle that exits immediately on the N=0 startup probe and
    /// sleeps only on the measured wrapper, so `measured_ns > startup_ns`
    /// deterministically without timing anything itself.
    fn ok_oracle_body() -> String {
        "if grep -q '__i < 0;' \"$1\"; then\n  exit 0\nfi\nsleep 0.3\nexit 0".to_owned()
    }

    fn assert_success(output: &Output) {
        assert!(
            output.status.success(),
            "harness failed: status={:?} stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn wrapper_script_end_to_end_captures_startup_and_measured_runs() {
        let dir = TestDir::new("wrapper");
        let capture = dir.path().join("capture.txt");
        let oracle = write_executable(
            dir.path(),
            "boa-0.22.0",
            &format!(
                "{{\n  printf '%s\\n' '===WRAPPER==='\n  cat \"$1\"\n}} >> {}\nif grep -q '__i < 0;' \"$1\"; then\n  exit 0\nfi\nsleep 0.2\nexit 0",
                shell_quote(path_str(&capture))
            ),
        );
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("wrapper-case", 3, 7, "var result = 1 + 2;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"wrapper-case\",\"iterations\":7,\"warmup\":3,\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&oracle),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);

        let captured = fs::read_to_string(&capture).expect("capture file");
        let blocks: Vec<&str> = captured
            .split("===WRAPPER===\n")
            .filter(|block| !block.trim().is_empty())
            .collect();
        // Contract sequence: 2 startup warmups + 5 startup reps (N=0),
        // 2 measured warmups + 1 measured run (N=warmup+iterations).
        assert_eq!(
            blocks.len(),
            10,
            "expected startup x7 + measured x3 wrapper captures: {captured}"
        );
        for block in &blocks {
            assert!(block.contains("(function () {"));
            assert!(block.contains("for (var __i = 0; __i <"));
            assert!(block.contains(
                "console.log(JSON.stringify(typeof result !== \"undefined\" ? result : null));"
            ));
            assert!(block.contains("var result = 1 + 2;"));
        }
        for block in &blocks[..7] {
            assert!(
                block.contains("__i < 0;"),
                "startup probes must use N=0: {block}"
            );
        }
        for block in &blocks[7..] {
            assert!(
                block.contains("__i < 10;"),
                "measured runs must use warmup + iterations = 10: {block}"
            );
        }

        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 2, "one oracle line + one ratio line");
        assert_eq!(lines[0]["schema"], "baojs-bench-oracle-v1");
        assert_eq!(lines[0]["case"], "wrapper-case");
        assert_eq!(lines[0]["oracle"], "boa-0.22.0");
        assert_eq!(lines[0]["iterations"], 7);
        assert_eq!(lines[0]["warmup"], 3);
        assert_eq!(lines[0]["startup_reps"], 5);
        assert_eq!(lines[0]["status"], "ok");
        assert_eq!(lines[1]["schema"], "baojs-bench-ratio-v1");
    }

    #[test]
    fn startup_warmups_and_reps_can_be_overridden() {
        let dir = TestDir::new("startup-override");
        let capture = dir.path().join("capture.txt");
        let oracle = write_executable(
            dir.path(),
            "boa-0.22.0",
            &format!(
                "{{\n  printf '%s\\n' '===WRAPPER==='\n  cat \"$1\"\n}} >> {}\nif grep -q '__i < 0;' \"$1\"; then\n  exit 0\nfi\nsleep 0.2\nexit 0",
                shell_quote(path_str(&capture))
            ),
        );
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("override-case", 1, 2, "var result = 3;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"override-case\",\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&oracle),
            "--oracle-startup-warmup",
            "0",
            "--oracle-startup-reps",
            "3",
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);
        let captured = fs::read_to_string(&capture).expect("capture file");
        let blocks: Vec<&str> = captured
            .split("===WRAPPER===\n")
            .filter(|block| !block.trim().is_empty())
            .collect();
        // 0 startup warmups + 3 startup reps, 0 measured warmups + 1 measured.
        assert_eq!(blocks.len(), 4, "captured blocks: {captured}");
        for block in &blocks[..3] {
            assert!(block.contains("__i < 0;"), "startup rep: {block}");
        }
        assert!(
            blocks[3].contains("__i < 3;"),
            "measured run: {}",
            blocks[3]
        );
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines[0]["startup_reps"], 3);
        assert_eq!(lines[0]["status"], "ok");
    }

    #[test]
    fn missing_oracle_emits_oracle_missing_and_not_computed() {
        let dir = TestDir::new("missing");
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("arith-loop", 1, 2, "var result = 1;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"arith-loop\",\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );
        let missing_oracle = dir.path().join("boa-0.22.0");
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&missing_oracle),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["schema"], "baojs-bench-oracle-v1");
        assert_eq!(lines[0]["status"], "oracle-missing");
        assert!(lines[0]["ns_per_op"].is_null());
        assert!(lines[0].get("startup_reps").is_none());
        assert_eq!(lines[1]["schema"], "baojs-bench-ratio-v1");
        assert_eq!(lines[1]["status"], "not-computed");
        assert_eq!(lines[1]["gate"], "baojs>=10x");
        assert_eq!(lines[1]["gate_pass"], false);
    }

    #[test]
    fn timed_out_oracle_is_killed_and_fail_closed() {
        let dir = TestDir::new("timeout");
        let oracle = write_executable(dir.path(), "boa-0.22.0", "exec sleep 30");
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("arith-loop", 1, 2, "var result = 1;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"arith-loop\",\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );
        let started = Instant::now();
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&oracle),
            "--oracle-timeout",
            "1",
            "--baojs-bench",
            path_str(&bench),
        ]);
        let elapsed = started.elapsed();
        assert!(
            elapsed.as_secs() < 15,
            "hard timeout must bound the spawn, took {elapsed:?}"
        );
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["status"], "timeout");
        assert!(lines[0]["ns_per_op"].is_null());
        assert_eq!(lines[1]["status"], "not-computed");
        assert_eq!(lines[1]["gate_pass"], false);
    }

    #[test]
    fn non_zero_oracle_exit_is_error_with_stderr_tail() {
        let dir = TestDir::new("error");
        let oracle = write_executable(
            dir.path(),
            "boa-0.22.0",
            "echo 'dummy oracle exploded' >&2\nexit 3",
        );
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("arith-loop", 1, 2, "var result = 1;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"arith-loop\",\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&oracle),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["status"], "error");
        let tail = lines[0]["stderr_tail"]
            .as_str()
            .expect("error line must carry stderr_tail");
        assert!(
            tail.contains("dummy oracle exploded"),
            "stderr_tail: {tail}"
        );
        assert!(lines[0]["ns_per_op"].is_null());
        assert_eq!(lines[1]["status"], "not-computed");
        assert_eq!(lines[1]["gate_pass"], false);
    }

    #[test]
    fn ok_oracle_and_ok_baojs_line_compute_ratio_and_write_output() {
        let dir = TestDir::new("ratio-ok");
        let boa = write_executable(dir.path(), "boa-0.22.0", &ok_oracle_body());
        let sm153 = write_executable(dir.path(), "sm153-baseline-153.3.0", &ok_oracle_body());
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("ok-case", 50, 50, "var result = 2;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"ok-case\",\"iterations\":50,\"warmup\":50,\"ns_per_op\":1000.0,\"metric\":\"dummy\",\"status\":\"ok\"}\n",
        );
        let output_path = dir.path().join("out.jsonl");
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&boa),
            "--sm153",
            path_str(&sm153),
            "--oracle-warmup",
            "2",
            "--oracle-iterations",
            "3",
            "--baojs-bench",
            path_str(&bench),
            "--output",
            path_str(&output_path),
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 4, "2 oracle lines + 2 ratio lines");
        let oracle_lines = lines_of_schema(&lines, "baojs-bench-oracle-v1");
        let ratio_lines = lines_of_schema(&lines, "baojs-bench-ratio-v1");
        assert_eq!(oracle_lines.len(), 2);
        assert_eq!(ratio_lines.len(), 2);

        for oracle_line in &oracle_lines {
            assert_eq!(oracle_line["status"], "ok", "oracle line: {oracle_line}");
            assert_eq!(oracle_line["case"], "ok-case");
            assert_eq!(oracle_line["iterations"], 3);
            assert_eq!(oracle_line["warmup"], 2);
            assert_eq!(oracle_line["startup_reps"], 5);
            let measured = oracle_line["measured_ns"].as_u64().expect("measured_ns");
            let startup = oracle_line["startup_ns"].as_u64().expect("startup_ns");
            let ns_per_op = oracle_line["ns_per_op"].as_f64().expect("ns_per_op");
            assert!(measured >= startup);
            assert_eq!(oracle_line["delta_ns"].as_u64(), Some(measured - startup));
            let expected = (measured - startup) as f64 / 3.0;
            assert!(
                (ns_per_op - expected).abs() <= expected.abs() * 1e-9 + 1e-9,
                "{ns_per_op} vs {expected}"
            );
        }

        for oracle_line in &oracle_lines {
            let name = oracle_line["oracle"].as_str().expect("oracle id");
            let ratio_line = ratio_lines
                .iter()
                .find(|line| line.get("oracle").and_then(|value| value.as_str()) == Some(name))
                .expect("ratio line per oracle");
            let expected_gate = if name == "boa-0.22.0" {
                "baojs>=10x"
            } else {
                "baojs>=0.5x"
            };
            assert_eq!(ratio_line["gate"], expected_gate);
            assert_eq!(ratio_line["case"], "ok-case");
            assert_eq!(ratio_line["baojs_ns_per_op"], 1000.0);
            let oracle_ns = ratio_line["oracle_ns_per_op"]
                .as_f64()
                .expect("oracle_ns_per_op");
            assert_eq!(
                oracle_ns,
                oracle_line["ns_per_op"].as_f64().expect("ns_per_op")
            );
            let ratio = ratio_line["ratio"].as_f64().expect("ratio");
            assert!(
                (ratio - oracle_ns / 1000.0).abs() <= ratio * 1e-12 + 1e-12,
                "ratio {ratio} vs {}",
                oracle_ns / 1000.0
            );
            assert_eq!(ratio_line["gate_pass"], true);
            assert!(
                ratio_line.get("status").is_none(),
                "computed ratio line omits status: {ratio_line}"
            );
        }

        let file_text = fs::read_to_string(&output_path).expect("output file");
        assert!(file_text.ends_with('\n'));
        let file_lines: Vec<&str> = file_text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let stdout_text = String::from_utf8_lossy(&output.stdout).into_owned();
        let stdout_lines: Vec<&str> = stdout_text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert_eq!(
            file_lines, stdout_lines,
            "--output must mirror stdout JSONL"
        );
    }

    #[test]
    fn startup_dominated_oracle_emits_no_ratio() {
        let dir = TestDir::new("startup-dominated");
        // Slow startup probe, instant measured run: measured_ns < startup_ns.
        let oracle = write_executable(
            dir.path(),
            "boa-0.22.0",
            "if grep -q '__i < 0;' \"$1\"; then\n  sleep 0.3\nfi\nexit 0",
        );
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("dominated-case", 1, 2, "var x = 1;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"dominated-case\",\"ns_per_op\":1000.0,\"status\":\"ok\"}\n",
        );
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&oracle),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["status"], "startup-dominated");
        assert!(lines[0]["ns_per_op"].is_null());
        assert_eq!(lines[0]["startup_reps"], 5);
        assert!(lines[0].get("delta_ns").is_none());
        let measured = lines[0]["measured_ns"].as_u64().expect("measured_ns");
        let startup = lines[0]["startup_ns"].as_u64().expect("startup_ns");
        assert!(
            measured < startup,
            "startup-dominated requires measured_ns < startup_ns: {measured} vs {startup}"
        );
        assert_eq!(lines[1]["status"], "not-computed");
        assert_eq!(lines[1]["gate_pass"], false);
    }

    #[test]
    fn delta_inside_noise_floor_emits_startup_noise_and_no_ratio() {
        let dir = TestDir::new("startup-noise");
        // The measured delta is real but tiny (~50 ms), below an explicit
        // 1000 ms noise floor: it must be flagged startup-noise and never
        // divided into a pseudo ns_per_op / ratio.
        let oracle = write_executable(
            dir.path(),
            "sm153-baseline-153.3.0",
            "if grep -q '__i < 0;' \"$1\"; then\n  exit 0\nfi\nsleep 0.05\nexit 0",
        );
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("noise-case", 1, 2, "var x = 1;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"noise-case\",\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--sm153",
            path_str(&oracle),
            "--oracle-noise-floor-ms",
            "1000",
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["schema"], "baojs-bench-oracle-v1");
        assert_eq!(
            lines[0]["status"], "startup-noise",
            "oracle line: {}",
            lines[0]
        );
        assert!(lines[0]["ns_per_op"].is_null());
        assert_eq!(lines[0]["startup_reps"], 5);
        let measured = lines[0]["measured_ns"].as_u64().expect("measured_ns");
        let startup = lines[0]["startup_ns"].as_u64().expect("startup_ns");
        assert!(
            measured >= startup,
            "noise case requires measured >= startup"
        );
        assert_eq!(lines[0]["delta_ns"].as_u64(), Some(measured - startup));
        assert!(
            (measured - startup) < 1_000_000_000,
            "delta must sit below the 1000 ms floor: {}",
            measured - startup
        );
        assert_eq!(lines[1]["schema"], "baojs-bench-ratio-v1");
        assert_eq!(lines[1]["gate"], "baojs>=0.5x");
        assert_eq!(lines[1]["status"], "not-computed");
        assert_eq!(lines[1]["gate_pass"], false);
        assert!(lines[1].get("ratio").is_none());
        assert!(lines[1].get("oracle_ns_per_op").is_none());
    }

    #[test]
    fn ratio_is_not_computed_when_baojs_line_is_missing_or_not_ok() {
        let dir = TestDir::new("ratio-not-computed");
        let oracle = write_executable(dir.path(), "boa-0.22.0", &ok_oracle_body());
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[
                ("missing-case", 1, 2, "var x = 1;"),
                ("error-case", 1, 2, "var x = 2;"),
            ]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"error-case\",\"ns_per_op\":500.0,\"status\":\"error\"}\n",
        );
        let output = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&oracle),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        let oracle_lines = lines_of_schema(&lines, "baojs-bench-oracle-v1");
        let ratio_lines = lines_of_schema(&lines, "baojs-bench-ratio-v1");
        assert_eq!(oracle_lines.len(), 2);
        assert_eq!(ratio_lines.len(), 2);
        for oracle_line in &oracle_lines {
            assert_eq!(oracle_line["status"], "ok", "oracle line: {oracle_line}");
        }
        for ratio_line in &ratio_lines {
            assert_eq!(ratio_line["status"], "not-computed");
            assert_eq!(ratio_line["gate_pass"], false);
            assert!(ratio_line.get("ratio").is_none());
            assert!(ratio_line.get("baojs_ns_per_op").is_none());
        }
    }

    #[test]
    fn bench_wrapped_emits_consumable_wrapped_schema_line() {
        let dir = TestDir::new("wrapped");
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("wrapped-case", 1, 5, "var result = 1 + 2;")]),
        );
        let output = run_harness(&[
            "--bench-wrapped",
            "--cases",
            path_str(&cases),
            "--oracle-startup-warmup",
            "1",
            "--oracle-startup-reps",
            "2",
            "--oracle-noise-floor-ms",
            "0",
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 1, "one wrapped line per case");
        let line = &lines[0];
        assert_eq!(line["schema"], "baojs-bench-wrapped-v1");
        assert_eq!(line["case"], "wrapped-case");
        assert_eq!(line["iterations"], 5);
        assert_eq!(line["warmup"], 1);
        assert_eq!(line["startup_reps"], 2);
        assert!(
            line.get("jit_threshold").is_none(),
            "jit_threshold must be omitted when --jit-threshold is not passed: {line}"
        );
        assert_eq!(
            line["metric"],
            "wrapped oracle_wrapper_script(warmup+iterations) wall-clock minus wrapper(0) startup, compile excluded, in-process"
        );
        let status = line["status"].as_str().expect("status string");
        assert!(
            matches!(status, "ok" | "startup-noise" | "startup-dominated"),
            "unexpected status {status}: {line}"
        );
        let measured = line["measured_ns"].as_u64().expect("measured_ns");
        let startup = line["startup_ns"].as_u64().expect("startup_ns");
        match status {
            "ok" => {
                assert!(measured >= startup);
                assert_eq!(line["delta_ns"].as_u64(), Some(measured - startup));
                let expected = (measured - startup) as f64 / 5.0;
                let actual = line["ns_per_op"].as_f64().expect("ok ns_per_op");
                assert!(
                    (actual - expected).abs() <= expected.abs() * 1e-9 + 1e-9,
                    "{actual} vs {expected}"
                );
            }
            "startup-noise" => {
                assert!(measured >= startup);
                assert!(line["ns_per_op"].is_null());
                assert_eq!(line["delta_ns"].as_u64(), Some(measured - startup));
            }
            "startup-dominated" => {
                assert!(measured < startup);
                assert!(line["ns_per_op"].is_null());
                assert!(line.get("delta_ns").is_none());
            }
            other => panic!("unexpected status {other}"),
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let parsed = super::parse_baojs_bench(&text).expect("wrapped output must parse");
        let expected = if status == "ok" {
            let value = line["ns_per_op"].as_f64().expect("ok ns_per_op");
            if value.is_finite() && value > 0.0 {
                Some(value)
            } else {
                None
            }
        } else {
            None
        };
        assert_eq!(parsed.get("wrapped-case"), Some(&expected));
    }

    #[test]
    fn bench_wrapped_with_jit_threshold_records_config_and_is_consumable() {
        let dir = TestDir::new("wrapped-jit");
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[(
                "jit-loop",
                1,
                50,
                "var i = 0; var s = 0; while (i < 50) { s = s + i; i = i + 1; }",
            )]),
        );
        let output = run_harness(&[
            "--bench-wrapped",
            "--cases",
            path_str(&cases),
            "--jit-threshold",
            "0",
            "--oracle-startup-warmup",
            "1",
            "--oracle-startup-reps",
            "2",
            "--oracle-noise-floor-ms",
            "0",
        ]);
        assert_success(&output);
        let lines = parse_jsonl(&output.stdout);
        assert_eq!(lines.len(), 1, "one wrapped line per case");
        let line = &lines[0];
        assert_eq!(line["schema"], "baojs-bench-wrapped-v1");
        assert_eq!(line["case"], "jit-loop");
        assert_eq!(line["iterations"], 50);
        assert_eq!(line["warmup"], 1);
        assert_eq!(line["jit_threshold"], 0);
        let status = line["status"].as_str().expect("status string");
        assert!(
            matches!(status, "ok" | "startup-noise" | "startup-dominated"),
            "unexpected status {status}: {line}"
        );
        let text = String::from_utf8_lossy(&output.stdout);
        let parsed = super::parse_baojs_bench(&text).expect("wrapped jit output must parse");
        let expected = if status == "ok" {
            let value = line["ns_per_op"].as_f64().expect("ok ns_per_op");
            if value.is_finite() && value > 0.0 {
                Some(value)
            } else {
                None
            }
        } else {
            None
        };
        assert_eq!(parsed.get("jit-loop"), Some(&expected));
    }

    #[test]
    fn cli_validation_rejects_missing_oracle_bench_and_conflicts() {
        let dir = TestDir::new("cli");
        let cases = write_file(
            dir.path(),
            "cases.json",
            &cases_json(&[("case-a", 0, 1, "var result = 1;")]),
        );
        let bench = write_file(
            dir.path(),
            "bench.jsonl",
            "{\"case\":\"case-a\",\"ns_per_op\":100.0,\"status\":\"ok\"}\n",
        );

        let no_oracle = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_eq!(no_oracle.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&no_oracle.stderr);
        assert!(stderr.contains("--boa or --sm153"), "stderr: {stderr}");

        let missing_bench = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&cases),
        ]);
        assert_eq!(missing_bench.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&missing_bench.stderr);
        assert!(stderr.contains("--baojs-bench"), "stderr: {stderr}");

        let conflict_bench = run_harness(&["--bench-oracle", "--bench"]);
        assert_eq!(conflict_bench.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&conflict_bench.stderr);
        assert!(stderr.contains("mutually exclusive"), "stderr: {stderr}");

        let conflict_test262 =
            run_harness(&["--bench-oracle", "--test262-root", path_str(dir.path())]);
        assert_eq!(conflict_test262.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&conflict_test262.stderr);
        assert!(stderr.contains("mutually exclusive"), "stderr: {stderr}");

        let zero_iterations = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&cases),
            "--baojs-bench",
            path_str(&bench),
            "--oracle-iterations",
            "0",
        ]);
        assert_eq!(zero_iterations.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&zero_iterations.stderr);
        assert!(stderr.contains("at least 1"), "stderr: {stderr}");

        let zero_reps = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&cases),
            "--baojs-bench",
            path_str(&bench),
            "--oracle-startup-reps",
            "0",
        ]);
        assert_eq!(zero_reps.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&zero_reps.stderr);
        assert!(
            stderr.contains("--oracle-startup-reps must be at least 1"),
            "stderr: {stderr}"
        );

        let negative_noise_floor = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&cases),
            "--baojs-bench",
            path_str(&bench),
            "--oracle-noise-floor-ms",
            "-0.1",
        ]);
        assert_eq!(negative_noise_floor.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&negative_noise_floor.stderr);
        assert!(
            stderr.contains("--oracle-noise-floor-ms"),
            "stderr: {stderr}"
        );

        let mystery = write_executable(dir.path(), "mystery-oracle", "exit 0");
        let unknown_oracle = run_harness(&[
            "--bench-oracle",
            "--cases",
            path_str(&cases),
            "--boa",
            path_str(&mystery),
            "--baojs-bench",
            path_str(&bench),
        ]);
        assert_eq!(unknown_oracle.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&unknown_oracle.stderr);
        assert!(stderr.contains("unknown oracle id"), "stderr: {stderr}");
    }
}
