# Spec Delta — jit-fast-call-v2

## Purpose

Defines the stage-C JIT execution improvements: allocation-free fast calls, array element
specialisation, integer remainder fast path, and string concatenation optimisation — the machinery
that closes the six remaining boa ratio lines of the frozen 6.2 gate.

## ADDED Requirements

### Requirement: Allocation-free native fast call

A native-to-native user function call from JIT code SHALL NOT allocate a temporary argument
vector per call; the argument registers SHALL be passed through the stack/locals of the caller and
the pooled callee register array SHALL be reused without resize, so a repeated same-callee fast
call executes at the direct code-pointer path.

#### Scenario: repeated fast call cost

- **WHEN** a hot loop calls the same user function repeatedly under `--jit-threshold 0`
- **THEN** the per-call cost has no `Vec`/`String` heap allocation, and the call resolves through a
  cached code pointer instead of a tier-map lookup; the result is bit-identical to the interpreter

#### Scenario: fallback to interpreter on deopt

- **WHEN** the callee deopts or is not fast-call eligible (non-number arguments, cell locals,
  unsupported shape)
- **THEN** the call returns to the ordinary interpreter path with no side effect from the aborted
  fast call, and the observable result is unchanged

### Requirement: Array element fast path

An array index read/write on an `ObjectKind::Array` without holes or accessors SHALL avoid
`PropertyKey` construction and hash-map lookup; the fast path SHALL preserve exact hole/`length`/
prototype semantics and fall back to the ordinary algorithm for every non-matching case.

#### Scenario: dense array index loop

- **WHEN** a loop reads and writes `a[i]` on a dense array of numbers
- **THEN** the index access runs on the elements fast path and produces the interpreter-exact
  values (including out-of-bounds, hole, and `length` behaviour through the slow path)

### Requirement: Integer remainder fast path

`%` on two finite integers within the i32 range SHALL use an integer remainder without a libm call;
any operand outside that guard SHALL fall back to the exact `%` helper so NaN, ±∞, fractional and
large-number results remain exact.

#### Scenario: small integer modulo

- **WHEN** a loop computes `i % 3` and `i % 5` over an integer range
- **THEN** the result equals the interpreter result for every integer and the guard falls back for
  `1e10 % 3`, `-2.5 % 2`, `NaN`, `Infinity`

### Requirement: String concatenation allocates sub-linearly

Repeated string concatenation (`s = s + "ab"`) SHALL avoid a fresh heap allocation per
concatenation when the left rope tail is uniquely owned (in-place tail append) or the string is a
short interned literal; the resulting string SHALL compare and render equal to the interpreter
result in every case.

#### Scenario: repeated concat loop

- **WHEN** a loop concatenates a short literal 200 times
- **THEN** the concat cost per iteration is below the frozen gate budget and the final string
  content/length/equality is identical to the interpreter

### Requirement: Frozen perf gate remains the acceptance contract

Under farm same-machine `--jit-threshold 0`, all 16 ratio lines (`8 workloads ×
{boa-0.22.0 ≥10×, sm153-baseline-153.3.0 ≥0.5×}`) SHALL report `gate_pass:true`; the gate is not
re-baselined, and no existing ratio line SHALL regress more than 5% against the stage-B baseline.

#### Scenario: full parity run

- **WHEN** the farm parity script runs after stage C lands
- **THEN** `baojs-bench-ratio-wrapped-jit0.jsonl` contains 16 lines all with `gate_pass:true`, and
  every stage-B passing line keeps passing
