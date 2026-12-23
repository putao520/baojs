# 嵌入 ABI 对应评估 — mozjs（现状）→ baojs（P2 现状）→ 缺口三态

> 任务 3.3（REQ-BAOJS-012，@trace REQ-PURE-015）：只评估、不实接。
> **本文件是 P5 裁决的输入材料，不是实施合同。** P5（servo 接入 / bao 主树接线）是宪法级变更，必须用户显式裁决后才能动 bao 主树（PLAN.md §三、波次路线图 P5 行）。
> 证据方式：两仓真实符号画像（search_code LSP profile/semantic）+ 实读；无 cargo、无猜测。所有行均带 `文件:行` 源码锚。
> 结论三态：**已有**（baojs 已有对位面）/ **待实现**（缺口，需后续波次）/ **边界外**（本评估范围或属 P3/P4/P5 其他切片）。

## 0. 评估对象界定

- **mozjs 现用面**：bao 主树实际消费的嵌入 ABI，即 `vendor/mozjs`（SM 153.3.0esr fork）经 `bao_engine` / `bun_sm` / `bao_runtime` / `bao_browser` 暴露的形状。不是 mozjs 全 API 面——只映射 bao 树上真实有调用方的部分。
- **baojs 现状**：`crates/interpreter` P2 形态（compiler → 寄存器字节码 → VM），公开面为 `lib.rs` re-export 的 `Realm` / `execute*` / `Value` / `JsObject` / `JsString` / `HostHooks` / `gc`。
- **不评估**：DOM/servo 桥层（属 P5 codegen 桥）、JIT（P3）、Intl/ESM/Promise 异步运行时（P4，登记见 §4）、bao 主树 `bao_browser` 的 CDP/servo 注入面（属 P5）。

## 1. 三层能力矩阵（REQ-BAOJS-012 AC1）

事实不足处标注「待核实」，不推定。

### 第一层：ECMAScript 标准能力（引擎内，嵌入器不可见差异）

| 能力 | baojs 现状（证据） | 备注 |
|---|---|---|
| 词法/文法 + early error | 已有：自研 parser（`parser/parser.rs` 5,632 行 + `lexer.rs` 1,550 行）；test262 parse 负例 4,250/4,250（`docs/verification-baseline-2026-12-12.md`） | P1 复用 boa_parser 0.22.0（PLAN.md §6）→ P2 strictify 自研 parser 全量拒绝（PLAN.md §12，REQ-PURE-015 AC2 闭合） |
| 字节码 + 寄存器 VM | 已有：`crates/bytecode/src/lib.rs`（`Program` 定义 lib.rs:182）+ `vm.rs`（4,510 行） | tier-0，无 AST 运行期 |
| 值模型（含 BigInt） | 已有：`Value` 9 变体含 `BigInt(BigIntRef)`（value.rs:132-143，num-bigint 叶子，gc.rs:326-334） | — |
| 对象模型/原型链/arguments | 已有：`JsObject`（object.rs:103-114，含 `[[Extensible]]`/`[[Prototype]]`）、mapped arguments（object.rs:46-55） | accessor（getter/setter）仍编译期拒绝（object.rs:4-6）——待实现 |
| 异常（throw/try/catch/finally） | 已有：帧级 handler 栈（vm.rs:67-78），`JsError` 携带程序抛出值 `payload`（error.rs:57） | — |
| 生成器 | 已有：`resume_generator`（vm.rs:679）+ `%GeneratorPrototype%`/`%IteratorPrototype%` realm 内部件（builtins.rs:372-414） | — |
| GC v1（分代标记清扫） | 已有：`gc.rs`（trial-deletion 分代 MS，写屏障 `note_edge` gc.rs:573，`GcHandle` gc.rs:134，$262.gc 真收集 builtins.rs:587-590） | 4a 文档登记的半空间新生代/SATB 未落地（gc.rs:68-69）——待实现（Window C 任务 4.1） |
| Promise/async/await/微任务 | **无**（builtins.rs 全文 semantic 检索 `Promise` = 0 命中） | 待实现（任务 5.1） |
| WeakRef/WeakMap/WeakSet、Proxy/Reflect、Map/Set、RegExp、Date、Symbol、类 | **无**（semantic 检索 `WeakRef`/`WeakMap` 均零命中；builtins.rs 安装面仅 Object/Function/Array/Error 族/console/JSON/Math/BigInt/String + 生成器内件，builtins.rs:103-361） | 待实现（任务 5.2/5.3/3.1） |
| 模块（ESM） | **无**（`module_loader` semantic 检索零命中；harness 对 `module` flag 直接 unsupported,main.rs:534-541） | 待实现（任务 5.4） |

