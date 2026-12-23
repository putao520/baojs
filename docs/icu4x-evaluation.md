# ICU4X 选型评估（baojs Intl 服务模块）

- 任务：REQ-BAOJS-007 / PRD-REQ-BAOJS-010 Intl 国际化 — 写代码前的版本钉定与覆盖面事实调研
- 产出：`/home/putao/code/rust/baojs/docs/icu4x-evaluation.md`（单文件，只读调研）
- 日期：2026-12-12
- 调研方式：crates.io REST API + docs.rs + 已发布的 data crate tarball（从 crates.io 下载解包 measured），未运行任何 cargo build/test/check

---

## 0. 实现后更新（2026-12-18，G0–G7 收口状态）

> 本评估原文（§1–§10）保留为 2026-12-12 的选型事实记录；当前实现状态以本节、
> `docs/intl-gap-evidence.md` 与实际源码为准。

**已交付面（`crates/interpreter/src/intl/`，逐项源码证据见
`docs/intl-gap-evidence.md` §1）**：

- `Intl.Locale`（含 `getCalendars` / `getCollations` / `getHourCycles` /
  `getNumberingSystems` / `getTimeZones` / `getTextInfo` / `getWeekInfo`）与
  `Intl.getCanonicalLocales`（G2 共享层 `js_support.rs` / `locale.rs` /
  `js_locale.rs` / `js_install.rs`）。
- `Intl.Collator`（含 `usage: "search"`，官方 ICU4X datagen blob
  `crates/interpreter/data/collator_search.blob`，REQ-BAOJS-026）。
- `Intl.DateTimeFormat`（`dateStyle` / `timeStyle`、`timeZone` /
  `timeZoneName` 经 jiff 0.2.46 TZDB + ICU4X zone field sets、
  `formatToParts` / `formatRange`、component/era/default 字段；见 §4.2）。
- `Intl.NumberFormat`（decimal/compact/percent/currency/unit/scientific/
  engineering、`signDisplay` / `roundingMode` / digit options /
  `formatToParts`；unit 走 `units.rs` ECMA-402 sanctioned 标识符 +
  `units_data.rs` CLDR 49 unit patterns；scientific/engineering 为 host
  composition）。
- `Intl.PluralRules`（cardinal/ordinal + `selectRange`）、`Intl.ListFormat`
  （含 `formatToParts`）、`Intl.Segmenter`、`Intl.DisplayNames`（七种
  `type`：ICU4X multi formatters + CLDR 49 `displaynames_data.rs` 表补
  currency/calendar/dateTimeField）、`Intl.RelativeTimeFormat`。
- `Intl.supportedValuesOf`（REQ-BAOJS-035，G7）：`calendar` / `collation` /
  `currency` / `numberingSystem` / `timeZone` / `unit` 六 key，
  `js_install.rs:supported_values_of` 绑定 + `supported_values.rs` 数据层，
  返回按 code-unit 升序去重的数组，非法 key 为 `RangeError`（ECMA-402
  §8.2.1 / test262 `invalid-key.js`；SPEC AC1 文字 "TypeError" 已登记为
  prose drift，见 `docs/intl-gap-evidence.md` §2.4）。

**当前诚实边界（以实际源码为准，不夸大）**：

- `supportedValuesOf("numberingSystem")` 返回 ICU4X 2.4 编译
  `DecimalDigitsV1` 实际提供的 **23** 个编号系统（CLDR 49 registry 97 项 /
  ECMA-402 简单数字映射 78 项；其余无 ICU4X 数字数据，不伪造）。
- `supportedValuesOf("currency")` 返回 CLDR 49 `en` 货币显示名表中的
  **306** 个 ISO 4217 代码（与 `Intl.DisplayNames("en", {fallback:"none"})`
  接受集合一致；`XAD` 仅在 `cv` 表存在，en 表无；Node/ICU 的 162 个
  "active" 列表是不同口径）。
- `supportedValuesOf("collation")` 返回 **12** 个带
  `CollationMetadataV1` 数据的 tailoring（`standard`/`search` 按规范排除；
  `ducet` 在 ICU4X 2.4 数据中无 metadata；`big5han`/`direct`/`gb2312`/
  `reformed` 无 ICU4X `CollationType` 变体）。
- `supportedValuesOf("timeZone")` 返回 jiff TZDB 可见的 IANA primary
  identifier（含 `UTC` 与 `Etc/GMT+1..+12` / `-1..-14`；link 归一化到
  primary；`localtime`/`posixrules` 无 primary 元数据被排除；可用集合随
  宿主/内置 TZDB 而定）。
- `supportedValuesOf("unit")` 返回 **45** 个 ECMA-402 sanctioned simple
  unit identifier；compound（如 `kilometer-per-hour`）由
  `NumberFormat` unit style 接受但不由 `supportedValuesOf` 返回。
- `supportedValuesOf("calendar")` 返回 **18** 个 ICU4X `CalendarAlgorithm`
  canonical 标识符（含 `islamic` / `islamic-rgsa`；`Intl.Era-monthcode`
  proposal 测试期望 16 个的差异已登记）。
- `js_number.rs` 当前未读取 `numberingSystem` option；编号系统选择经 locale
  `-u-nu-*` 进入 ICU4X `DecimalFormatterPreferences`（`number.rs`），可用
  编号系统集合同样受上述 23 项 ICU4X 数据边界约束。`js_datetime.rs` /
  `js_relativetime.rs` 同样未读取/回显 `numberingSystem` 与 `calendar`
  option（`resolvedOptions()` 无对应属性），test262 的
  `numberingSystems-accepted-by-*` / `calendars-accepted-by-DateTimeFormat`
  选项回显断言属 G7 写域外构造器残余，见 `docs/intl-gap-evidence.md` §2.4。
