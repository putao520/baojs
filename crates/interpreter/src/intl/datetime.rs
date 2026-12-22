//! DateTimeFormat for the Intl service module, backed by ICU4X 2.4.x.
//!
//! Coverage against ECMA-402 (docs/icu4x-evaluation.md §4.2):
//! - **A (direct)**: weekday/era/year/month/day/hour/minute/second,
//!   dayPeriod, fractionalSecondDigits, dateStyle/timeStyle (host-mapped to
//!   fieldset lengths), `format`, `formatToParts`, `formatRange`,
//!   `resolvedOptions`.
//! - **Component mapping (`DateTimeFieldBag`)**: when no dateStyle/timeStyle
//!   is requested, options are mapped through ICU4X 2.4's
//!   `fieldbag::DateTimeFieldBag::to_field_set_builder`
//!   (`icu_datetime-2.4.0/src/fieldbag/conversion.rs`), taking the official
//!   best-fit field-set/length/alignment/year-style/time-precision/zone-style
//!   selection. In particular:
//!   - `year+day` without a month (including `weekday+year+day`) uses ICU4X's
//!     best fit (`yd` -> `DateFields::YMD`, `ydE` -> `DateFields::YMDE`,
//!     implying the month) rather than failing closed. This is ICU4X-observable
//!     behavior, not a claim of Node/ICU C++ parity (Node formats `"2021
//!     (day: 11)"`; ICU4X formats `"Jul 11, 2021"` for `en`).
//!   - `era` selects `YearStyle::WithEra` whenever present (`era` alone or
//!     `era+year` -> `DateFields::Y` + `WithEra`; `era+month` -> `YM` +
//!     `WithEra`). ICU4X's field sets model era presence (short "AD") rather
//!     than the ECMA-402 era width (`long`/`short`/`narrow`); this is the
//!     library's observable behavior.
//!   - ECMA-402 default date fields: when no dateStyle/timeStyle and neither
//!     date fields (weekday/era/year/month/day) nor time fields
//!     (dayPeriod/hour/minute/second/fractionalSecondDigits/timeStyle) are
//!     requested, `year`/`month`/`day` default to `"numeric"` (so
//!     `new Intl.DateTimeFormat('en')`, `{timeZone}`, `{timeZoneName}` produce
//!     the default YMD date, e.g. `"7/11/2021"` / `"7/11/2021, PDT"` at
//!     2021-07-11T19:00Z). Only genuinely time-only component sets
//!     (`date_fields == None`) take the time-only path.
//! - **A (direct, jiff-backed)**: `timeZone` / `timeZoneName`. ICU4X 2.4
//!   itself ships no time zone database, so the IANA TZDB data source is the
//!   jiff 0.2 crate (exact pin, `PRD-REQ-BAOJS-016`) wired into ICU4X through
//!   the official `unstable_jiff_0_2` bridge (`icu_time-2.4.0/src/jiff.rs`,
//!   `icu_datetime-2.4.0/src/jiff.rs`). A requested `timeZone` is validated
//!   against ICU4X's IANA identifier table (`IanaParserExtended`, all 599
//!   Zone and Link names) — unknown and non-IANA names are a `RangeError` — and
//!   canonicalized per ECMA-402 7th edition (June 2020) §6.4.2, the ES2020
//!   scope of PRD-REQ-BAOJS-010 AC2 / REQ-BAOJS-007 AC1: ASCII case is
//!   normalized to the IANA Zone spelling (`asia/tokyo` -> `Asia/Tokyo`),
//!   Link names map to their Zone (`Australia/Canberra` -> `Australia/Sydney`),
//!   and `Etc/UTC` / `Etc/GMT` map to `UTC`; the resulting Zone canonical
//!   spelling is preserved (`Asia/Tokyo`). This matches node v26.13.1
//!   (`Australia/Canberra` -> `Australia/Sydney`, `Etc/GMT`/`Etc/UTC`/`GMT`
//!   -> `UTC`). The post-ES2020 `canonical-tz` feature (preserving the
//!   requested Link identifier, e.g. pinned `canonicalize-timezone.js` /
//!   `canonicalize-utc-timezone.js`) is outside the ES2020 scope and is not
//!   implemented. The jiff TZDB supplies offset/transition data, with a
//!   fallback to the ICU canonical Zone target so minimal host tzdb instances
//!   without backward links still resolve known Link names. The
//!   epoch-millisecond input is converted with
//!   `jiff::Timestamp::from_millisecond(...).to_zoned(tz)`, and the zoned
//!   formatter renders through `DateTimeFormatter<CompositeFieldSet>` with the
//!   ICU4X zone field sets selected by `timeZoneName`. `formatRange` with
//!   `timeZoneName` renders through `DateRangeFormatter<CompositeFieldSet>`
//!   unless host composition is required (below). `formatRange` with only
//!   `timeZone` converts both endpoints to the zone's local civil fields and
//!   renders the zone-free `CompositeDateTimeFieldSet` range over them (the
//!   zone option acts as a conversion, exactly like ECMA-402 requires when no
//!   zone field is shown). A literal `UTC` time zone with no `timeZoneName`
//!   (and the default zone option) is an identity conversion handled on the
//!   zone-free path, so the full ECMA-262 TimeClip range (years
//!   -271821..=275760) is formattable without jiff's ±9999 timestamp limit.
//!   IANA names (through ICU4X's IANA table + jiff's TZDB) and ECMA-402 UTC
//!   offset time zone identifiers (`±HH`, `±HHMM`, `±HH:MM`, normalized to
//!   `±HH:MM`; seconds forms are rejected) are accepted. Offset zones use a
//!   jiff fixed-offset zone; ICU4X renders their zone-name fields through the
//!   localized-offset fallback (matching node v26.13.1 for non-zero offsets).
//!   A zero offset (`+00:00`) resolves to jiff's `UTC` zone, so its specific
//!   zone-name fields read as UTC rather than as an offset zone: this data
//!   boundary is registered rather than hidden.
//! - **Host composition over ICU4X glue data**: ICU4X 2.4's field-set builder
//!   rejects calendar-period field sets (`Y`/`YM`/`M`) combined with time or a
//!   zone (`icu_datetime-2.4.0/src/builder.rs` `build_date_and_time` /
//!   `build_date`; the `DateTimeFieldBag` conversion works around this by
//!   promoting calendar periods to `YMD`, upstream #8531), and its `DateZone`
//!   glue data has no `en` entries (falling back to `und` `"{1} {2}"`, which
//!   would print `"July 2021 PDT"` instead of the CLDR/ICU date+zone separator
//!   `"July 2021 at PDT"`). Baojs therefore composes calendar-period date
//!   fields with time/zone (and any date-only field set with `timeZoneName`)
//!   from separate ICU4X date/time/zone field-set formatters joined with
//!   ICU4X's own baked glue patterns loaded from
//!   `icu::datetime::provider::Baked` (`DatetimePatternsGlueV1`, selected via
//!   `marker_attrs::pattern_marker_attr_for_glue` and
//!   `GlueType::{DateTime, DateTimeZone}`; placeholder semantics follow
//!   `icu_datetime-2.4.0/src/raw/neo.rs`: 0 = time, 1 = date, 2 = zone).
//!   For date+zone with no time field the localized zone string occupies the
//!   second (`0`) slot of the `DateTime` glue pattern, which reproduces the
//!   CLDR `dateTimeFormats` join (en long `"{1} at {0}"`, medium/short
//!   `"{1}, {0}"`; verified against node v26.13.1 for en/fr/de/es/ru/ar and
//!   ICU4X's baked zh/ja fallback `"{1} {0}"`). No separator or pattern is
//!   hand-written; every literal comes from the baked ICU4X glue data.
//!   `format`, `formatToParts` and `formatRange` share the same composition
//!   writer. Host-composed `formatRange` collapses equal endpoints by field
//!   granularity (mirroring `range/formatter_impl.rs::contains_difference`)
//!   and otherwise formats both endpoints with the same composer and joins
//!   them with ICU4X's baked range glue (`DatetimePatternsRangeGlueV1`,
//!   placeholder 0 = start, 1 = end; en falls back to `"{0}\u{2009}–\u{2009}{1}"`).
//!
//! Default time zone: ECMA-402 leaves the default `timeZone` host-defined.
//! Baojs has no host time-zone channel (no OS `TZ` resolution layer feeding
//! the Intl service), so the default is pinned to `"UTC"` and reported as
//! `"UTC"` by `resolvedOptions().timeZone`. This is a deliberate, explicit
//! decision, not an inferred host value.
//!
//! Known limitations (honest, typed — never fabricated):
//! - `TimeClip` bounds (±8.64e15 ms) are enforced before conversion. On the
//!   zone-free path (including the default and literal-UTC identity zone),
//!   every TimeClip-reachable date is built with `Date::try_from_fields`
//!   (`VALID_RD_RANGE` years ±999999, `icu_calendar-2.4.0/src/calendar_arithmetic.rs`),
//!   so ECMA-262 years -271821..275760 format through the proleptic
//!   Gregorian / BCE-CE era rules (pinned test262
//!   `DateTimeFormat/prototype/format/proleptic-gregorian-calendar.js` and
//!   near-time-boundary tests). On the zone-aware path jiff's `Timestamp`
//!   still covers years -9999..=9999, so out-of-range zoned instants surface
//!   as `InvalidValue` (`RangeError`).
//! - `formatRange` with `timeZoneName` on the native (non-composed) path uses
//!   `DateRangeFormatter<CompositeFieldSet>`; ICU4X's range difference treats
//!   two `jiff::Zoned` inputs at distinct `ZoneNameTimestamp`s as incomparable,
//!   so such ranges fall back to formatting both endpoints fully. The
//!   host-composed path does the same fallback using ICU4X's range glue, except
//!   equal-granularity endpoints collapse to the start format. Both paths first
//!   apply ECMA-402 `dateFieldsPracticallyEqual` (`CivilStamp::equal_at` at the
//!   displayed-field granularity plus `rendered_parts_equal`): practically
//!   equal endpoints emit the single-date output / all-`shared` range parts
//!   (pinned test262 `DateTimeFormat/prototype/formatRange/date-same-returns-single-date.js`).
//! - `hour12: true` resolves through ICU4X's `Hour::from_prefs` Clock12
//!   region rule (`ja` -> h11; `hourCycle-default.js`); the same
//!   likely-subtag-maximized preferences are used for formatting when the
//!   resolved cycle is h11.
//! - `era` width (`long`/`short`/`narrow`) is not represented by ICU4X field
//!   sets (`YearStyle::WithEra` renders the locale's short era).
//! - ICU4X 2.4 has no `h24` hour field (`provider/fields/symbols.rs`
//!   `Hour::from_prefs` maps `Clock24` to `H23`). `hourCycle: "h24"` is
//!   resolved and echoed as `"h24"` by `resolvedOptions` while formatting
//!   uses the H23 hour field (midnight renders `00`, not `24`).
//! - Option values for `calendar` / `numberingSystem` are validated and
//!   resolved through `ResolveLocale`; supported `numberingSystem` values are
//!   the 23 systems with ICU4X compiled `DecimalDigitsV1` data
//!   (`supported_values.rs`), so a well-formed but data-less system resolves
//!   to the locale default.
//! - Flexible `dayPeriod` widths (`narrow`/`short`/`long`, i.e. CLDR `B` day
//!   periods such as "in the evening") are not representable by ICU4X 2.4
//!   field sets: `FieldSetBuilder` / `RawOptions` have no day-period slot and
//!   `fieldbag/conversion.rs` ignores `DateTimeFieldBag.day_period` (only
//!   promoting it to hour precision). The option is read, validated, echoed by
//!   `resolvedOptions`, and mapped into `DateTimeFieldBag.day_period`;
//!   formatted output uses the locale's AM/PM (or 24-hour) time pattern.
//! - Calendar resolution through ICU4X `FormattableAnyCalendar` falls back to
//!   the locale's default calendar for identifiers it does not carry (notably
//!   `iso8601` and `islamic-rgsa`); `resolvedOptions` echoes the ResolveLocale
//!   `ca` value while formatting uses ICU4X's selected calendar.
//! - `resolvedOptions` echoes the resolved/effective option values; ICU4X's
//!   best-fit component mapping may format additional fields (for example
//!   `weekday+year+month` maps to `DateFields::YMDE` and renders the implied
//!   day even though `resolvedOptions` only reports weekday/year/month).
//! - `formatMatcher` is read and validated (`basic` / `best fit`) at its
//!   specified option position, but ICU4X field-set selection is always
//!   best-fit; the option is otherwise ignored.
//! - `formatRange` with `timeZoneName` uses ICU4X's range patterns on the
//!   native path and formats both endpoints fully with the baked range glue on
//!   the composed path; no extra cross-endpoint `timeZoneName` merging is
//!   applied beyond ICU4X's range-pattern capability (honest boundary).
//! - `formatRange` for host-composed calendar-period + time (+ zone) uses full
//!   endpoint formatting + ICU4X range glue rather than ICU's compressed
//!   greatest-difference range patterns (those require a composite field set
//!   ICU4X 2.4 does not provide for calendar-period fields).
//!
//! @trace REQ-BAOJS-025 @trace REQ-BAOJS-007 @trace PRD-REQ-BAOJS-016
use crate::intl::error::IntlError;
use crate::intl::locale::{self, HourCycleOption, LocaleMatcher};
use icu::calendar::types::DateFields as CalendarDateFields;
use icu::calendar::{Date, Iso};
use icu::datetime::fieldbag::DateTimeFieldBag;
use icu::datetime::fieldbag::field::{
    Day, DayPeriod, Era, FractionalSecondDigits, Hour, HourKind, Minute, Month, Second,
    TimeZoneName as FieldTimeZoneName, Weekday, Year,
};
use icu::datetime::fieldsets::builder::{DateFields, FieldSetBuilder, ZoneStyle};
use icu::datetime::fieldsets::enums::{CompositeDateTimeFieldSet, CompositeFieldSet};
use icu::datetime::input::{DateTime, Time};
use icu::datetime::options::{Length, TimePrecision, YearStyle};
use icu::datetime::provider::Baked;
use icu::datetime::provider::fields::components::Bag;
use icu::datetime::provider::names::DatetimeNamesWeekdayV1;
use icu::datetime::provider::pattern::GenericPatternItem;
use icu::datetime::provider::range_patterns::DatetimePatternsRangeGlueV1;
use icu::datetime::provider::semantic_skeletons::marker_attrs::{
    self, GlueType, PatternLength, pattern_marker_attr_for_glue,
};
use icu::datetime::provider::semantic_skeletons::{DatetimePatternsGlueV1, GluePattern};
use icu::datetime::range::DateRangeFormatter;
use icu::datetime::{
    DateTimeFormatter, DateTimeFormatterPreferences, FormattedDateTime, NoCalendarFormatter,
};
use icu::locale::extensions::unicode::Value;
use icu::locale::fallback::LocaleFallbacker;
use icu::locale::preferences::extensions::unicode::keywords::{
    CalendarAlgorithm, HourCycle as IcuHourCycle, NumberingSystem,
};
use icu_provider::prelude::{
    DataIdentifierBorrowed, DataLocale, DataMarkerAttributes, DataMarkerExt, DataProvider,
    DataRequest,
};
use writeable::{Part, PartsWrite, Writeable};

include!("short_year_data.rs");

/// Range part annotations matching `icu::datetime::parts::{RANGE_START, RANGE_END}`.
const RANGE_START_PART: Part = Part {
    category: "datetime",
    value: "startRange",
};
const RANGE_END_PART: Part = Part {
    category: "datetime",
    value: "endRange",
};

/// The default and reported host time zone (see the module docs: baojs has no
/// host time-zone channel, so the host-defined default is pinned to UTC).
const DEFAULT_TIME_ZONE: &str = "UTC";

/// The ECMA-262 `TimeClip` bound: `8.64 × 10^15` milliseconds either side of
/// the epoch (exact in f64 because it is below 2^53).
const MAX_TIME_MILLISECONDS: f64 = 8.64e15;