### 第二层：嵌入器 ABI（本表主体，§2 逐行对应）

见 §2。

### 第三层：OS 能力（host function 出口面）

| 能力 | baojs 现状 | 缺口 |
|---|---|---|
| 标准输出通道 | 已有：`HostHooks::console_log`/`print`（vm.rs:30-35）+ `StdoutHost`/`NullHost`（vm.rs:37-50） | 已有，形状为纯文本行回调 |
| 定时器/事件循环/文件/网络 | **无**（baojs 无任何 OS 出口；`execute` 只跑脚本到完成） | 边界外——属 baojs_future 运行时波（PLAN.md 架构分层 `baojs_runtime`），本评估只登记 |
| DNS | **无**，且按派发契约**仅登记待裁**：不新增能力、不授权任何 DNS API 面（REQ-BAOJS-012 AC1 显式禁令） | 边界外（待用户裁决后另立评估） |

## 2. 嵌入 ABI 对应表（REQ-BAOJS-012 AC2）

逐行映射：mozjs/bao 现用符号 → baojs 对位面 → 三态。**每行均为两仓 LSP/实读验证过的真实符号。**

### 2.1 引擎生命周期 / JSContext / Realm

| # | mozjs 现用面（bao 消费） | baojs 对位面 | 状态 |
|---|---|---|---|
| 1 | `JSEngine::init` 进程单例 + TLS 永不 Drop（`bao_engine/src/context.rs:408-490` `ensure_engine_handle`；`vendor/mozjs/mozjs/src/rust.rs` `JSEngine`/`JSEngineHandle`；`NeverDrop` TLS wrapper context.rs:292-334） | baojs 是纯 Rust 进程内库：无进程级引擎单例需求，crate 装载即引擎。多 Realm 并存（`$262.createRealm` builtins.rs:514-528 每次新建全量 global） | **已有**（语义等价；线程模型差异见 §3 风险行 R1） |
| 2 | per-thread `Runtime`（JSContext）：`Runtime::new(handle)` / `Runtime::get()` TLS（context.rs:500-565, 638-676）；servo 寄生形态 `from_servo_runtime`（context.rs:572-602） | baojs `Vm` 是 Rust 值对象，无 TLS、无线程亲和；一个 `Realm` 可跨脚本复用（lib.rs:255-271） | **已有**（模型更简单；跨线程共享是缺失面，见 R2） |
| 3 | `AutoRealm` 入域 RAII（`vendor/mozjs/mozjs/src/realm.rs:62+`；LSP 实证 bao 树 238 处引用） | baojs 无「当前域」概念——`Vm` 构造时即绑定 globals（`with_globals` vm.rs:225-227）；嵌套 eval（`$262.evalScript`）以独立 Vm 实例承载域（builtins.rs:578） | **已有**（形态不同、语义等价：脚本总在明确域内执行） |
| 4 | 全局对象创建 `JS_NewGlobalObject` + `SIMPLE_GLOBAL_CLASS` + `node_realm_options()`（SharedArrayBuffer/Atomics 开关,`bun_sm/src/global_object.rs:38-80`；context.rs:887-895） | `builtins::install()`（builtins.rs:103-361）手工构建全量内件；无 class/resolver 钩子、无 realm creation options | **待实现**（realm 创建选项面：bao 的 `forceUTC`/locale/RTP token/SharedArrayBuffer 开关均依赖创建期 flag，baojs 无此通道） |
| 5 | 惰性持久 realm global + raw-root：`ensure_realm_global` + `PersistentGlobal`（`AddRawValueRoot`/`RemoveRawValueRoot`,context.rs:80-115, 871-974） | `Realm.globals: ObjectRef`（lib.rs:163）——Rc 强引用天然保活，无 root 表 | **已有**（Rc 所有权替代 raw root；代价见 §3 R3 的 external-root 判定面） |
| 6 | 线程级域全局发布 `thread_realm_global()`（raw-root 槽，async dispatch AutoRealm 入口,context.rs:234-277） | 无对位（baojs 无 async dispatch 面） | **边界外**（属运行时波；baojs 单线程同步执行） |
| 7 | Realm identity 政策（`realm_policy.rs`：`JS_SetDefaultLocale` / `SetReduceMicrosecondTimePrecisionCallback` / RTP token；`BaoSetRealmTimeZoneOverride` 在 `bun_sm/src/global_object.rs`，realm_policy.rs:74-160 为 locale/时间精度/RTP token 面） | 无对位（baojs 无 Intl、无 Date、无 locale 面） | **待实现**（随 P4 Intl 波；stealth 语义对 baojs 属新需求，须单独裁决） |

