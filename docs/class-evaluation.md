# Class / extends / super 评估 (REQ-BAOJS-005, REQ-PURE-015)

> 只读调研报告，唯一写产物。证据链：源码行号（`baojs/crates/...`）+ ECMA-262 2020 原文节选（`/tmp/ecma262-es2020-spec/sections/...`）。未运行 cargo。  
> 规范原文依据：本机提供的是 ECMA-262 **11th Edition (ES2020)** 单文件（`ecma262-2020.html`）。该版本的 Class Definitions 是 **§14.6**（14.6.1–14.6.16），Method Definitions 是 §14.3，super 关键字是 §12.3.7；Task Header 引用的 `§14.5 Class Definitions / §14.5.1 ClassTail / … / §14.5.7 StaticBlock / §14.6.1 SuperProperty / §14.6.2 SuperCall` 编号与本机 ES2020 文本不对应（ES2020 中 §14.5 是 Async Generator Function Definitions，super 是 §12.3.7）。本报告以**本机 ES2020 实际编号**建立对照，并同时给出 Task 所要求的分节主题。另外经核实，ES2020 文本中 **ClassStaticBlock / FieldDefinition / PrivateFieldAdd / PrivateIdentifier / PrivateName / BrandCheck / [[Fields]] / InitializeInstanceElements / DefineField / static block** 全部零命中 —— 即 class 字段、私有名、静态块、品牌检查均不在 ES2020 范围内（它们是 ES2022 增补）；本机规范原文无 ES2022 副本，相关条目按 stop 规则标「未核实（无本地 ES2022 原文）」。

---

## 1. 现有 class 相关面清单

### 1.1 AST / Parser

| 文件:行 | 符号 | 说明 |
|---|---|---|
| `crates/interpreter/src/parser/ast.rs:26` | `Decl::Class(Identifier)` | 类声明 AST 只保留名字，heritage/elements 在 parse 时丢弃（parser.rs:536） |
| `crates/interpreter/src/parser/ast.rs:297` | `ExprKind::Class(ClassExpression)` | 类表达式保留完整形状 |
| `crates/interpreter/src/parser/ast.rs:301` | `ExprKind::SuperCall(Vec<Expr>)` | `super(...)` |
| `crates/interpreter/src/parser/ast.rs:299` | `ExprKind::NewTarget` | `new.target` |
| `crates/interpreter/src/parser/ast.rs:308` | `ExprKind::BinaryInPrivate(String, Box<Expr>)` | `#x in obj` |
| `crates/interpreter/src/parser/ast.rs:386-390` | `PropertyAccessField::Private / OptionalPrivate` | `this.#x` |
| `crates/interpreter/src/parser/ast.rs:548-553` | `ClassExpression { name, heritage, elements, span }` | — |
| `crates/interpreter/src/parser/ast.rs:560-564` | `ClassElement { Method, Field, StaticBlock }` | Field/StaticBlock 为 ES2022 形态 |
| `crates/interpreter/src/parser/ast.rs:567-576` | `ClassMethod { name, kind, is_static, params, body, is_async, is_generator, span }` | 无 `[[HomeObject]]` 字段 |
| `crates/interpreter/src/parser/ast.rs:579-583` | `ClassMethodKind { Method, Getter, Setter }` | — |
| `crates/interpreter/src/parser/ast.rs:586-591` | `ClassField { name, is_static, init, span }` | — |
| `crates/interpreter/src/parser/ast.rs:594-598` | `ClassElementName { Literal, Computed, Private }` | — |
| `crates/interpreter/src/parser/parser.rs:1940-2000` | `parse_class(is_declaration)` | 强制 strict；heritage → `Option<Box<Expr>>`；保持 `in_derived_ctor = has_heritage` |
| `crates/interpreter/src/parser/parser.rs:2002-2049` | `parse_class_body(has_heritage)` | private env 作用域；constructor 计数；early errors |
| `crates/interpreter/src/parser/parser.rs:2086-2155` | `validate_class_body` | 重复 constructor、重复私有名（getter/setter 对除外） |
| `crates/interpreter/src/parser/parser.rs:2161-2344` | `parse_class_element` | constructor/accessor/async/generator/field/static block |
| `crates/interpreter/src/parser/parser.rs:2359-2389` | `parse_class_field_initializer` | `arguments`/`await`/`yield`/`super()` 非法 |
| `crates/interpreter/src/parser/parser.rs:2393-2435` | `parse_class_static_block` | `arguments`/`await`/`yield`/`return`/`super()`/break/continue 非法 |
| `crates/interpreter/src/parser/parser.rs:2440-2459` | `parse_class_element_name` | private name 记录到 PrivateEnv |
| `crates/interpreter/src/parser/parser.rs:3969-3982` | `parse_class_expression` | 保留完整 ClassExpression 形状 |
| `crates/interpreter/src/parser/parser.rs:535-541` | statement-list `class` arm | 仅保留 `Decl::Class(name)` |
| `crates/interpreter/src/parser/parser.rs:3643-3694` | `Keyword::Super` parse arm | `super()` 仅 derived ctor；`super.x`/`super[x]` 只在 `super_property_allowed` |
| `crates/interpreter/src/parser/parser.rs:3381-3455` | `parse_new_expression` | `new.target` at 3392-3395 |
| `crates/interpreter/src/parser/parser.rs:3460-3475` | `new_target_allowed` | function_depth>0 且非 field/static-block 顶层 |
| `crates/interpreter/src/parser/parser.rs:1704-1746` | `with_function_context` | 重置 in_derived_ctor=false；super_property_allowed=is_method |
| `crates/interpreter/src/parser/parser.rs:1486-1492` | `check_arguments_reference` | field/static block 禁 `arguments` |
| `crates/interpreter/src/parser/parser.rs:56-80` | `PrivateEnv` / `DeclaredPrivateName` / `PrivateNameKind` | AllPrivateNamesValid 检查 |
| `crates/interpreter/src/parser/parser.rs:5265, 5270, 5275, 5325, 5330, 5360, 5473` | class parser tests | duplicate constructor / base super() / field constructor / super call / super property / private name |

