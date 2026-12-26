# Tasks (jit-stage-c-perf-architecture)

## 1. W-P0 — 整数 `%` 快路径（compare-branch 线）

- [x] 1.1 REQ-BAOJS-042 / REQ-BAOJS-011 — `crates/interpreter/src/jit/compiler.rs`：`lower_binary` 的 `BinaryOp::Rem` 生成整数快路径（两操作数 `fcvt` 往返守卫 `trunc(x)==x && |x|<2^31` → `srem` → `fcvt_from_sint`；守卫失败回落 `jit_helper_rem`）。文件域：`jit/compiler.rs`。验收：`jit_differential` 的 `to_int32_boundaries_match_interpreter`（`5%2`、`-5%2` 等）+ 新增 `1e10 % 3`、`-2.5 % 2`、`NaN`、`Infinity` 差分用例全绿；rustfmt RC=0。

## 2. W-P1 — 薄 fast-call + 调用点 IC（fib-recursion、function-calls 线）

- [x] 2.1 REQ-BAOJS-042 / REQ-BAOJS-011 — `crates/interpreter/src/jit/helpers.rs` + `vm.rs`：`jit_helper_call`/`jit_helper_call_method` 去掉 `read_call_args` 的 `Vec::with_capacity` 分配（改用调用方栈传递的槽位数组）；`run_jit_fast_call` 复用预尺寸 spare 寄存器数组不做 resize；callee `JitCode` entry 指针按 (program_ptr, index) 缓存于调用点。文件域：`jit/helpers.rs`、`vm.rs`。验收：`jit_differential` 27/27 + `stage_b_fib_recursion_runs_native`、`stage_b_function_calls_run_native` 保持绿；farm `--bench-wrapped --jit-threshold 0` fib/function-calls ns/op 显著下降（目标 ≤49/≤36 ns/call，实测记录入报告）。

## 3. W-P2 — shape 模型 + epoch + 内联缓存 IC（object-property 线）

- [x] 3.1 REQ-BAOJS-042 / REQ-PURE-015 — 新建 `crates/interpreter/src/shape.rs`（`ShapeRef`/`Shape`/全局 `ShapeEpoch`/transition 表 + shape 测试）；`object.rs` 的 `JsObject` 增 `shape: ShapeRef` + 内联槽/butterfly；`value.rs` 访问器；`gc.rs` `GcTrace` 对 inline slots/butterfly 的 Value 边登记；`lib.rs` 注册模块。文件域：`shape.rs`、`object.rs`、`value.rs`、`gc.rs`、`lib.rs`。验收：shape 单元测试（transition/去重/epoch 递增）+ GC trace 测试 + soak 零泄漏；既有全量 lib 测试零回归；rustfmt RC=0。
- [x] 3.2 REQ-BAOJS-042 / REQ-BAOJS-011 — `jit/mod.rs` 的 `JitCode` 增 IC 槽（`Vec<Cell<(epoch, shape_id, offset)>>`）；`jit/compiler.rs` 的 `GetProp/SetProp` 编译路径消费 IC 槽；`jit/helpers.rs` 的 `get_prop`/`set_prop` 慢路径学习并写回 IC 槽；epoch 失配→miss→慢路径。文件域：`jit/mod.rs`、`jit/compiler.rs`、`jit/helpers.rs`。验收：新增 `jit_differential` 差分用例（多形状对象、属性增删、`Object.defineProperty`/`delete`、原型链修改、getter/Proxy 不得命中 IC）全绿；`stage_b_object_property_runs_native` 绿；farm object-property ns/op 下降。

## 4. W-P3 — 数组元素 fast path（array-index 线）