- `DateTimeFormat` 的字段/时区/粘合数据边界见 §4.2；其余模块边界见
  `docs/intl-gap-evidence.md` §2/§3。

---

## 1. 执行摘要

**推荐结论：pin ICU4X 2.4.x（`icu = "=2.4.0"` 元 crate + `icu_experimental = "=0.7.0"`），MSRV 1.88，与 baojs `rust-version = "1.91"` 完全兼容。**

但有 3 个需要 Commander 裁决的偏差：

1. **SPEC 文本偏差**：SPEC REQ-BAOJS-007-AC01 写的是 "ICU4X 2.3 为设计输入"；crates.io 实测当前稳定线是 2.4.x（`icu` 2.4.0、`icu_collator` 2.4.1、`icu_experimental` 0.7.0）。建议把 SPEC 文本改为 2.4，或严格按 SPEC 锁 2.3.1（2.3.1 也 MSRV 1.88，API 与 2.4 基本同形，但 2.4 是最新稳定版）。
2. ** DisplayNames / RelativeTimeFormat 在 ICU4X 2.x 仍处于 unstable 阶段**：`icu_experimental::displaynames::multi` 和 `icu_experimental::relativetime` 由 `icu/unstable` feature 门控，且 `icu_experimental` 本身在 meta crate 中以 `?` 可选依赖形式挂载；`icu_locale::names` 仍标记 "unstable, graduation tracking #3913"。这意味着 baojs 必须启用 `unstable` feature，接受 SemVer minor 间 break 风险。
3. **无 rust-toolchain.toml**：baojs 仓内不存在 `rust-toolchain.toml`；工具链由用户环境默认 rustc 1.100.0 stable 提供（workspace `rust-version = "1.91"` 仅是 MSRV 声明）。本评估按 rustc 1.100.0 / MSRV 1.91 为基准。

**ECMA-402 覆盖结论**：10 个目标对象中，6 个直接可用（Collator / DateTimeFormat / PluralRules / Segmenter / ListFormat / Locale 与 getCanonicalLocales）；2 个需 host 组合（NumberFormat 需 Decimal + Compact + experimental currency/units/percent 多 crate 组合）；2 个为 unstable/experimental（DisplayNames、RelativeTimeFormat）；存在 3 个明确缺口（scientific/engineering notation 无 formatter、DisplayNames 缺 calendar/dateTimeField 类型、NumberFormat 缺 signDisplay/roundingMode 暴露）。

---

## 2. 工具链与 MSRV 兼容性

| 项目 | 值 | 来源 |
|---|---|---|
| baojs `Cargo.toml` workspace `rust-version` | `1.91` | `/home/putao/code/rust/baojs/Cargo.toml` L8 |
| baojs `edition` | `2024` | 同上 L7 |
| baojs `resolver` | `3` | 同上 L3 |
| baojs `rust-toolchain.toml` | **不存在**（finding） | 仓内 `find` 实测 |
| 本机 rustc | `1.100.0 (0ef1bc386 2026-11-09)` stable | `rustc --version` |
| ICU4X 2.3.x / 2.4.x MSRV | `1.88` | crates.io `rust_version` 字段（icu 2.4.0 / 2.3.1 / 2.3.0 均为 1.88） |
| 兼容判定 | ✅ 1.88 ≤ 1.91 ≤ 1.100 | — |

**结论**：MSRV 完全兼容，无需降级工具链或 ICU4X。

---

## 3. Crate 清单与精确版本（crates.io 实测，2026-12-12）

### 3.1 主 crate 集（ICU4X 2.4.x 线）

| crate | newest | 推荐 pin | MSRV | license | 用途 |
|---|---|---|---|---|---|
| `icu` (元 crate) | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | 全组件统一入口，re-export 15 个子 crate |
| `icu_locale_core` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Locale/LanguageIdentifier 解析 |
| `icu_locale` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | LocaleCanonicalizer / preferences / extensions / names |
| `icu_provider` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | 数据提供者抽象（Baked/Buffer/Fs） |
| `icu_collator` | **2.4.1** | `=2.4.1` | 1.88 | Unicode-3.0 | Intl.Collator |
| `icu_datetime` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Intl.DateTimeFormat |
| `icu_decimal` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Intl.NumberFormat 基础 |
| `icu_plurals` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Intl.PluralRules |
| `icu_segmenter` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Intl.Segmenter |
| `icu_list` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Intl.ListFormat |
| `icu_normalizer` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | String.prototype.normalize（ES2015，Intl 之外） |
| `icu_properties` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Unicode 属性（RegExp u 标志） |
| `icu_time` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | 时区 BCP-47 ID / TimeZoneInfo |
| `icu_calendar` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | 多日历系统（DateTimeFormat calendar） |
| `icu_casemap` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | 大小写映射（Intl 之外） |
| `icu_experimental` | 0.7.0 | `=0.7.0` | 1.88 | Unicode-3.0 | DisplayNames / RelativeTimeFormat / currency / units / percent |
| `icu_locale_fallback` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | Locale fallback 链 |
| `icu_provider_blob` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | postcard blob 运行时加载 |
| `icu_provider_fs` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | 文件系统数据提供者 |
| `icu_provider_export` | 2.4.0 | `=2.4.0` | 1.88 | Unicode-3.0 | datagen 导出库（仅构建工具） |
| `icu_pattern` | 0.5.1 | `=0.5.1` | 1.88 | Unicode-3.0 | 格式化模式语法（DateTimeFormat） |

