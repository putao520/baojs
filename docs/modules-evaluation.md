# baojs ECMAScript Modules（REQ-BAOJS-008）实现前只读调研报告

> **任务**：REQ-BAOJS-008 Modules 实现前只读调研——盘点 parser/compiler/VM 中现有的模块相关面，按 ECMA-262 原文梳理 Module Record、链接与求值、live binding、循环依赖下 TDZ 访问抛 ReferenceError、dynamic import 返回 Promise、TLA 这几项语义落到 baojs 需要新增或改动哪些结构。
> **仓库**：`/home/putao/code/rust/baojs`（独立仓，分支 `pure-rust-eval`，HEAD `9aed9cd`）。
> **调研时间**：2026-12-13（只读，未跑 `cargo`，未修改 baojs 仓内任何源码/Cargo.toml/Cargo.lock/PRD/SPEC）。
> **唯一写产物**：`docs/modules-evaluation.md`。
> **规范真源**：ECMA-262 2020（11.0）`https://262.ecma-international.org/11.0/`，抽取 `/tmp/ecma262-es2020-spec/modules.txt`（72 KiB，87 个 `sec-*` 章节）；TLA 相关字段追加参考 ECMA-262 2022（13.0）`https://262.ecma-international.org/13.0/`。
> **注意**：本报告调研期间，`crates/interpreter` 邻接面（builtins/vm/compiler/bytecode）正处于另一执行体在途写入状态（vm.rs 已引用 `promise::PromiseRecord` 等类型，但 `crates/interpreter/src/promise.rs` 文件在调研期间曾短暂出现又消失、`lib.rs` 未声明 `mod promise`）；所有行号锚均为调研时刻快照，邻接面落地后需复核。

---

## 0. 一句话结论

baojs **完全未实现** Module goal symbol / ModuleRecord / 链接与求值 / 模块环境 / namespace 对象 / dynamic import 运行时面：lexer 仅把 `import`/`export` 识别为保留字，parser 把静态 import/export 声明当作 `SyntaxError` 拒绝，把 dynamic `import()` 解析成 `ExprKind::ImportCall` 但 compiler 将其标 `Unsupported`；bytecode `Program`/`Chunk` 无任何模块字段；VM 无 module registry、无 HostResolveImportedModule/HostImportModuleDynamically 钩子。**唯一已具有的基础是 BindingCell（value.rs:41-50）的 initialized/mutable/lenient 语义，它直接对应 Module Environment Record 的 indirect binding 与 TDZ 机制。**

---

## 1. 现有模块相关面清单（parser 与 compiler）

### 1.1 Lexer

| 证据 | 说明 |
|---|---|
| `crates/interpreter/src/parser/lexer.rs:24-63` `Keyword` enum | `Import`(56)、`Export`(57) 已是保留字 token |
| `lexer.rs:98-99` | `Keyword::text()` 映射 `"import"` / `"export"` |
| `lexer.rs:1550` 行（全文） | 无 `module`/`import.meta`/`import attributes` 的独立 token 形态 |

结论：词法层把 `import`/`export` 识别为保留字是唯一已有面；所有后续语法仍需在 parser 层落地。

### 1.2 AST（`crates/interpreter/src/parser/ast.rs`）

| 证据 | 说明 |
|---|---|
| `ast.rs:7-11` `Script { strict, body }` | **只有 Script goal symbol**；无 `Module` goal symbol、无 `ModuleItem`/`ModuleBody` |
| `ast.rs:14-17` `StmtListItem` | 只有 `Statement`/`Declaration`；无 `ImportDeclaration`/`ExportDeclaration` |
| `ast.rs:19-28` `Decl` | 只有 Function/Lexical/Class/Unsupported；无 module declaration 节点 |
| `ast.rs:300` `ExprKind::ImportMeta` | 变体存在（无字段），compiler 拒绝 |
| `ast.rs:302-307` `ExprKind::ImportCall(Box<Expr>, Option<Box<Expr>>) ` | dynamic import 两参形态（ES2020 规范只一参，第二个是 import attributes/assertions 提案的超集） |
| `ast.rs:19-28` | 无 `Module`/`ModuleRecord`/`ImportEntry`/`ExportEntry` 任何结构 |

### 1.3 Parser（`crates/interpreter/src/parser/parser.rs`）

