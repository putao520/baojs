# compiler.rs 模块化清单与调用图分簇（REQ-BAOJS-010 / 任务 2.1）

> 目的：AC1 = 先出「清单 + 调用图分簇 + 共享状态矩阵」再定模块边界；AC2 = 纯结构、零语义漂移。
> 本文**零源码改动**，只产出证据与边界提案，供 Commander 审计后派 2.2（拆分单 owner）。
> 证据来源：① `crates/interpreter/src/compiler.rs` 全文逐行读取（7,231 行，行号精确）；② gsc `search_code` 语义检索与 `analyze(focus=profile)` 符号画像（含真实 referenceCount）；③ `crates/bytecode/src/lib.rs`、`parser/{mod,ast,parser,lexer,span}.rs`、`vm.rs` 邻接面只读检索。

## 0. 证据基线与诚实边界

| 项 | 状态 |
|---|---|
| compiler.rs 行数 | 7,231（`wc -l` 实测） |
| 顶层项 | 2 pub fn + 12 类型 + 3 impl 块 + 30 自由函数 + `#[cfg(test)] mod tests` |
| LSP 索引 | **可用**：`search_code(searchMode=semantic)` 返回真实符号（4/4 命中 `compile_yield_delegate` / `resume_generator` / `target_to_expression`）；`analyze(focus=profile)` `evidenceStatus: complete` |
| LSP 文档符号计数 | compiler.rs `documentSymbolCount=48`（工具上报值；本清单的 fn 级行号来自全文读取，非依赖该计数） |
| `scan(architecture/subsystem)` | **不可用于本任务**：src 根只识别出 `parser` 一个模块（hub-and-spoke，confidence 0.5），subsystem 耦合矩阵全 0 —— 文件级依赖未被该扫描建模，故调用图分簇由「全文读取 + LSP 引用画像」推导，**不是** scan 产物 |
| 编译验证 | **未执行**（按任务 stop 条件不跑 cargo）；本文所有边界提案均为静态结构判断，未经编译验证 |
| 源码文本检索 | 依 REQ-GOV-4 一律走 LSP 语义/结构面，未使用 grep/正则判定 |

---

## 1. 顶层符号清单（compiler.rs，符号名 + 行号 + 职责一句话）

### 1.1 入口与错误类型

| 行 | 符号 | 职责 |
|---|---|---|
| 26 | `pub fn parse(source) -> Result<(), Error>` | 只跑 `parser::parse_script`，丢弃 AST，供语法面自检 |
| 32 | `pub fn compile(source) -> Result<Rc<Program>, Error>` | 解析 → `Compiler::compile_script` → `into_functions` → `Rc<Program>`；把 `CompileError.unsupported` 映射为 `Error::unsupported` |
| 50 | `struct CompileError { unsupported, message }` | 编译期错误载体（unsupported=能力边界，false=引擎不变量破坏） |
| 56 / 62 | `CompileError::unsupported` / `::internal` | 两个构造器 |

### 1.2 编译期数据类型（全部 `compiler.rs` 私有）

| 行 | 符号 | 职责 |
|---|---|---|
| 74 | `enum BindMode { Initialize, Store }` | 声明绑定用 `InitReg`，`var`/赋值模式用 `StoreReg` |
| 81 | `enum ChainLink<'a> { Property, Call }` | 可选链一环，整链共用一个短路 landing pad |
| 86 | `enum LogicalKey { Named(u32), Computed(Register) }` | 逻辑赋值（`&&=`/`||=`/`??=`）的成员键形态 |
| 92 | `enum BindingSlot { Local{slot,mutable}, Upvalue{index}, SelfValue, Global }` | 名字解析结果 |
| 108 | `enum UpdateStore { SelfValue, Local, Upvalue, Global, Member }` | `++/--` 的回写目的地 |
| 117 | `enum UpdateKey { Named(u32), Computed(Register) }` | `UpdateStore::Member` 的键形态 |
| 127 | `struct TryContext` | 一个 `try` 区的编译期状态（handler 索引 / `has_finally` / `handler_live` / state·retval 寄存器 / `pending_jumps`） |
| 143 | `struct HandlerBuilder` | handler 表条目（catch/finally 目标待 patch，`finish_state` 转 wire `Handler`） |
| 159 | `struct BreakScope` | 循环/switch 的 break·continue 跳转表 + `finally_depth`/`try_depth`/`labels` |
| 170 | `struct WellKnown` | 每 chunk 预置的 undefined/null/true/false 常量索引 |
| 177 | `struct FnState` | **单函数编译状态（33 字段，见 §3 矩阵）** |
| 294 | `struct Compiler { states, functions, template_sites }` | 编译驱动：函数状态栈 + chunk 槽位 + 模板 site id 计数器 |

### 1.3 `impl FnState`（L230–292）