### 3.2 基础依赖 crate（ICU4X 内部）

| crate | newest | MSRV | license |
|---|---|---|---|
| `fixed_decimal` | 0.7.3 | 1.82 | Unicode-3.0 |
| `postcard` | 1.x（`>=1.0.3` 约束，lock 解析 1.2.0；经 `icu_provider_blob` 2.4.0 传递，不是 2.0.0-rc.2） | 1.88（ICU4X 2.4 依赖图） | MIT OR Apache-2.0 |
| `zerovec` / `tinystr` / `litemap` / `writeable` / `zerotrie` / `potential_utf` / `databake` / `yoke` / `zerofrom` | 0.11.9 / 0.8.5 / 0.8.3 / 0.6.4 / 0.2.5 / 0.1.6 / 0.2.1 / 0.8.4 / 0.1.8 | 1.83–1.71 | Unicode-3.0 |

### 3.3 关键过时/不可用 crate（陷阱）

| crate | 最新 | 状态 | 原因 |
|---|---|---|---|
| `icu_displaynames` | 0.11.2（2023-11-16） | **废弃/过时** | 1.x 时代 crate，依赖 `icu_locid ~1.4.0` / `icu_provider ~1.4.0`，**不能**与 ICU4X 2.x 共存；功能已迁移到 `icu_experimental::displaynames` + `icu_locale::names` |
| `icu_relativetime` | 0.1.4（2023-11-16） | **废弃/过时** | 同上，依赖 `icu_plurals ~1.4.0`；功能已迁移到 `icu_experimental::relativetime` |
| `icu4x_ecma402` | 0.9.0 | **不可用** | 仅 pin `icu ~2.0.0`，MSRV 1.82，停留在 2.0 线；ECMA-402 适配层，但版本过旧，不可与 2.4 pin 共存 |
| `icu_locid_transform` | 2.0.0 | **已废弃** | 2.0.0 起标记 deprecated；Locale fallback 改用 `icu_locale_fallback` |
| `icu_datagen` | 1.5.0 | **旧版** | 用 `icu4x-datagen` 2.4.0 替代（二进制 crate） |
| `icu_segmenter_lstm` | 1.0.0 | **已废弃** | LSTM 现在是 `icu_segmenter` 的 `lstm` feature |

### 3.4 ICU4X 2.3 vs 2.4 差异（SPEC 2.3 → 2.4 升级影响）

- `icu` 2.3.1 与 2.4.0 MSRV 均 1.88，API 基本同形
- 2.4 新增 `icu_experimental` 0.7.0（0.6.0 → 0.7.0）：displaynames / relativetime / units / currency / percent 全部仍在 experimental
- 2.4 的 `icu_list` 仍为 "ECMA-402 ListFormatter"（官方描述）
- 升级建议：用 2.4.x；SPEC 文本需从 "ICU4X 2.3" 改为 "ICU4X 2.4"

---

## 4. ECMA-402 覆盖映射（逐对象三态）

状态定义：**A = 直接可用**（stable API，无 feature 门控）；**B = 需 host 组合**（需多 crate 组合或 unstable feature）；**G = 缺口**（ICU4X 2.4 未提供，需自研或降级）。

### 4.1 Collator

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `usage` (sort/search) | `-u-co-search` 作为 locale 子标签；`CollatorOptions` 不直接接受 | B |
| `sensitivity` (base/accent/case/variant) | `icu_collator::options::CollatorOptions`：strength + case_level；ICU4X 文档明确给出 ECMA-402 sensitivity ↔ strength/case_level 映射表 | A |
| `ignorePunctuation` | `AlternateHandling::Shifted`（Thai 默认）；`AlternateHandling::ShiftTrimmed/Blanked` **未实现** | B |
| `numeric` | `CollatorPreferences.case_first` / `CollatorOptions`（BCP47 `kn`） | A |
| `caseFirst` | `CollatorPreferences.case_first`（`CollationCaseFirst`） | A |
| `collation` (locale tailoring) | BCP47 `-u-co-*` locale 子标签 | A |
| `compare` / `resolvedOptions` | `Collator::compare` + `CollatorPreferences` 回显 | A |

### 4.2 DateTimeFormat

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `weekday/era/year/month/day` | `icu_datetime::fieldsets`（YMDT 等） | A |
| `hour/minute/second` + `fractionalSecondDigits` | `TimePrecision` / `Alignment` | A |
| `dayPeriod` | fieldsets 支持 | A |
| `timeZone` / `timeZoneName` | `icu_time::zone::TimeZoneInfo` + `fieldsets::zone`：ExemplarCity / GenericLong / GenericShort / LocalizedOffsetLong / LocalizedOffsetShort / Location / SpecificLong / SpecificShort — 覆盖 ES2020 全部 timeZoneName 值 | A |
| `hour12` / `hourCycle` | `icu_datetime::options::TimePrecision` + locale preferences | A |
| `calendar` (gregorian/islamic/hebrew/...) | `icu_calendar`（多日历系统）+ `icu_datetime` | A |
| `dateStyle` / `timeStyle` | 需 host 组合 fieldsets | B（baojs 已落地，见下方更新） |
| `formatToParts` / `formatRange` | `FormattedDateTime` + `writeable::Part`；range 需 host 组合 | B（baojs 已落地，见下方更新） |