| 行号 | 代码形态 | 说明 |
|---|---|---|
| 162-165 | `pub fn parse_script(source) -> PResult<Script>` | 唯一入口；无 `parse_module` |
| 360-377 | `parse_script_inner` | 只按 Script goal symbol 解析 |
| 542-552 | `TokenKind::Keyword(Keyword::Import)` 分支 | 若后随 `(` 或 `.` 走表达式；否则 `Err("import declarations are not supported")` |
| 553-555 | `TokenKind::Keyword(Keyword::Export)` | `Err("export declarations are not supported")` |
| 3697-3705 | parse_primary `Import` + `(` | `parse_dynamic_import_arguments` → `ExprKind::ImportCall` |
| 3706-3715 | parse_primary `Import` + `.` | 要求 contextual `meta`，然后 `Err("import.meta is only allowed in module code")` |
| 3716 | 其余 | `Err("import declarations are not supported")` |
| 3531-3555 | `parse_dynamic_import_arguments` | 严格文法：≥1 参、≤2 参、禁 spread、禁空参、允许尾逗号 |
| 5285-5295 | `dynamic_import_requires_at_least_one_argument` | 测试 |
| 5290-5295 | `dynamic_import_rejects_new_callee` | 测试 |
| 5335-5340 | `import_meta_is_not_allowed_in_scripts` | 测试 |

结论：parser 已完整实现 dynamic import 的**语法**与**早期错误**（参数个数/spread），但**静态 import/export 声明与 `import.meta` 都被拒绝**；goal symbol 仅 Script。

### 1.4 Compiler（`crates/interpreter/src/compiler`）

| 证据 | 说明 |
|---|---|
| `compiler/mod.rs:37-41` `pub fn parse` | 只调 `parser::parse_script` |
| `compiler/mod.rs:43-58` `pub fn compile` | `compile_script`，产出 `Rc<Program>` |
| `compiler/expr.rs:203-205` | `ExprKind::NewTarget \| ExprKind::ImportMeta` → `Unsupported` |
| `compiler/expr.rs:206-210` | `ExprKind::SuperCall \| ExprKind::ImportCall \| ExprKind::BinaryInPrivate` → `Unsupported` |
| `compiler/mod.rs:462-478` Chunk 构造 | 字段：instructions/constants/lines/registers/locals/parameters/strict/handlers/upvalues/arguments_slot/parameter_map/self_capture/generator_state_slot——**无模块字段** |
| `compiler/mod.rs:189` `FnState.blocks: Vec<HashMap<String, BindingSlot>>` | 仅函数内作用域；无模块级 environment |

结论：compiler 在 199-210 行把 ImportCall/ImportMeta 全部标 `Unsupported`；无 `compile_module` 入口、无模块降级路径。

### 1.5 Bytecode（`crates/bytecode/src/lib.rs`）

| 证据 | 说明 |
|---|---|
| `lib.rs:181-185` `Program { functions: Vec<Chunk> }` | **单一程序结构**，无 ModuleRecord/ModuleSpecifier 表 |
| `lib.rs:51-89` `Chunk` | 无 `module`/`import_entries`/`export_entries`/`requested_modules` 字段 |
| `lib.rs:210-529` `Instruction` | 无 Import/Export/Module* 指令；tag 表（BYTECODE.md）仅 0-28 + 29-31 异常 + generator Yields + Await |
| `BYTECODE.md` 全文 | 无 module 相关 opcode/字段 |

结论：bytecode 层无任何模块相关结构。

### 1.6 VM / Realm / Host（`vm.rs` / `lib.rs` / `builtins.rs`）

| 证据 | 说明 |
|---|---|
| `vm.rs:173-283` `Vm` struct | program/globals/prototypes/generators/promise_records/async_suspensions/capability_*/microtasks/.../frames/host/steps/.../deferred——**无 module registry、无当前模块指针** |
| `vm.rs:30-35` `HostHooks` | 仅 console_log/print——无 `resolve_imported_module`/`import_module_dynamically` |
| `lib.rs:164-274` `Realm` | globals + host；无 `[[ModuleMap]]`/`[[LoadedModules]]` |
| `lib.rs:111-125` `execute*` | 只能编译+跑脚本 |
| `builtins.rs:46-49` `TEST262_HOST_APIS_MISSING` | 包含 `AbstractModuleSource`——test262 AbstractModuleSource 面被显式登记为缺失 |
| `crates/harness/src/main.rs:547-554` | `unsupported_flags` 含 `"module"`——flags 含 module 的 test262 用例直接 `unsupported(configuration)` |

### 1.7 重要 caveat：neighbor 执行面在途

