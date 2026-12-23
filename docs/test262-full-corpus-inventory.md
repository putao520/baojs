# test262 全量语料盘点（baojs 验收分母前置事实调研）

- **任务锚点**：REQ-BAOJS-021 / PRD-REQ-BAOJS-014（全量语料先盘点）
- **盘点方式**：纯静态文件 / front-matter 元数据统计，零 JS 引擎执行；`python3 -I` 脚本（`/tmp/t262_inventory/inventory_v2.py`）；原始数据 `/tmp/t262_inventory/inventory_v2.json`
- **盘点日期**：2026-12-12
- **宿主仓**：`/home/putao/code/rust/baojs`（独立 git 仓，rust 1.91 workspace）
- **套件根**：`/home/putao/code/test262-pinned`（git checkout，clean tree，detached HEAD）

> 分母终值**留用户裁决**；本报告只提供事实与候选口径，不单方面拍板。

---

## 1. 套件位置与真实 revision

<|constrain|> 项 | 值 |
|---|---|
| 套件根（权威） | `/home/putao/code/test262-pinned` |
| git HEAD / revision | `169bb1606b2fa39589677883e833eb5ebf210cd9` |
| git 状态 | clean（0 条改动） |
| 远端 | `https://github.com/tc39/test262.git` |
| 提交主题 | "Temporal: Add coverage for toJSON with non-iso calendars (#5205)" |
| 与 baojs manifest 的 revision | **一致**（`baojs/crates/harness/data/test262-smoke.json` 的 `revision` 字段相同） |
| 镜像副本 | `/srv/tmp/baojs-p1-research/test262` 与 `/tmp/baojs-p1-research/test262`（非 git，inode 相同，SHA-256 哨兵文件一致，54,146 个文件） |

结论：套件在盘可读、revision 与既有清单完全对齐，无 blocked 缺口。

---

## 2. 总文件数与按顶层目录分布

**口径**：`test/` 下所有常规文件。"测试文件" = `.js` 且文件名不含 `_FIXTURE`（fixture 不计作测试用例）。`test/harness/*.js` 是 **harness 自身的自测**（有 front-matter + includes），与顶层 `harness/`（运行时支撑源，34 个 JS）不同，按测试文件计。

| 顶层目录 | 全部文件 | 测试文件 (.js, 非 fixture) | Fixture | 非 JS | 占测试文件比 |
|---|---|---|---|---|---|
| `test/language` | 24,135 | 23,832 | 303 | 0 | 44.3% |
| `test/built-ins` | 23,900 | 23,897 | 3 | 0 | 44.4% |
| `test/intl402` | 3,413 | 3,413 | 0 | 0 | 6.3% |
| `test/staging` | 1,495 | 1,487 | 8 | 0 | 2.8% |
| `test/annexB` | 1,086 | 1,086 | 0 | 0 | 2.0% |
| `test/harness` | 117 | 117 | 0 | 0 | 0.2% |
| **合计** | **54,146** | **53,832** | **313** | **19** | 100% |

- 294 个 fixture `.js` 没有 front-matter（符合预期：fixture 不是测试用例）。
- 53,832 个测试文件**全部**有合法 front-matter（解析成功率 100%）。
- 非 JS 文件 19 个（13 `.json` + 1 `.txt` + 1 `.png` + 1 `.bin` + 3 无扩展名 fixture），均为 module/import-attributes/bytestream fixture。
- 顶层 `harness/`（运行时支撑源）含 34 个 JS（含 `sm/` 子目录 11 个），由 `includes:` 引入；不是测试用例。

**二级目录分布（Top 10，按测试文件数）**：

| 二级目录 | 测试文件数 |
|---|---|
| `test/built-ins` | 23,897 |
| `test/language/expressions` | 11,156 |
| `test/language/statements` | 9,399 |
| `test/language/module-code` | 599 |
| `test/language/literals` | 536 |
| `test/language/eval-code` | 347 |
| `test/language/identifiers` | 268 |
| `test/language/arguments-object` | 263 |
| `test/language/function-code` | 217 |
| `test/language/block-scope` | 145 |

---

## 3. Flags 分布

**口径**：53,832 测试文件，front-matter `flags` 数组；一文件可多 flag，按出现次数计。