/// The ECMA-402 `DateTimeFormat` options this implementation accepts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DateTimeFormatOptions {
    pub date_style: Option<Style>,
    pub time_style: Option<Style>,
    pub weekday: Option<ComponentLength>,
    pub era: Option<ComponentLength>,
    pub year: Option<ComponentLength>,
    pub month: Option<ComponentLength>,
    pub day: Option<ComponentLength>,
    pub hour: Option<ComponentLength>,
    pub minute: Option<ComponentLength>,
    pub second: Option<ComponentLength>,
    pub fractional_second_digits: Option<u8>,
    pub day_period: Option<ComponentLength>,
    /// `hour12` is accepted and mapped onto an effective hour cycle; the
    /// resolved value is echoed through `options()`.
    pub hour12: Option<bool>,
    /// Requested IANA time zone. Resolved by `jiff::tz::TimeZone::get`;
    /// undefined means the pinned `"UTC"` default. Invalid or unknown names
    /// fail with `IntlError::InvalidValue` (ECMA-402 `RangeError`).
    pub time_zone: Option<String>,
    /// Requested `timeZoneName` style (one of the six ECMA-402 values), mapped
    /// onto the matching ICU4X zone field set.
    pub time_zone_name: Option<TimeZoneName>,
    /// Requested, validated `hourCycle` option (`h11`, `h12`, `h23`, `h24`).
    /// A present `hour12` option takes precedence over it per
    /// CreateDateTimeFormat (ECMA-402 §11.1.2).
    pub hour_cycle: Option<HourCycleOption>,
    /// Requested, validated and canonicalized `calendar` option (Unicode `ca`
    /// keyword value, e.g. `gregory` / `islamic-civil`).
    pub calendar: Option<String>,
    /// Requested, validated and lowercased `numberingSystem` option (Unicode
    /// `nu` keyword value, e.g. `latn` / `arab`).
    pub numbering_system: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Full,
    Long,
    Medium,
    Short,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentLength {
    Numeric,
    TwoDigit,
    Long,
    Short,
    Narrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeZoneName {
    Long,
    Short,
    ShortOffset,
    LongOffset,
    ShortGeneric,
    LongGeneric,
}

/// The resolved ECMA-402 DateTimeFormat state computed at construction:
/// effective component options (with `ToDateTimeOptions` defaults applied) plus
/// the `ResolveLocale` results echoed by `resolvedOptions`.
#[derive(Debug, Clone)]
pub struct DateTimeFormatResolution {
    /// Effective component options (requested options plus default
    /// year/month/day when no style or explicit component was supplied).
    pub options: DateTimeFormatOptions,
    /// `[[Locale]]` from ResolveLocale (matched locale with retained
    /// supported/requested Unicode extension fields).
    pub locale: String,
    /// `[[Calendar]]` resolved through the `ca` extension/option.
    pub calendar: String,
    /// `[[NumberingSystem]]` resolved through the `nu` extension/option.
    pub numbering_system: String,
    /// `[[HourCycle]]`, present exactly when the resolved format has an hour
    /// slot (`hour` requested or `timeStyle` supplied).
    pub hour_cycle: Option<HourCycleOption>,
    /// `resolvedOptions().hour12` derived from `hour_cycle` (`h11`/`h12` map
    /// to `true`, `h23`/`h24` to `false`).
    pub hour12: Option<bool>,
    /// The ICU4X data locale derived from the resolved preferences; the
    /// weekday-width rewrite loads baked name data at this locale.
    data_locale: DataLocale,
    /// The input locale used to resolve CLDR short-year width
    /// (`SHORT_YEAR_FOUR_DIGIT`) and the CLDR decimal separator for
    /// `fractionalSecondDigits` (`number_separators_for_data_locale`).
    locale_preference_locale: DataLocale,
}

/// One `formatRangeToParts` entry: ECMA-402 `{ type, value, source }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeFormatToPartsEntry {
    pub part_type: &'static str,
    pub value: String,
    pub source: &'static str,
}

/// The date/time field values an ECMA-402 `Date` maps onto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTimeParts {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nanosecond: u32,
}

impl Default for DateTimeParts {
    fn default() -> Self {
        Self {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            nanosecond: 0,
        }
    }
}

/// One `formatToParts` entry: ECMA-402 `{ type, value }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatToPartsEntry {
    pub part_type: &'static str,
    pub value: String,
}

/// The resolved IANA time zone for a zoned `DateTimeFormat`.
///
/// `canonical_name` follows ECMA-402 7th edition (June 2020) §6.4.2
/// CanonicalizeTimeZoneName (the ES2020 scope): ASCII case is normalized to
/// the IANA Zone spelling (`"asia/tokyo"` -> `"Asia/Tokyo"`), Link names map
/// to their Zone (`"Australia/Canberra"` -> `"Australia/Sydney"`), and
/// `Etc/UTC` / `Etc/GMT` map to `"UTC"`. Post-ES2020 `canonical-tz`
/// identifier preservation is not applied. The jiff zone provides the
/// offset/transition data.
#[derive(Debug)]
pub struct ResolvedTimeZone {
    zone: jiff::tz::TimeZone,
    canonical_name: String,
}

/// A built `DateTimeFormat`.
#[derive(Debug)]
pub enum DateTimeFormat {
    /// The general (calendar-aware) path. The field set is the zone-free
    /// `CompositeDateTimeFieldSet`, which is what a plain `DateTime` input
    /// satisfies; the zone-bearing `CompositeFieldSet` would require a
    /// `ZonedDateTime`.
    Composite(
        DateTimeFormatter<CompositeDateTimeFieldSet>,
        DateTimeFormatResolution,
    ),
    /// The time-only path, which carries no calendar.
    TimeOnly(
        NoCalendarFormatter<icu::datetime::fieldsets::T>,
        DateTimeFormatResolution,
    ),
    /// The zone-aware path: a `CompositeFieldSet` (date/time/zone members)
    /// formatted from a `jiff::Zoned` input. Selected whenever a `timeZone`
    /// or `timeZoneName` option is present and the shape is natively
    /// representable by an ICU4X composite field set.
    Zoned(
        DateTimeFormatter<CompositeFieldSet>,
        DateTimeFormatResolution,
        ResolvedTimeZone,
    ),
    /// Host-composed path over ICU4X glue data (calendar-period date fields
    /// with time/zone, or date-only fields with `timeZoneName`). The third
    /// member is `Some` when a zone option converted the input (or supplied a
    /// zone name); it is `None` for zone-free calendar-period + time shapes.
    Composed(
        ComposedFormatter,
        DateTimeFormatResolution,
        Option<ResolvedTimeZone>,
    ),
}

/// Internal construction bundle: the public resolution snapshot plus the ICU4X
/// preferences and glue data locale derived from it.
struct BuildResolution {
    resolution: DateTimeFormatResolution,
    prefs: DateTimeFormatterPreferences,
    data_locale: DataLocale,
}

impl DateTimeFormat {
    /// Builds a formatter from the locale tag and the ECMA-402 option bag.
    /// `timeZone` is resolved through jiff's IANA TZDB (unknown names are
    /// `InvalidValue`, i.e. `RangeError`) and `timeZoneName` selects the
    /// matching ICU4X zone field set.
    pub fn new(locale_tag: &str, options: &DateTimeFormatOptions) -> Result<Self, IntlError> {
        Self::new_with_locales(&[locale_tag.to_owned()], LocaleMatcher::BestFit, options)
    }

    /// Builds a formatter from the requested locale list (ECMA-402
    /// `ResolveLocale` over the shared locale layer) and the option bag.
    pub(crate) fn new_with_locales(
        requested_locales: &[String],
        locale_matcher: LocaleMatcher,
        options: &DateTimeFormatOptions,
    ) -> Result<Self, IntlError> {
        let BuildResolution {
            resolution,
            prefs,
            data_locale,
        } = resolve_datetime_format(requested_locales, locale_matcher, options)?;
        let (builder, style_mode) = resolve_builder(&resolution.options, &resolution.calendar)?;
        let zone_requested = !is_identity_time_zone(&resolution.options);
        let date_fields = builder.date_fields;

        if date_fields.is_none() {
            if zone_requested {
                let resolved = resolve_time_zone(resolution.options.time_zone.as_deref())?;
                let field_set = builder.build_composite().map_err(|_| {
                    IntlError::InvalidValue("inconsistent date/time options".into())
                })?;
                let formatter: DateTimeFormatter<CompositeFieldSet> =
                    DateTimeFormatter::try_new(prefs, field_set)
                        .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                return Ok(Self::Zoned(formatter, resolution, resolved));
            }
            if style_mode {
                let length = builder.length.unwrap_or_default();
                let precision = builder.time_precision.unwrap_or(TimePrecision::Minute);
                // `fieldsets::T` has no `Default`; the length constructors are the
                // only way to name a skeleton without spelling every option.
                let field_set =
                    icu::datetime::fieldsets::T::for_length(length).with_time_precision(precision);
                let formatter = NoCalendarFormatter::try_new(prefs, field_set)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                return Ok(Self::TimeOnly(formatter, resolution));
            }
            let field_set = builder
                .build_composite_datetime()
                .map_err(|_| IntlError::InvalidValue("inconsistent date/time options".into()))?;
            let formatter: DateTimeFormatter<CompositeDateTimeFieldSet> =
                DateTimeFormatter::try_new(prefs, field_set)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
            return Ok(Self::Composite(formatter, resolution));
        }

        if uses_host_composition(&builder) {
            let resolved_zone = if zone_requested {
                Some(resolve_time_zone(resolution.options.time_zone.as_deref())?)
            } else {
                None
            };
            let composed = build_composed_formatter(prefs, &data_locale, &builder)?;
            return Ok(Self::Composed(composed, resolution, resolved_zone));
        }

        if zone_requested {
            let resolved = resolve_time_zone(resolution.options.time_zone.as_deref())?;
            let field_set = builder
                .build_composite()
                .map_err(|_| IntlError::InvalidValue("inconsistent date/time options".into()))?;
            let formatter: DateTimeFormatter<CompositeFieldSet> =
                DateTimeFormatter::try_new(prefs, field_set)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
            return Ok(Self::Zoned(formatter, resolution, resolved));
        }

        let field_set = builder
            .build_composite_datetime()
            .map_err(|_| IntlError::InvalidValue("inconsistent date/time options".into()))?;
        let formatter: DateTimeFormatter<CompositeDateTimeFieldSet> =
            DateTimeFormatter::try_new(prefs, field_set)
                .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
        Ok(Self::Composite(formatter, resolution))
    }

    /// Formats a `DateTimeParts` into its string form.
    ///
    /// For a zone-aware formatter the parts are the UTC civil fields of the
    /// instant (the same convention the zone-free path uses) and are converted
    /// to the resolved zone before rendering.
    pub fn format(&self, parts: &DateTimeParts) -> Result<String, IntlError> {
        let entries = self.format_to_parts(parts)?;
        Ok(entries
            .into_iter()
            .map(|entry| entry.value)
            .collect::<String>())
    }

    /// Formats an epoch-millisecond value (ECMA-402 `Date` time value) into
    /// its string form, applying `TimeClip` (truncation toward zero and the
    /// ±8.64e15 ms bound) and, for zone-aware formatters, the zone
    /// conversion.
    pub fn format_millis(&self, milliseconds: f64) -> Result<String, IntlError> {
        let entries = self.format_to_parts_millis(milliseconds)?;
        Ok(entries
            .into_iter()
            .map(|entry| entry.value)
            .collect::<String>())
    }

    /// `formatToParts`: the string split into `{ type, value }` entries using
    /// ICU4X's `writeable::Part` annotations. Adjacent same-part runs are
    /// coalesced; an unannotated run becomes `{ type: "literal" }`.
    pub fn format_to_parts(
        &self,
        parts: &DateTimeParts,
    ) -> Result<Vec<FormatToPartsEntry>, IntlError> {
        let (entries, displayed_day) = match self {
            Self::Composite(formatter, _) => {
                let datetime = DateTime {
                    date: date_from_parts(parts)?,
                    time: time_from_parts(parts)?,
                };
                let entries = collect_parts(|collector| {
                    formatter.format(&datetime).write_to_parts(collector)
                })?;
                (entries, parts.clone())
            }
            Self::TimeOnly(formatter, _) => {
                date_from_parts(parts)?;
                let time = time_from_parts(parts)?;
                let entries =
                    collect_parts(|collector| formatter.format(&time).write_to_parts(collector))?;
                (entries, parts.clone())
            }
            Self::Zoned(formatter, _, resolved) => {
                let zoned = zoned_from_parts(&resolved.zone, parts)?;
                let entries =
                    collect_parts(|collector| formatter.format(&zoned).write_to_parts(collector))?;
                (entries, CivilStamp::from_zoned(&zoned).to_parts())
            }
            Self::Composed(formatter, _, resolved_zone) => {
                let input = composed_input_from_parts(resolved_zone.as_ref(), parts)?;
                let value = formatter.build_value(&input.local, input.zoned.as_ref())?;
                let entries = collect_parts(|collector| value.write_to_parts(collector))?;
                (entries, input.stamp.to_parts())
            }
        };
        self.postprocess_parts(&displayed_day, entries)
    }

    /// `formatToParts` over an epoch-millisecond input (see `format_millis`).
    pub fn format_to_parts_millis(
        &self,
        milliseconds: f64,
    ) -> Result<Vec<FormatToPartsEntry>, IntlError> {
        let (entries, displayed_day) = match self {
            Self::Zoned(formatter, _, resolved) => {
                let zoned = zoned_from_millis(&resolved.zone, milliseconds)?;
                let entries =
                    collect_parts(|collector| formatter.format(&zoned).write_to_parts(collector))?;
                (entries, CivilStamp::from_zoned(&zoned).to_parts())
            }
            Self::Composed(formatter, _, resolved_zone) => {
                let input = composed_input_from_millis(resolved_zone.as_ref(), milliseconds)?;
                let value = formatter.build_value(&input.local, input.zoned.as_ref())?;
                let entries = collect_parts(|collector| value.write_to_parts(collector))?;
                (entries, input.stamp.to_parts())
            }
            Self::Composite(..) | Self::TimeOnly(..) => {
                let parts = epoch_millis_to_parts(time_clip(milliseconds)?);
                return self.format_to_parts(&parts);
            }
        };
        self.postprocess_parts(&displayed_day, entries)
    }

    /// Shared post-processing for single-date parts: hour/dayPeriod drop,
    /// weekday width restoration, fractional-second decimal separator,
    /// short-style year width and East-Asian `relatedYear` re-typing.
    fn postprocess_parts(
        &self,
        displayed_day: &DateTimeParts,
        entries: Vec<FormatToPartsEntry>,
    ) -> Result<Vec<FormatToPartsEntry>, IntlError> {
        let entries = maybe_drop_hour_dayperiod(self.options(), entries);
        let entries = retype_weekday_width_parts(
            self.options(),
            &self.resolution().data_locale,
            weekday_from_parts(displayed_day),
            entries,
        )?;
        let entries = retype_fractional_second_decimal(
            &self.resolution().locale_preference_locale,
            self.resolved_numbering_system(),
            entries,
        );
        let entries = retype_short_year_parts(
            self.options(),
            &self.resolution().locale_preference_locale,
            self.resolved_calendar(),
            self.resolved_numbering_system(),
            entries,
        );
        let entries = retype_related_year_parts(self.resolved_calendar(), entries);
        Ok(normalize_narrow_no_break_space_parts(entries))
    }

    /// The effective options echoed by ECMA-402 `resolvedOptions`.
    pub fn options(&self) -> &DateTimeFormatOptions {
        &self.resolution().options
    }

    fn resolution(&self) -> &DateTimeFormatResolution {
        match self {
            Self::Composite(_, resolution)
            | Self::TimeOnly(_, resolution)
            | Self::Zoned(_, resolution, _)
            | Self::Composed(_, resolution, _) => resolution,
        }
    }

    /// The resolved `[[Locale]]` from ResolveLocale.
    pub fn resolved_locale(&self) -> &str {
        &self.resolution().locale
    }

    /// The resolved `[[Calendar]]` identifier.
    pub fn resolved_calendar(&self) -> &str {
        &self.resolution().calendar
    }

    /// The resolved `[[NumberingSystem]]` identifier.
    pub fn resolved_numbering_system(&self) -> &str {
        &self.resolution().numbering_system
    }

    /// The resolved `[[HourCycle]]`, absent when the format has no hour slot.
    pub fn resolved_hour_cycle(&self) -> Option<HourCycleOption> {
        self.resolution().hour_cycle
    }

    /// The `resolvedOptions().hour12` boolean derived from the hour cycle.
    pub fn resolved_hour12(&self) -> Option<bool> {
        self.resolution().hour12
    }

    /// The effective, canonicalized IANA time zone reported by
    /// `resolvedOptions().timeZone`. Formatters built without a zone option
    /// report the pinned UTC default; zoned formatters report the resolved
    /// canonical identifier.
    pub fn resolved_time_zone(&self) -> &str {
        match self {
            Self::Composite(_, _) | Self::TimeOnly(_, _) => DEFAULT_TIME_ZONE,
            Self::Zoned(_, _, resolved) => &resolved.canonical_name,
            Self::Composed(_, _, resolved) => {
                resolved.as_ref().map_or(DEFAULT_TIME_ZONE, |resolved| {
                    resolved.canonical_name.as_str()
                })
            }
        }
    }
}

/// Host-composed date/time/zone formatters over baked ICU4X glue data.
#[derive(Debug)]
pub struct ComposedFormatter {
    date: DateTimeFormatter<CompositeDateTimeFieldSet>,
    time: Option<DateTimeFormatter<CompositeDateTimeFieldSet>>,
    zone: Option<DateTimeFormatter<CompositeFieldSet>>,
    glue: &'static GluePattern<'static>,
}

