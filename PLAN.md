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

## 六、P1 进度注记（2026-12-08，**未标完成**）

**状态**：源码与载体已落盘（静态编写）；构建、测试、farm bench 与 test262
执行尚未进行，因此 6.1 不勾选，P1 验收门（≥500 用例通过 + bench 基线落盘）
未宣称达标。

**已落盘**

- `crates/bytecode/`：寄存器字节码指令集、`Program`/`Chunk`、常量池、
  locals/行号表、LEB128 encode/decode（`leb128 0.2.7`，DWARF LEB128）。
  含 `ResetLexical`（opcode 28）：在每次真正进入块、`for (let …)` 头部和
  `switch` CaseBlock 时把该作用域的词法槽重新置入 TDZ，`const` 同受重置且
  之后仍只读；函数参数与 `var` 槽不参与重置。
  编译器侧的正负回归（while/do/for/continue/嵌套/switch 重入、TDZ、const
  只读、switch 判别式外层作用域）已静态写入 `crates/interpreter/src/lib.rs`，
  尚未运行。
- `crates/interpreter/`：`boa_parser 0.22.0` 驱动的 AST→字节码 compiler、
  寄存器 VM、UTF-16 `JsString`、数值转换和对象/数组骨架；不内建
  test262 `assert` 替代品。
- `crates/harness/`：test262 runner（frontmatter 驱动期望、sloppy/strict
  变体、真实路径清单）与 bench runner；runtime 负例先独立编译，编译阶段
  错误不算运行期通过；parse 负例与 runtime 负例、正例分开计数。
- `crates/interpreter/src/builtins.rs`：test262 专用 host 初始化与普通
  `install` 分离。`print` 是真实 host 函数（输出第一参数）；`$262` 为显式
  HostApi 对象，`global` 用 Weak 句柄指回真实 global（避免 `Rc` 环）；六个
  必需 API 未实现时被标记 unavailable 并让 `host_face_ready()` 为 false，
  直接访问返回 `unsupported(host-api)`，不放占位函数；`IsHTMLDDA` 为可选
  feature，不做必需项。
- `crates/harness/data/test262-smoke.json`：固定 revision
  `169bb1606b2fa39589677883e833eb5ebf210cd9` 的 **5,451** 条真实路径
  （1,201 正例 + 4,250 parse 负例），仓库自检路径可复现。
- `bench/cases.json`：8 个 P1 形态 workload；**无任何伪造测量值**，
  `measured:false`，farm 波末才允许写基线。
- `docs/parser-decision.md`：复用 `boa_parser` 0.22.0 的书面结论与依据。
  **结论一句话**：P1 复用 `boa_parser 0.22.0`（crates.io 直连，`Unlicense OR
  MIT`），只把它当编译期组件藏在 `baojs-interpreter::compiler` 之后；理由是
  它覆盖完整 ES 文法/early error/作用域分析且不在执行热路径上，自研 parser
  的语法面风险远大于收益。字节码与 VM 不依赖 `boa_ast`，后续可替换 parser。
- **AC04 回写锚**：`baojs/PLAN.md` 已回写；`bao` 主树的
  `eval/full-rust-ification-plan.md` #1 行 **未改**——本任务硬约束「bao 主树
  任何文件禁改」，需主会话授权后才能补写。
- `crates/bytecode/BYTECODE.md`：格式文档；已修正 global name table 不一致。
- `.gitignore`：排除 `/target` 与 `/Cargo.lock`。这两个路径在本会话出现时
  未执行任何 cargo 命令，来源未定谳；按纪律不删文件，farm/构建时重新生成。
- `PLAN.md`：本进度注记（不改变 P0 设计决策）。

**P1 边界（按 2026-12-08 修订）**

- 仅非捕获函数：函数声明/表达式、参数、调用、返回、全局递归。
  同一 `Realm` 的跨脚本全局函数/`var` 可见（帧携带自身 `Program`）；
  捕获外层绑定（闭包）、`upvalues`、`this`、`arguments` 均显式
  `Unsupported`，P2 再实现。
- 异常/`throw`/`try`/原型/`new`/`instanceof`/生成器/async/类/解构/
  模板/展开/正则均为显式 `Unsupported`，不做静默降级。
- 无 GC：堆值用 `Rc`；循环泄漏与分代 GC 属 P2。数组容量超过 1,000,000
  时显式 `RangeError`（无 GC 下防止宿主内存耗尽），不做静默截断。
- 对象→原始值转换、原型属性查找、原始值属性访问/写入、字符串方法等均显式
  `Unsupported`，不返回伪造的 `undefined`。
- 严格模式只覆盖可安全实现的最小面（注入 `"use strict"` 后的解析 early
  error、对未声明全局赋值抛 ReferenceError）；其余 strict 语义未假装覆盖。

**未验证项（禁止标通过）**

- 未运行 `cargo build/test/check/clippy`；编译正确性、VM 语义与清单通过数
  均待 farm V 波单路验证。
- test262 runner 的源码按官方顺序安排在同一 realm 加载 `assert.js`、
  `sta.js` 和额外 includes，但必须先通过完整 host 检查；当前缺失必需 host
  API，正例与 runtime 负例在加载 harness 之前即报 `unsupported(host-environment)`。
  清单中的 `harness_mode=official` 是目标协议标识，不是官方环境已加载或测试
  通过的证据；不使用原生断言桥，也不伪造 PASS。
- 普通 `Realm::new()` 不安装 test262 host；独立 `Realm::new_test262()` 的源码
  安装真实输出第一参数的 `print` 和以弱引用指向真实 global 的 `$262.global`。
  其余必需 `$262` API 尚不可用，直接访问报告 `unsupported(host-api)`；因此
  `host_face_ready()` 为 false。可选 `IsHTMLDDA` 不作为必需项，其 feature
  用例被显式跳过。这些行为均尚未经过编译和运行验证。
- 即使补齐 host，官方 harness 还依赖当前 compiler 明确不支持的异常/原型等
  语言能力（如 `try`、`throw`、`new`、`this`、`instanceof`）；不能把 host
  门修复等同于官方 harness 可执行。parse 负例只作 `parser-only` 证据单独
  计数，runtime 负例单独统计且编译阶段错误不算运行期通过；均未实跑。
- bench 只有载体与 workload，无基线数字；**≥500 官方用例通过与 farm bench
  两项验收门均未满足**。
- 若 V 波要跑 test262，`--test262-root` 必须指向固定 revision 的 git
  checkout；runner 会校验 `HEAD` 与 tracked 工作树干净，避免用错/改过的语料。
- `PLAN.md` 的本段只是进度注记，不改变 P0 设计决策与波次边界。
- test262 清单的 4,770 条路径已用 Git blob SHA-1 与固定 revision 的
  GitHub tree 对拍（0 mismatch）；其余 681 条因 API tree 截断不在清单中，
  已抽样通过 raw.githubusercontent 固定 revision 内容对拍。完整 5,451 条
  路径均在本地固定版本 checkout 中存在。

## 七、P1 farm V 实测（2026-12-09，**BOA 形态证据，已被 §九 重跑取代**）

**执行形态**：test262 因 farm 直出网络不可靠改由本机浅克隆固定 revision
（`169bb1606b2fa39589677883e833eb5ebf210cd9`，57,283 文件，tracked dirty=0）
后 rsync 到 farm；容器内单路执行 build → workspace tests → test262 全清单 →
bench。证据日志：bao 仓 `.claude/v-farm-baojs-p1-2.log` 与
`.claude/baojs-test262-results.jsonl`（5,451 行）。

| 步骤 | 结果 | 说明 |
|---|---|---|
| build | ✅ BUILD_RC=0 | 前置修复：compiler.rs 四处 E0308（`match key` 表达式语句臂值 `emit(...)?` 返回 `usize`，补 `;`）+ 移除未用 import `FunctionExpression`；同类横扫残留 0 |
| workspace tests | ✅ TESTS_RC=0 | **23 passed / 0 failed**（bytecode 4 + harness 1 + interpreter 18） |
| test262（5,451 条，revision 169bb16） | ⚠️ T262_RC=1 | `positive`：pass=0，1,201 条全 `unsupported(host-environment)`（P1 缺 `$262` 必需 API，**官方正例门仍不达，>0 也没有**）；`negative_runtime` 全 0（清单内无此类）；`parse_negative`：**parse_pass=4,240 / parse_fail=10** |
| bench | ✅ BENCH_RC=0 | 8 workload 全部 `status:"ok"`，真实基线已落 `bench/baseline.json`（`measured:true`） |