| Flag | 文件数 | 占比 | 语义 |
|---|---|---|---|
| `generated` | 17,107 | 31.8% | 仅信息性，过程生成；无执行语义差异 |
| `async` | 5,624 | 10.4% | 异步测试，需 `$DONE` 完成信号 |
| `noStrict` | 2,689 | 5.0% | 仅 sloppy 模式运行 |
| `module` | 843 | 1.6% | 模块代码；隐式 strict；不双模式 |
| `onlyStrict` | 680 | 1.3% | 仅 strict 模式运行 |
| `raw` | 32 | 0.06% | 不注入 harness、不改写、单次运行 |
| `CanBlockIsTrue` | 7 | <0.01% | 需可阻塞 agent |
| `CanBlockIsFalse` | 2 | <0.01% | 需不可阻塞 agent |
| **无 flags** | **33,286** | **61.8%** | 默认：strict + sloppy 双模式 |

**Flag 组合 Top 10**：`(none)` 33,286；`generated` 10,903；`async,generated` 4,348；`noStrict` 1,295；`generated,noStrict` 1,183；`async` 927；`onlyStrict` 515；`module` 456；`generated,module` 284；`async,generated,noStrict` 201。

**按顶层目录的 flag 分布**（仅给计数，完整见 JSON）：`annexB` 以 `noStrict`(790)+`generated`(768) 为主；`built-ins` 以 `async`(685) 为主；`intl402` 无 flags；`language` 以 `generated`(16,323)+`async`(4,882)+`module`(817) 为主；`staging` 以 `noStrict`(157) 为主。

---

## 4. Features 分布

**口径**：53,832 测试文件，front-matter `features` 数组；198 个不同 tag；`features.txt` 声明 199 个。仅 `export-defer` 声明但未使用；**零未声明 tag**（v1 曾误报 9 个，是注释清理 bug，v2 已修正）。

**Top 30**（完整 198 个见 JSON `features.all`）：

| # | Feature | 文件数 | 域 |
|---|---|---|---|
| 1 | Temporal | 6,766 | built-ins |
| 2 | destructuring-binding | 6,637 | language |
| 3 | async-iteration | 4,971 | language |
| 4 | class | 4,916 | language |
| 5 | generators | 4,128 | language |
| 6 | TypedArray | 2,534 | built-ins |
| 7 | default-parameters | 2,269 | language |
| 8 | class-fields-public | 2,159 | language |
| 9 | Symbol.iterator | 1,867 | built-ins |
| 10 | class-methods-private | 1,709 | language |
| 11 | Intl.Era-monthcode | 1,566 | intl402 |
| 12 | class-static-methods-private | 1,513 | language |
| 13 | BigInt | 1,504 | built-ins |
| 14 | Symbol | 1,484 | built-ins |
| 15 | class-fields-private | 1,144 | language |
| 16 | dynamic-import | 1,011 | language |
| 17 | arrow-function | 950 | language |
| 18 | Reflect.construct | 703 | built-ins |
| 19 | async-functions | 702 | language |
| 20 | regexp-unicode-property-escapes | 681 | built-ins |
| 21 | iterator-helpers | 586 | built-ins |
| 22 | Symbol.asyncIterator | 538 | built-ins |
| 23 | computed-property-names | 488 | language |
| 24 | explicit-resource-management | 483 | language |
| 25 | Proxy | 479 | built-ins |
| 26 | Reflect | 478 | built-ins |
| 27 | resizable-arraybuffer | 471 | built-ins |
| 28 | SharedArrayBuffer | 467 | built-ins |
| 29 | Atomics | 386 | built-ins |
| 30 | object-rest | 358 | language |

- 15,015 个测试文件**同时**无 features 且无 flags（纯基线 ES 规范用例，无特殊要求）。
- `Temporal` 单独占 6,766（12.6%）——是最大的单 feature。
- `SharedArrayBuffer` 467 个、`Atomics` 386 个。

---

## 5. Negative 测试拆分

**口径**：53,832 测试文件；front-matter 含 `negative` 字段。

| Phase | 文件数 | 占比 | 语义 |
|---|---|---|---|
| parse | 4,680 | 98.4% | 解析期语法错误 / 早期错误 |
| runtime | 40 | 0.8% | 求值期抛错 |
| resolution | 34 | 0.7% | 模块解析失败 |

| Error Type | 文件数 |
|---|---|
| SyntaxError | 4,718 |
| Test262Error | 14 |
| ReferenceError | 14 |
| TypeError | 4 |
| EvalError | 3 |
| RangeError | 1 |

- `parse` 阶段负例占 98.4% —— 纯语法/早期错误，**不需要**运行时引擎，可独立作为 parser 验收面。
- `runtime` 40 条 + `resolution` 34 条 = 74 条需要运行时语义。

---

## 6. Host 依赖统计

### 6a. 测试体直接调用 `$262.<prop>`