| 行 | 符号 | 职责 |
|---|---|---|
| 231 | `FnState::new(strict)` | 建状态并预置 4 个 well-known 常量 |
| 278 | `push_constant` | 追加常量，返回索引 |
| 284 | `string_constant` | UTF-16 字符串常量去重入池 |

### 1.4 `impl Compiler` 块 A（L304–2043）：核心设施 / 作用域 / 声明收集 / 函数入口

| 行 | 符号 | 职责 |
|---|---|---|
| 305 | `new` | 空编译器 |
| 313 | `into_functions` | `Vec<Option<Chunk>>` → `Vec<Chunk>`，未完成函数报 internal |
| 321 / 327 | `state` / `state_ref` | 取栈顶 `FnState`（可变 / 只读） |
| 333 / 341 | `emit` / `emit_expr` | 追加指令 + 行号；`emit_expr` 取 `expression.span.start.line` |
| 349 | `here` | 当前指令索引 |
| 353 | `patch` | 回填 5 种跳转指令的 target |
| 370 / 380 | `alloc_reg` / `alloc_regs` | 寄存器分配（溢出 fail-closed） |
| 392 | `alloc_local` | 分配寄存器并登记 `Local{cell:false}` |
| 405 / 410 | `push_block` / `pop_block` | 词法块栈进出 |
| 419 | `declare_local(block_index, name, mutable, initialized)` | 块内声明；重名非 Local 报 unsupported；按 `captured_names` 决定 `cell` |
| 469 / 480 | `declare_lexical` / `declare_in_top` | 当前块 / 顶层块声明 |
| 489 / 497 | `declare_param` / `declare_parameter(name, initialized)` | 形参声明（mapped/captured → cell；非简单形参 `initialized=false`） |
| 532 | `lookup(name)` | 跨函数词法解析：自身块 → self_name → global → 向外逐层捕获为 upvalue |
| 587 | `mark_local_cell(state_index, slot)` | 外层槽位被捕获后改标 cell |
| 605 | `ensure_upvalue(state_index, name)` | 建立/复用 upvalue 链（Local / SelfValue / Upvalue 三源） |
| 667 | `declare_implicit_arguments` | 声明隐式 `arguments` 绑定并记 `arguments_slot` |
| 680 | `identifier_name` | 取标识符名（clone） |
| 684 / 688 / 692 / 702 | `name_constant` / `string_constant` / `number_constant` / `bigint_constant` | 常量池四入口（BigInt 解析 radix 前缀、去分隔符、按十进制文本去重） |
| 743 | `compile_script` | 脚本入口：收集名字 → 建 `FnState` → 预声明 → 顶层前导 → 逐项 → `ReturnUndefined` → `finish_state(0)` |
| 775 | `compile_function(params, body, self_name, is_generator)` | 函数体编译：捕获分析 → 形参/arguments/generator 槽分配序 → 前导 → body → dispatch → `finish_state` |
| 916 | `emit_generator_dispatch` | 在 body 之后追加状态分发链并回填入口 `Jump` |
| 979 | `parameter_binding_names` | 形参列表全部绑定名（含模式/rest） |
| 990 | `emit_parameter_prologue` | 非简单形参前导：`RestArgs`/`LoadArg` + 默认值短路 + NamedEvaluation |
| 1051 | `bind_binding(binding, value, mode)` | 绑定写入口（Identifier / Pattern / Member） |
| 1074 | `bind_identifier` | 按 `BindingSlot` 四态发 `InitReg`/`StoreReg`/`SetUpvalue`/`InitGlobal`/`SetGlobal`/`SetSelf` |
| 1134 | `bind_pattern` | 数组/对象解构（`DestructureElem`/`ArrayRest`/`GetElem`/`ObjectRest`） |
| 1256 | `compile_pattern_key` | 模式键（字面量 / 计算键） |
| 1274 | `emit_pattern_default` | 解构默认值（`JumpIfUndefined` + NamedEvaluation） |
| 1314 | `is_anonymous_function_definition` | `IsAnonymousFunctionDefinition` 判定 |
| 1325 | `emit_function_name_inference` | SetFunctionName（写 `name` 属性） |
| 1358 | `emit_function_length` | `Function.length` = ExpectedArgumentCount |
| 1389 | `emit_member_store` | 成员写（optional/private 目标 fail-closed） |
| 1431 | `finish_state(index)` | 弹栈 → 校验 try 栈空 / handler 已 patch → 组 `Chunk` 落槽 |
| 1498 | `emit_top_prologue(items, script)` | 顶层前导：脚本=全局 var + 函数 `DefineGlobal`；函数=var 声明 + 互见函数声明 |
| 1619 | `compile_function_declaration` | async 函数 fail-closed；否则转 `compile_function` |
| 1636 | `direct_function_names` | 直接函数声明名 |
| 1648 | `predeclare_lexicals` | 预声明词法声明 |
| 1663 | `reset_current_lexicals` | 发 `ResetLexical{slots}`（排序保确定性） |
| 1689 | `emit_fresh_header_cells` | `for (let …)` 每轮环境：发 `FreshCell` |
| 1716 | `predeclare_lexical_declaration` | let/const 预声明；`using`/`await using` unsupported |
| 1738 / 1746 / 1762 / 1779 | `collect_var_names` / `walk_var_names` / `walk_lexical_names` / `walk_var_statement` | `var` 提升名遍历（含 for/for-in/of/switch/try/label 深入） |
| 1881 / 1905 / 1930 | `collect_lexical_names` / `walk_lexical_all` / `walk_lexical_statement` | 词法名遍历（含函数声明名） |
| 1890 | `collect_function_local_names` | 汇总 lexical+var+function 名写入 `all_names` |
| 1994 | `compile_item` | 语句/声明分派；块级函数声明需已在 `hoisted_functions` |
| 2015 | `compile_lexical` | let/const 初值 + `bind_binding(Initialize)` |