impl ComposedFormatter {
    fn build_value<'a>(
        &'a self,
        local: &DateTime<Iso>,
        zoned: Option<&jiff::Zoned>,
    ) -> Result<ComposedValue<'a>, IntlError> {
        let date = self.date.format(local);
        let time = match &self.time {
            Some(formatter) => Some(formatter.format(local)),
            None => None,
        };
        let zone = match (&self.zone, zoned) {
            (Some(formatter), Some(zoned)) => Some(formatter.format(zoned)),
            (Some(_), None) => {
                return Err(IntlError::InvalidValue(
                    "time zone name requested without a zoned input".into(),
                ));
            }
            (None, _) => None,
        };
        Ok(ComposedValue {
            glue: self.glue,
            date,
            time,
            zone,
        })
    }
}

struct ComposedValue<'a> {
    glue: &'static GluePattern<'static>,
    date: FormattedDateTime<'a>,
    time: Option<FormattedDateTime<'a>>,
    zone: Option<FormattedDateTime<'a>>,
}

impl Writeable for ComposedValue<'_> {
    fn write_to_parts<S: PartsWrite + ?Sized>(&self, sink: &mut S) -> std::fmt::Result {
        write_composed_parts(
            sink,
            self.glue,
            &self.date,
            self.time.as_ref(),
            self.zone.as_ref(),
        )
    }
}

struct ComposedRangeOutput<'a> {
    glue: &'static GluePattern<'static>,
    start: ComposedValue<'a>,
    end: ComposedValue<'a>,
}

impl Writeable for ComposedRangeOutput<'_> {
    fn write_to_parts<S: PartsWrite + ?Sized>(&self, sink: &mut S) -> std::fmt::Result {
        for item in self.glue.pattern.items.iter() {
            match item {
                GenericPatternItem::Literal(ch) => sink.write_char(ch)?,
                GenericPatternItem::Placeholder(0) => {
                    sink.with_part(RANGE_START_PART, |sink| self.start.write_to_parts(sink))?
                }
                GenericPatternItem::Placeholder(1) => {
                    sink.with_part(RANGE_END_PART, |sink| self.end.write_to_parts(sink))?
                }
                GenericPatternItem::Placeholder(_) => return Err(std::fmt::Error),
            }
        }
        Ok(())
    }
}

fn write_composed_parts<S: PartsWrite + ?Sized>(
    sink: &mut S,
    glue: &GluePattern<'_>,
    date: &FormattedDateTime<'_>,
    time: Option<&FormattedDateTime<'_>>,
    zone: Option<&FormattedDateTime<'_>>,
) -> std::fmt::Result {
    for item in glue.pattern.items.iter() {
        match item {
            GenericPatternItem::Literal(ch) => sink.write_char(ch)?,
            GenericPatternItem::Placeholder(0) => {
                if let Some(time) = time {
                    time.write_to_parts(sink)?;
                } else if let Some(zone) = zone {
                    zone.write_to_parts(sink)?;
                } else {
                    return Err(std::fmt::Error);
                }
            }
            GenericPatternItem::Placeholder(1) => date.write_to_parts(sink)?,
            GenericPatternItem::Placeholder(2) => {
                if let Some(zone) = zone {
                    zone.write_to_parts(sink)?;
                } else {
                    return Err(std::fmt::Error);
                }
            }
            GenericPatternItem::Placeholder(_) => return Err(std::fmt::Error),
        }
    }
    Ok(())
}

/// A local civil snapshot used for host-composed range endpoint comparison.
#[derive(Clone, Copy)]
struct CivilStamp {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    nanosecond: u32,
}

impl CivilStamp {
    fn from_parts(parts: &DateTimeParts) -> Self {
        Self {
            year: parts.year,
            month: parts.month,
            day: parts.day,
            hour: parts.hour,
            minute: parts.minute,
            second: parts.second,
            nanosecond: parts.nanosecond,
        }
    }

    fn from_zoned(zoned: &jiff::Zoned) -> Self {
        Self {
            year: i32::from(zoned.year()),
            month: zoned.month() as u8,
            day: zoned.day() as u8,
            hour: zoned.hour() as u8,
            minute: zoned.minute() as u8,
            second: zoned.second() as u8,
            nanosecond: zoned.subsec_nanosecond() as u32,
        }
    }

    /// The civil fields as `DateTimeParts` (UTC civil encoding of the local
    /// displayed date, used for date-dependent post-processing such as the
    /// weekday-width rewrite).
    fn to_parts(self) -> DateTimeParts {
        DateTimeParts {
            year: self.year,
            month: self.month,
            day: self.day,
            hour: self.hour,
            minute: self.minute,
            second: self.second,
            nanosecond: self.nanosecond,
        }
    }

    /// ECMA-402 `dateFieldsPracticallyEqual` at the pattern's granularity:
    /// every calendar/time field at or above the smallest displayed field is
    /// compared, and fields below it are ignored. This matches ICU4C, which
    /// keeps a year difference visible even when the pattern only shows the
    /// month (node v26.13.1: `{month:'long'}` July 2021 -> July 2022 renders
    /// the range) while collapsing a sub-displayed-precision difference
    /// (node v26.13.1: `{minute,second}` 1 ms apart renders the single date,
    /// and `fractionalSecondDigits: 3` keeps the 1 ms difference).
    fn equal_at(self, other: &Self, granularity: RangeGranularity) -> bool {
        let date_equal =
            self.year == other.year && self.month == other.month && self.day == other.day;
        let subsecond_equal = |digits: u8| {
            let divisor = 10_u32.pow(9 - u32::from(digits));
            self.nanosecond / divisor == other.nanosecond / divisor
        };
        match granularity {
            RangeGranularity::Year => self.year == other.year,
            RangeGranularity::Month => self.year == other.year && self.month == other.month,
            RangeGranularity::Day => date_equal,
            RangeGranularity::Hour => date_equal && self.hour == other.hour,
            RangeGranularity::Minute => {
                date_equal && self.hour == other.hour && self.minute == other.minute
            }
            RangeGranularity::Second => {
                date_equal
                    && self.hour == other.hour
                    && self.minute == other.minute
                    && self.second == other.second
            }
            RangeGranularity::Subsecond(digits) => {
                date_equal
                    && self.hour == other.hour
                    && self.minute == other.minute
                    && self.second == other.second
                    && subsecond_equal(digits)
            }
        }
    }
}

struct ComposedInput {
    local: DateTime<Iso>,
    zoned: Option<jiff::Zoned>,
    stamp: CivilStamp,
}

fn composed_input_from_parts(
    resolved_zone: Option<&ResolvedTimeZone>,
    parts: &DateTimeParts,
) -> Result<ComposedInput, IntlError> {
    match resolved_zone {
        Some(resolved) => {
            let zoned = zoned_from_parts(&resolved.zone, parts)?;
            let local = local_datetime_from_zoned(&zoned)?;
            let stamp = CivilStamp::from_zoned(&zoned);
            Ok(ComposedInput {
                local,
                zoned: Some(zoned),
                stamp,
            })
        }
        None => {
            let local = datetime_from_parts(parts)?;
            let stamp = CivilStamp::from_parts(parts);
            Ok(ComposedInput {
                local,
                zoned: None,
                stamp,
            })
        }
    }
}

