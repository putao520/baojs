//! `Intl.RelativeTimeFormat` service layer, backed by
//! `icu_experimental::relativetime`.
//!
//! ICU4X 2.4 ships a `RelativeTimeFormatter` constructor per
//! (style × unit) pair — long/short/narrow × second/minute/hour/day/week/
//! month/quarter/year — in `icu_experimental-0.7.0/src/relativetime/
//! relativetime.rs`. ECMA-402's eight units (second, minute, hour, day, week,
//! month, quarter, year) map one-to-one onto that surface. `numeric: auto`
//! maps onto `RelativeTimeFormatterOptions::with_numeric(Numeric::Auto)`.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034
use crate::intl::error::IntlError;
use crate::intl::locale::{
    LocaleMatcher, canonicalize_uvalue, default_numbering_system_of, parse_locale, property,
    resolve_locale,
};
use crate::intl::numbering_digits_data::digits_for;
use fixed_decimal::Decimal;
use icu::decimal::parts as decimal_parts;
use icu::experimental::relativetime::options::{Numeric, RelativeTimeFormatterOptions};
use icu::experimental::relativetime::{
    RelativeTimeFormatter, RelativeTimeFormatterPreferences, preferences::NumberingSystem,
};
use icu::locale::Locale;
use icu::locale::extensions::unicode::Value;
use icu_provider::prelude::DataLocale;
use writeable::{Part, PartsWrite, Writeable};

/// ECMA-402 `Intl.RelativeTimeFormat` style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RelativeTimeStyle {
    #[default]
    Long,
    Short,
    Narrow,
}

impl RelativeTimeStyle {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "long" => Self::Long,
            "short" => Self::Short,
            "narrow" => Self::Narrow,
            _ => return None,
        })
    }
}

/// The ECMA-402 relative-time units. `quarter` is an ECMA-402 unit (despite
/// the module-level ICU4X note); ICU4X 2.4 exposes the quarter constructors
/// (`try_new_*_quarter`) for every style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeTimeUnit {
    Year,
    Quarter,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
}

impl RelativeTimeUnit {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "year" | "years" => Self::Year,
            "quarter" | "quarters" => Self::Quarter,
            "month" | "months" => Self::Month,
            "week" | "weeks" => Self::Week,
            "day" | "days" => Self::Day,
            "hour" | "hours" => Self::Hour,
            "minute" | "minutes" => Self::Minute,
            "second" | "seconds" => Self::Second,
            _ => return None,
        })
    }

    /// The canonical singular identifier used by `formatToParts`'s `unit`
    /// field (ECMA-402 SingularRelativeTimeUnit).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Year => "year",
            Self::Quarter => "quarter",
            Self::Month => "month",
            Self::Week => "week",
            Self::Day => "day",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
        }
    }
}

/// One entry of `Intl.RelativeTimeFormat.prototype.formatToParts`:
/// `literal` entries carry no `unit`; `integer`, `group`, `decimal` and
/// `fraction` entries carry the canonical singular unit (ECMA-402
/// PartitionRelativeTimePattern).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeTimePart {
    pub part_type: &'static str,
    pub value: String,
    pub unit: Option<String>,
}

/// A built `Intl.RelativeTimeFormat`. The style, numeric mode and numbering
/// system are fixed at construction; the unit selects the concrete ICU4X
/// formatter per call, because ICU4X exposes one constructor per (style, unit)
/// pair.
#[derive(Debug, Clone)]
pub struct RelativeTimeFormat {
    pub locale: String,
    pub style: RelativeTimeStyle,
    pub numeric_auto: bool,
    pub numbering_system: String,
}

/// The locale and numbering system resolved by ECMA-402 ResolveLocale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedRelativeTimeLocale {
    pub(crate) locale: String,
    pub(crate) numbering_system: String,
}

impl RelativeTimeFormat {
    pub fn new(
        locale_tag: &str,
        style: RelativeTimeStyle,
        numeric_auto: bool,
    ) -> Result<Self, IntlError> {
        // Validate the locale eagerly so a bad tag is the specified
        // RangeError at construction time.
        let locale =
            Locale::try_from_str(locale_tag).map_err(|e| IntlError::LocaleParse(e.to_string()))?;
        let numbering_system = default_numbering_system(&locale)?;
        Ok(Self {
            locale: locale_tag.to_owned(),
            style,
            numeric_auto,
            numbering_system,
        })
    }