### 1.5 `impl Compiler` 块 B（L2045–5669）：语句 / 异常 / 表达式 / generator

| 行 | 符号 | 职责 |
|---|---|---|
| 2046 | `compile_statement` | 语句总分派（含 `with`/`Unsupported` fail-closed） |
| 2102 | `compile_block` | 块：块级函数提升 + 预声明 + `ResetLexical` + 逐项 |
| 2161 | `compile_var` | `var` 初始化 + `bind_binding(Store)` |
| 2175 | `compile_if` | 条件跳转 lowering |
| 2204 / 2244 | `compile_while` / `compile_do_while` | 循环 + break/continue 回填 |
| 2278 | `compile_for` | 三段 for（含 lexical header 块、`FreshCell`、continue 目标） |
| 2369 | `compile_for_in_of` | `OwnKeys`/`IterValues` 快照 + 游标循环（`for-await-of` unsupported） |
| 2533 | `compile_labelled` | 标签聚合 + `pending_labels` 传递 |
| 2578 | `compile_assign_target_expr` | for-in/of 头部的表达式赋值目标 |
| 2615 | `compile_switch` | CaseBlock 环境（discriminant 在环境外求值）+ case 跳转表 |
| 2721 | `predeclare_lexicals_from_cases` | 各 case body 预声明 |
| 2733 / 2781 | `compile_break` / `compile_continue` | 目标 scope 定位 + finally 边界 fail-closed + `TryPop` + 记录跳转 |
| 2828 | `compile_return` | 求值后转 `emit_return_through_finally` |
| 2851 | `emit_return_through_finally` | 无 finally → `Return`；有 → `TryPop` + `state=2` + `retval` + 跳 finally pad |
| 2907 / 2913 / 2921 | `pop_live_handlers_up_to` / `_from` / `_from_range` | 按 `handler_live` 发 `TryPop` |
| 2944 | `finally_depth` | 当前活跃 finally 区数 |
| 2954 / 2975 | `push_loop_scopes` / `push_break_scope` | 压 break(+continue) scope |
| 3007 | `compile_try` | try/catch/finally 全 lowering（含 finally pad 三态完成分派） |
| 3249 / 3267 / 3280 | `push_handler_builder` / `set_handler_catch` / `set_handler_finally` | handler 表条目与 pad 目标（重复设 → internal） |
| 3293 / 3299 | `compile_expr` / `compile_expr_into` | 表达式入口（分配 dst / 写入指定 dst）；后者为 30+ 变体总分派 |
| 3474 | `compile_yield` | `yield`：非 generator fail-closed；记状态号 + 发 `Yield` + 记 resume arm |
| 3541 | `compile_yield_delegate` | `yield*`：快照迭代 + 逐元素 `Yield` + 回跳（完成值恒 `undefined`，已登记残留） |
| 3672 / 3683 | `next_generator_state` / `set_generator_arm` | 状态号递增 / resume arm 落位 |
| 3694 | `compile_literal` | 字面量 → 常量池（RegExp unsupported） |
| 3732 | `compile_template` | 模板串接（`BinaryOp::Add` 链，源序求值） |
| 3804 | `compile_tagged_template` | GetTemplateObject（site id + cooked/raw 块 + 内部 helper 调用） |
| 3962 | `chain_has_optional` | 可选链探测 |
| 3988 | `compile_optional_chain` | 整链单 landing pad lowering |
| 4170 | `compile_array` | 数组字面量（spread unsupported） |
| 4211 | `compile_object` | 对象字面量（`__proto__`/accessor/spread/cover 全部 fail-closed） |
| 4338 | `compile_property_get` | 成员读 |
| 4380 | `compile_call` | 方法调用绑 receiver（`CallMethod`）/ 普通 `Call` |
| 4461 | `compile_call_arguments` | 实参连续寄存器块（spread unsupported） |
| 4484 | `compile_assign` | 赋值（含 compound op 映射、四类 lhs） |
| 4684 | `compile_logical_assign` | `&&=`/`||=`/`??=` 短路写回（`#[allow(unreachable_code)]`） |
| 4945 | `compile_assign_access` | 成员赋值（含 compound 先读后写） |
| 5037 | `compile_unary` | 一元（`typeof` 未声明全局走 `TypeOfGlobal`；`delete` unsupported） |
| 5120 | `compile_update` | `++/--`（ToNumeric 保 BigInt 的取址） |
| 5240 | `emit_update_value` | BigInt/Number 双分支（单次 `Unary::Minus` 强制转换） |
| 5407 | `emit_store_update` | update 结果回写五态 |
| 5437 | `compile_binary` | 二元：逻辑短路 / `??` / 逗号 / 20 个算术比较 / `instanceof` / `in`（内部 helper） |
| 5627 | `compile_binary_operands` | 通用二元求值 |
| 5647 | `compile_conditional` | 三元 lowering |