### 1.2 Compiler (全拒绝)

| 文件:行 | 命中 | 行为 |
|---|---|---|
| `crates/interpreter/src/compiler/stmt.rs:19` | `Decl::Class(_) => Err(CompileError::unsupported("class declaration"))` | 类声明编译期拒绝 |
| `crates/interpreter/src/compiler/expr.rs:199-201` | `ExprKind::Arrow(_) \| ExprKind::Class(_) => Err(unsupported("ES2015+ function/class form"))` | 类表达式拒绝 |
| `crates/interpreter/src/compiler/expr.rs:206-210` | `ExprKind::SuperCall(_) \| ImportCall \| BinaryInPrivate => Err(unsupported("super/import/private name"))` | `super(...)` 拒绝 |
| `crates/interpreter/src/compiler/expr.rs:203-205` | `ExprKind::NewTarget \| ImportMeta => Err(unsupported("optional chaining/import meta"))` | `new.target` 拒绝 |
| `crates/interpreter/src/compiler/expr.rs:37-42` | `PropertyAccessField::Private/OptionalPrivate => unsupported` | `this.#x` 拒绝 |
| `crates/interpreter/src/compiler/expr.rs:865-869` | `PropertyDefinition::Getter/Setter => unsupported("object accessor ...")` | object getter/setter 也拒绝（class accessor 的前置依赖） |

### 1.3 Bytecode / VM / Object / Function

| 文件:行 | 符号 | 说明 |
|---|---|---|
| `crates/bytecode/src/lib.rs:359-364` | `Instruction::CallMethod` | method call，receiver 绑定 |
| `crates/bytecode/src/lib.rs:368-372` | `Instruction::Construct` | `dst, callee, args`，无 newTarget |
| `crates/bytecode/src/lib.rs:375-379` | `Instruction::InstanceOf` | 原型链 identity |
| `crates/bytecode/src/lib.rs:381-383` | `Instruction::LoadThis` | 当前帧 this |
| `crates/bytecode/src/lib.rs:272-275` | `Instruction::MakeFunction` | 每个函数都新建 `prototype` 对象 |
| `crates/bytecode/src/lib.rs:51-96` | `Chunk` 字段 | 无 `[[HomeObject]]`/`[[ConstructorKind]]`/`newTarget` |
| `crates/interpreter/src/vm.rs:94-127` | `Frame { this_value, constructing, ... }` | 无 newTarget 字段 |
| `crates/interpreter/src/vm.rs:116` | `constructing: Option<ObjectRef>` | `new` 实例，return 时回填 |
| `crates/interpreter/src/vm.rs:2894-2967` | `construct()` | callee.prototype → instance；generator 拒绝；无 derived/base 区分 |
| `crates/interpreter/src/vm.rs:2969-3005` | `instance_of()` | `ctor.prototype` identity |
| `crates/interpreter/src/vm.rs:2724-2753` | `return_from_frame` | constructing 完成路径 |
| `crates/interpreter/src/vm.rs:2760-2801` | `push_user_frame` | this 正规化（sloppy→global） |
| `crates/interpreter/src/vm.rs:2308-2466` | `make_frame` | frame 入口 |
| `crates/interpreter/src/vm.rs:1707-1714` | `LoadThis` arm | 读 frame.this_value |
| `crates/interpreter/src/vm.rs:1778-1823` | `MakeFunction` arm | 新建 prototype + constructor 链 |
| `crates/interpreter/src/vm.rs:2091-2122` | `GeneratorCreate` arm | generator 对象 |
| `crates/interpreter/src/vm.rs:2804-2888` | `call_function()` | 用户/原生分派 |
| `crates/interpreter/src/object.rs:399-423` | `JsObject { prototype, extensible, collection, kind, realm_global, properties, attributes }` | 无 `[[HomeObject]]`/`[[Fields]]` |
| `crates/interpreter/src/value.rs:52-59` | `FunctionKind { User { program, index, upvalues }, Native }` | 无 ConstructorKind |
| `crates/interpreter/src/value.rs:61-68` | `JsFunction { name, kind, properties, proto }` | 无 `[[IsClassConstructor]]`/`[[HomeObject]]`/`[[ConstructorKind]]` |
| `crates/interpreter/src/value.rs:342-475` | `get_property` + `lookup_chain` | 原型链 walk，深度上限 100 |
| `crates/interpreter/src/value.rs:570-579` | `prototype_of()` | object/function 原型 |
| `crates/interpreter/src/gc.rs:366-434` | `GcTrace for JsObject` | trace prototype + properties + collection |
| `crates/interpreter/src/gc.rs:436-450` | `GcTrace for JsFunction` | trace proto + properties + upvalues |
| `crates/interpreter/src/builtins.rs:994-1016` | `object_is_frozen / object_is_sealed` | extensible-based 完整性 |
| `crates/interpreter/src/builtins.rs:3951-3979` | `reflect_construct` | 接受 newTarget |
| `crates/interpreter/src/builtins.rs:3989-4029` | `construct_value` | 使用 newTarget.prototype；无 derived this TDZ |
| `crates/interpreter/src/builtins.rs:4348, 4400-4426, 4449-4505` | `reflect_is_extensible / reflect_prevent_extensions / reflect_set_prototype_of` | extensible 面 |

