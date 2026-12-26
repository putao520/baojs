# Design (jit-gate-helper-fast-paths)

## Context

REQ-BAOJS-042 已授权 shape/IC/fast-call/数组/字符串快路径（AC01），门为目标 16/16（AC02），既有
jit_differential 差分（AC03）。已落地（commit 528d6a2、3cd210b、3325f84）和实测：
- `jit_differential` 36/36（本地 + farm nightly-2026-07-20）
- farm 全链 `BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0
  ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`
- 6.2 gate 11/16 通过（`baojs-bench-ratio-wrapped-jit0.jsonl`），残留 5 条 boa 线（fib-recursion
  3.81×、function-calls 4.02×、string-concat 4.27×、array-index 1.93×、object-property 1.48×）

See proposal.md — Why; specs/jit-global-value-cache/spec.md — 行为契约。

## Goals / Non-Goals

**Goals**
- 在不解除 4.1b arena 迁移暂缓的前提下，把剩余 5 条 boa 线推到实测最大（目标 ≥10×；
  helper 边界内可达即闭合，不可达即按 AC06 证据纪律升级）。
- 保持语义精确：新增 `jit_differential` 差分用例（全局值缓存、IC fast-first 命中、字符串就
  地追加），farm 回归零回退（>5% 禁收口）。

**Non-Goals**
- Pointer compression / NaN-boxing Value 重构（仍需解除 4.1b arena 迁移暂缓）。
- TurboFan 级优化 IR；Tier-2 OSR 重编译（后续波）。
- 变更 bench methodology / oracle 门槛；变更 GC 契约（Rc trial-deletion 不动）。

## Decisions

### D1. Global value IC（`get_global_value` / `set_global_value` helper）
全局绑定 IC 扩展到所有 value 种类（Number、Object、String、Array、Function）的读与写：
- CLIF 降级顺序：现有数字 IC（`get_global_number` / `set_global_number`，f64 直读/直写）优先；
  其次 value IC（`get_global_value` / `set_global_value`，slot 读写 + write barrier）；
  最后回落 `get_global` / `set_global` 全路径。
- 语义真源：全局绑定=全局对象的普通 data property；epoch+shape_id+slot offset 的保护与
  属性 IC 完全一致；读返回 slot 值（Rc 共享），写经 `gc::note_edge` barrier。
- 备选：CLIF 直读写全局 slots——拒绝：`Value` 为 `repr(Rust)`，布局无稳定契约。
- ECMA-262 锚：`§10.2.x` CreateGlobalVarBinding / `§8.6.x` object internal methods（普通
  `[[Get]]` / `[[Set]]`），`test262` 对全局重绑定 / `delete` / `defineProperty` 的语义矩阵。
- **定位更正（2026-12-26 晚间）**：性能门的包裹形态（`oracle_wrapper_script`，`harness/src/main.rs:1478`）
  下热循环的变量是局部寄存器，不访问全局；`SetGlobal` 在 `cfg.rs:293-297` 中分类为去优化，
  本波不改（无全路径 `set_global` helper、不改 `ic_count` 过滤、不改 `cfg.rs`）。
  D1 是面向真实代码全局访问的一般能力，**不是 5 条 boa 线的直接杠杆**；gate 相关的候选项
  是 D2 / D4 / D5（待包裹形态取证确认）。

### D2. IC fast-first 命中路径
属性/全局 IC 重构为「先校验缓存条目再访问槽位」：
- `get_prop_ic` / `set_prop_ic` 命中（epoch+shape_id 匹配且 offset 有效）时读/写
  `slots[offset]` 直接命中，**零 PropertyKey 构造、零哈希查找、最小化 Rc clone/RefCell borrow**；
  miss 时走全路径（原逻辑）并 learn。
- `PropertyKey::from_string` 仅在 miss 路径执行。
- 声明式安全性：`Cell<IcEntry>` 在单线程 baojs 执行域内有效（现有 D3 先例），无新增 unsafe。

