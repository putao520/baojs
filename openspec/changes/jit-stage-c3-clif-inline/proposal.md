# Proposal (jit-stage-c3-clif-inline)

## Why
Stage C2（G1+G2）后 6.2 gate 三轮中位数：arith-loop 19.30×、bitwise-loop 14.61×、compare-branch 9.63×、string-concat 2.23×、function-calls 3.09×、fib-recursion 2.47×、array-index 1.74×、object-property 2.03×（对 boa）。五条线仍离 10× 有 2.3×–5.7× 差距。知识库 `docs/js-engine-perf-kb.md` 对照显示三家引擎的共同做法是：优化编译器直接内联属性访问（形状守卫 + 按偏移读写字段）、按元素种类特化、分层编译并带 OSR、对单态调用点内联。baojs 目前属性/元素读写和调用都经 Rust helper（FFI 往返 + Rc/RefCell），且 `Value` 为 repr(Rust) 枚举，CLIF 无法直接解构。

用户授权（2026-12-26，verbatim）：「全部优化都抓取到KB,然后按SOP优化到我们自己项目里的实现,授权你有全部重构和全量架构调整的权利」。

## What Changes
- **Value 表示迁移**：`Value` 改为固定 64 位（NaN-boxing 或 tag+payload 的 repr(C)），可按位拷贝；堆对象经 GC 句柄引用。解除此前暂缓的 4.1b。
- **CLIF 属性读写内联**：命中路径在生成代码里比较 shape id、按 offset 读写 slot；helper 只处理 miss。
- **元素种类特化**：数组区分「全数字稠密」与其他，前者读写不做逐元素类型判断。
- **基线层**：字节码逐条编译为不优化的机器码，复用解释器帧布局。
- **调用点内联 / 去虚化**：单态调用点直接跳转 callee 入口，热 callee 内联。
- **OSR**：长循环从循环前置块进入优化代码。

## Capabilities
### New Capabilities
- `jit-clif-inlining`：优化编译器在生成代码内直接完成属性读写、元素读写与单态调用分发的阶段门、去优化与语义约束。

### Modified Capabilities
（无；REQ-BAOJS-042 / REQ-BAOJS-011 / REQ-BAOJS-018 门槛不变，不 re-baseline。）

## Impact
- 受影响代码：`crates/interpreter/src/{value,gc,object,vm}.rs`、`jit/{compiler,helpers,cfg,mod}.rs`、`shape.rs`、`crates/harness`。
- 受影响契约：`SPEC/02-SYSTEM.html`（REQ-BAOJS-042 需追加 C3 实施条款）、`PRD/06-ACCEPTANCE.html`。
- 依赖：无新增第三方依赖；Cranelift 0.130.2 不变。
