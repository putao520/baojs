//! Differential test harness for the Tier-1 Cranelift JIT (REQ-BAOJS-011).
//!
//! Every case builds a `Chunk` and runs it twice — on a pure interpreter VM and
//! on a JIT-enabled VM with the promotion threshold 0 (promote on first
//! entry) — then asserts the completion `Value` is bit-identical and that the
//! native tier really ran. A second family of cases checks the shape gate on
//! source-compiled chunks (a chunk with unsupported structure — generators,
//! async, handlers, `arguments` — must never compile; it stays interpreted
//! and still produces the same result as the interpreter-only run).
//!
//! # Stage B
//!
//! Stage B widens the native instruction set beyond numeric control flow:
//! strings (`Const` String and rope concatenation through `Add`), globals
//! (`GetGlobal`/`GetGlobalOrUndefined`/`TypeOfGlobal`), `MakeFunction`,
//! `NewObject`/`NewArray`, property and element access (`GetProp`/`SetProp`/
//! `DefineProp`/`GetElem`/`SetElem`/`ToPropertyKey`), upvalues
//! (`GetUpvalue`/`SetUpvalue`), and `Call`/`CallMethod` with a fast native
//! call path for eligible user functions (all params `Number`, no cell
//! locals, no `InitReg`/`ResetLexical`/`LoadThis`, no handlers or
//! generators). Heap values stay slot-resident in the frame register array.
//! A chunk that contains deopt points still compiles: an unsupported
//! instruction resumes in the interpreter at that `pc` for the rest of the
//! frame, and a helper failure (`-1`) deopts before any side effect. Native
//! coverage is observed only through `Vm::jit_native_executions() > 0`, which
//! counts native entries including fast calls.
//!
//! # Frozen differential subset
//!
//! * numeric arithmetic chains (`Mul`, `Div`, `Sub`, `Add`),
//! * nullish placeholders (`null` is `ToNumber` 0, `undefined` is NaN),
//! * negative zero (`Unary Minus` lowers to `fneg`, preserving the sign),
//! * overflow to `Infinity` and `0/0` → NaN,
//! * moves/register copies, `Pop`, `void`,
//! * strings and `Add` on heap operands (rope concatenation),
//! * globals (`GetGlobal`/`GetGlobalOrUndefined`/`TypeOfGlobal`) and
//!   `MakeFunction`,
//! * property and element access (`GetProp`/`SetProp`/`DefineProp`/`GetElem`/
//!   `SetElem`/`ToPropertyKey`), object/array construction (`NewObject`/
//!   `NewArray`), upvalues (`GetUpvalue`/`SetUpvalue`),
//! * calls (`Call`/`CallMethod`, including fast calls of eligible user
//!   functions),
//! * out-of-subset shapes that must stay interpreted (generators, async,
//!   try/catch handlers, `arguments`, cell locals in fast-call callees,
//!   class/construct/proxy/for-of shapes).
//!
//! # Performance gates (measured by the farm V task 8.1, not asserted here)
//!
//! The dispatch contract fixes the numeric targets — ≥10× boa and ≥0.5×
//! SM153 Baseline on the frozen numeric corpus, same machine, same binary
//! profile — and they are measured by the farm V task. This harness only pins
//! semantic equivalence and tier observability so a performance experiment can
//! never silently change behaviour.
#![cfg(feature = "jit")]

use std::rc::Rc;

use baojs_bytecode::{BinaryOp, Chunk, Constant, Instruction, Program, UnaryOp};
use baojs_interpreter::{HostHooks, JsString, Value, Vm, compile};

struct SilentHost;

impl HostHooks for SilentHost {
    fn console_log(&mut self, _line: &str) {}
}

/// A comparable rendering of a completion value. Numbers compare on their
/// IEEE bit pattern so `-0` and `0` stay distinguishable, and NaN compares
/// equal to NaN (both tiers must produce the same NaN, not merely "a NaN").
fn key(value: &Value) -> String {
    match value {
        Value::Number(number) => format!("number:{:016x}", number.to_bits()),
        other => format!("{:?}", other.debug_string()),
    }
}

fn run_hand_built(program: Rc<Program>, jit: bool) -> Result<String, String> {
    let mut vm = Vm::with_host(program, Box::new(SilentHost));
    if jit {
        vm.enable_jit(0).expect("host must support the Tier-1 JIT");
    }
    vm.run()
        .map(|value| key(&value))
        .map_err(|error| error.to_string())
}

