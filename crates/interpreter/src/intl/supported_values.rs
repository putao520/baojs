//! ECMA-402 §8.2.1 `Intl.supportedValuesOf(key)`: the implementation's
//! available values for the six key families, backed by ICU4X and CLDR
//! structured data (no hand-written value vocabularies).
//!
//! Data sources per key (all verified against the pinned ICU4X 2.4.x tree):
//! - `calendar`: `icu::locale::preferences::extensions::unicode::keywords`
//!   `CalendarAlgorithm` — every calendar identifier the ICU4X calendar
//!   preference surface accepts and canonicalizes (18 values).
//! - `collation`: `icu::collator::preferences::CollationType` variants that
//!   carry compiled data in ICU4X 2.4's `CollationMetadataV1` and
//!   `CollationTailoringV1` — the baked tries plus the official datagen blob
//!   embedded at `crates/interpreter/data/collator_search.blob`
//!   (`tools/icu-collator-datagen`, CLDR 49.0.0 search collations included).
//!   `locale::collations_of_locale` probes both providers, so the data set
//!   covers `compat`, `dict`, `emoji`, `eor`, `phonebk`, `phonetic`, `pinyin`,
//!   `searchjl` (under `ko`, blob `ko<0x1E>searchjl`), `stroke`, `trad`,
//!   `unihan`, and `zhuyin` (12 tailors; the blob also carries `ln<0x1E>phonetic`).
//!   The `standard`/`search` pseudo-collations are excluded per ECMA-402;
//!   `ducet` carries no ICU4X 2.4 metadata or tailoring (the Collator resolves
//!   it to `"default"`), so it is not reported.
//! - `currency`: the ISO 4217 currency codes carried by the CLDR 49 currency
//!   display-name table in [`crate::intl::displaynames_data::TABLES`] for the
//!   `en` fallback locale (306 codes) — the same data backing
//!   `Intl.DisplayNames` `type: "currency"`, so the two surfaces agree.
//! - `numberingSystem`: the 78 CLDR 49 `_type: "numeric"` simple-digit systems
//!   from [`crate::intl::numbering_digits_data::SIMPLE_DIGIT_SYSTEMS`]
//!   (CLDR/ECMA-402 `AvailableNumberingSystems`; 19 algorithmic rows plus the
//!   `finance`/`native`/`traditio` special values are excluded). ICU4X 2.4
//!   ships compiled `DecimalDigitsV1` data for 23 of them; the other 55 are
//!   rendered through the digit remap in
//!   [`crate::intl::number::NumberFormat`].
//! - `timeZone`: the primary IANA Time Zone Database identifiers visible to
//!   the pinned `jiff::tz::db()` (the same database `Intl.DateTimeFormat`
//!   uses) that `Intl.DateTimeFormat` accepts through its shared
//!   `IanaParserExtended` table, canonicalized with
//!   `TimeZone::primary_iana_name` (links resolve to primaries; `UTC` and the
//!   `Etc/GMT±` primary zones are included; non-IANA tzdb entries such as
//!   `Factory` and zoneinfo-local artifacts with no primary metadata are
//!   skipped).
//! - `unit`: the ECMA-402 sanctioned simple unit identifiers
//!   ([`crate::intl::units_data::SANCTIONED_SINGLE_UNITS`], 45 entries), which
//!   are exactly the identifiers `IsWellFormedUnitIdentifier` accepts.
//!
//! Every list is returned sorted in ascending code-unit order without
//! duplicates; the caller receives a fresh `Vec` per call.
//!
//! @trace REQ-BAOJS-035 @trace REQ-BAOJS-007
use std::collections::BTreeSet;
use std::sync::OnceLock;

use crate::intl::displaynames_data::TABLES;
use crate::intl::error::IntlError;
use crate::intl::numbering_digits_data::SIMPLE_DIGIT_SYSTEMS;
use crate::intl::units_data::SANCTIONED_SINGLE_UNITS;
use icu::collator::preferences::CollationType;
use icu::locale::preferences::extensions::unicode::keywords::{
    CalendarAlgorithm, HijriCalendarAlgorithm,
};

/// ECMA-402 §8.2.1 `Intl.supportedValuesOf(key)`.
///
/// Returns the available values for `key` sorted in ascending code-unit order
/// without duplicates. Any other key is a `RangeError` (mapped from
/// [`IntlError::InvalidValue`] by `js_support::to_js_error`).
pub fn supported_values_of(key: &str) -> Result<Vec<String>, IntlError> {
    match key {
        "calendar" => Ok(calendars()),
        "collation" => Ok(collations()),
        "currency" => Ok(currencies()),
        "numberingSystem" => numbering_systems(),
        "timeZone" => Ok(time_zones()),
        "unit" => Ok(units()),
        _ => Err(IntlError::InvalidValue(format!(
            "supportedValuesOf key `{key}` is not one of \
             calendar, collation, currency, numberingSystem, timeZone, unit"
        ))),
    }
}

/// Sorts values in ascending code-unit order and removes duplicates.
fn canonical_list(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut values: Vec<String> = values.into_iter().collect();
    values.sort();
    values.dedup();
    values
}