vm.rs 已经引用 `promise::PromiseRecord` 等类型（lib.rs 未声明 `mod promise`、文件系统中 `crates/interpreter/src/promise.rs` 在调研期间曾短暂出现又消失），builtins.rs 已安装 collections/Weak/Proxy/generator intrinsics，compiler/expr.rs 已有 `compile_await` 与 `Await` 指令、bytecode 已有 `Await` 变体。这说明 `REQ-BAOJS-001 D2`（Promise/async）正在并行落地；本报告 §3 的依赖点判断基于调研时刻的**不完整** Promise 面，最终实施时必须与 D2 落地后的实际接口对齐。

---

## 2. ECMA-262 Module 语义逐项对照表

规范基线：ES2020（11.0）§15.2 Modules 全文（modules.txt 72 KiB / 87 `sec-*` 章节）。TLA 相关字段以 ES2022（13.0）为对照（ES2020 无 TLA）。

| # | 语义项 | 规范章节 | baojs 现状 | 落地到 baojs 需要的结构 | 依赖关系 |
|---|---|---|---|---|---|
| 1 | Module goal symbol 与 ModuleBody 求值 | §15.2.1.22 `Runtime Semantics: Evaluation`；§10（Module goal symbol） | **无**：只有 `Script` goal symbol（ast.rs:7-11, parser.rs:162-165） | AST：新增 `Module`/`ModuleBody`/`ModuleItem`/`ImportDeclaration`/`ExportDeclaration`；parser 入口 `parse_module`； lexer 无新增 | 前置：parser 重构 |
| 2 | Abstract Module Record 字段 | §15.2.1.15 Table 38（`[[Realm]]`/`[[Environment]]`/`[[Namespace]]`/`[[HostDefined]]`） | **无** | Rust trait/struct：`ModuleRecord { realm, environment: Option<ModuleEnv>, namespace: Option<ObjectRef>, host_defined: Value }`；最低一个 `SourceTextModule` 实现 | 前置：Realm 引用 |
| 3 | Abstract methods（GetExportedNames/ResolveExport/Link/Evaluate） | §15.2.1.15 Table 39 | **无** | trait 方法 `get_exported_names`, `resolve_export`, `link`, `evaluate` | 前置：#2 |
| 4 | Cyclic Module Record 额外字段 | §15.2.1.16 Table 40（`[[Status]]` unlinked→linking→linked→evaluating→evaluated；`[[EvaluationError]]`；`[[DFSIndex]]`；`[[DFSAncestorIndex]]`；`[[RequestedModules]]`） | **无** | struct 字段 + 状态枚举；DFS 用整数计数器 | 前置：#2 |
| 5 | InnerModuleLinking（DFS 强连通分量） | §15.2.1.16.1.1 | **无** | 递归函数 `inner_module_linking(module, stack, index) -> Result<usize>`；HostResolveImportedModule 调用；SCC 收口时批量转 `linked` | 依赖：#4、#8 |
| 6 | Link() 失败回滚 | §15.2.1.16.1 | **无** | 失败时将 stack 中所有 `linking` 模块置 `unlinked`、`[[Environment]]=undefined`、DFS 字段清除 | 依赖：#5 |
| 7 | InnerModuleEvaluation | §15.2.1.16.2.1 | **无** | 递归求值；`[[Status]]=evaluating`→`evaluated`；失败时 stack 中所有 evaluating 模块记录 `[[EvaluationError]]` | 依赖：#4、#10 |
| 8 | HostResolveImportedModule | §15.2.1.18 | **无**：`HostHooks` trait（vm.rs:30-35）无此方法 | trait 方法 `host_resolve_imported_module(ref_module: Option<ModuleId>, specifier: &str) -> Result<ModuleId>`；baojs 需定义 specifier→source 映射与 ModuleRecord 缓存键 | 依赖：#2、loader 设计 |
| 9 | HostImportModuleDynamically | §15.2.1.19 | **无** | trait 方法 `host_import_module_dynamically(ref_module, specifier, promise_capability)`——**必须正常完成 undefined**，异步经 FinishDynamicImport | 依赖：#10、Promise 5.1 |
| 10 | FinishDynamicImport | §15.2.1.20 | **无** | 异常 → `Call(promiseCapability.[[Reject]])`；正常 → HostResolveImportedModule（已 Evaluate）→ GetModuleNamespace → `Call(promiseCapability.[[Resolve]])` | 依赖：#8、#11、#12、Promise 5.1 |
| 11 | GetModuleNamespace（懒创建 namespace 对象） | §15.2.1.21 | **无** | `ModuleRecord.namespace: Option<ObjectRef>` 懒初始化；`GetExportedNames` + `ResolveExport` 过滤无歧义名；`ModuleNamespaceCreate` | 依赖：#12、#13、#14 |
| 12 | Source Text Module Record 额外字段 | §15.2.1.17 Table 42：`[[ECMAScriptCode]]`/`[[Context]]`/`[[ImportMeta]]`/`[[ImportEntries]]`/`[[LocalExportEntries]]`/`[[IndirectExportEntries]]`/`[[StarExportEntries]]` | **无** | struct 字段；`[[ECMAScriptCode]]` = 解析后的 Program/Chunk（或 AST）；`[[Context]]` = ECMAScript execution context（函数指针 null + ScriptOrModule=module） | 依赖：#1、#2、#15 |
| 13 | ImportEntry Record（Table 43） | §15.2.1.17 | **无** | struct `{ module_request: String, import_name: String, local_name: String }`；side-effect-only import 不创建 ImportEntry | 前置：parser 静态语义 |
| 14 | ExportEntry Record（Table 45） | §15.2.1.17 | **无** | struct `{ export_name: Option<String>, module_request: Option<String>, import_name: Option<String>, local_name: Option<String> }` | 前置：parser 静态语义 |
| 15 | ParseModule | §15.2.1.17.1 | **无**：仅 `parse_script`（parser.rs:162） | `parse_module(source) -> Result<Module, ParseError>`；early error 收集；派生 `requested_modules`/`import_entries`/`export_entries`；区分 local vs indirect vs star export | 依赖：#1、#13、#14、§15.2.2/§15.2.3 静态语义 |
| 16 | GetExportedNames | §15.2.1.17.2 | **无** | 递归 DFS export* 集合，含 star 导出递归与循环防护（exportStarSet） | 依赖：#11、#14、#8 |
| 17 | ResolveExport | §15.2.1.17.3 | **无** | 返回 `ResolvedBinding { module, binding_name }` 或 null 或 `"ambiguous"`；resolveSet 循环检测；local→indirect→star 三级 | 依赖：#14、#8 |
| 18 | InitializeEnvironment | §15.2.1.17.4 | **无** | NewModuleEnvironment(realm global env)；为每个 ImportEntry CreateImportBinding（间接绑定）；var 声明 CreateMutableBinding+InitializeBinding undefined；lexical 声明 CreateImmutable/MutableBinding + 函数声明 InstantiateFunctionObject+InitializeBinding | 依赖：#12、#13、#17、§8.1.1.5 |
| 19 | ExecuteModule | §15.2.1.17.5 | **无** | 挂起当前 EC，push module context，eval `[[ECMAScriptCode]]`，还原 | 依赖：#12、#18、VM 帧模型 |
| 20 | Module Environment Record 与 indirect binding | §8.1.1.5 Table 21、§8.1.1.5.1 GetBindingValue、§8.1.1.5.5 CreateImportBinding | **部分**：`BindingCell { value, initialized, mutable, lenient_immutable }`（value.rs:41-50）是完全对位的细胞；但 cells 仅限定在单帧/单 Program 内 | 需：跨 Program 的 `BindingCellRef`（Rc<RefCell<BindingCell>>）共享通道，或 module env 持有 binding→cell 的 map；GetBindingValue 间接读 target module env | 依赖：#18、#4 |
| 21 | 循环依赖 TDZ → ReferenceError | §8.1.1.5.1（uninitialized binding → ReferenceError）；§15.2.1.16.3 例 4 | **部分**：TDZ 已在 LoadReg/StoreReg + ResetLexical 层实现（BYTECODE.md Layout rules）；但仅限单帧 | 需：跨模块的 binding 初始化状态共享（#20）；循环图初始化期读未初始化 export 抛 ReferenceError | 依赖：#20、#5、#7 |
| 22 | Module Namespace Object exotic 行为 | §26.3 + §9.4.6 | **无**：`ObjectKind`（object.rs:44-60）无 ModuleNamespace 变体 | 需：新 ObjectKind 变体或 handler trait；`[[Get]]` 直读 target binding（live）、`[[Set]]` 恒 false、ownKeys 排序、`@@toStringTag`="Module"、`[[Prototype]]=null`、冻结 | 依赖：#11、#17 |
| 23 | import 语法与静态语义 | §15.2.2（ImportDeclaration/ImportClause/NamedImports/ImportSpecifier/ModuleSpecifier）+ §15.2.2.1 Early Errors（BoundNames 重复）+ §15.2.2.3 ImportEntries + §15.2.2.5 ModuleRequests | **无**：parser 拒绝所有 import 声明（parser.rs:542-550） | AST 节点 + parser + 静态语义（BoundNames/ImportEntries/ModuleRequests）+ 重复绑定 early error | 前置：#1 |
| 24 | export 语法与静态语义 | §15.2.3（ExportDeclaration/ExportFromClause/NamedExports/ExportSpecifier）+ §15.2.3.1 Early Errors + §15.2.3.3 ExportedBindings + §15.2.3.4 ExportedNames + §15.2.3.5 ExportEntries + §15.2.3.6 ExportEntriesForModule + §15.2.3.7 IsConstantDeclaration + §15.2.3.9 ModuleRequests + §15.2.3.10 ReferencedBindings | **无**：parser 拒绝所有 export 声明（parser.rs:553-555） | AST 节点 + parser + 静态语义（local vs indirect vs star 三类 export entry 派生，ParseModule §15.2.1.17.1） | 前置：#1、#15 |
| 25 | ImportCall → Promise | §12.3.10.1（`NewPromiseCapability(%Promise%)` + `HostImportModuleDynamically` + `IfAbruptRejectPromise`） | **部分**：parser 已支持语法（parser.rs:3697-3705）；compiler 拒绝（expr.rs:207-210）；VM 无 `%Promise%` intrinsic 与 job queue（Promise 面在 D2 途中） | 需：Promise 5.1 落地 + NewPromiseCapability + HostImportModuleDynamically 钩子 + FinishDynamicImport + GetModuleNamespace；`import()` 在 VM 层生成 promise 并异步 resolve 到 namespace 对象 | 依赖：Promise 5.1、#8、#9、#10、#11 |
| 26 | import.meta | §12.3.12.1.1 `HostGetImportMetaProperties`（默认空 list）+ §15.2.1.17 Table 42 `[[ImportMeta]]` | **语法已解析但拒绝**（parser.rs:3706-3715 `Err("import.meta is only allowed in module code")`；compiler expr.rs:203-205） | 需：Module goal symbol + `[[ImportMeta]]` 懒创建对象 + HostGetImportMetaProperties 钩子；parser 允许 import.meta 仅在 module code | 依赖：#1、#12 |
| 27 | TLA（Top-Level Await） | ES2022 §15.2.1.16 Table 40 增 `[[HasTLA]]`/`[[AsyncEvaluation]]`/`[[AsyncParentModules]]`/`[[PendingAsyncDependencies]]`/`[[CycleRoot]]` + `evaluating-async` 状态；ExecuteAsyncModule；AsyncModuleExecutionFulfilled/Rejected | **语法面**：`ExprKind::Await` 已有（await 表达式），async function 已编译（compiler/expr.rs:216 compile_await）；**但模块顶层 await 未定义** | 需：Module goal symbol 允许 await；[[HasTLA]] 静态语义；ExecuteAsyncModule + promise capability + 异步依赖计数；InnerModuleEvaluation 的 async 分支；模块求值返回 Promise | 依赖：#1、#7、#12、Promise 5.1、async frames（REQ-BAOJS-001 D2） |
| 28 | Module Namespace Object `@@toStringTag`="Module" | §26.3.1 | **无** | 需：namespace 对象安装 `Symbol.toStringTag`（当前 baojs 无 Symbol 面——REQ-BAOJS-003/006 范围，需确认） | 依赖：Symbol 面 |

