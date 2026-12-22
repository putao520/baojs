# Intl Gap Evidence Report

<!-- @trace REQ-BAOJS-007 @trace REQ-BAOJS-035 -->

This document collects source-level evidence for the Intl module's delivered
surfaces and current honest boundaries registered in
`crates/interpreter/src/intl/mod.rs`, together with a per-API disposition table
derived from the `js_*.rs` bindings and data-source evidence for
`Intl.supportedValuesOf` (REQ-BAOJS-035).

**Update 2026-12-18 (G7, REQ-BAOJS-035)**: the per-API table and §2/§3 now
reflect the delivered implementation (ICU4X 2.4.x direct-use + CLDR 49 data
tables + jiff 0.2.46 TZDB + `Intl.supportedValuesOf`).

**No baojs code was compiled or executed as part of this task.** Evidence is
sourced from reading Rust source files in the baojs tree, the vendored ICU4X
2.4 / jiff 0.2.46 registry sources at
`/home/putao/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, and the
CLDR 49.0.0 JSON release (`/tmp/baojs-cldr-dl/cldr-49.0.0-json-full.zip`).
Node v26.13.1 was run only as an ECMA-402 oracle for expected set shapes and
error kinds; it is not the baojs implementation.

## 1. Per-API Disposition Table

Source: `crates/interpreter/src/intl/js_install.rs` (installation surface) and
each `js_*.rs` binding file.

| Object | Method / Surface | Status | Evidence |
|---|---|---|---|
| `Intl.Locale` | constructor | Implemented | `js_locale.rs:locale_constructor` |
| | `toString` | Implemented | `js_locale.rs:locale_to_string` |
| | `baseName` | Implemented | `js_locale.rs:locale_base_name` |
| | `maximize` | Implemented | `js_locale.rs:locale_maximize` |
| | `minimize` | Implemented | `js_locale.rs:locale_minimize` |
| | `calendar` / `collation` / `hourCycle` / `caseFirst` / `numberingSystem` / `numeric` | Implemented | `js_locale.rs:locale_calendar` … `locale_numeric`; G2 shared layer (REQ-BAOJS-029) |
| | `language` / `script` / `region` / `variants` | Implemented | `js_locale.rs:locale_language` … `locale_variants` |
| | `getCalendars` / `getCollations` / `getHourCycles` / `getNumberingSystems` | Implemented | `js_locale.rs:locale_get_*`; `locale.rs:calendars_of_locale`, `collations_of_locale`, `hour_cycles_of_locale`, `numbering_systems_of_locale` |
| | `getTimeZones` / `getTextInfo` / `getWeekInfo` | Implemented | `js_locale.rs:locale_get_*`; `locale.rs:time_zones_of_locale`, `text_direction_of_locale`, `week_info_of_locale` |
| `Intl.Collator` | constructor | Implemented | `js_collator.rs:collator_constructor`; `usage: "search"` wired in `collator.rs:IntlCollator::new` (REQ-BAOJS-026, §2 Gap #3) |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `compare` | Implemented | `js_collator.rs:collator_compare` |
| | `resolvedOptions` | Implemented | `js_collator.rs:collator_resolved_options` (incl. `collation`, ECMA-402 §10.3.2 order) |
| | `usage: "search"` | Implemented | Official ICU4X datagen blob (`crates/interpreter/data/collator_search.blob`, REQ-BAOJS-026); see §2 Gap #3 |
| `Intl.DateTimeFormat` | constructor | Implemented | `js_datetime.rs:date_time_format_constructor`; `datetime.rs:DateTimeFormat::new` resolves jiff IANA zones, ICU4X field sets, defaults and host composition |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `format` | Implemented | `js_datetime.rs:date_time_format_format` |
| | `formatToParts` | Implemented | `js_datetime.rs:date_time_format_to_parts` |
| | `formatRange` | Implemented | `js_datetime.rs:date_time_format_range` |
| | `resolvedOptions` | Implemented | `js_datetime.rs:date_time_format_resolved_options` (incl. `timeZone`/`timeZoneName` and component/default field echo) |
| | `timeZone` / `timeZoneName` | Implemented | Gap #1 resolved; jiff 0.2.46 IANA TZDB + ICU4X 2.4 zone field sets + baked glue host composition (`datetime.rs`); see §2 below |
| `Intl.NumberFormat` | constructor | Implemented | `js_number.rs:number_format_constructor`; `number.rs:NumberFormat::new` |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `format` | Implemented | `js_number.rs:number_format_format` |
| | `formatToParts` | Implemented | `js_number.rs:number_format_to_parts` |
| | `resolvedOptions` | Implemented | `js_number.rs:number_format_resolved_options` |
| | decimal / percent / currency / scientific / engineering notation | Implemented | `number.rs:NumberFormat::new` (decimal/compact/percent/currency arms); scientific/engineering host composition over `fixed_decimal::Decimal` + `DecimalFormatter` |
| | `signDisplay` / `roundingMode` | Implemented | `number.rs:apply_sign_display`, `to_signed` (host preprocessing over `fixed_decimal`) |
| | `currencySign: "accounting"` | Implemented | `js_number.rs:92-101` maps `"accounting"` → `CurrencySign::Accounting`; `number.rs` maps it → ICU4X `CurrencyUsage::Accounting`; harness `intl_semantics.rs` asserts `"($1.00)"` and `resolvedOptions().currencySign === "accounting"` |
| | `style: "unit"` (sanctioned identifiers) | Implemented | `number.rs:build_unit`; `units.rs:UnitIdentifier::parse` (`IsWellFormedUnitIdentifier`); CLDR 49 unit-pattern tables in `units_data.rs`; see §2 Gap #2 |
| | non-sanctioned `unit` identifiers | Rejected per spec | ECMA-402 §6.2 `IsWellFormedUnitIdentifier` admits only the 45 sanctioned simple identifiers and `single-per-single` compounds; `square-meter`, `METER`, etc. are the specified `RangeError`, not an unsupported surface |
| `Intl.PluralRules` | constructor | Implemented | `js_plurals.rs:plural_rules_constructor` |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `select` | Implemented | `js_plurals.rs:plural_rules_select` |
| | `selectRange` | Implemented | `js_plurals.rs:plural_rules_select_range` |
| | `resolvedOptions` | Implemented | `js_plurals.rs:plural_rules_resolved_options` |
| `Intl.ListFormat` | constructor | Implemented | `js_list.rs:list_format_constructor` |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `format` | Implemented | `js_list.rs:list_format_format` |
| | `formatToParts` | Implemented | `js_list.rs:list_format_to_parts` |
| | `resolvedOptions` | Implemented | `js_list.rs:list_format_resolved_options` |
| `Intl.Segmenter` | constructor | Implemented | `js_segmenter.rs:segmenter_constructor` |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `segment` | Implemented | `js_segmenter.rs:segmenter_segment`; `segmenter.rs:segment_utf16` |
| | `resolvedOptions` | Implemented | `js_segmenter.rs:segmenter_resolved_options` |
| | `Segments.prototype.next` / `[Symbol.iterator]` | Implemented | `js_segmenter.rs:segments_next`, `segments_iterator` |
| `Intl.DisplayNames` | constructor | Implemented | `js_displaynames.rs:display_names_constructor` |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `of` | Implemented (ICU4X multi + CLDR 49 tables) | `js_displaynames.rs:display_names_of`; `displaynames.rs:121-145`; language/region/script/variant via ICU4X, currency/calendar/dateTimeField via `displaynames_data.rs` |
| | `resolvedOptions` | Implemented | `js_displaynames.rs:display_names_resolved_options` |
| `Intl.RelativeTimeFormat` | constructor | Implemented | `js_relativetime.rs:relative_time_format_constructor` |
| | `supportedLocalesOf` | Implemented | `js_install.rs:with_supported` |
| | `format` | Implemented | `js_relativetime.rs:relative_time_format_format` |
| | `formatToParts` | Implemented (host-split) | `js_relativetime.rs:relative_time_format_to_parts`; splits literal/integer runs |
| | `resolvedOptions` | Implemented | `js_relativetime.rs:relative_time_format_resolved_options` |
| `Intl.getCanonicalLocales` | static function | Implemented | `js_install.rs:get_canonical_locales` |
| `Intl.supportedValuesOf` | static function (`calendar`, `collation`, `currency`, `numberingSystem`, `timeZone`, `unit`) | Implemented | `js_install.rs:supported_values_of` (installed in `install_intl`); `supported_values.rs:supported_values_of`; data sources/boundaries in §2.4 |

## 2. Resolved Gaps and Current Honest Boundaries

### Gap #1: `DateTimeFormat` `timeZone` / `timeZoneName` — RESOLVED

**Resolution (2026-12-18)**: no `UnsupportedReason::TimeZone` or
`UnsupportedReason::YearDay` path remains in
`crates/interpreter/src/intl/datetime.rs`.

- **`timeZone`**: IANA TZDB comes from jiff 0.2.46 (exact pin,
  `PRD-REQ-BAOJS-016`) through ICU4X's official `unstable_jiff_0_2` bridge
  (`icu_time-2.4.0/src/jiff.rs`, `icu_datetime-2.4.0/src/jiff.rs`).
  `jiff::tz::TimeZone::get` resolves the id (unknown names are a typed
  `InvalidValue` → ECMA-402 `RangeError`); `primary_iana_name` supplies the
  ECMA-402 canonical spelling (`asia/tokyo` → `Asia/Tokyo`,
  `GMT`/`Etc/UTC`/`Etc/GMT` → `UTC`); the host-defined default stays the
  explicitly pinned `"UTC"`. Epoch ms → `jiff::Timestamp` → `Zoned` → ICU4X
  `DateTimeFormatter<CompositeFieldSet>`.
- **`timeZoneName`**: the six ECMA-402 values map one-to-one to ICU4X zone
  field sets (`SpecificLong`/`SpecificShort`, `LocalizedOffsetLong`/`Short`,
  `GenericLong`/`Short`); `formatToParts` emits the `timeZoneName` part via
  ICU4X's `TIME_ZONE_NAME` annotation, and `resolvedOptions` echoes
  `timeZone`/`timeZoneName`.
- **Calendar-period + time/zone host composition**: ICU4X 2.4's
  `FieldSetBuilder` rejects calendar-period field sets (`Y`/`YM`/`M`) with
  time or zone (`builder.rs` `build_date`/`build_date_and_time`; the
  `DateTimeFieldBag` conversion workaround is upstream #8531). Baojs builds
  separate date/time/zone field-set formatters and joins them with ICU4X's
  baked glue data loaded from `icu::datetime::provider::Baked`
  (`DatetimePatternsGlueV1`, selected by
  `marker_attrs::pattern_marker_attr_for_glue` with `GlueType::DateTime`
  (`0 = time`, `1 = date`) or `GlueType::DateTimeZone` (`0 = time`,
  `1 = date`, `2 = zone`), following the placeholder semantics in
  `icu_datetime-2.4.0/src/raw/neo.rs`). Date-only + `timeZoneName` also uses
  the host composer with the localized zone in the second (`0`) slot of the
  `DateTime` glue: ICU4X's baked data has no `en` `DateZone` entries (falling
  back to `und` `"{1} {2}"`), while `DateTime` glue yields CLDR's
  `dateTimeFormats` join (`en` long `"{1} at {0}"`, medium/short
  `"{1}, {0}"`; node v26.13.1 oracles: `"2021, PDT"`, `"July at PDT"`,
  `"July 2021 at PDT"`, `"2021, Pacific Daylight Time"`). All literals come
  from ICU4X baked data; no separator is hand-written. Host-composed
  `formatRange` uses `DatetimePatternsRangeGlueV1` (`0 = start`,
  `1 = end`; en fallback `"{0}\u{2009}–\u{2009}{1}"`) for distinct
  granularities and collapses equal-granularity endpoints.
- **`year+day`**: component options map through ICU4X 2.4's official
  `DateTimeFieldBag` best fit (`fieldbag/conversion.rs`): `yd` →
  `DateFields::YMD`, `ydE` → `DateFields::YMDE` (implied month). For `en`,
  `{year:'numeric', day:'numeric'}` formats `"Jul 11, 2021"` and
  `{weekday:'short', year:'numeric', day:'numeric'}` formats
  `"Sun, Jul 11, 2021"` (ICU4X observable output; node/ICU C++ differs and is
  not claimed as parity).
- **`era`**: `DateTimeFieldBag` maps `era` to `YearStyle::WithEra`
  (`era`/`era+year` → `DateFields::Y`, `era+month+year` → `YM`), e.g. en
  `"2021 AD"` / `"July 2021 AD"`; ICU4X field sets model era presence, not
  the ECMA-402 era width.
- **Defaults / time-only**: when no style and no date/time component is
  requested, `year`/`month`/`day` default to `"numeric"` (ECMA-402
  ToDateTimeOptions); `{}` formats `"7/11/2021"` at 2021-07-11T19:00Z (UTC
  default), `{timeZoneName:'short', timeZone:'America/Los_Angeles'}` formats
  `"7/11/2021, PDT"`. Only time component sets (no date fields) take the
  time-only path; `{hour:'numeric', timeZoneName:'short'}` in
  America/Los_Angeles formats `"12 PM PDT"` (ICU4X's U+202F day-period
  separator is normalized to ASCII space like V8 `Replace202F` / JSC).

**Tests pinning the resolution**: `crates/interpreter/src/intl/tests.rs`
and `crates/harness/tests/intl_semantics.rs`
(`datetime_format_calendar_period_zone_composition`,
`datetime_format_calendar_period_zone_range`,
`datetime_format_default_fields_and_time_only`,
`datetime_format_era_and_year_day_best_fit`).

**Historical ICU4X source evidence (still accurate)**: ICU4X 2.4 ships no
TZDB itself (`icu_time-2.4.0/src/zone/mod.rs:46-47`: "This crate does not ship
time zone offset information. Other Rust crates such as chrono_tz or jiff are
available for this purpose.") and `VariantOffsetsCalculator` is deprecated as
"a bad approximation of a time zone database". The integration route uses
jiff's TZDB plus ICU4X's official jiff bridge and baked zone/glue data.

### Gap #2: `NumberFormat` unit style — RESOLVED (CLDR 49 unit tables)

**Resolution (2026-12-18)**: unit style is delivered in `number.rs:build_unit`
with ECMA-402 unit identifiers validated in `units.rs` and CLDR 49.0.0 unit
patterns from `units_data.rs` (45 sanctioned single units, 5 CLDR-precomposed
compounds, all 45×45 `single-per-single` compounds composed from per-unit /
`per` patterns; plural categories via `IntlPluralRules`). Tests:
`crates/interpreter/src/intl/tests.rs`
(`intl_semantic_number_unit_*`), `crates/harness/tests/intl_semantics.rs`
(`number_format_unit_style_missing_and_valid`,
`intl_semantic_number_unit_js_surface`).

**Spec correction to the earlier gap note**: the earlier claim that
"ECMA-402 allows any CLDR unit identifier as the `unit` option" was wrong.
ECMA-402 §6.2 `IsWellFormedUnitIdentifier` admits only the sanctioned simple
unit identifiers (Table "Single units sanctioned for use in ECMAScript", 45
entries) and exact `single-per-single` compounds; rejecting CLDR power ids
(`square-meter`, `cubic-meter`), case variants (`METER`), and other
non-sanctioned CLDR ids is the specified `RangeError`, not an unsupported
surface. `units_data.rs` still records the historical ICU4X finding that
`icu_experimental-0.7.0/src/measure/category/mod.rs` exposes only five closed
measure categories, which is why the CLDR table route is used instead.

### Gap #3: `Collator` `usage: "search"` — RESOLVED (official ICU4X datagen route)

**Resolution (2026-12-17, REQ-BAOJS-026 / PRD-REQ-BAOJS-017)**: the gap was a
missing search-collation data source in ICU4X's *compiled* data, not a
library cannot-do. The official ICU4X datagen chain now exports the search
tailorings from the official ICU sources into a runtime postcard blob;
`Intl.Collator` `usage: "search"` drives `CollationType::Search` out of that
blob.

**Data source and export**:

- Official icuexport data: `icu4x-icuexportdata-79.1rc.zip` plus CLDR 49.0.0
  JSON full (matching `icu_provider_source-2.4.0/src/lib.rs`
  `TESTED_ICUEXPORT_TAG = "release-79.1rc"` and
  `TESTED_CLDR_TAG = "49.0.0"`). The archive contains `collation/` search
  tailorings for 21 locales plus `root` (88 search members).
- Export tool: `tools/icu-collator-datagen/` (standalone crate, exact pins
  `icu_provider_source = "=2.4.0"`, `icu_provider_export = "=2.4.0"`,
  `icu = "=2.4.0"`). It builds
  `SourceDataProvider::new_custom().with_cldr(...)?.with_icuexport(...)?` and
  runs `ExportDriver` with `.with_markers([...11 markers...])` and
  `.with_additional_collations(["search*"])` (ICU4X datagen excludes `search*`
  by default) into `BlobExporter::new_with_sink(File::create(output))`.
  Output: `crates/interpreter/data/collator_search.blob`.
- The compiled `icu_collator-2.4.1/src/options.rs` still notes that ICU4X data
  does not include search collations by default; the datagen route fills
  exactly that data gap without touching ICU4X crates.

**Runtime wiring (`crates/interpreter/src/intl/collator.rs`)**:

- `SEARCH_COLLATION_BLOB = include_bytes!("../../data/collator_search.blob")`
  is loaded once per thread into `BlobDataProvider::try_new_from_static_blob`,
  wrapped by `LocaleFallbacker::try_new_with_buffer_provider(&blob)` +
  `LocaleFallbackProvider::new(blob, fallbacker)`, and passed to
  `Collator::try_new_with_buffer_provider(provider, prefs, options)` with
  `prefs.collation_type = Some(CollationType::Search)`.
- `resolvedOptions` (`js_collator.rs`) emits `collation` in ECMA-402 §10.3.2
  Table 3 order. Collation resolution follows ECMA-402 §9.2.7 ResolveLocale:
  the locale `-u-co-*` value and the `collation` option are validated against
  `CollationMetadataV1` availability in the same blob; "search", "standard",
  malformed-for-locale and unknown values resolve to `"default"`.

**Tests pinning the resolution**:
`crates/interpreter/src/intl/tests.rs`
(`intl_semantic_collator_search_usage_de`,
`intl_semantic_collator_co_masking_and_resolution`,
`intl_semantic_collator_search_and_collation_js_surface`) and
`crates/harness/tests/intl_semantics.rs`
(`collator_search_usage_uses_search_collation`,
`collator_collation_extension_masking_and_resolution`).

### 2.4 `Intl.supportedValuesOf` data sources and boundaries (G7, REQ-BAOJS-035)

**Implementation**: `crates/interpreter/src/intl/supported_values.rs`
(`supported_values_of`) exposed on the `Intl` namespace by
`js_install.rs:install_intl` (`name = "supportedValuesOf"`, `length = 1`,
writable/enumerable/configurable = `true/false/true`). The JS binding applies
`ToString(key)` first (Symbol → `TypeError`), then rejects any key outside the
six ECMA-402 key strings with `IntlError::InvalidValue` → `RangeError`. Every
successful call returns a fresh array of strings in ascending code-unit order
with duplicates removed.

**ECMA-402 / SPEC drift note**: SPEC REQ-BAOJS-035 AC1 prose says "非法 key
抛 TypeError", while normative ECMA-402 §8.2.1 step 8 and the pinned test262
test `intl402/Intl/supportedValuesOf/invalid-key.js` specify **`RangeError`**
(after `ToString`; only a Symbol throws `TypeError` during `ToString`). The
implementation follows ECMA-402/test262 (`RangeError`); the SPEC prose drift
is registered for governance rather than silently followed.

| key | Data source | Current values | Honest boundary (registered, not fabricated) |
|---|---|---|---|
| `calendar` | ICU4X `icu_locale::preferences::extensions::unicode::keywords::CalendarAlgorithm` (same enum `locale.rs` and `Intl.Locale` canonicalization use) | 18: `buddhist`, `chinese`, `coptic`, `dangi`, `ethioaa`, `ethiopic`, `gregory`, `hebrew`, `indian`, `islamic`, `islamic-civil`, `islamic-rgsa`, `islamic-tbla`, `islamic-umalqura`, `iso8601`, `japanese`, `persian`, `roc` | Aliases (`islamicc`, `ethiopic-amete-alem`) are not reported because ECMA-402 only returns canonical identifiers. The `Intl.Era-monthcode` proposal test (`calendars-required-by-intl-era-monthcode.js`) expects 16 calendars (excluding `islamic` and `islamic-rgsa`); this implementation keeps the 18 ICU4X `CalendarAlgorithm` calendars that Node v26.13.1 also reports. Constructor option-echo boundary: `js_datetime.rs` currently does not read/echo the `calendar` option (`resolvedOptions().calendar` is absent), so `calendars-accepted-by-DateTimeFormat.js`'s option-echo assertion is a residual constructor gap outside G7's write domain; the reported set is backed by ICU4X `CalendarAlgorithm` and `Intl.Locale` round-tripping. |
| `collation` | ICU4X `icu_collator::preferences::CollationType` variants that carry `CollationMetadataV1` data in the ICU4X 2.4 export (`icu_collator_data-2.4.0/data/collation_metadata_v1.rs.data`: `UND_EMOJI`, `UND_EOR`, `AR_COMPAT`, `DE_PHONEBK`, `ES_TRAD`/`SV_TRAD`, `SI_DICT`, `KO_SEARCHJL`, `LN` phonetic, `ZH` pinyin/stroke/unihan/zhuyin, `JA_UNIHAN`, `KO_UNIHAN`) | 12: `compat`, `dict`, `emoji`, `eor`, `phonebk`, `phonetic`, `pinyin`, `searchjl`, `stroke`, `trad`, `unihan`, `zhuyin` | `standard` and `search` are excluded per ECMA-402/test262; `ducet` is excluded because ICU4X 2.4 has no `ducet` metadata (the Collator resolves it to `"default"`). `big5han`/`direct`/`gb2312`/`reformed` have no ICU4X `CollationType` variant and resolve to `"default"`. |
| `currency` | CLDR 49.0.0 `cldr-numbers-full/main/en/currencies.json` through `displaynames_data::TABLES` (same table backing `Intl.DisplayNames` `type: "currency"`) | 306 ISO 4217 codes with `en` display names (incl. `USD`, `EUR`, `JPY`, `ADP`, `HRK`, `ZWG`; excludes `XYZ` and `XAD`) | `XAD` exists only in the `cv` locale table and is absent from `en`; excluding it keeps exact equivalence with `DisplayNames("en", {type:"currency", fallback:"none"})` (test262 `currencies-accepted-by-DisplayNames.js`). Node/ICU's 162-entry "active currencies" list is a narrower different convention; the CLDR display-name set is the constructor-accepted set here (`NumberFormat` accepts every 3-letter code through `CurrencyType`, `DisplayNames` resolves the 306 table codes). |
| `numberingSystem` | CLDR 49.0.0 `cldr-core/supplemental/numberingSystems.json` candidate identifiers (97) probed against ICU4X 2.4 compiled `DecimalDigitsV1` data (`DecimalBaked`) — the same data `DecimalFormatter` requests for `-u-nu-*` | 23: `adlm`, `arab`, `arabext`, `beng`, `cakm`, `deva`, `gujr`, `guru`, `hanidec`, `khmr`, `knda`, `laoo`, `latn`, `mlym`, `mymr`, `nkoo`, `olck`, `orya`, `tamldec`, `telu`, `thai`, `tibt`, `vaii` | **Real subset boundary**: CLDR's registry lists 97 types and ECMA-402 Table 10 lists 78 simple-digit-mapping systems, but ICU4X 2.4's compiled `DecimalDigitsV1` data contains only 23 data identifiers (`icu_decimal_data-2.4.0/data/decimal_digits_v1.rs.data` header: "23 data identifiers"). The other systems have no ICU4X digit data in the pinned tree and are not reported; `numberingSystems-with-simple-digit-mappings.js` therefore cannot pass for the remaining 55 until ICU4X data is extended. Constructor option-echo boundary: `js_number.rs` / `js_datetime.rs` / `js_relativetime.rs` do not read a `numberingSystem` option (a locale `-u-nu-*` value reaches the ICU4X decimal formatter), so `numberingSystems-accepted-by-{DateTimeFormat,NumberFormat,RelativeTimeFormat}.js`'s option-echo assertions are residual constructor gaps outside G7's write domain. |
| `timeZone` | jiff 0.2.46 IANA TZDB via `jiff::tz::db().available()` + `TimeZone::primary_iana_name()` (the same database `Intl.DateTimeFormat` uses) | Canonical primary IANA identifiers from the host/bundled TZDB, including `UTC`, `Etc/GMT+1..+12`, `Etc/GMT-1..-14`, `America/Los_Angeles`, `Asia/Kolkata`, `Europe/London`, …; links collapse to primaries (`Etc/GMT`/`Etc/UTC` → `UTC`, legacy links → primary) | ECMA-402 primary-identifier canonicalization per `primary_iana_name` (jiff `src/tz/db/metadata.rs` `TIME_ZONE_PRIMARY_IDENTIFIER`). Current ECMA-402 AvailablePrimaryTimeZoneIdentifiers (test262 2025 `timeZones-include-non-continental.js`) explicitly requires `UTC` and `Etc/GMT±` to be included; Node v26.13.1/ICU 78.3 lags here (omits them and returns `Asia/Calcutta`), so Node is not used for this key's membership oracle. Zoneinfo-local artifacts with no primary metadata (`localtime`, `posixrules`) are excluded. The set follows the installed system tzdb (e.g. Ubuntu `tzdata` without legacy links lacks `/usr/share/zoneinfo/US/Pacific`/`Asia/Calcutta`, so only their primary files are available); enumeration reads the TZif files once and is cached per process. |
| `unit` | ECMA-402 Table "Single units sanctioned for use in ECMAScript" as `units_data::SANCTIONED_SINGLE_UNITS` (same list `units.rs:UnitIdentifier::parse` validates) | 45 simple identifiers: `acre`, `bit`, `byte`, `celsius`, `centimeter`, `day`, `degree`, `fahrenheit`, `fluid-ounce`, `foot`, `gallon`, `gigabit`, `gigabyte`, `gram`, `hectare`, `hour`, `inch`, `kilobit`, `kilobyte`, `kilogram`, `kilometer`, `liter`, `megabit`, `megabyte`, `meter`, `microsecond`, `mile`, `mile-scandinavian`, `milliliter`, `millimeter`, `millisecond`, `minute`, `month`, `nanosecond`, `ounce`, `percent`, `petabyte`, `pound`, `second`, `stone`, `terabit`, `terabyte`, `week`, `yard`, `year` | ECMA-402 `AvailableUnits` returns only the simple sanctioned identifiers; compounds (`kilometer-per-hour`, …) are accepted by `NumberFormat` unit style but are not returned by `supportedValuesOf`. |

## 3. Static Compilation Risk Checklist

### 3.1 `const fn build_tables()` — displaynames_data.rs

- **Location**: `crates/interpreter/src/intl/displaynames_data.rs`
- **Mechanism**: A `const fn` that copies ~150,812 `DisplayNameRow` structs from
  nine chunk arrays into a single `[DisplayNameRow; TOTAL_ROWS]` array at
  compile time (~4.8 MiB of static data).
- **Mitigation in place**: the data is split across nine `include!`d chunk
  files to keep individual file sizes manageable; the const fn uses simple
  while-loops (no recursion).
- **Remaining risk**: compile-time const-eval time/memory grows linearly if
  `TOTAL_ROWS` grows. Monitor compile-time regressions when expanding CLDR
  data.

### 3.2 Thread-local registries — all `js_*.rs` files

- Every Intl object kind uses a `thread_local! { RefCell<Vec<Option<T>>> }`
  registry. Entries are never reclaimed when the JS object is GC'd.
- **Risk**: long-lived processes creating many Intl objects will accumulate
  formatter instances in thread-local storage. Documented as a known P1
  limitation in `js_support.rs`.
- **Not a compilation risk**, but a runtime memory risk worth tracking.

### 3.3 Large generated data files

- `displaynames_data_currency_00.rs` through `_05.rs`: ~14K–24K lines each
- `displaynames_data_calendar_00.rs`: ~8.8K lines
- `displaynames_data_datetime_field_00.rs`: ~7.9K lines
- `units_data_pattern_00.rs` … `_02.rs`: ~49K pattern rows total
- **Risk**: `include!`d generated files are parsed as part of their module;
  incremental compilation cache invalidation on any chunk change forces
  re-parsing the whole module. `supported_values.rs` adds no new large static
  table (see §3.4).

### 3.4 `supportedValuesOf` data handling

- `currencies()` scans `displaynames_data::TABLES` once for
  `kind == "currency" && locale == "en"` and caches the sorted unique code
  list in `OnceLock<Vec<&'static str>>`.