fn native_executions(program: Rc<Program>) -> u64 {
    let mut vm = Vm::with_host(program, Box::new(SilentHost));
    vm.enable_jit(0).expect("host must support the Tier-1 JIT");
    let _ = vm.run();
    vm.jit_native_executions()
}

fn compile_and_run_tiers(source: &str) -> (Result<String, String>, Result<String, String>, u64) {
    let program = compile(source).expect("source compiles");
    let interpreted = run_hand_built(Rc::clone(&program), false);
    let jitted = run_hand_built(Rc::clone(&program), true);
    let executions = native_executions(Rc::clone(&program));
    (interpreted, jitted, executions)
}

fn assert_tiers_agree_native(source: &str, expect_native: bool) -> String {
    let (interpreted, jitted, executions) = compile_and_run_tiers(source);
    assert_eq!(interpreted, jitted, "tier disagreement on: {source}");
    assert!(
        interpreted.is_ok(),
        "source must complete: {source}: {interpreted:?}"
    );
    assert_eq!(
        executions > 0,
        expect_native,
        "native coverage mismatch on: {source} (native={executions})"
    );
    interpreted.expect("asserted complete above")
}

fn number_key(value: f64) -> String {
    format!("number:{:016x}", value.to_bits())
}

/// Builds a chunk from `(instructions, constants, register_count)`.
fn chunk(instructions: Vec<Instruction>, constants: Vec<Constant>, registers: u32) -> Rc<Program> {
    Rc::new(Program {
        functions: vec![Chunk {
            instructions,
            constants,
            registers,
            ..Chunk::default()
        }],
    })
}

fn number(value: f64) -> Constant {
    Constant::Number(value)
}

/// `d = a OP b; return d` over freshly const'd operands.
fn binary_chunk(op: BinaryOp, lhs: f64, rhs: f64) -> Rc<Program> {
    chunk(
        vec![
            Instruction::Const {
                dst: 0,
                constant: 0,
            },
            Instruction::Const {
                dst: 1,
                constant: 1,
            },
            Instruction::Binary {
                dst: 2,
                op,
                lhs: 0,
                rhs: 1,
            },
            Instruction::Return { src: 2 },
        ],
        vec![number(lhs), number(rhs)],
        3,
    )
}

/// Every hand-built case: the program and whether the native subset must
/// accept it.
fn differential_cases() -> Vec<(&'static str, Rc<Program>, bool)> {
    vec![
        ("mul", binary_chunk(BinaryOp::Mul, 6.0, 7.0), true),
        ("div", binary_chunk(BinaryOp::Div, 7.0, 2.0), true),
        ("sub", binary_chunk(BinaryOp::Sub, 1.0, 2.0), true),
        ("div-by-zero", binary_chunk(BinaryOp::Div, 1.0, 0.0), true),
        ("zero-div-zero", binary_chunk(BinaryOp::Div, 0.0, 0.0), true),
        ("overflow", binary_chunk(BinaryOp::Mul, 1e308, 10.0), true),
        (
            "null-times-two",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Const {
                        dst: 1,
                        constant: 1,
                    },
                    Instruction::Binary {
                        dst: 2,
                        op: BinaryOp::Mul,
                        lhs: 0,
                        rhs: 1,
                    },
                    Instruction::Return { src: 2 },
                ],
                vec![Constant::Null, number(2.0)],
                3,
            ),
            true,
        ),
        (
            "undefined-minus-one",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Const {
                        dst: 1,
                        constant: 1,
                    },
                    Instruction::Binary {
                        dst: 2,
                        op: BinaryOp::Sub,
                        lhs: 0,
                        rhs: 1,
                    },
                    Instruction::Return { src: 2 },
                ],
                vec![Constant::Undefined, number(1.0)],
                3,
            ),
            true,
        ),
        (
            "negative-zero",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Unary {
                        dst: 1,
                        op: UnaryOp::Minus,
                        src: 0,
                    },
                    Instruction::Return { src: 1 },
                ],
                vec![number(0.0)],
                2,
            ),
            true,
        ),
        (
            "unary-plus-number",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Unary {
                        dst: 1,
                        op: UnaryOp::Plus,
                        src: 0,
                    },
                    Instruction::Return { src: 1 },
                ],
                vec![number(-3.5)],
                2,
            ),
            true,
        ),
        (
            "void-operand",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Unary {
                        dst: 1,
                        op: UnaryOp::Void,
                        src: 0,
                    },
                    Instruction::Return { src: 1 },
                ],
                vec![number(9.0)],
                2,
            ),
            true,
        ),
        (
            "move-chain",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Move { dst: 1, src: 0 },
                    Instruction::Move { dst: 2, src: 1 },
                    Instruction::Return { src: 2 },
                ],
                vec![number(42.0)],
                3,
            ),
            true,
        ),
        (
            "pop-then-return-undefined",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Pop { src: 0 },
                    Instruction::ReturnUndefined,
                ],
                vec![number(5.0)],
                1,
            ),
            true,
        ),
        (
            "empty-body-returns-undefined",
            chunk(vec![Instruction::ReturnUndefined], Vec::new(), 0),
            true,
        ),
        // Falls out of the instruction stream: the interpreter reports the
        // out-of-range pc as an error, and the native fall-through deopt must
        // reproduce the same error (both tiers must therefore fail alike).
        (
            "constant-falls-out-of-body",
            chunk(
                vec![Instruction::Const {
                    dst: 0,
                    constant: 0,
                }],
                vec![number(1.0)],
                1,
            ),
            true,
        ),
        ("add-is-native", binary_chunk(BinaryOp::Add, 1.0, 2.0), true),
        (
            "string-const-is-native",
            chunk(
                vec![
                    Instruction::Const {
                        dst: 0,
                        constant: 0,
                    },
                    Instruction::Return { src: 0 },
                ],
                vec![Constant::String(vec![0x61])],
                1,
            ),
            true,
        ),
    ]
}

