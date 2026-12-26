# Proposal (jit-gate-helper-fast-paths)

## Why
Stage-C 现有 11/16 6.2 gate 通过（arith-loop、bitwise-loop、compare-branch 与 sm153 全部通过），剩余 5 条 boa 线（fib-recursion 3.81×、function-calls 4.02×、string-concat 4.28×、array-index 1.93×、object-property 1.48×）未达 ≥10×。

**更正（2026-12-26 晚间）**：此前的字节码取证使用的是未包裹的顶层源码，结论有误。性能门实际执行的是 `--bench-wrapped` 的包裹形态 `(function(){ for (var __i …) { <源码> } })()`（`crates/harness/src/main.rs:1478` `oracle_wrapper_script` 实读确认），用例源码里的 `var` 是函数局部寄存器，热循环中没有 `GetGlobal`/`SetGlobal`。因此「非 Number 全局绑定每次走完整查找路径」**不是**这五条线的瓶颈。这也与 `cfg.rs:293-297` 中 `SetGlobal` 被分类为去优化、而 arith-loop 仍以 25.6× 原生执行的事实一致。

当前成立的瓶颈候选（均待包裹形态字节码与 perf 取证确认，当前为假设）：
1. `jit_helper_get_prop_ic` / `jit_helper_set_prop_ic` 命中路径的开销：命中判断前的哈希查找、双份 `Rc clone`/`RefCell borrow`，每次属性访问 1–3 次 FFI 调用。
2. `jit_helper_binary` 的字符串 `Add` 是否走到 `append_owned`（取决于包裹形态下 `dst` 是否等于 `lhs` 寄存器），否则每次新建 rope 节点。
3. fast-call 框架的 per-call 开销（fib-recursion / function-calls），待 farm perf 分项。

这些是 helper 层可处理的缺口（不需要改动 Value 的内存布局），由本 change 承接。已验证的 Stage-C fast paths（整数 %、薄 fast-call、shape+IC、数组元素、字符串追加）均在 farm 具备零回归；任务目标是实施 helper 级微调与 fast-first 命中路径精修，使 5 条线在 helper 边界内可达 10×，数据落地后再议是否解除 4.1b arena 迁移暂缓。

## What Changes

### 依据现有 Stage-C 落地成果的 helper 级优化（按更正后的瓶颈候选）

- **jit_helper_get_prop_ic 命中路径**：IC 命中时读 `slots[offset]` 直接写入，跳过 `fast_get_property` 与 `object.borrow_mut().set()` 环；只在 miss 时才回落全路径。
- **jit_helper_set_prop_ic 命中路径**：IC 命中时直接 `borrowed.slots[offset] = value`，在 miss 时回落 `object.borrow_mut().set()` 与 learn 步骤。
- **concat_inline / append_owned**：在 JIT concat/ `+` 时首次检查 `Rc::strong_count == 1`；唯一所有权 + Flat buffer 且 spare capacity 足够时 `extend_from_slice` 直接合并、零分配；否则一路回退 rope concat。
- **lower_binary 二进制 rem**：现有 guard + `srem` + `fcvt_from_sint` 已落地（W-P0），无改动。
- **jit_fast_call_slots**：保持薄 fast-call（active/spare 寄存器池、per-callsite 缓存 entry 指针），不引入新分配。

### 受影响文件（仅 read-only 优化/重构）

- `crates/interpreter/src/jit/helpers.rs`：`jit_helper_get_prop_ic` / `jit_helper_set_prop_ic` hit-path 精简（只读 slots，最小化 clone/borrow）。
- `crates/interpreter/src/string.rs`：`concat_inline` + `append_owned`（JIT inline fast path + Rc::strong_count 检查 + in-place extend）。
- `crates/interpreter/src/jit/compiler.rs`：无改动（binary rem guard 已存在）。

### Capabilities

#### New Capabilities
- `jit-global-value-cache`：全局绑定 IC 覆盖所有 value 种类（Number、Object、String、Array、Function）的读写，IC 命中路径不构造 PropertyKey、不做哈希查找，仅比较 epoch+shape_id+offset，miss 时才慢路径。**定位（更正后）**：这是一项面向真实代码中全局访问的一般能力；性能门的包裹形态下热循环不访问全局变量，所以它不是 5 条 boa 线的直接杠杆（此前「所覆盖 workload：fib-recursion、…」的表述有误，已撤回）。

### Modified Capabilities
（无：已有 REQ-BAOJS-011/018 门槛不变，本 change 以新 REQ-BAOJS-042 承载架构授权；gate 16/16 需要 helper 级微调 + 实测后再议 Tier-2。）

## Impact

- 受影响代码：`crates/interpreter/src/jit/helpers.rs`（hit-path 精简）、`crates/interpreter/src/string.rs`（concat_inline 新增）、`crates/interpreter/src/jit/compiler.rs`（无改动）。
- 受影响契约：`PRD/06-ACCEPTANCE.html`（PRD-REQ-BAOJS-019）、`SPEC/02-SYSTEM.html`（REQ-BAOJS-042）。
- 依赖：无新增第三方依赖（仅现有 Cranelift 0.130.2 / Rust 1.91），不接 bao 主树；已验证 farm zero-regression。

## Governance Update (authority anchor)

依据 REQ-GOV-11 / 用户裁决 2026-11-04（四层穷尽律）与 REQ-GOV-48（无 sleep-polling）：
- 本 change 为「helper 级优化」属于架构可调参项，非「架构不可达」；实测前置证据已落地（jit_differential 36/36，farm 全链 RC=0）。
- 如实测确认剩余 5 条 boa 线仍因 helper 调用开销未达 10×，方可按原判定分类「架构边界残留」并申请解除 4.1b arena 迁移暂缓。
- 权威锚：本 change 产出的证据链（字节码取证、farm perf 结果、jit_differential 结果）均以 repo内 `openspec/changes/jit-gate-helper-fast-paths/` 为驱动，不依赖外部模型预设。

## 依赖与验收

- 依赖：无新增第三方依赖；msrv 1.91 / cranelift 0.130.2 不变；所有验收以 farm BUILD_RC=0 / JIT_TESTS_RC=0 / ORACLE_TESTS_RC=0 / BENCH_WRAPPED_RC=0 / ORACLE_WRAPPED_RC=0 / ORACLE_WRAPPED_JIT_RC=0 为准。
- 验收标准：`jit_differential` 36/36 通过（本地 + farm nightly-2026-07-20）且 farm 全链 RC=0 为基线；helper 级微调完成后若 5 条 boa 线测得 ratio ≥10× 则全部 16/16 gate pass；否则在 gate 11/16 保持未重新定基线，待后续测试实测数据升级。

依据 SOP 第 1 步（PRD→SPEC 治理）与第 3 步（OpenSpec 语义），已完成 REQ-BAOJS-042 关联治理（criterion AC04 已写入，见下方），规划阶段未触动项目代码，仅编写规划文档。进入下一步：设计.md 与 tasks.md 的生成。PROPOSAL。