**10 个 parse_fail 明细**（全部「expected a parse error but parsing succeeded」，
均为 parser-only 证据，非官方 PASS）：
1. `language/expressions/assignment/dstr/obj-rest-before-comma-invalid.js`
2. `language/statements/for-in/dstr/obj-rest-before-comma-invalid.js`
3. `language/statements/for-of/dstr/obj-rest-before-comma-invalid.js`
4. `language/statements/await-using/syntax/with-initializer-case-expression-statement-list.js`
5. `language/statements/await-using/syntax/with-initializer-default-statement-list.js`
6. `language/statements/using/syntax/using-invalid-switchstatement-caseclause.js`
7. `language/statements/using/syntax/using-invalid-switchstatement-defaultclause.js`
8. `language/statements/using/syntax/using-not-allowed-at-top-level-of-script.js`
9. `language/statements/using/syntax/with-initializer-case-expression-statement-list.js`
10. `language/statements/using/syntax/with-initializer-default-statement-list.js`

**归属待查明**（尚未定性）：两簇语法面（对象 rest 后逗号应报错；`using` /
`await using` 声明的位置限制）是 boa_parser 0.22.0 的语法覆盖缺口，还是本仓
compiler/harness 层的期望映射问题，需查 boa_parser 0.22.0 源码与上游 changelog
后才能立结论；在此之前按「未知归属」登记，不猜测。

**P1 验收门状态**：≥500 官方正例通过 = **未达**（0 条，host 缺 `$262` 必需
API，属 P1 边界内既有已知限制，见 §六）；farm bench 基线落盘 = **已达成**。
6.1 不勾选。

## 八、BOA 依赖裁决（2026-12-09，**P1 整改完成，§九 验证通过**）

用户裁决（verbatim）：「我不是早就决策自己开发MOZJS吗，禁止使用BOA系列库，
你哪来的这个东西」。P1 静态落盘波产出的 §六/`docs/parser-decision.md` 所载
「复用 boa_parser 0.22.0」决策**违反本裁决，已作废**（parser-decision.md 已标
SUPERSEDED；REQ-PURE-013 AC1 已修订为自研定案 + cargo tree 零 BOA 断言）。
（归属取证：该文件与 `crates/` 均为 untracked 无 git 历史、mtime 2026-12-08
22:25——波次归属成立；作者归属**未核实**，session 检索超预算不可用，登记为
待验证，不作进一步定性。）

整改范围（实测）：`bytecode`/`harness` crate 零 BOA 依赖不受影响；唯一触点 =
`interpreter` crate 的 `compiler.rs`（boa_ast 消费面）与 `Cargo.toml` 三依赖
（boa_ast/boa_interner/boa_parser）。整改 = 自研 parser（手写 lexer + 递归下降，
自有轻量 AST，覆盖现 compiler.rs 消费的全部 boa_ast 文法面）+ compiler.rs 重接
自有 AST + 去 BOA 三依赖。**§七 的 farm V 证据（23 tests/bench 基线/4240
parse_pass）基于 BOA 形态，整改后全部重跑作废重立**；`bench/baseline.json`
在整改验证前视为过期基线（BOA 形态），重验后覆盖。§七 的 parse_fail 归属
问题随 BOA 退役而消解（自研 parser 不受 boa_parser 语法面约束）。

**整改交付物（2026-12-10 实测）**：`crates/interpreter/src/parser/` 五文件
（`mod.rs`/`span.rs`/`ast.rs`/`lexer.rs`/`parser.rs`，parser.rs 111KB 递归下降）
+ `compiler.rs` 重接自有 AST（99KB，@trace REQ-PURE-013）+ `Cargo.toml` 仅依赖
`baojs-bytecode`（零 boa_*）。验证见 §九。

## 九、P1 整改后 farm V 重跑（2026-12-10，BOA-free 形态证据）

**执行形态**：farm 自管 compose 项目 `bao-baojs-v`（`~/build-farm/baojs/`），
镜像 `bao-build:ubuntu24`；容器 env 钉 `RUSTUP_HOME=/usr/local/rustup`、
`CARGO_HOME=/usr/local/cargo`、`RUSTUP_TOOLCHAIN=nightly-2026-07-20`（首跑
BUILD_RC=1 根因=rustup 无默认 toolchain；此三 env 为修复）。
单路链：build → `cargo tree -p baojs-interpreter` 零 BOA 断言 → tests →
test262 全清单 → bench。证据日志：bao 仓 `.claude/v-farm-baojs-rerun2.log`。

| 步骤 | 结果 | 说明 |
|---|---|---|
| build | ✅ BUILD_RC=0 | 自研 parser + 重接 compiler，release profile |
| cargo tree 零 BOA | ✅ TREE_RC=0 / **BOA_HITS=0** | `cargo tree -p baojs-interpreter` 中 `boa_` 行 0 条（REQ-PURE-013 AC1 验收项） |
| workspace tests | ✅ TESTS_RC=0 | **23 passed / 0 failed**（bytecode 4 + harness 1 + interpreter 18；语义面与 BOA 形态保持） |
| test262（5,451 条，revision 169bb16） | ⚠️ T262_RC=1 | `positive` 仍 0（1,201 条全 `unsupported(host-environment)`，P1 边界）；`parse_negative`：**parse_pass=2,283 / parse_fail=1,967**——自研 parser 语法面覆盖缺口的如实计量（P1 parser 只覆盖 compiler 消费的合法文法子集，非法文法尚未全量拒绝） |
| bench | ✅ BENCH_RC=0 | 8 workload `status:"ok"`；`bench/baseline.json` 已按自研 parser 形态重立（旧 BOA 形态基线作废） |

**P1 验收门状态（不变）**：≥500 官方正例通过 = **未达**（host 缺 `$262` 必需
API + P2 异常/原型面，见 §六）；farm bench 基线落盘 = **已达成**。6.1 不勾选。
**新增待办（P2 承接）**：parse_negative 1,967 条未拒绝属 parser 严格性缺口
（非 P1 门），列为 P2 parser 严格化工作项（early error / 声明位置限制 / ASI
边界等），禁止在本波内宣称为已覆盖。

## 十一、P2 切片 2 farm V 验证（2026-12-10，闭包+arguments，9 轮收敛）

**切片范围**：闭包 upvalue 捕获（读/写/多层嵌套/多闭包共享/循环 let per-iteration/
var 共享/IIFE/try 正交）+ arguments 类数组对象（索引/length/Annex B 联动/
strict 无联动/额外与缺失参数）+ JSON/early-error 从切片 1 带入（切片 1 未
闭合的 3 例 try/catch early error 在本切片前已修回绿）。

**upvalue 载体设计**（切片 2 交付）：帧创建时对被捕获槽装箱为
`Rc<RefCell<BindingCell>>`（值 + initialized + mutable）；`Chunk.upvalues:
Vec<UpvalueSource>` 描述来源三态 `Local(slot)` / `Upvalue(index)` /
`SelfValue`；`MakeFunction` 按来源读取当前帧 cell 并共享给闭包，非拷贝
语义。opcode 新增 36 FreshCell / 37 GetUpvalue / 38 SetUpvalue；`Local` 增
`cell` 字段；`Chunk` 增 `upvalues/arguments_slot/parameter_map/self_capture`；
BYTECODE.md 已记录。

**9 轮 farm V 收敛轨迹**（日志 `.claude/v-farm-baojs-p2{g,h,i}.log`）：
p2g BUILD=101（vm.rs `u32` 误解引用 + compiler.rs `slots` 缺 mut）→
p2h BUILD=101（lib.rs `json_stringify_null_and_tojson_boundary` 重复定义
:716/:836）→ **p2i 全绿**。