---

## 3. dynamic import 与 TLA 对 Promise（5.1）实现的依赖点

### 3.1 Dynamic Import（§12.3.10.1 + §15.2.1.19/20）

ES2020 算法原文要点（已抽取）：

```
ImportCall: import(AssignmentExpression)
  referencingScriptOrModule = GetActiveScriptOrModule()
  argRef = evaluating AssignmentExpression
  specifier = GetValue(argRef)
  promiseCapability = NewPromiseCapability(%Promise%)
  specifierString = ToString(specifier)
  IfAbruptRejectPromise(specifierString, promiseCapability)
  HostImportModuleDynamically(referencingScriptOrModule, specifierString, promiseCapability)
  return promiseCapability.[[Promise]]
```

baojs 落地需要的 5.1 Promise 面：

1. **`%Promise%` intrinsic**：realm 安装 Promise 构造器 + `Promise.prototype`（当前 builtins.rs install() 无 Promise，见 §1.6）。
2. **`NewPromiseCapability`**（§25.6.1.5）：构造 promise + resolve/reject；需要 CreateResolvingFunctions（§25.6.1.3）与 `[[AlreadyResolved]]` 共享记录。
3. **`IfAbruptRejectPromise`**（§25.6.1.1.1）：specifier ToString 抛错时 reject 而非同步 throw——需要 try/catch 包装或 Result→reject 转换。
4. **`HostImportModuleDynamically`**（§15.2.1.19）：必须正常完成 undefined，异步完成经 FinishDynamicImport；需要 HostHooks trait 新方法 + 异步调度（job queue）。
5. **`FinishDynamicImport`**（§15.2.1.20）：abrupt → Call reject；正常 → HostResolveImportedModule（**必须已 Evaluate**）→ GetModuleNamespace → Call resolve。
6. **microtask checkpoint**：resolve/reject 函数的 `.then` 反应必须在 checkpoint 才调度（§25.6.1.8 TriggerPromiseReactions → HostEnqueuePromiseJob）；baojs 已在 vm.rs 声明 `microtasks: VecDeque<promise::Microtask>` 字段与 `microtask_checkpoint_running` 守卫（REQ-BAOJS-001 D2 途中）。