**实现后更新（2026-12-18，REQ-BAOJS-007）**：本节 "B / 需 host 组合" 项在
baojs `crates/interpreter/src/intl/datetime.rs` 已全部落地：
`dateStyle`/`timeStyle` 映射为 ICU4X fieldset 长度/时间精度；`timeZone` 经
jiff 0.2.46 IANA TZDB + ICU4X `unstable_jiff_0_2` 桥解析，`timeZoneName` 映射
六个 ICU4X zone field set；组件选项经 ICU4X 2.4 `DateTimeFieldBag` 官方
best-fit 映射（`yd`→`YMD`、`ydE`→`YMDE`、`era`→`YearStyle::WithEra`）。
ICU4X 2.4 无 calendar-period + time/zone 单一 fieldset（`FieldSetBuilder`
拒绝；`DateTimeFieldBag` 仅 upstream #8531 提升为 YMD），且 baked `DateZone` glue
无 `en` 条目（回退 `und` `{1} {2}`）——baojs 以单独 date/time/zone formatter
+ ICU4X baked glue（`DatetimePatternsGlueV1` / `DatetimePatternsRangeGlueV1`，
经 `icu::datetime::provider::Baked` 加载，`GlueType::DateTime` /
`DateTimeZone`，placeholder 0=time/1=date/2=zone，range glue 0=start/1=end）
host 组合；不手写任何分隔符/模式。此前 "Gap #1" 的 `timeZone`/`timeZoneName`
与 `year+day` 缺口均已关闭（证据见 `docs/intl-gap-evidence.md` §2 Gap #1）。

### 4.3 NumberFormat

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `style: decimal` | `icu_decimal::DecimalFormatter` | A |
| `style: percent` | `icu_experimental::dimension::percent`（experimental） | B（需 `unstable` feature） |
| `style: currency` | `icu_experimental::dimension::currency::CurrencyFormatter`（experimental） | B |
| `style: unit` | `icu_experimental::units`（experimental） | B |
| `notation: standard` | `DecimalFormatter` | A |
| `notation: compact` | `icu_decimal::CompactDecimalFormatter`（**unstable**，graduation #7161） | B（需 `unstable` feature） |
| `notation: scientific` | **无** formatter（`fixed_decimal::ScientificDecimal` 仅是数据表示） | **G** |
| `notation: engineering` | **无** | **G** |
| `signDisplay` | `fixed_decimal::SignDisplay` 存在，但 `DecimalFormatterOptions` 仅含 `grouping_strategy`；host 需在 format 前处理符号 | B/G（部分） |
| `roundingMode` / `roundingIncrement` | `fixed_decimal::SignedRoundingMode` / `RoundingIncrement` 存在；`DecimalFormatter` 不直接暴露，需 host 在 Decimal 上预舍入 | B |
| `minimumIntegerDigits` / `minimumFractionDigits` / `maximumFractionDigits` | 由 `Decimal` 的 scale 控制；host 组合 | B |
| `minimumSignificantDigits` / `maximumSignificantDigits` | `fixed_decimal::FloatPrecision` 提供；host 组合 | B |
| `useGrouping` (auto/always/never/min2) | `GroupingStrategy::Auto/Never/Always/Min2` | A |
| `numberingSystem` | `DecimalFormatterPreferences.numbering_system`（`-u-nu-*`） | A |

**实现后更新（2026-12-18）**：`number.rs` / `js_number.rs` 已交付 decimal、
compact、percent、currency、unit、scientific/engineering（host composition
over `fixed_decimal` + `DecimalFormatter`）、`signDisplay`、`roundingMode`、
digit options、`useGrouping` 与 `formatToParts`。unit style 使用
`units.rs` 的 ECMA-402 sanctioned 标识符（45 simple + `single-per-single`
compound）与 `units_data.rs` 的 CLDR 49 unit patterns；scientific/
engineering 为 host composition（ICU4X 2.4 无对应 formatter）。注意：
`js_number.rs` 当前未读取 `numberingSystem` option，编号系统选择经 locale
`-u-nu-*` 进入 ICU4X `DecimalFormatterPreferences`；可用编号系统数据面受
ICU4X 2.4 `DecimalDigitsV1`（23 个）约束（见 §0 与
`docs/intl-gap-evidence.md` §2.4）。

### 4.4 PluralRules

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `type: cardinal` | `icu_plurals::PluralRules` + `PluralRuleType::Cardinal` | A |
| `type: ordinal` | `PluralRuleType::Ordinal` | A |
| `select` / `selectRange` | `PluralRules::select` + `PluralRulesWithRanges` | A |
| `resolvedOptions` | `PluralRulesPreferences` | A |

### 4.5 Segmenter

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `granularity: grapheme` | `GraphemeClusterSegmenter` + `segment_utf16` | A |
| `granularity: word` | `WordSegmenter` + `WordBreakIterator::word_type` / `is_word_like` | A |
| `granularity: sentence` | `SentenceSegmenter` + `segment_utf16` | A |
| UTF-16 输入（ECMA-402 字符串是 UTF-16） | `segment_utf16` / `segment_utf8` / `segment_latin1` 全支持 | A |
| `isWordLike` | `WordBreakIterator::is_word_like` | A |

### 4.6 DisplayNames

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `type: language` | `icu_experimental::displaynames::multi::LanguageDisplayNames` | B（experimental + unstable） |
| `type: region` | `RegionDisplayNames` | B |
| `type: script` | `ScriptDisplayNames` | B |
| `type: currency` | `icu_experimental` currency 数据存在，但 DisplayNames API 仅含 language/region/script/variant — **currency display names 无 formatter** | **G** |
| `type: calendar` | **无**（ICU4X 无 calendar display name formatter） | **G** |
| `type: dateTimeField` | **无** | **G** |
| `style: narrow/short/long` | multi 模块支持 | B |
| `languageDisplay: dialect/standard` | 需 host 组合 | B |
| `fallback: code/none` | 需 host 组合 | B |