#[test]
fn differential_chunks_match_interpreter_bit_for_bit() {
    // `constant-falls-out-of-body` intentionally has no `Return`: both tiers
    // must produce the same out-of-range-pc error. Every other case must
    // complete with a value.
    let must_complete = |name: &str| name != "constant-falls-out-of-body";
    for (name, program, expected_native) in differential_cases() {
        let interpreted = run_hand_built(Rc::clone(&program), false);
        let jitted = run_hand_built(Rc::clone(&program), true);
        assert_eq!(
            interpreted, jitted,
            "interpreter and JIT disagree on `{name}`"
        );
        if must_complete(name) {
            assert!(
                interpreted.is_ok(),
                "case `{name}` must complete: {interpreted:?}"
            );
        } else {
            assert!(
                interpreted.is_err(),
                "case `{name}` must fail identically on both tiers: {interpreted:?}"
            );
        }
        let executions = native_executions(Rc::clone(&program));
        if expected_native {
            assert!(
                executions > 0,
                "`{name}` is inside the native subset but never ran natively"
            );
        } else {
            assert_eq!(
                executions, 0,
                "`{name}` is outside the native subset but ran natively"
            );
        }
    }
}

#[test]
fn source_compiled_scripts_match_tiers_with_expected_native_coverage() {
    // v2 partially compiles scripts: runs of supported numeric/control-flow
    // instructions execute natively and unsupported instructions (calls,
    // globals, throw) are deopt points that resume in the interpreter. Both
    // tiers must agree on every script, and the native coverage must match
    // the compilation boundary.
    let sources = [
        ("console.log(1 + 2);", true),
        ("var x = 2 * 3; console.log(x);", true),
        (
            "var i = 0; while (i < 3) { i = i + 1; } console.log(i);",
            true,
        ),
        ("try { throw 1; } catch (e) { console.log(e); }", false),
        ("function f(a) { return a * 2; } console.log(f(3));", true),
    ];
    for (source, expect_native) in sources {
        let program = compile(source).expect("source compiles");
        let interpreted = run_hand_built(Rc::clone(&program), false);
        let jitted = run_hand_built(Rc::clone(&program), true);
        assert_eq!(interpreted, jitted, "tier disagreement on: {source}");
        assert_eq!(
            native_executions(Rc::clone(&program)) > 0,
            expect_native,
            "native coverage mismatch on: {source}"
        );
    }
}

