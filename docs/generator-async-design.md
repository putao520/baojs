# baojs P2 切片 6f 设计预研报告：generators/async 语义实现方案

> **任务**: REQ-PURE-015 AC3 generators 语义实现前置设计（用户裁决 2026-12-11 A 实现，ruling-ledger 锚 0cd4766e47099dcc）
> **来源**: 6f 预研执行体（只读，95 工具轮，2026-12-11）；本文件为实现派单的唯一设计真源。

## 1. Parser/Lexer 现状（file:line 证据）

| 维度 | 现状 | 证据 |
|------|------|------|
| Lexer 关键字 | `async`/`yield`/`await` 不在 `Keyword` enum；contextual identifier | `parser/lexer.rs:24-63` |
| Contextual 检测 | `at_contextual("async"/"yield"/"await")` | `parser/parser.rs:220-225`, `:2527`, `:3073`, `:3590-3596` |
| AST 节点 | `ExprKind::Await(Box<Expr>)`、`ExprKind::Yield(Option<Box<Expr>>, bool /*delegate*/)` | `parser/ast.rs:309-310` |
| FunctionDecl/Expression | 带 `is_generator: bool`、`is_async: bool` | `parser/ast.rs:31-37`, `:366-372` |
| function*/async function | 完整解析，`with_function_context(is_async, is_generator, …)` | `parser/parser.rs:1662-1746` |
| async arrow | `try_parse_arrow` → `arrow_after_async` 设 `is_async=true` | `parser/parser.rs:2567-2682` |
| yield 表达式 | `yield`/`yield*`/带/不带参数 | `parser/parser.rs:2809-2834` |
| await 表达式 | `in_async && at_contextual("await")` → `ExprKind::Await` | `parser/parser.rs:3071-3080` |
| object method | `PropertyDefinition::Method { is_async, is_generator }` | `parser/parser.rs:4091-4190` |
| for-await-of | Parser 识别 `ForOf { r#await: bool }`，compiler 拒绝 | `parser/ast.rs:172-177`, `compiler.rs:2223` |

**结论**: Parser/Lexer 已完整支持语法，AST 携带完整语义信息，**编译器是唯一拦截点**。

## 2. 编译器拒绝点（Unsupported 注入）

| 位置 | 触发条件 | 错误消息 |
|------|----------|----------|
| `compiler.rs:1475-1477` | `FunctionDecl.is_generator \|\| is_async` | `"async/generator function"` |
| `compiler.rs:3187-3190` | `ExprKind::Function { is_async, is_generator }` | 同上 |
| `compiler.rs:3276-3278` | `ExprKind::Await(_) \| ExprKind::Yield(_, _)` | `"await/yield (P4 async/generator)"` |
| `compiler.rs:3695` | Object method `is_async \|\| is_generator` | `"async/generator object method"` |
| `compiler.rs:2223` | `ForOf { r#await: true }` | `"for-await-of loop"` |

V26 归因的 28 variants（≈14 cases）即命中上述点。

## 3. VM 执行模型现状（可复用基础设施）

| 组件 | 现状 | 关键位置 |
|------|------|----------|
| 帧结构 | `Frame { registers, locals, cells, upvalues, self_cell, this_value, arguments, constructing, handlers }` | `vm.rs:89-114` |
| run_to(stop_depth) | 主循环；返回 `Option<Value>` | `vm.rs:798-848` |
| 同步嵌套调用 | `finish_nested_call`/`run_deferred_call` → `push_user_frame` → `run_to(base_depth)` | `vm.rs:713-740`, `:1896-1937` |
| 异常分发 | `dispatch_exception` innermost-first 弹 handler | `vm.rs:1382-1427` |
| Throw 指令 | `Instruction::Throw { src }` → `Err(JsError::thrown)` | `vm.rs:955-958`, `:837-845` |
| 闭包捕获 | `MakeFunction` 组装 `JsFunction::User { upvalues }` | `vm.rs:1010-1040` |
| arguments | `make_frame` Annex B mapped parameters 共享 cells | `vm.rs:1549-1588` |
| 微任务/Job Queue | **完全不存在** | — |
| Promise 内建 | **完全不存在**（仅 Object/Function/Array/Error 族） | `builtins.rs` |

可复用点：帧寄存器/cells/upvalues/handlers 支撑挂起帧保活；`run_to(stop_depth)` 天然支持外层驱动器暂停/恢复；`dispatch_exception` 已处理跨帧 unwind（generator `throw()` 直接复用）；GC `Vm::enumerate_roots` 已遍历全部帧字段——**挂起帧只需留在 `frames` Vec 中即可被扫描**。

## 4. Bytecode 指令集现状

异常控制 `TryPush/TryPop/Throw`（`bytecode/lib.rs:322-336`）；调用 `Call/CallMethod/Construct/InstanceOf/LoadThis`（:337-364）；闭包 `MakeFunction/GetUpvalue/SetUpvalue/FreshCell`（:265-280, :373-385）；迭代 `OwnKeys/IterValues/…`（:397-460）。**Generator 相关指令无**（无 Yield/Resume/Suspend/GeneratorCreate/AsyncGeneratorCreate）。

## 5. 实现方案对比 → 裁决：方案 A（状态机编译）