**依赖点结论**：dynamic import = Promise 5.1 的「消费者」——它不直接操作 Promise 内部，但需要 `NewPromiseCapability`/resolve/reject/HostEnqueuePromiseJob 全部就位。**当前 Promise 面处于 in-flight 状态**（§1.7），dynamic import 的实施必须等 5.1 落地后。

### 3.2 TLA（Top-Level Await）

ES2020 **没有** TLA（top-level `await` 是 ES2022 引入）。ES2022 增量：

- Cyclic Module Record 字段表增加：`[[HasTLA]]`、`[[AsyncEvaluation]]`（unlinked→linking→linked→evaluating→evaluated→evaluating-async）、`[[AsyncParentModules]]`、`[[PendingAsyncDependencies]]`、`[[CycleRoot]]`
- 新增 `ExecuteAsyncModule` + `AsyncModuleExecutionFulfilled`/`AsyncModuleExecutionRejected`
- InnerModuleEvaluation 增 async 分支：当 module.[[HasTLA]] 为 true 时，module 不直接 ExecuteModule，而是注册为 async module，返回 promise
- 顶层 Evaluate 返回 Promise

baojs 落地需要的结构（超集于 §2.27）：

1. Module goal symbol 允许 `await` at top level（parser 需 Module goal symbol + `await` contextual keyword 在 module 顶层合法）
2. `[[HasTLA]]` 静态语义：module body 是否含 top-level await
3. ExecuteAsyncModule：调用模块的 ExecuteModule，捕获结果，settled 时 resolve/reject module promise
4. 异步依赖计数：`[[PendingAsyncDependencies]]` + `[[AsyncParentModules]]`；当计数归零且为 cycle root 时 settled
5. InnerModuleEvaluation 的 async 分支与 DFS 递归返回值变化
6. 顶层 Evaluate 返回 Promise（host 侧）

