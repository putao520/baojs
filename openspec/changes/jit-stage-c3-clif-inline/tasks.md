# Tasks (jit-stage-c3-clif-inline)

REQ 锚：REQ-BAOJS-042（groundedIn → PRD-REQ-BAOJS-019）。授权：用户 2026-12-26 verbatim「授权你有全部重构和全量架构调整的权利」。

## 1. W1 — Value 表示迁移（crates/interpreter 单写者串行）
- [ ] 1.1 `value.rs`/`gc.rs`：`Value` 改为固定 64 位表示，GC 句柄（索引+代）替代 `Rc` 引用计数的跨帧克隆；帧作为根整体登记。验收：既有 jit_differential 与 lib 测试全绿（farm）。
  - **2026-12-27 W1.1-a 首片派发结论：按 stop 条款阻塞，需整仓单波迁移（E12 只读取证，零源码改动）**。NaN-box `struct Value(u64)` + `Value: Copy` + GcHandle 载荷在 `value.rs`/`gc.rs`/`layout.rs` 写域内**无法独立编译**：①模式匹配面——`match v { Value::Object(o) => … }`/`matches!`/`if let`/`let Value::` 形态在 `struct Value(u64)` 上不可表达，out-of-scope 文件共 **2296 个 `Value::Variant` token / 23 文件**（builtins 1061、vm 491、jit/helpers 348、intl/* 约 258、object 40、promise 35、jit/compiler 6、两集成测试 32）；②载荷类型——`ObjectRef/FunctionRef/BigIntRef = Rc<…>`、`JsString = Rc<StrCell>`、`WeakObjectRef = Weak<…>` 皆非 Copy，`Value: Copy` 强制全部改句柄 → object.rs/string.rs/vm.rs/builtins.rs/jit/*/promise.rs/intl/* 连带重写；③布局常量——`jit/helpers.rs:91,196-200` 读 `layout::VALUE_SIZE/TAG_OFFSET/PAYLOAD_OFFSET/TAG_*`，`jit/compiler.rs:1451-1578 emit_inline_getprop_guard` 按 24 字节布局发射守卫与 tag+f64 写，换 8 字节 NaN-box 后编译期（常量缺失）与运行期（偏移错）双破；④**SPEC 冲突**——现行 REQ-BAOJS-042 AC1 文本要求「Rc trial-deletion … 禁止 bit-copy 不更新引用计数」，与设计 D1（显式根 mark-sweep + `Value: Copy`）相抵，须先经 spec_write 修订 AC 再实施。**处置**：(a) W1.1 表示迁移改为「整仓单波、crates/interpreter 单写者串行、分块写入」的独立波（value/gc/layout → object/string → vm → jit → builtins/promise/intl → 集成测试），波末一次 farm 验证，不再按「首片独立可验收」推进；(b) 本波 C3 先推进不依赖表示迁移的 W2.2（数组 packed-double + GetElem/SetElem 内联，当前 24 字节布局 + 已测偏移即可承载），直接作用于 `array-index` 门线；(c) W1.1 开工前先修订 REQ-BAOJS-042 AC1 的 GC 契约措辞（主会话 spec_write）。
- [ ] 1.2 `object.rs`/`shape.rs`：`slots` 按 D1 表示存储；`invalidate_shape` 语义不变。验收：shape/IC 差分全绿。
- [ ] 1.3 `vm.rs`/`jit/*`：寄存器数组、帧池、helper 签名随 D1 调整；`jit_park_registers` 改为帧根登记。验收：全量 farm 链 RC=0；性能门三轮中位数不回退 >5%。

## 2. W2 — CLIF 内联属性与元素
- [x] 2.1 W2a/D2a `jit/compiler.rs` + `jit/helpers.rs` + `shape.rs`：布局探测基础设施（`#[repr(C)]` on `IcEntry`, `Ctx.obj_layout`, `epoch_addr()`, `JitObjectLayout` 测量）。`GetProp`/`SetProp` 体已接入 `ctx.ic_next` 站点链路，调用 `get_prop_ic`/`set_prop_ic` 命中路径；miss 走全路径。验收：`cargo check -p baojs-interpreter --features jit` RC=0；`rustfmt --edition 2024 --check` 3 文件 FMT_OK；farm `jit_differential` 48/48 green（task b9sqc651z, exit 0）。
  - **2026-12-26 W2a peephole 落地（commit `826915d`，farm 验证）**：`compute_c3_w2a_peepholes` + `Peepholes`（`load_forward`/`skip_loadreg`/`deopt_repairs`/`topk_elided`/`skip_topk`）：
    - A（LoadReg slot forwarding）：单用 LoadReg 的只读消费者（同块、8 指令内、非块首、R 单 def 单 use 全 chunk）跳过 `slot_copy` FFI，消费者直接读 S 的 SSA var；deopt resume 点 `p+1..=consumer` 经 `emit_deopt_repairs` 补 `slot_copy` 修复；`add_take` fusion 命中者不被 forwarding（fused 判定只用 raw 寄存器）。
    - B（Number ToPropertyKey elision）：`ToPropertyKey{src:S Number}` 紧邻 `GetElem`/`SetElem`（key==K）时 elide，消费者直接用 S 的 f64 走 `array_read_number`/`array_write_number`；消费调用 `finish_fallible_at(..., Some(t_k))` 使 deopt resume 回 ToPropertyKey pc 让解释器重新 materialise K；中间指令必须 infallible（`instruction_infallible`）。
    - farm 验证：`cargo check -p baojs-interpreter --features jit` RC=0，`jit_differential` **48 passed / 0 failed**，`rustfmt --edition 2024 --check` RC=0。bench 三轮中位数待 5.1；2.1 完整 CLIF shape-guard 内联与 2.2 尚未做。
  - **2026-12-27 D2a W2.1-lite GetProp 内联守卫链落地（commit `7c89945`，farm 验证）**：`emit_inline_getprop_guard` 在 CLIF 内发射 8 段守卫链（IC shape_id!=0 / offset!=u32::MAX / object tag==TAG_OBJECT / RefCell borrow==0 / Shape.id==ic.shape_id / epoch==ic.epoch / offset<slots.len / slot tag==TAG_NUMBER）；命中直读 `slots[offset]` f64 → def_var(dst) + 直接写 dst 槽 tag+f64（不经 set_register FFI）；任一守卫失败落 miss_block 走原 `get_prop_ic` 全路径。偏移全部来自运行时测得的 `JitObjectLayout`。SetProp 保持走 `set_prop_ic` helper（内联写不安全：defineProperty(writable:false) 不 bump epoch）。farm `cargo check` RC=0（0 errors）、`jit_differential` 48 passed、`rustfmt --check` RC=0。
- [ ] 2.2 数组 packed-double/general 两种表示 + GetElem/SetElem 内联。验收：差分（hole/越界/非数字元素）全绿；array-index 中位数提升。

## 3. W3 — 基线层
- [ ] 3.1 字节码→机器码单遍编译器，复用解释器帧；tiering 阈值。验收：解释器→基线差分全绿；bench 无回退。

## 4. W4 — 调用内联与 OSR
- [ ] 4.1 单态调用点直跳 + 热 callee 内联。验收：fib-recursion / function-calls 中位数提升；差分全绿。
- [ ] 4.2 循环前置块 OSR 入口。验收：长循环用例差分全绿。

## 5. 收口
- [ ] 5.1 farm 全链三轮中位数；16/16 `gate_pass:true` 则勾选 `jit-stage-c-perf-architecture` 6.1/6.2；否则按残差证据登记。
  - **2026-12-26 W2a bench (run-c3-w2a-bench.sh, 3-run median, docs/bench-parity-jit-stage-c-2026-12-25 methodology)**: **11/16 `gate_pass:true`** (unchanged vs G2). `arith-loop` 10.06×/9.60× (run3 outlier 64,182 ns/op, noisy); `bitwise-loop` 12.48×/8.13×; `compare-branch` 10.24×(2/3)/5.85×(3/3) **now passes** by median vs 9.63× at G2; fail lines: `array-index` 1.875×/0.730×, `fib-recursion` 3.043×/1.489×, `function-calls` 2.865×/2.003×, `object-property` 1.764×/1.272×, `string-concat` 2.372×/1.062× (boa/sm153, median ≥10× / ≥0.5×). Residual unchanged vs G2; peephole correctness green (48/48 differential). Per docs/bench-parity-jit-stage-c-2026-12-25 §未达标, residual attributed to helper overhead (`jit_helper_get_prop_ic` hash lookup + 2 slot_clone + 2 RefCell borrow) and per-call framework; closure waits on W2.1/W2.2 CLIF inlining.
