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

## Result

| workload | baojs ns/op | boa ns/op | boa ratio | boa ≥10× | sm153 ns/op | sm153 ratio | sm153 ≥0.5× |
|---|---:|---:|---:|---|---:|---:|---|
| arith-loop | 6,487.4 | 166,057.9 | 25.60× | pass | 134,559.8 | 20.74× | pass |
| bitwise-loop | 4,010.2 | 58,830.6 | 14.67× | pass | 83,736.6 | 20.88× | pass |
| compare-branch | 10,567.4 | 110,372.8 | 10.44× | pass | 71,709.5 | 6.79× | pass |
| string-concat | 26,205.4 | 112,082.3 | 4.28× | **fail** | 40,203.0 | 1.53× | pass |
| function-calls | 76,746.9 | 308,700.7 | 4.02× | **fail** | 143,737.3 | 1.87× | pass |
| fib-recursion | 1,305,345.4 | 4,972,669.8 | 3.81× | **fail** | 3,843,312.3 | 2.94× | pass |
| array-index | 203,220.4 | 391,770.2 | 1.93× | **fail** | 205,983.3 | 1.01× | pass |
| object-property | 97,208.8 | 143,885.4 | 1.48× | **fail** | 90,499.0 | 0.93× | pass |

**Gate verdict：11/16 行 `gate_pass:true`。** sm153 侧 8 行全部通过；boa 侧 3 行通过，5 行未达 ≥10×
（上表加粗）。此前 `jit-stage-c-perf-architecture/tasks.md` 检查点 2 记录的「8/16」是误计，已在该文件订正。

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

## 字节码取证（2026-12-26）

用 `jit_differential` 的调试用例导出了 4 个 workload 的字节码，结果如下。这些脚本顶层的 `var`
都是全局绑定，每次读写对应一条 `GetGlobal` / `SetGlobal`。

- **object-property**（循环体 pc 10–26）：`GetGlobal i`、比较、`GetGlobal o` ×2、`GetProp o.x`、
  `GetGlobal i`、`Add`、`SetProp o.x`、`Move`、`GetGlobal i`、`Add`、`SetGlobal i`、`Move`、`Jump`。
- **string-concat**（pc 8–22）：`GetGlobal i`、比较、`GetGlobal s`、`Const`、`Add`、`SetGlobal s`、
  `Move`、`GetGlobal i`、`Add`、`SetGlobal i`、`Move`、`Jump`。
- **array-index** 第一段循环（pc 10–27）：`GetGlobal i`、比较、`GetGlobal a`、`GetGlobal i`、
  `ToPropertyKey`、`GetGlobal i`、`Mul`、`SetElem`、`Move`、`GetGlobal i`、`Add`、`SetGlobal i`、`Move`、`Jump`。
  第二段循环（pc 33–50）每迭代读 `a` 两次，并含 `GetProp a.length` 与 `GetElem`。
- **function-calls**（pc 14–28）：`GetGlobal i`、比较、`GetGlobal inc`、`GetGlobal v`、`Call`、
  `SetGlobal v`、`Move`、`GetGlobal i`、`Add`、`SetGlobal i`、`Move`、`Jump`。

对应到代码（`crates/interpreter/src/jit/`）：

1. 全局绑定的 IC 目前只缓存 Number 值（`compiler.rs` 的 `GetGlobal` 降级先调 `get_global_number`，
   失败后直接走 `get_global` 全路径）。对象、字符串、数组、函数类型的全局变量每次读写都走全路径。
   上面的 5 条线在每次迭代中都有 1–3 次这类读写。
2. `jit_helper_get_prop_ic` 与 `jit_helper_set_prop_ic` 在判断缓存是否命中之前，先做了
   `PropertyKey::from_string` 和 shape 索引的哈希查找；命中时这些工作是多余的。
3. `SetElem` 的数字键快路径要求 key 寄存器静态为 Number。array-index 的字节码先执行 `ToPropertyKey`
   把索引变成字符串，所以快路径不命中，回落到解析字符串键的全路径。
4. `jit_helper_binary` 的字符串 `Add` 调用 `a.concat(b)`，每次新建 rope 节点。stage C 加的
   `append_owned` 只在 `jit_helper_add` 的 `dst == lhs_slot` 分支生效，而 `jit_helper_binary` 没有接入。
5. fib-recursion 与 function-calls 的每次调用成本在 150 ns 以上，其中框架部分（寄存器数组出池入池、
   入口检查、写回）与被调函数自身各占多少，还没有分项数据。

第 1–4 项是 helper 层可以处理的缺口，不需要改动 Value 的内存布局。第 5 项需要先在 farm 上做分项计时。
这些缺口的处理已立项为 change `jit-gate-helper-fast-paths`。处理后的实测结果决定剩余差距，
在此之前，这 5 条线不再登记为「架构边界残留」。

## Verification chain（正确性）

- `jit_differential`：farm 35/35 通过（master `3325f84` 的已提交版本）。
- 上述 farm 全链退出码均为 0；`rustfmt --edition 2024 --check` 对 stage C 触及的文件返回 0。
- 已登记的缺陷修复（均在 `jit_differential` 有用例）：realm 内建属性丢失、`ordinary_delete_own`
  复活已删除键、Cranelift 校验错误（HELPERS 参数个数不符、块缺少终结指令）、数组元素写 helper 的
  `RefMut` 重借用 panic。

## 未验证事项

- stage C 触及文件的 soak 泄漏测试在本检查点没有重跑。
- 本报告的性能数字来自单次 farm 运行，没有做多次采样。