| 维度 | A：状态机编译 | B：原生栈切换（fiber） |
|------|--------------|----------------------|
| 核心思路 | generator/async body 降级为 `switch(state)` 分发字节码；yield/await = `state=N; return`；next()/resume 设 pc 继续 | 独立 native stack/fiber 真挂起（swapcontext/自研） |
| VM 改动 | 新增 `Yield { dst, value, next_state }`/`Await` 指令 + Frame `generator_state` + resume 入口 | Fiber 抽象平台相关（x86_64/ARM64/WASM） |
| GC 交互 | 挂起帧留在 `frames` → 根枚举自动覆盖，**零额外 GC 代码** | 非活跃 fiber 栈需精确栈图/保守扫描，**破坏现有精确 GC 契约** |
| 异常传播 | `throw()` 映射 Throw 注入恢复帧，`dispatch_exception` 直接适用 | 跨 fiber 异常需显式封送 |
| 复用度 | **极高** | **低**（栈管理/GC/异常均重写） |
| 风险 | 状态机膨胀（嵌套 try/for）；P3 JIT 再优化 | 平台汇编 UB；与 run_to 递归模型根本冲突 |

**推荐方案 A**：复用最大、零 GC 破坏、状态机降级是成熟技术（V8/SpiderMonkey/Babel/TS 均采用）、与现有架构一致。方案 B 偏离「纯 Rust、复用优先」铁律，**禁止**。

## 6. Async 微任务/Promise 集成面

需新增：`Promise` 内建（构造器/原型/静态方法，`builtins.rs`）；`microtask_queue: Vec<Microtask>` + `run_to` 返回/异常前 `drain_microtasks()`（`vm.rs`）；async function 编译为返回 Promise 的状态机；`Await` 指令读 promise reg——fulfilled 直接继续，否则注册 continuation 并暂停当前帧。**关键点**：async function 本质 = generator 返回 Promise 的语法糖，与 D1 共享状态机基建，仅在「完成时 resolve promise」vs「构造 IteratorResult」处分歧。

## 7. 切片拆分

| 切片 | 范围 | 文件域 | 预估改动 |
|------|------|--------|----------|
| **D1: Generator 最小可用** | `function*` + `yield`/`yield*` + `next()`/`return()`/`throw()` + IteratorResult `{value,done}` | compiler.rs（状态机降级 pass）、bytecode/lib.rs（Yield/GeneratorCreate）、vm.rs（frame generator_state、resume 入口、IteratorResult 构造）、builtins.rs（%GeneratorPrototype%/%IteratorPrototype%） | ~600-800 行 |
| **D2: Async/Await + Promise** | async function + await + Promise 全家 + microtask queue | compiler.rs（复用 D1 状态机、Await）、bytecode/lib.rs（Await/PromiseCreate/PromiseResolve）、vm.rs（microtask_queue/drain/async resume）、builtins.rs（Promise 实现）、lib.rs | ~1000-1300 行 |

**顺序**：D1 先落地（验证状态机编译/帧挂起恢复/GC/异常），D2 复用 D1 基建。**D1 与切片 6e 文件域重叠（compiler.rs 单写者）——须等 6e 交付 + farm V27 收口后再派 D1**。

## 8. 风险清单

| 风险点 | 受影响机制 | 缓解/验证 |
|--------|------------|-----------|
| dispatch_exception floor | generator throw() 需 `floor = generator_frame_depth`，catch/finally 不越界 | 单测 `try{yield 1}finally{yield 2}` + g.throw(e) |
| run_to 递归模型 | Yield 返回值但**不弹帧**，保留 pc 供 resume | `frame.is_generator && hit_yield → return Some(v)` 不 pop |
| GC 根枚举 | 挂起帧零改动，但需验证 yield 点活变量全在 cells/regs | gc_collect_with_roots 挂起时跑，断言对象存活 |
| arguments 映射 | Annex B mapped cells 跨 yield 一致性 | 单测 `yield a; arguments[0]=42; yield a` |
| closure/self_cell 捕获 | MakeFunction 为 generator 也创建 self_cell | `self_capture: true` |
| 微任务时机 | run_to 返回前必须 drain_microtasks，否则回调延迟破坏 spec | 顶层 run()/finish_nested_call 返回前 drain |
| Promise thenable 同化 | await 需 PromiseResolve 处理 thenable | `call_sync(then, promise, [resolve, reject])` |
| 字节码膨胀 | 深嵌套状态数爆炸 | 基础块合并+死状态消除；P2 求正 P3 优化 |
| for-await-of | 依赖 Symbol.asyncIterator | **D2 范围外，留 P3** |

## 9. 验收锚

- D1: test262 `generator/*` 子集 ≥80% 通过；soak 无泄漏
- D2: test262 `async-function/*`、`promise/*` 子集 ≥70% 通过；microtask 顺序与 V8/Chromium oracle 对拍
- 禁止：引入 BOA/外部 async runtime；修改 GC 根枚举契约；方案 B 原生栈切换

## 证据锚汇总

Parser: `parser/parser.rs:220-225, 2527, 3073, 3590-3596`；AST: `parser/ast.rs:31-37, 309-310, 366-372`；Compiler 拒绝点: `compiler.rs:1475-1477, 3187-3190, 3276-3278, 3695, 2223`；Frame: `vm.rs:89-114`；run_to/dispatch_exception: `vm.rs:713-848, 1382-1427`；GC roots: `vm.rs:2223-2268`；Bytecode: `bytecode/lib.rs:265-460`；Builtins 无 Promise: `builtins.rs:1-220`；禁 BOA 裁决: `docs/parser-decision.md`。