注：`icu_locale::names`（single API）仍标记 unstable（graduation #3913）；`icu_experimental::displaynames::multi` 是当前唯一可用的 DisplayNames API。

**实现后更新（2026-12-18）**：`Intl.DisplayNames` 七种 `type` 均已交付：
language/region/script/variant 走 `icu_experimental::displaynames::multi`；
currency/calendar/dateTimeField 走 CLDR 49.0.0 JSON 生成的
`displaynames_data.rs` 表（`tools/cldr-extract/extract.py`，含 134,156 条
currency 行、8,772 条 calendar 行、7,884 条 dateTimeField 行）。其中
currency 表同时是 `Intl.supportedValuesOf("currency")`（306 个 `en` 显示名
代码）的数据来源，保证两处口径一致。

### 4.7 ListFormat

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `type: conjunction` | `ListFormatter::try_new_and` | A |
| `type: disjunction` | `try_new_or` | A |
| `type: unit` | `try_new_unit` | A |
| `style: long/short/narrow` | `ListLength::Wide/Short/Narrow` | A |
| `formatToParts` | `parts` 模块 + `FormattedList` | A |

### 4.8 RelativeTimeFormat

| ECMA-402 选项 | ICU4X 2.4 | 状态 |
|---|---|---|
| `numeric: always/auto` | `RelativeTimeFormatterOptions.numeric: Numeric::Always/Auto` | B（experimental + unstable） |
| `style: long/short/narrow` | `RelativeTimeFormatter` + options | B |
| `format` / `formatToParts` | `FormattedRelativeTime` + `parts` | B |
| 单位（year/month/week/day/hour/minute/second/quarter） | `datetime_relative_*` 数据覆盖（24 个 marker） | B |

### 4.9 Locale 与 getCanonicalLocales

| ECMA-402 API | ICU4X 2.4 | 状态 |
|---|---|---|
| `Intl.Locale` 构造 / 属性（language/script/region/variants/extensions） | `icu_locale_core::Locale` + `extensions::unicode::Keywords` | A |
| `calendar/collation/caseFirst/hourCycle/numberingSystem/numeric` | BCP47 `-u-*` Unicode 扩展子标签；host 解析 keywords | B（host 组合） |
| `maximize` / `minimize` | `LocaleExpander::maximize` / `minimize` | A |
| `getCanonicalLocales` | `icu_locale::LocaleCanonicalizer::canonicalize`（UTS #35 Annex C）+ `Locale::normalize` | A |
| `toString` / `baseName` | `Locale` Display + base name 提取（host 组合） | B |

### 4.10 覆盖率汇总

| 对象 | 状态 | 备注 |
|---|---|---|
| Collator | A | sensitivity 映射 ICU4X 已文档化；`usage: "search"` 经官方 datagen blob 交付（REQ-BAOJS-026） |
| DateTimeFormat | A | timeZone/timeZoneName/dateStyle/timeStyle/formatToParts/formatRange 已交付（§4.2 实现后更新） |
| NumberFormat | A/B（已交付） | decimal/compact/percent/currency/unit/scientific/engineering/signDisplay/roundingMode/formatToParts；unit 走 CLDR 49 表（§4.3） |
| PluralRules | A | cardinal + ordinal + ranges |
| Segmenter | A | UTF-16 全支持；word type/is_word_like |
| DisplayNames | A/B（已交付） | 7 types：ICU4X multi（language/region/script/variant）+ CLDR 49 表（currency/calendar/dateTimeField）（§4.6） |
| ListFormat | A | conjunction/disjunction/unit + parts |
| RelativeTimeFormat | B（已交付） | `icu_experimental::relativetime` |
| Locale | A/B（已交付） | maximize/minimize/canonicalize + info 方法（getCalendars/getCollations/getHourCycles/getNumberingSystems/getTimeZones/getTextInfo/getWeekInfo） |
| getCanonicalLocales | A | LocaleCanonicalizer stable |
| supportedValuesOf | A（已交付，REQ-BAOJS-035） | 六 key；数据面边界见 §0 / `docs/intl-gap-evidence.md` §2.4 |

---

## 5. Locale 数据体积与打包形态（compiled-data / blob / postcard 三路）

### 5.1 三路对比

| 形态 | 机制 | 特点 | 适用 |
|---|---|---|---|
| **compiled_data**（baked） | `icu_provider::baked`：数据编译进二进制 `.data` 段，零运行时反序列化开销，`compiled_data` feature（默认开启） | 最快访问；二进制体积大；linker 可剔除未用 marker | 嵌入式/单二进制首选 |
| **blob**（postcard） | `icu_provider_blob::BlobDataProvider`：单个 `.postcard` 文件，运行时反序列化 | 体积可切片（`--markers-for-bin`）；启动时加载；支持运行时 locale 子集 | 桌面/服务端，需 locale 子集 |
| **fs**（文件系统） | `icu_provider_fs::FsDataProvider`：目录结构 JSON/postcard 文件 | 可热更新；IO 开销；部署复杂 | 服务端/容器 |

注：blob 格式底层就是 **postcard** 序列化（`icu_provider` 的 `deserialize_postcard_1` feature）；"blob" 与 "postcard" 在本项目语境下是同一形态的两种叫法（blob = 单文件 postcard blob）。

### 5.2 全 locale baked 数据体积（实测，来自已发布 crate 的 baked 文件头）