/// Available calendars: the canonical identifiers of the ICU4X
/// `CalendarAlgorithm` keyword enum (`calendars_of_locale` and `Intl.Locale`
/// canonicalization use the same type).
fn calendars() -> Vec<String> {
    let algorithms = [
        CalendarAlgorithm::Buddhist,
        CalendarAlgorithm::Chinese,
        CalendarAlgorithm::Coptic,
        CalendarAlgorithm::Dangi,
        CalendarAlgorithm::Ethioaa,
        CalendarAlgorithm::Ethiopic,
        CalendarAlgorithm::Gregory,
        CalendarAlgorithm::Hebrew,
        CalendarAlgorithm::Indian,
        CalendarAlgorithm::Hijri(None),
        CalendarAlgorithm::Hijri(Some(HijriCalendarAlgorithm::Umalqura)),
        CalendarAlgorithm::Hijri(Some(HijriCalendarAlgorithm::Tbla)),
        CalendarAlgorithm::Hijri(Some(HijriCalendarAlgorithm::Civil)),
        CalendarAlgorithm::Hijri(Some(HijriCalendarAlgorithm::Rgsa)),
        CalendarAlgorithm::Iso8601,
        CalendarAlgorithm::Japanese,
        CalendarAlgorithm::Persian,
        CalendarAlgorithm::Roc,
    ];
    canonical_list(
        algorithms
            .iter()
            .map(|algorithm| algorithm.as_str().to_owned()),
    )
}

/// Available collations (ECMA-402 AvailableCollations): the tailors ICU4X 2.4
/// actually carries compiled data for, probed by `locale::collations_of_locale`
/// across both providers — the baked `icu_collator_data-2.4.0` tries (12
/// identifiers: `compat`, `dict`, `emoji`, `eor`, `phonebk`, `phonetic`,
/// `pinyin`, `stroke`, `trad`, `unihan`, `zhuyin`) and the official ICU4X
/// datagen blob `crates/interpreter/data/collator_search.blob` (which adds
/// `ko<0x1E>searchjl` and `ln<0x1E>phonetic`, CLDR 49.0.0 search collations).
/// `ducet` and the `standard`/`search` pseudo-collations carry neither metadata
/// nor tailoring, so they are not reported (ECMA-402 excludes `standard`/`search`
/// explicitly).
///
/// Node v26.13.1 (`Intl.supportedValuesOf("collation")`) with ICU 78.3 lists
/// `["compat", "dict", "emoji", "eor", "phonebk", "phonetic", "pinyin",
/// "searchjl", "stroke", "trad", "unihan", "zhuyin"]` — the same 12 tailors.
fn collations() -> Vec<String> {
    const TAILORINGS: [CollationType; 12] = [
        CollationType::Compat,
        CollationType::Dict,
        CollationType::Emoji,
        CollationType::Eor,
        CollationType::Phonebk,
        CollationType::Phonetic,
        CollationType::Pinyin,
        CollationType::Searchjl,
        CollationType::Stroke,
        CollationType::Trad,
        CollationType::Unihan,
        CollationType::Zhuyin,
    ];
    canonical_list(
        TAILORINGS
            .iter()
            .map(|collation| collation.as_str().to_owned()),
    )
}

/// Available currencies: the ISO 4217 codes with a CLDR 49 display name for
/// the `en` fallback locale (the exact set `Intl.DisplayNames("en",
/// {type: "currency", fallback: "none"})` resolves).
fn currencies() -> Vec<String> {
    static CURRENCIES: OnceLock<Vec<&'static str>> = OnceLock::new();
    let codes = CURRENCIES.get_or_init(|| {
        let mut codes: Vec<&'static str> = TABLES
            .iter()
            .filter(|row| row.kind == "currency" && row.locale == "en")
            .map(|row| row.code)
            .collect();
        codes.sort_unstable();
        codes.dedup();
        codes
    });
    codes.iter().map(|code| (*code).to_owned()).collect()
}

/// Available numbering systems: the 78 CLDR 49 simple-digit systems, sorted
/// and deduplicated (ascending code-unit order). Every entry has digit data
/// consumed by `Intl.NumberFormat` (23 ICU4X-native plus 55 remapped in
/// [`crate::intl::number`]).
fn numbering_systems() -> Result<Vec<String>, IntlError> {
    Ok(canonical_list(
        SIMPLE_DIGIT_SYSTEMS
            .iter()
            .map(|(system, _)| (*system).to_owned()),
    ))
}

/// Available time zones: the primary IANA identifiers of the jiff database
/// (`Intl.DateTimeFormat`'s TZDB source) that `Intl.DateTimeFormat` accepts,
/// sorted and deduplicated. Identifiers rejected by
/// [`super::datetime::validate_time_zone_identifier`] (for example the tzdb
/// `Factory` zone, which is not an IANA identifier in `IanaParserExtended`)
/// are excluded so `supportedValuesOf("timeZone")` and `DateTimeFormat`
/// agree. The list is cached per process because enumerating the zoneinfo
/// database reads the TZif files once; every call returns a fresh copy.
fn time_zones() -> Vec<String> {
    static TIME_ZONES: OnceLock<Vec<String>> = OnceLock::new();
    TIME_ZONES
        .get_or_init(|| {
            let db = jiff::tz::db();
            let mut zones = BTreeSet::new();
            for name in db.available() {
                let Ok(zone) = db.get(name.as_str()) else {
                    // A name that disappeared between enumeration and lookup
                    // is no longer a supported time zone.
                    continue;
                };
                let Some(primary) = zone.primary_iana_name() else {
                    continue;
                };
                zones.insert(primary.to_owned());
            }
            zones.retain(|zone| super::datetime::validate_time_zone_identifier(zone).is_ok());
            zones.into_iter().collect()
        })
        .clone()
}

/// Available units: the ECMA-402 sanctioned simple unit identifiers, exactly
/// the ones `UnitIdentifier::parse` accepts for `Intl.NumberFormat` unit style.
fn units() -> Vec<String> {
    canonical_list(
        SANCTIONED_SINGLE_UNITS
            .iter()
            .map(|unit| (*unit).to_owned()),
    )
}