fn composed_input_from_millis(
    resolved_zone: Option<&ResolvedTimeZone>,
    milliseconds: f64,
) -> Result<ComposedInput, IntlError> {
    match resolved_zone {
        Some(resolved) => {
            let zoned = zoned_from_millis(&resolved.zone, milliseconds)?;
            let local = local_datetime_from_zoned(&zoned)?;
            let stamp = CivilStamp::from_zoned(&zoned);
            Ok(ComposedInput {
                local,
                zoned: Some(zoned),
                stamp,
            })
        }
        None => {
            let parts = epoch_millis_to_parts(time_clip(milliseconds)?);
            let local = datetime_from_parts(&parts)?;
            let stamp = CivilStamp::from_parts(&parts);
            Ok(ComposedInput {
                local,
                zoned: None,
                stamp,
            })
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RangeDifference {
    None,
    Second,
    Minute,
    Hour,
    Day,
    Month,
    Year,
}

#[derive(Clone, Copy)]
enum RangeGranularity {
    Hour,
    Minute,
    Second,
    /// Fractional-second precision with the displayed digit count (1..=9).
    Subsecond(u8),
    Day,
    Month,
    Year,
}

impl RangeGranularity {
    fn threshold(self) -> RangeDifference {
        match self {
            Self::Hour => RangeDifference::Hour,
            Self::Minute => RangeDifference::Minute,
            Self::Second | Self::Subsecond(_) => RangeDifference::Second,
            Self::Day => RangeDifference::Day,
            Self::Month => RangeDifference::Month,
            Self::Year => RangeDifference::Year,
        }
    }
}

fn civil_difference(start: CivilStamp, end: CivilStamp) -> RangeDifference {
    if start.year != end.year {
        return RangeDifference::Year;
    }
    if start.month != end.month {
        return RangeDifference::Month;
    }
    if start.day != end.day {
        return RangeDifference::Day;
    }
    if start.hour != end.hour {
        return RangeDifference::Hour;
    }
    if start.minute != end.minute {
        return RangeDifference::Minute;
    }
    if start.second != end.second || start.nanosecond != end.nanosecond {
        return RangeDifference::Second;
    }
    RangeDifference::None
}

fn range_granularity(builder: &FieldSetBuilder) -> RangeGranularity {
    if let Some(precision) = builder.time_precision {
        return match precision {
            TimePrecision::Hour => RangeGranularity::Hour,
            TimePrecision::Minute | TimePrecision::MinuteOptional => RangeGranularity::Minute,
            TimePrecision::Second => RangeGranularity::Second,
            TimePrecision::Subsecond(digits) => RangeGranularity::Subsecond(digits.into()),
            _ => RangeGranularity::Minute,
        };
    }
    match builder.date_fields {
        Some(DateFields::Y) => RangeGranularity::Year,
        Some(DateFields::M | DateFields::YM) => RangeGranularity::Month,
        _ => RangeGranularity::Day,
    }
}

fn format_composed_range_parts(
    composed: &ComposedRange,
    start: ComposedInput,
    end: ComposedInput,
) -> Result<Vec<RangeFormatToPartsEntry>, IntlError> {
    let start_value = composed
        .formatters
        .build_value(&start.local, start.zoned.as_ref())?;
    let difference = civil_difference(start.stamp, end.stamp);
    if difference < composed.granularity.threshold() {
        return collect_range_parts(|collector| start_value.write_to_parts(collector));
    }
    let end_value = composed
        .formatters
        .build_value(&end.local, end.zoned.as_ref())?;
    let output = ComposedRangeOutput {
        glue: composed.range_glue,
        start: start_value,
        end: end_value,
    };
    collect_range_parts(|collector| output.write_to_parts(collector))
}

fn collect_parts(
    write: impl FnOnce(&mut PartCollector) -> std::fmt::Result,
) -> Result<Vec<FormatToPartsEntry>, IntlError> {
    let mut collector = PartCollector::default();
    write(&mut collector)
        .map_err(|_| IntlError::InvalidValue("formatToParts write failed".into()))?;
    Ok(collector.finish())
}

/// Re-sources the ECMA-402 range parts produced by ICU4X's greatest-difference
/// patterns so that parts the selected CLDR range pattern emits only once carry
/// `source: "shared"`.
///
/// ECMA-402 `PartitionDateTimeRangePattern` assigns `source` by region of the
/// range pattern: a part of a repeated (differing) field is
/// `startRange`/`endRange`, while a part emitted once for both endpoints is
/// `shared`. CLDR builds the range pattern by splitting the skeleton's
/// single-date pattern at the repeated field(s), so the pattern's *repeated*
/// field types are exactly the field types occurring in **both** annotated runs
/// of the parts ICU4X returns, and everything outside the repeated-field span is
/// shared.
///
/// ICU4X's writers differ: `Symmetric` leaves the shared parts unannotated and
/// wraps only the differing field in `RANGE_START`/`RANGE_END` (already
/// correct), while `FullRange` wraps the whole start side (shared prefix +
/// repeated field + separator literal) and the whole end side (repeated field +
/// shared suffix), and its `Fallback` form appends the baked range glue between
/// two fully formatted sides. This pass is idempotent over both: the
/// repeated-field span is derived from the field types shared by the two runs,
/// so shapes whose runs share every field type (`Symmetric` and `Fallback`) keep
/// their field annotations untouched, and the separator literal — which no run
/// carries as a field — keeps its existing `shared` source.
///
/// Node v26.13.1 measurements this reproduces:
/// - `en-US` `{year,month:"short",day}` 2019-01-03..05:
///   `shared:month:"Jan"|shared:literal:" "|startRange:day:"3"|<glue>|
///   endRange:day:"5"|shared:literal:", "|shared:year:"2019"`;
/// - the same options across months: month/day per-side, trailing
///   `", "`+year shared;
/// - `en-US` default numeric Y/M/D: all field types occur in both runs, so no
///   field is re-sourced (`1/3/2019<glue>1/5/2019`);
/// - `en` `{hour,minute}` 10:30..11:15: hour/minute per-side, trailing
///   `" "`+`dayPeriod:AM` shared;
/// - `de` `{year,month,day}` 2019-01-03..05: `startRange:day:"03"|shared` glue
///   `" – "|endRange:day:"05"|shared:".01.2019"`.
fn share_common_range_parts(entries: Vec<RangeFormatToPartsEntry>) -> Vec<RangeFormatToPartsEntry> {
    let Some(start_first) = entries
        .iter()
        .position(|entry| entry.source == "startRange")
    else {
        return entries;
    };
    let Some(end_first) = entries.iter().position(|entry| entry.source == "endRange") else {
        return entries;
    };
    // Only the clean one-start-run/one-end-run shape is handled. Anything else
    // (for example the mixed date-plus-time range that prints shared date parts
    // ahead of the time range) keeps ICU4X's own annotations.
    if start_first != 0 || end_first == 0 {
        return entries;
    }
    let Some(start_last) = entries[..end_first]
        .iter()
        .rposition(|entry| entry.source == "startRange")
    else {
        return entries;
    };
    // Between the two runs only the shared literal separator may sit.
    if entries[start_last + 1..end_first]
        .iter()
        .any(|entry| entry.source != "shared" || entry.part_type != "literal")
    {
        return entries;
    }
    let end_last = entries
        .iter()
        .rposition(|entry| entry.source == "endRange")
        .unwrap_or(end_first);
    if entries[end_last + 1..]
        .iter()
        .any(|entry| entry.source != "shared")
    {
        return entries;
    }

    let start_types = field_types(&entries[..end_first]);
    let end_types = field_types(&entries[end_first..=end_last]);
    let is_repeated = |part_type: &str| {
        start_types.iter().any(|kind| *kind == part_type)
            && end_types.iter().any(|kind| *kind == part_type)
    };

    let mut entries = entries;
    let start_repeated: Vec<usize> = (start_first..end_first)
        .filter(|index| {
            entries[*index].part_type != "literal" && is_repeated(entries[*index].part_type)
        })
        .collect();
    if let (Some(first), Some(last)) = (start_repeated.first(), start_repeated.last()) {
        for entry in &mut entries[start_first..*first] {
            entry.source = "shared";
        }
        for entry in &mut entries[*last + 1..end_first] {
            entry.source = "shared";
        }
    }
    let end_repeated: Vec<usize> = (end_first..=end_last)
        .filter(|index| {
            entries[*index].part_type != "literal" && is_repeated(entries[*index].part_type)
        })
        .collect();
    if let (Some(first), Some(last)) = (end_repeated.first(), end_repeated.last()) {
        for entry in &mut entries[end_first..*first] {
            entry.source = "shared";
        }
        for entry in &mut entries[*last + 1..=end_last] {
            entry.source = "shared";
        }
    }
    entries
}

/// The distinct non-literal part types of a part run.
fn field_types(entries: &[RangeFormatToPartsEntry]) -> Vec<&'static str> {
    let mut types = Vec::new();
    for entry in entries {
        if entry.part_type != "literal" && !types.contains(&entry.part_type) {
            types.push(entry.part_type);
        }
    }
    types
}

/// Joins the two endpoints of a time-only range with ICU4X's baked range glue.
/// The per-endpoint parts come from the single-date formatter (which already
/// applied `maybe_drop_hour_dayperiod`), so this only assigns the ECMA-402
/// `source` values: `startRange` for the start side, `shared` for the glue
/// literal, `endRange` for the end side.
fn join_time_only_range(
    start_parts: Vec<FormatToPartsEntry>,
    end_parts: Vec<FormatToPartsEntry>,
    range_glue: &GluePattern<'_>,
) -> Vec<RangeFormatToPartsEntry> {
    let mut out: Vec<RangeFormatToPartsEntry> = start_parts
        .into_iter()
        .map(|part| RangeFormatToPartsEntry {
            part_type: part.part_type,
            value: part.value,
            source: "startRange",
        })
        .collect();
    let glue: String = range_glue
        .pattern
        .items
        .iter()
        .filter_map(|item| match item {
            GenericPatternItem::Literal(ch) => Some(ch),
            GenericPatternItem::Placeholder(_) => None,
        })
        .collect();
    out.push(RangeFormatToPartsEntry {
        part_type: "literal",
        value: glue,
        source: "shared",
    });
    out.extend(end_parts.into_iter().map(|part| RangeFormatToPartsEntry {
        part_type: part.part_type,
        value: part.value,
        source: "endRange",
    }));
    out
}

fn collect_range_parts(
    write: impl FnOnce(&mut PartCollector) -> std::fmt::Result,
) -> Result<Vec<RangeFormatToPartsEntry>, IntlError> {
    let mut collector = PartCollector::default();
    write(&mut collector)
        .map_err(|_| IntlError::InvalidValue("formatRangeToParts write failed".into()))?;
    Ok(collector.finish_range())
}

/// The single-date part sequences of the two endpoints are identical.
///
/// Used together with [`CivilStamp::equal_at`]: the civil comparison rejects
/// a year difference even when a month-only pattern renders identical text,
/// and this part comparison rejects endpoints that share the compared civil
/// fields but display a different zone name (for example the two sides of a
/// DST fall-back hour).
fn rendered_parts_equal(start: &[FormatToPartsEntry], end: &[FormatToPartsEntry]) -> bool {
    start.len() == end.len()
        && start
            .iter()
            .zip(end)
            .all(|(start, end)| start.part_type == end.part_type && start.value == end.value)
}

/// Item C (ECMA-402 / test262 `fractionalSecondDigits`): ICU4X 2.4's
/// `TimePrecision::has_hour()` is always true, so a field set that requests
/// only `minute`/`second`/`fractionalSecondDigits` (no `hour`, no `timeStyle`)
/// still renders an hour part and, under an h12 cycle, a dayPeriod. ECMA-402
/// does not show hour or dayPeriod unless they were requested, so the
/// formatted parts are post-processed to drop the `hour` and `dayPeriod`
/// parts together with the literal separators adjacent to them.
fn should_drop_hour_dayperiod(options: &DateTimeFormatOptions) -> bool {
    (options.minute.is_some()
        || options.second.is_some()
        || options.fractional_second_digits.is_some())
        && options.hour.is_none()
        && options.time_style.is_none()
}

/// Marks the `hour`/`dayPeriod` entries and any `literal` entry immediately
/// adjacent to one of them for removal.
fn removal_mask(parts: &[(String, &'static str)]) -> Vec<bool> {
    let n = parts.len();
    let mut remove = vec![false; n];
    for (i, (_, part_type)) in parts.iter().enumerate() {
        if *part_type == "hour" || *part_type == "dayPeriod" {
            remove[i] = true;
        }
    }
    for (i, (_, part_type)) in parts.iter().enumerate() {
        if *part_type == "literal" {
            let adjacent = (i > 0 && remove[i - 1]) || (i + 1 < n && remove[i + 1]);
            if adjacent {
                remove[i] = true;
            }
        }
    }
    remove
}

fn drop_hour_dayperiod_parts(parts: Vec<FormatToPartsEntry>) -> Vec<FormatToPartsEntry> {
    let pairs: Vec<(String, &'static str)> = parts
        .iter()
        .map(|p| (p.value.clone(), p.part_type))
        .collect();
    let remove = removal_mask(&pairs);
    parts
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !remove[*i])
        .map(|(_, p)| p)
        .collect()
}

fn drop_hour_dayperiod_range_parts(
    parts: Vec<RangeFormatToPartsEntry>,
) -> Vec<RangeFormatToPartsEntry> {
    let pairs: Vec<(String, &'static str)> = parts
        .iter()
        .map(|p| (p.value.clone(), p.part_type))
        .collect();
    let remove = removal_mask(&pairs);
    parts
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !remove[*i])
        .map(|(_, p)| p)
        .collect()
}

fn maybe_drop_hour_dayperiod(
    options: &DateTimeFormatOptions,
    parts: Vec<FormatToPartsEntry>,
) -> Vec<FormatToPartsEntry> {
    if should_drop_hour_dayperiod(options) {
        drop_hour_dayperiod_parts(parts)
    } else {
        parts
    }
}

/// Replaces U+202F NARROW NO-BREAK SPACE with U+0020 SPACE in formatted
/// text, matching the engine compatibility behavior of Node v26.13.1 (V8
/// `Replace202F`, https://crbug.com/1414292) and JavaScriptCore
/// (`replaceNarrowNoBreakSpaceOrThinSpaceWithNormalSpace`) for the ICU 72+
/// change that moved the AM/PM separator to U+202F. The engine's
/// `format`/`formatToParts`/`formatRange`/`formatRangeToParts` output therefore
/// uses ASCII space before day periods (`"02:35:06 AM"`), matching the pinned
/// test262 `DateTimeFormat/prototype/format/numbering-system.js` hanidec
/// expectation `"〇二:三五:〇六 AM"`. U+2009 THIN SPACE is NOT normalized:
/// Node v26.13.1 keeps it in range separators (`"02:03\u{2009}–\u{2009}02:13"`)
/// and zh-Hant date-time joins.
fn normalize_narrow_no_break_space(text: &str) -> String {
    text.replace('\u{202f}', " ")
}

fn normalize_narrow_no_break_space_parts(
    entries: Vec<FormatToPartsEntry>,
) -> Vec<FormatToPartsEntry> {
    entries
        .into_iter()
        .map(|entry| FormatToPartsEntry {
            part_type: entry.part_type,
            value: normalize_narrow_no_break_space(&entry.value),
        })
        .collect()
}

fn normalize_narrow_no_break_space_range_parts(
    entries: Vec<RangeFormatToPartsEntry>,
) -> Vec<RangeFormatToPartsEntry> {
    entries
        .into_iter()
        .map(|entry| RangeFormatToPartsEntry {
            part_type: entry.part_type,
            value: normalize_narrow_no_break_space(&entry.value),
            source: entry.source,
        })
        .collect()
}

fn maybe_drop_hour_dayperiod_range(
    options: &DateTimeFormatOptions,
    parts: Vec<RangeFormatToPartsEntry>,
) -> Vec<RangeFormatToPartsEntry> {
    if should_drop_hour_dayperiod(options) {
        drop_hour_dayperiod_range_parts(parts)
    } else {
        parts
    }
}

/// Validates an ECMA-402 `timeZone` option string at its option-read position
/// (offset identifier or IANA name; invalid values are `InvalidValue` /
/// `RangeError`). The formatter constructor resolves the same identifier again
/// to build the `ResolvedTimeZone`.
pub(crate) fn validate_time_zone_identifier(identifier: &str) -> Result<(), IntlError> {
    resolve_time_zone(Some(identifier)).map(|_| ())
}

/// Parses an ECMA-402 UTC offset time zone identifier (`±HH`, `±HHMM`,
/// `±HH:MM` with hours 00..=23 and minutes 00..=59; seconds forms are
/// rejected). Returns the signed offset in minutes, with `-00:00` normalized
/// to `0`.
fn parse_offset_time_zone_identifier(identifier: &str) -> Option<i32> {
    let bytes = identifier.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1_i32,
        b'-' => -1_i32,
        _ => return None,
    };
    let rest = identifier[1..].as_bytes();
    let (hours, minutes) = match rest.len() {
        2 => (parse_two_digits(&rest[0..2])?, 0),
        4 => (
            parse_two_digits(&rest[0..2])?,
            parse_two_digits(&rest[2..4])?,
        ),
        5 if rest[2] == b':' => (
            parse_two_digits(&rest[0..2])?,
            parse_two_digits(&rest[3..5])?,
        ),
        _ => return None,
    };
    if hours > 23 || minutes > 59 {
        return None;
    }
    let total = sign * (hours * 60 + minutes);
    Some(if total == 0 { 0 } else { total })
}

fn parse_two_digits(bytes: &[u8]) -> Option<i32> {
    if bytes.len() != 2 || !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() {
        return None;
    }
    Some(i32::from(bytes[0] - b'0') * 10 + i32::from(bytes[1] - b'0'))
}

/// ECMA-402 FormatOffsetTimeZoneIdentifier: `±HH:MM` with two-digit zero
/// padding; a zero offset always takes the `+` sign.
fn format_offset_time_zone_identifier(minutes: i32) -> String {
    let sign = if minutes >= 0 { '+' } else { '-' };
    let absolute = minutes.abs();
    format!("{sign}{:02}:{:02}", absolute / 60, absolute % 60)
}

fn resolve_time_zone(requested: Option<&str>) -> Result<ResolvedTimeZone, IntlError> {
    let Some(name) = requested else {
        return Ok(ResolvedTimeZone {
            zone: jiff::tz::TimeZone::UTC,
            canonical_name: DEFAULT_TIME_ZONE.to_owned(),
        });
    };
    if let Some(offset_minutes) = parse_offset_time_zone_identifier(name) {
        let canonical_name = format_offset_time_zone_identifier(offset_minutes);
        let offset = jiff::tz::Offset::from_seconds(offset_minutes * 60)
            .map_err(|_| IntlError::InvalidValue(format!("invalid timeZone `{name}`")))?;
        return Ok(ResolvedTimeZone {
            zone: jiff::tz::TimeZone::fixed(offset),
            canonical_name,
        });
    }
    // ECMA-402 7th edition (June 2020) §6.4.2 CanonicalizeTimeZoneName,
    // the ES2020 scope pinned by PRD-REQ-BAOJS-010 AC2 / REQ-BAOJS-007 AC1:
    // validate the identifier against the IANA TZDB (every Zone and Link name;
    // non-IANA names such as `Factory`, ICU legacy aliases, and BCP-47 zone
    // codes are rejected), normalize ASCII case (`asia/tokyo` ->
    // `Asia/Tokyo`), map Link names to their Zone (for example
    // `Australia/Canberra` -> `Australia/Sydney`), and special-case
    // `Etc/UTC` / `Etc/GMT` to `UTC`. The resulting Zone canonical spelling is
    // preserved (`Asia/Tokyo`). This matches node v26.13.1 resolvedOptions
    // (`Australia/Canberra` -> `Australia/Sydney`, `Etc/GMT`/`Etc/UTC`/`GMT`
    // -> `UTC`). Post-ES2020 `canonical-tz` (identifier preservation) is out
    // of the ES2020 scope and not implemented here.
    //
    // The identifier table comes from ICU4X's IanaParserExtended (all 599
    // IANA names, `icu_time_data`); its canonical Zone name also supplies the
    // jiff TZDB lookup fallback for Link names such as `Pacific/Truk` that
    // minimal host tzdb instances without `tzdata-legacy` omit. The zone
    // conversion itself still uses jiff's TZDB and its ECMA-402 primary
    // identifier metadata (`primary_iana_name`).
    let iana_parser = icu::time::zone::iana::IanaParserExtended::new();
    let iana_record = iana_parser.parse(name);
    if iana_record.time_zone.is_unknown() {
        return Err(IntlError::InvalidValue(format!(
            "invalid timeZone `{name}`"
        )));
    }
    let zone = jiff::tz::TimeZone::get(name)
        .or_else(|_| jiff::tz::TimeZone::get(iana_record.canonical))
        .map_err(|_| IntlError::InvalidValue(format!("invalid timeZone `{name}`")))?;
    // The ES2020 special-case rule is explicit even though jiff's primary
    // identifier metadata already maps these Zone names to `UTC`.
    let canonical_name = match zone.primary_iana_name() {
        Some("Etc/UTC" | "Etc/GMT") => "UTC".to_owned(),
        Some(canonical) => canonical.to_owned(),
        None => {
            return Err(IntlError::InvalidValue(format!(
                "invalid timeZone `{name}`"
            )));
        }
    };
    Ok(ResolvedTimeZone {
        zone,
        canonical_name,
    })
}

/// Whether the formatter displays a zone name: an explicit `timeZoneName`
/// option, or a `timeStyle` whose CLDR time pattern carries a zone field
/// (`full` => `zzzz` specific long, `long` => `z` specific short).
fn displays_zone_name(options: &DateTimeFormatOptions) -> bool {
    options.time_zone_name.is_some()
        || matches!(options.time_style, Some(Style::Full | Style::Long))
}

/// Whether the requested zone is an identity conversion the formatter can
/// perform without a zoned (jiff) input: no zone option, or the literal
/// `"UTC"` with no displayed zone name. This keeps ECMA-262's full ±8.64e15 ms
/// date range formattable (jiff's `Timestamp` only covers years ±9999), while
/// `resolvedOptions().timeZone` still reports `"UTC"` from the zone-free
/// path.
fn is_identity_time_zone(options: &DateTimeFormatOptions) -> bool {
    !displays_zone_name(options)
        && match options.time_zone.as_deref() {
            None => true,
            Some(name) => name.eq_ignore_ascii_case("UTC"),
        }
}

fn zone_style_for(style: TimeZoneName) -> ZoneStyle {
    // ECMA-402 `timeZoneName` values map one-to-one onto ICU4X zone field
    // sets (`icu_datetime-2.4.0/src/fieldsets.rs`):
    // - long/short: specific non-location long/short ("Pacific Standard Time"/"PST")
    // - longOffset/shortOffset: localized offset long/short ("GMT-08:00"/"GMT-8")
    // - longGeneric/shortGeneric: generic non-location long/short ("Pacific Time"/"PT")
    match style {
        TimeZoneName::Long => ZoneStyle::SpecificLong,
        TimeZoneName::Short => ZoneStyle::SpecificShort,
        TimeZoneName::ShortOffset => ZoneStyle::LocalizedOffsetShort,
        TimeZoneName::LongOffset => ZoneStyle::LocalizedOffsetLong,
        TimeZoneName::ShortGeneric => ZoneStyle::GenericShort,
        TimeZoneName::LongGeneric => ZoneStyle::GenericLong,
    }
}

fn date_from_parts(parts: &DateTimeParts) -> Result<Date<Iso>, IntlError> {
    // ECMA-262 dates span ±8.64e15 ms (ISO years -271821..=275760), while
    // `Date::try_new_iso` is a convenience constructor limited to
    // `CONSTRUCTOR_YEAR_RANGE` (-9999..=9999). `Date::try_from_fields` checks
    // the fundamental `VALID_RD_RANGE` (-999999..=999999), so it constructs
    // every TimeClip-reachable date and leaves the formatter to convert the
    // fields into the resolved calendar (ECMA-402 proleptic Gregorian /
    // BCE-CE era rendering).
    let mut fields = CalendarDateFields::default();
    fields.extended_year = Some(parts.year);
    fields.ordinal_month = Some(parts.month);
    fields.day = Some(parts.day);
    Date::try_from_fields(fields, Default::default(), Iso)
        .map_err(|_| IntlError::InvalidValue("invalid date".into()))
}

fn time_from_parts(parts: &DateTimeParts) -> Result<Time, IntlError> {
    Time::try_new(parts.hour, parts.minute, parts.second, parts.nanosecond)
        .map_err(|_| IntlError::InvalidValue("invalid time".into()))
}

/// Builds the zone-free ICU4X `DateTime<Iso>` from UTC civil fields.
fn datetime_from_parts(parts: &DateTimeParts) -> Result<DateTime<Iso>, IntlError> {
    Ok(DateTime {
        date: date_from_parts(parts)?,
        time: time_from_parts(parts)?,
    })
}

/// Converts a `jiff::Zoned` into ICU4X's zone-free `DateTime<Iso>` holding
/// its local wall-clock fields (the zone conversion has already been applied
/// by jiff).
fn local_datetime_from_zoned(zoned: &jiff::Zoned) -> Result<DateTime<Iso>, IntlError> {
    let parts = DateTimeParts {
        year: i32::from(zoned.year()),
        month: zoned.month() as u8,
        day: zoned.day() as u8,
        hour: zoned.hour() as u8,
        minute: zoned.minute() as u8,
        second: zoned.second() as u8,
        nanosecond: zoned.subsec_nanosecond() as u32,
    };
    Ok(DateTime {
        date: date_from_parts(&parts)?,
        time: time_from_parts(&parts)?,
    })
}

fn has_explicit_date_components(options: &DateTimeFormatOptions) -> bool {
    options.weekday.is_some()
        || options.era.is_some()
        || options.year.is_some()
        || options.month.is_some()
        || options.day.is_some()
}

/// Applies the ECMA-402 `ToDateTimeOptions` default date fields: when no
/// style is present and none of the date trigger options (`weekday`, `year`,
/// `month`, `day`) or time trigger options (`dayPeriod`, `hour`, `minute`,
/// `second`, `fractionalSecondDigits`) is set, year/month/day default to
/// "numeric". `era` and `timeZoneName` do not suppress the default date
/// fields (ECMA-402 §11.1.2 `needDefaults`).
fn effective_options(options: &DateTimeFormatOptions) -> DateTimeFormatOptions {
    let has_style = options.date_style.is_some() || options.time_style.is_some();
    if has_style {
        return options.clone();
    }
    let has_date_trigger = options.weekday.is_some()
        || options.year.is_some()
        || options.month.is_some()
        || options.day.is_some();
    let has_time_trigger = options.day_period.is_some()
        || options.hour.is_some()
        || options.minute.is_some()
        || options.second.is_some()
        || options.fractional_second_digits.is_some();
    if !has_date_trigger && !has_time_trigger {
        let mut effective = options.clone();
        effective.year = Some(ComponentLength::Numeric);
        effective.month = Some(ComponentLength::Numeric);
        effective.day = Some(ComponentLength::Numeric);
        effective
    } else {
        options.clone()
    }
}

/// Resolves the ICU4X field-set builder for the already-effective ECMA-402
/// options. Style mode (dateStyle/timeStyle) keeps its explicit style mapping;
/// component mode goes through `DateTimeFieldBag`'s official best-fit
/// conversion.
fn resolve_builder(
    options: &DateTimeFormatOptions,
    calendar: &str,
) -> Result<(FieldSetBuilder, bool), IntlError> {
    if options.date_style.is_some() || options.time_style.is_some() {
        let builder = style_builder(options, calendar)?;
        Ok((builder, true))
    } else {
        let builder = component_builder(options)?;
        Ok((builder, false))
    }
}

/// Resolves the requested locale list and option bag through the shared G2
/// `ResolveLocale` layer and builds ICU4X formatter preferences from the
/// resolved calendar / numbering system / hour cycle.
fn resolve_datetime_format(
    requested_locales: &[String],
    locale_matcher: LocaleMatcher,
    options: &DateTimeFormatOptions,
) -> Result<BuildResolution, IntlError> {
    let effective = effective_options(options);
    let (resolved, calendar, resolved_hc, numbering_system) = if effective.hour12.is_some() {
        // ECMA-402 CreateDateTimeFormat steps 14-15: a present `hour12` option
        // sets `[[hc]]` to null, so a requested `-u-hc-*` extension never
        // survives ResolveLocale (the null value clears the requested
        // extension and adds no new one). Dropping the `hc` relevant key
        // reproduces that without widening the shared ResolveLocale contract.
        let option_values = [
            ("ca", effective.calendar.clone()),
            ("nu", effective.numbering_system.clone()),
        ];
        let resolved = locale::resolve_locale(
            requested_locales,
            locale_matcher,
            &["ca", "nu"],
            &option_values,
            supported_datetime_values,
        )?;
        let calendar = resolved.values.first().cloned().flatten().ok_or_else(|| {
            IntlError::DataUnavailable("calendar resolution produced no value".into())
        })?;
        let numbering_system = resolved.values.get(1).cloned().flatten().ok_or_else(|| {
            IntlError::DataUnavailable("numberingSystem resolution produced no value".into())
        })?;
        (resolved, calendar, None, numbering_system)
    } else {
        let hour_cycle_option = effective
            .hour_cycle
            .map(|hour_cycle| hour_cycle_option_str(hour_cycle).to_owned());
        let option_values = [
            ("ca", effective.calendar.clone()),
            ("hc", hour_cycle_option),
            ("nu", effective.numbering_system.clone()),
        ];
        let resolved = locale::resolve_locale(
            requested_locales,
            locale_matcher,
            &["ca", "hc", "nu"],
            &option_values,
            supported_datetime_values,
        )?;
        let calendar = resolved.values.first().cloned().flatten().ok_or_else(|| {
            IntlError::DataUnavailable("calendar resolution produced no value".into())
        })?;
        let resolved_hc = resolved.values.get(1).cloned().flatten();
        let numbering_system = resolved.values.get(2).cloned().flatten().ok_or_else(|| {
            IntlError::DataUnavailable("numberingSystem resolution produced no value".into())
        })?;
        (resolved, calendar, resolved_hc, numbering_system)
    };

    let data_locale_parsed = locale::parse_locale(&resolved.data_locale)?;
    let mut prefs: DateTimeFormatterPreferences = data_locale_parsed.icu_locale().into();
    prefs.calendar_algorithm = Some(parse_calendar_algorithm(&calendar)?);
    prefs.numbering_system = Some(parse_numbering_system(&numbering_system)?);
    prefs.hour_cycle = match effective.hour12 {
        Some(true) => Some(IcuHourCycle::Clock12),
        Some(false) => Some(IcuHourCycle::Clock24),
        None => match resolved_hc.as_deref() {
            Some("h11") => Some(IcuHourCycle::H11),
            Some("h12") => Some(IcuHourCycle::H12),
            Some("h23") => Some(IcuHourCycle::H23),
            // ICU4X 2.4 has no `H24` hour field (it selects H23 for the
            // 24-hour clock); format with H23 while `resolvedOptions` echoes
            // the specified "h24" value. Registered honest boundary.
            Some("h24") => Some(IcuHourCycle::H23),
            None => None,
            Some(other) => {
                return Err(IntlError::InvalidValue(format!("hourCycle `{other}`")));
            }
        },
    };
    let data_locale = DatetimePatternsGlueV1::make_locale(prefs.locale_preferences);
    let locale_preference_locale = DataLocale::from(data_locale_parsed.icu_locale());

    let hour_slot_present = effective.hour.is_some() || effective.time_style.is_some();
    let hour_cycle = if hour_slot_present {
        match (effective.hour12, resolved_hc.as_deref()) {
            (None, Some("h24")) => Some(HourCycleOption::H24),
            (None, Some("h11")) => Some(HourCycleOption::H11),
            (None, Some("h12")) => Some(HourCycleOption::H12),
            (None, Some("h23")) => Some(HourCycleOption::H23),
            _ => Some(resolve_hour_cycle_from_prefs(hour_cycle_probe_prefs(
                &data_locale_parsed,
                &calendar,
                &numbering_system,
                effective.hour12,
            )?)?),
        }
    } else {
        None
    };
    let hour12 = hour_cycle
        .map(|hour_cycle| matches!(hour_cycle, HourCycleOption::H11 | HourCycleOption::H12));
    let effective_prefs =
        if effective.hour12 == Some(true) && hour_cycle == Some(HourCycleOption::H11) {
            // `hour12: true` requested an H11 clock (`ja` -> h11): format with the
            // same likely-subtag-maximized locale preferences used to resolve it
            // so the selected hour field is H11 instead of Clock12's default H12.
            hour_cycle_probe_prefs(
                &data_locale_parsed,
                &calendar,
                &numbering_system,
                effective.hour12,
            )?
        } else {
            prefs
        };
    Ok(BuildResolution {
        resolution: DateTimeFormatResolution {
            options: effective,
            locale: resolved.locale,
            calendar,
            numbering_system,
            hour_cycle,
            hour12,
            data_locale: data_locale.clone(),
            locale_preference_locale,
        },
        prefs: effective_prefs,
        data_locale,
    })
}

fn hour_cycle_option_str(hour_cycle: HourCycleOption) -> &'static str {
    match hour_cycle {
        HourCycleOption::H11 => "h11",
        HourCycleOption::H12 => "h12",
        HourCycleOption::H23 => "h23",
        HourCycleOption::H24 => "h24",
    }
}

/// Supported values for the DateTimeFormat `ResolveLocale` relevant extension
/// keys (`ca`, `hc`, `nu`). The locale's own default value is first, followed
/// by the implementation-supported values from the shared ICU4X/CLDR data
/// surface.
fn supported_datetime_values(
    found_locale: &str,
    key: &str,
) -> Result<Vec<Option<String>>, IntlError> {
    let parsed = locale::parse_locale(found_locale)?;
    match key {
        "ca" => {
            let mut values = locale::calendars_of_locale(&parsed, None)?;
            for value in super::supported_values::supported_values_of("calendar")? {
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            Ok(values.into_iter().map(Some).collect())
        }
        "hc" => Ok(vec![
            None,
            Some("h11".to_owned()),
            Some("h12".to_owned()),
            Some("h23".to_owned()),
            Some("h24".to_owned()),
        ]),
        "nu" => {
            let mut values = locale::numbering_systems_of_locale(&parsed, None)?;
            for value in super::supported_values::supported_values_of("numberingSystem")? {
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            Ok(values.into_iter().map(Some).collect())
        }
        _ => Ok(vec![None]),
    }
}

fn parse_calendar_algorithm(resolved: &str) -> Result<CalendarAlgorithm, IntlError> {
    let value = Value::try_from_str(resolved).map_err(|_| {
        IntlError::DataUnavailable(format!(
            "resolved calendar `{resolved}` is not a unicode value"
        ))
    })?;
    CalendarAlgorithm::try_from(&value)
        .map_err(|_| IntlError::DataUnavailable(format!("unsupported calendar `{resolved}`")))
}

fn parse_numbering_system(resolved: &str) -> Result<NumberingSystem, IntlError> {
    let value = Value::try_from_str(resolved).map_err(|_| {
        IntlError::DataUnavailable(format!(
            "resolved numbering system `{resolved}` is not a unicode value"
        ))
    })?;
    NumberingSystem::try_from(&value).map_err(|_| {
        IntlError::DataUnavailable(format!("unsupported numbering system `{resolved}`"))
    })
}

/// Preferences used to decide the resolved hour cycle for `hour12`.
///
/// `hour12: true` maps to ICU4X `HourCycle::Clock12`, whose H11/H12 choice is
/// region-based (`icu_datetime-2.4.0/src/provider/fields/symbols.rs`
/// `Hour::from_prefs`: only the JP region selects H11). A bare `"ja"` request
/// resolves to a data locale without a region, so probing with it would
/// wrongly report h12; probe with the likely-subtag-maximized locale
/// (`ja` -> `ja-JP`) instead. This reproduces CLDR's `hourCycle12` and
/// test262 `DateTimeFormat/prototype/resolvedOptions/hourCycle-default.js`
/// (`ja` 12-hour clock is h11; all other listed locales are h12). Node
/// v26.13.1 currently reports h12 for `ja`, i.e. before this CLDR rule was
/// re-applied to its locale data; the pinned test262 expectation is the
/// acceptance target here.
fn hour_cycle_probe_prefs(
    data_locale: &locale::IntlLocale,
    calendar: &str,
    numbering_system: &str,
    hour12: Option<bool>,
) -> Result<DateTimeFormatterPreferences, IntlError> {
    let probe_locale = if hour12 == Some(true) {
        locale::maximize(data_locale)
    } else {
        data_locale.clone()
    };
    let mut probe: DateTimeFormatterPreferences = probe_locale.icu_locale().into();
    probe.calendar_algorithm = Some(parse_calendar_algorithm(calendar)?);
    probe.numbering_system = Some(parse_numbering_system(numbering_system)?);
    probe.hour_cycle = match hour12 {
        Some(true) => Some(IcuHourCycle::Clock12),
        Some(false) => Some(IcuHourCycle::Clock24),
        None => None,
    };
    Ok(probe)
}

/// Reads the hour cycle the formatter pattern selection actually chose for the
/// supplied preferences (mirrors `locale::hour_cycles_of_locale`, but over
/// explicit preferences so `hour12`/`hourCycle` and locale defaults resolve the
/// same way as the real formatter).
fn resolve_hour_cycle_from_prefs(
    prefs: DateTimeFormatterPreferences,
) -> Result<HourCycleOption, IntlError> {
    let formatter = NoCalendarFormatter::try_new(prefs, icu::datetime::fieldsets::T::hm())
        .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let formatted = formatter.format(&Time::noon());
    let pattern = formatted.pattern();
    let bag = Bag::from(&pattern);
    match bag.hour_cycle {
        Some(IcuHourCycle::H11) => Ok(HourCycleOption::H11),
        Some(IcuHourCycle::H12) => Ok(HourCycleOption::H12),
        Some(IcuHourCycle::H23) => Ok(HourCycleOption::H23),
        Some(other) => Err(IntlError::DataUnavailable(format!(
            "time pattern carries unsupported hour cycle {other:?}"
        ))),
        None => Err(IntlError::DataUnavailable(
            "time pattern data has no hour cycle".to_owned(),
        )),
    }
}

fn component_field_bag(options: &DateTimeFormatOptions) -> DateTimeFieldBag {
    let mut bag = DateTimeFieldBag::default();
    bag.era = options.era.map(|length| match length {
        ComponentLength::Long => Era::Long,
        ComponentLength::Narrow => Era::Narrow,
        _ => Era::Short,
    });
    bag.year = options.year.map(|length| match length {
        ComponentLength::TwoDigit => Year::TwoDigit,
        _ => Year::Numeric,
    });
    bag.month = options.month.map(|length| match length {
        ComponentLength::Numeric => Month::Numeric,
        ComponentLength::TwoDigit => Month::TwoDigit,
        ComponentLength::Short => Month::Short,
        ComponentLength::Long => Month::Long,
        ComponentLength::Narrow => Month::Narrow,
    });
    bag.day = options.day.map(|length| match length {
        ComponentLength::TwoDigit => Day::TwoDigit,
        _ => Day::Numeric,
    });
    bag.weekday = options.weekday.map(|length| match length {
        ComponentLength::Long => Weekday::Long,
        ComponentLength::Narrow => Weekday::Narrow,
        _ => Weekday::Short,
    });
    bag.day_period = options.day_period.map(|length| match length {
        ComponentLength::Long => DayPeriod::FlexibleLong,
        ComponentLength::Narrow => DayPeriod::FlexibleNarrow,
        _ => DayPeriod::FlexibleShort,
    });
    bag.hour_kind = options.hour12.map(|hour12| {
        if hour12 {
            HourKind::Clock12
        } else {
            HourKind::Clock24
        }
    });
    bag.hour = options.hour.map(|length| match length {
        ComponentLength::TwoDigit => Hour::TwoDigit,
        _ => Hour::Numeric,
    });
    bag.minute = options.minute.map(|length| match length {
        ComponentLength::TwoDigit => Minute::TwoDigit,
        _ => Minute::Numeric,
    });
    bag.second = options.second.map(|length| match length {
        ComponentLength::TwoDigit => Second::TwoDigit,
        _ => Second::Numeric,
    });
    bag.fractional_second_digits = options.fractional_second_digits.map(|digits| match digits {
        1 => FractionalSecondDigits::F1,
        2 => FractionalSecondDigits::F2,
        _ => FractionalSecondDigits::F3,
    });
    bag.time_zone_name = options.time_zone_name.map(|name| match name {
        TimeZoneName::Long => FieldTimeZoneName::LongSpecific,
        TimeZoneName::Short => FieldTimeZoneName::ShortSpecific,
        TimeZoneName::ShortOffset => FieldTimeZoneName::ShortOffset,
        TimeZoneName::LongOffset => FieldTimeZoneName::LongOffset,
        TimeZoneName::ShortGeneric => FieldTimeZoneName::ShortGeneric,
        TimeZoneName::LongGeneric => FieldTimeZoneName::LongGeneric,
    });
    bag
}

/// Mirrors `icu_datetime-2.4.0/src/fieldbag/conversion.rs::fieldbag_to_date_fields`
/// so calendar-period field sets can be recovered after the official
/// conversion promotes them to `YMD` when time/zone is also requested.
fn date_fields_from_bag(bag: &DateTimeFieldBag) -> Option<DateFields> {
    let has_year = bag.era.is_some() || bag.year.is_some();
    let has_month = bag.month.is_some();
    let has_day = bag.day.is_some();
    let has_weekday = bag.weekday.is_some();
    match (has_weekday, has_year, has_month, has_day) {
        (false, false, false, false) => None,
        (false, true, false, false) => Some(DateFields::Y),
        (false, false, true, false) => Some(DateFields::M),
        (false, true, true, false) => Some(DateFields::YM),
        (false, false, false, true) => Some(DateFields::D),
        (false, false, true, true) => Some(DateFields::MD),
        (false, true, _, true) => Some(DateFields::YMD),
        (true, false, false, false) => Some(DateFields::E),
        (true, false, false, true) => Some(DateFields::DE),
        (true, false, true, _) => Some(DateFields::MDE),
        (true, true, _, _) => Some(DateFields::YMDE),
    }
}

fn component_builder(options: &DateTimeFormatOptions) -> Result<FieldSetBuilder, IntlError> {
    let bag = component_field_bag(options);
    let mut builder = bag.to_field_set_builder();
    if let Some(calendar_period) =
        date_fields_from_bag(&bag).filter(|fields| DateFields::is_calendar_period(*fields))
    {
        // Undo ICU4X's #8531 calendar-period -> YMD promotion so the
        // host composer can build the four real calendar-period fieldsets.
        builder.date_fields = Some(calendar_period);
    }
    if options.fractional_second_digits.is_some() {
        // `DateTimeFieldBag` only models F1..F3; the service supports S1..S9.
        builder.time_precision = Some(time_precision(options)?);
    }
    if builder.date_fields.is_none()
        && builder.time_precision.is_none()
        && builder.zone_style.is_none()
    {
        return Err(IntlError::InvalidValue(
            "no date/time fields requested".into(),
        ));
    }
    Ok(builder)
}

fn style_builder(
    options: &DateTimeFormatOptions,
    calendar: &str,
) -> Result<FieldSetBuilder, IntlError> {
    let mut builder = FieldSetBuilder::new();
    builder.zone_style = options.time_zone_name.map(zone_style_for);
    // ECMA-402 `timeStyle: "full"` / `"long"` selects the CLDR time pattern
    // that carries a zone field (`full` -> `zzzz` specific long, `long` -> `z`
    // specific short); `medium`/`short` show no zone name. ICU4X's
    // length-based `fieldsets::T` carries no zone field, so the style maps
    // onto the matching explicit zone style here.
    if builder.zone_style.is_none() {
        builder.zone_style = match options.time_style {
            Some(Style::Full) => Some(ZoneStyle::SpecificLong),
            Some(Style::Long) => Some(ZoneStyle::SpecificShort),
            _ => None,
        };
    }
    if options.date_style.is_none() && !has_explicit_date_components(options) {
        builder.length = Some(time_length(options));
        builder.time_precision = Some(time_precision(options)?);
        return Ok(builder);
    }
    builder.date_fields = Some(style_date_fields(options)?);
    builder.length = Some(date_length(options));
    // ECMA-402 `dateStyle: "short"` uses CLDR's short-date pattern, whose year
    // renders two digits for certain locales (`en-US` -> `5/1/86` for 1886)
    // and never displays an era for the Gregorian calendar. ICU4X's default
    // `YearStyle::Auto` selects the four-digit or era-bearing variants for
    // ambiguous years (1000..1949, 2050+, <=999, BCE), so the Gregorian Short
    // path requests `NoEra` (never render an era) and the host rewrites the
    // year part to the CLDR two-digit/`y` width (`SHORT_YEAR_TWO_DIGIT` /
    // `SHORT_YEAR_FOUR_DIGIT`, extracted from CLDR 49 `dateFormats.short`).
    // Other calendars keep ICU4X's default variant selection.
    if options.date_style == Some(Style::Short) && calendar == "gregory" {
        builder.year_style = Some(YearStyle::NoEra);
    }
    if options.hour.is_some() || options.minute.is_some() || options.second.is_some() {
        builder.time_precision = Some(time_precision(options)?);
    } else if options.time_style.is_some() {
        builder.time_precision = Some(match options.time_style {
            Some(Style::Full) | Some(Style::Long) | Some(Style::Medium) => TimePrecision::Second,
            Some(Style::Short) => TimePrecision::Minute,
            None => TimePrecision::Minute,
        });
    }
    Ok(builder)
}

fn style_date_fields(options: &DateTimeFormatOptions) -> Result<DateFields, IntlError> {
    if !has_explicit_date_components(options) {
        if let Some(style) = options.date_style {
            return Ok(match style {
                Style::Full => DateFields::YMDE,
                Style::Long | Style::Medium | Style::Short => DateFields::YMD,
            });
        }
        return Err(IntlError::InvalidValue("no date fields requested".into()));
    }
    let bag = component_field_bag(options);
    date_fields_from_bag(&bag)
        .ok_or_else(|| IntlError::InvalidValue("no date fields requested".into()))
}

fn date_length(options: &DateTimeFormatOptions) -> Length {
    if let Some(style) = options.date_style {
        return match style {
            Style::Full | Style::Long => Length::Long,
            Style::Medium => Length::Medium,
            Style::Short => Length::Short,
        };
    }
    let mut length = Length::Medium;
    for component in [options.month, options.weekday, options.era] {
        match component {
            Some(ComponentLength::Long) => return Length::Long,
            Some(ComponentLength::Short | ComponentLength::Narrow) => length = Length::Short,
            _ => {}
        }
    }
    length
}

fn time_length(options: &DateTimeFormatOptions) -> Length {
    match options.time_style {
        Some(Style::Full) | Some(Style::Long) => Length::Long,
        Some(Style::Short) => Length::Short,
        Some(Style::Medium) | None => Length::Medium,
    }
}

fn time_precision(options: &DateTimeFormatOptions) -> Result<TimePrecision, IntlError> {
    if let Some(digits) = options.fractional_second_digits {
        let subsecond = match digits {
            1 => icu::datetime::options::SubsecondDigits::S1,
            2 => icu::datetime::options::SubsecondDigits::S2,
            3 => icu::datetime::options::SubsecondDigits::S3,
            4 => icu::datetime::options::SubsecondDigits::S4,
            5 => icu::datetime::options::SubsecondDigits::S5,
            6 => icu::datetime::options::SubsecondDigits::S6,
            7 => icu::datetime::options::SubsecondDigits::S7,
            8 => icu::datetime::options::SubsecondDigits::S8,
            9 => icu::datetime::options::SubsecondDigits::S9,
            _ => {
                return Err(IntlError::InvalidValue(
                    "fractionalSecondDigits out of range".into(),
                ));
            }
        };
        return Ok(TimePrecision::Subsecond(subsecond));
    }
    if options.second.is_some() {
        Ok(TimePrecision::Second)
    } else if let Some(style) = options.time_style {
        Ok(match style {
            Style::Full | Style::Long | Style::Medium => TimePrecision::Second,
            Style::Short => TimePrecision::Minute,
        })
    } else {
        Ok(TimePrecision::Minute)
    }
}

/// Shapes that ICU4X 2.4 cannot build as a single field set and that are
/// composed from separate date/time/zone field-set formatters + baked glue:
/// - calendar-period date fields combined with time and/or a zone (`Y`/`YM`/
///   `M` + time/zone: `FieldSetBuilder` rejects the combination);
/// - any date field set with `timeZoneName` and no time field (ICU4X's
///   `DateZone` glue lacks en entries and would omit the CLDR date-zone join).
fn uses_host_composition(builder: &FieldSetBuilder) -> bool {
    let Some(date_fields) = builder.date_fields else {
        return false;
    };
    let calendar_period = date_fields.is_calendar_period();
    if calendar_period && (builder.time_precision.is_some() || builder.zone_style.is_some()) {
        return true;
    }
    builder.zone_style.is_some() && builder.time_precision.is_none()
}

fn build_composed_formatter(
    prefs: DateTimeFormatterPreferences,
    data_locale: &DataLocale,
    builder: &FieldSetBuilder,
) -> Result<ComposedFormatter, IntlError> {
    let date_fields = builder
        .date_fields
        .ok_or_else(|| IntlError::InvalidValue("composed formatter requires date fields".into()))?;
    let date_alignment = match date_fields {
        // `E` is the only date field set without an alignment option.
        DateFields::E => None,
        _ => builder.alignment,
    };
    let mut date_builder = FieldSetBuilder::new();
    date_builder.length = builder.length;
    date_builder.date_fields = Some(date_fields);
    date_builder.alignment = date_alignment;
    date_builder.year_style = builder.year_style;
    let date_field_set = date_builder
        .build_composite_datetime()
        .map_err(|_| IntlError::InvalidValue("inconsistent date options".into()))?;
    let date: DateTimeFormatter<CompositeDateTimeFieldSet> =
        DateTimeFormatter::try_new(prefs, date_field_set)
            .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;

    let time = match builder.time_precision {
        Some(precision) => {
            let mut time_builder = FieldSetBuilder::new();
            time_builder.length = builder.length;
            time_builder.time_precision = Some(precision);
            time_builder.alignment = builder.alignment;
            let time_field_set = time_builder
                .build_composite_datetime()
                .map_err(|_| IntlError::InvalidValue("inconsistent time options".into()))?;
            let formatter: DateTimeFormatter<CompositeDateTimeFieldSet> =
                DateTimeFormatter::try_new(prefs, time_field_set)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
            Some(formatter)
        }
        None => None,
    };

    let zone = match builder.zone_style {
        Some(style) => {
            let mut zone_builder = FieldSetBuilder::new();
            zone_builder.zone_style = Some(style);
            let zone_field_set = zone_builder
                .build_composite()
                .map_err(|_| IntlError::InvalidValue("inconsistent zone options".into()))?;
            let formatter: DateTimeFormatter<CompositeFieldSet> =
                DateTimeFormatter::try_new(prefs, zone_field_set)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
            Some(formatter)
        }
        None => None,
    };

    let glue_type = match (time.is_some(), zone.is_some()) {
        (true, true) => GlueType::DateTimeZone,
        (true, false) | (false, true) => GlueType::DateTime,
        (false, false) => {
            return Err(IntlError::InvalidValue(
                "composed formatter requires a time or zone field".into(),
            ));
        }
    };
    let glue_length = builder.length.unwrap_or_default();
    let glue = load_glue_pattern(data_locale, glue_length, glue_type)?;
    Ok(ComposedFormatter {
        date,
        time,
        zone,
        glue,
    })
}

fn load_glue_pattern(
    data_locale: &DataLocale,
    length: Length,
    glue_type: GlueType,
) -> Result<&'static GluePattern<'static>, IntlError> {
    let pattern_length = match length {
        Length::Long => PatternLength::Long,
        Length::Medium => PatternLength::Medium,
        Length::Short => PatternLength::Short,
        _ => {
            return Err(IntlError::InvalidValue(
                "unsupported datetime glue length".into(),
            ));
        }
    };
    let attrs = pattern_marker_attr_for_glue(pattern_length, glue_type);
    let response = <Baked as DataProvider<DatetimePatternsGlueV1>>::load(
        &Baked,
        DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, data_locale),
            ..Default::default()
        },
    )
    .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let glue = response.payload.get_static().ok_or_else(|| {
        IntlError::DataUnavailable("datetime glue data is not statically baked".into())
    })?;
    let allowed: &[u8] = match glue_type {
        GlueType::DateTimeZone => &[0, 1, 2],
        GlueType::DateTime => &[0, 1],
        _ => {
            return Err(IntlError::InvalidValue(
                "unsupported datetime glue type".into(),
            ));
        }
    };
    validate_glue_placeholders(glue, allowed)?;
    Ok(glue)
}

fn load_range_glue_pattern(
    data_locale: &DataLocale,
) -> Result<&'static GluePattern<'static>, IntlError> {
    let response = <Baked as DataProvider<DatetimePatternsRangeGlueV1>>::load(
        &Baked,
        DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(
                DataMarkerAttributes::empty(),
                data_locale,
            ),
            ..Default::default()
        },
    )
    .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let glue = response.payload.get_static().ok_or_else(|| {
        IntlError::DataUnavailable("datetime range glue data is not statically baked".into())
    })?;
    validate_glue_placeholders(glue, &[0, 1])?;
    Ok(glue)
}

fn validate_glue_placeholders(glue: &GluePattern<'_>, allowed: &[u8]) -> Result<(), IntlError> {
    for item in glue.pattern.items.iter() {
        if let GenericPatternItem::Placeholder(index) = item {
            if !allowed.contains(&index) {
                return Err(IntlError::DataUnavailable(format!(
                    "unexpected placeholder {{{index}}} in datetime glue pattern"
                )));
            }
        }
    }
    Ok(())
}

/// Applies ECMA-262 `TimeClip`: non-finite or out-of-range values are invalid
/// (`NaN`, surfaced as a `RangeError` via `InvalidValue`); finite values are
/// truncated toward zero (with `-0` normalized to `+0`).
fn time_clip(milliseconds: f64) -> Result<i64, IntlError> {
    if !milliseconds.is_finite() || milliseconds.abs() > MAX_TIME_MILLISECONDS {
        return Err(IntlError::InvalidValue("Invalid time value".into()));
    }
    let clipped = milliseconds.trunc();
    if clipped == 0.0 {
        Ok(0)
    } else {
        Ok(clipped as i64)
    }
}

/// Converts epoch milliseconds into a `jiff::Zoned` in `zone`.
fn zoned_from_millis(
    zone: &jiff::tz::TimeZone,
    milliseconds: f64,
) -> Result<jiff::Zoned, IntlError> {
    let clipped = time_clip(milliseconds)?;
    let timestamp = jiff::Timestamp::from_millisecond(clipped).map_err(|_| {
        IntlError::InvalidValue("time value out of time zone conversion range".into())
    })?;
    Ok(timestamp.to_zoned(zone.clone()))
}

/// Converts UTC civil fields into a `jiff::Zoned` in `zone`.
fn zoned_from_parts(
    zone: &jiff::tz::TimeZone,
    parts: &DateTimeParts,
) -> Result<jiff::Zoned, IntlError> {
    let out_of_range =
        || IntlError::InvalidValue("time value out of time zone conversion range".into());
    let year = i16::try_from(parts.year).map_err(|_| out_of_range())?;
    let month = i8::try_from(parts.month).map_err(|_| out_of_range())?;
    let day = i8::try_from(parts.day).map_err(|_| out_of_range())?;
    let hour = i8::try_from(parts.hour).map_err(|_| out_of_range())?;
    let minute = i8::try_from(parts.minute).map_err(|_| out_of_range())?;
    let second = i8::try_from(parts.second).map_err(|_| out_of_range())?;
    let nanosecond = i32::try_from(parts.nanosecond).map_err(|_| out_of_range())?;
    let civil = jiff::civil::DateTime::new(year, month, day, hour, minute, second, nanosecond)
        .map_err(|_| IntlError::InvalidValue("invalid date or time".into()))?;
    let utc = civil
        .to_zoned(jiff::tz::TimeZone::UTC)
        .map_err(|_| out_of_range())?;
    Ok(utc.timestamp().to_zoned(zone.clone()))
}

/// Splits clipped epoch milliseconds into UTC civil fields via RataDie
/// arithmetic. Mirrors ECMA-262 `MakeDay`/`MakeTime` on the proleptic
/// Gregorian calendar.
fn epoch_millis_to_parts(milliseconds: i64) -> DateTimeParts {
    let total_seconds = milliseconds.div_euclid(1000);
    let millis = milliseconds.rem_euclid(1000);
    let days = total_seconds.div_euclid(86_400);
    let seconds_of_day = total_seconds.rem_euclid(86_400);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    DateTimeParts {
        year,
        month,
        day,
        hour: hour as u8,
        minute: minute as u8,
        second: second as u8,
        nanosecond: (millis as u32) * 1_000_000,
    }
}

/// Proleptic Gregorian date from days since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`, exact for the full ECMA-262 Date range).
fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u8, d as u8)
}