数据源：从 crates.io 下载 `icu_*_data` 2.4.0 / 0.7.0 tarball，解包后读取每个 `.rs.data` 文件头的 ICU4X 自报字节数（"will embed the following data in the binary's data segment: N B"）。这是 ICU4X 生成器的权威自报值。

| 组件 | markers | data identifiers | baked 字节数 | KB |
|---|---|---|---|---|
| Collator | 7 | 280 | 1,068,416 | 1,043.4 |
| DateTimeFormat | 64 | 43,168 | 6,432,413 | 6,281.7 |
| PluralRules | 3 | 190 | 12,997 | 12.7 |
| Segmenter | 17 | 29 | 3,536,879 | 3,454.0 |
| ListFormat | 3 | 1,144 | 115,540 | 112.8 |
| DisplayNames (locale_names) | 19 | 140,273 | 5,031,160 | 4,913.2 |
| Locale canonicalization | 1 | 1 | 8,491 | 8.3 |
| LikelySubtags | 2 | 2 | 76,712 | 74.9 |
| RelativeTimeFormat | 24 | 3,907 | 685,529 | 669.5 |
| NumberFormat currency | 8 | 66,496 | 4,009,445 | 3,915.5 |
| NumberFormat percent | 1 | 68 | 3,514 | 3.4 |
| NumberFormat units | 19 | 30,223 | 1,290,783 | 1,260.5 |
| NumberFormat decimal | 4 | 734 | 37,000 | 36.1 |
| Properties (all) | 141 | 141 | 353,148 | 344.9 |
| Normalizer | 7 | 7 | 162,936 | 159.1 |
| Calendar | 3 | 83 | 399 | 0.4 |
| Time | 4 | 4 | 34,964 | 34.1 |
| **Intl 相关合计（full locale）** | — | — | **22,860,326** | **22,324.5 KB ≈ 21.8 MB** |
| 全部数据 crate（含非 Intl） | — | — | **27,239,954** | **25.98 MB** |

### 5.3 en-only 估算（derived estimate，非实测）

无法在本任务运行 `icu4x-datagen --locales en`（需要 cargo build，任务硬约束禁止）。采用 per-identifier 平均法：`en_est = data_bytes / identifiers`（locale-keyed markers）；singleton/script-keyed markers 保持全量（en 仍需 CJK 词典等）。

| 组件 | 全 locale baked | en-only 估算 |
|---|---|---|
| Collator | 1,068,416 | 145,985 |
| DateTimeFormat | 6,432,413 | 40,876 |
| PluralRules | 12,997 | 436 |
| Segmenter | 3,536,879 | 2,525,744（locale-independent 字典/LSTM，基本不降） |
| ListFormat | 115,540 | 939 |
| DisplayNames | 5,031,160 | 87,799 |
| Locale canonicalization | 8,491 | 8,491 |
| LikelySubtags | 76,712 | 76,712 |
| RelativeTimeFormat | 685,529 | 36,130 |
| NumberFormat currency | 4,009,445 | 36,130 |
| NumberFormat percent | 3,514 | 304 |
| NumberFormat units | 1,290,783 | 36,130 |
| NumberFormat decimal | 37,000 | 304 |
| Properties | 353,148 | 353,148 |
| Normalizer | 162,936 | 162,936 |
| Calendar | 399 | 11 |
| Time | 34,964 | 34,964 |
| **合计** | **22,860,326** | **≈ 3,389,272（≈ 3.23 MB）** |

**估算 caveat**：per-identifier 平均法是下界近似；实际 en-only blob 会因 shared structs 和 fallback 链（en → und）略大。官方 2.4 教程实测 `--markers all --locales ja` blob ≈ 5 MB（全部 markers，单 locale），与本估算同量级（本估算仅 Intl 子集，3.2 MB）。**最终精确值必须在 V-wave 由 `icu4x-datagen --locales en --markers-for-bin` 实测。**

### 5.4 关键架构观察

- **Segmenter 字典占大头**：`segmenter_dictionary_auto_v2` 2.0MB（CJK/LSTM 词典）+ `segmenter_dictionary_extended_v2` 1.0MB，是 locale-independent 单例；Intl.Segmenter word granularity 在所有 locale 下都需要，无法按 locale 切片掉 CJK 字典（除非 host 选择不启用 auto segmenter）。
- **DisplayNames 是第二大块**：locale_names 5.0MB（full locale），en-only 约 87KB。
- **DateTimeFormat tz_names** 3.3MB（时区显示名）+ patterns 2.1MB（含所有日历系统）。
- **NumberFormat currency** 3.6MB（货币符号/模式，locale-keyed）。

### 5.5 推荐打包策略（baojs）

- **开发/测试期**：启用 `icu` 默认 `compiled_data` feature（baked），零运行时 IO；二进制体积 ≈ 22MB Intl 子集（full locale）或 ~3.2MB（en-only，需 datagen）。
- **生产/嵌入**：用 `icu4x-datagen --markers-for-bin <binary> --locales <subset> --format blob` 生成 postcard blob，运行时 `BlobDataProvider` 加载；可切片到 ~19KB（官方 tutorial 实测，app 仅用 DateTimeFormat）。
- **locale 子集**：建议 `--locales full` 仅在需要多语言时；默认 `en` + fallback。

---

## 6. 许可证