#[test]
fn shape_gate_classifies_compiled_scripts() {
    // The shape gate accepts chunks whose instructions are all in the v2
    // subset (numeric, control flow, simple locals) and rejects whole chunks
    // that carry unsupported constructs (generators, try handlers, async).
    let native = [
        "(2 * 3) - 4 / 2;",
        "1 - 2 - 3;",
        "void 0;",
        "null * null;",
        "1 + 2;",
        "var x = 1;",
        "if (1) { }",
    ];
    for source in native {
        let program = compile(source).expect("source compiles");
        assert!(
            baojs_interpreter::jit::chunk_shape_supported(&program.functions[0]),
            "expected native-subset classification for: {source}"
        );
    }
    // Whole-chunk rejection applies to the chunk that carries the unsupported
    // construct: the script chunk for a top-level `try`, the body chunk of a
    // generator / async function declaration (functions[0] is the script
    // wrapper whose MakeFunction/GeneratorCreate instructions are deopt
    // points, not the body).
    let generator_program = compile("function* g() { yield 1; }").expect("source compiles");
    let generator_body = generator_program
        .functions
        .iter()
        .find(|chunk| chunk.generator_state_slot.is_some())
        .expect("generator body chunk present");
    assert!(
        !baojs_interpreter::jit::chunk_shape_supported(generator_body),
        "expected whole-chunk rejection for the generator body"
    );
    let try_program = compile("try { 1; } catch (e) { 2; }").expect("source compiles");
    assert!(
        !baojs_interpreter::jit::chunk_shape_supported(&try_program.functions[0]),
        "expected whole-chunk rejection for a chunk with handlers"
    );
    let async_program = compile("async function f() { await 1; }").expect("source compiles");
    let async_body = async_program
        .functions
        .iter()
        .find(|chunk| chunk.is_async)
        .expect("async body chunk present");
    assert!(
        !baojs_interpreter::jit::chunk_shape_supported(async_body),
        "expected whole-chunk rejection for the async body"
    );
    for source in ["\"a\" + \"b\";", "var o = { x: 1 }; console.log(o.x);"] {
        let program = compile(source).expect("source compiles");
        let interpreted = run_hand_built(Rc::clone(&program), false);
        let jitted = run_hand_built(Rc::clone(&program), true);
        assert_eq!(interpreted, jitted, "tier disagreement on: {source}");
    }
}

#[test]
fn loop_arith_matches_interpreter_native() {
    let key = assert_tiers_agree_native(
        "var i = 0; var s = 0; while (i < 100) { s = s + i * 3 - 1; i = i + 1; } s;",
        true,
    );
    assert_eq!(key, number_key(14750.0));
}

#[test]
fn branch_compare_logical_matches_interpreter_native() {
    let key = assert_tiers_agree_native(
        "var n = 0; var i = 0; while (i < 100) { if (i % 3 === 0 && i % 5 !== 0) { n = n + 1; } i = i + 1; } n;",
        true,
    );
    assert_eq!(key, number_key(27.0));
}

#[test]
fn bitwise_loop_matches_interpreter_native() {
    let _ = assert_tiers_agree_native(
        "var x = 0; var i = 0; while (i < 100) { x = (x ^ i) << 1; i = i + 1; } x;",
        true,
    );
}

#[test]
fn function_parameter_chunk_matches_and_runs_native() {
    let single = assert_tiers_agree_native("function inc(v) { return v + 1; } inc(41);", true);
    assert_eq!(single, number_key(42.0));
    let double = assert_tiers_agree_native("function add(a, b) { return a + b; } add(2, 3);", true);
    assert_eq!(double, number_key(5.0));
}

#[test]
fn partial_deopt_resumes_equivalently() {
    let _ = assert_tiers_agree_native(
        "var i = 0; while (i < 3) { i = i + 1; } console.log(i);",
        true,
    );
}

#[test]
fn nan_zero_infinity_semantics_match() {
    let cases = [
        ("0/0 !== 0/0;", key(&Value::Boolean(true))),
        ("0/0 === 0/0;", key(&Value::Boolean(false))),
        ("-0 === 0;", key(&Value::Boolean(true))),
        ("1 / (-0);", number_key(f64::NEG_INFINITY)),
        ("1 / 0;", number_key(f64::INFINITY)),
        ("1e308 * 10;", number_key(f64::INFINITY)),
        (
            "(function () { var a = 0/0; return a < 1; })();",
            key(&Value::Boolean(false)),
        ),
        (
            "(function () { var a = 0/0; return a >= 1; })();",
            key(&Value::Boolean(false)),
        ),
    ];
    for (source, expected) in cases {
        let actual = assert_tiers_agree_native(source, true);
        assert_eq!(actual, expected, "unexpected result on: {source}");
    }
}

#[test]
fn to_int32_boundaries_match_interpreter() {
    let cases = [
        ("1e10 | 0;", number_key(1410065408.0)),
        ("(-1) >>> 0;", number_key(4294967295.0)),
        ("0/0 ^ 1;", number_key(1.0)),
        ("(1/0) << 1;", number_key(0.0)),
        ("2.5 | 0;", number_key(2.0)),
        ("-2.5 | 0;", number_key(-2.0)),
        ("1 << 32;", number_key(1.0)),
        ("-8 >> 1;", number_key(-4.0)),
        ("5 % 2;", number_key(1.0)),
        ("-5 % 2;", number_key(-1.0)),
        ("2 ** 10;", number_key(1024.0)),
    ];
    for (source, expected) in cases {
        let actual = assert_tiers_agree_native(source, true);
        assert_eq!(actual, expected, "unexpected result on: {source}");
    }
}