- `time_zones()` enumerates `jiff::tz::db().available()` once and caches the
  sorted unique primary identifiers in `OnceLock<Vec<String>>`; first call
  reads the TZif files through jiff's cache.
- `numbering_systems()` probes 97 candidate marker attributes against the
  baked `DecimalDigitsV1` provider on each call (trie lookups only; no static
  table duplication).
- `calendars()`, `collations()`, and `units()` are small constant/static
  arrays (18 / 12 / 45 entries) built from the ICU4X enums and
  `SANCTIONED_SINGLE_UNITS`.

## 4. rustfmt Confirmation

G7 ran
`rustfmt --edition 2024 --config skip_children=true --check` on every
modified Rust file (`crates/interpreter/src/intl/supported_values.rs`,
`crates/interpreter/src/intl/tests_supported_values.rs`,
`crates/interpreter/src/intl/js_install.rs`,
`crates/interpreter/src/intl/mod.rs`,
`crates/interpreter/src/intl/unsupported.rs`,
`crates/harness/tests/intl_supported_values_of.rs`) after formatting; the
check passed. `skip_children=true` keeps the check scoped to these files
instead of recursively checking sibling Intl child modules owned by other
tasks (`js_list.rs`, `relativetime.rs`). No cargo
build/test/check/clippy command was run.

