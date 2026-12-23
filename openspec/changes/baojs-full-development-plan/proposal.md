# Proposal

## Why

baojs 是 bao 项目为替代 `vendor/mozjs`（1,799 个 C/C++ 文件）而自研的纯 Rust JavaScript 引擎（用户裁决 2026-12-08：自研 mozjs 的 rust 化，性能优化版；2026-12-09：自己开发 MOZJS，禁止使用 BOA 系列库；2026-12-12：按 SOP 先完成 PRD→SPEC 设计，再 OpenSpec Propose 完整开发计划，再并发执行）。本仓 `/home/putao/code/rust/baojs` 已有 P1/P2 静态交付与 farm V29 基线（positive 1,073/1,201、fail 34、engine-surface 94、parse-negative 4,250/0；interpreter 160/0；BOA_HITS=0），但 PRD/SPEC 为空脚手架、无派生链、无 DAG 与文件域互斥规划，导致所有语义切片共享 `compiler.rs`/`vm.rs`/`builtins.rs` 写域，无法并发。本 change 为 baojs 子项目建立正式 PRD→SPEC→OpenSpec 开发契约与完整并发 DAG。

## What Changes

- 本仓 PRD：14 条 PRD-REQ（PRD-REQ-BAOJS-001..014）+ 12 个 DM 领域概念，authority 全部为用户原话 `user-verbatim`（ledger 锚）或 AskUserQuestion 结构化回执；PRD 健康通过（0 错误）。
- 本仓 SPEC：19 条 REQ（REQ-BAOJS-001..019），全部 groundedIn→PRD-REQ；health 0 错误；prd_coverage PASS（0 漏派生）、spec_grounding PASS（0 孤儿）。
- OpenSpec change：本 change，含 proposal/design/specs/tasks 四工件，定义 baojs 全量开发 DAG 与并发窗口。
- 能力面（用户 2026-12-12 逐项点名确认）：ES2020 语义面、Intl+模块+异步、Cranelift JIT、servo 接入+嵌入 ABI 评估；性能门槛 ≥10×boa且≥0.5×SM153；验收语料基线=全量 test262 语料。
- 约束：零 Boa 系列库（V29 BOA_HITS=0）；唯一第三方例外 `num-bigint 0.4.6`；test262 固定 revision `169bb1606b2fa39589677883e833eb5ebf210cd9`（5,451 条）；波内禁 cargo build/test/clippy/bench；不接 bao 主树（servo 接入 P5 宪法级另裁）。

## Capabilities

### New Capabilities

- `engine-identity`: 自研纯 Rust JavaScript 引擎身份（替代 MOZJS、禁 BOA 系列库、纯 RUST 化）。
- `generators-async`: generator 状态机与 async/await + 微任务 checkpoint。
- `iteration-protocol`: Symbol.iterator/Symbol.asyncIterator 与惰性消费。
- `gc-arena`: GcHandle arena 与 GC v1 + soak。
- `es2020-semantics`: ES2020 语义面（闭包、原型、异常、class、RegExp、Map/Set、Proxy/Reflect、迭代协议）。
- `intl-modules`: Intl（ICU4X 直连）+ ECMAScript Modules + 异步/微任务。
- `cranelift-jit`: Cranelift tier-1 JIT + tiering。
- `host-abi-eval`: 嵌入器 ABI 与 host 能力评估。
- `compiler-modularization`: compiler.rs 模块化拆分。
- `mozjs-pure-rust`: mozjs 纯 RUST 化。
- `engine-surface`: engine-surface 199 小簇扫尾（for-in/of、tagged template、in、array hole、accessor）。
- `verification-baseline`: PRD→SPEC 设计与 OpenSpec 计划 + 验收语料基线（test262 固定 revision + 全量语料 + 性能门槛）。

### Modified Capabilities

（无：baojs PRD/SPEC 此前为空脚手架，无现有 capability 要修改。）

## Impact

- 受影响代码：`crates/interpreter/src/{compiler,vm,builtins,object,gc,value}.rs`、`crates/bytecode/src/lib.rs`、`crates/harness/src/main.rs`、`crates/interpreter/src/parser/*.rs`。
- 受影响契约：`PRD/`、`SPEC/`（gsc-spec HTML）、`openspec/`。
- 依赖：num-bigint 0.4.6（唯一第三方例外）、ICU4X 2.3 线、Cranelift（P3）。
- 不影响 bao 主树（servo 接入 P5 宪法级另裁）。