#[test]
fn wrapper_loop_typeof_bigint_pattern_runs_native() {
    let key = assert_tiers_agree_native(
        "(function () { for (var i = 0; i < 3; i++) { } return i; })();",
        true,
    );
    assert_eq!(key, number_key(3.0));
}

#[test]
fn repeated_entries_promote_once_and_stay_native() {
    // Threshold 0 promotes on the first safe point; a second run of the same
    // program on the same VM must execute natively again on the installed
    // code (no recompilation, no interpreter fallback).
    let program = binary_chunk(BinaryOp::Mul, 21.0, 2.0);
    let mut vm = Vm::with_host(Rc::clone(&program), Box::new(SilentHost));
    vm.enable_jit(0).expect("host must support the Tier-1 JIT");
    let first = vm.run().map(|value| key(&value));
    let after_first = vm.jit_native_executions();
    let second = vm.run().map(|value| key(&value));
    let after_second = vm.jit_native_executions();
    // `JsError` has no `PartialEq`. Compare the `Ok` completion string and
    // the real `Display` text of an `Err`, so both variants stay fully
    // compared and an `Ok`/`Err` mismatch between the two runs still fails.
    let first_text = first.as_ref().map_err(|error| error.to_string());
    let second_text = second.as_ref().map_err(|error| error.to_string());
    assert_eq!(first_text, second_text);
    assert!(after_first > 0, "first entry must promote");
    assert!(
        after_second > after_first,
        "second entry must reuse the installed native code"
    );
}

#[test]
fn disabling_jit_restores_pure_interpretation() {
    let program = binary_chunk(BinaryOp::Div, 6.0, 2.0);
    let mut vm = Vm::with_host(Rc::clone(&program), Box::new(SilentHost));
    vm.enable_jit(0).expect("host must support the Tier-1 JIT");
    let _ = vm.run();
    assert!(vm.jit_native_executions() > 0);
    vm.disable_jit();
    assert!(!vm.jit_enabled());
    assert_eq!(vm.jit_native_executions(), 0);
    let outcome = vm.run().map(|value| key(&value));
    assert!(outcome.is_ok(), "interpretation continues after disable");
    assert_eq!(vm.jit_native_executions(), 0);
}

#[test]
fn tier_state_machine_observes_promotion_threshold() {
    let state = baojs_interpreter::jit::TierState::new();
    use baojs_interpreter::jit::TierDecision;
    assert_eq!(
        state.record_interpretation(2),
        TierDecision::ContinueInterpreting
    );
    assert_eq!(
        state.record_interpretation(2),
        TierDecision::ContinueInterpreting
    );
    assert_eq!(state.record_interpretation(2), TierDecision::Promote);
    state.install_jit_code(baojs_interpreter::jit::JitCode::null());
    assert_eq!(state.record_interpretation(2), TierDecision::ExecuteJit);
    assert_eq!(state.deopt(), TierDecision::Deopt);
    assert!(state.jit_code().is_none());
}

#[test]
fn jit_root_registry_keeps_values_visible() {
    // The registry is instantiated as `JitRootSet<Value>` by the runtime; the
    // generic contract is unit-tested in the module. Here the real `Value`
    // instantiation is exercised to pin the type binding.
    let roots = baojs_interpreter::jit::JitRootSet::<Value>::new();
    roots.register(Value::Number(1.0));
    roots.register(Value::Undefined);
    assert_eq!(roots.len(), 2);
    let mut seen = 0usize;
    roots.visit(|_| seen += 1);
    assert_eq!(seen, 2);
    roots.clear();
    assert!(roots.is_empty());
}

#[test]
fn stage_b_fib_recursion_runs_native() {
    let actual = assert_tiers_agree_native(
        "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); } fib(18);",
        true,
    );
    assert_eq!(actual, number_key(2584.0));
}

#[test]
fn stage_b_string_concat_runs_native() {
    let actual = assert_tiers_agree_native(
        "var s = \"\"; var i = 0; while (i < 200) { s = s + \"ab\"; i = i + 1; } s.length;",
        true,
    );
    assert_eq!(actual, number_key(400.0));
}

#[test]
fn stage_b_array_index_runs_native() {
    let actual = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 500) { a[i] = i * 2; i = i + 1; } \
         var s = 0; i = 0; while (i < a.length) { s = s + a[i]; i = i + 1; } s;",
        true,
    );
    assert_eq!(actual, number_key(249500.0));
}