### 1.6 自由函数（L5671–6948）：AST 纯遍历与文本工具（**零 `Compiler`/`FnState` 状态**）

| 行 | 符号 | 职责 |
|---|---|---|
| 5671 / 5675 / 5693 / 5836 / 5983 / 6022 | `contains_eval_or_arguments{,_item,_statement,_expr,_pattern,_binding}` | 探测 `eval`/`arguments` 引用（决定是否建 arguments 对象） |
| 6045 / 6067 / 6071 / 6163 / 6184 | `collect_nested_capture_names` / `walk_capture_items` / `walk_capture_statement` / `walk_capture_initializer` / `walk_capture_expr` | 捕获分析（保守过近似）：进入嵌套函数即全量记录标识符 |
| 6327 / 6352 / 6444 / 6465 | `collect_function_identifiers` / `collect_identifiers_statement` / `collect_identifiers_initializer` / `collect_identifiers_expr` | 嵌套函数子树内全部标识符引用收集 |
| 6622 / 6637 / 6682 | `collect_binding_identifiers` / `collect_pattern_identifiers` / `collect_parameter_identifiers` | 模式/形参中的**引用**（不含声明名） |
| 6694 | `direct_lexical_names` | 列表顶层直接词法声明名 |
| 6716 / 6771 | `cook_template_literal` / `cook_unicode_escape` | 模板 cooked 值（TV） |
| 6806 / 6816 | `push_codepoint_units` / `push_char_units` | 码点 → UTF-16（含代理对） |
| 6829 / 6886 | `cook_tagged_quasi` / `template_raw_value` | tagged chunk cooked（NotEscapeSequence → `None`）/ raw（TRV） |
| 6908 | `pattern_default_name` | SingleNameBinding 的匿名函数命名锚 |
| 6915 / 6923 | `binding_names` / `pattern_binding_names` | 绑定**声明名**收集（含嵌套解构） |
| 6950–7231 | `mod tests` | 18 个编译+执行用例（对象方法/模板/tagged/解构/`in`/数组洞/BigInt update/NamedEvaluation/length/legacy octal/self 绑定写） |

---

## 2. 调用图分簇

### 2.1 LSP 实证枢纽（`analyze(focus=profile)`，referenceCount 为真实引用数）

| 枢纽 | 行 | 引用数 | 引用点（实测行号） |
|---|---|---|---|
| `lookup` | 532 | **10** | 1080 `bind_identifier`、2139 `compile_block`、2586 `compile_assign_target_expr`、2655 `compile_switch`、3307 `compile_expr_into`、4516 `compile_assign`、4694 `compile_logical_assign`、5055 `compile_unary`、5147 `compile_update` |
| `push_loop_scopes` | 2954 | 5 | 2214 while、2246 do-while、2321 for、2434 for-in/of |
| `resume_generator`（vm.rs） | 679 | 5 | vm.rs:547 + builtins.rs:434/438/442（next/throw/return 三入口） |
| `compile_function` | 775 | 4 | 1628 `compile_function_declaration`、3357 函数表达式、4277 对象方法 |
| `finish_state` | 1431 | 3 | 768 `compile_script`、907 `compile_function` |
| `ensure_upvalue` | 605 | 3 | 575 `lookup`、645 自身递归 |
| `bind_pattern` | 1134 | 3 | 1062 `bind_binding`、4667 `compile_assign`(Pattern lhs) |
| `emit_return_through_finally` | 2851 | 3 | 2844 `compile_return`、3226 finally pad RETURN 分派 |
| `target_to_expression`（parser.rs） | 1281 | 3 | parser.rs:1170、1179（for-in/of 头部检查） |
| `compile_yield_delegate` | 3541 | 2 | 3493 `compile_yield` |
| `emit_generator_dispatch` | 916 | 2 | 905 `compile_function` |
| `compile_try` | 3007 | 2 | 2096 `compile_statement` |

### 2.2 簇划分（14 簇）

