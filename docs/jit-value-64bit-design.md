# baojs JIT Stage C — Value 64-bit 表示设计预研（W1.1 前置，只读设计）

**状态**: 设计预研（research only）。不修改 value.rs / gc.rs / object.rs / shape.rs / vm.rs / jit/*，不跑 cargo。
**日期**: 2026-12-26
**契约锚**: `openspec/changes/jit-stage-c3-clif-inline/design.md` D1（Value 固定 64 位 + GC 句柄替代 Rc 跨帧克隆，帧作为根整体登记）；`openspec/changes/jit-stage-c3-clif-inline/tasks.md` 1.1；`crates/interpreter/src/value/layout.rs`（W1.0 已落，`#[repr(C, u8)]`、TAG_OFFSET=0、PAYLOAD_OFFSET=8、VALUE_SIZE=24、TAG_* 0..9）。

---

## 1. 现状盘点：Value enum 与所有权分布

### 1.1 Value enum（value.rs:632-647，1443 行）

```rust
#[derive(Clone)]
#[repr(C, u8)]            // W1.0 已加（commit 7bc21b7）
pub enum Value {
    Undefined,            // TAG_UNDEFINED = 0
    Null,                 // TAG_NULL = 1
    Boolean(bool),        // TAG_BOOLEAN = 2
    Number(f64),          // TAG_NUMBER = 3
    BigInt(BigIntRef),    // TAG_BIGINT = 4   = Rc<num_bigint::BigInt>
    Symbol(JsSymbol),     // TAG_SYMBOL = 5    { id: u64, description: Option<JsString> }
    String(JsString),     // TAG_STRING = 6    JsString(Rc<StrCell>)
    Object(ObjectRef),    // TAG_OBJECT = 7    Rc<RefCell<JsObject>>
    WeakObject(WeakObjectRef), // TAG_WEAK_OBJECT = 8  Weak<RefCell<JsObject>>
    Function(FunctionRef),// TAG_FUNCTION = 9  Rc<JsFunction>
}
```

W1.0 实测布局（value/layout.rs）：`VALUE_SIZE = 24`、`VALUE_ALIGN = 8`、`TAG_OFFSET = 0`、`PAYLOAD_OFFSET = 8`。
10 个变体按声明顺序 tag 0..9。`Value` 当前就是「1 字节 tag + 8 字节对齐后 16 字节 payload union」的 24 字节 C 枚举——**不是 64 位**。CLIF 现在能按常量偏移读 tag/payload，但每个堆值仍然是 `Rc` 指针（复制即 `Rc::clone`，销毁即 `Rc::drop`），所以寄存器数组仍不能位拷贝。

### 1.2 所有 Rc 所有权的引用类型

| 类型 | 定义 | 底层 | 当前语义 |
|---|---|---|---|
| `ObjectRef` | object.rs:406 | `Rc<RefCell<JsObject>>` | 唯一对象堆对象；强引用计数的 clone 遍布 builtins/vm/intl |
| `FunctionRef` | value.rs:32 | `Rc<JsFunction>` | 函数对象（内部含多个 `RefCell<PropertyMap<Value>>` 等） |
| `BigIntRef` | value.rs:37 | `Rc<num_bigint::BigInt>` | BigInt 原始值（leaf） |
| `WeakObjectRef` | value.rs:38 | `Weak<RefCell<JsObject>>` | `$262.global` / generator owner / promise owner 的弱引用 |
| `BindingCellRef` | value.rs:56 | `Rc<RefCell<BindingCell>>` | 闭包捕获变量 / mapped arguments 的共享 cell（GC Node 第三类） |
| `ShapeRef` | shape.rs:28 | `Rc<Shape>` | 隐藏类描述（node 树 + transitions） |
| `JsString` | string.rs:28 | `Rc<StrCell>` | 字符串（Flat/Rope，leaf 值） |
| `WeakKey` | object.rs:253 | `Weak<...>`（Object/Function 两臂） | WeakMap/WeakSet/WeakRef 的弱键 |

### 1.3 Rc 引用计数站点数量（按文件分布）

统计口径：全 `crates/interpreter/src` 的 `.rs` 文件（`value.rs` 等 7 个核心文件单列，`jit/`、`compiler/`、`intl/`、`modules/`、`parser/`、`regexp/` 为子目录聚合）。

| 文件 | 行数 | `Rc::new` | `Rc::clone` | `Rc::as_ptr` | `Rc::ptr_eq` | `Rc::strong_count` | `Rc::get_mut` | `Rc::downgrade` | `Weak::as_ptr` | `.upgrade()` | `Weak<>` 类型 | `RefCell<>` 类型 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `value.rs` | 1443 | 6 | 0 | 1 | 5 | 0 | 0 | 0 | 0 | 10 | 1 | 9 |
| `gc.rs` | 1521 | 2 | 0 | 8 | 0 | 0 | 0 | 22 | 3 | 4 | 13 | 10 |
| `object.rs` | 1365 | 6 | 0 | 2 | 2 | 0 | 0 | 3 | 2 | 4 | 2 | 2 |
| `shape.rs` | 251 | 0 | 0 | 0 | 6 | 0 | 0 | 0 | 0 | 2 | 1 | 4 |
| `vm.rs` | 9602 | 27 | 2 | 1 | 12 | 0 | 0 | 19 | 0 | 29 | 7 | 13 |
| `builtins.rs` | 17528 | 6 | 1 | 1 | 2 | 0 | 0 | 4 | 0 | 34 | 2 | 7 |
| `string.rs` | 235 | 5 | 0 | 0 | 1 | 1 | 2 | 0 | 0 | 0 | 0 | 0 |
| `promise.rs` | 1145 | 1 | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 2 | 0 | 1 |
| `lib.rs` | 1111 | 3 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 4 |
| `jit/*` (7 文件) | 9307 | 5 | 3 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 2 |
| `compiler/*` (10 文件) | 10490 | 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| `intl/*` (45 文件) | 236652 | 2 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 13 |
| `modules/*` | 1914 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `parser/*` | 9904 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `regexp/*` | 661 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

合计（核心 5 文件 + builtins，占全树绝大多数 Rc 站点）：`Rc::new` 54、`Rc::downgrade` 48、`.upgrade()` 83、`Rc::ptr_eq` 27、`Rc::as_ptr` 13、`Weak::as_ptr` 5。
注：`.clone()` 调用 1121+ 处（builtins 364 / vm 294 / gc 40 / object 31 / jit/helpers 32），其中大多数是 `Value::clone` 或 `Rc<…>::clone`——这就是 W1.1 D1 要消除的「跨帧 Rc 引用计数克隆税」。

### 1.4 类型引用面（迁移影响半径）

| 类型 | 全树引用数 | 主要分布（top 5） |
|---|---:|---|
| `Value::Variant` 模式 token | 2362 | builtins 1061、vm 491、jit/* 347、intl 276、value 16 |
| `ObjectRef` | 264 | builtins 75、vm 60、intl/js_install 45、object 29、gc 9 |
| `FunctionRef` | 60 | vm 19、value 18、gc 9、builtins 5、intl/js_install 3 |
| `BindingCellRef` | 69 | vm 25、gc 11、jit/helpers 11、modules/linker 8、value 5 |
| `WeakObject` 变体 token | 125 | builtins 48、vm 40、value 20、value/layout 5、intl 5 |
| `BigIntRef` | 9 | value 3、vm 3、value/layout 2、builtins 1、gc 0 |
| `JsString` | 321 | builtins 100、intl 94、vm 34、jit 29、value 22 |
| `JsSymbol` | 64 | builtins 44、vm 11、intl 10、value 9 |
| `ShapeRef` | 9 | shape 8、object 1 |

---

## 2. 候选 64 位表示方案与 GC 句柄布局

### 2.1 方案 A：NaN-boxing（V8/JSC 风格）

**形态**：`Value(u64)`。Number 直接用 IEEE-754 f64 位模式存；其余类型用 quiet NaN 空间编码（如 `0xFFF8_0000_0000_0000` 以上为指针/标签 payload），按「高 16 位 NaN 签名 + 48 位 payload」编码。

**可行性前提（实测本机/目标平台）**：
- 本机 x86_64 CPU 无 `la57` 标志（`/proc/cpuinfo` 查得 flags 无 la57），**用户空间虚拟地址 48 位有效（高 16 位恒 0）**；48 位 payload 可完整容纳用户态指针。但这是**平台假设**：若目标宿主启用 5-level paging（la57），48 位截断会丢高位，必须退回「句柄索引+代」而非裸指针。
- 若值改为 GC 句柄（index+generation），则不需要 48 位指针——**句柄比指针更适配 NaN-boxing**：48 位 payload 可放 `(index: 32 位 << 16) | generation: 16 位` 之类打包（或 40/8、36/12 权衡）。

**优点**：
- 值位宽 8 字节，寄存器数组密度翻倍（当前 24 字节 → 8 字节，缓存行装 8 个值），CLIF 直接 `i64` 寄存器传递，无 16 字节 payload 偏移；
- Number 无装箱（f64 直接存），算术内联的「unbox/box」成本归零；
- 与 Cranelift f64/i64 体系天然对接（`fcvt`/`bitcast` 单指令）。

**缺点 / 风险**：
- 当前 `repr(C, u8)` 布局（W1.0 刚落地，tag=0/payload=8/size=24）被**整体废弃**——W1.0 的 layout 常量与 `value::layout` 测试要换成 NaN-box 编码常量（tag 改高位掩码，payload 改低 48 位）；W1.0 成果的价值变成「过渡期的 W2.1-lite 载体」；
- NaN 规范化问题：ECMAScript `Number` 需支持任意 NaN payload 透传（`NaN` 位模式）——NaN-boxing 引擎必须把「非 canonical NaN」规范化，避免与标签空间冲突；当前 `number::to_string`/`same_value` 等 27 处 Number 访问点要核对；
- 48 位 payload 必须能放下「指针」或「句柄」——若选句柄（index+generation）则 48 位足够（32+16 或 28+20）；
- `Value` 的 `Debug`/`PartialEq`/`strict_equals`/`same_value` 等 (~500 行) 从 `match` 改写为位判别 helper（`is_number()`/`as_object_handle()`），调用点 2362 处 `Value::Variant` pattern 全部需要改成访问器或常量模式（Rust 不能对 `u64` 做 enum pattern）；
- 48-bit 指针假设不适用于 5 级页表平台（la57）。

### 2.2 方案 B：Tag+Payload 64-bit（8-bit tag + 56-bit payload）

**形态**：`#[repr(C)] pub struct Value { tag: u8, payload: [u8; 7] }` 或 `struct Value { tag: Tag, payload: u64 }`（tag 占独立字节）。如果采用「打包到 8 字节」：高 8 位 tag + 低 56 位 payload（f64 需要 64 位——**这要求 Number 不打包 f64 全位**，或把 f64 放独立变体但 Value 大小 16 字节）。

关键约束：**f64 需要完整 64 位**。所以「8 位 tag + 56 位 payload 的 8 字节 Value」不可能同时无损存 f64。三种折中：
1. **16 字节 `Value`（tag 8 位 + payload 64 位 union）**：`#[repr(C)] struct Value { tag: u8, payload: Payload }`，`Payload` 是 `f64`/`GcHandle`/`u64` 的 union；大小 16 字节（tag 占 1 字节 + 7 字节 padding + 8 字节 payload，或 tag 与 payload 共用 8 字节时的 16 字节对齐）。相对当前 24 字节省 1/3，但 f64 独立无 NaN 冲突；
2. **NaN-boxing 覆盖 Number**（= 方案 A）：Number 不占 tag，其余用 48 位 payload——只有这一个 8 字节方案能装 f64；
3. **`Value` = `enum` 保持 `#[repr(C, u8)]` 但 payload 改为 `GcHandle { index: u32, generation: u32 }`**（8 字节）：大小正好 16 字节（tag 1 字节 + 3 padding + 4+4 句柄），比 24 字节小 1/3。

**评估**：若 W1.1 最终选「句柄索引+代」，**方案 B3（16 字节 repr(C,u8) + GcHandle payload）**可以复用现有 `#[repr(C, u8)]` 骨架与 `value::layout` 基础设施（TAG_OFFSET=0、PAYLOAD_OFFSET=8 保留，只是 payload 语义从「Rc 指针」变成「index+generation」）；若要求 8 字节密度和纯 f64 无装箱，只有 **方案 A（NaN-boxing）** 成立。

### 2.4a microbenchmark 载体（已落盘，E9 2026-12-27）

`eval/poc/value-layout-bench/`（standalone crate，mirroring `bao/eval/poc/*` convention；零依赖 baojs interpreter crate，`[workspace]` 独立）：
- `src/lib.rs`：`GcHandle{index:u32,generation:u32}`；Candidate A `ValueA(u64)` NaN-box（prefix bits 63..52=0xFFF，4-bit tag bits 48..51，payload 48B = index u32 + generation u16）；Candidate B3 `ValueB3` 16B `#[repr(C,u8)]` enum（payload 16B：GcHandle）；`ValRep` trait + 3 workloads + measurement（N=0 floor min-of-5、warmup 5、3-run median）。
- `benches/{arith_loop,object_prop,string_concat}.rs`（harness=false）：各自 3-run median ns/op + per-run JSON 行，印出 A/B3 两个候选。
- `cargo bench --manifest-path eval/poc/value-layout-bench/Cargo.toml`（由 farm 执行；E 不禁 cargo 本机也禁止）。
- 工作方式：`arith_loop`(1e6 iters, ~1/7 alloc)、`object_prop`(5e5)、`string_concat`(2e5, ~1/3 alloc)。
- 输出 schema `baojs-value-layout-bench-v1`，可直接喂给 design §2.4 的选型表。

#### 2.4a microbenchmark 结果（farm 2026-12-27，commit c67f10c refined）

| workload | candidate A NaN-box 8B | candidate B3 16B `repr(C,u8)`+GcHandle | 方向 |
|----------|------------------------|----------------------------------------|------|
| arith-loop (1e6 iters, 4096-slot register array, L1 miss) | [4,4,4] → 4 ns/op | [6,6,5] → 6 ns/op | A 快 ~33% |
| object-property (5e5 iters, read+write+tag accumulate) | [3,3,3] → 3 ns/op | [3,3,4] → 3 ns/op | 持平 |
| string-concat (2e5 iters, ~1/3 alloc) | [16,18,18] → 18 ns/op | [18,18,18] → 18 ns/op | 持平 |

**决策**：按微基准，**采用候选 A（NaN-boxing，8 字节 `Value(u64)`）**——arith-loop（寄存器数组槽宽主导 workload）A 4 vs B3 6 ns/op，A 快 ~33%；object-property 与 string-concat 持平。NaN-box 让寄存器数组密度翻倍（8 字节 vs 16/24 字节），CLIF 直接 i64 传递，Number 无装箱，与 Cranelift f64/i64 体系天然对接；arith-loop 是 JIT 热循环的代表，cache 密度优势 decisive。

**保留性**：（1）微基准为独立载体，不是真解释器；（2）A 的构造器有 `is_nan()` canonicalize 检查（`value::number`），可能给 A 带来额外指令，该检查在 baojs `Value` 中可取消；（3）最终决策须在 W1.1-a 落盘后，以 farm 全量 `jit_differential` 48 + lib 全量测试为最终裁决。若 W1.1-a 校验回退 >5% 或有 GC root/语义回退，回退至 B3（16B tag+payload）重做 W1.1-a。

### 2.3 GC 句柄布局（index + generation）

当前 `GcHandle`（gc.rs:133-162）已存在但**只在 gc.rs 内部 registry 使用**（`GcHandle: total=13` 全在 gc.rs + jit/mod.rs 注释，无任何 `Value` 消费者）：

```rust
pub struct GcHandle { index: u32, generation: u32 }   // 8 字节
```
- **index 空间**：`u32` → 最多 2^32 个 slot（`Heap.slots` 是 `Vec<Option<Slot>>`，index 单调分配 + free list 复用）。
- **generation**：`u32`，slot 复用时 `generations[index] + 1`（gc.rs:602 `let generation = self.generations[index as usize] + 1;`）。溢出风险：**无检查**——`u32` 耗尽后 wrap（`+1` 溢出在 debug 会 panic，release 静默回绕），需要改为 checked/饱和并在溢出时 fail-closed（拒绝复用该 slot / 清空 registry）。
- **句柄 size**：8 字节正好等于 `PAYLOAD` 宽度；方案 B3 的 payload union 直接放 `GcHandle`。
- **句柄→节点查询**：当前 `GcHandle { index, generation }` 的 `is_live()` 查 `HEAP.slots[index]` 且比对 generation + `weak.strong_count() > 0`；迁移后 `weak` 变成 `Slot` 的 arena 归属（无 `Rc`），`is_live` 只需比对 generation + slot 占位标志。
- **index 复用与 generation 的关系**：`free.push(index)`（gc.rs:647）后下次 `register` 取 `free.pop()` 并 `generation+1`——同一 index 可被反复复用。代价是 handle 空间需要 2^32 索引 + 2^32 代 = 64 位（正好一个 `u64`，与方案 A 的 48 位 payload 冲突——NaN-boxing 48 位 payload 只能放截断的 index+generation，如 32 位 index + 16 位 generation）。

### 2.4 方案选型建议

**建议在 W1.1 首片用微基准二选一**（design.md Open Questions 原文要求：「W1 首片用两版微基准对比后定」）：
- **候选 A（NaN-boxing，8 字节）** 与 **候选 B3（tag+payload 16 字节，GcHandle 8 字节 payload）**；
- 微基准必须量的是 **真实编译产物**（CLIF JIT + 解释器）的 ns/op，不要只量 `Value` 大小：方案 A 的收益在缓存密度 + 无 box/unbox，方案 B3 的收益在改动面小 + 复用 W1.0 layout 常量。

**微基准设计**（3 个 workload，对应 `bench/cases.json` 冻结用例，用 `--bench-wrapped` 同口径，复用 `crates/harness` 的 `oracle_wrapper_script` 形态）：
1. **arith-loop**（`var i=0; var s=0; while (i<1000) { s = s + i * 3 - 1; i = i + 1; }`）：测 Number 箱化/去箱化（方案 A 无 box；方案 B3 每次 Number 构造要写 tag+payload）。
2. **object-property**（`var o={x:0}; var i=0; while(i<500){ o.x = o.x + i; i = i+1; }`）：测「对象句柄→对象指针解引用 + 属性读写」路径（两种方案的 GcHandle 解码成本）。
3. **string-concat**（`var s=""; var i=0; while(i<200){ s=s+"ab"; i=i+1; }`）：测堆值（JsString）经句柄的创建/复制/销毁路径——方案 A 的 8 字节值 vs 方案 B3 的 16 字节值在 register copy 上的差异。

对比输出：每 workload 3-run 中位数的 `ns/op`，以及相对当前 `Value`（24 字节 Rc）的差值；门槛与 REQ-BAOJS-042 AC02/AC03 同口径（16 行 ratio、farm 同机、回退 ≤5%）。**微基准的 JIT 代码形态**须是 W1.1 真实变更后的形态（句柄解码 + 内联读写），不是空壳原型。

---

## 3. GC 契约调整

### 3.1 帧根整体登记（替代逐值 Rc clone）

**现状**：
- 帧寄存器 `Frame.registers: Vec<Value>`（vm.rs:454）直接存 owned `Value`；每个 `Value` 的 `Rc` clone 都计入 `strong_count`，trial-deletion 采集器（gc.rs:928 `collect`）用 `external = strong - internal` 判根。
- JIT 快速调用帧存 `JitRuntime::active_frames: Vec<Vec<Value>>`（jit/mod.rs:147），在 `Vm::enumerate_roots`（vm.rs:7796-7802）逐个 `visitor.visit_value(value)`。
- `jit_park_registers`（vm.rs:1745-1752）：把用完的寄存器数组逐槽写 `Value::Undefined` 再推回 `spare_frames`。

**D1 目标**：
- 寄存器数组内按位拷贝的句柄**不再各自增减引用计数**（`Value` 变成 `Copy` 或「位拷贝不经 Drop」）；
- **帧作为根整体登记**：`Vm::enumerate_roots` 扫帧（已有 vm.rs:7665-7695 / 7797-7801）即覆盖帧内全部句柄；JIT 帧经 `active_frames` 扫描；
- `jit_park_registers`（vm.rs:1745）的语义从「写 Undefined 释放 Rc」改为「清空帧根登记表（清 slot 或置空）」+ 回收数组到 spare pool；帧池（`spare_frames`）不得残留可被 GC 视为根的句柄——清空时把每个 `Value` 置 `Undefined`（同现在）或显式标记 slot 为空，两种都零 Rc 成本。
- `JitRootSet<T>`（jit/roots.rs:26）保留为显式根池（当前 Tier-1 v1 零注册；迁移后 JIT 临时值在此登记，真发生变更时注册句柄而非 Rc `clone`）。

**写屏障保留在堆 mutation 处**：
- `gc::note_edge`（gc.rs:712）/ `note_value`（693）/ `note_cell`（706）/ `note_cell_edge`（738）/ `note_prototype`（753）/ `note_prototype_edge`（766）/ `note_object_prototype_edge`（800）/ `note_function_prototype_edge`（808）/ `note_function_realm_edge`（817）/ `note_node_edge_ids`（826）全部保留。
- 迁移后它们不再接受 `&ObjectRef`/`&FunctionRef`（`Rc` 类型）作正文，改为 `GcHandle` 或直接改签名接受句柄；`JIT 生成代码写对象的 inline slots`（D2 内联属性写）必须经 helper 或 `note_edge`（W2 的写屏障点；REQ-BAOJS-042 AC03 的「堆 mutation 必经 write barrier」不变）。

**trial-deletion 算法的存亡**：
- 若 W1.1 把 `Rc` 替换为 arena + `GcHandle`，`Rc::strong_count` 不再存在——`collect()` 的 Phase 3-5（strong/internal 计数）必须整体改写为「显式根标记 + 图遍历」：根=帧寄存器数组+upvalues+realm+`JitRootSet`+`active_frames`；mark 从根出发；sweep 释放 arena slot（回收 `index`、`generation+1`）。这正是 4.1b（Rc→GcHandle 全迁移）本体。
- 若 W1.1 采取渐进（方案 B3 保留 `Rc` 但 `Value` 里的句柄改索引+代？）：**不可以混合**——`Value::Object` 若仍含 `Rc`，位拷贝就不安全，D1 的「按位可拷贝」不成立。要么 Rc 全迁 arena，要么不动。

### 3.2 Weak 引用（WeakObjectRef）

- `WeakObjectRef = Weak<RefCell<JsObject>>`（value.rs:38）用于 `$262.global`（builtins.rs:446/1418）、generator owner（vm.rs:552）、Promise owner（promise.rs:75/133）等。
- 迁 arena 后，弱引用 = `GcHandle`（不增引用计数的「弱句柄」）或 `(index, generation)` 的弱登记；`is_live()` 语义由 slot 占用 + generation 匹配承担。
- `WeakKey`（object.rs:253-303）的 `Object(Weak<RefCell<JsObject>>)`/`Function(Weak<JsFunction>)` 两臂（WeakMap/WeakSet/WeakRef 使用）同样迁到「弱 GcHandle」；`WeakKey::upgrade()`（object.rs:293）由「arena slot 查活+取强句柄」实现；`WeakKey::identity()`（object.rs:277）用 `(index, generation)` 作身份（替代 `Weak::as_ptr`）。
- 关键不变量：弱句柄**不可参与 mark**（gc.rs:453-458 `CollectionSlot::WeakMap` 只 trace value、`WeakSet`/`WeakRef` 不 trace）；迁 arena 时保持「弱边不增根」。
- 风险点：`WeakObject` 变体在 builtins/vm/value 有 125 处使用（含 `.upgrade()` 用法 83 处）；`$262.global` 的弱语义需逐点核对。

### 3.3 Leaf 处理

- **`BigIntRef = Rc<num_bigint::BigInt>`**（value.rs:37）：GC leaf——`visit_value_edges`（gc.rs:345-364）不注册、不追踪；`bigint_is_a_leaf_and_survives_its_holder` 测试（gc.rs:1252）钉死「BigInt 不计入 `active_object_count`」。
  - 迁 64 位后 `Value::BigInt` 要么仍是 arena 分配（`BigIntRef` 变成 `GcHandle` 指向 BigInt 表），要么保留 `Rc` 但在 `Value` 中存「非句柄」的形式——**保留 `Rc` 会破坏「按位可拷贝」**（BigInt 变体 clone 会增引用计数）。所以 **BigInt 也要纳入 arena（或专门小对象表）**，但采集器仍把它当 leaf（不 trace 其内部），sweep 时才回收。
  - `BigIntRef` 的 9 处引用（value 3 / vm 3 / value/layout 2 / builtins 1）需一起迁。
- **`JsString = Rc<StrCell>`**（string.rs:28）：`Value::String` 的 GC leaf 语义（gc.rs:358 `Value::String(_) => {}`）；`append_owned`（string.rs:81）与 `concat_inline`（string.rs:101）依赖 `Rc::get_mut`/`Rc::strong_count == 1` 做「唯一所有权就地追加」——**迁 arena 后这个所有权检查需要等价实现**（字符串表的 slot 独占标志 / 引用计数存在 slot 内 / 或保留 `Rc<StrCell>` 在 string 内部但 `Value::String` 存句柄→String 表，表项自己的 `Rc` 只被表持有 = 唯一，字符串内容仍能原地改）。`string-concat` 是 5 条未过线之一（4.28× boa），这条路径的语义必须零回归。
- **`JsSymbol`**（value.rs:499）：`{ id: u64, description: Option<JsString> }`，值内联（16 字节 payload，正好放入 24 字节 `Value` 的 16 字节 payload 区）；identity 靠 `id: u64`，description 是 leaf（String）。`Value::Symbol` 的 payload 是 16 字节，**装不进 8 字节 NaN-boxing 48 位 payload** → 方案 A 必须把 Symbol 也放进 arena/符号表（`Value::Symbol` 存句柄），或放宽 NaN-box 到 16 字节；这是方案 A 的一个隐藏成本点。
  - `JsSymbol` 目前 `Clone` 会 clone `Option<JsString>`（`Rc`）——迁后需要 `description` 也改成句柄。

---

## 4. 迁移分片策略

### 4.1 分片序列（design.md Risks 原文：value/gc → object → vm → jit，每片差分全绿）

| 片 | 写域 | 内容 | 验收 |
|---|---|---|---|
| **W1.1-a** | `value.rs` + `gc.rs` | `Value` 改为选定的 64 位表示（方案 A 或 B3）；`GcHandle` 入值；`GcRoot`/`GcTrace`/`RootVisitor`/`TraceVisitor` 签名由 `&ObjectRef`/`&FunctionRef`/`&BindingCellRef` 改为句柄；`collect()` 从 trial-deletion 改为显式根 mark-sweep；`value::layout` 常量按新表示重写 | `jit_differential` + lib 单测（farm）；W1.0 的 layout 测试更新 |
| **W1.1-b** | `object.rs` + `shape.rs` | `JsObject` 的 `slots`/`properties` 持有 `Value`（已如此），但 `ObjectRef` 由 `Rc<RefCell<JsObject>>` 改为 `GcHandle` 或 arena 索引；`GcTrace` 的 `trace_object(&ObjectRef)` 改句柄；`ShapeRef` 是否入 arena 或保留 `Rc<Shape>`（Shape 不入 JS 值图，可不迁）；`WeakKey` 迁弱句柄 | `jit_differential` 形状 IC 用例；shape/IC 差分全绿 |
| **W1.1-c** | `vm.rs` | `Frame.registers`/`cells`/`upvalues`/`self_value`/`this_value`/`arguments` 等 `Vec<Value>` 的 Clone 站点（76 处 register/slot/value `.clone()`，全文件 294 处）改为句柄赋值；`Vm::enumerate_roots` 帧根登记路径对齐新语义；`jit_park_registers` 去 Rc 化；`FastCall` 的 `arg_slots_read`/`run_jit_fast_call_slots`（vm.rs:1453/1721）的 `.clone()` 改位拷贝 | 全量 lib 测试 + `jit_differential` |
| **W1.1-d** | `jit/*` | `compiler.rs` 的 `constants: Rc<[Value]>`（`constants_ptr` 指针传入 CLIF）改稳定句柄表；`helpers.rs` 的 54 helper（`slot_copy`/`set_register`/`get_prop`/…）的 slot_clone/slot_write（helpers.rs:921-928）改位拷贝；`JitCallTarget`/`JitCode` 常量生命周期调整 | `jit_differential` 48 用例 + farm 全链 |

### 4.2 必须改动的函数/方法签名清单

| 符号 | 现行签名（位置） | 迁移后 |
|---|---|---|
| `Value::Clone`（derive） | `#[derive(Clone)]` value.rs:632 | 改为 `Copy`（句柄位拷贝）；若部分变体仍持 `Rc`（不推荐）则手工 `impl Clone` 并标注 |
| `Value::Debug`（手工 impl） | value.rs:649-663 | 按新表示改写（`match` 变位判别/访问器） |
| `slot_clone` | `unsafe fn slot_clone(registers: *const Value, slot: usize) -> Value` helpers.rs:921 | 直接按位读（不再 `clone()`）；或删除改用 `*registers.add(slot)`（Copy） |
| `slot_write` | `unsafe fn slot_write(registers: *mut Value, slot: usize, value: Value)` helpers.rs:926 | 赋值即可（无 drop 成本）；保留函数便于 helper 集中管控 |
| `jit_helper_slot_copy` | `(registers: *mut Value, dst: usize, src: usize)` helpers.rs:937 | 位拷贝 `*dst = *src`（零 FFI 开销后 W2a 的 skip 逻辑可简化） |
| `jit_helper_set_register` | `(registers: *mut Value, slot: usize, value: f64, kind: i32)` helpers.rs:843 | 写 tag+payload（方案 A 直接构造 NaN-box；方案 B3 写 tag + 8 字节 payload） |
| `gc::note_edge` | `pub fn note_edge(container: &Value, child: &Value)` gc.rs:712 | 保留语义；`Value` 若变 Copy 则参数保持 `&Value`/`Value` 均可（不是签名破坏点，但内部 `node_id_of` 不再依赖 `Rc::as_ptr`） |
| `gc::note_value` / `note_cell` / `note_cell_edge` | gc.rs:693/706/738 | 同上 |
| `gc::register_object/function/cell` | `(&ObjectRef) -> GcHandle` gc.rs:663/678/686 | 改为 `(&JsObject)` / `&JsFunction` / `&BindingCell` 或直接 `GcHandle` 参数 |
| `GcRoot::enumerate_roots` / `RootVisitor` | gc.rs:89-118 | `visit_object/function/cell` 的 `&ObjectRef/&FunctionRef/&BindingCellRef` 改句柄或值 |
| `GcTrace::trace` / `TraceVisitor` | gc.rs:102-123 | 同上（`trace_object/function/cell`） |
| `GcHandle` | `{ index: u32, generation: u32 }` gc.rs:133 | 字段保持；加 `overflow` 检查（`generation+1` checked）；可能加 48-bit 打包方法供 NaN-boxing 用 |
| `weak_from_value` / `WeakKey` | `WeakKey::from_value(&Value) -> Option<Self>` object.rs:262；`upgrade()` :293；`identity()` :277 | `WeakKey` 内部改弱句柄；`identity` 返回 `(index, generation)` 打包的 u64 |
| `Heap::register / purge_dead` | gc.rs:583/639 | `Slot.weak: NodeWeak` 去掉 `Weak<...>` 改为 `GcHandle`/arena 索引；`by_id: HashMap<usize, u32>` 改 `HashSet<u32>`/位图 |
| `Node::id()/downgrade()` | gc.rs:190/198 | 去掉 `Rc::as_ptr`/`Rc::downgrade`，改用 handle |
| `JsString::concat / append_owned / concat_inline` | string.rs:81/101/121 | 所有权判定从 `Rc::strong_count==1`/`Rc::get_mut` 改为 arena slot 独占标志（或保留 `Rc<StrCell>` 在字符串表内部） |
| `JsSymbol` | value.rs:499 `{ id: u64, description: Option<JsString> }` | 若方案 A：改为句柄索引；若方案 B3：保持内联但 description 改句柄 |
| `Vm::jit_park_registers` | vm.rs:1745 `(&mut self, mut registers: Vec<Value>)` | 清空帧根登记（赋值 Undefined，无需 drop）；返回 spare pool 步骤不变 |
| `Frame` 字段：registers/cells/upvalues/self_cell/self_value/this_value/arguments/this_cell | vm.rs:450-502 | 类型不变（`Vec<Value>` 等），但 clone 站点（294 处 `.clone()`）需逐点改写或保持 `Copy` 语义 |
| `Vm::enumerate_roots` | vm.rs:7650 | 帧根登记路径适配 `visit_value` 的新语义（值 Copy，无需 `&` 生命期） |
| `jit::compiler::emit` 常量表 | `constants: Rc<[crate::value::Value]>` compiler.rs:131 | `JitCode` 生命周期内常量表固定；`constants_ptr` 指向的 Value 数组在句柄模型下仍稳定（句柄值不变） |
| `JitRuntime::active_frames/spare_frames` | jit/mod.rs:147/150 | 帧根登记路径不变（`Vec<Vec<Value>>`）；JIT 帧清空时置 Undefined |

### 4.3 每片差分全绿的判据

- **W1.1-a**：`cargo test -p baojs-interpreter`（lib 全量）+ `value::layout` 新测试 + `gc.rs` 全部 20 测试（trial-deletion 测试改写为 mark-sweep 等价断言：`gc_collect_reclaims_garbage_cycle` / `keeps_externally_reachable` / `keeps_function_prototype_cycle` / `keeps_cell_closure_cycle` / `gc_handle_is_stale` / `bigint_is_a_leaf` 等，语义断言保留、机制换新）；
- **W1.1-b**：形状/IC 差分（`jit_differential.rs` 里 shape 相关用例，stage C2 新增）；
- **W1.1-c**：全量 lib（>451 测试）+ 迭代/模块/Intl 集成；
- **W1.1-d**：`jit_differential` 48/48 + farm `--bench-wrapped --jit-threshold 0` 全 16 行 ratio（REQ-BAOJS-042 AC02/AC03 零回归门槛 ≤5%）。

---

## 5. 风险点

### 5.1 Rc 直接使用者（builtins 17528 行 + vm 9602 行）

- **builtins.rs**（17528 行）：`Value::Variant` 1061 处、`WeakObject` 48 处、`JsString` 100 处、`ObjectRef` 75 处、`JsSymbol` 44 处。若 `Value` 变 8/16 字节 Copy，所有 `Value::Object(x)` 的构造/模式匹配站点要经访问器（或常量 tag 模式）改写。
  - `Rc::clone` 在 builtins 仅 1 处，`Rc::new` 6 处——直接 `Rc` 操作反而不多，但**解引用 `Rc<RefCell<JsObject>>` 的 `.borrow()` 121 处 / `.borrow_mut()` 100 处**必须保留（对象内部可变性不变）或随 arena 迁移改为句柄访问；这是工作量大头。
- **vm.rs**（9602 行）：`Value::Variant` 491 处、`.clone()` 294 处、`Rc::downgrade` 19、`.upgrade()` 29、`Rc::ptr_eq` 12。`Frame` 结构 25 个 `Value`/`XXXRef` 字段，`make_frame`（vm.rs:5800）+ 寄存器初始化 `vec![Value::Undefined; n]` 大量出现。
- **intl/* 45 文件（236652 行）**：`Value::Variant` 276 处、`JsString` 94 处、`ObjectRef` 70 处——Intl 是 `Value` 模式匹配重灾区，改形态时 intl 也要扫（虽然大部分是 `Value::Number`/`String` 读取）。
- **jit/helpers.rs**（3554 行）：`Value::Variant` 347 处、`slot_clone/slot_write` 32 处 `.clone()`、54 helper 以 `*mut Value` 跨 FFI 边界传寄存器指针——**FFI ABI 的 `*mut Value` 指针必须保持布局稳定（大小/aligned）**，这正是 W1.0 固定布局的用途；换 8 字节 NaN-box 会改 `*mut Value` 的 stride。

### 5.2 GcHandle index 空间 / generation 溢出

- `Heap.slots: Vec<Option<Slot>>` index 用 `u32`（gc.rs:607 `u32::try_from(self.slots.len()).expect(...)`）——2^32 个 slot 在单个 JS 进程里实际不可达（每个 slot ≥ 32 字节 → 128 GiB），但 `generation: u32` 在 slot 反复复用下的 `+1` 是**无检查**（gc.rs:602），debug 模式溢出 panic、release 回绕 → 旧句柄可能匹配新 slot（ABA 型陈旧句柄误活）。修复：checked_add，溢出时把 slot 永久退役或清空 generation 空间（fail-closed）。
- 若选 NaN-boxing 48 位 payload 存句柄：32 位 index + 16 位 generation 只有 65536 次复用/generation（高频创建-销毁的短命对象可能耗尽）→ 需要 28+20 或 24+24 权衡，并在 generation 耗尽时退役 slot（保守）。
- `Heap.by_id: HashMap<usize, u32>`（gc.rs:566）键是 `Rc::as_ptr` 地址 → 迁句柄后 key 改 `GcHandle`/index；「同地址复用」的陈旧条目问题消失。
- **trial-deletion → 显式根 mark-sweep 的语义差**：现 `collect()` 的 Phase 5「strong > internal 即是根」在句柄模型下没有 strong count 可读；全部根必须由 `GcRoot::enumerate_roots` + `active_frames` + `JitRootSet` 显式枚举。**漏枚举一个根 = 误回收，过度枚举 = 泄漏**。`Vm::enumerate_roots`（vm.rs:7650-7804）目前覆盖 realm globals/prototypes/frames/generators/pending/deferred/promise/active_frames，但 `locals` 派生值、`self.registers` 之外的局部变量（Rust 栈上的 `Value`）在句柄模型下**需要栈映射或保守扫描**——这是 4.1b 的最大语义风险：当前 trial-deletion 的「Rust 局部 `Value` 是隐式根」性质（gc.rs doc §2「Implicit」）在句柄模型下**消失**。W1.1 实施前必须先决定：**栈根怎么枚举**（显式 RootedScope、或限制所有 `Value` 局部只在寄存器数组/堆槽中、或保守栈扫描）。design.md D1 未提此项——属于需在 W1.1 首片前补的设计裁决点。

### 5.3 jit_park_registers 与帧根登记

- `jit_park_registers`（vm.rs:1745-1752）现逐槽 `*slot = Value::Undefined`（触发 `Rc` drop）——迁句柄后赋值 Undefined 只是 1 字节 tag + 8 字节零，成本大降；但**必须确保 `spare_frames` 里的数组不被 `enumerate_roots` 扫描**（现在只扫 `active_frames`，`spare_frames` 不扫——保持）。
- `run_jit_fast_call_slots`（vm.rs:1453-1573）在 `active_frames.push(registers)` 之后把 `registers` 的真实指针传给 native 代码；native 内 helper 可能 `maybe_collect_garbage`（helpers.rs:1648/1674）。当前 GC 经 `Rc` 计数保活；迁句柄后 `active_frames` 是显式根——`Vm::enumerate_roots`（vm.rs:7796-7802）已扫 `active_frames`，**但 `Vm::collect_garbage`（vm.rs:1871）调用时是 `gc_collect_with_roots(&*self)`，`self.jit` 的 `active_frames` 必须在 enumerate_roots 里（已在）**；需核对 helper 里 `maybe_collect_garbage` 发生的时机（native 帧在 `active_frames` 期间，alloc 触发 GC 时根完整）。
- 帧根整体登记后，**帧寄存器数组的每个 slot 都不再需要 `clone`/`drop`**——这是 W1.1 的主要性能收益（`slot_copy`/`set_register` FFI 的 Rc clone/drop 成本归零）。

---

## 6. 工作量估算与建议切片顺序

### 6.1 行数/文件数

| 面 | 文件 | 行数 | 估计改动量 |
|---|---|---:|---|
| Value 表示 + layout | value.rs（1443）+ value/layout.rs（~230） | ~1670 | 重写 `Value` 表示/访问器 ~600-900 行改动 |
| GC | gc.rs（1521） | 1521 | `Node`/`Slot`/`Heap`/`collect`/`GcTrace`/`GcRoot` 改写 ~700-1000 行 |
| 对象 | object.rs（1365）+ shape.rs（251） | 1616 | `ObjectRef` 类型 + `WeakKey` + `JsObject.slots` 访问 ~250-400 行 |
| 解释器 | vm.rs（9602） | 9602 | 帧/寄存器/roots/`jit_park_registers`/fast-call `.clone()` ~300-600 行（散布） |
| JIT | jit/*（9307，含 helpers 3554 + compiler 3213） | 9307 | helper 的 slot 读写 + `constants` 句柄表 ~300-500 行 |
| 消费面连带 | builtins.rs（17528）+ intl/*（236652 中触及 Value 模式的部分）+ promise/lib/modules | ~2500 行触及 | 模式匹配改写（若 NaN-boxing 改访问器）~500-1500 行 |

合计核心 5 文件 31945 行中约 **3000-5000 行改动**（占总 ~10-15%）；若选 NaN-boxing，`Value::Variant` 2362 个模式 token 需全面改写（访问器/常量 tag 模式），触及 builtins 1061 + vm 491 + jit 347 + intl 276，估计额外 1000-2500 行；若选方案 B3（16 字节 `repr(C,u8)` 保持），`match self { Self::Object(_) => ... }` 形态**大部分保留**，只需把 payload 从 `ObjectRef` 换成 `GcHandle` 并在解引用处加「句柄→对象表」访问（估计额外 300-600 行）。

### 6.2 建议切片顺序

1. **W1.1-a（首片，value/gc）**：先落「显式根 mark-sweep + GcHandle 值表示」的 `value.rs`/`gc.rs` 骨架 + layout 常量 + 测试更新；这是所有后续片的前置，且能在本片内把 `gc.rs` 全部 20 测试跑绿（farm）。
2. **W1.1-b（object/shape）**：`ObjectRef` 句柄化、`WeakKey`、`JsObject.slots` 访问适配。
3. **W1.1-c（vm）**：帧结构/根枚举/`jit_park_registers`/fast-call `.clone()` 去 Rc。
4. **W1.1-d（jit）**：helpers 的 slot 读写 + constants 表。
5. **W1.1-e（消费面清扫）**：builtins/intl/promise/lib/modules 的 `Value::Variant` 模式与 `Rc` 直接使用点；全量 farm 验证（lib + jit_differential 48 + 16 行 bench ratio）。

**建议 first slice = W1.1-a（value.rs + gc.rs）**。理由：
- 它定义 `Value` 的最终 64 位表示（NaN-boxing vs tag+payload 16 字节），是 W1.1 全部后续片与 W2 内联访问的根基；
- W1.0 已经在 `value/layout.rs` 建好「实测-driven 布局常量 + 测试」骨架，W1.1-a 可直接在其上按新表示重写常量与断言；
- gc.rs 的 `collect` 是唯一依赖 `Rc` 计数实现「隐式根」的模块——先把它改成显式根枚举（`GcRoot`/`active_frames`），W1.1-b/c/d 才可能逐片把 `Rc` clone 去掉并保持差分绿；
- 该片单独可验收（lib 全量 + gc 20 测试 + layout 测试），无需等 object/vm/jit 同步改（可先保留 `ObjectRef = Rc<RefCell<JsObject>>` 并在 `Value::Object` 侧用句柄包装做过渡双轨——但**双轨必须只在片内短暂存在，不同时改语义**）。

**首片之前必须用户/架构裁决的未决点**（design.md 未覆盖）：
1. **栈上 `Value` 局部变量的根枚举**：trial-deletion 的隐式根（Rust 局部 `Value` 持 `Rc` 即保活）在句柄模型下消失，必须选显式 RootedScope/栈映射/限制局部持有方式之一；
2. **NaN-boxing vs 16 字节 tag+payload**：由 §2.4 的三 workload 微基准数据定；
3. **`JsSymbol` 16 字节内联 payload** 在 NaN-boxing 48 位 payload 下的存放（符号表句柄 vs 溢出表）。

---

## 附：与 W1.0 / W2.1-lite 的接口

- W1.0（`value::layout`：TAG_OFFSET=0/PAYLOAD_OFFSET=8/VALUE_SIZE=24/TAG_* 0..9）是**过渡期固定布局**；若 W1.1 选 16 字节 tag+payload，TAG_OFFSET/PAYLOAD_OFFSET 不变、VALUE_SIZE 变 16；若选 NaN-boxing，`value::layout` 整体替换为 NaN-box 编码常量（`TAG_OFFSET` 等不再适用，需保留 W2.1-lite 的 Number 内联路径所用的 `payload_offset`/`tag_byte` 概念）。
- W2.1-lite（design.md D2a）在 24 字节布局上内联 Number 槽位读写（tag+f64 位拷贝）；W1.1 换 64 位表示后该内联路径需要随之改编码（Number 内联在两种方案下都成立：NaN-boxing f64 直接是 Value 本身；16 字节 tag+payload 时 Number 仍是 tag+8 字节 payload）。


---

## 7. W1.1 未决点1 取证：栈根枚举（2026-12-27，只读）

### 7.1 问题（design.md D1 遗漏）

trial-deletion 当前把「任何持有 `Value`（含 `Rc`）的 Rust 局部变量」视为隐式根：`external = strong_count - internal`（`gc.rs:929-1031` `collect()` Phase 3-5）天然保活一切栈上 Rc。D1 改句柄后该性质**消失**——句柄是按位拷贝，不维持 strong_count；GC 不再读 Rc 引用计数，只能依赖显式根枚举。

裁决前置：迁句柄模型后，GC 触发时栈上仍活的 `Value` 局部变量是否都能被枚举到？若不能，必须补 RootedScope / 栈映射 / 保守扫描之一。

### 7.2 GC 触发点（全仓实证）

| 位置 | 触发 | 备注 |
|---|---|---|
| `vm.rs:1884-1895` `maybe_collect_garbage` | `young_collection_due()` 为真时 `gc_collect_minor_with_roots(&*self)` | 实际触发器 |
| `vm.rs:4792` `ClassConstructor` 分派 | 调 `self.maybe_collect_garbage()` | **分派前**已 `self.read()` 取 proto/parent?（见 7.3） |
| `vm.rs:4863` `MakeMethod` 分派 | 调 `self.maybe_collect_garbage()` | 同上，读后构造 |
| `vm.rs:5130` `NewObject` 分派 | 调 `self.maybe_collect_garbage()` | 无前置栈 `Value` 局部 |
| `vm.rs:5137` `NewArray` 分派 | 调 `self.maybe_collect_garbage()` | 无前置栈 `Value` 局部 |
| `vm.rs:5401` `GeneratorCreate` 分派 | 调 `self.maybe_collect_garbage()` | 无前置栈 `Value` 局部 |
| `vm.rs:7469` `make_function_value` | 调 `self.maybe_collect_garbage()` | 无前置栈 `Value` 局部 |
| `jit/helpers.rs:1843` `jit_helper_new_object` | `vm.maybe_collect_garbage()` | helper 自身不持 `Value` 栈局部；vm 帧寄存器已是根 |
| `jit/helpers.rs:1869` `jit_helper_new_array` | `vm.maybe_collect_garbage()` | 同上 |
| `builtins.rs:1515` `$262.gc()` | `vm.collect_garbage()`（major） | 显式入口 |
| `gc.rs` 内 18 处 `gc_collect*`/`gc_collect_minor` | 仅测试/定义/文档 | 非运行时入口 |

**结论**：运行时 GC 触发仅 9 处（`vm.rs` 6 处 `maybe_collect_garbage` + `jit/helpers.rs` 2 处 `maybe_collect_garbage` + `builtins.rs:$262.gc` 1 处 `collect_garbage`）。没有「任意分配路径自动 GC」——GC 只在上述显式点发生。

### 7.3 GC 点与栈 `Value` 局部的交叉

`execute_instruction`（`vm.rs:4456-5708`）逐条分派，指令体内典型模式：
- `let callee = self.read(function)?;` / `let receiver = self.read(this)?;` / `let value = self.read(src)?;` — `read()` 返回 `Value`（Clone）。共 **67 处** `read`/`to_*` 产出 `Value` 局部（`vm.rs:4456-5708` 粗扫）。
- 其中 **33 处** 的 `Value` 局部在同一指令体内跨越了一个**可重入**调用（`call_sync` / `call_function` / `run_to` / `construct` / `super_call` / `invoke` / `to_primitive` / `ordinary_get_with_receiver` / `get_property_trap_aware` / `set_property_trap_aware` / `invoke_iterator_return` / `to_property_key` / `get_property` / `set_property_checked`）。实测列表（行号=read 定义行 → 重入调用行）：
  - `4518 callee` → `4534 call_function`；`4542 callee` / `4543 receiver` → `4545 call_function`
  - `4556 source_value` → `4557 get_property_trap_aware`（GetIterator）
  - `4589 iterator_value` → `4591 get_property_trap_aware`（IteratorNext）… 共 33 条（见取证脚本输出）

这些重入调用**本身不直接触发 `maybe_collect_garbage`**，但它们可能执行用户代码（getter / Proxy trap / iterator.next / valueOf / toString / 函数体），而用户代码的执行路径会走到 `NewObject` / `NewArray` / `GeneratorCreate` / `ClassConstructor` / `MakeMethod` / `make_function_value` / `jit_helper_new_*` → `maybe_collect_garbage()`（`vm.rs:1886 gc_collect_minor_with_roots(&*self)`）。

**危险样例（句柄模型下会变成 UAF/悬空句柄）**：
1. `GetProp`（`vm.rs:5146-5154`）：`let value = self.read(object)?;` 把对象 `Value` 放栈上；随后 `get_property_trap_aware`（`vm.rs:2488+`）可能走 `ordinary_get_with_receiver`（`vm.rs:2387+`）→ 命中 accessor getter → `self.call_sync(&getter, receiver.clone(), Vec::new())`（`vm.rs:2405/2422/2440`）→ 进入用户 getter → 用户 getter 执行 `NewObject` 分派 → `maybe_collect_garbage()`。此刻 `value`（栈局部 `Value`）**不在任何帧寄存器/槽/根集中**（寄存器里是源槽 `object`，但源槽仍存在于 frame.registers ——注意：`read()` 是 `clone()` 副本；源槽保活源对象，副本在栈上）。若句柄无隐式强计数，栈副本是裸句柄，不会阻止 GC 回收源对象——**但源对象仍在 frame.registers[object] 中，所以此例实际安全**（副本冗余）。
2. `Binary {dst, lhs, rhs}`（`vm.rs:4481-4486`）：`let left = self.read(lhs)?; let right = self.read(rhs)?; let value = self.binary(op, left, right)?;`。`binary()`（`vm.rs:7521-7559`）在 `Add`/比较路径会调用 `to_primitive`（`vm.rs:3287+`）/`numeric_pair` → 可能调用用户 `valueOf`/`toString`（重入）；此时 `left`/`right` 是栈局部 `Value` 副本，源槽 `lhs`/`rhs` 仍在 frame.registers 中——**同样“副本在栈、源在帧寄存器”**。
3. `Call`/`CallMethod`（`vm.rs:4513-4546`）：`callee`/`receiver` 读出后跨越 `call_function`（最终 `run_to`/native 调用）。callee/receiver 源槽仍在寄存器里。
4. 迭代器指令 `GetIterator`/`IteratorNext`/`IteratorClose`（`vm.rs:4556+`）：`iterator_value`/`source_value` 栈局部跨越 `get_property_trap_aware` / `invoke_iterator_return` / `call_sync`。源槽仍在寄存器。

### 7.4 关键不变量（现状，可利用）

- **帧寄存器数组是唯一权威存储**：所有 VM 执行态值都在 `Frame.registers: Vec<Value>`（`vm.rs:454`）、`Frame.cells/upvalues/this_cell/arguments/self_value/this_value/constructing`（`vm.rs:450-502`）中；`enumerate_roots`（`vm.rs:7649-7805`）已完整枚举这些字段 + 全局对象 + 生成器/异步挂起帧 + `active_frames`（`vm.rs:7796-7802`）。
- **`read()` 返回 clone 副本**（`vm.rs:6014` 附近）：栈局部几乎总是“寄存器里某槽的副本”。只要源槽在 GC 窗口内不被覆盖，源槽即可保活；副本本身不需要成为根。
- **GC 触发点不持未登记的临时堆对象**：`NewObject`/`NewArray`/`make_function_value` 先 GC、再分配并立即 `register_object`/写回寄存器（`vm.rs:5130-5145`、`7469-7510`）。`jit_helper_new_object/new_array`（`helpers.rs:1834-1879`）同序：GC → 分配 → register → `slot_write`。
- **重入调用边界**：重入（用户 getter/Proxy trap/iterator.next/valueOf/toString/函数调用）会把控制权交回 `run_to`（`vm.rs:4331`）/`call_sync`（`vm.rs:3680`），从而可能走到上述 GC 触发点；但此时**被调方看到的实参/receiver 已经写入被调方 Frame 的 registers/arguments/this_cell**（`push_user_frame` / fast-call 入口写满），调用方栈上的副本只是“多余副本”。

### 7.5 风险分级与裁决建议

**风险 A（低，现有形态可覆盖）——“源槽仍在寄存器”的副本**：7.3 中 33 处 read-then-reentrant 模式 + Binary 的 `left/right` 副本。迁句柄后，源槽在 frame.registers 里被 `enumerate_roots` 枚举即可保活；栈副本不必单独成根。**前提**：在 GC 窗口内不覆盖源槽（当前成立：GC 只在 NewObject/NewArray/GeneratorCreate/ClassConstructor/MakeMethod/make_function_value/jit_helper_new_* 入口触发，这些点不回写调用方任意寄存器，只写自己的 dst）。

**风险 B（中，需显式约束）——“跨 GC 窗口存活但源槽可能被覆写”的中间值**：
- `execute_instruction` 内先读多个操作数、再在重入调用后写回 `dst` 的指令：若 `dst` 与源槽别名，写回发生在 GC 之后（安全）；若未来出现“先分配触发 GC、再使用栈上旧 Value” 的新指令序列，则危险。`vm.rs` 的 6 个 `maybe_collect_garbage` 调用点都在**分配前、读操作数前**（或该指令不读堆 Value 操作数），满足“GC 前无未登记临时值”；`jit/helpers.rs` 的 2 处同理。
- JIT helpers：`jit_helper_new_object`/`new_array` 在 GC 后才构造对象并 `slot_write`，无悬空临时；其它 helper 不触发 GC（`maybe_collect_garbage` 仅这 2 处，`helpers.rs:1843/1869`）。

**风险 C（高，句柄模型必须解决）——Rust 局部 `Value` 不再是隐式根**：这是 D1 的根本语义变化。
- 现状下 `gc.rs:928-1035` 的 Phase 5 “strong > internal 即 root”会把任何栈上 Rc 持有者当根（包括 VM 代码里临时 `Value` 局部）；句柄化后 strong_count 不存在，**只有 `enumerate_roots` 枚举到的句柄才是根**。
- 对 VM：若坚持“所有活 Value 必在 Frame.registers/cells/upvalues/arguments/this/self/constructing 或 Vm 根字段中”，则现有 `enumerate_roots` 已足够（**推荐约束**）。
- 对 JIT native 代码：`active_frames` 已被枚举（`vm.rs:7796-7802`）；native 栈上的 `Value`（若将来引入）必须登记到 `JitRootSet` 或写入 active_frame slot。

### 7.6 建议裁决（可执行）

**方案 R1（推荐，最小改动，契合现有设计）：“寄存器/帧槽即根”不变量 + GC 点前置约束**
- 规则：任何可能触发 GC 的路径（`maybe_collect_garbage`/分配）之前，不得持有“唯一引用仅在 Rust 栈局部、未登记到 Frame/Vm 根”的堆句柄。当前 9 个 GC 点已满足；把该规则写成代码注释/审计断言。
- GC 触发点保持集中（仅 NewObject/NewArray/GeneratorCreate/ClassConstructor/MakeMethod/make_function_value + jit_helper_new_object/new_array + $262.gc）。
- 不引入 RootedScope API；不做保守栈扫描；不改 `enumerate_roots` 覆盖面（它已覆盖帧全部字段 + active_frames + promise roots）。
- 对 `binary()`/`to_primitive()` 等重入但不触发 GC 的纯计算路径：无需额外根，因它们不 GC。

**方案 R2（备选，防御性）**：引入轻量 `RootedVec<Value>`/handle-scope（仅在 native/JIT helper 需要跨 GC 持临时值时使用）；VM 解释器路径继续遵守 R1。

**方案 R3（不推荐）**：保守栈扫描——与 Rust/Cranelift 栈帧不可移植，且会破坏“精确 GC”方向；与 W1.1“帧根整体登记”目标冲突。

**推荐**：采纳 **R1**，并在 W1.1-a 首片把 `gc.rs` 注释 §2 “Implicit — external strong references” 重写为“Implicit root 消失；所有 live Value 必须在 Vm/Frame/JitRootSet 显式根集中”；同时在 `maybe_collect_garbage` 契约注释中固化“GC 点前无未登记临时堆句柄”。

### 7.7 未决点1 结论

- 栈 `Value` 局部与 GC 窗口交叉的实际形态 = “寄存器副本在栈，源槽在 frame.registers”；源槽已被 `enumerate_roots` 覆盖。
- 运行时 GC 触发点仅 9 处，全部在分配前且不跨越未登记临时堆值。
- 句柄模型下隐式根消失是**真实语义变化**，但在 R1 约束下可不引入 RootedScope：**以“寄存器/帧槽即根”不变量替代 Rc 强计数隐式根**。
- 需在 W1.1-a 落代码前把 R1 写入 `gc.rs`/`vm.rs` 契约注释（本次仅文档记录，不改代码）。

---

## 8. W1.1 未决点3 取证：JsSymbol 16B 内联 payload 在 NaN-box 下的存放

### 8.1 现状

`JsSymbol`（`value.rs:499-624`）：
```rust
pub struct JsSymbol { id: u64, description: Option<JsString> } // 16 bytes payload
```
- identity 仅由 `id: u64` 决定（`PartialEq`/`Hash`/`Eq` 只看 id，`value.rs:603-615`）。
- `description` 是 `Option<JsString>`（`JsString` = `Rc<StrCell>`，8B）。
- 构造：`new(description)` 分配全局单调 id（`value.rs:510-517`）；13 个 well-known 固定 id 1..=13（`value.rs:535-598`）。
- 使用面：`Value::Symbol(JsSymbol)` 构造/匹配分布在 value.rs(9) / object.rs(2) / builtins.rs(44) / vm.rs(11)；`PropertyKey::Symbol` 74 处（builtins 37 / vm 22 / object 8 / intl 6 / value 1）；`description()` 5 处（builtins）。

### 8.2 NaN-box 冲突

- Candidate A NaN-box 的 48-bit payload 只能容纳 `(index:u32, generation:u16/32 截断)` 这类句柄，**装不下 16 字节 `JsSymbol`**（id:u64 + Option<JsString>）。
- Candidate B3（16B repr(C,u8) enum，payload 16B）可内联 JsSymbol（与当前 24B 布局同理，payload 区本就 16B）。

### 8.3 具体处置建议

**S1（推荐，与 NaN-box 配套）**：`JsSymbol` 入符号表（arena/side-table），`Value` 只存句柄。
- `Value::Symbol` 载荷改为 `GcHandle`（或专用 `SymbolId(u32)` + generation），符号表持有 `{ id: u64, description: Option<StringHandle/GcHandle> }`。
- `identity()` 比较退化为句柄相等（同一 symbol 对象同一 handle）或读表比较 id；因 symbol identity 本就由分配点唯一确定，句柄身份与 id 身份等价。
- `description()`/`to_string` 读表。
- well-known symbols（13 个）在 realm 初始化时固定分配到稳定 slot（generation 0，index 固定），句柄可常量化。
- 代价：symbol 属性访问（`PropertyKey::Symbol` 74 处）多一次表解引用；symbol 创建/比较仍 O(1)。

**S2（仅 B3 路线）**：保持 `JsSymbol` 16B 内联于 16B payload（B3 payload 本来就是 16B）。无表、无额外间接；但这绑定 B3，不适用于 NaN-box。

**S3（不推荐）**：NaN-box 扩展为 16B “boxed value” 特例——破坏 A 的 8B 统一表示与 CLIF i64 直传优势。

**建议**：若 §2.4 微基准选 A（NaN-box），同步采纳 S1；若选 B3，采纳 S2。两者都不阻塞 W1.1-a（可在 value/gc 片内先把 Symbol 当普通句柄变体处理）。