| 属性 | 文件数 | INTERPRETING.md 要求 | Bao 现状 |
|---|---|---|---|
| `createRealm` | 284 | 是 | 缺失 |
| `agent` | 112 | 是 | 缺失 |
| `IsHTMLDDA` | 42 | 可选 | 缺失 |
| `evalScript` | 31 | 是 | 缺失 |
| `gc` | 15 | 是 | 缺失 |
| `AbstractModuleSource` | 12 | 是 | 缺失 |
| `detachArrayBuffer` | 5 | 是 | 缺失 |
| `global` | 全部（通过 `$262`） | 是 | 已提供 |

合计：直接使用非 `global` 属性的测试文件 **497** 个；使用 `$262` 任意属性（含仅 `global`）的测试文件 **497** 个（`$262` 在 body 中出现的文件数）。

### 6b. 间接宿主依赖（通过 `includes:` 传播）

顶层 `harness/` 的支撑文件自身调用宿主 API，任何 include 它们的测试都继承该依赖：

| 支撑文件 | 宿主依赖 | 被 include 的测试数 |
|---|---|---|
| `detachArrayBuffer.js` | `$262.detachArrayBuffer` | 332 |
| `atomicsHelper.js` | `$262.agent` | 112 |
| `doneprintHandle.js` | `print()` | 5,624（全部 async） |
| `sm/non262-Math-shell.js` | `print()` | 15 |

### 6c. 异步完成机制

- `$DONE` 使用：**5,459** 个测试文件（含 5,239 个带 `async` flag 的）。
- `asyncTest()` helper：**392** 个测试文件。
- 测试体直接调用 `print()`：**0**（确认：异步测试通过 `$DONE` 信号，从不直接 `print`；`print` 仅由 `harness/doneprintHandle.js` 间接调用）。
- 带 `async` flag 但无 `$DONE`/`asyncTest` 的文件：**0**（所有异步测试都有完成路径）。

### 6d. 宿主依赖并集

| 指标 | 文件数 |
|---|---|
| 直接非 `global` `$262` 用户 | 497 |
| 通过 includes 间接依赖 | 511 |
| **并集（任一宿主依赖）** | **876** |
| 交集（直接 + 间接） | 132 |

### 6e. 其他宿主/环境相关

- `CanBlockIsTrue` flag：7 个文件；`CanBlockIsFalse`：2 个文件（agent `[[CanBlock]]` 相关）。
- `SharedArrayBuffer` feature：467 个文件。
- `Atomics` feature：386 个文件。

---

## 7. Intl 域（`test/intl402/`）单列

**总计 3,413 个测试文件**。

| 对象 | 文件数 | 占 Intl 比 |
|---|---|---|
| Temporal | 2,058 | 60.3% |
| NumberFormat | 251 | 7.4% |
| DateTimeFormat | 246 | 7.2% |
| Locale | 191 | 5.6% |
| ListFormat | 81 | 2.4% |
| DurationFormat | 110 | 3.2% |
| RelativeTimeFormat | 80 | 2.3% |
| Segmenter | 79 | 2.3% |
| Collator | 65 | 1.9% |
| Intl（命名空间） | 66 | 1.9% |
| DisplayNames | 57 | 1.7% |
| PluralRules | 53 | 1.6% |
| 其他（Date/BigInt/String/…） | 46 | 1.3% |

- `intl402` 中使用 `$262` 的文件：11 个。
- negative 测试：见 JSON `intl402.negative_total`。
- `locale` 标签文件：见 JSON `intl402.locale_tagged_files`。

> **注意**：Intl 域的 3,413 个文件中 2,058（60.3%）是 Temporal，与 language/built-ins 的 Temporal 6,766 测试重叠（Temporal 同时在 built-ins 与 intl402 下有测试）。

---

## 8. Modules 域（`test/language/module-code/`）单列

| 指标 | 文件数 |
|---|---|
| `module-code` 测试文件 | 599 |
| `module-code` fixture | 156 |
| 顶层文件（非子目录） | 367 |
| `top-level-await` 子目录 | 287 |
| `namespace` 子目录 | 46 |
| `import-attributes` 子目录 | 17 |
| `source-phase-import` 子目录 | 8 |
| `ambiguous-export-bindings` | 30 |
| `import.meta`（文件名含） | 见 JSON |
| 套件级 `module` flag 文件 | 843 |
| `top-level-await` feature tag | 277 |
| `dynamic-import` feature tag | 1,011 |