**p2i 终态**：BUILD_RC=0；`cargo tree` BOA_HITS=0；TESTS_RC=0——
**42 passed / 0 failed**（bytecode 7 + harness 1 + interpreter 34；切片 2
新增 16 条闭包/arguments 测试 + 既有 26 条零回归）；parse_negative 2,283/1,967
（try early-catch 3 例保持修回绿）；BENCH_RC=0（8 workload 全 ok；bench
基线更新为切片 2 形态）。

**P2 剩余切片**（REQ-PURE-015 AC2/AC3/AC4）：parser 严格化（1,967 条收敛）→
GC v1（分代标记清扫+增量屏障）→ 官方 host API（`$262` 面，positive 解锁
前提）。

## 十二、P2 切片 3（parser 严格化）farm V 验证（2026-12-10，两执行体接力，12 轮收敛）

**切片范围**：test262 parse-negative 1,967 条未拒绝收敛——early error 族
（重复绑定/声明位置限制/ASI 边界/字面量与表达式严格性/语句严格性/块作用域/
全局代码/标识符/标识符解析）+ class body 真解析（heritage/constructor 重复/
字段/方法/存取器/private 名环境/static block/async+generator yield-await/
重名/__proto__）+ object literal 方法验证 + 动态 import 文法 + switch
cross-case 重声明 + for/await-of/using 头部限制 + yield/await 上下文 +
optional chain/new/super/import.meta/new.target + untagged template
invalid escape + string prologue legacy + regexp pattern 早期校验。

**两执行体接力**（前段=lexer/AST/compiler 消费面+骨架；后段=class body 完整
实现+十类高收益面+修复轮）：API-421 中断一次（恢复指令下发后续跑）。

**12 轮 farm V 收敛轨迹**（p2j/p2k/p2l 为后段三轮）：p2j BUILD=101
（作用域缺失 ×2/重复定义/模式字段数/穷尽臂多类）→ p2k BUILD=101
（`Option<ClassMethodKind>` 非穷尽单臂）→ **p2l 全绿**。

**p2l 终态**：BUILD_RC=0；`cargo tree` BOA_HITS=0；TESTS_RC=0——**71 passed /
0 failed**（bytecode 7 + harness 1 + interpreter 63）；parse_negative
**4,216 pass / 34 fail**（自 1,967 fail 收敛 **98.3%**；2,283→4,216 累计转绿
1,933 条）；BENCH_RC=0。

**残余 34 条**（p2l JSONL 逐条在案，修复单已派发）：regexp named-groups
引用校验 ×6 / using+await-using 解构模式拒绝 ×8 / for-head lexical
bound-names 与 async-LHS ×9 / function 名 strict-body 与 arrow ASI ×5 /
class private getter-setter static 混配 ×4 / 其余 ×2（__proto__-duplicate/
cover-initialized-name/private-field-in-nested/switch 语法）。