    /// Builds a formatter from a ResolveLocale result: the resolved locale
    /// (`[[Locale]]`, Unicode extensions retained per ResolveLocale) and the
    /// resolved numbering system (`[[NumberingSystem]]`).
    pub(crate) fn from_resolved(
        locale_tag: &str,
        style: RelativeTimeStyle,
        numeric_auto: bool,
        numbering_system: &str,
    ) -> Result<Self, IntlError> {
        Locale::try_from_str(locale_tag).map_err(|e| IntlError::LocaleParse(e.to_string()))?;
        parse_numbering_system(numbering_system)?;
        Ok(Self {
            locale: locale_tag.to_owned(),
            style,
            numeric_auto,
            numbering_system: numbering_system.to_owned(),
        })
    }

    /// Formats `value` in `unit`: a positive value is future ("in N units"),
    /// a negative value past ("N units ago"), exactly as ICU4X interprets the
    /// sign. The text is the concatenation of [`Self::format_to_parts`], so
    /// the two APIs always agree on separators and parts.
    pub fn format(&self, value: f64, unit: RelativeTimeUnit) -> Result<String, IntlError> {
        let parts = self.format_to_parts(value, unit)?;
        Ok(parts.into_iter().map(|part| part.value).collect())
    }

    /// `Intl.RelativeTimeFormat.prototype.formatToParts`. The service layer
    /// owns the part decomposition (ECMA-402 PartitionRelativeTimePattern):
    /// ICU4X annotates the interpolated decimal with `integer`/`group`/
    /// `decimal`/`fraction` writeable parts, so the JS binding only has to
    /// turn these entries into `{ type, value, unit }` objects.
    pub fn format_to_parts(
        &self,
        value: f64,
        unit: RelativeTimeUnit,
    ) -> Result<Vec<RelativeTimePart>, IntlError> {
        let locale = Locale::try_from_str(&self.locale)
            .map_err(|e| IntlError::LocaleParse(e.to_string()))?;
        let decimal = self.decimal_for_value(value)?;
        let some_options = if self.numeric_auto {
            RelativeTimeFormatterOptions::default().with_numeric(Numeric::Auto)
        } else {
            RelativeTimeFormatterOptions::default()
        };
        let formatter = self.build_formatter(&locale, unit, some_options)?;
        let mut collector = RelativeTimePartCollector {
            parts: Vec::new(),
            current: String::new(),
            current_part: None,
            unit: Some(unit.as_str().to_owned()),
        };
        formatter
            .format(decimal)
            .write_to_parts(&mut collector)
            .map_err(|_| IntlError::InvalidValue("relative time parts write failed".into()))?;
        let data_locale = DataLocale::from(&locale);
        Ok(apply_relative_time_separators(
            &data_locale,
            &self.numbering_system,
            collector.finish(),
        ))
    }

    /// Builds the fixed-decimal value for a relative-time number.
    ///
    /// ECMA-402 treats `-0` as a *past* quantity for `numeric: "always"` and
    /// as ordinary zero for `numeric: "auto"` (the auto exception strings are
    /// selected before the sign is examined). ICU4X's `FormattedRelativeTime`
    /// deliberately skips the auto exception strings for a negative zero, so
    /// auto calls are normalized to positive zero here; `numeric: "always"`
    /// preserves the negative sign for `-0`.
    fn decimal_for_value(&self, value: f64) -> Result<Decimal, IntlError> {
        if !value.is_finite() {
            return Err(IntlError::InvalidValue(
                "relative time value is not a finite number".into(),
            ));
        }
        // ECMAScript Number-to-String text form; avoids the `fixed_decimal/ryu`
        // feature (not enabled by the pinned ICU4X set).
        let text = if value == 0.0 {
            if self.numeric_auto || !value.is_sign_negative() {
                "0".to_owned()
            } else {
                "-0".to_owned()
            }
        } else {
            crate::number::to_string(value)
        };
        Decimal::try_from_str(&text)
            .map_err(|_| IntlError::InvalidValue("relative time value out of range".into()))
    }

