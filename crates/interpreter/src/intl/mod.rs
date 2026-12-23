//! ECMA-402 Intl service module backed by ICU4X 2.4.x (pure Rust, no C deps),
//! wired into the JS runtime as the `Intl` namespace object.
//!
//! The service layer (`locale`/`collator`/`datetime`/`number`/`plurals`/
//! `segmenter`/`list`/`displaynames`/`relativetime`/`supported_values`) owns
//! the Rust-side structures and ICU4X formatting primitives; the `js_*`
//! modules construct the ECMA-402 objects and methods on top of them.
//!
//! Coverage against ECMA-402 (evidence in `docs/intl-gap-evidence.md` and
//! `docs/icu4x-evaluation.md`):
//! - **Delivered**: `Intl.Locale` (+ all Locale-info methods), `Collator`
//!   (incl. `usage: "search"` over the official ICU4X datagen blob
//!   `data/collator_search.blob`, REQ-BAOJS-026), `DateTimeFormat` (incl.
//!   `dateStyle`/`timeStyle`, `timeZone`/`timeZoneName` through the jiff IANA
//!   TZDB bridge, `formatToParts`/`formatRange`), `NumberFormat`
//!   (decimal/compact/percent/currency/unit/scientific/engineering +
//!   `signDisplay`/`roundingMode`/digit options/`formatToParts`; unit style
//!   over the CLDR 49 unit-pattern tables in `units_data.rs` with ECMA-402
//!   sanctioned unit identifiers validated in `units.rs`), `PluralRules`
//!   (+`selectRange`), `ListFormat` (+`formatToParts`), `Segmenter`,
//!   `DisplayNames` (all seven `type`s: ICU4X multi formatters plus CLDR
//!   tables for currency/calendar/dateTimeField), `RelativeTimeFormat`,
//!   `getCanonicalLocales`, and `supportedValuesOf` (REQ-BAOJS-035:
//!   calendar/collation/currency/numberingSystem/timeZone/unit backed by
//!   ICU4X/CLDR data).
//! - **Honest boundaries** (never fabricated; evidence in
//!   `docs/intl-gap-evidence.md` §2/§3): supportedValuesOf reports only values
//!   with real implementation data — 78 CLDR 49 simple-digit numbering systems
//!   (`numbering_digits_data.rs`: 23 with compiled ICU4X `DecimalDigitsV1`
//!   data plus 55 rendered through the `NumberFormat` digit remap; the 19
//!   algorithmic rows and `finance`/`native`/`traditio` are excluded), 306 ISO
//!   4217 currencies with CLDR `en` display names, 12
//!   collation tailorings with `CollationMetadataV1` data (`ducet` has none),
//!   the primary IANA TZDB identifiers visible to jiff's database, and the 45
//!   sanctioned simple unit identifiers. Unit style rejects non-sanctioned
//!   CLDR unit ids per `IsWellFormedUnitIdentifier`.
//!
//! @trace REQ-PURE-015 @trace REQ-BAOJS-007 @trace REQ-BAOJS-035
mod collator;
mod datetime;
mod displaynames;
mod displaynames_data;
mod error;
mod js_collator;
mod js_datetime;
mod js_displaynames;
mod js_install;
mod js_list;
mod js_locale;
mod js_number;
mod js_plurals;
mod js_relativetime;
mod js_segmenter;
mod js_support;
mod list;
mod locale;
mod locale_alias_data;
mod number;
mod numbering_digits_data;
mod plurals;
mod relativetime;
mod segmenter;
mod supported_values;
mod units;
mod units_data;
mod unsupported;

pub use collator::{
    CollatorCaseFirst, CollatorOptionsIn, CollatorSensitivity, CollatorUsage, IntlCollator,
};
pub use datetime::{
    ComponentLength, DateRange, DateTimeFormat, DateTimeFormatOptions, DateTimeParts,
    FormatToPartsEntry, Style, TimeZoneName,
};
pub use displaynames::{DisplayNames, DisplayNamesFallback, DisplayNamesStyle, DisplayNamesType};
pub use error::{IntlError, UnsupportedReason};
pub use list::{IntlListFormat, ListFormatOptions, ListStyle, ListType};
pub use locale::{CaseFirstOption, HourCycleOption, LocaleOptions};
pub use locale::{
    apply_options, base_name, canonicalize, get_canonical_locales, has_keyword, locale_from,
    maximize, minimize, parse_locale, property,
};
pub use number::{
    CurrencyDisplay, CurrencySign, NumberFormat, NumberFormatOptions, NumberFormatStyle,
    NumberNotation, NumberUseGrouping, RoundingMode, SignDisplay, UnitDisplay,
};
pub use plurals::{IntlPluralRules, PluralCategory, PluralRuleKind, PluralRuleType};
pub use relativetime::{RelativeTimeFormat, RelativeTimeStyle, RelativeTimeUnit};
pub use segmenter::{
    GraphemeSegmenter, Segment, SegmenterGranularity, SentenceSegment, SentenceSegmenter,
    WordSegment, WordSegmenter, containing_utf16,
};
pub use supported_values::supported_values_of;
pub use unsupported::UnsupportedApi;

/// Installs the `Intl` namespace on the realm global. Called from
/// `builtins::install` while both prototype objects are still owned.
pub(crate) use js_install::install_intl;
pub(crate) use js_locale::locale_instance_tag;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_shared;
#[cfg(test)]
mod tests_supported_values;
