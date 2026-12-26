# JS 引擎性能优化知识库（带出处）— 2026-12-26

> 来源均为本轮 WebFetch 抓取的官方文章，引号为原文摘录。baojs 现状一栏只写本仓有实测或代码证据的事实。

## 1. 分层编译（Tiering）

| 引擎 | 事实（原文摘录） | 出处 |
|---|---|---|
| V8 | Ignition 是「register-based interpreter」；Sparkplug「nestles between the Ignition interpreter and the TurboFan optimising compiler」，「compiles directly to machine code in a single linear pass over the bytecode」，「generates very little of its own code」，「most Sparkplug code just calls into builtins」；Speedometer「improves by 5-10%」 | https://v8.dev/blog/sparkplug |
| V8 | Maglev：「generate specialized SSA nodes for the types observed」；属性访问按反馈「emits a runtime shape guard followed by a cheap LoadField node which does a simple access by offset」；编译速度「roughly 10x slower than Sparkplug, and 10x faster than TurboFan」 | https://v8.dev/blog/maglev |
| SpiderMonkey | Warp：「replaced the frontend (the MIR building phase) of the IonMonkey JIT」；「changed our optimizing JIT to rely solely on CacheIR data collected by the baseline tiers」；WarpBuilder「for each CacheIR instruction, it just generates the corresponding MIR instruction(s)」；「20% improvement on Google Docs load time」，「about 10-12% faster on the Speedometer benchmark」 | https://hacks.mozilla.org/2020/11/warp-improved-js-performance-in-firefox-83/ |

要点：三层都要有——解释器收集反馈，基线层不做优化只消除解释开销，优化层按反馈特化（形状守卫 + 按偏移读字段）。

## 2. 对象形状与属性存储

原文摘录（V8）：
- 「objects with the same structure — e.g. the same named properties in the same order — share the same HiddenClass」
- 「in-object properties which are stored directly on the object themselves」最快；多出的属性进 properties store，多一次间接。
- 「Since inline caches don't work with dictionary properties」——字典模式下 IC 失效。
- 优化器「can directly inline property accesses if it can ensure a compatible objects structure」。
- 「Adding array-indexed properties does not create new HiddenClasses.」

出处：https://v8.dev/blog/fast-properties

## 3. 数组元素种类（Elements Kinds）

原文摘录（V8）：
- 种类：`PACKED_SMI_ELEMENTS`、`PACKED_DOUBLE_ELEMENTS`、`PACKED_ELEMENTS`，以及对应的 `HOLEY_*`。
- 「Elements kind transitions can only go from specific kinds to more general kinds.」
- 「Once an array is marked as holey, it remains holey forever」
- 「Operations on packed arrays are more efficient than operations on holey arrays.」

出处：https://v8.dev/blog/elements-kinds

## 4. 对照 baojs 现状（仅列本仓证据）

| 主题 | baojs 事实 | 证据 |
|---|---|---|
| 分层 | 解释器 + Cranelift tier-1（`--jit-threshold 0` 强制编译）；无独立基线层 | `crates/interpreter/src/jit/` |
| 形状/IC | 有 `Shape`/epoch IC；属性 IC helper 命中读 `slots[offset]` | G1 提交 `0548a10`；farm 差分 39/39 |
| 字符串 | 唯一所有权就地追加 + `LoadReg`+`Add`+`StoreReg` 同槽融合 | G2 提交 `9314c13` |
| 性能门 | 三轮中位数：arith-loop 19.30×、bitwise-loop 14.61×、compare-branch 9.63×、string-concat 2.23×、function-calls 3.09×、fib-recursion 2.47×、array-index 1.74×、object-property 2.03×（对 boa） | `outbox/baojs-bench-ratio-wrapped-jit0{,-run2,-run3}.jsonl` |
| 测量形态 | 用例源码被包进函数内循环，变量是局部寄存器 | `crates/harness/src/main.rs:1478-1482` |
| 全局写 | `SetGlobal` 落入 `cfg.rs:297` 的 `StepAction::Deopt` | `crates/interpreter/src/jit/cfg.rs:293-297` |

## 5. 未核实的主题（本 KB 不覆盖）

- JavaScriptCore 的 DFG/FTL 设计：本轮未抓取。
- 内联缓存（inline cache）的学术起源与多态 IC 状态机：本轮未抓取。
- NaN-boxing / 值表示：本轮未抓取。

## 6. 检索记录

- `WebSearch` 两次查询均返回与引擎内核无关的页面（MDN 性能指南、Stack Overflow 等），未采用。
- `WebFetch` 五次均成功，即上表出处。