| 簇 | 范围（行） | 成员 | 对外耦合 |
|---|---|---|---|
| **C0 核心设施** | 49–741 + 1431–1496 | `CompileError`、`Compiler`/`FnState` 定义、`new/into_functions/state/state_ref/emit/emit_expr/here/patch/alloc_reg/alloc_regs/alloc_local`、`finish_state` | **所有簇的公共底座** |
| **C1 作用域与绑定解析** | 405–678 | `push_block/pop_block/declare_*/lookup/mark_local_cell/ensure_upvalue/declare_implicit_arguments` | 读 `blocks/global_names/self_name/captured_names/mapped_parameters`；被 C5/C6/C7/C9 调 |
| **C2 声明名收集** | 1636–1720、1738–1992 + 自由 fn 6694/6915/6923 | `direct_function_names/predeclare_lexical*/collect_*_names/walk_var_*/walk_lexical_*/collect_function_local_names` | 只写 `all_names`；调 `declare_*`（C1） |
| **C3 捕获分析（自由 fn）** | 6045–6690 | `collect_nested_capture_names` / `walk_capture_*` / `collect_*_identifiers` | **零 state**；产 `captured_names` 输入 |
| **C4 eval/arguments 探测（自由 fn）** | 5671–6030 | `contains_eval_or_arguments*` | **零 state** |
| **C5 函数/脚本入口与前导** | 743–1046、1314–1387、1498–1634 | `compile_script/compile_function/emit_generator_dispatch/parameter_binding_names/emit_parameter_prologue/is_anonymous_function_definition/emit_function_name_inference/emit_function_length/emit_top_prologue/compile_function_declaration` | 调 C1/C2/C3/C4 + C12（generator）+ C0 |
| **C6 语句降级** | 1994–2042、2046–2726 | `compile_item/compile_lexical/compile_statement/compile_block/compile_var/compile_if/while/do_while/for/for_in_of/labelled/switch/predeclare_lexicals_from_cases/compile_assign_target_expr` | 调 C1（block/declare/lookup）、C7（break/continue）、C8（try）、C9（expr） |
| **C7 循环/标签/跳转作用域** | 2733–2822、2944–2986 | `compile_break/compile_continue/finally_depth/push_loop_scopes/push_break_scope` + `BreakScope`/`pending_labels` | 与 **C8 强耦合**（`finally_depth`/`try_depth`/`TryPop`） |
| **C8 异常控制流** | 2828–3291 | `compile_return/emit_return_through_finally/pop_live_handlers_*/compile_try/push_handler_builder/set_handler_catch/set_handler_finally` + `TryContext`/`HandlerBuilder` | 写 `try_stack/handlers`；被 C7 与 C12（generator return 路由）依赖 |
| **C9 表达式降级** | 3293–3467、3694–5668 | `compile_expr(_into)/literal/template/tagged_template/optional_chain/array/object/property_get/call/call_arguments/assign/logical_assign/assign_access/unary/update/emit_update_value/emit_store_update/binary/binary_operands/conditional/emit_member_store/chain_has_optional` | 调 C1（lookup/bind）、C10（模式）、C12（yield）、C13（常量） |
| **C10 解构绑定** | 1051–1310 + 6908 | `bind_binding/bind_identifier/bind_pattern/compile_pattern_key/emit_pattern_default` + `pattern_default_name` | 调 C1、C9（默认值表达式）、C13 |
| **C11 常量池与模板文本** | 684–741、6716–6901 | `name_constant/string_constant/number_constant/bigint_constant` + `cook_*/template_raw_value/push_*_units` | 常量方法写 `FnState`；`cook_*` 等为**纯函数零 state** |
| **C12 generator 状态机** | 852–890、904–977、3474–3693 | `compile_function` 内 entry-jump/state-slot 分配、`emit_generator_dispatch`、`compile_yield(_delegate)`、`next_generator_state`、`set_generator_arm` | 独占 `generator/generator_state_slot/generator_state_next/generator_arms/generator_entry_jump`；与 **vm.rs:679 `resume_generator`** 组成跨文件协议 |
| **C13 发射收口** | （并入 C0）`finish_state` 1431–1496 | `FnState` → `Chunk` wire 转换 + handler 校验 | 邻接 `baojs_bytecode::{Chunk,Handler,Local,UpvalueSource}` |

> 任务书提到的「词法 / 语法降级」簇：**compiler.rs 内不存在**。词法与语法已在 `parser/` 独立成 5 文件（`ast.rs` 755 / `lexer.rs` 1550 / `parser.rs` 5632 / `span.rs` 32 / `mod.rs` 24），compiler.rs 只消费 `crate::parser::*` 的 owned AST（`compile` L32–47 调 `parser::parse_script`）。

### 2.3 跨文件协议（拆分时不可切断）