### 2.2 脚本求值 / 编译产物

| # | mozjs 现用面 | baojs 对位面 | 状态 |
|---|---|---|---|
| 8 | `mozjs::rust::evaluate_script(cx, glob, script, rval, CompileOptionsWrapper)`（rust.rs:435；bao 树 47 处引用） | `Realm::run(&mut self, source)`（lib.rs:255-258）= `compile` → `Vm::with_globals` → `run()`；completion value 以 `Result<Value>` 返回 | **已有**（签名形态差异：baojs 返回 `Value` 枚举而非 rooted rval） |
| 9 | `CompileOptionsWrapper`（filename/line 烧入 ScriptSource,`rust.rs:552`） | `compile(source)` 无 filename/line 参数（`compiler/mod.rs:43` 入口；compiler 已模块化为目录，mod.rs re-export）；错误信息无文件/行列载体（`Error.message` 仅文本,lib.rs:52-57） | **待实现**（filename/line/列进编译产物——错误报告 parity 面） |
| 10 | Stencil 缓存 `evaluate_script_cached`（compile-once/instantiate-per-realm,`bao_engine/src/stencil_cache.rs:213-310`）+ XDR 持久缓存 `xdr_cache` | 编译产物 `Rc<Program>` 可复用：`Realm::run_program(program)`（lib.rs:260-271）已暴露「编译一次多 realm 执行」原语 | **已有**（语义对位成立；缓存策略/持久化待实现——边界外，性能工程面） |
| 11 | 中断/超时/取消 `ExecutionControl`（`JS_AddInterruptCallback` + `JS_RequestInterruptCallback` 线程安全请求,`bao_engine/src/execution_control.rs`：`JS_RequestInterruptCallback` :50 / `ensure_callback_installed` :196 / `cancel` :393；uncatchable 终止语义） | `Vm.max_steps`/`max_depth` 帧限（vm.rs:209-210 字段，:268-269 默认 50,000,000 / 1,024，`set_limits` :274）——协作式限额，非异步中断 | **待实现**（异步 cancel：baojs 无中断回调通道；协作式 step-limit 只覆盖死循环，不覆盖长 JIT/GC 段。P3 JIT 波须重审） |
| 12 | 引擎内存计量 `EngineMemoryStats`（`JS::CollectRuntimeStats` glue,`bao_engine/src/memory_stats.rs:46-76`） | `gc::GcStats`（reclaimed/survived/promoted/accounting_anomalies,gc.rs:164-179）+ `active_object_count()`（gc.rs:619）——节点级计数，无字节计量 | **待实现**（字节级计量；GcStats 已给收集事件粒度） |
| 13 | GC 参数调节 `JS_SetGCParameter`（CLI 面清空 chunk 保留底线,context.rs:546-552） | gc.rs 常量内定（`PROMOTE_AGE`/`YOUNG_COLLECTION_THRESHOLD`/`LARGE_OBJECT_THRESHOLD`,gc.rs:81-85），无 setter | **待实现**（GC 调参面；低优先） |
| 14 | GC 回调 `JS_SetGCCallback`（mozjs wrapper 由 `vendor/mozjs/mozjs/src/rust.rs:1586` 的 `include!("jsapi2_wrappers.in.rs")` 生成；bao 树 semantic 检索零调用方） | 无对位 | **边界外**（bao 树现用面即无消费方——按「只映射真实有调用方的部分」原则不列为缺口） |
| 15 | 终结器/finalizer（`JsClass::HAS_FINALIZER`,`bun_sm/src/js_class.rs:5-14` trait 面；baojs semantic `WeakRef`/finalizer 零命中） | 无对位（Rc 析构即回收，无 JS 可见终结器） | **待实现**（WeakRef 家族任务 4.2 时一并定 shape） |

