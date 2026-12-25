# baojs JIT Tier-1/2 performance architecture plan (stage C) — 2026-12-25

**授权锚（user-verbatim）**：用户原话（ts `2026-12-24T23:53:10.740Z`，session `9522b082-65ff-4c49-9add-708c43dbf555`）：
「那当前模型架构允许调整，还有js引擎有很多性能优化技术，v8和jsc都用了很多，我们可以结合我们自己整好调整架构的契机做个完整修复加性能方案」
→ 架构调整（Value/Object/String/GC 布局、JIT 分层）获授权；本方案据此设计。

**关联契约**：REQ-BAOJS-011（Cranelift JIT/tiering）、REQ-BAOJS-018（性能门槛 ≥10×boa ∧ ≥0.5×SM153）、PRD-REQ-BAOJS-013、PRD-REQ-BAOJS-011；上一轮 stage B 报告 `docs/bench-parity-jit-stage-b-2026-12-24.md`（10/16 gate，6 条 boa 线剩架构下限）。

---

## 0. 现状基线（farm 实测，commit fb970a0）

| workload | baojs ns/op | boa oracle | ratio/boa | gate boa ≥10× | sm153 oracle | ratio/sm | gate sm ≥0.5× |
|---|---:|---:|---:|:---:|---:|---:|:---:|
| arith-loop | 1,234.5 | 163,285.4 | 132.3× | ✅ | 113,683.9 | 92.1× | ✅ |
| bitwise-loop | 6,409.1 | 65,907.5 | 10.28× | ✅ | 74,932.0 | 11.69× | ✅ |
| fib-recursion | 2,898,387.8 | 4,135,529.6 | 1.43× | ❌ | 3,965,763.0 | 1.37× | ✅ |
| string-concat | 30,786.5 | 51,420.6 | 1.67× | ❌ | 22,825.6 | 0.74× | ✅ |
| array-index | 191,710.2 | 422,674.3 | 2.20× | ❌ | 184,073.3 | 0.96× | ✅ |
| object-property | 111,773.4 | 123,937.1 | 1.11× | ❌ | 79,666.3 | 0.71× | ✅ |
| function-calls | 101,951.1 | 181,412.8 | 1.78× | ❌ | 161,627.6 | 1.59× | ✅ |
| compare-branch | 23,185.4 | 120,048.3 | 5.18× | ❌ | 73,067.9 | 3.15× | ✅ |

SM153 侧 8/8 全过；boa 侧 2/8 过；6 条剩线为**架构下限**（架构咨询 2026-12-25 只读 LSP 核实）：
- per-fast-call 机制 ~350ns（`read_call_args` Vec 分配、entry guard、active/spare pool push/pop、tier-map);
- 属性/元素访问每次 `PropertyKey::from_string` + `FxHashMap` 查找 + `Rc<RefCell>` borrow（~300ns）;
- string concat 每次 `Rc<StrCell>` malloc（~150ns）;
- `%` 走 libm `fmod`（40–100 cycles）;
- 无 callee 内联 / inline cache / shape（hidden class）。

**预算缺口（每 op/iter 需 ≤）**：fib ≤49ns/call（得 347）、function-calls ≤36ns/call（得 204）、string-concat ≤10-15ns（得 154）、array-index ≤19ns（得 192）、object-property ≤12.4ns（得 223）、compare-branch ≤24ns（得 46，得 2× 加速）。

---

## 1. 设计纪律 阶段 1：复用调研

目标一句话：**让 6 条剩余 gate 线的每条操作降到预算内（≥10× boa 且 ≥0.5× SM153 全 16 线）。**