    fn build_formatter(
        &self,
        locale: &Locale,
        unit: RelativeTimeUnit,
        options: RelativeTimeFormatterOptions,
    ) -> Result<RelativeTimeFormatter, IntlError> {
        let mut prefs: RelativeTimeFormatterPreferences = locale.into();
        prefs.numbering_system = Some(parse_numbering_system(&self.numbering_system)?);
        let result = match (self.style, unit) {
            (RelativeTimeStyle::Long, RelativeTimeUnit::Year) => {
                RelativeTimeFormatter::try_new_long_year(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Quarter) => {
                RelativeTimeFormatter::try_new_long_quarter(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Month) => {
                RelativeTimeFormatter::try_new_long_month(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Week) => {
                RelativeTimeFormatter::try_new_long_week(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Day) => {
                RelativeTimeFormatter::try_new_long_day(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Hour) => {
                RelativeTimeFormatter::try_new_long_hour(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Minute) => {
                RelativeTimeFormatter::try_new_long_minute(prefs, options)
            }
            (RelativeTimeStyle::Long, RelativeTimeUnit::Second) => {
                RelativeTimeFormatter::try_new_long_second(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Year) => {
                RelativeTimeFormatter::try_new_short_year(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Quarter) => {
                RelativeTimeFormatter::try_new_short_quarter(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Month) => {
                RelativeTimeFormatter::try_new_short_month(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Week) => {
                RelativeTimeFormatter::try_new_short_week(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Day) => {
                RelativeTimeFormatter::try_new_short_day(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Hour) => {
                RelativeTimeFormatter::try_new_short_hour(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Minute) => {
                RelativeTimeFormatter::try_new_short_minute(prefs, options)
            }
            (RelativeTimeStyle::Short, RelativeTimeUnit::Second) => {
                RelativeTimeFormatter::try_new_short_second(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Year) => {
                RelativeTimeFormatter::try_new_narrow_year(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Quarter) => {
                RelativeTimeFormatter::try_new_narrow_quarter(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Month) => {
                RelativeTimeFormatter::try_new_narrow_month(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Week) => {
                RelativeTimeFormatter::try_new_narrow_week(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Day) => {
                RelativeTimeFormatter::try_new_narrow_day(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Hour) => {
                RelativeTimeFormatter::try_new_narrow_hour(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Minute) => {
                RelativeTimeFormatter::try_new_narrow_minute(prefs, options)
            }
            (RelativeTimeStyle::Narrow, RelativeTimeUnit::Second) => {
                RelativeTimeFormatter::try_new_narrow_second(prefs, options)
            }
        };
        result.map_err(|e| IntlError::DataUnavailable(e.to_string()))
    }
}

/// Parses a resolved numbering-system identifier into ICU4X's preference
/// type (`-u-nu-` keyword value).
fn parse_numbering_system(numbering_system: &str) -> Result<NumberingSystem, IntlError> {
    let value = Value::try_from_str(numbering_system)
        .map_err(|_| IntlError::InvalidValue(format!("numberingSystem `{numbering_system}`")))?;
    NumberingSystem::try_from(value)
        .map_err(|_| IntlError::InvalidValue(format!("numberingSystem `{numbering_system}`")))
}

/// Resolves the locale's default numbering system from ICU4X's decimal data
/// (`DecimalFormatter` loads `DecimalSymbolsV1` for the locale and falls back
/// to `DecimalDigitsV1` for the locale's default numbering system).
fn default_numbering_system(locale: &Locale) -> Result<String, IntlError> {
    default_numbering_system_of(locale)
}

/// Whether `candidate` is a supported numbering system: one of the 78 CLDR 49
/// simple-digit systems carried by [`crate::intl::numbering_digits_data`]
/// (`digits_for`). The 23 ICU4X-native systems load their own digits; the
/// remaining 55 are rendered by the host digit remap in
/// [`crate::intl::number::apply_numbering_system_digits`]. Algorithmic or
/// unknown ids (for example `armn`, `ethi`, `roman`) return `false`, so
/// `resolve_relative_time_locale` falls back to the locale default numbering
/// system instead.
fn numbering_system_supported(candidate: &str) -> Result<bool, IntlError> {
    Ok(digits_for(candidate).is_some())
}

/// ECMA-402 §16.1.1 Intl.RelativeTimeFormat ResolveLocale: the relevant
/// extension key is `"nu"` (numbering system). The supported list starts with
/// the locale's default numbering system, followed by the structurally
/// available candidate values requested through the locale extension or the
/// `numberingSystem` option that ICU4X has digit data for.
pub(crate) fn resolve_relative_time_locale(
    requested: &[String],
    matcher: LocaleMatcher,
    numbering_system_option: Option<&str>,
) -> Result<ResolvedRelativeTimeLocale, IntlError> {
    let mut candidates: Vec<String> = Vec::new();
    for tag in requested {
        let Ok(locale) = parse_locale(tag) else {
            continue;
        };
        if let Some(raw) = property(&locale, "nu") {
            let value = if raw.is_empty() {
                "true".to_owned()
            } else {
                canonicalize_uvalue("nu", &raw)
            };
            if !candidates.contains(&value) {
                candidates.push(value);
            }
        }
    }
    if let Some(option) = numbering_system_option {
        let value = canonicalize_uvalue("nu", option);
        if !candidates.contains(&value) {
            candidates.push(value);
        }
    }
    let option_values = [("nu", numbering_system_option.map(|value| value.to_owned()))];
    let result = resolve_locale(
        requested,
        matcher,
        &["nu"],
        &option_values,
        |data_locale, key| {
            if key != "nu" {
                return Ok(vec![None::<String>]);
            }
            let locale = Locale::try_from_str(data_locale)
                .map_err(|error| IntlError::LocaleParse(error.to_string()))?;
            let default_value = default_numbering_system(&locale)?;
            let mut supported = vec![Some(default_value.clone())];
            for candidate in &candidates {
                if candidate != &default_value && numbering_system_supported(candidate)? {
                    supported.push(Some(candidate.clone()));
                }
            }
            Ok(supported)
        },
    )?;
    let numbering_system = result.values.first().cloned().flatten().ok_or_else(|| {
        IntlError::DataUnavailable("locale resolved no numbering system".to_owned())
    })?;
    Ok(ResolvedRelativeTimeLocale {
        locale: result.locale,
        numbering_system,
    })
}

/// Collects the `writeable::Part` annotations of ICU4X's relative-time
/// formatter into ECMA-402 `formatToParts` entries. The decimal formatter
/// annotates the interpolated number with `integer`/`group`/`decimal`/
/// `fraction` parts; the surrounding pattern text is literal.
struct RelativeTimePartCollector {
    parts: Vec<RelativeTimePart>,
    current: String,
    current_part: Option<&'static str>,
    unit: Option<String>,
}

impl RelativeTimePartCollector {
    fn flush(&mut self) {
        if self.current.is_empty() {
            return;
        }
        let part_type = self.current_part.unwrap_or("literal");
        let unit = if matches!(part_type, "integer" | "group" | "decimal" | "fraction") {
            self.unit.clone()
        } else {
            None
        };
        self.parts.push(RelativeTimePart {
            part_type,
            value: std::mem::take(&mut self.current),
            unit,
        });
    }

    fn finish(mut self) -> Vec<RelativeTimePart> {
        self.flush();
        self.parts
    }
}

impl PartsWrite for RelativeTimePartCollector {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut f: impl FnMut(&mut Self::SubPartsWrite) -> std::fmt::Result,
    ) -> std::fmt::Result {
        let previous = self.current_part;
        self.flush();
        self.current_part = Some(part_type_of(part));
        let result = f(self);
        self.flush();
        self.current_part = previous;
        result
    }
}

impl std::fmt::Write for RelativeTimePartCollector {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.current.push_str(s);
        Ok(())
    }
}

/// Maps a decimal writeable part onto the ECMA-402 `formatToParts` type;
/// every other annotation (including ICU4X's `literal` part) is a literal.
fn part_type_of(part: Part) -> &'static str {
    if part == decimal_parts::INTEGER {
        "integer"
    } else if part == decimal_parts::GROUP {
        "group"
    } else if part == decimal_parts::DECIMAL {
        "decimal"
    } else if part == decimal_parts::FRACTION {
        "fraction"
    } else {
        "literal"
    }
}

/// Rewrites the `group` and `decimal` parts with the CLDR 49 `(decimal, group)`
/// separator pair for the resolved `(locale, numbering_system)`, the same
/// table `Intl.NumberFormat` uses (`number::number_separators_for_data_locale`).
///
/// ICU4X's relative-time formatter delegates the interpolated number to
/// `DecimalFormatter` with the requested numbering system; for systems without
/// a compiled `DecimalSymbolsV1` entry the formatter falls back to the locale's
/// `latn` separators (`en` + `arab` renders `١,٢٣٤`), while CLDR 49 gives
/// `arab`/`arabext` the root pair `٫`/`٬`. ECMA-402 PartitionRelativeTimePattern
/// formats the value through the `Intl.NumberFormat` of the same resolved
/// locale/numbering system, so the host restores the CLDR pair to keep
/// `format`/`formatToParts` consistent with `NumberFormat`.
fn apply_relative_time_separators(
    locale_preference_locale: &DataLocale,
    numbering_system: &str,
    parts: Vec<RelativeTimePart>,
) -> Vec<RelativeTimePart> {
    let Some((decimal, group)) = crate::intl::number::number_separators_for_data_locale(
        locale_preference_locale,
        numbering_system,
    ) else {
        return parts;
    };
    parts
        .into_iter()
        .map(|part| match part.part_type {
            "group" => RelativeTimePart {
                part_type: part.part_type,
                value: group.to_owned(),
                unit: part.unit,
            },
            "decimal" => RelativeTimePart {
                part_type: part.part_type,
                value: decimal.to_owned(),
                unit: part.unit,
            },
            _ => part,
        })
        .collect()
}