---

## 2. ECMA-262 逐项对照表

| # | 规范章节（ES2020 实际编号） | 规范要求（原文要点） | baojs 落地结构 | 依赖关系 | 现状 |
|---|---|---|---|---|---|
| 1 | §14.6 Class Definitions（14.6.1 Early Errors） | `class` 声明/表达式；严格模式；单 constructor；super() 仅 derived constructor；static prototype 禁止 | parser.rs:1940 parse_class / 2002 parse_class_body / 2086 validate_class_body；ast.rs:26/297 | parser 全部实现，compiler 拒绝 | **语法层已有，执行层未实现** |
| 2 | §14.6.1 Early Errors: ClassHeritage | 无 heritage → protoParent=%Object.prototype%；有 heritage 且 superclass null → protoParent=null；superclass 非 constructor → TypeError；superclass.prototype 类型校验 | parser 只存 heritage 为 Expr；未编译 | parser 已 parse，compiler 拒绝 | 未实现 |
| 3 | §14.6.3 ConstructorMethod | 提取 constructor 元素 | parser.rs:2013/2093/2100 | — | 解析层已有 |
| 4 | §14.6.9 IsStatic / §14.6.10 NonConstructorMethodDefinitions | 静态/实例方法分离 | parser.rs:2161 parse_class_element | — | 解析层已有 |
| 5 | §14.6.11 PrototypePropertyNameList | 原型属性名列表 | parser.rs:2015 proto_names | — | 解析层已有 |
| 6 | §14.6.13 ClassDefinitionEvaluation | NewDeclarativeEnvironment(classScope)；CreateImmutableBinding；superclass 评估；proto=OrdinaryObjectCreate(protoParent)；空 constructor 自动补 `constructor(...){super(...args)}` 或 `constructor(){}`；DefineMethod(proto/constructorParent)；MakeConstructor(F,false,proto)；derived→ConstructorKind=derived；MakeClassConstructor(F)；SetFunctionName；CreateMethodProperty(proto,"constructor",F)；遍历 NonConstructorMethodDefinitions 调用 PropertyDefinitionEvaluation | 全部无对应 lowering：无 classScope env、无 DefineMethod opcode、无 MakeClassConstructor、无 ConstructorKind | 依赖 env model / MakeMethod / MakeConstructor / IsClassConstructor | 未实现（编译器拒绝） |
| 7 | §14.6.14 BindingClassDeclarationEvaluation | className binding 初始化 | parser.rs:536 仅保留 name；compiler 拒绝 | — | 未实现 |
| 8 | §14.6.15 NamedEvaluation | 匿名 class 表达式 named evaluation | parser.rs:3969 parse_class_expression | — | 解析层已有，执行未实现 |
| 9 | §14.6.16 Evaluation | ClassDeclaration 评估 | Decl::Class → compiler 拒绝 | — | 未实现 |
| 10 | §14.3 Method Definitions / §14.3.7 DefineMethod | OrdinaryFunctionCreate(proto, params, body, non-lexical-this, scope)；MakeMethod(F, object)；SetFunctionName；[[HomeObject]]=object | baojs 无 MakeMethod/HomeObject；MethodDefinition 编译器拒绝 class 与 object getter/setter | 依赖 HomeObject / MakeMethod | 未实现 |
| 11 | §14.3.8 PropertyDefinitionEvaluation | getter/setter → [[Get]]/[[Set]] 描述符 | object accessor 在 compiler/expr.rs:865-869 也拒绝；对象模型只有数据属性（object.rs:399-423） | 依赖 accessor 属性模型（tasks.md 7.2 已登记） | 未实现 |
| 12 | §14.3.4 HasDirectSuper | FormalParameters/FunctionBody Contains SuperCall | parser.rs:3643-3694 super() 门控 in_derived_ctor | — | 解析层已有 |
| 13 | §14.3.6 SpecialMethod | Method/accessor/generator/async 标记 | parser.rs:2277-2295 | — | 解析层已有 |
| 14 | §14.4 GeneratorMethod / §14.7 AsyncMethod / §14.5 AsyncGeneratorMethod | generator/async method lowering | parser flags is_generator/is_async；compiler 拒绝 class；generator 已有 GeneratorCreate opcode | 依赖 class lowering | 未实现 |
| 15 | §14.5.7 StaticBlock（ES2022，本地 ES2020 无此章节） | static block 语法与求值 | parser.rs:2393-2435 parse_class_static_block；ast.rs:563 StaticBlock | 本地规范未覆盖 | 解析层已有，执行未实现 |
| 16 | §14.6.1 Early Errors: static prototype ban | static method/field 名为 prototype 是 SyntaxError | parser.rs:2298-2302 / 2327-2328 | — | 解析层已有 |
| 17 | §12.3.7 The super Keyword (12.3.7.1 Evaluation) | SuperProperty: env.GetThisBinding() → MakeSuperPropertyReference；SuperCall: newTarget=GetNewTarget；func=GetSuperConstructor；Construct(func,args,newTarget)；thisER.BindThisValue(result) | parser.rs:3643-3694 produces SuperCall/PropertyAccess over Unsupported("super base")；compiler rejects both | 依赖 env model/HomeObject/newTarget | 未实现 |
| 18 | §12.3.7.2 GetSuperConstructor | activeFunction.[[GetPrototypeOf]]() | 无 [[GetPrototypeOf]]/function proto linkage at VM; JsFunction.proto exists (value.rs:67) 但 VM 未用作 GetPrototypeOf for super | — | 未实现 |
| 19 | §12.3.7.3 MakeSuperPropertyReference | base=env.GetSuperBase()；RequireObjectCoercible；Super Reference | 无 env/GetSuperBase/HomeObject | — | 未实现 |
| 20 | §8.1.1.3 Function Environment Records | [[ThisValue]]/[[ThisBindingStatus]] (lexical/initialized/uninitialized)/[[FunctionObject]]/[[HomeObject]]/[[NewTarget]]；BindThisValue throws if already initialized；GetThisBinding throws ReferenceError if uninitialized | VM Frame 只有 this_value: Option<Value>，无 uninitialized 态；无 env record 抽象；无 HomeObject/NewTarget | 依赖 this-TDZ / env record | 未实现 |
| 21 | §9.2.2 [[Construct]] | kind=base → OrdinaryCreateFromConstructor(newTarget, %Object.prototype%)；kind=derived → this 不创建，BindThisValue(result)；base 返回 thisArgument；derived 返回 this binding（undefined→TypeError） | Vm::construct (vm.rs:2894) 总是创建 instance；push_user_frame 无 derived 语义；return_from_frame 总用 instance | 依赖 ConstructorKind | 未实现（构造器永远 base 行为） |
| 22 | §9.2.1 [[Call]] | 若 F.[[IsClassConstructor]] 为 true → throw TypeError | 无 [[IsClassConstructor]] 字段（value.rs:61-68）；无 IsClassConstructor 检查 | 依赖 MakeClassConstructor | 未实现 |
| 23 | §9.2.5 MakeConstructor | 设置 [[Construct]]；[[ConstructorKind]]=base；创建 prototype + constructor 链 | baojs MakeFunction (vm.rs:1778) 为所有函数创建 prototype，无 ConstructorKind/IsClassConstructor | 依赖 VM 字段 | 未实现 |
| 24 | §9.2.6 MakeClassConstructor | F.[[IsClassConstructor]]=true | 无对应字段 | — | 未实现 |
| 25 | §9.2.7 MakeMethod | F.[[HomeObject]]=homeObject | 无 HomeObject 字段 | 依赖 super | 未实现 |
| 26 | §7.3.14 Construct | F.[[Construct]](args,newTarget) | Vm::construct 无 newTarget；Reflect.construct (builtins.rs:3989) 单独实现 newTarget.prototype 选择 | 部分（Reflect 路径有 newTarget.prototype，body 内 new.target 不可见） | 部分 |
| 27 | §9.1.13 OrdinaryCreateFromConstructor / §9.1.14 GetPrototypeFromConstructor | 用 constructor.prototype（非 object→realm intrinsic） | Vm::construct 用 callee.prototype，fallback 为当前 VM 的 object_prototype（非 constructor realm） | — | 部分（realm fallback 不对） |
| 28 | §7.2.4 IsConstructor / §7.2.5 IsExtensible | 构造器判定 / 可扩展性 | IsConstructor = Value::Function 除 generator；Native 全可构造；extensible 字段存在（object.rs:417）；无 Object.isExtensible/preventExtensions builtin | — | 部分 |
| 29 | §14.6.1 Early Errors: ClassBody 重复 constructor | PrototypePropertyNameList 中 "constructor" 出现多次 → SyntaxError | parser.rs:2086-2106（constructor_count）+ 2237-2241（单 constructor 检查） | — | 解析层已有 |
| 30 | Class 字段 / 私有名（ES2022，本地 ES2020 无此章节） | ClassField / #x / #x in obj / brand check | parser.rs:2359/2440；ast.rs ClassField/BinaryInPrivate/Private | 本地规范未覆盖 | 解析层已有，执行未实现 |