| 协议 | 编译侧 | 消费侧 |
|---|---|---|
| generator 状态机 | `emit_generator_dispatch`（916）+ `compile_yield(_delegate)`（3474/3541）发 `Yield{dst,value,next_state}` / `GeneratorCreate`，state 存 `generator_state_slot` | `vm.rs:679 resume_generator`（`pc=0` 重入 + `sync_generator_state_register` + `arm_generator_return`）、`GeneratorRecord`（vm.rs:145）、`Frame.generator_state`（vm.rs:122） |
| 异常 handler | `push_handler_builder/set_handler_*`（3249/3267/3280）+ `finish_state` 转 wire `Handler{catch,finally,state,payload,retval}` | `baojs_bytecode::Handler`（lib.rs:165）+ `vm.rs` `ActiveHandler`（69）+ `dispatch_exception`（2199） |
| 闭包捕获 | `lookup`/`ensure_upvalue`（532/605）+ `mark_local_cell`（587）产 `Chunk.upvalues` | `baojs_bytecode::UpvalueSource`（lib.rs:94）+ `Frame.upvalues/self_cell/cells`（vm.rs:102–107） |
| 内部 helper 名字 | `compile_tagged_template`（3804）用 `crate::builtins::TEMPLATE_OBJECT_INTERNAL`；`compile_binary` `in` 臂（5602）用 `IN_OPERATOR_INTERNAL` | `builtins.rs:55/56`（常量值 `"\u{0}baojs-in"` / `"\u{0}baojs-template"`）——**字面量协议，拆分不得改名** |
| 指令 wire tag | compiler 只构造 `Instruction`，不写 tag | `baojs_bytecode::{encode,decode}`（lib.rs:624/948，tag 0..=51 稳定） |

---

## 3. 簇间共享状态矩阵（`FnState` 33 字段 × 簇）

`R`=只读、`W`=写、`RW`=读写、`-`=不触碰。

| # | 字段（行） | C0 核心 | C1 作用域 | C2 名收集 | C5 函数入口 | C6 语句 | C7 跳转 | C8 异常 | C9 表达式 | C10 解构 | C11 常量 | C12 generator | C13 收口 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | `blocks` (178) | - | RW | R | RW | RW | R | RW | R | R | - | R | - |
| 2 | `all_names` (179) | - | W | W | W | - | - | - | - | - | - | - | - |
| 3 | `hoisted_functions` (180) | - | - | R | W | RW | - | - | - | - | - | - | - |
| 4 | `global_names` (181) | - | R | - | W | - | - | - | - | - | - | - | - |
| 5 | `uses_arguments` (182) | - | - | - | **W** | - | - | - | - | - | - | - | - |
| 6 | `strict` (183) | - | - | - | RW | - | - | - | - | - | - | - | R |
| 7 | `self_name` (184) | - | R | - | W | - | - | - | - | - | - | - | - |
| 8 | `instructions` (185) | RW | - | - | RW | RW | RW | RW | RW | RW | - | RW | R |
| 9 | `lines` (186) | RW | - | - | R | R | R | R | R | R | - | R | R |
| 10 | `constants` (187) | - | - | - | R | R | R | R | R | R | RW | R | R |
| 11 | `string_constants` (188) | - | - | - | - | - | - | - | - | - | RW | - | - |
| 12 | `bigint_constants` (192) | - | - | - | - | - | - | - | R | - | RW | - | - |
| 13 | `well_known` (193) | - | - | - | R | R | - | R | R | R | W | R | - |
| 14 | `registers` (194) | RW | RW | - | RW | RW | R | RW | RW | RW | - | RW | R |
| 15 | `locals` (195) | W | RW | - | R | R | - | - | - | - | - | - | R |
| 16 | `parameters` (196) | - | - | - | W | - | - | - | - | - | - | - | R |
| 17 | `break_stack` (197) | - | - | - | - | RW | RW | - | - | - | - | - | - |
| 18 | `continue_stack` (198) | - | - | - | - | RW | RW | - | - | - | - | - | - |
| 19 | `try_stack` (199) | - | - | - | - | R | R | RW | - | - | - | R | R |
| 20 | `handlers` (200) | - | - | - | - | - | - | RW | - | - | - | - | R |
| 21 | `captured_names` (203) | - | R | - | W | - | - | - | - | - | - | - | - |
| 22 | `upvalue_names` (205) | - | RW | - | - | - | - | - | - | - | - | - | - |
| 23 | `upvalue_sources` (207) | - | RW | - | - | - | - | - | - | - | - | - | R |
| 24 | `self_capture` (210) | - | RW | - | - | - | - | - | - | - | - | - | R |
| 25 | `arguments_slot` (212) | - | W | - | R | - | - | - | - | - | - | - | R |
| 26 | `parameter_map` (214) | - | - | - | W | - | - | - | - | - | - | - | R |
| 27 | `mapped_parameters` (217) | - | R | - | W | - | - | - | - | - | - | - | - |
| 28 | `generator` (222) | - | - | - | W | - | - | - | R | - | - | R | - |
| 29 | `generator_state_slot` (223) | - | - | - | W | - | - | - | - | - | - | RW | R |
| 30 | `generator_state_next` (224) | - | - | - | R | - | - | - | - | - | - | RW | - |
| 31 | `generator_arms` (225) | - | - | - | R | - | - | - | - | - | - | RW | - |
| 32 | `generator_entry_jump` (226) | - | - | - | W | - | - | - | - | - | - | RW | - |
| 33 | `pending_labels` (227) | - | - | - | - | RW | RW | - | - | - | - | - | - |

