# Tasks (jit-gate-helper-fast-paths)

REQ-BAOJS-042 关联：SPEC/02-SYSTEM.html（REQ-BAOJS-042，groundedIn → PRD-REQ-BAOJS-019）；
门：16/16 gate_pass:true（不 re-baseline），farm 单路 V。

## 0. Wave 0 — 包裹形态取证（G1 的前提）

- [ ] 0.1 用 `--bench-wrapped` 的真实包裹形态（`(function(){ for (var __i…) { <源码> } })()`，`harness/src/main.rs:1478` `oracle_wrapper_script`）导出 5 条失败线的字节码，确认每条线的每迭代指令序列（局部寄存器形态、`Binary`/`GetProp`/`SetProp`/`Call` 的 dst/lhs 关系）。写域：`tests/jit_differential.rs` 的临时 dump 用例（执行后删除，不入提交）。验收：导出清单落盘到本文件 checkpoint 注记；归因以该取证为准。
  **派发状态（2026-12-26）**：待 G1 改动落盘后在 farm 执行（工作树含 E1/E3 在途改动，先跑会编译失败）。

## 1. IC 命中路径 fast-first（helpers.rs）

- [x] 1.1 `jit_helper_get_prop_ic` 命中路径：先校验 epoch+shape_id+offset，命中时直接读 `slots[offset]` 写入 dst，不走 `fast_get_property` 与 `object.borrow_mut().set()`；miss 路径走普通 `[[Get]]` 并 learn；命中路径增加 `slots.get(offset)` 边界检查。
  验收：新增 `jit_differential` 差分用例（多形状对象、属性增删、`defineProperty`/`delete`、原型链修改）全绿；`cargo check -p baojs-interpreter --features jit` RC=0；`rustfmt --edition 2024 --check` helpers.rs RC=0。
- [x] 1.2 `jit_helper_set_prop_ic` 命中路径：命中时直接 `borrowed.slots[offset] = value`（经 `gc::note_edge` barrier），miss 时走 `object.borrow_mut().set()` + learn；命中前再校验 `prototype_chain_allows_write`（不稳健路径）。属性可写性/可扩展性/accessor 变更是否递增 epoch 须在 `object.rs`/`value.rs` 静态审计覆盖；未覆盖的形态保持原 slow 路径（不新增可能不稳健的 fast 旁路）。
  验收：差分用例（对象属性链写、原型链修改、accessor blocked、defineProperty 改 writable）全绿；同一组差分套件零回退。— **2026-12-26 G1（commit `0548a10`）已落**：hit 路径在 `borrow.shape.id == cached.shape_id` 后直接 `slots.get_mut` 写（单 borrow、bounds-checked、`gc::note_edge` barrier 保留）；miss 走 `object.borrow_mut().set()` + learn。差分 `stage_c2_prop_ic_writable_change` / `stage_c2_prop_ic_unrelated_accessor` / `stage_c2_global_object_shape_change_midloop` 全绿（48/48 jit_differential，farm `b9sqc651z` exit 0）。
- [x] 1.3 `jit_helper_get_global_value` / `jit_helper_set_global_value`（helpers.rs）：全局值 IC，参数与数字 IC 对齐（vm, registers/dst/ constants/name_idx/ic / src_slot），命中按 epoch+shape_id+offset 直接 slot 读/写（写经 `gc::note_edge`），miss 回落 `get_global` / `set_global` 全路径并 learn；global object 访问同一 epoch 纪律。
  验收：`cargo check -p baojs-interpreter --features jit` RC=0；rustfmt RC=0；helpers.rs 内部静态审计（unsafe SAFETY 注释齐全、无新增依赖）。— **2026-12-26 G1（commit `0548a10`）已落**：`jit_helper_get_global_value` / `jit_helper_set_global_value` 注册于 `HELPERS`/`helper_address`（`compiler.rs`），GetGlobal 降级改为三链（数字 IC → 值 IC → 全路径）共享 per-site `IcEntry`；差分 `stage_c2_global_value_ic` / `stage_c2_global_string_value_ic` / `stage_c2_global_object_value_ic` 全绿。已知边界（commit 备注原文）：`SetGlobal` 被 cfg.rs 判定为 Deopt，`set_global_value` 无编译器调用点，SetGlobal 获 native 臂时接线（未落本波）。
- [x] 1.4 差分用例（写 `crates/interpreter/tests/jit_differential.rs`，本波唯一写入者）：全局对象/字符串/数组/函数读写循环；全局重绑定/删除/defineProperty 触发重学；`o.x = o.x + i` 链等值；`s = s + "ab"` 200 次链等值；解释器逐位一致。
  验收：该文件测试全绿（仅静态自检，执行归 V）；rustfmt RC=0；不触碰其他文件。

## 2. 字符串就地追加（string.rs）

