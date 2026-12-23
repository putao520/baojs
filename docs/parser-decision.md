# baojs P1 parser decision
@trace REQ-PURE-013

> **⚠️ SUPERSEDED（2026-12-09 用户裁决，verbatim：「我不是早就决策自己开发MOZJS吗，禁止使用BOA系列库，你哪来的这个东西」）**
> 本文件「复用 `boa_parser` 0.22.0」的结论**已作废**：baojs 禁依赖任何 BOA 系列库
> （boa_ast/boa_interner/boa_parser/boa_macros）。P1 parser 改为**自研**
> （手写 lexer + 递归下降 parser，自有轻量 AST），REQ-PURE-013 AC1 已按裁决修订
> （含「CI 以 cargo tree 断言零 BOA 依赖」验收）。本文件保留作为决策记录与证据链，
> 不再是现行结论；对「比对表」中 Self-written parser 行的观点反转——用户裁决优先。

## Conclusion
a compile-time component, so it does not sit on the steady-state execution hot path
that the JIT-first design targets. Reusing a mature ECMAScript parser avoids
duplicating the lexical grammar, cover grammar, automatic semicolon insertion,
early errors and scope analysis, and keeps P1 aimed at bytecode, the register VM
and the test262/bench carriers. A self-written parser remains replaceable later
without changing the bytecode or the VM because only `baojs-interpreter::compiler`
depends on the parser AST.

## Compared options

| Dimension | Reuse `boa_parser` 0.22.0 | Self-written parser |
|---|---|---|
| License | `Unlicense OR MIT` (crates.io metadata) | project-owned |
| Rust baseline | Edition 2024, `rust-version = 1.91.0` | project choice |
| Grammar coverage | full current ECMAScript script/module grammar plus early errors and scope analysis | must reimplement progressively; syntax gaps become smoke-test failures |
| Dependency surface | `boa_ast`, `boa_interner`, `boa_macros`, `bitflags`, `fast-float2`, `icu_properties ~2.3`, `num-bigint`, `num-traits`, `regress`, `rustc-hash` | no parser dependency, but AST ownership cost moves in-tree |
| AST to bytecode cost | must consume `boa_ast`; P1 visitors are the main new code, and unsupported nodes are explicit `Unsupported` errors | smaller, purpose-built AST; visitor code is simpler |
| Performance ceiling | parser cost is compile-time and caches are possible; no effect on tier-0/tier-1 steady state | no inherent runtime advantage; a fast parser still does not improve loop throughput |
| Time and risk | days of integration; risk concentrated in AST API coupling, verified against the pinned 0.22.0 sources | months of grammar work; syntax/ASI/early-error bugs are the dominant risk |
| Long-term path | can be swapped behind the facade if profiling ever shows parsing as a bottleneck | must be maintained forever, including new ECMAScript syntax |

## Evidence used

- `boa_parser` / `boa_ast` / `boa_interner` 0.22.0 crate archives were downloaded
  from crates.io and read directly (`Cargo.toml`, `lib.rs`, AST node modules,
  parser entry points). No API was inferred from memory.
- `Parser::parse_script(&Scope::new_global(), &mut Interner)` returns
  `boa_ast::Script`; it also runs scope analysis.
- The `boa_ast` node surface is large (`Expression`, `Statement`, `Declaration`,
  function/class/generator/async variants). The P1 compiler pattern-matches the
  accepted subset and returns `Unsupported` for every P2 node.
- `boa_parser` 0.22.0 pulls `icu_properties ~2.3`, which aligns with the ICU4X
  2.3 line already used by the Bao tree; no version conflict is introduced by
  reuse.

## Coupling boundary

- `crates/bytecode` has no parser dependency. It defines the instruction set,
  constants, chunks and LEB128 encode/decode only.
- `crates/interpreter` owns `compiler` and `vm`. The compiler is the only place
  that names `boa_ast`; the VM consumes `baojs-bytecode`.
- Replacing the parser later means rewriting `compiler.rs` plus its AST adapter,
  not the VM or the JIT-facing IR.

## Known limitations recorded by the decision

- The compiler deliberately does not implement closures over outer locals,
  exceptions, prototypes, `new`, `this`, `arguments`, generators, async, classes,
  destructuring, template literals, spread, or regular expressions. These are P2
  or P4 surfaces and fail closed as `Unsupported`.
