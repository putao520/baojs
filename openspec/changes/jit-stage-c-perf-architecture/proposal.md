# Proposal (jit-stage-c-perf-architecture)

## Why

JIT Tier-1 stage B 落地后（commit fb970a0），6.2 性能门 16 行 ratio 中 10 行 pass，剩余 6 条 boa 侧线
（fib-recursion 1.43×、string-concat 1.67×、array-index 2.20×、object-property 1.11×、
function-calls 1.78×、compare-branch 5.18×）均比 boa 更快但未达冻结的 ≥10× 门槛；架构咨询（2026-12-25）
确认为架构性下界（per-call ~350ns fast-call 机制、PropertyKey+FxHashMap 属性访问、Rc<StrCell>
每次 concat 分配、libm fmod 取模、无 callee 内联/IC/shape）。用户授权架构调整（user-verbatim，
ts 2026-12-24T23:53:10.740Z）：「当前模型架构允许调整，还有js引擎有很多性能优化技术，v8和jsc都用了很多，
我们可以结合我们自己整好调整架构的契机做个完整修复加性能方案」。本 change 即为该授权下的
架构级性能方案（stage C）+ 完整修复。

## What Changes

- **【新能力】shape（hidden class）模型 + 单调内联缓存（IC）**：`crates/interpreter/src/shape.rs`（新）；
  `JsObject` 增 `shape: ShapeRef` + 内联槽/butterfly；`JitCode` 增 IC 槽（epoch + shape_id + offset）；
  `GetProp/SetProp/GetElem` 特化路径；任何 shape/原型/属性元数据变化递增全局 epoch 使 IC 失效。
- **【新能力】薄 fast-call + 调用点 IC**：去掉 `read_call_args` 的 `Vec` 分配、精简 active/spare frame
  池 push/pop、per-callsite 缓存 `JitCode` entry 指针（fib/function-calls 线）。
- **【新能力】数组元素特化**：`ObjectKind::Array` 索引读/写经薄 helper 或内联边界检查（array-index 线）。
- **【新能力】整数 `%` 快路径**：`fcvt` 往返守卫 + `srem`，失败回落 `jit_helper_rem`（compare-branch 线）。
- **【新能力】字符串 concat 优化**：短串驻留 / rope 尾部就地 append（`Rc` 唯一性检查）降低 per-concat
  分配（string-concat 线）。
- **【契约更新】** SPEC REQ-BAOJS-042（新，groundedIn PRD-REQ-BAOJS-019）承载本 change 的架构授权与
  性能/正确性验收；REQ-BAOJS-011/018 的门槛口径不变（不 re-baseline）。
- **【完整修复】** shape/IC 引入后新增 `jit_differential` 差分用例（多形状对象、属性增删、
  `Object.defineProperty`/`delete`、原型链修改、数组 hole、字符串拼接链），soak 零泄漏，farm 回归零回退。

## Capabilities

### New Capabilities

- `jit-shape-inline-cache`: shape 模型（hidden class）+ 单调内联缓存（IC）的架构级性能能力
  （对象属性访问 / 元素访问 / 调用点的特化与失效）。
- `jit-fast-call-v2`: 薄 fast-call（无临时分配、池化复用、per-callsite 代码指针缓存）与数组元素特化、
  整数 rem 快路径、字符串 concat 优化的 JIT 执行能力。

### Modified Capabilities

（无：`cranelift-jit` 的既有 REQ-BAOJS-011/018 门槛不变，本 change 以新 REQ-BAOJS-042 承载架构授权。）

## Impact

- 受影响代码：`crates/interpreter/src/shape.rs`（新）、`object.rs`、`value.rs`、`gc.rs`、`string.rs`、
  `jit/{compiler,helpers,mod}.rs`、`vm.rs`、`tests/jit_differential.rs`。
- 受影响契约：`PRD/06-ACCEPTANCE.html`（PRD-REQ-BAOJS-019）、`SPEC/02-SYSTEM.html`（REQ-BAOJS-042）、
  `openspec/changes/jit-stage-c-perf-architecture/`。
- 依赖：无新增第三方依赖（仅现有 Cranelift 0.130.2 / rustc-hash / num-bigint / regress / ICU4X），
  MSRV 1.91 不变；不接 bao 主树。