---

## 3. 构造顺序与品牌检查（Brand Check）语义要点

1. **MakeClassConstructor**（§9.2.6）：仅置 `[[IsClassConstructor]]=true`；与 MakeConstructor（§9.2.5）组合：MakeConstructor(F, false, proto) → [[Construct]] 设为 §9.2.2 定义、[[ConstructorKind]]=base、prototype+constructor 链；然后 MakeClassConstructor 置品牌位。**品牌位的唯一运行时效果**：§9.2.1 [[Call]] 第 2 步 `If F.[[IsClassConstructor]] is true, throw a TypeError` —— 即 `C()`（无 new）必须抛 TypeError "Class constructor X cannot be invoked without 'new'"。

2. **ClassDefinitionEvaluation 构造顺序**（§14.6.13）：
   - NewDeclarativeEnvironment(classScope)；CreateImmutableBinding(classBinding, true)
   - heritage 评估在 classScope 下
   - superclass null → protoParent=null, constructorParent=%Function.prototype%；superclass 非 constructor → TypeError；superclass.prototype 非 Object/Null → TypeError
   - proto = OrdinaryObjectCreate(protoParent)
   - constructor 缺省：有 heritage → `constructor(...args){super(...args);}`；无 heritage → `constructor(){}`
   - DefineMethod(constructor, proto, constructorParent) → closure F
   - MakeConstructor(F, false, proto)；derived → F.[[ConstructorKind]]=derived；MakeClassConstructor(F)
   - SetFunctionName(F, className)；CreateMethodProperty(proto, "constructor", F)
   - 遍历 NonConstructorMethodDefinitions，PropertyDefinitionEvaluation(m, proto/false) 或 (m, F/false)
   - classScopeEnvRec.InitializeBinding(classBinding, F)；返回 F