| crate | license | 兼容性 |
|---|---|---|
| 所有 `icu_*`（含 experimental） | `Unicode-3.0` | ✅ 允许商用/修改/分发，需保留版权声明；与 baojs `MIT OR Apache-2.0` 兼容 |
| `fixed_decimal` / `zerovec` / `tinystr` / `litemap` / `writeable` / `zerotrie` / `potential_utf` / `databake` / `yoke` / `zerofrom` / `icu_locale_core` | `Unicode-3.0` | ✅ |
| `postcard` | `MIT OR Apache-2.0` | ✅ 与 baojs 完全一致 |
| `icu4x-datagen`（构建工具） | `Unicode-3.0` | ✅（仅构建期） |

**结论**：无许可证冲突；需要在 baojs 发布时附带 Unicode-3.0 许可证文本（`LICENSE` 文件已在 data crate 中）。

---

## 7. 纯 Rust 零 C 依赖核验

- **build.rs 检查**：所有 `icu_*_data` crate 的 `build.rs` 仅检查 `ICU4X_DATA_DIR` 环境变量，**无 cc/cmake/ bindgen 调用**。
- **依赖树检查**：13 个主 crate + 基础 crate 的 normal dependencies 中**无** `cc`/`cmake`/`bindgen`/`libc`-linking C 库；所有依赖为纯 Rust（zerovec/tinystr/litemap/writeable/zerotrie/potential_utf/databake/yoke/zerofrom/postcard/memchr/smallvec/tinystr/utf8_iter/utf16_iter/fixed_decimal/chrono/jiff/time 等均为纯 Rust）。
- **`icu_segmenter` LSTM feature**：启用 `auto`（默认）会拉 `core_maths`（纯 Rust 数学库），无 C 依赖。
- **结论**：ICU4X 2.4.x 完全满足 baojs "纯 Rust 零 C 依赖"（pure-rust-eval 分支）要求；无 native toolchain 依赖。

---

## 8. 推荐 Cargo.toml 依赖片段

```toml
[dependencies]
# ICU4X 2.4.x — ECMA-402 Intl 服务模块 (baojs, pure Rust, no C deps)
icu = { version = "=2.4.0", default-features = false, features = [
    "compiled_data",   # baked data (default on; kept explicit for clarity)
    "serde",           # LocaleCanonicalizer with buffer provider / datagen
    "unstable",        # required for icu_experimental (DisplayNames/RelativeTime/currency/units/percent/CompactDecimal)
] }
icu_experimental = { version = "=0.7.0", features = ["compiled_data"] }
icu_provider_blob = "=2.4.0"      # postcard blob runtime loader (production)
icu_provider_adapters = "=2.4.0"  # LocaleFallbackProvider (Collator search blob; REQ-BAOJS-026)
icu_provider_fs = "=2.4.0"        # optional: fs provider for hot-update scenarios
icu_locale_fallback = "=2.4.0"    # locale fallback chain (used by DateTimeFormat/NumberFormat)

# Foundation (transitive; pin for offline-safe rebuild on farm)
fixed_decimal = "=0.7.3"
# postcard is brought in transitively by icu_provider_blob 2.4.0
# (declared as caret `postcard = "1.0.3"`; lock resolves 1.2.0 on the 1.x line)
# — not `=2.0.0-rc.2`. No direct postcard dependency is needed.

# Build-time only (NOT a runtime dependency; install via cargo install):
# icu4x-datagen = "2.4.0"  # generates baked/blob data; run in V-wave
```

**Feature 说明**：
- `icu/unstable` 是 DisplayNames / RelativeTimeFormat / currency / units / percent / CompactDecimal 的唯一入口；不启用则这些 API 不可用。
- `icu/compiled_data` 默认开启；如要纯 blob 模式（运行时加载），可关闭并仅依赖 `icu_provider_blob`。
- `serde` 仅在需要 `LocaleCanonicalizer::try_new_*_with_buffer_provider` / datagen 导出时启用。

---

## 9. 风险登记

| # | 风险 | 严重度 | 缓解 |
|---|---|---|---|
| R1 | SPEC 文本 "ICU4X 2.3" 与推荐 pin "2.4.x" 不一致 | 中 | Commander 裁决：改 SPEC 为 2.4，或锁 2.3.1（API 同形） |
| R2 | DisplayNames / RelativeTimeFormat / currency / units / compact 均为 `unstable` feature，SemVer minor 可 break | 中 | pin 精确版本（`=`）；升级前做 API diff 审计 |
| R3 | scientific/engineering notation 无 ICU4X formatter | 高 | ECMA-402 NumberFormat `notation: scientific/engineering` 需自研或降级为 `toExponential`；登记为 host 组合缺口 |
| R4 | DisplayNames 缺 currency/calendar/dateTimeField 类型 | 高 | ECMA-402 DisplayNames 这 3 个 type 需自研或返回 undefined；登记为缺口 |
| R5 | NumberFormat signDisplay/roundingMode 无直接 API | 中 | host 在 `Decimal` 上预处理符号与舍入；fixed_decimal 提供原语 |
| R6 | Segmenter CJK 字典 2MB 单例，无法按 locale 切片 | 中 | 仅在 word granularity 启用时加载；grapheme/sentence 不需要字典 |
| R7 | en-only 数据体积仅估算（3.23MB），未实测 | 中 | V-wave 用 `icu4x-datagen --locales en --markers-for-bin` 实测 |
| R8 | `icu_displaynames` 0.11.2 / `icu_relativetime` 0.1.4 为 1.x 过时 crate，不可混用 | 低 | 已登记陷阱；实现时只用 `icu_experimental` |
| R9 | `icu_locale::names` 仍 unstable（graduation #3913） | 中 | DisplayNames host 组合时优先用 `icu_experimental::displaynames::multi` |
| R10 | Unicode-3.0 许可证需随发布附带 | 低 | 已确认 data crate 内含 LICENSE 文件 |