| 已有实现/机制 | 覆盖目标程度 | 处置 |
|---|---|---|
| baojs 现有 Tier-1 JIT（Cranelift，slot-resident register model，54 helper） | ~60%：数值/位运算已 132×/10.3×；堆访问/调用/字符串未内联 | 🔧 扩展：保留 Tier-1 + 对其热路径加 IC 与内联，建 Tier-2 复用同一反优化框架 |
| V8 技法（Maglev/TurboFan/pointer compression/inline cache） | 方法论参考（非代码） | 只吸收机制（IC 形状检查+偏移、压缩标注），不移植代码（C++/Torque 无 Rust 可复用的开源实现） |
| JSC 技法（DFG/FTL IC profiling、StructureID、butterfly、watchpoints） | 方法论参考 | 同上：吸收 StructureID 形状模型、butterfly 内联槽思路 |
| `cranelift` 0.130.2 已有能力（`Context::compile`、`declare_var`、`band/bor/bxor`、`fcvt_to_sint_sat`、栈槽、私有 `JITModule`） | 已用 | 复用，不升级（MSRV 1.91 钉死 0.130.2，升级 0.131+ 需 MSRV 1.92 违反约束） |
| `bun_*`/`boa_*` 库 | 禁（PRD-REQ-BAOJS-001 禁 BOA 系列库） | 不用 |
| `rustc-hash` FxBuildHasher | 已有 | 复用 |
| `slotmap`/`bumpalo`/`typed-arena` 传依赖 | 需授权（PRD-REQ-BAOJS-015/016/017 逐项授权先例） | 优先自写（已授权无新第三方依赖的方案） |

**结论**：无现成可复用实现能达成目标；需要在自有 Tier-1 上建 Tier-2（IC 驱动内联）与数据结构改造，属「扩展 + 新增」而非重复发明。

## 2. 设计纪律 阶段 2：技法实证核查（引用必查）

| 来源 | 核查 | 前提/限制 | 迁移性 |
|---|---|---|---|
| V8 Pointer Compression blog (v8.dev/blog/pointer-compression) | ✅ 存在，Playwright 抓取成功 | 需 4GB 保留区 + 所有对象在区内；67→31-bit Smi 损失 ~1% Octane；需 double-field unboxing 额外 3% | 对 baojs：Value 当前是 Rust enum（含 Rc 指针+discriminant），指针压缩收益=缓存密度；限制=需 arena（4.1b 延期项）→ **本方案不押注 pointer compression**，留作远期（需 arena 授权） |
| V8 Maglev blog (v8.dev/blog/maglev) | ✅ 存在 | 简单 SSA IR + feedback 驱动的 shape 检查/特化字段读；deopt 元数据与 TurboFan 共享；编译比 Sparkplug 慢 10×、比 TurboFan 快 10× | 对 baojs：Tier-2 用「简单 IR + shape 检查 + 特化字段/元素访问」形态，**不做 TurboFan 级优化**（Cranelift 已提供后端优化 `opt_level=speed`） |
| JSC Speculation blog (webkit.org/blog/10308) | ✅ 存在 | IC = 自改代码位点，缓存 StructureID + 属性偏移（不缓存 butterfly 指针）；watchpoints 保护无法廉价内联检查的假设，失败即 jettison；profile 来自 LLInt/Baseline | 对 baojs：引入**形状 ID（shape id）+ 属性偏移** 的单调内联缓存（2-态/单态+多态）；用「形状世代号（shape epoch）」替代 watchpoint（失败→deopt，无需全局通知） |

**结论**：三条来源均真实存在且经抓取核实；前提条件（4GB 区、arena、jettison 机制）明确，未做跨环境外推；**pointer compression 不在本方案内**（依赖 arena 且收益/成本比不优）。shape+IC+特化访问的模式在 JSC/V8 均实证有效，baojs 用「形状世代号」自建等价于 watchpoint 的失效机制（无全局 watchpoint 基础设施）。

## 3. 设计纪律 阶段 3：架构合规

**架构不变量**（从 CLAUDE.md + SPEC 派生）：
1. **GC 契约**：`Value` 为 Rc trial-deletion（`external = strong - internal`）；JIT 持有 owned Value 即 external root；**禁止 bit-copy Value 不更新引用计数**；所有堆 mutation 必须走 write barrier（`gc::note_*`）。
2. **纯 Rust 无 BOA 库**（PRD-REQ-BAOJS-001）；第三方依赖逐项授权（015/016/017 先例）；**本方案不新增第三方依赖**（仅用现有 `rustc-hash`/Cranelift/nightly std）。
3. **MSRV 1.91 / Cranelift 0.130.2 钉死**（升级被 MSRV 约束阻断）。
4. **语义正确性**：JIT 输出必须与解释器逐位一致（`jit_differential` 全绿）；deopt 可重入；无 fallback/占位。
5. **反指纹**：不引入可探测的 JIT 行为差异。
6. **零回退**：bench 回退 >5% 禁收口；farm 同机基线。
7. **单写者**：`crates/interpreter` 共享写域同时只有一个实现任务。