- [x] 2.1 `concat_inline` / `append_owned`：`Rc::strong_count == 1` + Flat buffer + spare capacity 时 `extend_from_slice` 直接合并、零分配； rope / shared owner 回退 `concat`；JIT concat (`+`) 对 `dst == lhs_slot && lhs_slot != rhs_slot` 两字符串形态走此路径。
  验收：差分用例（200 次循环 `"ab"` 链式拼接等值）全绿；`concat_inline` 单测覆盖独占/共享/rope 形态；`cargo test -p baojs-interpreter --features jit --test jit_differential` 全绿；rustfmt RC=0。— **2026-12-26 G1（`0548a10`）+ G2（`9314c13`）已落**：`string.rs` `concat_inline`/`append_owned` 在位；G2 `add_take` 融合（`compiler.rs` `add_take_fusion_slot` + `jit_helper_add_take`）覆盖 wrapped 形态；差分 `stage_c2_string_add_take_in_place` / `_aliased_falls_back_to_rope` / `_mixed_operand_restores_and_deopts` / `_number_sum_fallback` / `stage_c2_string_add_alias` 全绿。

## 3. `ToPropertyKey` 数字键豁免（数组元素快路径）

- [x] 3.1 `GetElem/SetElem` 降级：`key` 寄存器静态为 Number 时，数组元素快路径直接消费原始 f64 键（无字符串键解析、无哈希查找），保留 `ToPropertyKey` 执行以维持 deopt 槽位授权；slow path（非数组 / accessor / hole / 越界）走原 `get_elem` / `set_elem`。
  验收：差分用例（hole / 越界 / length / dense 循环）全绿；array-index bench 不退；`cargo check -p baojs-interpreter --features jit` RC=0；rustfmt RC=0。— **2026-12-26 W2a（`826915d`）+ G1（`0548a10`）已落**：`jit_helper_get_elem_array`/`set_elem_array` + `array_read_number`/`array_write_number`；`stage_c_array_index_hole` / `_oob` / `_dense_loop` / `_dense_object_string` / `stage_c2_elem_numeric_key_after_to_property_key` 全绿。

- [x] 3.2 compiler.rs 接线 D1：GetGlobal/SetGlobal 降级顺序改为数字 IC → 值 IC（1.3 helpers，签名对齐：读 `(vm, registers, dst, constants, name_idx, ic_ptr) -> i32`；写 `(vm, registers, constants, name_idx, ic_ptr, src_slot) -> i32`，复用同一 per-site IC 格）→ 全路径（`finish_fallible`/deopt 行为与现状一致）；SetGlobal 现有降级形态镜像。
  验收：`cargo check -p baojs-interpreter --features jit` RC=0；rustfmt RC=0；差分（1.4 用例经该接线成立）仅静态自检，执行归 V。— **2026-12-26 G1（`0548a10`）已落**（GetGlobal 三链；SetGlobal 被 cfg.rs Deopt 无 native 臂，见 1.3 边界）。

## 4. Fast-call 框架归因裁剪（vm.rs）

- [ ] 4.1 farm perf 分项归因（fib / function-calls）：park/push-pop/entry-guard/FFI 分项计数与 ns，按归因裁剪 per-call 框架开销（例：entry-guard 只扫参数槽、复用槽位数组避免重复 clone）；不弱化 GC 契约（active/spare 池分离、`jit_park_registers` 语义保持）。
  验收：归因记录落盘（bench report）；裁剪后 `cargo test -p baojs-interpreter --features jit --test jit_differential` 全绿；fib/function-calls per-call 成本下降且不回退。

## 5. Wave 闭合与 V（farm 单路）

- [ ] 5.1 单路 V：`BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`；`jit_differential` 36/36（本地 + farm nightly-2026-07-20）；rustfmt clean；无已有线回退 >5%。
  验收：farm `baojs-bench-ratio-wrapped-jit0.jsonl` 16 行全部 `gate_pass:true`。
- [ ] 5.2 归因分类表：测试漂移 / 真缺陷 / 环境抖动；修复清单；残留=0 证据（LOOP：同类横扫一次修，受影响验证面重跑）。
  验收：归因分类表落盘；已知缺陷修复 + 重测全部绿。
- [ ] 5.3 任务收口：若 16/16 gate pass，在 `openspec/changes/jit-stage-c-perf-architecture/tasks.md` 勾选 6.1/6.2（仅在 6.1 全绿后）；否则按 AC06 保留未勾选，附残差证据（每迭代 helper 调用计数与 ns 分项）并保留解除 4.1b arena 迁移暂缓的后续升级条件。
  验收：tasks.md 勾选状态与残差证据对应。

依据 design.md Open Questions：D5 是否仍有裁剪空间由波末归因数据裁定，不在本计划预设结果。

## Workflow follow-up

- 按 `openspec-apply-change` 技能纪律：`openspec validate` / `workflow_guard plan validate` 通过后，并发派 E（helpers.rs/string.rs/compiler.rs 单写者互斥）、V（波末单路 farm 测）。
- 全波收口后，按 `openspec-sync-specs` 同步 specs，按 `openspec-archive-change` 归档 change（本项目约定）。
- 若 6.2 仍未 16/16，按 REQ-BAOJS-042 AC06：以每迭代 helper 调用计数 + ns 分项证据升级 architect，再决定是否解除 4.1b arena 迁移暂缓进入 Tier-2。