3. **[[Construct]] base vs derived**（§9.2.2）：
   - kind=base：thisArgument = OrdinaryCreateFromConstructor(newTarget, %Object.prototype%)；OrdinaryCallBindThis；result 是 Object → 返回 result；否则返回 thisArgument
   - kind=derived：thisArgument 不创建；PrepareForOrdinaryCall(F, newTarget)；OrdinaryCallBindThis(F, calleeContext, thisArgument) —— this binding 状态为 uninitialized；result 是 Object → 返回 result；result 是 undefined → envRec.GetThisBinding()（未初始化 → ReferenceError）；result 非 undefined → TypeError

4. **BindThisValue 的 TDZ**（§8.1.1.3.1）：`[[ThisBindingStatus]]` 为 initialized 时再次 BindThisValue → ReferenceError；uninitialized → GetThisBinding → ReferenceError。这是 derived constructor 在 `super()` 之前访问 `this` 抛 ReferenceError 的机制。

5. **MakeMethod [[HomeObject]]**（§9.2.7）：置 F.[[HomeObject]]=homeObject；GetSuperBase 从 HomeObject.[[GetPrototypeOf]]() 派生；HasSuperBinding = HomeObject !== undefined。`super.x` 的 base 来自 HomeObject 原型链，不是 this。

6. **IsExtensible 品牌**：本机 ES2020 无 PrivateBrand（零命中）；ES2020 的 "brand check" 仅指 [[IsClassConstructor]]（MakeClassConstructor）与 IsConstructor；私有字段品牌检查是 ES2022 增补（本地无 ES2022 副本，具体章节未核实）。

---

## 4. 派生构造器失败路径（super() 调用时机 / TDZ / ReferenceError）

按 §12.3.7.1 SuperCall：
1. newTarget = GetNewTarget()；Assert Type(newTarget) is Object
2. func = ! GetSuperConstructor()（activeFunction.[[GetPrototypeOf]]()）
3. argList = ArgumentListEvaluation(Arguments)
4. If IsConstructor(func) is false → throw TypeError
5. result = ? Construct(func, argList, newTarget)
6. thisER = GetThisEnvironment()
7. return ? thisER.BindThisValue(result)

