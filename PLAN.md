# baojs — mozjs 纯 Rust 化子项目（性能优化版）

> 来源：用户裁决 2026-12-08「我们自己开个子项目来实现 mozjs 的 rust 化，而且性能优化版」。
> 状态：**设计规划阶段（P0）**——本文档是子项目唯一计划真源，随波次推进持续维护更新。
> 独立仓库形态：本目录（`/home/putao/code/rust/baojs`）是独立 git 仓库，不进 bao 主 workspace（评估结论见 bao 仓 `eval/mozjs-pure-rust-evaluation.md`，分支 `pure-rust-eval`）。

## 一、目标与定位

**目标**：自研一个纯 Rust 的 JavaScript 引擎，最终替代 bao 依赖链中的 SpiderMonkey（`vendor/mozjs`，实测 1799 个 C/C++ 文件），且以性能为第一设计约束（用户点名「性能优化版」）。

**性能目标的现实基线**（引用 bao 仓 eval 文档实测/调研结论）：
- 唯一活跃的纯 Rust 引擎 boa 0.22.0 无生产级 JIT（试验性 IR），compute-bound 负载预期落后 SM153（Warp/Baseline/Ion）10–50×。
- 因此本子项目的差异化定位 = **JIT-first 架构**：从第一天起把「分层编译 + Cranelift 后端」作为主线设计，而不是先写解释器再补 JIT。
- Intl 底层复用 ICU4X 2.3 线（boa_engine 0.22.0 已实测消费 `icu_calendar/casemap/collator/datetime/decimal/list/locale/normalizer/plurals/provider/segmenter/time ~2.3.0`，与 bao 主树 `icu_capi =2.3.0` 同线），无版本冲突面。

## 二、架构分层（性能优化版设计）

```
┌────────────────────────────────────────────────────┐
│ baojs_api        —— 对外 API（JSContext/Realm/Value） │
├────────────────────────────────────────────────────┤
│ baojs_runtime    —— 事件循环/微任务/job queue        │
├────────────────────────────────────────────────────┤
│ baojs_engine     —— 执行引擎核心                     │
│  ├ parser (boa_parser 或自研, P0 决策点)             │
│  ├ bytecode + tiering manager (baseline→opt)        │
│  ├ interpreter (tier-0, 字节码直译)                  │
│  └ jit (tier-1, Cranelift 代码生成; P2 起)           │
├────────────────────────────────────────────────────┤
│ baojs_gc         —— GC（分代 + 增量；设计先于实现）    │
├────────────────────────────────────────────────────┤
│ baojs_intl       —— Intl 面（ICU4X 2.3 Rust API 直连）│
└────────────────────────────────────────────────────┘
```

关键设计决策（P0 锁定，变更须回写本文档）：
1. **JIT 后端选 Cranelift**（成熟 crate、Wasmtime 生产验证、纯 Rust）——不手写机器码生成器（复用优先铁律）。
2. **GC 先做分代标记清扫 + 增量屏障**，接口按「未来可换并发三色」设计；unsafe 面集中在 gc crate。
3. **解释器 tier-0 用字节码寄存器机**（对标 SM Baseline 的 operand 栈换寄存器化），不做 AST-walking。
4. **spec 真源 = TC39 test262**；每次波末跑 test262 子集做 parity 门。
5. **对拍 oracle = boa 0.22.0 与 SM153（farm 同机）**：性能与正确性双对拍，禁自评。

## 三、波次路线图

| 波 | 内容 | 验收门 |
|---|---|---|
| P0（本波） | 设计规划落档（本文档 + 总计划）；workspace 骨架 | 文档评审通过；crate 骨架 `cargo check` 绿 |
| P1 | parser 决策（复用 boa_parser vs 自研）+ 字节码定义 + 最小解释器（表达式/语句/函数） | test262 冒烟子集 ≥500 用例通过；farm bench 基线落盘 |
| P2 | 完整 ES2020 语义面（闭包/原型/异常/生成器）+ GC v1（分代 MS） | test262 覆盖率目标 ≥60%；无泄漏 soak |
| P3 | Cranelift JIT tier-1 + tiering 策略（热点计数/去优化框架） | compute-bound bench 对 boa ≥10×，对 SM153 Baseline ≥0.5×（farm 同机实测） |
| P4 | Intl（ICU4X 直连）+ 模块/异步/微任务 | Intl 子集对拍 SM153 parity |
| P5 | servo 接入可行性评估（codegen 桥层设计）——**宪法级，需用户显式裁决后才动 bao 主树** | 评估报告 + 用户裁决 |

## 四、性能工程纪律（贯穿）

- bench 一律 farm 同机跑（禁本机 cargo），载体与指标在 P1 落盘后冻结进 `bench/`。
- 每波收口产出性能回归表（vs 上一波 + vs boa/SM153 双基准），性能回退 >5% 禁收口。
- 优化只走 profile 驱动（perfetto/perf 实测热点），禁凭直觉优化。

## 五、维护协议

本计划是活文档：每波收口时更新「波次路线图」的验收门勾选状态与新发现（坑/决策变更），同步在 bao 仓 `eval/full-rust-ification-plan.md` 的 mozjs 行登记子项目进度。