### 2.3 值表示 / 根句柄

| # | mozjs 现用面 | baojs 对位面 | 状态 |
|---|---|---|---|
| 16 | `mozjs::jsval::JSVal` 裸值 + `Heap<T>` 槽（store-buffer 边,job_queue.rs:655-670 的 e127 类纪律——`Heap::set` 记槽位当前地址，move 后 store buffer 持悬垂栈边） | `Value` Clone 枚举（value.rs:131-143），`Rc` 所有权，无 GC 点、无 barrier 语义歧义 | **已有**（Rc 形态结构性消灭 raw-val-across-GC / moved-Heap-store-buffer 两个缺陷类；性能差异见 §3 R4） |
| 17 | 帧级根 `rooted!(in(cx) let x)` / `RootedGuard`/`Handle`/`MutableHandle`（`vendor/mozjs/mozjs/src/gc/root.rs:26-466` 全套；bao 树每处 AutoRealm/JSAPI 调用点必配） | 无对位（寄存器帧直存 `Value`，无移动 GC 故无需帧根）；baojs 侧的等价纪律 = GC 根枚举 `GcRoot::enumerate_roots`（gc.rs:115-117，`Vm` 实现）| **已有**（当前 Rc 表示下语义消灭；若任务 4.1 落地 arena + 半空间复制移动式 GC，此行翻转为**待实现**，届时需帧根/根槽机制） |
| 18 | 跨 tick 根 `RawValueRootGuard`（Box 钉地址 + liveness-guarded leak,context.rs:142-232） | 无对位（无异步窗口）；对外句柄形态= `WeakObjectRef`（value.rs:30，`$262.global` 弱柄,builtins.rs:491）+ `GcHandle`（gc.rs:134，index+generation 防 stale） | **待实现**（运行时波需要 async 根句柄时定 shape；`GcHandle::is_live` 已是 stale-句柄判定的对位原语） |
| 19 | GC-unsafe 值出口 `JsValue::Object(*mut JSObject)`（明文标注 GC-unsafe,`bun_sm/src/value.rs:10-33`）+ `GcStore`（对象存为 global 属性） | `Value::Object(ObjectRef)` 强 Rc——出口值天然保活，无 use-after-free 面 | **已有**（结构性消灭；代价=Rc 泄漏依赖 GC trial-deletion 兜底，见 R3） |
| 20 | `HostObject` reserved-slot 私有数据（`HOST_OBJECT_SLOT=0`,host_fn.rs:14；BCE-20261025-FFI-SLOT-GATE class gate） | 无对位（`ObjectKind` 枚举封闭：Ordinary/Array/Arguments/HostApi,object.rs:44-60；无 Rust 宿主数据挂载面） | **待实现**（嵌入器把 Rust 结构挂进 JS 对象——P5 接 servo DOM 时的核心缺口；当前无 native class 通道） |

### 2.4 host hooks / host function / 异常传播 / 错误回报