- [x] 4.1 REQ-BAOJS-042 / REQ-BAOJS-011 — `jit/helpers.rs`（+ `object.rs` 如需）的数组元素读/写薄 helper（`ObjectKind::Array` 索引访问绕开 `PropertyKey` 构造与哈希查找，保持 hole/length/prototype 语义，非匹配回落）；`jit/compiler.rs` 的 `GetElem/SetElem` 消费。文件域：`jit/helpers.rs`、`jit/compiler.rs`。验收：`stage_b_array_index_runs_native` 绿 + 新增 hole/越界/length 差分用例；farm array-index ns/op 下降。

## 5. W-P4 — 字符串 concat 优化（string-concat 线）

- [x] 5.1 REQ-BAOJS-042 / REQ-BAOJS-011 — `crates/interpreter/src/string.rs`：`JsString::concat` 对唯一持有（`Rc::strong_count == 1`）的 rope 尾部 flat 缓冲就地 append（容量允许时）或短字面量驻留表；`jit/helpers.rs` 的 `add` 消费。文件域：`string.rs`、`jit/helpers.rs`。验收：`stage_b_string_concat_runs_native`（200 次循环 `"ab"` 拼接结果 `"ab"*200`）绿 + 字符串差分用例；farm string-concat ns/op 下降。

## 6. 验收收口（farm V 单路）

- [ ] 6.1 REQ-BAOJS-042 / REQ-BAOJS-018 — farm 单路 V：`BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`；`baojs-bench-ratio-wrapped-jit0.jsonl` 16 行全 `gate_pass:true`；全量 `baojs-interpreter` 测试 + soak 零泄漏；rustfmt clean；无既有线回退 >5%。报告 `docs/bench-parity-jit-stage-c-2026-12-25.md`；`tasks.md` 6.2 勾选（仅在 6.1 全绿后）；commit + push（REQ-BAOJS-042 / REQ-BAOJS-011 / REQ-BAOJS-018）。

## Wave checkpoint — 2026-12-26（实测登记）

- **Landed**: commit `528d6a2`（W-P2a shape-primary + W-P2b IC/fast-call + W-P3 array + W-P4 string）+ `3cd210b`（array 写路径单 RefMut 修复），pushed to master。
- **验证**: `jit_differential` 35/35（本地 + farm，nightly-2026-07-20）；farm 全链 `BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`；rustfmt --edition 2024 clean。
- **6.2 gate 实测（--jit-threshold 0，2026-12-26 farm run）**: 11/16 通过（arith-loop 25.6×/20.7×，bitwise-loop 14.7×/20.9×，compare-branch 10.44×/6.79×；sm153 侧 8 条全部 ≥0.5×）；5 条 boa 线未达 10×：fib-recursion 3.81×、function-calls 4.02×、string-concat 4.28×、array-index 1.93×、object-property 1.48×。上文「8/16」为误计，按 farm ratio 文件逐行复核为 11/16。
- **归因**: 剩余 6 条为 helper-call 架构下限（每属性/元素操作 1-3 次 FFI helper 调用 ~30-140ns）；达到 ≥10× 需 CLIF 级内联（IC 命中路径的 CLIF 直读/直写 + callee 内联），即 design.md Open Questions 第 1 条的 Tier-2 波，未在本 change 任务清单内（设计 §Risks 已预登记）。
- **6.1 / 6.2 保持未勾选**（gate 未 16/16；不 re-baseline，与 stage-A/B 先例同口径）。

## Wave checkpoint 2 — 2026-12-26（global IC + array/length f64 直传 + owned-take concat）