**p2m/p2n/p2o 终态（第 13/14/15 轮）**：34 条残余全部转绿——第 13 轮
parse_negative 即达 **4,250 pass / 0 fail**（仅 E 自测 `regexp_named_
backreference_environment` 因裸 `\k` Annex B 断言失败）；第 14 轮同形态
（4,250/0，自测仍红）；根因确诊=`parse_statement_list_item` 先行 `peek()`
从 `/` 后按普通 token 扫进正则体（`\`→LexError），早于 `relex_regex()`
误拒——修复=`/`/`/=` 早退直达 `parse_statement()`；第 15 轮（p2o）
**全绿：BUILD_RC=0 / TREE_RC=0 / BOA_HITS=0 / TESTS_RC=0——74 passed /
0 failed / parse_negative 4,250 pass / 0 fail / BENCH_RC=0**。

**REQ-PURE-015 AC2 正式闭合（2026-12-10）**：parser 严格化自研 parser 的
test262 parse-negative 语料全量拒绝达成（1,967 → 0，累计 4,250/4,250）。

## 十三、P2 切片 4(GC v1)拆分裁定 + 4a 已收口（farm V 第 16 轮，2026-12-11）

**前执行体 stop-and-report（实证）**：`Rc<RefCell<T>>` 表示结构与真
mark-sweep 不兼容——`Value` 是 Clone 枚举含 Rc 句柄 / `Frame.registers:
Vec<Value>` 直存 / upvalue 经 Rc clone 跨帧 / 原型链任意引用图 / 无根集合
枚举接口；真 mark-sweep 须 GcHeap arena + GcHandle 全迁移 + 写屏障 + 根枚举
trait + 栈扫描（基础设施级替换）。

**拆分裁定（主会话）**：4a = GC 设计文档落盘 + `gc.rs` trait 骨架
（GcRoot/GcTrace/WriteBarrier，零行为改动）+ harness `--soak` 载体与判据
静态落盘；4b = Rc→GcHandle 全迁移 + mark-sweep 实现 + 循环引用回收验证
（后续基础设施波）。REQ-PURE-015 的 AC 已按 4a/4b 两步口径修订并勾注
（authoriy=derived+豁免留痕，spec_write ok）。

**4a 已收口（farm V 第 16 轮，`.claude/v-farm-baojs-p2p.log`）**：E 收口
产物——`gc.rs` 135 行/7,188 B（设计 §1-§6 + GcRoot/GcTrace/WriteBarrier
trait 骨架 + gc_collect no-op + active_object_count 占位 0）、`lib.rs:7`
一行 `pub mod gc`、harness `--soak/--rounds/--alloc-budget` 三参数 +
`run_soak`（判据 `final_active <= first_round_active + 8`，summary 显式
`status:"baseline-not-wired"`/`verdict:"deferred(4b)"`，不伪造 PASS）。
V 实测：BUILD_RC=0 / TREE_RC=0 / BOA_HITS=0 / **TESTS_RC=0——74 passed
（零回归）** + bytecode 7 + harness 1 / parse_negative 4,250/0 与 positive
1,201 unsupported_host_environment 同 p2o 态 / BENCH_RC=0；soak 冒烟三格
（`.claude/v-farm-baojs-soak-smoke.log`）：正路径 3 轮 JSON+summary
SOAK_RC=0、互斥 MUTEX_RC=2、孤儿 --rounds ORPHAN_RC=2。T262_RC=1 为既定
$262 host 面缺口（非本切片回归）。E 的 rustfmt 归一化使 parser.rs 行号
位移 11 行（3371→3382，零语义改动）。

**切片范围**：对象模型（原型链/prototype 属性/constructor 回链/new/instanceof/
方法 this/全局 this 归一化/globalThis/Infinity/NaN）+ 异常机制（throw/try/
catch/finally + Handler 表 + 帧级 handler 栈 + finally 完成码状态机 + 未捕获
传播）+ Error 六族 + Object.prototype.toString / Function.prototype.call/apply
最小面 + `JSON.parse`/`JSON.stringify` 最小正确实现（严格文法/转义/代理对/
循环检测/非有限数→null/成员省略回滚）+ catch 参数 early error 族（重复绑定/
lexical 冲突/var 冲突/function 冲突/解构重复，Annex B.3.5 边界对齐 V8）。

**6 轮 farm V 收敛轨迹**（日志 `.claude/v-farm-baojs-p2{a,b,c,d,e,f}.log`）：
p2a BUILD=101（parser 导入块丢失 ≈790 条派生）→ p2b BUILD=101（7 类类型错误：
闭包 `?`/struct variant 模式/`Cell<非Copy>` 读取/Display/u32-f64/发散 return）
→ p2c BUILD=0，tests 25/1（JSON 全局缺失测试超切片面）+ parse 漂移 3 例
（try/catch early error 缺位）→ p2d BUILD=101（`materialize_json_parse_error`
重复定义 4 份）→ p2e BUILD=0，26/3（JSON writer 成员写序错乱 ×2 + 块级函数
声明边界断言误设）→ **p2f 全绿**。

**p2f 终态**：BUILD_RC=0；`cargo tree` **BOA_HITS=0**；TESTS_RC=0——
**36 passed / 0 failed**（bytecode 6 + harness 1 + interpreter 29；新增 21 条
P2 用例 + 既有 23 条零回归）；test262 positive 0/1,201（host 面边界，P2 后续
切片承接）、parse_negative **2,283/1,967**（3 条 early-catch 回归已修复回绿；
1,967 为 P2 parser 严格化工作项）；BENCH_RC=0（8 workload 全 ok）。

**P2 剩余切片**（REQ-PURE-015 AC1/AC2/AC3）：闭包（upvalue 捕获）/arguments、
GC v1（分代标记清扫+增量屏障）、parser 严格化（1,967 条收敛）、官方 host API
（`$262` 面，positive 解锁前提）。

## 十四、P2 切片 5(test262 官方 host API 面)设计与派发（2026-12-11）

**契约依据（INTERPRETING.md 实测在案）**：`$262` 六成员（global/createRealm/
detachArrayBuffer/evalScript/gc/AbstractModuleSource/agent）皆 required；
`gc` "Must throw an exception if no capability exists"（成员不可省略，无能力
时抛）；`IsHTMLDDA` 唯一 conditional。当前态：六成员仅以
`mark_host_api_unavailable` 占位（假 present：has() 为 true 但 get() 无值），
`host_face_ready` 恒 false → harness 把 1,201 条 positive 整体标
`unsupported(host-environment)`（main.rs:401-408）。

**设计裁决**：
1. **三成员真实现**——`createRealm` 构造新 `install()`+`install_test262` realm
   并返回其 `$262`；`evalScript` 经 `$262` 对象 `realm_global` 内部句柄在所属
   realm `compile`+`Vm::with_globals` 执行（parse 错误→catchable SyntaxError
   throw completion，官方 "Parse errors... return as a throw completion"）；
   `gc` 按官方「无 GC 能力必须抛」以 `Unsupported`(engine-surface) 显式抛出
   （harness 归 engine 缺口计数，4b 接真 collector 后翻转回正常返回）。
2. **三成员真缺失**——`detachArrayBuffer`/`AbstractModuleSource`/`agent` 一律
   不注册：依赖 ArrayBuffer/模块/多 agent 基础设施，P2 不存在；恒抛
   placeholder 属占位（禁）。官方用例调用它们是真实的
   `undefined is not a function` TypeError（可见、不伪装）。
3. **占位机制整体删除**——`host_api_unavailable` 字段/mark 函数/has() 特判/
   set() remove 行全删（假 present 语义违占位禁令）；`host_face_ready` 布尔
   全有或全无门删除，改 `host_face_status()` 证据式报告
   （implemented/missing/ready 三元）。
4. **harness 真实执行**——`run_official_variant` 删整体阻断；load_harness
   真失败仍标 `unsupported(host-environment)`；summary 行追加 host_face
   implemented/missing 清单。
5. **成功路径零缺面实测**——assert.js 核心路径依赖已核（`sameValue`=
   `===`/`1/x`/NaN 检查；`throws` 成功分支走 prototype 链 `constructor`，
   P2 builtins 已在 Error.prototype 定义）；失败消息面依赖 String 构造器/
   Array.prototype.map 属后续语义切片（baseline 后按簇推进）。

**派发**：E=`p2q-e`（ap2q-e-aec47cce7cc2a13f），文件域
`crates/interpreter/src/{object.rs,builtins.rs,lib.rs}` +
`crates/harness/src/main.rs`；禁 cargo/新依赖/vm.rs/value.rs/bytecode。
验收=farm V 第 17 轮：既有 74 用例零回归 + 新增 6 用例（计入 80）+
positive 计数从「全 unsupported(host-environment)」切到真实执行分布 +
soak 冒烟保持。

**切片 5 已收口（farm V 第 17 轮重跑全绿，`.claude/v-farm-baojs-p2q2.log`）**：
V 实测——BUILD_RC=0 / TREE_RC=0 / BOA_HITS=0 / **TESTS_RC=0：interpreter
79 passed / 0 failed**（74 既有零回归 + 6 新增 − 1 旧门测试翻转删除）+
bytecode 7 + harness 1 / parse_negative **4,250/0 保持** / BENCH_RC=0。
**positive 测量面正式解锁**：`pass=245 fail=188
unsupported_engine_surface=768`，`unsupported_host_environment` 从 1,201
→ 0（真实执行取代整体阻断）；summary 新增
`host_face_implemented=createRealm,evalScript,gc
host_face_missing=detachArrayBuffer,AbstractModuleSource,agent`。
T262_RC=1 为 188 条真实 fail + require_pass(500) 未达（下一步语义面
推进的真实分母，非 host 门缺口）。17 轮首跑曾 BUILD_RC=101
（E 误删 builtins.rs ErrorKind 导入而 materialize_json_parse_error
:1336 仍有消费点），二次催修恢复导入后重跑全绿。切片 5 内 E 的
裁决兑现=value.rs 假 present 特判删除（get_property HostApi 臂 →
ordinary miss→undefined，调用缺失成员=真实 `undefined is not a
function` TypeError）。

## 十五、P2 切片 6a(语义面三路并发)设计与派发（2026-12-11）

**归因依据（只读调研实测在案，p2-semantics-research 报告）**：188 fail =
170 条 lexer blanket 转义关键字拒绝（lexer.rs:400-405/414-419 命中
keyword_for() 即词法层报错，而 ECMA-262 仅 ReservedWord 位置禁转义形；
parser.rs:223 at_contextual 与 :3258/:3581 的 unescaped 门已就位）+ 4 条
"String is not defined"（builtins install() 无 String）+ 14 散点。768
engine-surface = compiler.rs 的 CompileError::unsupported 注入点，parser
已全量解析成 AST：for-in/of(330) > rest/default/pattern 参数(241) >
解构声明(318 合计) > bigint(154) > destructuring assignment(130) >
template(79) > object method(66) > ES2015+ fn/class(56) > 其余小簇。

**切片 6a 设计（三路并发，文件域互斥）**：
1. **E1=p2r-lex**（`parser/lexer.rs` 独占）：删两处 blanket 检查，保留
   EscapedIdent 流转，位置级拒绝交 parser 既有门；消除 170 fail。
2. **E2=p2r-str**（`builtins.rs`+`value.rs`）：String 构造器 + 最小
   String.prototype（toString/valueOf/charAt/length 接通）；消除 4 条
   String fail + assert.js 失败消息面（String(value)）。
3. **E3=p2r-comp**（`compiler.rs`+`bytecode/src/lib.rs`+`vm.rs` 单写者，
   大波）：for-in/of、rest/default 参数、解构声明、template、object
   method、logical assignment、labelled、optional chaining、block-level
   fn、self-binding assignment；不做 BigInt/async-generator/RegExp/
   Function ctor/object-to-primitive/class 全语义（后续切片）。
验收=farm V 第 19 轮：79 用例零回归 + 各 E 新增用例 + parse 4,250/0
保持 + positive 分母推进（目标：170+4+主簇大幅转绿）。

**切片 6a 已收口（farm V 第 19 轮全绿，`.claude/v-farm-baojs-p2r3.log`）**：
- V 实测：BUILD_RC=0 / TREE_RC=0 / BOA_HITS=0 / **TESTS_RC=0：interpreter
  89 passed / 0 failed**（79 既有零回归 + E1/E2/E3 各新增单测）+ bytecode 8
  + harness 1 / **parse_negative 4,250/0 保持** / BENCH_RC=0。
- **positive 测量面**：pass **744**（+499 vs 切片 5 的 245）/ fail 97 /
  unsupported_engine_surface **360** / unsupported_host_environment 0。
  engine-surface 从 768→360（-408），fail 188→97（-91）。
- 各 E 交付：
  - E1（p2r-lex）：lexer 两处 blanket 删除 + parser.rs 四门
    (`reject_escaped_reserved_word` parser.rs:1481-1495, let 豁免=
    ECMA-262 sloppy 语义+Node oracle) + 9 单测；negative 160/160
    逐族归属；positive 253 IdentifierName 文件按设计不受影响。
  - E2（p2r-str）：String 构造器 + prototype 三成员（toString/
    valueOf/charAt）builtins.rs:264-296/1379-1547 + value.rs get_property
    String 臂重写 :388-440 + 两测试模块；rustfmt RC=0；诚实边界：
    primitive 成员查找由 get_property 直接物化 native（realm String.
    prototype 改写影响 primitive 需 vm 侧传递，后续波）。
  - E3（p2r-comp）：compiler 三文件域（compiler.rs 228,882 B /
    bytecode/src/lib.rs 46,001 B / vm.rs 84,040 B）+ 11 新 bytecode 指令
    (39-49) + 15 个编译方法 + 7 个 VM helper；rustfmt RC=0；19 轮
    首跑 5 编译错误（builtins *number、compiler InitGlobal/emit_logical_
    member_store/Assign、vm JumpIfTrue）经二次催修恢复。
- E3 未落地项（按 stop 条款登记）：object method/getter/setter 66（parser
  AST 丢 params/body，需 parser/ast 切片）、template substitutions 79
  子集（lexer/parser 仅配平 `${}`，无 substitution AST）、for-of
  Symbol.iterator 协议（引擎无）、logical assignment to destructuring
  patterns（语法拒绝）、self-binding assignment 严格模式 TypeError/
  sloppy 静默丢弃（spec 语义，非 no-op 近似）、BigInt 154/async-
  generator 24/RegExp 6/Function ctor 2/object-to-primitive 40/class 56
  全语义（后续切片）。
- T262_RC=1 为 require_pass 500 未达 + 97 真 fail + 360 engine-surface；
  下一切片方向：BigInt 值表示 + parser AST 补（对象方法体/template
  substitution）+ object-to-primitive + 剩余 compiler 小簇。

## 十六、P2 切片 6b/6c/6d 设计与派发（2026-12-11）

**归因依据（p2r6b-research 只读报告在案）**：360 engine-surface 逐簇
file:line + 工作量：BigInt 154（L，五层：Value/Constant/compiler/vm/
builtins+number）、object-to-primitive 40（M，to_primitive 无 &mut Vm
上下文，5 方法签名变更 ~10 调用点）、object method 66（M，parser AST
丢 params/body，需补 ast.rs:325-334 + parser.rs:4040-4066）、template
substitution 79（M，lexer ${} 仅配平，需 span 记录 + 子解析）、
logical/labelled/optional(S)、block-level fn(M Annex B var 级提升)、
self-binding(S)、async/generator 24（L，P3 运行时依赖）、regexp 6
（M，需成熟正则 crate）、Function ctor 2（M，动态编译桥）、class 56
（L，需私有名/super/字段初始化）。

**切片边界**：
1. **6b 主体**（P0，BigInt 154 + object-to-primitive 40 = 194）：
   文件域 value.rs/number.rs/builtins.rs/compiler.rs/vm.rs/bytecode——
   E=`p2s6b-dev`。
2. **6c Parser AST 补**（P1，object method 66 + template 79 = 145）：
   文件域 parser/{ast,parser,lexer}.rs + compiler.rs 两函数体——
   E=`p2s6c-dev`（与 6b 同 compiler.rs 面按函数体协调）。
3. **6d 小簇扫尾**（P2，73）：compiler.rs 小簇分流 + regexp crate +
   Function ctor 桥——待 6b 完成后串行（compiler.rs 单写者冲突）。
4. **6b.1 GC 4b + soak**（P3，AC3 门禁）：BigInt 新 Value 变体 root
   扫描 + soak 趋势稳定。

验收=farm V 第 22 轮（6b+6c 联合收口）。

**切片 6b+6c 已收口（farm V 第 22 轮全绿，`.claude/v-farm-baojs-p2s3.log`）**：
- V 实测：BUILD_RC=0 / TREE_RC=0 / BOA_HITS=0 / **TESTS_RC=0——interpreter
  136 passed / 0 failed**（89 → 136，+47 新测试：BigInt 18 + object-to-
  primitive 9 + 6c AST/lexer/parser/compiler 组）+ bytecode 8 + harness 1 /
  **parse_negative 4,250/0 保持** / BENCH_RC=0。
- **positive 885 / 1,201 = 73.7%（+141 vs 切片 6a 的 744；AC3 ≥60% 门
  已超）** / fail 121 / unsupported_engine_surface **195（-165 vs 360）**。
- 6b 交付：num-bigint =0.4.6（唯一例外授权）；Value::BigInt(Rc<BigInt>) +
  Constant::BigInt(Vec<u32> limbs，bytecode 保持 num-bigint-free) +
  compiler bigint_constant(radix/去分隔符/常量去重) + VM BigInt 算术
  (bigint_binary/bigint_pow/bigint_shift) + type_of "bigint" +
  ToString/ToPrimitive + BigInt 构造器/asIntN/prototype.toString/valueOf；
  object-to-primitive 接通（Vm::to_primitive/to_string/to_number/
  abstract_equals/less_than/add/call_sync/run_to + dispatch_exception
  floor；builtins 10 处 native 走 vm.to_string/to_number）。
- 6c 交付：PropertyDefinition Method/Getter/Setter 携 params/body（镜像
  ClassMethod）；TemplateLiteral quasis/substitutions；lexer Template
  ${} span + BigInt 0x/0o/0b 前缀保留（radix 衔接契约）；parser 子解析
  fail-closed；compiler 方法闭包降级 + template Const/Add 链。
- 途中修复（V 轮）：20 轮 BUILD 5 错误（>第 19 轮同类）→ FIXED；21 轮
  vm.rs:608 Self:: 作用域（FIXED3）；21 轮 ast.rs:615 Box 模式（FIXED4）。
- 已知边界（6d/后续）：getter/setter 语义、tagged template、BigInt.asUintN、
  lexer 引起的 `0x10n` 静默（6c 已修前缀保留——第 22 轮起 `0x10n` 应
  correctly compile）；GC 4b 需把 Value::BigInt 作 Rc leaf 处理。

**6b/6c 途中裁决（2026-12-11）**：①num-bigint 授权——E6b stop 报告
num-bigint 不在 baojs workspace（Cargo.lock 21 包零 num-*），BigInt
任意精度算术手搓违铁律，授权 `crates/interpreter/Cargo.toml` 增加
`num-bigint = "0.4.6"`（本地 registry 已缓存、与 bao 主锁同版；本切片
唯一例外，不得再引入其它第三方 crate）。②跨切片 radix 缺口——
E6b 发现 lexer `scan_radix_number` 对 0x/0o/0b BigInt 丢弃基数前缀
（`0x1Fn` → `BigInt("1F")`），AST 无法区分进制；派 E6c 在其 lexer 改动
中一并修复（保留完整字面量文本或加 radix 字段），E6b compiler 侧按
字符串前缀分派 `BigInt::from_str_radix`（2/8/16，无前缀 10），衔接契约
=AST BigInt(String) 字符串形态。

**调研结论（p2-semantics-research 归因在案）**：188 fail = 170 lexer
blanket 转义关键字拒绝 + 4 String 构造器缺失 + 14 散点；768
engine-surface = compiler.rs CompileError::unsupported 注入点（parser 已
把语法解析成 AST）；按数量受益序 for-in/of 330 > rest 参数 241 > 解构
三族 448 > BigInt 154 > template 79 > object method 66 > fn/class 56 >
object-to-primitive 40 > 其余。**两个 parser AST 缺口需补**（对象方法体
被丢弃 ast.rs:325-334/parser.rs:4001-4032 仅存 key；template 替换项
未入 AST ast.rs:497-505/lexer.rs:490-493 只配平跳过 `${}`）——E3
在 compiler 面无法单独解决，需后续 parser 切片补 AST。E1 scope 为
lexer.rs 独占；parse_binding_identifier/parse_identifier_reference 的保留字
门（check_binding_name 现仅 STRICT_RESERVED_WORDS parser.rs:1448-1462）补
充也登记为后续 parser 切片。

**E1 缺口裁决与补派（2026-12-11）**：E1（p2r-lex）报告 lexer 两处
blanket 删除后，parser 侧 `parse_binding_identifier`/`parse_identifier_
reference`/`parse_object_property` shorthand/label 位置缺
`keyword_for` 早错误门 → `var if = 1;` 会解析成功（威胁
parse_negative 4,250/4,250 基线；ECMA-262 §12.1
`Identifier: IdentifierName but not ReservedWord` 官方语义）。Commander
授权 parser.rs 微切片（仅四门+配套单测；错误锚 REQ-PURE-015），
**E1 微切片完成（2026-12-11，p2r-lex 回执在案）**：parser.rs 四门
（`reject_escaped_reserved_word` helper parser.rs:1481-1495，`let` 豁免=
ECMA-262 语义+Node oracle 实测）+ binding/reference/shorthand 三门 +
label 位置（经 parse_identifier_reference 结构覆盖）+ parser 测试模块 4
条（binding/label/shorthand/IdentifierName 各位置）；negative 族 160/160
全归属（val-*-via-escape 72 + dstr escaped 72 + label/literal 6 + 其它
10），positive 253 文件按设计不受影响。rustfmt RC=0。既有诚实边界登记：
object binding pattern shorthand 臂仅匹配未转义 Ident（语料无该形
positive，不影响基线）。

**E2 完成回执在案**：String 构造器 + prototype 三成员（builtins.rs:
264-296/1379-1547）+ value.rs get_property String 臂重写（:388-440）+
两测试模块；rustfmt RC=0；诚实边界=primitive 成员查找由 get_property
直接物化 native（realm String.prototype 改写影响 primitive 需 vm 侧传
递，后续波）。

**E6d 收口回执在案（2026-12-11，farm V 第 24 轮全绿）**：6d-1（E6d，harness error 补全 + fail 121 簇归因/修复）+ 6d-2（E6d-2，compiler 3 编译错误修复）联合收口。farm V 24：BUILD_RC=0/TREE_RC=0/BOA_HITS=0/TESTS_RC=0/BENCH_RC=0——**interpreter 150 passed/0 failed**（136→150，+14 测试：parser 9 + compiler 6 + harness 1）/parse_negative 4,250/0 保持/BENCH_RC=0。**positive 981/1,201=81.7%（+96 vs 6b+6c 的 885）**/fail **21（-100 vs 121）**/engine-surface **199（+4）**。6d 修复面：harness unsupported error 契约单测；compiler.rs `UpdateStore`/`UpdateKey`+`emit_update_value`/`emit_store_update`（BigInt 更新 preserve）+`emit_function_name_inference`+`emit_function_name`/`emit_function_length`+walk_var_statement For 臂 binding_names 修复 19 ReferenceError；parser 六项（括号解层/do-while ASI/conditional [+In]/for 头 cover-grammar/let 守卫/restricted-production）+lexer CR/LF 与 `\0` 判定；vm.rs `report_uncaught` 串行化 + `BindingCell.lenient_immutable` + store_local/write_upvalue 宽容不可变臂；value.rs `BindingCell` 字段。剩余 fail 21：15×ToPropertyKey-once（computed-key 单次化 member 臂）+ 2×bigint-incomparable-string（number.rs string_to_bigint）+ 2×scope-body-lex-open/comp-property-name（per-iteration 环境/key 求值顺序）+ 2×named-evaluation（object logical-assign）。engine-surface 199 待下一波。6d 不勾选 6.2（GC 4b+soak 未执行）；6.2 仍不勾选。

## 十七、baojs-full-development-plan V 波验收（2026-12-16，farm V16 全绿）

**验收载体**：`bao/.claude/v-farm-baojs-wave-v16.log`（单路 farm，exit 0）。本波覆盖 OpenSpec change `baojs-full-development-plan` 的 8.1–8.3：V14 interpreter lib 40 失败经 BCE 归因（32 项生产缺陷 + 8 项测试契约漂移）→ V15 修至 9 项（全部为 B 类测试 oracle 漂移，Node oracle 逐条实测）→ V16 residual=0。

| 门 | 结果 |
|---|---|
| BUILD_RC / TREE_RC / BOA_HITS | 0 / 0 / 0 |
| TESTS_RC | 0 |
| bytecode / interpreter lib | 11 passed / **420 passed, 0 failed** |
| harness / iteration_completions / Intl integration / Modules integration | 5 / 87 / 56 / 21 全绿 |
| test262 positive | 1110 pass / 0 fail / 91 unsupported_engine_surface |
| test262 parse-negative | 4250 pass / 0 fail |
| T262_RC / BENCH_RC / SOAK_RC | 0 / 0 / 0（8 轮 soak，final_active=first_round_active=208，slack=8） |

**BCE 报告**：`bao/.claude/bce-reports/BCE-20261215-BAOJS-V14-LIB-CLUSTER.md`（V14 40 项归因、V15 9 项 Node oracle 归因、修复清单与 V16 验证）。

**未闭合项（完整 PLAN 未收口，不 commit/push）**：4.1b Rc→GcHandle 全迁移（用户裁决延后）、6.2 性能门（oracle+合同+测量已交付，门判 FAIL）。3.2c 已于 2026-12-18 勾选（见下方更新）。

**2026-12-17 只读审计（三项仍未闭合，均未勾选）**：
- **3.2c Intl**（证据 `docs/intl-gap-evidence.md` 已更新）：① timeZone/timeZoneName **非结构性不可能**——ICU4X 2.4 官方带 `unstable_jiff_0_2` 集成（`icu_time/src/jiff.rs` `From<jiff::tz::TimeZone>`/`From<&jiff::Zoned>`；示例 `icu-2.4.0/examples/chrono_jiff.rs` 用 `TimeZone::get` + `with_zone(fieldsets::zone::SpecificLong)`），`jiff-0.2.46`/`jiff-tzdb` 已在本地与 farm cargo cache；写域 `crates/interpreter/Cargo.toml` + `src/intl/{datetime,js_datetime}.rs` + 测试（待 7.1b 释放单写者后派 E）。**依赖授权前置（阻塞派发）**：`jiff = "0.2"` 是 num-bigint / regress 之后的第三个第三方依赖；PRD-REQ-BAOJS-015 AC02 明确「授权范围仅限 regress =0.12.0 这一项，不构成对其他第三方依赖的概括授权」——引入 jiff（及启用 ICU4X `unstable_jiff_0_2` feature）必须先获用户显式授权，主会话不得自行添加。授权前 3.2c 的 timeZone 路线只能停在已核证据与合同阶段。② NumberFormat arbitrary unit **2026-12-17 已实现**（推翻「不可能」结论）：CLDR 49 units 数据经 `tools/cldr-extract/extract_units.py`/`verify_units.py` 摄取出 `units_data*.rs`（49,155 单位模式 + 10,098 per-unit + 561 per/times compound + 657 locale group），`intl/units.rs` 实现 ECMA-402 `IsWellFormedUnitIdentifier`/CLDR 宽度×复数类别/预组复合/`-per-` 组合/合法单单位集，`number.rs` Unit style 与 format/formatToParts 全接线、`UnitFormat` 拒绝删除；11 条 INTL-SEMANTIC 测试 + harness pinned 测试翻转；V 波发现的真缺陷（scientific significand `multiply_pow10` padding + engineering 取整方向）已根治（`0.001` → `1e-3 meters`）。③ Collator usage=search **当前数据不可能**：`icu_collator_data-2.4.0/data/` 字节扫描零 `search` 命中，`options.rs:343-357` 明确默认数据不含，缺数据会静默回退 sort（`comparison.rs:545-561`）——需真实 search tailoring 数据源。④ `currencySign=accounting` 已实现（旧文档漂移已纠正）。
- **4.1b Rc→GcHandle**：未开始；`ObjectRef=Rc<RefCell<JsObject>>`、`GcHandle` 仅 `gc.rs` 内部 referenceCount=8；用户裁决原文「何时执行？= B. 登记后续」（session 59308104…，2026-12-11T12:23:19Z）；V16/V17 soak 绿（208→208）只证 4.1a trial-deletion，不证 arena 迁移；无新用户授权，保持延后。
- **6.2 性能门（2026-12-17 已交付 oracle+合同+测量，门判 FAIL 为真实结论）**：进程外 oracle 两个，均在 baojs 依赖图外（`BOA_HITS=0` 不变）——`outbox/oracle/boa-0.22.0`（boa_cli 0.22.0，farm 隔离 project + `CARGO_TARGET_DIR=/oracle/boa-cli/target`）与 `outbox/oracle/sm153-baseline-153.3.0`（`sm153-baseline-oracle` 宿主链 `bao-mozjs =0.24.8`，`ION_ENABLE=0`/`BASELINE_INTERPRETER_ENABLE=0`/`BASELINE_ENABLE=1` 回读校验；用户裁决 2026-12-17 保留 C++ SM oracle 仅作外部参照）。执行合同 `docs/oracle-execution-contract.md`（进程时钟、startup floor=5 次预热 `N=0` 取最小、`startup-noise` 0.2ms 阈值、硬超时、fail-closed 状态、`baojs-bench-oracle-v1`/`baojs-bench-ratio-v1` schema）；`crates/harness --bench-oracle`（27 条 oracle_bench 测试）。测量报告 `docs/bench-report-2026-12-17.md`（`outbox/v-final4-6-2.log` 全门 RC=0）。**实测：baojs 比 boa 慢 1.7×–24×、比 SM153 Baseline 慢 5.8×–24×（最好 fib-recursion r/boa=0.581、r/sm=0.171）；15 条 ratio 全 `gate_pass:false`；`string-concat` sm 行 `startup-noise`（delta 53µs < 0.2ms，不伪造 ratio）**。门不 re-baseline；补齐 1.7–24×/5.8–24× 差距是 6.2 剩余工作；`design.md:80` 目标口径 still open（待用户裁决）。

**2026-12-18 更新（3.2c 收口）**：3.2c 四项全部实现并经 farm 单路验收（`bao/.claude/v-tz-collator3.log`：BUILD/TREE/BOA_HITS/TESTS/T262/BENCH/ORACLE/SOAK 全 RC=0；bytecode 11/0、harness 5/0、in_array_holes 10/0、intl_semantics 57/0、iteration 87/0、module_semantics 21/0、oracle_bench 27/0、interpreter lib 451/0；test262 positive 1201/0/0、parse-negative 4250/0；soak 209→209）。
- **(a) timeZone/timeZoneName 已实现**：`jiff = "=0.2.46"` + `icu_datetime/icu_time` feature `unstable_jiff_0_2`（`@trace REQ-BAOJS-025 @trace PRD-REQ-BAOJS-016`）；`datetime.rs` 经 jiff IANA TZDB（`primary_iana_name` 规范化、未知 zone → RangeError）+ ICU4X `CompositeFieldSet` 六种 zone fieldset；`formatRange` zone-aware；默认 timeZone 固定 `UTC`；13 条 INTL-SEMANTIC 测试 + harness 翻转。
- **(c) Collator `usage:"search"` 已实现**（`@trace REQ-BAOJS-026 @trace PRD-REQ-BAOJS-017`）：`tools/icu-collator-datagen`（独立 crate，CLDR 49.0.0 + icuexportdata release-79.1rc → `crates/interpreter/data/collator_search.blob` 1,197,216 B）+ 运行时 `icu_provider_blob/adapters =2.4.0` + `icu/serde`；`CollationType::Search` 表驱动 compare（`de` sort `Ä<AE`、search `AE<Ä`），`resolvedOptions` 新增 `collation`，`search/standard/未知/不支持` co 值屏蔽为 `default`。首两轮 farm 失败已闭合：datagen `filetime` 0.2.30 unstable `fs_set_times`（pin `=0.2.29`）与测试片段依赖引擎尚未实现的 `Array.prototype.sort`（片段改手动交换；该 builtin 缺口仍在引擎侧登记）。
- **待用户裁决残留**：`timeZoneName` + 仅 calendar-period 日期字段（`year` / `year+month` / `month`，无时间字段）→ `Unsupported(TimeZone)`；ICU4X 2.4 `CompositeFieldSet` 无 calendar-period+zone 成员（`builder.rs:575-583`、`dynamic.rs:299-323`、TODO(#8531) `fieldbag/conversion.rs:330-337`），其余日期/时间/zone 组合全部支持。

**2026-12-17 更新（5.4、6.1、7.1/7.1b、8.4 收口）**：
- **7.1 / 7.1b engine-surface 小簇扫尾已勾选**（farm V 单路 `bao/.claude/v-farm-baojs-7-1b-v6.log`，RUNV_RC=0，synced 10:19:02，树冻结）：V17 残留 91 条 engine-surface = 三簇全清——(1) for-in/of assignment target 64（`ForLoopInitializer::Pattern` AST + `target_to_for_head` + `bind_for_head` 走既有 `bind_pattern(Store)` + `collect_pattern_references` 捕获修复）；(2) object accessor 23（`PropertyAccessor`+`JsObject.accessors`/`JsFunction.accessors`+GC trace/break_edges + `compile_object_accessor`/class accessor lowering + `DEFINE_GETTER/SETTER_INTERNAL` natives + VM OrdinaryGet/Set/receiver/trap/delete/OwnKeys/ToPrimitive 分派 + 类体恒 strict）；(3) Function constructor 4（`compile_dynamic_function` 全局作用域包装 + `Vm::construct_function` + `function_constructor`）。新增 6 条行为测试（compiler/mod.rs:857-966），删 2 条旧 unsupported pin 测试（lib 420→424）；13 改动文件 rustfmt RC=0；三簇 Unsupported 残留=0。V16 的 91 unsupported 清零：positive **1201 pass / 0 fail / unsupported_engine_surface=0**，parse-negative 4250/0，BUILD/TREE/BOA_HITS/TESTS/T262/BENCH/SOAK 全 RC=0，soak 209→209。已知边界：class accessor 不在 23 条内但按同一机制实现并带行为测试。
- 8.4 phase 归因已勾选：`docs/bench-phase-attribution-2026-12-17.md`（farm `bao/.claude/v-farm-baojs-bench-phases-v2.log`：BUILD_RC=0；24 条相位 JSON 行全 status=ok、BENCH_PHASES_RC=0；原 --bench 8/8 schema 未变、BENCH_LEGACY_RC=0）。compile-only 仅占各 workload compile+execute 的 0.31%–3.17%，全部 P2/P1 回退在执行期（Vm::with_host+Vm::run），非 parser/compiler 成本膨胀；execute-only 在每轮 compile 计时区外且覆盖 Vm 创建+run；三相位独立 wall-clock，不假定加和相等。默认 V 单路同树全 RC=0（`bao/.claude/v-farm-baojs-bench-phases-v1.log`）。6.2 性能门仍开。
- 5.4 已按当前树与 V16 证据勾选（Intl integration 56/56，Modules integration 21/21；三个 typed Intl 缺口归 3.2c，不冒充全覆盖）。
- **3.2c(b) unit style 已实现（6.2 同波）**：CLDR 49 units 全表摄取 + `intl/units.rs` + `number.rs`/`js_number.rs` 接线 + 11 条测试；`intl/tests.rs` scientific significand 真缺陷已修（`multiply_pow10` padding trim + engineering floor，`0.001`→`1e-3 meters`、`12345` eng→`12.345E3`）。3.2c 剩余仅 (a) timeZone（jiff 授权）与 (c) collator search（数据源裁决）。
- **6.2 oracle/合同/测量已交付**：两进程外 oracle（`outbox/oracle/boa-0.22.0`、`outbox/oracle/sm153-baseline-153.3.0`）+ `docs/oracle-execution-contract.md` + `crates/harness --bench-oracle` + `docs/bench-report-2026-12-17.md`；farm V 终局 `outbox/v-final4-6-2.log` 全门 RC=0（lib 436/0、intl 56/0、oracle_bench 27/0、intl_semantics 5/0、test262 1201/0/0、soak 209→209）。门判 FAIL（真实测量，不 re-baseline）。
- 6.1 JIT tier-1 验收：farm JIT differential `baojs-remote-build raw --config 'env.RUST_TEST_THREADS="1"' test -p baojs-interpreter --features jit --test jit_differential` → 7 passed / 0 failed / 0 ignored，`JIT_RC=0`（`bao/.claude/v-farm-baojs-jit-v20.log:223-234`）。此前 V17 八项生产编译缺陷（裸 `#[no_mangle]` ×7 + `CompileError` Display ×1）→ V18 测试 E0369（`Result<String, JsError>` 无 `PartialEq`，改为 Ok 值 + Err 真实 Display 比较）→ V19 wrapper `--jobs` 误传 libtest（环境调用形态），全部关闭；BCE `bao/.claude/bce-reports/BCE-20261216-BAOJS-JIT-V17-COMPILE.md`。
- 同波 V17 V 单路（`.claude/v-farm-baojs-wave-v17.log`，`RUNV_RC=0`）：BUILD/TREE/BOA_HITS/TESTS/T262/BENCH/SOAK 全 RC=0，测试计数与 V16 逐项一致，默认 feature 面零回归。