失败路径：
- **super() 在 base constructor**：parser 已在 parse_class 时 `in_derived_ctor = has_heritage`；base constructor（heritage=false）下 `in_derived_ctor=false`，parse_primary 的 super() arm（parser.rs:3648-3653）返回 "`super()` is only allowed in a derived class constructor" → ParseError（SyntaxError）。对应 §14.6.1 Early Error：ClassHeritage 不 present 且 constructor HasDirectSuper → SyntaxError。
- **super() 在 derived constructor 之外的位置**（方法/字段/static block）：in_derived_ctor=false → 同上 SyntaxError（§14.6.1：非 constructor 的 MethodDefinition HasDirectSuper → SyntaxError；static MethodDefinition HasDirectSuper → SyntaxError）。
- **super() 在 derived constructor 的 formal parameters**：parser.rs:3644-3646 在 params 阶段 `if self.in_params { return Err(...super is not allowed in formal parameters) }` → SyntaxError。**注意**：规范对 derived constructor 的 params 不设此 early error（见 §4.1 分歧记录），parser 此处比规范更严格。§14.1.2 的 "FormalParameters Contains SuperCall" 规则只作用于 ordinary FunctionDeclaration/FunctionExpression production；§14.3.4 HasDirectSuper 覆盖 MethodDefinition 的 UniqueFormalParameters，但 §14.6.1 只在 base-class constructor / 非 constructor 方法 / static 方法上引用它，derived constructor 不在其列。
- **super() 之前访问 this**：derived constructor 中 [[ThisBindingStatus]]=uninitialized → GetThisBinding → ReferenceError（§8.1.1.3.4）。
- **super() 调用两次**：第二次 BindThisValue 时 [[ThisBindingStatus]] 已 initialized → ReferenceError（§8.1.1.3.1）。
- **super() 返回非 object**（构造器返回原始值）：derived constructor 中 result 非 Object 且 result !== undefined → TypeError；result === undefined → envRec.GetThisBinding()（this 已初始化 → 返回 this）。
- **superclass 不是 constructor**：ClassDefinitionEvaluation → TypeError（§14.6.13）。
- **superclass.prototype 非 Object/Null**：TypeError（§14.6.13）。
- **superclass 为 null**：protoParent=null，constructorParent=%Function.prototype%（anonymous base class）—— 合法，创建无原型链的类。
- **GetSuperConstructor 在非 method/constructor 上下文**：envRec 非 function env record → 断言失败（引擎错误）；super() 仅 legal in derived constructor，parser 已门控。

### 4.1 已核实的 parser 与 ECMA-262 / Node oracle 的分歧（如实记录，不调和）

1. **`super` 在 formal parameters 中的 blanket 拒绝**（parser.rs:3644-3646：`if self.in_params { return Err(...super is not allowed in formal parameters) }`）。  
   - ECMA-262 §14.6.1 对 derived constructor **不**把 params 中的 SuperCall 列为 early error（ClassTail early error 仅 base-class constructor + non-constructor/static method 的 HasDirectSuper；constructor 的 params 不在 §14.1.2 的 FormalParameters Contains SuperCall 规则覆盖范围内，因为那是 ordinary function production）。  
   - Node v26 oracle：`class B extends A { constructor(a = super()) {} }` **被接受**并在参数默认值中实际执行 super()（上一节 Node probe 证实 `b.x === 42`），`constructor(a = super.x)` 同样被接受（运行时 ReferenceError，不是 SyntaxError）。  
   - baojs parser 当前会把这类合法输入报 SyntaxError（parse 阶段），与 SPEC REQ-BAOJS-005 语义 mismatch。**待裁决**：是按 spec 放开 derived-constructor params 中的 super，还是保持 parser 的严格拒绝（需同步 SPEC/AC 口径）。  
   - 证据：Node v26 oracle probe（本报告 §4 已含 probe 输出）。

2. **`super()` 在 base constructor 的 params**：Node 仍 SyntaxError（parser 已拒绝，一致）。

3. **`super()` 在方法 params**：Node SyntaxError（parser 已拒绝，一致）。

4. **`super()` 在 derived constructor body 之前/之后二次调用**：Node 抛 `ReferenceError: Super constructor may only be called once`（parser 允许，运行时 TDZ 门控）——与 §8.1.1.3.1 BindThisValue 一致。

---

## 5. 与 GC / 原型链 / 构造器模型的对应点