/// Collects `writeable::Part`-annotated runs into ECMA-402 part entries.
///
/// ICU4X nests `decimal` annotations (integer/group/fraction) inside the
/// ECMA-402-visible `datetime` field (for example `datetime/year` wraps
/// `decimal/integer`). The annotation stack keeps the outer datetime field
/// from being overwritten by the inner decimal run, keeps `fractionalSecond`
/// as its own ECMA-402 part, and renders a decimal separator nested inside a
/// datetime field as a literal.
#[derive(Default)]
struct PartCollector {
    entries: Vec<CollectedPart>,
    current: String,
    part_stack: Vec<Part>,
}

struct CollectedPart {
    part_type: &'static str,
    value: String,
    source: &'static str,
}

impl PartCollector {
    fn effective_part(&self) -> (&'static str, &'static str) {
        let mut outer_datetime: Option<&'static str> = None;
        let mut fractional = false;
        let mut innermost = "literal";
        let mut source = "shared";
        for part in &self.part_stack {
            if part.category == "datetime" {
                if part.value == "startRange" {
                    source = "startRange";
                    continue;
                }
                if part.value == "endRange" {
                    source = "endRange";
                    continue;
                }
            }
            let mapped = part_type_for(*part);
            innermost = mapped;
            if outer_datetime.is_none() && part.category == "datetime" && mapped != "literal" {
                outer_datetime = Some(mapped);
            }
            if part.category == "decimal" && part.value == "fraction" {
                fractional = true;
            }
        }
        let part_type = if fractional {
            "fractionalSecond"
        } else if let Some(last) = self.part_stack.last()
            && last.category == "decimal"
            && last.value == "decimal"
            && outer_datetime.is_some()
        {
            "literal"
        } else {
            outer_datetime.unwrap_or(innermost)
        };
        (part_type, source)
    }