## 十八、GAP 清零波收口与 6.2 性能门测量口径修复（2026-12-23）

**GAP 清零波（G0–G9f）收口**（详见 `openspec/changes/baojs-full-development-plan/tasks.md`）：
farm 单路 V `run-v2` 全绿（`BUILD_RC=0 TREE_RC=0 BOA_HITS=0 TESTS_RC=0 T262_RC=0 T262_INTL402_RC=0 BENCH_RC=0 ORACLE_RC=0 SOAK_RC=0`，日志 `bao/.claude/v-gap-w2-logs/run-20261223-v2d.log`）；intl402-es2020 1245 条 = 1157 pass / 0 fail / 87 `unsupported(configuration)`（出域提案登记）/ 1 `unsupported(host-environment)`。tasks.md 43/45 已勾；未勾两项：4.1b（用户裁决延后）与 6.2（性能门）。

**6.2 测量口径修复（commit `69519de`）**：旧 `--bench` 每 op 走 `execute_quiet`（compile + `Vm::with_host` 整 realm 安装 + run，实测空脚本 ~1.3 ms/op 固定成本），而进程外 oracle 用 `oracle_wrapper_script` 内循环并扣 startup 底——口径不对称。新增 `--bench-wrapped`（`baojs-bench-wrapped-v1`：compile 一次不入计时、`wrapper(0)` 启动底扣除、同 `warmup+iterations` 分母、输出可被 `--bench-oracle --baojs-bench` 直接消费）；`ORACLE_POLL_INTERVAL` 10ms→100µs（10ms 轮询把 oracle 读数量化到 10ms 台阶）。farm parity 跑（`bao/.claude/bench-6-2-parity/`、`parity-6-2-v1.log`）：全部 gate RC=0 + oracle_bench 新增 6 测全过；wrapped 口径下 baojs vs boa ratio 0.1005–0.4943、vs SM153 Baseline 0.0696–0.1485，16 条 ratio 仍全部 `gate_pass:false`（6.2 仍开；报告 `docs/bench-parity-report-2026-12-23.md`）。wrapped 相对 legacy 改善 1.15×–7.1×；差距在执行侧。