| 概念 | baojs 现状 | 差异 / 风险 |
|---|---|---|
| Rc 所有权 + trial-deletion GC（gc.rs） | 对象/函数/细胞注册为节点；trial deletion 通过 strong count - internal edges 区分根与垃圾；写屏障 note_edge | 类实例是普通 Object 节点，GC 已能回收；但若引入 [[HomeObject]]/[[Fields]]/private brand slots，必须加入 GcTrace（JsObject.trace / JsFunction.trace）并注册为强边，否则 GC 会切断实例→原型/字段边导致 use-after-free 或泄漏 |
| 原型链（value.rs lookup_chain，深度 100） | Object/Function 都有 prototype 字段；get_property 沿链 walk | 类实例的 [[Prototype]]=proto（OrdinaryObjectCreate(protoParent)）；proto.constructor=F；MakeConstructor 创建 prototype 对象。现有 Object.prototype 已是链底。类方法通过 MakeMethod 设置 [[HomeObject]]，但 HomeObject 不在原型链上——它是方法的元数据，需要独立字段 |
| Function.prototype 模型 | MakeFunction (vm.rs:1778) 为**每个**用户函数创建 prototype 对象并回链 constructor | ES 规范：MakeConstructor 才创建 prototype（所有普通函数是 constructor，所以 OK）；但 class method 通过 DefineMethod → OrdinaryFunctionCreate + MakeMethod，**不**应有 prototype 属性（method 不是 constructor）。当前 MakeFunction 无条件创建 prototype，需要为 method 路径拆分 |
| this 绑定 / derived TDZ | Frame.this_value: Option<Value>；push_user_frame 对 None 做 sloppy→global 正规化 | derived constructor 需要 this 的 uninitialized 态（ReferenceError on access），现有 Option<Value> 无法区分"未初始化"与"undefined"。需三态或显式 flag |
| new.target | ExprKind::NewTarget 存在但 compiler 拒绝；Frame 无 newTarget 字段；Construct 指令无 newTarget 操作数 | 需要：① bytecode Construct 携带 newTarget 寄存器或 Frame 字段；② compiler lowering；③ VM 传播到 callee frame 的 [[NewTarget]]；④ parser 已门控 new.target 非法位置（field/static block） |
| [[ConstructorKind]] | 无字段 | 需要 JsFunction 字段或 Chunk 字段；base/derived 行为差异 |
| [[IsClassConstructor]] | 无字段 | 需要字段 + [[Call]] 检查 |
| [[HomeObject]] | 无字段 | 需要 JsFunction 字段 + MakeMethod 赋值 + GetSuperBase 派生 |
| extensible / 完整性 | JsObject.extensible 字段 + property_addition_is_blocked (vm.rs:403) + integrity_level (builtins.rs:1025) | 类实例字段初始化（InitializeInstanceElements）需要 DefinePropertyOrThrow / DefineField；现有 define_with_attributes 已支持 writable/configurable/enumerable，但 accessor（get/set）属性未实现 |
| accessor 属性 | PropertyAttributes 只有 writable/configurable/enumerable；get/set descriptor 不支持（compiler/expr.rs:865-869 拒绝） | class accessor method（getter/setter）的前置依赖；tasks.md 7.2 已登记为 GC-aware accessor 存储 |
| IsExtensible builtin | 无 Object.isExtensible / preventExtensions（仅 Reflect.prevent_extensions 在 builtins.rs:4400） | [[IsExtensible]] 语义已有（extensible 字段），但宿主面不完整 |
| prototype 链深度 | MAX_PROTOTYPE_DEPTH=100（value.rs:482 / vm.rs:437） | 类层次链可深；100 层足够绝大多数场景 |

---

## 6. 未决问题清单

1. **规范版本不一致**：Task Header 引用 §14.5 Class Definitions / §14.5.7 StaticBlock / §14.6.1 SuperProperty 等编号与本机 ES2020 文本不对应；本地 ES2020 中 Class Definitions 是 §14.6，super 是 §12.3.7，且 ES2020 不含 StaticBlock/ClassField/PrivateName（全部零命中）。**待裁决**：baojs 的 SPEC 是否应把目标升级到 ES2022（以与 parser 已实现的 grammar 对齐），还是把 parser 的字段/static-block/private-name 收窄到 ES2020 仅 methods？（ parser 已支持 fields/private/static blocks，compiler 全拒绝，当前无行为冲突。）

2. **ClassDeclaration AST 丢弃 body**：parser.rs:536 `let (name, _heritage, _elements) = self.parse_class(true)?;` 只保留 name，heritage/elements 全丢。class 表达式保留完整形状。**待裁决**：是否在 AST 层保留 heritage/elements（与 function declaration 一致）以便后续 lowering，还是保持现状（early errors 已在 parse 时校验，body 丢弃不影响语法验收）。

3. **MakeFunction 无条件创建 prototype**：所有函数（含 method/arrow）都获得 prototype 对象。ES 规范：method/accessor 不是 constructor，不应有 prototype。**待裁决**：是否在 MakeFunction 增加 `is_constructor`/`is_method` 门控，或拆分 MakeFunction 与 MakeConstructor 路径（tasks.md 7.2 已登记 accessor 存储）。

4. **derived constructor this TDZ**：现有 Frame.this_value: Option<Value> 无法表达 uninitialized。**待裁决**：采用三态（Uninitialized/Defined/Undefined）还是独立 bool flag；影响 LoadThis、push_user_frame、return_from_frame。

5. **new.target 传播**：现有 Construct 指令无 newTarget 操作数，Reflect.construct 通过 builtins 单独实现 prototype 选择但 body 内 new.target 不可见。**待裁决**：bytecode 是否新增 NewTarget 指令（实占至 52 = Await，下一可用 53；BYTECODE.md 文档只列到 38，文档滞后）或在 Frame 增 new_target 字段；编译器 lowering 配套。

6. **accessor 属性模型**：class getter/setter 的前置依赖是 object accessor storage（当前 compiler/expr.rs:865-869 拒绝，tasks.md 7.2 登记为"GC-aware accessor storage"）。**待裁决**：accessor 是否在 class 实现前先行落地，还是 class 实现时一并落地。