| # | mozjs 现用面 | baojs 对位面 | 状态 |
|---|---|---|---|
| 21 | host function ABI `JSHostFn = unsafe extern "C" fn(cx, argc, vp) -> bool`（vp[0]=this/vp[1..]=args/rvp 返回,host_fn.rs:30）+ `#[host_fn]`/`define_host_fn!` 转换 | `NativeFunction = fn(&mut Vm, Option<&Value>, &[Value]) -> Result<Value, JsError>`（value.rs:34）——安全 Rust 签名，`this` 显式传参 | **已有**（ABI 不同、语义对位：接收器/参数/返回值/throw 全有；异常传播见行 22） |
| 22 | 异常传播：host fn 返回 false + pending exception；`JS_GetPendingException`/`JS_ClearPendingException`（job_queue.rs:287-301 / :421-428 / :687-695 三处消费） | `Result<Value, JsError>` 直通；`JsError.thrown(value)` 保留程序抛出值（error.rs:109-117）；`throwable()` 封锁 `Unsupported`/`InternalError` 进 catch（error.rs:125-137） | **已有**（语义等价：引擎错误 vs 程序抛出值区分清晰，比 pending-exception 位面更类型安全） |
| 23 | 错误回报 `error_info_from_exception_stack` → `JsError{message,filename,line,column}`（context.rs:980-1001） | `Error{kind,message,unsupported}`（lib.rs:52-57）——无 filename/line/column | **待实现**（与行 9 同根：编译产物缺位置信息） |
| 24 | 宿主回调注册 `set_uncaught_hooks`（uncaught-exception router + rejection flush,job_queue.rs:33-87,first-writer-wins 契约） | `HostHooks` trait 仅 `console_log`/`print` 两方法（vm.rs:30-35） | **待实现**（uncaught-exception/rejection 路由钩子——依赖 Promise 波） |
| 25 | host 输出面 `install_console`（`bun_sm/src/host_fn.rs:100`，由 `ensure_realm_global` 直调,context.rs:908） | `console.log` 内建（builtins.rs:262-268）+ `Vm::console_line` → `HostHooks::console_log` 出口（vm.rs:301-303） | **已有** |
| 26 | `global_setup` / `post_eval_hook`（`GlobalSetupFn`/`PostEvalHook` 回调，context.rs:789-800, 839-848） | 无对位（Realm 构造即装好内件，无宿主全局注入回调） | **待实现**（嵌入器自定义全局注入——P5 servo 注入层的前置面；形态可对位为 `Realm::with_setup(fn)` 类回调） |
| 27 | microtask checkpoint `js::RunJobs`（eval 后 drain,context.rs:837-849）+ `JobQueue` traps（`getHostDefinedData`/`runJobs`/`traceNonGCThingMicroTask`,job_queue.rs:161-179）+ nextTick 独立队列（job_queue.rs:488-706） | **无对位**（baojs 无微任务队列；VM 同步跑完即返回，无 checkpoint 概念） | **待实现**（任务 5.1 的核心面：checkpoint 纪律=每个 eval 尾部+job 执行后固定 drain，Node nextTick 先于 promise 的序契约照 job_queue.rs (a0) 注释对齐） |
| 28 | 弱引用语义：`mozjs WeakRef` wrapper（`bun_sm/src/weak.rs:5-31`）+ `$262.global` 弱柄参照物 | `Value::WeakObject(WeakObjectRef)`（value.rs:141）——`Weak<RefCell<JsObject>>`，upgrade-or-dead 语义（value.rs:368-373） | **部分已有**（弱引用**原语**已有且 `$262.global` 在用；JS 可见的 `WeakRef`/`WeakMap`/`WeakSet` 类面无——任务 4.2） |
| 29 | 宿主调 JS 函数 `JS_CallFunctionValue`（job_queue.rs:407 stored-job 臂 / :674 nextTick 臂；传 `HandleValueArray` 实参 + MutableHandle rval） | **无对位**——`vm.rs` 的 37 个符号快照中无「以 `Value` 函数 + 实参发起调用」的公开入口；仅 `Realm::run(source)`（lib.rs:255）这一脚本级入口 | **待实现**（宿主回调驱动面：timer/事件/回调注入均依赖此面；与行 27 microtask checkpoint 同属任务 5.1 邻域） |
| 30 | 属性定义/读写 ABI `JS_DefineProperty` / `JS_GetProperty` / `JS_DeleteProperty1`（job_queue.rs:225, :379, :443 三处消费） | `JsObject::get`/`set`/`has`（object.rs:200, :260, :237）+ `PropertyAttributes{writable,configurable,enumerable}`（object.rs:63-93）+ `object::define`/`define_with_attributes`（object.rs:335, :339）；`Value::get_property`/`set_property`（value.rs:340, :493） | **已有**（属性面完整；缺 delete 与 descriptor 枚举） |

## 3. 结构性风险/差异登记（评估附注，不裁决）