**归因（farm 探针，2026-12-23）**：空脚本 execute 在 `--bench` 口径下 ~1.27ms（realm install 大头）；wrapped 内循环增量：loop-1000 空循环 ~4.5µs/iter，arith-loop 体 ~9.5µs/iter（~22 条指令），fib18 ~13.9ms/次，array-index ~3.0µs/iter，object-property ~0.72µs/iter，bitwise ~0.55µs/iter，function-call ~0.8µs/iter。目标需 10× boa（≈ 14µs/op arith、fib ≈ 0.7ms/次）与 0.5× SM153（≈ 0.27ms arith、fib ≈ 1.8ms/次）——只有 JIT（或等效降本 10–14× 的解释器改造）可达。

## 十九、JIT stage C 结果与 helper 层后续（2026-12-26）

**stage C 落地**（master `3325f84`，change `jit-stage-c-perf-architecture`）：整数 `%` 快路径、薄 fast-call、shape 模型与单调 epoch IC、数组元素薄 helper、字符串唯一所有权就地追加。

**6.2 性能门实测**（farm，`--jit-threshold 0`，全链退出码均为 0；数据 `outbox/baojs-bench-ratio-wrapped-jit0.jsonl`，报告 `docs/bench-parity-jit-stage-c-2026-12-25.md`）：

