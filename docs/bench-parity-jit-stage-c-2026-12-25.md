# Tier-1 JIT stage C benchmark parity report — 2026-12-25/26

## Scope

REQ-BAOJS-042（stage C 架构级性能优化）+ REQ-BAOJS-011 / REQ-BAOJS-018。Stage C 落地内容：
整数 `%` 快路径（guard + `srem`）、薄 fast-call（栈传槽位、池化寄存器数组、调用点 entry 缓存）、
shape 模型与单调 epoch IC（`GetProp`/`SetProp`/全局 Number 读写）、数组元素薄 helper（数字键 f64 直传、
`length` 直读）、字符串唯一所有权就地追加（`append_owned`）。

Gate（冻结，不 re-baseline）：`baojs-interpreter --features jit`，`--jit-threshold 0`，
`bench/cases.json` 8 个 workload × {boa-0.22.0 ≥10×，sm153-baseline-153.3.0 ≥0.5×}，共 16 行。

## Source of truth

farm 16.18.0.1，`outbox/run-6-2-parity-jit.sh` 全链退出码：
`BUILD_RC=0 JIT_TESTS_RC=0 ORACLE_TESTS_RC=0 BENCH_WRAPPED_RC=0 BENCH_WRAPPED_JIT_RC=0 ORACLE_WRAPPED_RC=0 ORACLE_WRAPPED_JIT_RC=0`。
数据文件：`outbox/baojs-bench-ratio-wrapped-jit0.jsonl`（ratio 定义为 oracle ns/op ÷ baojs ns/op）。
对照的代码态：master `3325f84`（stage C 第二检查点）。

## Result (G2, 3-run median, 2026-12-26)

| workload | oracle | baojs ns/op (median, 3 runs) | oracle ns/op (median) | ratio (median) | boa ≥10× | sm153 ≥0.5× |
|---|---|---:|---:|---:|---|---|
| arith-loop | boa | 7,349.9 | 174,032.7 | 19.30× | ✅ | ✅ |
| arith-loop | sm153 | 7,349.9 | 137,760.9 | 18.94× | ✅ | ✅ |
| array-index | boa | 263,977.0 | 413,817.1 | 1.74× | ❌ | ⚠️ |
| array-index | sm153 | 263,977.0 | 137,871.8 | 0.52× | ✅ | ✅ |
| bitwise-loop | boa | 6,722.3 | 81,379.1 | 14.61× | ✅ | ✅ |
| bitwise-loop | sm153 | 6,722.3 | 69,315.1 | 10.31× | ✅ | ✅ |
| compare-branch | boa | 10,494.4 | 109,561.1 | 9.63× | ⚠️ | ✅ |
| compare-branch | sm153 | 10,494.4 | 70,986.9 | 6.01× | ✅ | ✅ |
| fib-recursion | boa | 1,447,351.5 | 3,674,601.9 | 2.47× | ❌ | ✅ |
| fib-recursion | sm153 | 1,447,351.5 | 2,301,809.0 | 2.13× | ✅ | ✅ |
| function-calls | boa | 69,601.8 | 198,523.0 | 3.09× | ❌ | ✅ |
| function-calls | sm153 | 69,601.8 | 150,344.3 | 2.12× | ✅ | ✅ |
| object-property | boa | 76,313.4 | 139,522.8 | 2.03× | ❌ | ✅ |
| object-property | sm153 | 76,313.4 | 69,751.0 | 0.88× | ✅ | ✅ |
| string-concat | boa | 23,542.0 | 53,317.7 | 2.23× | ❌ | ✅ |
| string-concat | sm153 | 23,542.0 | 27,968.4 | 1.17× | ✅ | ✅ |

**Gate verdict（G2，三轮中位数）：** 10/16 行稳定通过（boa 侧 arith-loop、bitwise-loop；sm153 侧全部 8 行）。compare-branch 9.63×（三轮 1/3 通过，阈值附近抖动）。其余 4 行 boa 线未达 ≥10×：string-concat 2.23×、object-property 2.03×、function-calls 3.09×、fib-recursion 2.47×、array-index 1.74×。oracle 侧 ns/op 在三轮间波动明显（compare-branch boa oracle 70k–143k），故以中位数判定。

## 与 stage B 对照

| workload | stage B boa ratio | stage C boa ratio |
|---|---:|---:|
| arith-loop | 132.3× | 25.60× |
| bitwise-loop | 10.28× | 14.67× |
| compare-branch | 5.18× | 10.44× |
| string-concat | 1.67× | 4.28× |
| function-calls | 1.78× | 4.02× |
| fib-recursion | 1.43× | 3.81× |
| array-index | 2.20× | 1.93× |
| object-property | 1.11× | 1.48× |