    fn flush(&mut self) {
        if !self.current.is_empty() {
            let (part_type, source) = self.effective_part();
            self.entries.push(CollectedPart {
                part_type,
                value: std::mem::take(&mut self.current),
                source,
            });
        }
    }

    fn finish(mut self) -> Vec<FormatToPartsEntry> {
        self.flush();
        self.entries
            .into_iter()
            .map(|entry| FormatToPartsEntry {
                part_type: entry.part_type,
                value: entry.value,
            })
            .collect()
    }

    fn finish_range(mut self) -> Vec<RangeFormatToPartsEntry> {
        self.flush();
        self.entries
            .into_iter()
            .map(|entry| RangeFormatToPartsEntry {
                part_type: entry.part_type,
                value: entry.value,
                source: entry.source,
            })
            .collect()
    }
}

impl PartsWrite for PartCollector {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut f: impl FnMut(&mut Self::SubPartsWrite) -> std::fmt::Result,
    ) -> std::fmt::Result {
        self.flush();
        self.part_stack.push(part);
        let result = f(self);
        self.flush();
        self.part_stack.pop();
        result
    }
}

impl std::fmt::Write for PartCollector {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.current.push_str(s);
        Ok(())
    }
}

/// ECMA-402 requests each text field at its own width, but ICU4X 2.4's
/// `FieldSetBuilder` carries a single `Length` per field set:
/// `fieldbag_to_length` (`fieldbag/conversion.rs`) raises the whole set to
/// `Length::Long` when *any* of `month`/`weekday`/`day_period` is `long`, and
/// `fieldset_to_fieldbag` then renders the weekday at `Weekday::Long`. Node
/// v26.13.1 keeps the weekday at the requested width
/// (`de` `{weekday:"short",month:"long",day:"numeric"}` at 2022-12-24 prints
/// `"Sa., 24. Dezember"`; a promoted weekday would print `"Samstag, ..."`).
///
/// This rewrites only the weekday text of a component-mode part list whose
/// `weekday` option is `short`/`narrow` while another text field asks for
/// `long` (the case ICU4X would promote). The requested name comes from the
/// baked `DatetimeNamesWeekdayV1` data at the `Abbr` (`3`) / `Narrow` (`4`)
/// marker attributes; the weekday is the ISO weekday of the input date, computed from
/// the proleptic Gregorian fields the input already holds (weekdays do not
/// depend on the calendar). `dateStyle`/`timeStyle` mode is untouched because
/// those shapes take their widths from the style, not from the components.
fn retype_weekday_width_parts(
    options: &DateTimeFormatOptions,
    data_locale: &DataLocale,
    weekday: icu::calendar::types::Weekday,
    entries: Vec<FormatToPartsEntry>,
) -> Result<Vec<FormatToPartsEntry>, IntlError> {
    let Some(attributes) = promoted_weekday_width_attributes(options) else {
        return Ok(entries);
    };
    if !entries.iter().any(|entry| entry.part_type == "weekday") {
        return Ok(entries);
    }
    let name = load_weekday_name(data_locale, attributes, weekday)?;
    Ok(entries
        .into_iter()
        .map(|entry| {
            if entry.part_type == "weekday" {
                FormatToPartsEntry {
                    part_type: entry.part_type,
                    value: name.clone(),
                }
            } else {
                entry
            }
        })
        .collect())
}