| workload | boa ratio | sm153 ratio | 结果 |
|---|---:|---:|---|
| arith-loop | 25.60× | 20.74× | 通过 |
| bitwise-loop | 14.67× | 20.88× | 通过 |
| compare-branch | 10.44× | 6.79× | 通过 |
| string-concat | 4.28× | 1.53× | boa 线未达 10× |
| function-calls | 4.02× | 1.87× | boa 线未达 10× |
| fib-recursion | 3.81× | 2.94× | boa 线未达 10× |
| array-index | 1.93× | 1.01× | boa 线未达 10× |
| object-property | 1.48× | 0.93× | boa 线未达 10× |

16 行中 11 行 `gate_pass:true`。门不 re-baseline，6.2 保持未勾选。

**剩余 5 条 boa 线的成因**（字节码取证，2026-12-26，**晚间更正**）：上一版归因为「非 Number 全局绑定每次走完整查找路径」**有误**——性能门实际包裹形态是 `(function(){ for (var __i …) { <源码> } })()`（`crates/harness/src/main.rs:1478-1482` `oracle_wrapper_script` 实读确认），用例源码里的 `var` 是**局部寄存器**，热循环没有 `GetGlobal`/`SetGlobal`（这也与 `cfg.rs:293-297` 中 `SetGlobal` 为 Deopt 而 arith-loop 仍以 25.6× 原生执行的事实一致）。当前成立的候选瓶颈（包裹形态取证仍待做）：属性 IC 命中路径开销（命中判断前哈希查找、双份 Rc clone/RefCell borrow）、字符串 `Add` 路径是否走到 `append_owned`、fast-call 框架 per-call 开销（待 perf 分项）。