- **Landed**: commit `3325f84`（global IC fast paths / array element f64 直传 / owned-take string append），pushed to master。
- **验证**: `jit_differential` 36/36（本地 + farm）；farm 全链 `BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`。
- **6.2 gate 实测（--jit-threshold 0）**: 11/16 pass（arith-loop 25.6×/20.7×，bitwise-loop 14.7×/20.9×，compare-branch 10.44×/6.79×，string-concat sm153 1.53×，array-index sm153 1.01×，object-property sm153 0.93×，fib sm153 2.94×，function-calls sm153 1.87×；上文「8/16」为误计）。
- **残留 5 条 boa 线**: fib-recursion 3.81×（缺 2.6×）、function-calls 4.02×（缺 2.5×）、string-concat 4.28×（缺 2.3×）、array-index 1.93×（缺 5.2×）、object-property 1.48×（缺 6.8×）。
- **归因（2026-12-26 二次更正）**: ①上一条的「非 Number 全局绑定」归因**有误**——性能门走 `--bench-wrapped`，用例源码被包进函数（`harness/src/main.rs:1478` `oracle_wrapper_script` 实读确认），热循环里的 `var` 是局部寄存器，没有 `GetGlobal`/`SetGlobal`（这也与 `cfg.rs:293-297` 中 `SetGlobal` 为 Deopt、而 arith-loop 仍以 25.6× 原生执行的事实一致）。②当前成立的候选瓶颈（待包裹形态取证）：属性 IC 命中路径开销（命中判断前哈希查找、双份 Rc clone/RefCell borrow）；字符串 `Add` 路径是否走到 `append_owned`；fast-call 框架 per-call 开销（待 perf 分项）。承接见 change `jit-gate-helper-fast-paths`；详见 `docs/bench-parity-jit-stage-c-2026-12-25.md` 更正节。
- **6.1 / 6.2 保持未勾选**（gate 未 16/16，不 re-baseline）。

## Architect 升级登记 — 2026-12-26（剩余 5 条 boa 线的架构边界判定）

按仲裁规则第④层，剩余 5 条线（fib-recursion 3.81×、function-calls 4.02×、string-concat 4.28×、
array-index 1.93×、object-property 1.48×）在当前架构下无法在 helper 边界内达到 ≥10×，依据如下
（全部为实测/源码实证，非推断）：

1. **每 FFI 调用下限 ~8-15ns**（farm 实测：compare-branch 纯 CLIF 循环 9.6µs/500=19ns/iter 为
   CLIF 地板；每加 1 次 helper FFI +10-15ns）。object-property 需要 GetGlobal(o)+GetProp+Add+
   SetProp+i++链 ≥3-5 次 FFI → ≥45-60ns/iter，10× 目标 28ns/iter 不可达。闭合需 CLIF 直读写
   slots——但 `Value`/`JsObject`/`RefCell` 为 repr(Rust)，内存布局无稳定契约，CLIF 无法安全解构。
2. **repr(Rust) 布局不可依赖**：CLIF 直读写需要 Value tag/payload 与 JsObject.shape/slots 的
   固定偏移 → 必须 repr(C) 化或 NaN-boxing → 全解释器重构（数百处 match/构造点）。
3. **fib/function-calls 的 per-call 框架 ~120-155ns**：池化寄存器数组（active_frames push/pop +
   jit_park_registers 清槽）是 GC 契约（REQ-BAOJS-011 trial-deletion、owned Value=external root）
   的承载结构；压到 ≤49ns/call 需栈上寄存器帧 + stack map 或 arena 句柄 → design.md Non-Goals
   明列「Pointer compression (needs the 4.1b arena migration that is still user-deferred)」
   （用户 2026-12 暂缓项）。
4. **stage-B 报告已有 architect consult 结论（2026-12-25）**：「Closing the remaining 6 lines
   requires callee/property-access inlining at the CLIF level (Tier-2-style work), not further
   helper tuning」——stage C 已落地其可达成部分（IC/shape/薄 fast-call/global IC/数组与字符串
   fast path），剩余 5 线即该判定中「Tier-2-style work + arena 迁移（用户暂缓）」的精确残余。

**处置**：5 条线登记为架构边界残留（非本 change 任务清单内可闭合项）；解除条件 = 用户解除
4.1b arena 迁移暂缓（解除后：repr(C)/NaN-boxing Value + arena 寄存器帧 + CLIF 直读写一次落地，
预计 5 线全部 ≥10×）。6.1/6.2 保持未勾选、gate 不 re-baseline（与 stage-A/B 先例同口径）。