#[test]
fn stage_b_object_property_runs_native() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; var i = 0; while (i < 500) { o.x = o.x + i; i = i + 1; } o.x;",
        true,
    );
    assert_eq!(actual, number_key(124750.0));
}

#[test]
fn stage_b_function_calls_run_native() {
    let actual = assert_tiers_agree_native(
        "function inc(v) { return v + 1; } var v = 0; var i = 0; \
         while (i < 500) { v = inc(v); i = i + 1; } v;",
        true,
    );
    assert_eq!(actual, number_key(500.0));
}

#[test]
fn stage_b_global_and_typeof_global_run_native() {
    let actual = assert_tiers_agree_native(
        "var n = 0; for (var i = 0; i < 3; i++) { n = n + i; } typeof missingGlobalName;",
        true,
    );
    assert_eq!(actual, key(&Value::String(JsString::from_str("undefined"))));
}

#[test]
fn stage_b_upvalue_closure_runs_native() {
    let actual = assert_tiers_agree_native(
        "function make() { var c = 0; return function () { c = c + 1; return c; }; } \
         var f = make(); f(); f(); f();",
        true,
    );
    assert_eq!(actual, number_key(3.0));
}

#[test]
fn stage_b_call_method_and_native_callee_match() {
    let actual = assert_tiers_agree_native(
        "function twice(x) { return x * 2; } [1, 2, 3].map(twice).join(\",\");",
        true,
    );
    assert_eq!(actual, key(&Value::String(JsString::from_str("2,4,6"))));
}

#[test]
fn stage_b_deopt_after_partial_native_execution_resumes_equivalently() {
    let partial = "var s = \"\"; var i = 0; while (i < 20) { s = s + \"x\"; i = i + 1; } s.length;";
    let actual = assert_tiers_agree_native(partial, true);
    assert_eq!(actual, number_key(20.0));

    // The `try` body carries exception handlers, so that chunk stays
    // interpreted on both tiers; only tier agreement and the result are
    // asserted here.
    let handled =
        "var o = {}; o.a = 1; try { o.a = o.a + 1; throw 1; } catch (e) { o.a = o.a + 10; } o.a;";
    let (interpreted, jitted, _executions) = compile_and_run_tiers(handled);
    assert_eq!(interpreted, jitted, "tier disagreement on: {handled}");
    let value = interpreted.expect("handled source must complete");
    assert_eq!(value, number_key(12.0));
}

#[test]
fn stage_b_fast_call_rejects_non_number_arguments_gracefully() {
    let actual = assert_tiers_agree_native("function id(v) { return v; } id(\"s\") + id(1);", true);
    assert_eq!(actual, key(&Value::String(JsString::from_str("s1"))));
}

#[test]
fn stage_b_throwing_native_propagation_matches_interpreter() {
    let cases = [
        ("var o = null; o.x;", "TypeError"),
        ("function f() { missing(); } f();", "ReferenceError"),
    ];
    for (source, expected_kind) in cases {
        let program = compile(source).expect("source compiles");
        let interpreted = run_hand_built(Rc::clone(&program), false);
        let jitted = run_hand_built(Rc::clone(&program), true);
        assert_eq!(interpreted, jitted, "tier disagreement on: {source}");
        let error = interpreted.expect_err("source must throw on both tiers");
        assert!(
            error.starts_with(expected_kind),
            "expected a {expected_kind} on: {source} (got `{error}`)"
        );
    }
}

#[test]
fn stage_c_object_property_ic_monomorphic() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; var i = 0; while (i < 500) { o.x = o.x + i; i = i + 1; } o.x;",
        true,
    );
    assert_eq!(actual, number_key(124750.0));
}

#[test]
fn stage_c_object_property_ic_shape_change() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; o.x = 1; delete o.x; o.y;",
        true,
    );
    // delete-miss reads as undefined
    assert_eq!(actual, key(&Value::Undefined));
}

#[test]
fn stage_c_object_property_ic_shape_change_delete() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; o.x = 5; delete o.x; o.x;",
        true,
    );
    assert_eq!(actual, key(&Value::Undefined));
}

#[test]
fn stage_c_array_index_dense_loop() {
    let actual = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 500) { a[i] = i * 2; i = i + 1; } var s = 0; i = 0; while (i < a.length) { s = s + a[i]; i = i + 1; } s;",
        true,
    );
    assert_eq!(actual, number_key(249500.0));
}

#[test]
fn stage_c_array_index_hole() {
    let actual = assert_tiers_agree_native(
        "var a = []; a[0] = 7; a[2] = 9; a[1];",
        true,
    );
    assert_eq!(actual, key(&Value::Undefined));
}