**后续**：change `jit-gate-helper-fast-paths`（proposal、spec delta `jit-global-value-cache`、design、tasks 已提交，commit `c633fa8`）承接上述缺口；实现与 farm 验证进行中，结果出来后更新本节。4.1b（Rc→GcHandle 全迁移）仍为用户裁决延后项。

**W2a peephole (commit `826915d`, 2026-12-26)**：`compute_c3_w2a_peepholes` + `Peepholes`（`load_forward`/`skip_loadreg`/`deopt_repairs`/`topk_elided`/`skip_topk`）：A LoadReg slot forwarding（同块 8 指令内单用 LoadReg 跳过 `slot_copy` FFI，deopt resume 点补 `slot_copy` 修复）；B Number `ToPropertyKey` elision（tight `GetElem`/`SetElem` 直接走 `array_read_number`/`array_write_number`，deopt resume 回 ToPropertyKey pc）。farm `cargo check -p baojs-interpreter --features jit` RC=0；`jit_differential` 48/48；`rustfmt --edition 2024 --check` RC=0。bench 3-run median (`baojs-bench-ratio-wrapped-w2a-run{1,2,3}.jsonl`): **11/16** `gate_pass:true`（arith-loop 10.06×/9.60×、bitwise-loop 12.48×/8.13×、compare-branch 10.24×(2/3)/5.85×(3/3)、sm153 8/8；fail lines array-index 1.875×/0.730×、fib-recursion 3.043×/1.489×、function-calls 2.865×/2.003×、object-property 1.764×/1.272×、string-concat 2.372×/1.062×）——与 G2 持平（compare-branch 中位数翻过，arith-loop run3 64,182 ns/op 含噪声）。peephole 仅 correctness-green，未单独过门。W2.1-lite 设计落盘 `openspec/changes/jit-stage-c3-clif-inline/design.md` D2a（在当前 24 字节 `repr(C,u8)` 布局上直接内联 IC 命中路径，Number 槽位，运行期探针烘焙偏移）。后续：W2.1-lite 实现（E3 已派发）→ W2.2 → W3 → W4 → 5.1 16/16。

**W1.1 设计预研（2026-12-26，只读）**：设计文档 `docs/jit-value-64bit-design.md` 落盘（current Value enum `#[repr(C,u8)]` 24B 布局 + Rc 所有权分布按文件统计 + NaN-boxing vs 16B tag+payload 两种 64 位候选 + 三 workload 微基准方案 + GC 契约调整 + 分片策略 + 签名改动清单 + 风险 + 工作量）；建议 first slice = W1.1-a（`value.rs` + `gc.rs`）。未决点（需裁决）：栈上 `Value` 局部变量显式根枚举、表示选型（微基准定）、`JsSymbol` 16 字节 payload 在 NaN-box 下的存放。