**与 baojs 现有 async 面的交互**：TLA 的「挂起模块帧」与 async function 的 `Await` 指令（compiler/expr.rs:216 `compile_await` + bytecode `Await` + vm.rs `pending_await`/`async_suspensions`）是同构的——都需要 VM 能挂起一个帧并保留其 registers/cells。**但模块顶层帧的 ScriptOrModule/Function=null 与函数帧不同**（§15.2.1.17.4 step 19-21），需要 VM 支持「script/module 顶层帧」的挂起/恢复。

**依赖点结论**：TLA = async function 状态机 + module 求值异步化 + Promise 5.1 + 完整 job queue。**TLA 是否在 scope 内是显式未决项**（§5 U1）——ES2020 基线无 TLA；如果 REQ-BAOJS-008 要求 TLA，则规范基线必须升到 ES2022+。

---

## 4. 与 baojs 单线程单 JSContext 模型相关的约束

1. **单 Program 模型**：`Program { functions: Vec<Chunk> }`（bytecode/lib.rs:181-185）是「一个脚本一个 Program」；多模块需要 per-module Program + 跨 Program 的 import binding 桥，或扩展 Program 增加 module metadata（[[RequestedModules]]/[[ImportEntries]]/[[ExportEntries]]）。
2. **Realm 单例 globals**：`Realm`（lib.rs:164-274）只有 globals + host；模块的 `[[Realm]]` 字段要求所有模块共享同一 Realm，module env 的 outer 是 `realm.[[GlobalEnv]]`（§15.2.1.17.4 step 8）。**多 Vm 实例共享 globals 已有先例**（`Vm::with_globals`/`execute_with_host`，builtins `$262.evalScript` 用独立 Vm）——模块求值应复用此模式，但 frames 必须隔离。
3. **Rc 非 Send**：所有句柄 Rc/Weak/Rc<Program> 非 Send；单线程无问题，但 servo 接入（P5）每 ScriptThread 一 Realm 的边界必须保持——module registry 不能跨线程裸共享。
4. **DFS 递归深度**：InnerModuleLinking/Evaluation 是深度递归（§15.2.1.16.1.1/2.1）；baojs 是 Rust 栈递归，深图会栈溢出。需要显式栈或深度上限（同 servo StyleThread 16MiB 经验）。
5. **BindingCell 跨 Program 共享**：`BindingCellRef = Rc<RefCell<BindingCell>>`（value.rs:50）是 Rc，可跨 Program 传递（FunctionKind::User 已携带 `upvalues: Vec<BindingCellRef>`，value.rs:52-59）。这是 live binding 的天然载体——但需要 Module Environment Record 持有 binding→cell 的 map，并在 CreateImportBinding 时共享 target module 的 cell。
6. **Execution context 栈**：模块顶层帧的 Function=null、ScriptOrModule=module（§15.2.1.17.4 step 19-21）；VM 的 `frames: Vec<Frame>` 是全局帧栈，需要区分「script 顶层帧」vs「module 顶层帧」vs「函数帧」，以便 tagged-template site identity（`current_program()` vm.rs:360-366）和 realm globals 正确。
7. **template site id 唯一性**：compiler 的 `template_sites: u32` 是 per-Compiler 计数（expr.rs:386-390）；两个模块各自编译会撞 id。需要 per-module 或 per-realm site id 空间。
8. **microtask checkpoint**：dynamic import/TLA 依赖 `microtasks` 队列（vm.rs:210-214，REQ-BAOJS-001 D2 途中）；checkpoint 必须在 module 求值返回前 drain。
9. **GC 根枚举**：挂起的 module 帧（TLA）必须留在 `frames` Vec 中以被 GC 扫描（同 generator 面的 GC 纪律）。