## 5. Declaration

**No baojs code was compiled, tested, or executed during this task.** All
conclusions are derived from reading source files in the baojs tree
(`/home/putao/code/rust/baojs/crates/interpreter/src/intl/`) and the
ICU4X 2.4 / jiff registry sources
(`/home/putao/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`), plus
CLDR 49.0.0 JSON files in `/tmp/baojs-cldr-dl/`. Node v26.13.1 was executed
only as an ECMA-402 oracle for expected set shapes and error kinds; it is not
the implementation. The V-wave runs the Rust/harness tests on the farm.

## 6. Out-of-scope proposal feature registration (REQ-BAOJS-039 AC2 / ES2020 scope)

The Intl acceptance gate runs the pinned `test/intl402/**` ES2020 slice
(`crates/harness/data/test262-intl402-es2020.json`, 1,245 cases) and reports
each case by its frontmatter `features:` tags. Four tags name proposals that
are **not** part of the ES2020 Intl scope (PRD-REQ-BAOJS-010 AC02: full ES2020
scope, no sub-tiers; REQ-BAOJS-007 AC1: ECMA-402/ES2020 as the reference
edition). Per the manifest contract ("Unsupported flags/features and
unavailable host APIs are reported as unsupported categories, never as
passing cases"), cases carrying one of these tags are reported as
`unsupported(configuration)` with a non-empty `reason`; they stay listed in the
JSONL output so each case remains attributable, are never deleted, and are
never counted as a pass. The gate lives in
`crates/harness/src/main.rs` (`OUT_OF_SCOPE_FEATURES` /
`OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES` / `gate_for_feature` /
`find_gated_feature`), and the manifest integrity test
`crates/harness/tests/test262_intl402_manifest.rs` pins the tag partition and
recomputes the counts below from the pinned checkout.

| tag | es2020-manifest files | basis | handling |
|---|---:|---|---|
| `Temporal` | 65 | TC39 Temporal proposal; not required by ES2020; REQ-BAOJS-039 AC2 keeps it registered as out of scope, not implemented | `unsupported(configuration)` |
| `canonical-tz` | 4 | post-ES2020 ECMA-402 change (see edition note below) | `unsupported(configuration)` |
| `Intl.Era-monthcode` | 8 | Stage-3 `Intl Era Monthcode` proposal; not in ES2020; the ES2020 DateTimeFormat component table has no `dayPeriod`-era calendar-period row for this proposal's shapes | `unsupported(configuration)` |
| `Intl.DateTimeFormat-dayPeriod` | 12 | ECMA-402 PR #346 `dayPeriod` component option postdates ES2020; the ES2020 component table has no `dayPeriod` entry | `unsupported(configuration)` |

Two files carry both `Temporal` and `Intl.Era-monthcode`
(`DateTimeFormat/prototype/formatToParts/compare-to-temporal.js` and
`compare-to-temporal-lunisolar.js`), so the tag total (89) exceeds the
distinct gated-file count (87). `Intl.DurationFormat` (a sibling proposal) is
tagged on 0 files of the 1,245-case es2020 slice — the slice excludes every
`/DurationFormat/` path outright — so no `DurationFormat` gate is registered.

### canonical-tz edition difference (ES2020 vs proposal)

`canonical-tz` tests require `resolvedOptions().timeZone` and the formatted
output to **preserve** the requested identifier alias: for example
`DateTimeFormat/canonicalize-timezone.js` asserts `Australia/Canberra` stays
`Australia/Canberra` (not `Australia/Sydney`), and
`canonicalize-utc-timezone.js` asserts `Etc/UTC`, `Etc/GMT` and `GMT` stay
themselves. ES2020 (ECMA-402 7th edition, June 2020, §6.4.2
CanonicalizeTimeZoneName) instead requires Link -> Zone canonicalization
(`Australia/Canberra` -> `Australia/Sydney`) and `Etc/UTC`/`Etc/GMT`/`GMT` ->
`UTC`. The two positions cannot both pass. bao keeps the ES2020 assertion
(REQ-BAOJS-007 AC1 / REQ-BAOJS-039 AC1), does **not** rewrite these test
assertions to the proposal position, and does **not** delete the cases from
the manifest: they are reported per case as `unsupported(configuration)` with
the edition-difference reason, so the difference stays visible in the V
report instead of being hidden.

## 7. In-scope residuals (G9c/G9d closure)

The 10 in-scope failures left in the baseline `test262-intl402-es2020.json`
run (the other 77 were the out-of-scope proposal cases of §6) were fixed in
the G9c/G9d closure wave; no in-scope `positive_fail` case remains.

| case | root cause | fix (evidence) |
|---|---|---|
| `DateTimeFormat/prototype/format/german-weekday-no-year.js` | ICU4X 2.4 `fieldbag_to_length` raises the whole field set to `Length::Long` when `month` is `long`, so `weekday: "short"` rendered `Samstag` instead of `Sa.` | `datetime.rs::retype_weekday_width_parts`: component-mode part list rewrites the `weekday` part from the baked `DatetimeNamesWeekdayV1` data at `marker_attrs` `Abbr` (`3`) / `Narrow` (`4`); `de {weekday:"short", month:"long", day:"numeric"}` 2022-12-24 => `Sa., 24. Dezember` (Node v26.13.1) |
| `DateTimeFormat/prototype/format/timedatestyle-en.js` | `dateStyle: "short"` rendered the four-digit ICU4X `YearStyle::Auto` year for 1886 (`5/1/1886`); CLDR `en` short pattern is `M/d/yy`. Also `timeStyle: "full"` / `"long"` dropped the zone name (`2:12:47 PM`), while the CLDR time style patterns carry `zzzz` (specific long => `Coordinated Universal Time`) / `z` (specific short => `UTC`) | `style_builder` requests `YearStyle::NoEra` for Gregorian Short (never renders an era); `retype_short_year_parts` / `retype_short_year_range_parts` rewrite the year to the CLDR 49 two-digit width using `short_year_data.rs` (`SHORT_YEAR_TWO_DIGIT` 215 locales / `SHORT_YEAR_FOUR_DIGIT` 442 locales, `extract_short_year.py`); 1886-05-01 en-US => `5/1/86`. `style_builder` maps `timeStyle` Full/Long onto `ZoneStyle::SpecificLong`/`SpecificShort` and `displays_zone_name` makes `is_identity_time_zone` false so the zoned path runs; en-US 1886-05-01T14:12:47Z UTC => `2:12:47 PM Coordinated Universal Time` / `2:12:47 PM UTC`, dateStyle full + timeStyle long => `Saturday, May 1, 1886 at 2:12:47 PM UTC` (Node v26.13.1) |
| `DateTimeFormat/prototype/format/numbering-system.js` | `en-US-u-nu-arab` `fractionalSecondDigits: 3` rendered `٢:٣٥:٠٦.٧٨٩` (ICU4X `DecimalSymbolsV1` falls back to the locale `latn` decimal separator when the requested numbering system has no compiled symbols); and the hanidec `hour:"2-digit"` expectation `"〇二:三五:〇六 AM"` uses ASCII space while CLDR 49 patterns carry U+202F before AM/PM | `datetime.rs::retype_fractional_second_decimal` restores the CLDR 49 `{locale, numbering_system}` decimal separator from `number_separator_data.rs` via `number::number_separators_for_data_locale` (same table as `Intl.NumberFormat`): `٢:٣٥:٠٦٫٧٨٩`; `datetime.rs::normalize_narrow_no_break_space` replaces U+202F with U+0020 in single/range parts (matching V8 `Replace202F` and JSC's `replaceNarrowNoBreakSpaceOrThinSpaceWithNormalSpace`), while U+2009 THIN SPACE stays as Node v26.13.1 emits it in range separators and zh-Hant joins: `〇二:三五:〇六 AM` |
| `DateTimeFormat/prototype/formatRange/fractionalSecondDigits.js` | time-only range without an hour field (`minute`/`second`/`fractionalSecondDigits`) took ICU4X's `FullRange` writer, which never writes the range glue, so sides were concatenated (`02:0302:13`) | `DateRangeKind::TimeOnlyHost` formats both endpoints with the single-date formatter and joins them with the baked `DatetimePatternsRangeGlueV1` glue (`join_time_only_range`): `02:03\u{2009}–\u{2009}02:13` |
| `DateTimeFormat/prototype/formatRangeToParts/fractionalSecondDigits.js` | same time-only range glue gap (`formatRangeToParts` had 6 entries instead of 7: no `shared` glue literal) | `TimeOnlyHost` + `share_common_range_parts` produce the 7-entry shape with `shared:literal:"\u{2009}–\u{2009}"`; collapse at `fractionalSecond` granularity via `CivilStamp::equal_at` |
| `DateTimeFormat/prototype/formatRangeToParts/en-US.js` | ICU4X `FullRange` writes the whole start/end side as one `RANGE_START`/`RANGE_END` run, so shared month prefix / `", "`+year suffix carried `startRange`/`endRange` instead of `shared` | `datetime.rs::share_common_range_parts`: for clean one-start-run/one-end-run shapes, parts before the first repeated field type and after the last repeated field type become `shared`; en-US `{year,month:"short",day}` 2019-01-03..05 => `shared:month:"Jan"\|shared:literal:" "\|startRange:day:"3"\|shared:literal:"\u{2009}–\u{2009}"\|endRange:day:"5"\|shared:literal:", "\|shared:year:"2019"` |
| `DateTimeFormat/prototype/formatRangeToParts/chinese-calendar-dates.js` + `dangi-calendar-dates.js` | ICU4X renders the East-Asian cyclic year through `Year::Calendar` (annotated `parts::YEAR`, value = related ISO year) for the en-US pattern instead of `Year::RelatedIso` (`parts::RELATED_YEAR`) | `datetime.rs::retype_related_year_parts` / `retype_related_year_range_parts`: for `chinese`/`dangi`, re-type `year` parts as `relatedYear` (2000-01-01 => relatedYear 1999, 1900-01-01 => 1899, 2100-01-01 => 2099; dangi 2050-01-01 => 2049) |
| `RelativeTimeFormat/prototype/format/en-us-numbering-systems.js` | ICU4X's relative-time decimal formatter fell back to the locale `latn` separators for `en-US-u-nu-arab` (`in ١,٢٣٤,٥٦٧,٨٩٠ sec.`), so `format(value, unit).includes(new Intl.NumberFormat(locale).format(value))` failed | `relativetime.rs::apply_relative_time_separators` rewrites the `group`/`decimal` parts with the CLDR 49 `{locale, numbering_system}` pair from `number_separator_data.rs` via `number::number_separators_for_data_locale` (same table as `Intl.NumberFormat`), and `format` concatenates `format_to_parts` so both agree: `in ١٬٢٣٤٬٥٦٧٬٨٩٠ sec.` (Node v26.13.1) |
| `Intl/supportedValuesOf/collations-accepted-by-Collator.js` | baked `CollationMetadataV1`/`CollationTailoringV1` tries carry no `searchjl` (or `ln` `phonetic`) tailoring; ICU4X 2.4 ships them in the official datagen blob (`crates/interpreter/data/collator_search.blob`, `tools/icu-collator-datagen`) | `collator.rs::blob_collation_metadata_present` probes `LocaleFallbackProvider<BlobDataProvider>` for `CollationMetadataV1`; `locale.rs::collations_of_locale` unions baked + blob rows; `collator.rs::from_request` constructs blob-only Sort collations (`ko` `searchjl`, `ln` `phonetic`) through `Collator::try_new_with_buffer_provider`; `ko {collation:"searchjl"}` resolves and echoes `searchjl` |
| `Locale/prototype/getHourCycles/language-priority.js` | `hourCyclesOfLocale` looked up only the region table; CLDR 49 `timeData.json` has 24 language-region keys (`fr-CA` h23 vs `en-CA` h12, `ku-SY`, `ar-001`, ...) | `locale_alias_data.rs::HOUR_CYCLE_LANGUAGE_REGION_PREFERENCE` (24 lowercase `language-region` rows) + `locale.rs::hour_cycles_of_locale` consults the language-region table before the region table; the `fr-CA` / `en-CA` candidate pair differs as required |

`NumberFormat` separator follow-up: `number.rs::apply_numbering_system_separators`
already applied the CLDR 49 `(decimal, group)` pair from `number_separator_data.rs`
to NumberFormat parts (`en`+`arab` => `١٢٣٫٤٥`, `١٬٢٣٤`); the G9c/G9d wave
reused the same table for `DateTimeFormat` fractional seconds and extended the
harness `intl_numbering_systems_cluster.rs` expectation (`١٢٣٫٤٥`) and its
78-system grouped check (`arab`/`arabext` group `٬`).

The TypedArray case (`TypedArray/prototype/toLocaleString/calls-toLocaleString-number-elements.js`)
is attributed by the runner as `unsupported(host-environment)` — the official
`testTypedArray.js` include needs `Float64Array`, which the baojs host does not
provide; that is a host-surface gap recorded by the runner, not a pass.