/// Range counterpart of [`retype_weekday_width_parts`]: each side keeps the
/// requested weekday width while the rest of the range pattern renders the
/// promoted long weekday. The end side picks its own weekday name by part
/// source (`endRange`); shared weekday parts (equal weekdays) use the start
/// name.
fn retype_weekday_width_range_parts(
    options: &DateTimeFormatOptions,
    data_locale: &DataLocale,
    start_weekday: icu::calendar::types::Weekday,
    end_weekday: icu::calendar::types::Weekday,
    entries: Vec<RangeFormatToPartsEntry>,
) -> Result<Vec<RangeFormatToPartsEntry>, IntlError> {
    let Some(attributes) = promoted_weekday_width_attributes(options) else {
        return Ok(entries);
    };
    if !entries.iter().any(|entry| entry.part_type == "weekday") {
        return Ok(entries);
    }
    let start_name = load_weekday_name(data_locale, attributes, start_weekday)?;
    let end_name = load_weekday_name(data_locale, attributes, end_weekday)?;
    Ok(entries
        .into_iter()
        .map(|entry| {
            if entry.part_type == "weekday" {
                let name = if entry.source == "endRange" {
                    &end_name
                } else {
                    &start_name
                };
                RangeFormatToPartsEntry {
                    part_type: entry.part_type,
                    value: name.clone(),
                    source: entry.source,
                }
            } else {
                entry
            }
        })
        .collect())
}

/// The `DatetimeNamesWeekdayV1` marker attributes for a component-mode
/// format whose requested `weekday` width (`short`/`narrow`) is promoted to
/// `Length::Long` by ICU4X because another text field asks for `long`.
/// Returns `None` when no rewrite applies (style mode, no promotion, or a
/// width ICU4X does not promote).
fn promoted_weekday_width_attributes(
    options: &DateTimeFormatOptions,
) -> Option<&'static DataMarkerAttributes> {
    if options.date_style.is_some() || options.time_style.is_some() {
        return None;
    }
    let requested = options.weekday?;
    let promoted = matches!(options.month, Some(ComponentLength::Long))
        || matches!(options.day_period, Some(ComponentLength::Long));
    if !promoted {
        return None;
    }
    match requested {
        ComponentLength::Short => Some(marker_attrs::name_attr_for(
            marker_attrs::Context::Format,
            marker_attrs::Length::Abbr,
        )),
        ComponentLength::Narrow => Some(marker_attrs::name_attr_for(
            marker_attrs::Context::Format,
            marker_attrs::Length::Narrow,
        )),
        _ => None,
    }
}

/// Loads one weekday name from the baked `DatetimeNamesWeekdayV1` data at
/// `data_locale` for the given marker attributes (`3` abbreviated / `4`
/// narrow, format context).
fn load_weekday_name(
    data_locale: &DataLocale,
    attributes: &DataMarkerAttributes,
    weekday: icu::calendar::types::Weekday,
) -> Result<String, IntlError> {
    let response = <Baked as DataProvider<DatetimeNamesWeekdayV1>>::load(
        &Baked,
        DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, data_locale),
            ..Default::default()
        },
    )
    .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let names = response.payload.get_static().ok_or_else(|| {
        IntlError::DataUnavailable("weekday names are not statically baked".into())
    })?;
    let name = names.get(weekday).ok_or_else(|| {
        IntlError::DataUnavailable("weekday name is missing from the baked data".into())
    })?;
    Ok(name.to_owned())
}