#[test]
fn stage_c_array_index_oob() {
    let actual = assert_tiers_agree_native(
        "var a = [1, 2, 3]; a[5];",
        true,
    );
    assert_eq!(actual, key(&Value::Undefined));
}

#[test]
fn stage_c_string_concat_chain() {
    let actual = assert_tiers_agree_native(
        "var s = \"\"; var i = 0; while (i < 200) { s = s + \"ab\"; i = i + 1; } s.length;",
        true,
    );
    assert_eq!(actual, number_key(400.0));
}

#[test]
fn stage_c_array_index_dense_object_string() {
    let actual = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 500) { a[i] = \"x\" + i; i = i + 1; } a[249];",
        true,
    );
    assert_eq!(actual, key(&Value::String(JsString::from_str("x249"))));
}


#[test]
fn stage_b_shape_gate() {
    let object_program = compile("var o = { x: 1 }; o.x = o.x + 1;").expect("source compiles");
    assert!(
        baojs_interpreter::jit::chunk_shape_supported(&object_program.functions[0]),
        "expected the script chunk of an object property program to be shape-supported"
    );
    let generator_program = compile("function* g() { yield 1; }").expect("source compiles");
    let generator_body = generator_program
        .functions
        .iter()
        .find(|chunk| chunk.generator_state_slot.is_some())
        .expect("generator body chunk present");
    assert!(
        !baojs_interpreter::jit::chunk_shape_supported(generator_body),
        "expected whole-chunk rejection for the generator body"
    );
}

#[test]
fn stage_c2_string_add_take_in_place() {
    let actual = assert_tiers_agree_native(
        "function f() { var s = \"\"; var i = 0; while (i < 200) { s = s + \"ab\"; i = i + 1; } return s; } f();",
        true,
    );
    assert_eq!(
        actual,
        key(&Value::String(JsString::from_str(&"ab".repeat(200))))
    );
}

#[test]
fn stage_c2_string_add_take_aliased_falls_back_to_rope() {
    let actual = assert_tiers_agree_native(
        "function g() { var s = \"x\"; var t = s; var i = 0; while (i < 50) { s = s + \"y\"; i = i + 1; } return t.length * 1000 + s.length; } g();",
        true,
    );
    assert_eq!(actual, number_key(1051.0));
}

#[test]
fn stage_c2_string_add_take_number_sum_fallback() {
    let actual = assert_tiers_agree_native(
        "function h() { var n = \"s\"; n = 0; var i = 0; while (i < 100) { n = n + i; i = i + 1; } return n; } h();",
        true,
    );
    assert_eq!(actual, number_key(4950.0));
}

#[test]
fn stage_c2_string_add_take_mixed_operand_restores_and_deopts() {
    let actual = assert_tiers_agree_native(
        "function m() { var s = \"a\"; var i = 0; while (i < 3) { s = s + i; i = i + 1; } return s; } var r = m(); r.length * 10 + (r === \"a012\" ? 1 : 0);",
        true,
    );
    assert_eq!(actual, number_key(41.0));
}

#[test]
fn stage_c2_global_object_value_ic() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; var i = 0; var acc = 0; while (i < 300) { o.x = o.x + i; acc = acc + o.x; i = i + 1; } acc;",
        true,
    );
    assert_eq!(actual, number_key(4_499_950.0));
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; var i = 0; var acc = 0; while (i < 300) { o.x = o.x + i; acc = acc + o.x; i = i + 1; } o.x;",
        true,
    );
    assert_eq!(actual, number_key(44850.0));
}

#[test]
fn stage_c2_global_object_shape_change_midloop() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 0 }; var i = 0; while (i < 300) { o.x = o.x + i; if (i === 150) { o.y = 1; delete o.y; } i = i + 1; } o.x;",
        true,
    );
    assert_eq!(actual, number_key(44850.0));
    let absent = assert_tiers_agree_native(
        "var o = { x: 0 }; var i = 0; while (i < 300) { if (i === 150) { o.y = 1; delete o.y; } o.x = o.x + i; i = i + 1; } typeof o.y;",
        true,
    );
    assert_eq!(absent, key(&Value::String(JsString::from_str("undefined"))));
}

#[test]
fn stage_c2_global_string_value_ic() {
    let actual = assert_tiers_agree_native(
        "var s = \"\"; var i = 0; while (i < 200) { s = s + \"ab\"; i = i + 1; } s.length;",
        true,
    );
    assert_eq!(actual, number_key(400.0));
    let content = assert_tiers_agree_native(
        "var s = \"\"; var i = 0; while (i < 200) { s = s + \"ab\"; i = i + 1; } s;",
        true,
    );
    let expected = "ab".repeat(200);
    assert_eq!(content, key(&Value::String(JsString::from_str(&expected))));
}

