//! Differential test harness for the Tier-1 Cranelift JIT (REQ-BAOJS-011).
//!
//! Every case builds a `Chunk` and runs it twice — on a pure interpreter VM and
//! on a JIT-enabled VM with the promotion threshold 0 (promote on first
//! entry) — then asserts the completion `Value` is bit-identical and that the
//! native tier really ran. A second family of cases checks the shape gate on
//! source-compiled chunks (a chunk outside the numeric straight-line subset
//! must never compile; it stays interpreted and still produces the same
//! result as the interpreter-only run).
//!
//! # Frozen differential subset
//!
//! * numeric arithmetic chains (`Mul`, `Div`, `Sub`; the `Add` operator is
//!   outside the fast path because string concatenation lives there),
//! * nullish placeholders (`null` is `ToNumber` 0, `undefined` is NaN),
//! * negative zero (`Unary Minus` lowers to `fneg`, preserving the sign),
//! * overflow to `Infinity` and `0/0` → NaN,
//! * moves/register copies, `Pop`, `void`,
//! * out-of-subset shapes that must stay interpreted (strings, `Add`, global
//!   writes, loops, try/catch, calls, generators, closures).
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
use baojs_interpreter::{HostHooks, Value, Vm, compile};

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
        (
            "add-is-not-native",
            binary_chunk(BinaryOp::Add, 1.0, 2.0),
            false,
        ),
        (
            "string-const-is-not-native",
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
            false,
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
fn source_compiled_scripts_stay_interpreted_and_equivalent() {
    // These sources compile to chunks outside the numeric straight-line
    // subset; both tiers must agree and neither may run natively.
    let sources = [
        "console.log(1 + 2);",
        "var x = 2 * 3; console.log(x);",
        "var i = 0; while (i < 3) { i = i + 1; } console.log(i);",
        "try { throw 1; } catch (e) { console.log(e); }",
        "function f(a) { return a * 2; } console.log(f(3));",
    ];
    for source in sources {
        let program = compile(source).expect("source compiles");
        let interpreted = run_hand_built(Rc::clone(&program), false);
        let jitted = run_hand_built(Rc::clone(&program), true);
        assert_eq!(interpreted, jitted, "tier disagreement on: {source}");
        assert_eq!(
            native_executions(Rc::clone(&program)),
            0,
            "out-of-subset source ran natively: {source}"
        );
    }
}

#[test]
fn shape_gate_classifies_compiled_scripts() {
    // The compiler always appends `ReturnUndefined`, and expression statements
    // end in `Pop`, both of which are inside the subset; the operand
    // instructions decide the classification.
    let native = ["(2 * 3) - 4 / 2;", "1 - 2 - 3;", "void 0;", "null * null;"];
    for source in native {
        let program = compile(source).expect("source compiles");
        assert!(
            baojs_interpreter::jit::chunk_shape_supported(&program.functions[0]),
            "expected native-subset classification for: {source}"
        );
    }
    let interpreted = [
        "1 + 2;",
        "var x = 1;",
        "\"a\" + \"b\";",
        "var o = { x: 1 }; console.log(o.x);",
        "if (1) { }",
    ];
    for source in interpreted {
        let program = compile(source).expect("source compiles");
        assert!(
            !baojs_interpreter::jit::chunk_shape_supported(&program.functions[0]),
            "expected interpreter-only classification for: {source}"
        );
    }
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