7. **private name brand check**：ES2022 私有字段的品牌检查（`#x in obj`）需要 [[PrivateElements]] / [[PrivateBrand]] 内部槽，本机无 ES2022 原文，具体章节未核实。**待裁决**：是否在 P2 范围内实现私有字段，还是推迟到 P3/P4。

8. **HomeObject 与 super**：MakeMethod 设置 [[HomeObject]]；GetSuperBase 从 HomeObject.[[GetPrototypeOf]]() 派生。需要：① JsFunction 增 HomeObject 字段；② MakeMethod opcode 或 MakeFunction 的 home_object 参数；③ super.x 编译 lowering；④ super() 编译 lowering（SuperCall opcode 或复用 Construct + GetSuperConstructor intrinsic）。

9. **[[IsClassConstructor]] 与 [[Call]]**：class 构造器被无 new 调用时必须 TypeError。需要 JsFunction 字段 + [[Call]] 检查；现有 call_function 无此门控。

10. **Class scope / NewDeclarativeEnvironment**：ClassDefinitionEvaluation 创建 classScope 并 CreateImmutableBinding(classBinding)。baojs 的 env model 是 lexical binding cell（binding_names/direct_lexical_names），无 declarative environment 抽象。**待裁决**：是否复用现有 cell 模型模拟 classScope（binding 为 immutable cell），或引入 env record 抽象。

11. **GC 影响**：新增 HomeObject/Fields/private brand slots 必须加入 GcTrace（JsFunction.trace / JsObject.trace）并注册为强边；现有 GcTrace 仅 trace proto/properties/upvalues/collection。**待裁决**：是否在 class 实现时同步扩展 GcTrace，或先实现 class 不含私有字段（降低 GC 风险）。

12. **ConstructorKind 在 Chunk vs JsFunction**：[[ConstructorKind]] 可放在 Chunk（编译期已知）或 JsFunction（运行时可变）。base/derived 在类定义时已确定（derived 当且仅当有 heritage），建议 Chunk 字段；但 Reflect.construct 通过 builtins 路径需从 function 读取。**待裁决**：存放位置。

---

## 附：规范原文锚（本机 ES2020）

- `/tmp/ecma262-es2020-spec/sections/sec-class-definitions.txt`（§14.6 Class Definitions，14.6.1–14.6.16）
- `/tmp/ecma262-es2020-spec/sections/sec-runtime-semantics-classdefinitionevaluation.txt`（§14.6.13）
- `/tmp/ecma262-es2020-spec/sections/sec-method-definitions.txt`（§14.3，含 §14.3.7 DefineMethod / §14.3.8 PropertyDefinitionEvaluation）
- `/tmp/ecma262-es2020-spec/sections/sec-ecmascript-function-objects-call-thisargument-argumentslist.txt`（§9.2.1 [[Call]]，含 IsClassConstructor 检查）
- `/tmp/ecma262-es2020-spec/sections/sec-ecmascript-function-objects-construct-argumentslist-newtarget.txt`（§9.2.2 [[Construct]]）
- `/tmp/ecma262-es2020-spec/sections/sec-makeconstructor.txt`（§9.2.5）
- `/tmp/ecma262-es2020-spec/sections/sec-makeclassconstructor.txt`（§9.2.6）
- `/tmp/ecma262-es2020-spec/sections/sec-makemethod.txt`（§9.2.7）
- `/tmp/ecma262-es2020-spec/sections/sec-super-keyword.txt` / `sec-super-keyword-runtime-semantics-evaluation.txt`（§12.3.7）
- `/tmp/ecma262-es2020-spec/sections/sec-construct.txt`（§7.3.14）
- `/tmp/ecma262-es2020-spec/sections/sec-ordinarycreatefromconstructor.txt` / `sec-getprototypefromconstructor.txt`
- `/tmp/ecma262-es2020-spec/sections/sec-isconstructor.txt` / `sec-isextensible-o.txt` / `sec-ordinaryisextensible.txt`
- `/tmp/ecma262-es2020-spec/sections/sec-function-environment-records.txt`（§8.1.1.3，含 BindThisValue/GetThisBinding/GetSuperBase/HasSuperBinding）
- `/tmp/ecma262-es2020-spec/sections/sec-getsuperconstructor.txt` / `sec-makesuperpropertyreference.txt` / `sec-getsuperbase.txt` / `sec-function-environment-records-hassuperbinding.txt` / `sec-issuperreference.txt`
- `/tmp/ecma262-es2020-spec/sections/sec-static-semantics-constructormethod.txt` / `sec-static-semantics-nonconstructormethoddefinitions.txt` / `sec-static-semantics-isstatic.txt` / `sec-static-semantics-specialmethod.txt` / `sec-method-definitions-static-semantics-hasdirectsuper.txt`
- `/tmp/ecma262-es2020-spec/sections/sec-class-definitions-runtime-semantics-namedevaluation.txt`