/// The ISO weekday of the input civil fields, computed from the proleptic
/// Gregorian date (ECMA-262 `MakeDate`/`MakeDay`: 1970-01-01 was a Thursday).
fn weekday_from_parts(parts: &DateTimeParts) -> icu::calendar::types::Weekday {
    let days = days_from_civil(parts.year, parts.month, parts.day);
    // 1970-01-01 (RataDie 719468) is a Thursday.
    icu::calendar::types::Weekday::from_days_since_sunday((days + 4).rem_euclid(7) as isize)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`, exact for the full ECMA-262 Date range).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Rewrites the `literal` entry immediately before a `fractionalSecond` part
/// to the CLDR 49 decimal separator of the resolved `(locale, numbering
/// system)` pair. ICU4X renders `DecimalSecond` through `DecimalFormatter`,
/// whose symbols fall back to the locale's `latn` decimal separator whenever
/// the requested numbering system has no compiled `DecimalSymbolsV1` entry
/// (`en-US-u-nu-arab` renders `06.789` instead of `06٫789`), so the host
/// restores the CLDR value (`number_separators_for_data_locale`, same table
/// as `Intl.NumberFormat`).
fn retype_fractional_second_decimal(
    locale_preference_locale: &DataLocale,
    numbering_system: &str,
    entries: Vec<FormatToPartsEntry>,
) -> Vec<FormatToPartsEntry> {
    if !entries
        .iter()
        .any(|entry| entry.part_type == "fractionalSecond")
    {
        return entries;
    }
    let Some((decimal, _group)) = super::number::number_separators_for_data_locale(
        locale_preference_locale,
        numbering_system,
    ) else {
        return entries;
    };
    let mut entries = entries;
    for index in 1..entries.len() {
        if entries[index].part_type == "fractionalSecond"
            && entries[index - 1].part_type == "literal"
        {
            entries[index - 1].value = decimal.to_owned();
        }
    }
    entries
}

/// Whether CLDR 49's Gregorian `dateFormats.short` pattern for the locale
/// resolved through ICU4X's locale fallback chain uses two-digit year tokens
/// (`yy`) rather than four-digit (`y`). Both width classes are explicit tables
/// so the first row found along the fallback chain decides (`en-GB` is an
/// explicit four-digit row and stops before `en`'s `yy`).
fn short_year_uses_two_digits(locale_preference_locale: &DataLocale) -> bool {
    let fallbacker = LocaleFallbacker::new();
    let mut iterator = fallbacker
        .for_config(Default::default())
        .fallback_for(*locale_preference_locale);
    loop {
        let current = *iterator.get();
        let tag = current.to_string();
        if SHORT_YEAR_TWO_DIGIT.binary_search(&tag.as_str()).is_ok() {
            return true;
        }
        if SHORT_YEAR_FOUR_DIGIT.binary_search(&tag.as_str()).is_ok() {
            return false;
        }
        if current.is_unknown() {
            return false;
        }
        iterator.step();
    }
}

/// Rewrites a rendered Gregorian short-year token to the CLDR two-digit width:
/// decodes the digit glyphs (any of the 78 CLDR simple-digit tables), takes the
/// era-year value modulo 100 and renders it as two zero-padded digits in the
/// resolved numbering system's glyphs. Returns `None` when the value is not a
/// plain digit run or already equals the two-digit token.
fn short_two_digit_year(current: &str, numbering_system: &str) -> Option<String> {
    let mut digits = current.chars();
    let mut value: u32 = 0;
    let mut any = false;
    for ch in digits.by_ref() {
        let digit = if ch.is_ascii_digit() {
            ch.to_digit(10)? as u8
        } else {
            super::numbering_digits_data::digit_value(ch)?
        };
        any = true;
        value = value.wrapping_mul(10).wrapping_add(u32::from(digit));
    }
    if !any {
        return None;
    }
    let two_digit = value % 100;
    let tens = char::from_digit(two_digit / 10, 10)?;
    let ones = char::from_digit(two_digit % 10, 10)?;
    let table = super::numbering_digits_data::digits_for(numbering_system);
    let (mut glyph_tens, mut glyph_ones) = (tens, ones);
    if let Some(table) = table {
        glyph_tens = table[(two_digit / 10) as usize];
        glyph_ones = table[(two_digit % 10) as usize];
    }
    let token: String = [glyph_tens, glyph_ones].into_iter().collect();
    if token == current { None } else { Some(token) }
}

/// Rewrites the `year` part of a `dateStyle: "short"` Gregorian format to the
/// CLDR 49 `dateFormats.short` year width: locales in
/// [`SHORT_YEAR_TWO_DIGIT`] render the era year modulo 100 with two digits
/// (`en-US` 1886 -> `5/1/86`), others keep the full year ICU4X rendered
/// (`fr` -> `01/05/1886`). Only the Gregorian calendar's `short` date style is
/// touched; component mode and other calendars keep ICU4X's output.
fn retype_short_year_parts(
    options: &DateTimeFormatOptions,
    locale_preference_locale: &DataLocale,
    calendar: &str,
    numbering_system: &str,
    entries: Vec<FormatToPartsEntry>,
) -> Vec<FormatToPartsEntry> {
    if options.date_style != Some(Style::Short)
        || calendar != "gregory"
        || !short_year_uses_two_digits(locale_preference_locale)
    {
        return entries;
    }
    entries
        .into_iter()
        .map(|entry| {
            if entry.part_type == "year"
                && let Some(rewritten) = short_two_digit_year(&entry.value, numbering_system)
            {
                FormatToPartsEntry {
                    part_type: entry.part_type,
                    value: rewritten,
                }
            } else {
                entry
            }
        })
        .collect()
}

/// Range counterpart of [`retype_short_year_parts`]: rewrites each `year`
/// part of a `dateStyle: "short"` Gregorian range.
fn retype_short_year_range_parts(
    options: &DateTimeFormatOptions,
    locale_preference_locale: &DataLocale,
    calendar: &str,
    numbering_system: &str,
    entries: Vec<RangeFormatToPartsEntry>,
) -> Vec<RangeFormatToPartsEntry> {
    if options.date_style != Some(Style::Short)
        || calendar != "gregory"
        || !short_year_uses_two_digits(locale_preference_locale)
    {
        return entries;
    }
    entries
        .into_iter()
        .map(|entry| {
            if entry.part_type == "year"
                && let Some(rewritten) = short_two_digit_year(&entry.value, numbering_system)
            {
                RangeFormatToPartsEntry {
                    part_type: entry.part_type,
                    value: rewritten,
                    source: entry.source,
                }
            } else {
                entry
            }
        })
        .collect()
}

/// Range counterpart of [`retype_fractional_second_decimal`].
fn retype_fractional_second_decimal_range(
    locale_preference_locale: &DataLocale,
    numbering_system: &str,
    entries: Vec<RangeFormatToPartsEntry>,
) -> Vec<RangeFormatToPartsEntry> {
    if !entries
        .iter()
        .any(|entry| entry.part_type == "fractionalSecond")
    {
        return entries;
    }
    let Some((decimal, _group)) = super::number::number_separators_for_data_locale(
        locale_preference_locale,
        numbering_system,
    ) else {
        return entries;
    };
    let mut entries = entries;
    for index in 1..entries.len() {
        if entries[index].part_type == "fractionalSecond"
            && entries[index - 1].part_type == "literal"
        {
            entries[index - 1].value = decimal.to_owned();
        }
    }
    entries
}

/// East-Asian lunisolar calendars (`chinese`, `dangi`) have no era year: ICU4X
/// emits the related ISO year through `Year::RelatedIso`, already annotated
/// `parts::RELATED_YEAR`. Some locales, however, select the related year
/// through `Year::Calendar` (annotated `parts::YEAR`), which is the same
/// numeric value as Node v26.13.1 prints as `relatedYear` (for example
/// `zh-u-ca-chinese` 2000-01-01 => `relatedYear:1999`). Re-source those parts
/// for the two calendars that provide no era year. Node v26.13.1 never emits
/// a plain `year` part for them (`{year:"numeric"}` prints
/// `relatedYear:1999|literal:"("|yearName:"ji-mao"|literal:")"`).
fn retype_related_year_parts(
    calendar: &str,
    entries: Vec<FormatToPartsEntry>,
) -> Vec<FormatToPartsEntry> {
    if !matches!(calendar, "chinese" | "dangi") {
        return entries;
    }
    entries
        .into_iter()
        .map(|entry| FormatToPartsEntry {
            part_type: if entry.part_type == "year" {
                "relatedYear"
            } else {
                entry.part_type
            },
            value: entry.value,
        })
        .collect()
}

/// Range counterpart of [`retype_related_year_parts`]: the range formatter
/// emits the same `year` part type for the two East-Asian lunisolar
/// calendars, which ECMA-402 / test262 expect as `relatedYear` on both sides.
fn retype_related_year_range_parts(
    calendar: &str,
    entries: Vec<RangeFormatToPartsEntry>,
) -> Vec<RangeFormatToPartsEntry> {
    if !matches!(calendar, "chinese" | "dangi") {
        return entries;
    }
    entries
        .into_iter()
        .map(|entry| RangeFormatToPartsEntry {
            part_type: if entry.part_type == "year" {
                "relatedYear"
            } else {
                entry.part_type
            },
            value: entry.value,
            source: entry.source,
        })
        .collect()
}

/// Maps an ICU4X part onto the ECMA-402 `formatToParts` type vocabulary.
fn part_type_for(part: Part) -> &'static str {
    match (part.category, part.value) {
        ("datetime", "year") => "year",
        ("datetime", "month") => "month",
        ("datetime", "day") => "day",
        ("datetime", "weekday") => "weekday",
        ("datetime", "era") => "era",
        ("datetime", "dayPeriod") => "dayPeriod",
        ("datetime", "hour") => "hour",
        ("datetime", "minute") => "minute",
        ("datetime", "second") => "second",
        ("datetime", "timeZoneName") => "timeZoneName",
        ("datetime", "relatedYear") => "relatedYear",
        ("datetime", "yearName") => "yearName",
        ("decimal", "fraction") => "fractionalSecond",
        ("decimal", "group") => "group",
        ("decimal", "minusSign") => "minusSign",
        ("decimal", "plusSign") => "plusSign",
        ("decimal", "integer") => "integer",
        ("decimal", "decimal") => "decimal",
        _ => "literal",
    }
}

/// `formatRange`: the ECMA-402 date-range formatter built from the same
/// options as `format`.
pub struct DateRange {
    kind: DateRangeKind,
    /// The single-date formatter built from the same options. ECMA-402
    /// `PartitionDateTimeRangePattern` collapses a range whose endpoints are
    /// `dateFieldsPracticallyEqual`, and the collapsed output is exactly this
    /// formatter's single-date output. The comparison itself is performed on
    /// [`CivilStamp`] at the `granularity` field, because identical rendered
    /// text is not sufficient: a month-only pattern across two years renders
    /// the range even though both endpoints print the same month.
    single: DateTimeFormat,
    /// The finest displayed field for the practical-equality comparison.
    granularity: RangeGranularity,
}

enum DateRangeKind {
    /// Range rendered over the zone-free `CompositeDateTimeFieldSet`. When
    /// `zone` is `Some`, the `timeZone` option acts only as a conversion:
    /// each endpoint is moved to its local wall-clock fields in the resolved
    /// zone and rendered with the same zone-free field set (no zone field was
    /// requested: `timeZoneName` is `None`). Comparing local fields keeps
    /// ICU4X's range difference logic (`has_same_zone` in
    /// `format/input.rs` compares `zone_offset`, `zone_id` and
    /// `zone_name_timestamp`) out of play, so distinct instants still merge
    /// or collapse as single ranges. `zone: None` is the genuinely zone-free
    /// path (inputs are UTC civil fields).
    Local {
        formatter: DateRangeFormatter<CompositeDateTimeFieldSet>,
        zone: Option<jiff::tz::TimeZone>,
    },
    /// `timeZoneName` requested on a native composite shape: the field set
    /// carries a zone field, so the endpoints are formatted as `jiff::Zoned`
    /// inputs through ICU4X's `CompositeFieldSet` range formatter.
    Zoned {
        formatter: DateRangeFormatter<CompositeFieldSet>,
        zone: jiff::tz::TimeZone,
    },
    /// Host-composed range over the same glue/formatters as `format`:
    /// calendar-period + time/zone, or date-only + `timeZoneName`.
    Composed(ComposedRange),
    /// Host-composed time-only range. ICU4X 2.4's `DateRangeFormatter` writes
    /// the start/end sides back to back for a time-only field set whose
    /// greatest difference is a time field (the `FullRange` branch of
    /// `range/write.rs` never writes the glue), which drops the ECMA-402
    /// range separator. This shape formats each endpoint with the
    /// single-date formatter and joins them with ICU4X's baked range glue
    /// (`DatetimePatternsRangeGlueV1`; en = `"{0}<NNBSP>–<NNBSP>{1}"`).
    TimeOnlyHost {
        range_glue: &'static GluePattern<'static>,
        zone: Option<jiff::tz::TimeZone>,
    },
}

struct ComposedRange {
    formatters: ComposedFormatter,
    range_glue: &'static GluePattern<'static>,
    resolved_zone: Option<ResolvedTimeZone>,
    granularity: RangeGranularity,
}

impl DateRange {
    pub fn new(locale_tag: &str, options: &DateTimeFormatOptions) -> Result<Self, IntlError> {
        Self::new_with_locales(&[locale_tag.to_owned()], LocaleMatcher::BestFit, options)
    }

    pub(crate) fn new_with_locales(
        requested_locales: &[String],
        locale_matcher: LocaleMatcher,
        options: &DateTimeFormatOptions,
    ) -> Result<Self, IntlError> {
        let single = DateTimeFormat::new_with_locales(requested_locales, locale_matcher, options)?;
        let BuildResolution {
            resolution,
            prefs,
            data_locale,
        } = resolve_datetime_format(requested_locales, locale_matcher, options)?;
        let (builder, _style_mode) = resolve_builder(&resolution.options, &resolution.calendar)?;
        let granularity = range_granularity(&builder);
        let zone_requested = !is_identity_time_zone(&resolution.options);
        let resolved_zone = if zone_requested {
            Some(resolve_time_zone(resolution.options.time_zone.as_deref())?)
        } else {
            None
        };

        // Time-only ranges without an hour field (`minute`/`second`/
        // `fractionalSecondDigits` only) have no time range pattern to select in
        // ICU4X 2.4 (`RangeFormatterCore::contains_difference` maps a
        // second-granularity difference to the fallback form and its
        // greatest-difference time patterns need an hour field), so the range
        // writer would emit the two sides back to back. Format the endpoints
        // with the single-date formatter and join them with ICU4X's baked range
        // glue instead.
        //
        // Hour-bearing time-only sets keep ICU4X's own range formatter on
        // purpose: `tests/range.rs` pins that it writes the separator and shares
        // parts correctly (`"9:00 AM – 5:00 PM"`, `"7 – 8 AM"` with a single
        // trailing `dayPeriod`), and Node v26.13.1 agrees
        // (`{hour,minute}` 10:30..11:15 => `"10:30 – 11:15 AM"` with `" "` and
        // `dayPeriod:"AM"` shared).
        if builder.date_fields.is_none()
            && builder.zone_style.is_none()
            && should_drop_hour_dayperiod(&resolution.options)
        {
            let range_glue = load_range_glue_pattern(&data_locale)?;
            return Ok(Self {
                kind: DateRangeKind::TimeOnlyHost {
                    range_glue,
                    zone: resolved_zone.map(|resolved| resolved.zone),
                },
                single,
                granularity,
            });
        }

        if uses_host_composition(&builder) {
            let formatters = build_composed_formatter(prefs, &data_locale, &builder)?;
            let range_glue = load_range_glue_pattern(&data_locale)?;
            return Ok(Self {
                kind: DateRangeKind::Composed(ComposedRange {
                    formatters,
                    range_glue,
                    resolved_zone,
                    granularity,
                }),
                single,
                granularity,
            });
        }

        if zone_requested {
            let resolved = resolved_zone
                .ok_or_else(|| IntlError::InvalidValue("time zone was not resolved".into()))?;
            if builder.zone_style.is_some() {
                let field_set = builder.build_composite().map_err(|_| {
                    IntlError::InvalidValue("inconsistent date/time options".into())
                })?;
                let formatter: DateRangeFormatter<CompositeFieldSet> =
                    DateRangeFormatter::try_new(prefs, field_set)
                        .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                return Ok(Self {
                    kind: DateRangeKind::Zoned {
                        formatter,
                        zone: resolved.zone,
                    },
                    single,
                    granularity,
                });
            }
            let composite = builder
                .build_composite_datetime()
                .map_err(|_| IntlError::InvalidValue("inconsistent date/time options".into()))?;
            let formatter: DateRangeFormatter<CompositeDateTimeFieldSet> =
                DateRangeFormatter::try_new(prefs, composite)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
            return Ok(Self {
                kind: DateRangeKind::Local {
                    formatter,
                    zone: Some(resolved.zone),
                },
                single,
                granularity,
            });
        }

        let composite = builder
            .build_composite_datetime()
            .map_err(|_| IntlError::InvalidValue("inconsistent date/time options".into()))?;
        let formatter: DateRangeFormatter<CompositeDateTimeFieldSet> =
            DateRangeFormatter::try_new(prefs, composite)
                .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
        Ok(Self {
            kind: DateRangeKind::Local {
                formatter,
                zone: None,
            },
            single,
            granularity,
        })
    }

    /// The local civil stamp used for the practical-equality comparison, in
    /// the same zone/calendar conversion the range writer applies.
    fn civil_stamp_for_millis(&self, milliseconds: f64) -> Result<CivilStamp, IntlError> {
        match &self.kind {
            DateRangeKind::Local { zone: None, .. } => Ok(CivilStamp::from_parts(
                &epoch_millis_to_parts(time_clip(milliseconds)?),
            )),
            DateRangeKind::Local {
                zone: Some(zone), ..
            } => Ok(CivilStamp::from_zoned(&zoned_from_millis(
                zone,
                milliseconds,
            )?)),
            DateRangeKind::Zoned { zone, .. } => Ok(CivilStamp::from_zoned(&zoned_from_millis(
                zone,
                milliseconds,
            )?)),
            DateRangeKind::Composed(composed) => Ok(composed_input_from_millis(
                composed.resolved_zone.as_ref(),
                milliseconds,
            )?
            .stamp),
            DateRangeKind::TimeOnlyHost {
                zone: Some(zone), ..
            } => Ok(CivilStamp::from_zoned(&zoned_from_millis(
                zone,
                milliseconds,
            )?)),
            DateRangeKind::TimeOnlyHost { zone: None, .. } => Ok(CivilStamp::from_parts(
                &epoch_millis_to_parts(time_clip(milliseconds)?),
            )),
        }
    }

    /// The local civil stamp for a `DateTimeParts` endpoint, in the same
    /// zone conversion the range writer applies.
    fn civil_stamp_for_parts(&self, parts: &DateTimeParts) -> Result<CivilStamp, IntlError> {
        match &self.kind {
            DateRangeKind::Local { zone: None, .. } => Ok(CivilStamp::from_parts(parts)),
            DateRangeKind::Local {
                zone: Some(zone), ..
            } => Ok(CivilStamp::from_zoned(&zoned_from_parts(zone, parts)?)),
            DateRangeKind::Zoned { zone, .. } => {
                Ok(CivilStamp::from_zoned(&zoned_from_parts(zone, parts)?))
            }
            DateRangeKind::Composed(composed) => {
                Ok(composed_input_from_parts(composed.resolved_zone.as_ref(), parts)?.stamp)
            }
            DateRangeKind::TimeOnlyHost {
                zone: Some(zone), ..
            } => Ok(CivilStamp::from_zoned(&zoned_from_parts(zone, parts)?)),
            DateRangeKind::TimeOnlyHost { zone: None, .. } => Ok(CivilStamp::from_parts(parts)),
        }
    }

    /// ECMA-402 `dateFieldsPracticallyEqual` for the two endpoint instants.
    fn practically_equal(&self, start: f64, end: f64) -> Result<bool, IntlError> {
        let start = self.civil_stamp_for_millis(start)?;
        let end = self.civil_stamp_for_millis(end)?;
        Ok(start.equal_at(&end, self.granularity))
    }

    /// Shared post-processing of the range parts produced by any endpoint
    /// path: hour/dayPeriod drop, `shared` re-sourcing, weekday width
    /// restoration, fractional-second decimal separator and short-style year
    /// width, and East-Asian `relatedYear` re-typing.
    fn finish_range_parts(
        &self,
        start_stamp: CivilStamp,
        end_stamp: CivilStamp,
        entries: Vec<RangeFormatToPartsEntry>,
    ) -> Result<Vec<RangeFormatToPartsEntry>, IntlError> {
        let entries = maybe_drop_hour_dayperiod_range(self.single.options(), entries);
        let entries = match self.kind {
            DateRangeKind::Local { .. }
            | DateRangeKind::Zoned { .. }
            | DateRangeKind::TimeOnlyHost { .. } => share_common_range_parts(entries),
            DateRangeKind::Composed(_) => entries,
        };
        let resolution = self.single.resolution();
        let entries = retype_weekday_width_range_parts(
            self.single.options(),
            &resolution.data_locale,
            weekday_from_parts(&start_stamp.to_parts()),
            weekday_from_parts(&end_stamp.to_parts()),
            entries,
        )?;
        let entries = retype_fractional_second_decimal_range(
            &resolution.locale_preference_locale,
            self.single.resolved_numbering_system(),
            entries,
        );
        let entries = retype_short_year_range_parts(
            self.single.options(),
            &resolution.locale_preference_locale,
            self.single.resolved_calendar(),
            self.single.resolved_numbering_system(),
            entries,
        );
        let entries = retype_related_year_range_parts(self.single.resolved_calendar(), entries);
        Ok(normalize_narrow_no_break_space_range_parts(entries))
    }

    pub fn format(&self, start: &DateTimeParts, end: &DateTimeParts) -> Result<String, IntlError> {
        let entries = self.format_to_parts(start, end)?;
        Ok(entries
            .into_iter()
            .map(|entry| entry.value)
            .collect::<String>())
    }

    /// `formatRangeToParts` over `DateTimeParts` inputs. Each entry carries
    /// the ECMA-402 `source` (`shared` / `startRange` / `endRange`).
    pub fn format_to_parts(
        &self,
        start: &DateTimeParts,
        end: &DateTimeParts,
    ) -> Result<Vec<RangeFormatToPartsEntry>, IntlError> {
        let start_stamp = self.civil_stamp_for_parts(start)?;
        let end_stamp = self.civil_stamp_for_parts(end)?;
        let entries = match &self.kind {
            DateRangeKind::Local {
                formatter,
                zone: None,
            } => {
                let start = datetime_from_parts(start)?;
                let end = datetime_from_parts(end)?;
                collect_range_parts(|collector| {
                    formatter.format(&start, &end).write_to_parts(collector)
                })?
            }
            DateRangeKind::Local {
                formatter,
                zone: Some(zone),
            } => {
                let start_zoned = zoned_from_parts(zone, start)?;
                let end_zoned = zoned_from_parts(zone, end)?;
                let start = local_datetime_from_zoned(&start_zoned)?;
                let end = local_datetime_from_zoned(&end_zoned)?;
                collect_range_parts(|collector| {
                    formatter.format(&start, &end).write_to_parts(collector)
                })?
            }
            DateRangeKind::Zoned { formatter, zone } => {
                let start = zoned_from_parts(zone, start)?;
                let end = zoned_from_parts(zone, end)?;
                collect_range_parts(|collector| {
                    formatter.format(&start, &end).write_to_parts(collector)
                })?
            }
            DateRangeKind::Composed(composed) => {
                let start = composed_input_from_parts(composed.resolved_zone.as_ref(), start)?;
                let end = composed_input_from_parts(composed.resolved_zone.as_ref(), end)?;
                format_composed_range_parts(composed, start, end)?
            }
            DateRangeKind::TimeOnlyHost { range_glue, .. } => {
                let start_parts = self.single.format_to_parts(start)?;
                let end_parts = self.single.format_to_parts(end)?;
                join_time_only_range(start_parts, end_parts, range_glue)
            }
        };
        self.finish_range_parts(start_stamp, end_stamp, entries)
    }

    /// Formats an epoch-millisecond range with the same `TimeClip` and zone
    /// conversion semantics as `DateTimeFormat::format_millis`.
    pub fn format_millis(
        &self,
        start_milliseconds: f64,
        end_milliseconds: f64,
    ) -> Result<String, IntlError> {
        let entries = self.format_to_parts_millis(start_milliseconds, end_milliseconds)?;
        Ok(entries
            .into_iter()
            .map(|entry| entry.value)
            .collect::<String>())
    }

    /// `formatRangeToParts` over an epoch-millisecond range. Each entry
    /// carries the ECMA-402 `source` (`shared` / `startRange` / `endRange`);
    /// concatenating the entry values equals `format_millis`.
    pub fn format_to_parts_millis(
        &self,
        start_milliseconds: f64,
        end_milliseconds: f64,
    ) -> Result<Vec<RangeFormatToPartsEntry>, IntlError> {
        if self.practically_equal(start_milliseconds, end_milliseconds)? {
            let start_parts = self.single.format_to_parts_millis(start_milliseconds)?;
            let end_parts = self.single.format_to_parts_millis(end_milliseconds)?;
            if rendered_parts_equal(&start_parts, &end_parts) {
                return Ok(start_parts
                    .into_iter()
                    .map(|part| RangeFormatToPartsEntry {
                        part_type: part.part_type,
                        value: part.value,
                        source: "shared",
                    })
                    .collect());
            }
        }
        let start_stamp = self.civil_stamp_for_millis(start_milliseconds)?;
        let end_stamp = self.civil_stamp_for_millis(end_milliseconds)?;
        let entries = match &self.kind {
            DateRangeKind::Local {
                formatter,
                zone: Some(zone),
            } => {
                let start_zoned = zoned_from_millis(zone, start_milliseconds)?;
                let end_zoned = zoned_from_millis(zone, end_milliseconds)?;
                let start = local_datetime_from_zoned(&start_zoned)?;
                let end = local_datetime_from_zoned(&end_zoned)?;
                collect_range_parts(|collector| {
                    formatter.format(&start, &end).write_to_parts(collector)
                })?
            }
            DateRangeKind::Local {
                formatter,
                zone: None,
            } => {
                let start = epoch_millis_to_parts(time_clip(start_milliseconds)?);
                let end = epoch_millis_to_parts(time_clip(end_milliseconds)?);
                let range_start = datetime_from_parts(&start)?;
                let range_end = datetime_from_parts(&end)?;
                collect_range_parts(|collector| {
                    formatter
                        .format(&range_start, &range_end)
                        .write_to_parts(collector)
                })?
            }
            DateRangeKind::Zoned { formatter, zone } => {
                let start = zoned_from_millis(zone, start_milliseconds)?;
                let end = zoned_from_millis(zone, end_milliseconds)?;
                collect_range_parts(|collector| {
                    formatter.format(&start, &end).write_to_parts(collector)
                })?
            }
            DateRangeKind::Composed(composed) => {
                let start = composed_input_from_millis(
                    composed.resolved_zone.as_ref(),
                    start_milliseconds,
                )?;
                let end =
                    composed_input_from_millis(composed.resolved_zone.as_ref(), end_milliseconds)?;
                format_composed_range_parts(composed, start, end)?
            }
            DateRangeKind::TimeOnlyHost { range_glue, .. } => {
                let start_parts = self.single.format_to_parts_millis(start_milliseconds)?;
                let end_parts = self.single.format_to_parts_millis(end_milliseconds)?;
                join_time_only_range(start_parts, end_parts, range_glue)
            }
        };
        self.finish_range_parts(start_stamp, end_stamp, entries)
    }
}