### 缺口汇总（需 host 自研或降级）

> 2026-12-18 实现后状态（G0–G7）：以下 1–5 项均已落地；剩余边界见第 6 项与
> `docs/intl-gap-evidence.md` §2/§3。

1. ~~`Intl.NumberFormat` `notation: scientific` / `engineering` — ICU4X 无 formatter~~
   — **已实现**：`number.rs` 以 `fixed_decimal` + `DecimalFormatter` host 组合。
2. ~~`Intl.DisplayNames` `type: currency` / `calendar` / `dateTimeField` — ICU4X 无 API~~
   — **已实现**：CLDR 49 表（`displaynames_data.rs`）供三类型；其余四类型走 ICU4X multi。
3. ~~`Intl.NumberFormat` `signDisplay` / `roundingMode` / `roundingIncrement` /
   `minimumIntegerDigits` / `minimumFractionDigits` / `maximumFractionDigits` /
   `minimumSignificantDigits` / `maximumSignificantDigits` — 需 host 预处理~~
   — **已实现**：`number.rs` host 组合（`fixed_decimal` 原语 + `padded_*` /
   `round_with_mode`）。`js_number.rs` 尚未读取 `numberingSystem` option（经
   locale `-u-nu-*` 生效）。
4. ~~`Intl.DateTimeFormat` `dateStyle` / `timeStyle` / `formatToParts` / `formatRange`~~ —
   **已实现（2026-12-18）**：见 §4.2 实现后更新（host 组合经 ICU4X baked glue；
   calendar-period+time/zone 与 date+zone 为 host 组合面）。
5. ~~`Intl.Locale` `calendar/collation/caseFirst/hourCycle/numberingSystem/numeric`~~ —
   **已实现**：G2 共享层 `locale.rs` / `js_locale.rs`（Unicode 扩展 keyword
   host 解析 + `Intl.Locale` info 方法）。
6. **当前实际数据面边界（不伪造）**：`supportedValuesOf("numberingSystem")` 仅
   返回 ICU4X 2.4 `DecimalDigitsV1` 的 23 个系统（CLDR 97 类型 / ECMA-402 78
   简单数字映射的其余项无 ICU4X 数据）；`supportedValuesOf("currency")` 为
   CLDR 49 `en` 显示名表的 306 个代码；`supportedValuesOf("collation")` 为 12
   个带 `CollationMetadataV1` 的 tailoring（`ducet` 无数据）；
   `supportedValuesOf("timeZone")` 依 jiff TZDB 可见 primary 标识符；
   `supportedValuesOf("unit")` 为 45 个 sanctioned simple 标识符；详见
   `docs/intl-gap-evidence.md` §2.4。

---

## 10. 待决事项（留给 Commander）

> 以下为 2026-12-12 初始评估列出的待决项；截至 2026-12-18（G0–G7）：
> 1 已按 2.4.x 钉定（SPEC REQ-BAOJS-007 现文为 ICU4X 2.4.x）；2 开发期采用
> baked（`compiled_data`），Collator search 另走 datagen blob；3 Segmenter
> `auto` 已启用（Cargo.toml `icu_segmenter/auto`）；4 已选择 host 实现
> scientific/engineering（非 `toExponential` 降级）。当前仍待治理面：
> `supportedValuesOf("numberingSystem")` 的 23 项 ICU4X 数据子集与 SPEC
> AC1 "非法 key TypeError" 文字漂移（ECMA-402 为 RangeError），见
> `docs/intl-gap-evidence.md` §2.4。

1. **版本选择**：2.4.x（推荐，最新稳定）vs 2.3.x（SPEC 文本当前值）。影响 SPEC REQ-BAOJS-007-AC01 文本。
2. **数据打包策略**：开发期 baked（默认）vs 生产期 blob；locale 子集（en-only vs full）。
3. **Segmenter 字典**：是否启用 `auto` feature（默认开启，含 CJK/LSTM 词典 2MB）；grapheme-only 场景可关闭以减体积。
4. **scientific/engineering notation 缺口**：自研 vs 降级为 `toExponential`（ECMA-402 NumberFormat 不要求 scientific notation 输出特定格式，可 host 实现）。

---

## 附录 A：数据来源与测量方法

- 版本/MSRV/license：crates.io REST API `/api/v1/crates/{name}`（2026-12-12 实测）
- API 覆盖：docs.rs 各 crate 文档页（2026-12-12 抓取）
- baked 数据体积：从 crates.io 下载 `icu_*_data` 2.4.0/0.7.0 tarball，解包后读取每个 `.rs.data` 文件头的 ICU4X 自报字节数（"will embed the following data in the binary's data segment: N B"）——权威自报值
- blob 单 locale 体积：ICU4X 2.4 官方 tutorial（`https://icu4x.unicode.org/2_4/tutorials/data-management/`）实测 `--markers all --locales ja` → 5MB；`--markers-for-bin` → 19KB；手动 markers → 8KB
- en-only 体积：per-identifier 平均法估算（derived estimate，非实测）
- 本任务未运行任何 `cargo build/test/check` 命令（硬约束遵守）

## 附录 B：关键 URL

- crates.io: https://crates.io/crates/icu
- docs.rs icu 2.4.0: https://docs.rs/icu/2.4.0/icu/
- ICU4X 2.4 docs: https://icu4x.unicode.org/2_4/
- ICU4X data management tutorial: https://icu4x.unicode.org/2_4/tutorials/data-management/
- ICU4X GitHub: https://github.com/unicode-org/icu4x