`Compiler` 层字段：`states`（C0/C1/C5/C13）、`functions`（C0/C5/C13）、`template_sites`（**仅** C9 `compile_tagged_template` 3804 + `new` 305）。

### 3.1 矩阵读出的硬约束

1. **`FnState` 是单一共享根**：33 字段中 12 个（`instructions/lines/constants/registers/well_known/blocks/try_stack/locals/strict/...`）被 ≥5 簇读写。**结论：不可按簇拆 `FnState` 结构体**；只能按簇拆 `impl Compiler` 方法（见 §4）。
2. **C7↔C8 不可分离**：`BreakScope{finally_depth, try_depth}`（159）、`push_loop_scopes`（2954）读 `try_stack`、`compile_break/continue` 调 `pop_live_handlers_from`、finally 边界 fail-closed 语义依赖 `finally_depth`。拆开必破「break 跨 finally 显式拒绝」语义。
3. **C12 generator 与 C5 入口不可分离**：`generator_entry_jump`/`generator_state_slot` 的**分配次序**（参数之后）由 `compile_function`（852–890）与 `emit_generator_dispatch`（916）共同维护，注释明写「state slot must be allocated AFTER the parameter list」。
4. **C3/C4/C11 的 `cook_*` 是零 state 纯函数**：可最先迁出，零风险。
5. **疑似只写字段（待 2.2 核实）**：`uses_arguments`（182）全文件仅 L836 写入，未见读取；`well_known` 字段由 `FnState::new` 写、`finish_state` 不消费。**本文不做删除建议**（超出 2.1 只读范围），仅登记为 2.2 审计项。
6. **`template_sites` 是唯一跨函数全局计数**：拆出 C9 时必须保持在 `Compiler` 上（不能下沉到 `FnState`），否则同程序多函数 site id 冲突。

---

## 4. 模块边界提案（供 2.2 单 owner 实施）

### 4.1 拆分手法（零语义漂移）

保持 `struct Compiler` / `struct FnState` / 全部类型定义在 `compiler/mod.rs`；把两个既有 `impl Compiler` 块（L304–2043、L2045–5669）按簇切到**子模块**，每个子模块写自己的 `impl Compiler { ... }`（Rust 允许多个固有 impl 块；子模块可访问祖先模块的私有字段，**无需把任何字段改成 `pub`**）。自由函数迁到对应子模块并以 `pub(super)` 暴露给兄弟簇。

### 4.2 建议文件域

| 新文件 | 承接簇 | 源行域（compiler.rs） | 预估行数 |
|---|---|---|---|
| `compiler/mod.rs` | C0 + C13 + 类型定义 + 入口 `parse`/`compile` + `mod tests` | 1–302、313–404、1431–1496、6950–7231 | ~900 |
| `compiler/scope.rs` | C1 | 405–678 | ~275 |
| `compiler/names.rs` | C2（含自由 fn `direct_lexical_names`/`binding_names`/`pattern_binding_names`） | 1636–1720、1738–1992、6694、6915–6948 | ~400 |
| `compiler/capture.rs` | C3 + C4（纯自由 fn） | 5671–6690 | ~1020 |
| `compiler/function.rs` | C5 | 743–1046、1314–1387、1498–1634 | ~560 |
| `compiler/stmt.rs` | C6 | 1994–2042、2046–2726 | ~730 |
| `compiler/control.rs` | C7 + C8（**不可再分**） | 2733–3291 | ~560 |
| `compiler/expr.rs` | C9 | 3293–3467、3694–5668 | ~1980 |
| `compiler/pattern.rs` | C10（含 `pattern_default_name`） | 1051–1310、6908 | ~260 |
| `compiler/constants.rs` | C11（含 `cook_*`/`push_*_units`/`template_raw_value`） | 684–741、6716–6901 | ~250 |
| `compiler/generator.rs` | C12（仅 `emit_generator_dispatch`/`compile_yield`/`compile_yield_delegate`/`next_generator_state`/`set_generator_arm`；**entry-jump 与 state-slot 分配留在 `function.rs`**） | 916–977、3474–3693 | ~290 |

`compiler.rs` 单文件在拆分完成后保留为 `compiler/mod.rs`（`lib.rs:5` 的 `mod compiler;` 无需改动）。

### 4.3 迁移顺序与风险