| 方案组件 | 合规判定 | 处置 |
|---|---|---|
| A. Shape（hidden class）模型 + 属性偏移表 | ⚠️ 改变属性存储数据布局（Object 结构）→ 需实测无回归 | 设计为 `JsObject` 新增 `shape: ShapeRef` + 内联槽/butterfly 双读（保留 FxHashMap 作 slow path）；默认只读访问走 shape 快路径；`#[cfg]`-free 无 feature 门，靠测试+soak 实测；farm 全量回归 |
| B. 单调内联缓存（IC）挂 JitCode（shape epoch + 形状 ID + 偏移） | ✅ 执行预算内（不改语义） | 可落：缓存 miss → 回 helper；失效靠 shape epoch 比较（失败→deopt 慢路径→重学习） |
| C. 元素访问特化（数组 backing store 直接索引） | ⚠️ JIT 直接读 `Vec<Option<Value>>` 内部需 unsafe 指针 + GC 安全 | 仅当 `ObjectKind::Array` 且无 hole 变化时走安全间接（经 helper 读 pointer，或元素存储改为连续 `Vec<Value>` + sentinel）；**GcHandle 未迁移前**：特化只做「读长度+边界检查+读元素 clone」经一个薄 helper，或引入 `ArrayElementsRef` 稳定缓冲 |
| D. callee 内联 / 直接调用（去掉 per-call Vec 分配 + tier-map + pool push/pop） | ✅ 语义可等价（复用已有 `run_jit_fast_call` 逻辑，改为栈上数组 + 精简单态调用） | 可落：`Call` 内联点用 `jit_fast_call` 的薄版（无 `Vec` 分配：`args_ptr` 直接指局部栈帧数组）+ 固定的 `JitCode` 直接指针（per-callsite 缓存） |
| E. `%` 整数 fast path（fcvt 往返守卫 + srem + icmp） | ✅ 无损（守卫失败回落 helper） | 可落（设计 §8 已有，未做） |
| F. flat-string / string interning（concat 免每次 Rc malloc） | ⚠️ 改变 JsString 内部（rope→更优） | JsString 已是 rope（stage B）；可加「字符串驻留表（短串）+ concat 缓冲复用」；需 GC 强边登记一致 |
| G. Tier-2 OSR / 循环内重编译 | ⚠️ 大改（新 tier） | 可作为后续阶段（需先 A/B/D/E）；本波先做 A/B/D/E/F |
| H. pointer compression | ❌ 依赖 arena（4.1b 延期项，用户未授权 arena）+ Smi 限制 | 不做 |

**结论**：A/B/C/D/E/F 合规（A/C/F 属「改变运行时分布→需实测」：farm 全量 V + bench 零回退门）；G 后续；H 不做（arena 前提 + 未授权）。

---

## 4. 方案本体（stage C：完整修复 + 性能）

### 4.1 完整修复（正确性 + 已登记缺陷）

1. **基类修复（既有 known）**：
   - `jit_differential` 已 27/27、lib 542/542 绿 → 本轮无已知缺陷；
   - 修正 **`helpers.rs` `read_call_args` 的 Vec 分配**（改栈上 `[Value; N]` 或复用）——属 §4.2 D 的一部分；
   - `jal` on `add_checked`? — 无。
   - **stage-B 遗留**：`compile_inner` 错误路径清理（`self.context.func.clear()` + `func_ctx` 重置已落）、`emit_flush` 的 `TypeOfTag` 开销、`lower_to_int32` 仅位运算（已落）。
2. **语义正确性加固**：
   - 为 A（shape）与 B（IC）新增 `jit_differential` 用例：多形状对象、属性增删、原型链修改、`Object.defineProperty`/`delete`、数组 hole、字符串拼接链。
   - `jit_shape_epoch` 失效：任何 shape 变更（add/delete/defineProperty/防扩展/原型改写/元素长度变化）→ epoch++ → 所有 IC 自动 miss（安全，无 watchpoint 基础设施依赖）。