- `boa_ast` version changes may require compiler adjustments. The pinned 0.22.0
  sources are the reference; the facade keeps that churn local.
- The official test262 `assert.js`/`sta.js` harness depends on P2 exceptions and
  prototypes. The P1 carrier evaluates the official harness files in a shared
  realm exactly in the official order and reports `unsupported` when they cannot
  load; it does not substitute a native assertion bridge or manufacture passes.
  Parse-phase negative cases are parser-only evidence, counted separately.

## 实施注记（自研落地，2026-12-10）

- **落地形态**：`crates/interpreter/src/parser/`（`span.rs` / `lexer.rs` / `ast.rs` /
  `parser.rs` / `mod.rs`）。手写 lexer + 递归下降 parser，产出自有轻量 AST；
  `compiler.rs` 已改为消费自有 AST，字节码产出语义保持不变（编译器逻辑逐函数
  对齐原实现，仅替换 AST 类型与字段访问）。
- **依赖清零**：`crates/interpreter/Cargo.toml` 仅保留 `baojs-bytecode` path 依赖，
  移除 `boa_ast` / `boa_interner` / `boa_parser`；`cargo tree -p baojs-interpreter`
  不再出现任何 `boa_*` 结点（验证归 farm V 波）。
- **文法覆盖面** = 原 `compiler.rs` 消费的全部 `boa_ast` 面：表达式（标识符/字面量/
  数组（含 elision）/对象（属性/计算键/简写/方法/展开/cover-init）/函数表达式/
  属性访问（`.`/`[]`/optional 链）/调用/赋值（全部复合与逻辑赋值）/一元（含
  typeof/void/delete）/更新（前后缀）/二元（逻辑、位、关系、逗号）/条件/括号/
  this/new/正则/模板/展开/箭头/类/optional/new.target/import()/import.meta/
  super/#x in y/await/yield），语句（块/var/let/const/using/function 声明/
  empty/debugger/表达式/if/while/do-while/for/for-in/for-of/switch/break/
  continue/return/throw/try/with/class/import/export/labelled），声明（函数声明/
  词法声明/类声明），参数列表（rest/default/pattern），绑定与解构模式。
- **显式 Unsupported 保持**：P2+ 构造仍由 compiler 以 `Unsupported` 拒绝（消息
  与原实现对齐）；parser 侧不静默降级。`for-in/of`、`labelled`、`throw`、`try`、
  `with`、class、模板、正则、`new`、`this`、spread、箭头、async/generator 函数
  均产出可拒绝 AST 形状。
- **词法覆盖**：数字（十进制/十六进制/八进制/二进制/legacy octal/非八进制十进制/
  BigInt 后缀/数字分隔符/指数）、字符串（全部转义含 `\u{...}` 与 legacy octal
  escape，严格模式 early error）、模板字面量（含 `${}` 与嵌套模板扫描）、正则
  （parser 按上下文重扫 `/.../flags`）、Unicode 标识符与 `\u` 转义、注释与
  hashbang、ASI 三规则与受限产生式（return/throw/break/continue/postfix）。
- **early error**：严格模式指令序（script/函数体）、strict 保留字与
  eval/arguments 绑定/赋值限制、legacy octal 字面量与 escape、`with`、delete
  identifier、重复参数（strict 或非简单参数列表）、参数与函数体顶层词法名冲突、
  同列表词法重复与 let/var 冲突、`let` 词法绑定名限制、`using`/`await using`
  位置限制（script 顶层/case 子句禁止）、对象/数组模式 rest 必须末位且无尾逗号、
  for-in/of 左侧 target 与声明初始化限制、const 缺初始化、label 重复/continue
  指向非循环 label、break/continue/return 上下文、`??` 与 `&&`/`||` 混用、
  `**` 左侧一元表达式限制。
- **诚实边界**：Unicode ID_Start/ID_Continue 采用 `char::is_alphabetic` +
  字母数字近似（非完整 Unicode 属性表，零新增依赖前提下未引入 UCD 表）；正则
  字面量按 parser 上下文扫描，lexer 不单独维护全语法正则；模块语法仅识别并拒绝；
  class 体以平衡花括号跳过（class 在 P1 为 Unsupported，不做成员级语法分析）。