**Module flag 的分布**：843 个 `module` flag 文件分布在 `language`(817) + `staging`(13) + `built-ins`(13)；其中 599 在 `module-code` 目录，其余 244 散布在 expressions/statements/import 等目录。

---

## 9. 与既有 5,451 清单的差集

**既有清单**：`baojs/crates/harness/data/test262-smoke.json`（5,451 条路径，全部在 `test/language/`，revision 一致）。

| 维度 | 既有清单 | 全量语料 | 差集 |
|---|---|---|---|
| 文件数 | 5,451 | 53,832 | **+48,381** |
| 顶层目录覆盖 | 仅 `test/language` | 6 个目录 | 5 个目录完全缺失 |
| `test/language` 覆盖率 | 5,451 / 23,832 | 22.9% | 18,381 个 language 文件未纳入 |
| `test/built-ins` | 0 | 23,897 | **完全未覆盖** |
| `test/intl402` | 0 | 3,413 | **完全未覆盖** |
| `test/staging` | 0 | 1,487 | **完全未覆盖** |
| `test/annexB` | 0 | 1,086 | **完全未覆盖** |
| `test/harness` 自测 | 0 | 117 | **完全未覆盖** |
| parse negative | 4,250 | 4,680 | 430 条 parse-neg 未纳入 |
| runtime negative | 0 | 40 | 全部缺失 |
| resolution negative | 0 | 34 | 全部缺失 |
| positive 候选 | 1,201 | ~49,078（非 negative） | 扩大 ~41× |

**`test/language/` 内未被清单覆盖的二级目录**：
- `test/language/module-code/`（599，模块完全未表示）
- `test/language/eval-code/`（347）
- `test/language/export/`（3）
- `test/language/destructuring/`（19）
- `test/language/source-text/`（1）
- `test/language/statementList/`（80）

**结论**：既有 5,451 清单是 `test/language` 的保守子集（22.9%），且**完全不覆盖** built-ins / intl402 / staging / annexB / harness 自测 / module-code / eval-code / export。作为回归门继续有效，但**不能作为验收分母**（用户裁决 2026-12-12 已降级为回归门）。

---

## 10. 分母候选口径建议（终值留用户裁决）

**无 denominator 被决定**。下列为从 primitive 集合计算出的候选组合，供裁决。

### Primitive 集合大小

| 集合 | 大小 | 定义 |
|---|---|---|
| all_test_files | 53,832 | `test/**/*.js` excl. `_FIXTURE*` |
| intl402 | 3,413 | ECMA-402 Intl |
| staging | 1,487 | Stage 3+ 提案（含 1,406 条 SM 源） |
| annexB | 1,086 | Annex B 遗留 Web 兼容 |
| test_harness_dir | 117 | harness 自测 |
| module_flag | 843 | `flags:[module]` |
| async_flag | 5,624 | `flags:[async]` |
| raw_flag | 32 | `flags:[raw]` |
| uses_262_non_global | 497 | body 引用 `$262.<prop>`（prop ≠ global） |
| uses_DONE | 5,459 | 使用 `$DONE` 完成信号 |
| negative_any | 4,754 | 任意 negative 测试 |
| feature_temporal | 6,766 | 带 `Temporal` feature |
| uses_262_agent | 112 | 使用 `$262.agent` |
| uses_262_createRealm | 284 | 使用 `$262.createRealm` |
| includes_detachArrayBuffer_js | 332 | include `detachArrayBuffer.js` |
| includes_atomicsHelper_or_testAtomics | 164 | include atomics helper |

### 候选组合

| 候选 | 文件数 | 口径 |
|---|---|---|
| A_all | 53,832 | 全量测试文件（含 intl402/staging/annexB/harness 自测） |
| B_minus_intl402 | 50,419 | 排除 ECMA-402 |
| C_minus_intl402_staging | 48,932 | 排除 ECMA-402 + 提案 |
| D_minus_intl402_staging_annexB | 47,846 | 排除 ECMA-402 + 提案 + Annex B |
| E_core (minus intl402/staging/annexB/harness-dir) | 47,729 | language + built-ins |
| F_core_minus_module | 46,899 | 排除 ES 模块测试 |
| G_core_minus_async | 42,162 | 排除异步测试 |
| H_core_minus_module_async | 41,432 | 同步脚本测试 |
| I_core_minus_module_async_host_hard | 40,845 | 排除不可实现宿主依赖 |
| J_core_minus_module_async_host_hard_negative | 36,357 | 正向同步可实现核心 |
| K_core_minus_host_hard_only | 47,078 | 保留模块/异步，仅排宿主依赖 |
| L_language_only | 23,832 | 仅 language |
| M_builtins_only | 23,897 | 仅 built-ins |
| O_core_minus_temporal | 43,095 | 排除最大单 feature |
| P_core_minus_module_async_host_hard_temporal | 36,211 | 最严格核心 |