3. **GC 边界**：shape 对象、内联槽、butterfly 均为 GC 节点/边，`GcTrace` 登记（trial-deletion 计数必须正确，否则 external 误判→UAF/泄漏）；新增 shape/butterfly trace 测试 + soak。

### 4.2 性能（6 条剩余 gate 线逐条对账）

| 线 | 需 ≤ | 现 | 手段 | 预计 |
|---|---:|---:|---|---|
| fib-recursion | 49ns/call | 347ns | **D（无 Vec 分配的 fast-call + 直接 code 指针缓存）+ B（GetGlobal IC：functions global 形状单态缓存）**；fib 每 call 2× GetGlobal（全局函数）+ 1× Call | GetGlobal IC 命中 ~5ns；fast-call 薄版 ~30-50ns → ~60-80ns/call（可能只到 1.5-2× 预算）→ 若不足，**G（内联 fib 自身递归调用？）/ OSR** 后续；先做 D 观察 |
| function-calls | 36ns/call | 204ns | D（薄 fast-call）+ B（Call IC） | 同 fib |
| string-concat | 10-15ns | 154ns | **F（concat 复用/驻留）**；`add` helper 的 rope 分配可改为：左右短平串时直接 `Vec::with_capacity` 复用 tail buffer 的「rope 链尾部 buffer 就地 append」——**静态单写者**；或对 `"ab"` 反复 concat 的典型 loop 用「rope 节点池」 | 需实测；rope 已有 O(1) 节点，字面量 15ns 分配器下限约 40ns → 驻留+tail append 可 ~30-50ns |
| array-index | 19ns | 192ns | **C（数组元素特化）+ B（GetElem IC）**：`ObjectKind::Array(Vec<Option<Value>>)` 的索引读经薄 helper 或内联边界检查 + 元素值 clone | 目标 ~20-30ns |
| object-property | 12.4ns | 223ns | **A（shape 偏移）+ B（IC）**：IC 缓存 (shape_id, offset)；命中→直接读内联槽/butterfly | 目标 ~10-15ns |
| compare-branch | 24ns | 46ns | **E（`%` 整数 fast path）**：`fcvt` 往返守卫 + `srem` vs libm `fmod`；2× rem/iter + 分支 | 目标 ~20-30ns（2× 改进） |

**优先级**（单位工作闭合最多 gate 线）：
- P0 **D**（薄 fast-call + 直接 code 指针）：闭合 fib/function-calls（2 线），对全部 call 路径有益；
- P0 **E**（整数 rem）：闭合 compare-branch（1 线，最接近门槛）；
- P1 **B+A**（shape + IC）：object-property（1 线） + 加速 array-index GetElem + GetGlobal；
- P1 **C**（数组特化）：array-index（1 线）；
- P1 **F**（字符串 concat 优化）：string-concat（1 线）。

### 4.3 数据模型（架构调整）

**A. Shape（hidden class）**（`crates/interpreter/src/shape.rs` 新模块；`object.rs` 接入）：
- `ShapeRef = Rc<Shape>`；`Shape { id: u32, parent: Option<ShapeRef>, keys: Vec<ShapeKey>, offsets: FxHashMap<PropertyKey, usize>, inline_count: u32, ... }`；
- `JsObject` 新增 `shape: ShapeRef` + `inline_slots: SmallVec<[Value; 4]>`（内联槽；溢出→butterfly `Vec<Value>`）；
- 全局 `ShapeEpoch: AtomicU32`（任何 shape 结构变化/原型变更/defineProperty/delete/扩展性变化 ++）；
- 旧 `properties: FxHashMap` 保留为 slow path（dictionary 对象/transition 失败回退）；
- **GC**：shape 持有 parent/keys（无 Value 边，仅结构），inline_slots/butterfly 的 Value 边经 `note_edge` 登记。

**B. IC（单调内联缓存）**：
- `JitCode` 增 `ic_slots: Vec<Cell<(u32 /*epoch*/, u32 /*shape_id*/, u32 /*offset*/)>>`（每 JitCode 一份可变缓存；`Cell`/`AtomicU32` 无需锁，单线程 JS 执行）;
- 编译 `GetProp/SetProp` 时分配 IC 槽；native 读 epoch 比较 + shape_id 比较：
  - 命中 → 直接按 offset 读 inline_slot / butterfly（值 clone 语义需 helper/写屏障）;
  - 未命中 → 回 helper（慢路径）→ helper 学习并写回 IC 槽（shape_id+offset+epoch）;
