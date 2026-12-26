# Design (jit-stage-c3-clif-inline)

## Context
See proposal.md — Why. Evidence: `docs/bench-parity-jit-stage-c-2026-12-25.md`（G2 三轮中位数）、`docs/js-engine-perf-kb.md`（官方资料摘录）。

## Goals / Non-Goals
**Goals**：把剩余 boa 线推到 ≥10×；语义与解释器逐位一致；不新增依赖、不改 Cranelift 版本。
**Non-Goals**：变更 bench 方法或 oracle 门槛；并发 GC；更换 Cranelift。

## Decisions
### D1. Value 表示：固定 64 位、按位可拷贝
- 数字直接存 f64；对象/字符串/数组/函数经 GC 句柄（索引+代）引用；其余用标签+载荷。
- 依据：KB §1 Maglev「unbox values once it knows their type, operating on raw numbers」、§3 对象形状可按偏移访问。当前 repr(Rust) 枚举使 CLIF 无法读写槽位（G1/G2 实测卡在 helper 边界）。
- GC 契约调整：寄存器数组内按位拷贝的句柄不再各自增减引用计数，由帧作为根整体登记；写屏障仍在堆 mutation 处。此即 4.1b。
### D2. 属性读写内联：形状守卫 + 偏移访问（miss 才进 helper）
- 依据：KB §1「a runtime shape guard followed by a cheap LoadField node which does a simple access by offset」、§2「can directly inline property accesses if it can ensure a compatible objects structure」。
### D3. 元素种类：packed-double 与 general 两种表示
- 依据：KB §3「Operations on packed arrays are more efficient than operations on holey arrays」及 elements kinds 只向更一般种类转换。
### D4. 基线层：字节码→机器码，复用解释器帧
- 依据：KB §7 Sparkplug「compiles directly to machine code in a single linear pass over the bytecode」「most Sparkplug code just calls into builtins」；Ignition 寄存器字节码。
### D5. 单态调用点直跳与内联
- 依据：KB §7「Polyvariant devirtualization is a 38% speed-up」、多态内联 18%。
### D6. OSR：循环前置块入口
- 依据：KB §7「compiles a separate FTLForOSREntry version whose entrypoint is the loop preheader」。

## Risks / Trade-offs
- [Value 迁移影响面大] → 按 crate 内单写者串行分片：value/gc → object → vm → jit；每片差分全绿后再进下一片。
- [内联后 shape 失效] → 守卫失败一律走原算法；epoch/shape 双检。
- [元素种类转换] → 只向更一般种类转换，转换后旧代码经守卫失效。
- [既有通过线回退] → farm 三轮中位数，>5% 回退不收口。

## Migration Plan
1. W1：D1（Value 表示 + GC 句柄 + 帧根），差分全绿。
2. W2：D2 + D3（CLIF 内联属性/元素），性能门。
3. W3：D4（基线层）。
4. W4：D5 + D6（调用内联、OSR），性能门与收口。

## Open Questions
- D1 选 NaN-boxing 还是 tag+payload：W1 首片用两版微基准对比后定。
- 基线层的编译耗时预算：W3 实测后定。