---

## 5. 未决问题清单

| # | 问题 | 影响范围 | 建议 |
|---|---|---|---|
| U1 | **目标规范版本**：ES2020（无 TLA）vs ES2022+（含 TLA）。REQ-BAOJS-008 验收标准写「TLA 显式裁决」 | §2.27、§3.2 | 主会话裁决；若要 TLA，则基线升 ES2022+，并重新抽取 spec 章节 |
| U2 | **加载器宿主接口**：HostResolveImportedModule 是 implementation-defined；baojs 需定义 specifier→source 映射（文件系统/虚拟模块表/内嵌） | §2.8、§1.6 HostHooks | 需用户裁决 baojs 的模块加载形态（无 I/O 面，可能仅内存表） |
| U3 | **import() 第二参数**：parser 接受两参（超集），ES2020 只一参；import attributes 是后续提案 | parser.rs:3534-3555、ast.rs:307 | 裁决是否收紧为一参，或保留超集等 attributes 提案 |
| U4 | **Module Namespace Object exotic 行为**：§9.4.6 的 [[Get]]/[[Set]]/ownKeys/[[Prototype]]=null/@@toStringTag | §2.22、object.rs | 需决定新 ObjectKind 变体 vs 普通对象+handler trait；Symbol 面（REQ-BAOJS-003/006）是否已就位影响 @@toStringTag |
| U5 | **循环 TDZ 跨模块**：ReferenceError 抛出点在 Module Env Record.GetBindingValue（§8.1.1.5.1）；baojs BindingCell.initialized 是同语义载体但仅限单帧 | §2.20-21、value.rs:41-50 | 需设计跨 Program 的 binding cell 共享通道 |
| U6 | **模块级 var/function hoisting**：§15.2.1.17.4 step 22-26（var CreateMutableBinding+InitializeBinding undefined；函数 InstantiateFunctionObject+InitializeBinding） | §2.18 | 与脚本 hoisting 语义相同但环境登记不同；需 compiler 模块级 scope 降级 |
| U7 | **求值顺序与 DFS**：InnerModuleEvaluation 的递归与 SCC 收口 | §2.7、§4.4 | 需显式栈或深度上限 |
| U8 | **test262 module 载具**：harness 把 `module` flag 直接标 unsupported（main.rs:547-554） | §1.6、harness/main.rs | 需新载具：按 specifier 从文件系统加载模块图 |
| U9 | **import.meta 内容**：HostGetImportMetaProperties 默认空 list（§12.3.12.1.1） | §2.26 | baojs 是否暴露 url 等属性（需宿主提供） |
| U10 | **模块缓存键**：spec 要求 HostResolveImportedModule 对同一 (ref, specifier) 返回同一 ModuleRecord | §2.8 | 需 Realm/进程级缓存 |
| U11 | **单 Program 模型**：Program 无 module 身份；是否需要 ModuleRecord 持 Rc<Program> | §4.1 | 影响 bytecode/VM 全面 |
| U12 | **TLA 与 VM 帧模型**：模块顶层帧挂起/恢复与 async function 状态机的交互 | §3.2、§4.6 | 需 VM 支持 script/module 顶层帧挂起 |
| U13 | ** neighbor 面 in-flight**：Promise/async 面正在并行落地（§1.7）；dynamic import/TLA 的 Promise 依赖点必须等 5.1 落地后对齐 | §3、§1.7 | 与 5.1 执行体协调接口 |