| 序 | 步骤 | 风险 | 理由 |
|---|---|---|---|
| 1 | 迁 C3+C4（`capture.rs`） | **极低** | 纯自由函数，零 `Compiler`/`FnState` 接触 |
| 2 | 迁 C11 的 `cook_*`/`push_*_units`/`template_raw_value` 到 `constants.rs` | **极低** | 纯文本函数；常量方法（684–741）随 `Compiler` impl 迁移需保持 `self.state()` 语义 |
| 3 | 迁 C12（`generator.rs`） | **中** | 与 `compile_function` 的**分配次序不变量**（852–890）跨文件；必须在 `function.rs` 留注释锚 + 保持 `generator_entry_jump` 回填在 `emit_generator_dispatch` 内 |
| 4 | 迁 C10（`pattern.rs`） | 中 | 递归调 `bind_binding`→`bind_identifier`（C1）；`pattern_default_name` 是自由 fn |
| 5 | 迁 C1（`scope.rs`） | 中 | `lookup` 是 10 引用枢纽，签名 `&mut self` 不可改（`ensure_upvalue` 递归写多 state） |
| 6 | 迁 C7+C8（`control.rs`） | **高** | 与 `BreakScope`/`TryContext`/`HandlerBuilder` 类型 + `finish_state` 的 handler 校验闭环；`#[allow(unreachable_code)]` 等属性须随 fn 迁移 |
| 7 | 迁 C6（`stmt.rs`） | 中 | 调面最广（调 C1/C7/C8/C9/C5） |
| 8 | 迁 C9（`expr.rs`） | **高** | 最大块（~1980 行）；`compile_logical_assign` 带 `#[allow(unreachable_code)]`；函数内局部 `#[derive(Clone, Copy)] enum Key`（4962、5186）须随 fn；`template_sites` 依赖必须留在 `Compiler` |
| 9 | 迁 C2（`names.rs`） | 低 | 只写 `all_names`；与 C5 的初始化顺序（先收集后建 state）不可颠倒 |
| 10 | 迁 C5（`function.rs`） | **高** | 跨簇最多（调 C1/C2/C3/C4/C11/C12 + `finish_state`）；建议最后迁，作为 `mod.rs` 与各簇之间的编排层 |

### 4.4 禁止事项（2.2 验收判据）

1. 禁止把 `FnState` 任何字段改成 `pub`/加 getter（子模块已可访问祖先私有项，改可见性=扩大 API 面=非纯结构）。
2. 禁止改变 `FnState` 字段顺序/类型、`Instruction` 构造形态、常量池去重键、寄存器分配次序（任何一处变动即语义漂移，违反 AC2）。
3. 禁止改动 `baojs_bytecode` wire tag 与 `builtins::{IN_OPERATOR_INTERNAL, TEMPLATE_OBJECT_INTERNAL}` 字面量。
4. 禁止跨簇移动 `compile_function` 内的 generator entry-jump / state-slot 分配次序。
5. 禁止在拆分波内顺手处理 §3.1-5 的疑似只写字段（另立审计项）。
6. 每步迁移后由 V 侧做**行为等价验证**（现有 `compiler.rs` tests 18 例 + `lib.rs` suite + test262 语料），本文未执行任何编译/测试。

---

## 5. 邻接面（只读，供 2.2 判边界用）

| 面 | 事实 |
|---|---|
| `crates/bytecode/src/lib.rs`（1,483 行） | `Chunk`（51，17 字段）/ `Handler`（165）/ `Local`（35）/ `UpvalueSource`（94）/ `Constant`（14）/ `Instruction`（211，tag 0..=51）/ `encode`+`decode`（624/948）/ `encode_handlers`+`decode_handlers`（585/601）/ `encode_upvalues`+`decode_upvalues`（105/127）。compiler 只构造，**不写 wire** |
| `parser/mod.rs`（24 行） | re-export `ast::*` + `parse_script` + `ParseError` + `Position/Span`；compiler.rs L17–24 的 import 面即此 |
| `parser/parser.rs`（5,632 行） | `parse_script`（162）、`target_to_expression`（1281，3 引用：1170/1179）、`parse_yield_expression`（2809）、语句/表达式/类/模式全量 recursive-descent |
| `parser/lexer.rs`（1,550 行） | `Lexer<'a>`（233）、`LexError`（10）、`TokenKind`（含 `EscapedIdent`）、`scan_number`（613）/ `scan_radix_number`（758）/ `scan_unicode_escape`（944）/ `scan_template_unicode_escape`（529） |
| `vm.rs`（4,517 行） | `Frame`（94）、`ActiveHandler`（69）、`GeneratorResumeMode`（133）、`GeneratorRecord`（145）、`resume_generator`（679，5 引用）、`dispatch_exception`（2199）、`set_property_checked`（346）、`to_property_key`（1061） |
| `builtins.rs` | `IN_OPERATOR_INTERNAL`（55）、`TEMPLATE_OBJECT_INTERNAL`（56）；`resume_generator` 的 3 个调用点（434/438/442） |
| `lib.rs`（5 行模块声明） | `mod compiler;` + `pub use compiler::{compile, parse}` —— 拆分后**零改动** |