- epoch 失配 → helper 慢路径（重新学习）;
- **不缓存对象指针**（JSC 同理）。

**C. 数组特化**：
- `ObjectKind::Array(Vec<Option<Value>>)` 保持；特化路径用「helper 返回元素指针 + 长度」或「native 内联边界检查 + `jit_helper_array_get/set_fast`」；首步可用薄 helper（去 PropertyKey/FxHashMap）而非 unsafe 指针，先测收益。

**D. 薄 fast-call**：
- `read_call_args` 去 `Vec::with_capacity`：直接传 `args_ptr` 给 `run_jit_fast_call` 用栈数组；
- `active_frames` 池改为 `[Value; N]` 复用不 push/pop 整个 Vec（或 `active_frames` 改 `Vec<Box<[Value]>>` 预分配 + 不 resize）；
- callee `JitCode` 指针直接缓存进调用点（`ic_call` 槽：program_ptr + index → JitCode entry ptr）。

**E. 整数 rem**：`lower_rem` 生成 `fcvt` 往返守卫（`trunc(x)==x` 且 `|x|<2^31`）→ `srem`；否→helper `rem`。

**F. 字符串**：`JsString::concat` 对「left 为 rope 且其右叶是 flat 且可扩展」做 tail-append 就地（需 RC 唯一性检查 `Rc::strong_count==1` 才可改）；或短串驻留表（`FxHashMap<&'static [u16], JsString>` 静态池有限）。

### 4.4 文件域 / DAG

- **W1（数据模型）**：`shape.rs`（新）+ `object.rs` + `value.rs`（JsObject shape 字段/inline 槽/butterfly）+ `gc.rs`（shape trace）。单写者。
- **W2（JIT IC + 薄 fast-call）**：`jit/compiler.rs`、`jit/helpers.rs`、`jit/mod.rs`、`vm.rs`（fast-call 薄版 + JitCode ic_slots）。依赖 W1（shape API）。
- **W3（数组特化 + rem + string）**：`jit/compiler.rs`（rem 已在 compiler 里；lower_rem、array 特化）+ `jit/helpers.rs` + `string.rs`。
- **W4（测试/验收）**：`tests/jit_differential.rs` 新增用例；farm V。
- W2/W3 写域重叠（`compiler.rs`/`helpers.rs`）→ 串行或由同一 E 承担。W1 先。

### 4.5 验收（合同不变）

- `jit_differential` 全绿 + 全量 lib/harness 测试;
- farm parity: 16 行 ratio 全 `gate_pass:true`（`--jit-threshold 0`）— 不 re-baseline、不降门槛;
- rustfmt `--edition 2024 --check` clean;
- soak 零泄漏（shape/butterfly/IC 无增长）;
- 零回退 >5%（farm 同机基线）。

---

## 5. 风险与停止条件

- **A（shape）为最大改动**：回退方案=保持 FxHashMap 为唯一真源，shape 仅作 IC 缓存键（shape_id 由 properties 结构哈希派生，不存独立布局）→ 降级为「B 无 A」仍可做 IC（缓存 shape_id+offset 需从 hashmap 取 offset，仅省查找）。
- **C（unsafe 指针）**：先走安全薄 helper，收益不足才升级 unsafe 指针（需 GC 安全论证）。
- **F（字符串 tail-append）**：`Rc::strong_count` 检查非原子（单线程安全）；需防多引用改坏别人。
- **时间预算**：W1+W2+W3 单月级；按 farm 每波实测决定下一项。

## 6. 需要用户裁决的点

- 是否接受「先 D+E（快速 2 线），再 A+B+C+F」的顺序（先低成本高把握，后大改）？
- A（shape 模型）改变对象内存布局，是否接受回退到「B-only（IC 缓存于 FxHashMap 查找之外）」方案若 A 实测无显著收益？
- （不涉及新第三方依赖；无需依赖授权。）