### host_hard 定义

`uses_262_agent` ∪ `uses_262_createRealm` ∪ `uses_262_gc` ∪ `uses_262_AbstractModuleSource` ∪ `uses_262_detachArrayBuffer` ∪ `includes_detachArrayBuffer_js` ∪ `includes_atomicsHelper_or_testAtomics` = **651 个文件**。

### 关键观察

1. **既有清单仅覆盖 10.1%**（5,451 / 53,832），且仅 `test/language`。
2. **built-ins 完全未覆盖**（23,897，44.4%）。
3. **模块完全未覆盖**（843 个 `module` flag + 599 个 `module-code` 目录）。
4. **宿主依赖有界**：仅 876 个文件（1.6%）需要非 `global` 的 `$262` API 或间接宿主支撑。
5. **异步面显著但可追踪**：5,624 个文件（10.4%），全部使用 `$DONE` 协议。
6. **负例以 parse 为主**：98.4% 的 negative 是 parse 阶段，纯语法验证，不需运行时。
7. **Temporal 是最大单 feature**：6,766 个文件（12.6%）。
8. **15,015 个文件无 features 且无 flags** —— 纯基线 ES 规范用例。

---

## 附：Harness 自测目录（`test/harness/`）

117 个测试文件，测试 `assert.js` / `sta.js` / `compareArray.js` / `propertyHelper.js` 等支撑文件自身。`includes` 主要引用 `compareArray.js`、`propertyHelper.js` 等。是否纳入验收分母由用户裁决（它们是 test262 官方套件的一部分，但测试的是测试工具而非引擎）。

---

## 交付物

| 产物 | 路径 |
|---|---|
| 本报告 | `/home/putao/code/rust/baojs/docs/test262-full-corpus-inventory.md` |
| 盘点脚本（v2，已修正分类） | `/tmp/t262_inventory/inventory_v2.py` |
| 原始数据 JSON | `/tmp/t262_inventory/inventory_v2.json` |
| v1 脚本（已废弃，分类有误） | `/tmp/t262_inventory/inventory.py` |

> v1 误将 `test/harness/*.js` 排除出测试文件集合；v2 已修正（53,832 vs 53,715）。所有本报告数字来自 v2。

---

## 11. 补充盘点（2026-12-19，PRD-REQ-BAOJS-014 AC03；ES2020 范围切分）

按 `features:` 标签对 `test/built-ins` 做一次探索性统计。统计只判断 front-matter 是否命中候选标签集合，不判断单条用例实际属于哪个规范版次，也不改变验收范围。

| 类别 | 文件数 | 说明 |
|---|---|---|
| `test/built-ins` 测试文件总数 | 23,897 | v2 盘点同口径 |
| 未命中候选标签 | **15,710** | 其中 10,017 无 feature tag；无标签不等于属于 ES2020 |
| 命中候选标签 | 8,187 | Temporal 4,634、resizable-arraybuffer 461、iterator-helpers 412、explicit-resource-management 240、regexp-v-flag 187、set-methods 186、regexp-modifiers 147、change-array-by-copy 137、array-find-from-last 109、Atomics.waitAsync 101、Array.fromAsync 95 … |

`test/intl402` 固定清单 `baojs/crates/harness/data/test262-intl402-es2020.json` 含 1,245 条，来源为原 intl402 清单排除 Temporal 与 DurationFormat 路径。基线实测（`bao/.claude/baojs-test262-intl402-es2020.jsonl`，2026-12-18）：pass 437 / fail 421 / unsupported(host-environment) 154 / unsupported(engine-surface) 233。非 pass 808 条中有 180 条的路径或标签命中 Temporal、DurationFormat、Intl.Era-monthcode 等候选出域标记，其余 628 条仅作待归因统计，不据此判定其全部属于 ES2020 或反推整份清单范围。

**分母尚未确定。** 上表仅为按候选标签集合进行的探索性统计，不是逐案版次判定。无标签不代表一定属于 ES2020；例如 `stable-typedarray-sort` 是 ES2019 特性，不应被本次候选规则排除。1,245 条 Intl 清单也不是严格版次切片；对非 pass 项的标签筛查不能推出整份清单的范围。上述数字不用于排除用例、计算验收通过率或替代 5,451 条 smoke 回归门。

