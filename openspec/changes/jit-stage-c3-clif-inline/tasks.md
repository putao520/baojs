# Tasks (jit-stage-c3-clif-inline)

REQ 锚：REQ-BAOJS-042（groundedIn → PRD-REQ-BAOJS-019）。授权：用户 2026-12-26 verbatim「授权你有全部重构和全量架构调整的权利」。

## 1. W1 — Value 表示迁移（crates/interpreter 单写者串行）
- [ ] 1.1 `value.rs`/`gc.rs`：`Value` 改为固定 64 位表示，GC 句柄（索引+代）替代 `Rc` 引用计数的跨帧克隆；帧作为根整体登记。验收：既有 jit_differential 与 lib 测试全绿（farm）。
- [ ] 1.2 `object.rs`/`shape.rs`：`slots` 按 D1 表示存储；`invalidate_shape` 语义不变。验收：shape/IC 差分全绿。
- [ ] 1.3 `vm.rs`/`jit/*`：寄存器数组、帧池、helper 签名随 D1 调整；`jit_park_registers` 改为帧根登记。验收：全量 farm 链 RC=0；性能门三轮中位数不回退 >5%。

## 2. W2 — CLIF 内联属性与元素
- [ ] 2.1 `jit/compiler.rs`：GetProp/SetProp 命中路径生成 shape 守卫 + 偏移读写；miss 进 helper。验收：差分用例（形状变更/字典模式/accessor）全绿；object-property 中位数提升。
- [ ] 2.2 数组 packed-double/general 两种表示 + GetElem/SetElem 内联。验收：差分（hole/越界/非数字元素）全绿；array-index 中位数提升。

## 3. W3 — 基线层
- [ ] 3.1 字节码→机器码单遍编译器，复用解释器帧；tiering 阈值。验收：解释器→基线差分全绿；bench 无回退。

## 4. W4 — 调用内联与 OSR
- [ ] 4.1 单态调用点直跳 + 热 callee 内联。验收：fib-recursion / function-calls 中位数提升；差分全绿。
- [ ] 4.2 循环前置块 OSR 入口。验收：长循环用例差分全绿。

## 5. 收口
- [ ] 5.1 farm 全链三轮中位数；16/16 `gate_pass:true` 则勾选 `jit-stage-c-perf-architecture` 6.1/6.2；否则按残差证据登记。