### D3. `ToPropertyKey` 数字键的字符串物化豁免（数组元素快路径不阻塞）
`GetElem/SetElem` 的 key 寄存器由 `ToPropertyKey(src)` 定义、且 `src` 静态为 Number 时：
- 保留 `ToPropertyKey` 执行（保持 deopt 回退时槽位授权内容不变），但元素快路径直接消费原始
  Number 键（f64 直传到 `array_read_number` / `array_write_number`），跳过字符串键解析；
  slow path（非数组、accessor、hole 等）仍走原 `get_elem` / `set_elem`。
- 备选：跳过 ToPropertyKey 执行本身——拒绝：deopt 回退解释器时期望槽位内容为字符串键。
- ECMA-262 锚：`§7.1.4.1` ToPropertyKey 的 canonical Numeric Index String（数组索引）。

### D4. `binary` helper 的字符串就地追加
`jit_helper_binary` 对 `Add` 且 `dst == lhs_slot && lhs_slot != rhs_slot`、两操作数为
`Value::String` 的形态：取出左值（`mem::replace` 为 `Value::Undefined`），经 `append_owned`
就地追加（`Rc::strong_count == 1` 时 `extend_from_slice` 零分配），写回 dst。
GC 安全：取出的 `Value` 在 helper 内为 owned local（external root），槽位临时持有 Undefined
（合法 owned Value）；helper 内无 GC 触发点。其他形态（含 `dst != lhs_slot`）回落 rope concat。

### D5. Fast-call 框架按实测归因裁剪
先取证（farm perf record / 计数插桩，fib 与 function-calls 用例）把 ~120-155ns/call 分项
到 park/push-pop/entry-guard/FFI；按归因落地裁剪（例：entry-guard 只扫参数槽、复用槽位数组
避免重复 clone）。不弱化 GC 契约（active/spare 池分离、`jit_park_registers` 语义保持）。

## Risks / Trade-offs

- [全局值 IC 的 stale read] → 单调 epoch：属性增删/defineProperty/原型变更递增 epoch，miss 重学；
  差分用例覆盖重绑定/删除/defineProperty。
- [fast-first 命中路径未覆盖槽位越界] → 命中路径增加 `slots.get(offset)` 边界检查（非 panic）。
- [D4 `mem::replace` 与 rhs 别名] → `lhs_slot != rhs_slot` 守卫 + helper 内无 GC 触发；
  `jit_differential` 链式拼接差分（200 次循环等值）。
- [既有 11/16 通过线回退] → farm bench zero-regression（>5% 禁收口），W 结束单路 V。
- [D5 归因发现无显著裁剪空间] → 以数据为准，不强改；gate 残差按 AC06 升级。

## Migration Plan

1. Wave G1：D1 + D2（helpers.rs / compiler.rs 单写者）；farm 单路 V（differential + bench gate）。
2. Wave G2：D3 + D4（同写域追加，串行）；farm 单路 V。
3. Wave G3：D5（vm.rs 域，串行——vm.rs 与 helpers/compiler 共享写域）；farm 单路 V。
4. 每波结束更新 tasks.md checkpoint；全部波闭合后按 6.1/6.2 勾选纪律收口。

## Open Questions

- **包裹形态取证（本波首要待办）**：性能门实际执行的脚本是 `oracle_wrapper_script` 的包裹形态，
  其字节码（局部寄存器 + `Binary`/`GetProp`/`SetProp`/`Call` 的具体寄存器形态）尚未导出。
  D2 / D4 / D5 的收益估计都要以该取证为前提；在取证完成前，三项均为假设。
- D5 perf 归因若显示 per-call 成本主体在 callee 自身执行（非框架），裁剪上限按数据重估。
- 若 Wave G1+G2+G3 全部落地后仍有线未达 10×：按 AC06 证据纪律登记「架构边界残留」并申请
  解除 4.1b arena 迁移暂缓。