- **R0 嵌入器入口形态（最大结构性差异）**：mozjs/bao 的嵌入 ABI 是「句柄 + 逐调用点」的细粒度面（`AutoRealm` 238 处引用、`evaluate_script` 47 处、`CompileOptionsWrapper` 69 处，均经 LSP 实证）。baojs 的公开面目前是：脚本级 `Realm::run(source)` / `run_program(Rc<Program>)`（lib.rs:255-271）、`execute`/`execute_with_host`（lib.rs:109-123）、属性读写 `Value::get_property`/`set_property`（value.rs:340, :493）与 `JsObject::get`/`set`/`has`（object.rs:200, :260, :237）。**缺失的四类宿主原语**：① 以 `Value` 函数 + 实参发起调用（表行 29，无 `Vm::call`）；② 显式 root/unroot（表行 18 的 `GcHandle` 是 stale 判定，非保活句柄）；③ 宿主全局注入回调（表行 26）；④ microtask checkpoint（表行 27）。**结论：「替换 mozjs」在 P5 之前不是签名对位问题，而是需要先设计一层 host-ABI 外观（handle/call/define/inject 四类原语）。本评估不设计该层（禁实接、禁设计接入方案），仅登记为 P5 裁决的首要输入。**

- **R1 引擎单例/线程模型**：mozjs 面是「进程单 JSEngine + 每线程一 JSContext + thread-affine」；baojs 是「多 Realm 自由共存、单线程同步」。P5 接 servo（每 ScriptThread 一 JSContext、跨线程禁 JSObject 裸指针,bao CLAUDE.md 铁律 2）时，baojs 需要给出与 thread-local 等价的域归属方案。**待实现/须 P5 设计。**
- **R2 `Send` 边界**：baojs 全部句柄（`Rc`/`Weak`/`Rc<Program>`）非 Send。servo 消费面的跨线程通道（BodyChunk/消息泵类）需要序列化边界或 per-thread Realm 池。**待实现/须 P5 设计。**
- **R3 external-root 判定**：baojs GC 的根集合含「外部强引用」（gc.rs:30-36：VM 帧/域/宿主句柄/Rust 局部都是根）。嵌入器长持 `Value` 时即隐式根——好的一面是无 dangling；坏的一面是嵌入器忘记释放 = 静默泄漏（与 RawValueRootGuard 的显式 leak 记账不同）。**须在 host-ABI 形态定型时给出显式 root/unroot 对位面。**
- **R4 性能形状**：`Value` 为带 `Rc` 的 Clone 枚举（value.rs:1-3 已声明 P2 GC 将替换所有权策略）。与 mozjs 裸 `JSVal`（NaN-box 指针）相比的执行热路径开销，是 bench P2/P1 1.4×–2.3× 回退的候选归因之一（`docs/verification-baseline-2026-12-12.md` §Bench；归因须 profile 驱动,任务 8.4）。**事实待核实**。
- **R5 抛出值穿越域**：`$262.evalScript` 的嵌套 VM 以独立 `Vm::with_globals` 运行（builtins.rs:578），其 `Result<Value, JsError>` 直接上抛——跨 VM 实例的值引用共享同一 Rc 堆，语义成立；mozjs 侧等价场景（跨 realm 抛出）依赖 pending exception + AutoRealm 栈。语义对位成立，无缺口。

## 4. 显式登记（契约要求）

1. **P5 实接须用户裁决**：本文件任何「待实现」行均不构成实施授权；P5（servo 接入/codegen 桥）在 PLAN.md 波次路线图中显式标注「宪法级，需用户显式裁决后才动 bao 主树」。本评估只提供裁决输入。
2. **DNS 仅登记待裁**：本任务派发契约显式禁止授权 DNS API/新增能力；DNS 在 baojs 无任何现存面，登记为「待用户裁决后另立评估」，本文件不展开。
3. **共享验证基线**：test262 rev `169bb1606b2fa39589677883e833eb5ebf210cd9`（harness main.rs:21 钉死 + checkout 校验 main.rs:268-282）+ farm V29 五步链（BUILD/TEST/T262/BENCH/SOAK，基线证据见 `docs/verification-baseline-2026-12-12.md`）。本评估未运行任何构建/测试——所有证据为静态 LSP/实读。
4. **覆盖边界**：本表映射的是「bao 主树真实有调用方的 mozjs 面」。mozjs 内部存在但 bao 零消费的 API（如 `JS_SetGCCallback`、`DequeueNextDebuggerMicroTask`,job_queue.rs:131-134 注释）不列为缺口。servo script 消费面（`vendor/servo/components/script/**`）属 P5 codegen 桥评估范围,本文件不含。