---

## 附录 A：规范抽取来源与方法

- ES2020（11.0）HTML：`https://262.ecma-international.org/11.0/`（6.5MB，curl 落 `/tmp/ecma262-es2020-spec/ecma262-2020.html`）。
- 抽取脚本 `/tmp/extract_modules.py`：按 `<emu-clause id="sec-modules">` 配对计数到闭合，写 `/tmp/ecma262-es2020-spec/modules.txt`（72,175 bytes，87 个 `=== sec-* ===` 章节）。
- 补充条款抽取 `/tmp/extract_clause.py`：按 id 抽取 sec-hostgetimportmetaproperties、sec-module-namespace-objects、sec-module-environment-records、sec-import-call-runtime-semantics-evaluation、sec-source-text-module-record-initialize-environment 等。
- ES2022（13.0）HTML：`https://262.ecma-international.org/13.0/`（7.1MB，落 `/tmp/ecma262-es2022-spec/ecma262-2022.html`），仅用于 TLA 字段表（§3.2）。
- 本报告所有规范章节号均来自上述抽取文本的标题行（如 `15.2.1.16 Cyclic Module Records`），未凭记忆填写。

## 附录 B：源码证据索引

| # | 文件:行 | 内容 |
|---|---|---|
| 1 | `crates/interpreter/src/parser/lexer.rs:56-57, 98-99` | Keyword::Import/Export 保留字 |
| 2 | `crates/interpreter/src/parser/parser.rs:162-165` | parse_script 唯一入口 |
| 3 | `crates/interpreter/src/parser/parser.rs:542-555` | import/export 声明拒绝点 |
| 4 | `crates/interpreter/src/parser/parser.rs:3531-3555` | parse_dynamic_import_arguments |
| 5 | `crates/interpreter/src/parser/parser.rs:3697-3717` | parse_primary Import 分支 |
| 6 | `crates/interpreter/src/parser/parser.rs:5285, 5290, 5335` | 相关测试 |
| 7 | `crates/interpreter/src/parser/ast.rs:7-11, 19-28, 300, 302-307` | Script/Decl/ImportMeta/ImportCall |
| 8 | `crates/interpreter/src/compiler/mod.rs:37-58` | parse/compile 入口 |
| 9 | `crates/interpreter/src/compiler/mod.rs:189, 462-478` | FnState.blocks / Chunk 构造 |
| 10 | `crates/interpreter/src/compiler/expr.rs:199-210` | ImportMeta/ImportCall 拒绝 |
| 11 | `crates/bytecode/src/lib.rs:51-89, 181-185, 210-529` | Chunk/Program/Instruction |
| 12 | `crates/interpreter/src/vm.rs:30-35, 173-283` | HostHooks / Vm struct |
| 13 | `crates/interpreter/src/lib.rs:111-125, 164-274` | execute* / Realm |
| 14 | `crates/interpreter/src/builtins.rs:46-49` | TEST262_HOST_APIS_MISSING 含 AbstractModuleSource |
| 15 | `crates/interpreter/src/value.rs:41-50, 52-59` | BindingCell / BindingCellRef / FunctionKind upvalues |
| 16 | `crates/harness/src/main.rs:547-554` | unsupported_flags 含 "module" |
| 17 | `crates/interpreter/src/object.rs:44-60` | ObjectKind 枚举（无 ModuleNamespace 变体） |

---

*报告结束。本报告为只读调研产物，不构成实施合同；实施前需主会话裁决 U1（规范版本/TLA 范围）与 U2（加载器形态）等未决项。*