#[test]
fn stage_c2_global_function_callee_ic() {
    let actual = assert_tiers_agree_native(
        "function inc(v) { return v + 1; } function dec(v) { return v - 1; } var f = inc; var v = 0; var i = 0; while (i < 300) { if (i === 150) { f = dec; } v = f(v); i = i + 1; } v;",
        true,
    );
    assert_eq!(actual, number_key(0.0));
}

#[test]
fn stage_c2_global_rebind_kind_change() {
    let actual = assert_tiers_agree_native(
        "var g = 1;\nvar acc = 0;\nvar i = 0;\nwhile (i < 5) {\n  if (i === 1) { g = { v: 2 }; }\n  if (i === 2) { g = \"xy\"; }\n  if (i === 3) { g = [4, 5]; }\n  if (i === 4) { g = 7; }\n  var x = g;\n  if (i === 0) { acc = acc + x; }\n  else if (i === 1) { acc = acc + g.v; }\n  else if (i === 2) { acc = acc + g.length; }\n  else if (i === 3) { acc = acc + g[0] + g[1]; }\n  else { acc = acc + g; }\n  i = i + 1;\n}\nacc;",
        true,
    );
    assert_eq!(actual, number_key(21.0));
}

#[test]
fn stage_c2_prop_ic_writable_change() {
    let actual = assert_tiers_agree_native(
        "var o = { x: 1 }; var i = 0;\nwhile (i < 100) {\n  o.x = i;\n  if (i === 50) { Object.defineProperty(o, \"x\", { writable: false }); }\n  i = i + 1;\n}\no.x;",
        true,
    );
    assert_eq!(actual, number_key(50.0));
}

#[test]
fn stage_c2_prop_ic_unrelated_accessor() {
    let actual = assert_tiers_agree_native(
        "var calls = 0;\nvar o = { x: 0, get g() { calls = calls + 1; return 10; } };\nvar i = 0;\nwhile (i < 300) { o.x = o.x + i; i = i + 1; }\no.x;",
        true,
    );
    assert_eq!(actual, number_key(44850.0));
    // getter should not have been called (key not accessed)
    let g_calls = assert_tiers_agree_native(
        "var calls = 0;\nvar o = { x: 0, get g() { calls = calls + 1; return 10; } };\nvar i = 0;\nwhile (i < 300) { o.x = o.x + i; i = i + 1; }\no.g;\ncalls;",
        true,
    );
    assert_eq!(g_calls, number_key(1.0));
}

#[test]
fn stage_c2_elem_numeric_key_after_to_property_key() {
    let actual = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 300) { a[i] = i * 2; i = i + 1; } delete a[10];\na[9];",
        true,
    );
    assert_eq!(actual, number_key(18.0));
    let oob = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 300) { a[i] = i * 2; i = i + 1; } delete a[10];\na[10];",
        true,
    );
    assert_eq!(oob, key(&Value::Undefined));
    let oob2 = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 300) { a[i] = i * 2; i = i + 1; } delete a[10];\na[1000];",
        true,
    );
    assert_eq!(oob2, key(&Value::Undefined));
    let len = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 300) { a[i] = i * 2; i = i + 1; } delete a[10];\na.length;",
        true,
    );
    assert_eq!(len, number_key(300.0));
    let a299 = assert_tiers_agree_native(
        "var a = []; var i = 0; while (i < 300) { a[i] = i * 2; i = i + 1; } delete a[10];\na[299];",
        true,
    );
    assert_eq!(a299, number_key(598.0));
}

#[test]
fn stage_c2_string_add_alias() {
    let f_result = assert_tiers_agree_native(
        "function f(a) { a = a + \"x\"; return a; } var s = \"q\"; var t = s; s = s + \"ab\"; var u = s + t; f(\"hi\");",
        true,
    );
    assert_eq!(f_result, key(&Value::String(JsString::from_str("hix"))));
    let s_val = assert_tiers_agree_native(
        "var s = \"q\"; var t = s; s = s + \"ab\"; var u = s + t; s;",
        true,
    );
    assert_eq!(s_val, key(&Value::String(JsString::from_str("qab"))));
    let u_val = assert_tiers_agree_native(
        "var s = \"q\"; var t = s; s = s + \"ab\"; var u = s + t; u;",
        true,
    );
    assert_eq!(u_val, key(&Value::String(JsString::from_str("qabq"))));
}