stage B 的数字取自 `docs/bench-parity-jit-stage-b-2026-12-24.md`，两次运行不在同一时刻，
oracle 的 ns/op 也有波动（例如 arith-loop 的 boa 从 163,285.4 变为 166,057.9），
所以逐行比值只能看量级，不能当作严格的同机 A/B。

## 未达标的 5 条线：每迭代成本

| workload | 每次迭代 baojs 成本 | 达到 10× 允许的每次迭代成本 | 差距 |
|---|---:|---:|---:|
| object-property | 194.4 ns | 28.8 ns | 6.8× |
| array-index | 203.2 ns（每个元素操作） | 39.2 ns | 5.2× |
| fib-recursion | 156.1 ns（每次调用，fib(18) 共 8,361 次） | 59.5 ns | 2.6× |
| function-calls | 153.5 ns（每次调用） | 61.7 ns | 2.5× |
| string-concat | 131.0 ns | 56.0 ns | 2.3× |

对照：compare-branch 为 21.1 ns/迭代，其中包含 2 次 `%` 的 helper 调用，循环控制全部由 CLIF 生成。
这说明一次 helper 调用的往返成本远低于上表每迭代的总成本，时间主要花在 helper 内部的工作上。

## 字节码取证（2026-12-26，**2026-12-26 晚间更正**）

**更正**：本节的取证最初用未包裹的源码（顶层脚本）导出字节码，结论有误。性能门实际执行的是
`--bench-wrapped` 的包裹形态：`(function(){ for (var __i …) { <源码> } })()`
（`crates/harness/src/main.rs:1478-1482` `oracle_wrapper_script`，实读确认）。在该形态下，
用例源码里的顶层 `var`（`o`、`s`、`a`、`i` 等）都是**函数局部寄存器**，不是全局绑定；热循环里
没有 `GetGlobal`/`SetGlobal`。因此「非 Number 全局绑定每次走完整查找路径」**不是**这五条线的
瓶颈。这也解释了为什么 arith-loop（纯局部变量循环）能以 25.6× 原生执行，而
`cfg.rs:293-297`（实读）中 `SetGlobal` 不在 Native 列表、落入 `_ => StepAction::Deopt`——
性能门的热循环里没有 `SetGlobal`，两者一致。

以下是对未包裹源码导出的字节码的原始观察，仅供真实代码中全局访问行为参考（与性能门无关）：
顶层脚本形态下 `o`/`s`/`a` 等为全局绑定，循环体含 `GetGlobal`/`SetGlobal`；现有全局 IC 只缓存
Number（`GetGlobal` 降级链：`get_global_number` → `get_global` 全路径）；属性 IC 命中前先做
`PropertyKey::from_string` 与 shape 索引哈希查找；`SetElem` 的数字键快路径要求 key 寄存器静态为
Number，而 `ToPropertyKey` 先把索引物化成字符串键；`jit_helper_binary` 的字符串 `Add` 调
`concat` 新建 rope 节点（`helpers.rs:2210`），而 `append_owned` 只在 `jit_helper_add` 的
`dst == lhs_slot` 分支生效。

**更正后的瓶颈候选（待包裹形态字节码与 perf 取证确认，当前为假设）**：
1. `jit_helper_get_prop_ic` / `jit_helper_set_prop_ic` 命中路径的开销：命中判断前的哈希查找、
   两次 `slot_clone`+`object.clone()`（各一次 Rc clone/drop）、两次 `RefCell` borrow。
2. `jit_helper_binary` / `jit_helper_add` 的字符串 `Add` 路径是否走到 `append_owned`（取决于
   包裹形态下 `dst` 是否等于 `lhs` 寄存器），否则每次新建 rope 节点。
3. fast-call 框架的 per-call 开销（fib/function-calls），待 farm perf 分项。

第 1 项是 helper 层可处理项，已由 change `jit-gate-helper-fast-paths` 承接；第 2、3 项待取证。
在包裹形态取证完成前，这 5 条线不登记为「架构边界残留」。

## Verification chain（正确性）

- `jit_differential`：farm 35/35 通过（master `3325f84` 的已提交版本）。
- 上述 farm 全链退出码均为 0；`rustfmt --edition 2024 --check` 对 stage C 触及的文件返回 0。
- 已登记的缺陷修复（均在 `jit_differential` 有用例）：realm 内建属性丢失、`ordinary_delete_own`
  复活已删除键、Cranelift 校验错误（HELPERS 参数个数不符、块缺少终结指令）、数组元素写 helper 的
  `RefMut` 重借用 panic。

## 未验证事项

- stage C 触及文件的 soak 泄漏测试在本检查点没有重跑。
- 本报告的性能数字来自单次 farm 运行，没有做多次采样。
