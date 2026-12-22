//! Locale parsing, canonicalization, option resolution and Locale-info for the
//! Intl service module, backed by ICU4X 2.4.x (`icu_locale_core` +
//! `icu_locale` + `icu_calendar` + `icu_collator` + `icu_datetime` +
//! `icu_decimal` + `icu_time`).
//!
//! Coverage tri-state (docs/icu4x-evaluation.md §4.5):
//! - **A (direct)**: parse, canonicalize (UTS #35 Annex C via
//!   `LocaleCanonicalizer::new_extended` plus the `ca` keyword aliases that
//!   ICU4X documents as not yet carried in its CLDR JSON data:
//!   `islamicc` → `islamic-civil`, `ethiopic-amete-alem` → `ethioaa`),
//!   maximize, minimize, `getCanonicalLocales`, region/script/variant option
//!   canonicalization, and the Locale-info region preferences from ICU4X
//!   compiled data.
//! - **B (host-composed)**: `calendar` / `collation` / `firstDayOfWeek` /
//!   `hourCycle` / `caseFirst` / `numberingSystem` / `numeric` (Unicode
//!   extension keyword host composition with spec validation), and
//!   `ResolveLocale` over ICU4X's compiled likely-subtags locale set.
//!
//! Locale-info data boundaries (honest, never fabricated):
//! - `getCalendars`: CLDR 49.0.0 `calendarPreferenceData.json` supplies the
//!   ordered per-region calendar preferences (mapped `gregorian` -> `gregory`),
//!   resolved through ECMA-402 `RegionPreference` (`rg` override, region
//!   subtag, `sd` subdivision, Add Likely Subtags, then `001`). An explicit
//!   calendar slot is returned as the single-element list.
//! - `getCollations`: an explicit collation slot is returned as the
//!   single-element list; otherwise ICU4X's `CollationMetadataV1` data in both
//!   the baked tries and the embedded ICU4X datagen blob
//!   (`crates/interpreter/data/collator_search.blob`, `tools/icu-collator-datagen`)
//!   is probed for the CLDR tailoring collations and the sorted identifiers
//!   with data are returned. Identifiers absent from both (for example `ducet`
//!   in this ICU4X version) are not reported.
//! - `getHourCycles`: an explicit hourCycle slot is returned as the
//!   single-element list; otherwise the `RegionPreference` lookup region is
//!   applied to the ICU4X time-pattern lookup and the pattern's primary hour
//!   cycle is reported.
//! - `getNumberingSystems`: an explicit numberingSystem slot is returned as
//!   the single-element list. Long-language or unavailable locales fall back
//!   to `latn`; otherwise the ICU4X decimal formatter's default numbering
//!   system is followed by the CLDR 49 `otherNumberingSystems` identifiers
//!   that have compiled `DecimalDigitsV1` data.
//! - `getTimeZones`: IANA canonical zones are derived from ICU4X's
//!   `IanaParserExtended` BCP-47 time-zone table by region prefix (matching
//!   CLDR's region-to-zone structure), excluding `Etc/` and non-region IDs.
//! - `getTextInfo` / `getWeekInfo`: explicit-script directionality (scripts
//!   whose metadata is UNKNOWN yield `undefined`; a missing script uses Add
//!   Likely Subtags, while 5–8 letter languages cannot infer a script) and
//!   ICU4X `WeekInformation` (week data incl. `fw` and `rg` overrides); week
//!   days are ISO 8601 (Monday = 1 .. Sunday = 7).
//!
//! @trace REQ-PURE-015 @trace REQ-BAOJS-007 @trace REQ-BAOJS-029
use std::any::TypeId;
use std::cell::RefCell;
use std::fmt;

use crate::intl::error::IntlError;
use crate::intl::locale_alias_data::{
    lookup_hour_cycle_language_region_preference, lookup_hour_cycle_region_preference,
    lookup_tz_alias,
};
use icu::calendar::week::{WeekInformation, WeekPreferences};
use icu::collator::CollatorPreferences;
use icu::collator::preferences::CollationType;
use icu::collator::provider::{Baked as CollatorBaked, CollationMetadataV1};
use icu::datetime::fieldsets;
use icu::datetime::input::Time;
use icu::datetime::provider::fields::components::Bag;
use icu::datetime::{DateTimeFormatterPreferences, NoCalendarFormatter};
use icu::decimal::DecimalFormatter;
use icu::decimal::options::DecimalFormatterOptions;
use icu::decimal::preferences::DecimalFormatterPreferences;
use icu::decimal::provider::{Baked as DecimalBaked, DecimalDigitsV1};
use icu::locale::extensions::transform::{Value as TransformValue, key as transform_key};
use icu::locale::extensions::unicode::{Key, Value, key};
use icu::locale::preferences::extensions::unicode::keywords::{
    CalendarAlgorithm, RegionalSubdivision,
};
use icu::locale::subtags::{Language, Region, Script, Variant, Variants, language, region, script};
use icu::locale::{
    Direction, LanguageIdentifier, LocaleCanonicalizer, LocaleDirectionality, LocaleExpander,
    TransformResult,
};
use icu::time::zone::iana::IanaParserExtended;
use icu_provider::prelude::{
    DataErrorKind, DataIdentifierBorrowed, DataLocale, DataMarker, DataMarkerAttributes,
    DataProvider, DataRequest, DataRequestMetadata,
};
// Re-exported for sibling consumers that name the ICU locale type directly;
// the service's canonical locale value is `IntlLocale`.
pub use icu::locale::Locale;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleOptions {
    pub language: Option<String>,
    pub script: Option<String>,
    pub region: Option<String>,
    pub variants: Option<String>,
    pub calendar: Option<String>,
    pub collation: Option<String>,
    pub first_day_of_week: Option<String>,
    pub case_first: Option<CaseFirstOption>,
    pub hour_cycle: Option<HourCycleOption>,
    pub numbering_system: Option<String>,
    pub numeric: Option<bool>,
}

impl Default for LocaleOptions {
    fn default() -> Self {
        Self {
            language: None,
            script: None,
            region: None,
            variants: None,
            calendar: None,
            collation: None,
            first_day_of_week: None,
            case_first: None,
            hour_cycle: None,
            numbering_system: None,
            numeric: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseFirstOption {
    Upper,
    Lower,
    False,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HourCycleOption {
    H11,
    H12,
    H23,
    H24,
}

/// ECMA-402 `localeMatcher` option values (GetOption / ResolveLocale).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocaleMatcher {
    Lookup,
    BestFit,
}

/// The resolved locale plus the resolved value of each relevant extension key
/// (`None` corresponds to JS `null`, e.g. the default collation whose value is
/// represented by `null` in locale data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolveLocaleResult {
    /// The resolved locale tag (`[[Locale]]`): the matched available locale
    /// with only the retained/supported Unicode extension fields appended.
    pub(crate) locale: String,
    /// The matched available locale used to load locale data.
    pub(crate) data_locale: String,
    /// Resolved extension values, in the order of the requested keys.
    pub(crate) values: Vec<Option<String>>,
}

/// A language subtag in `Intl.Locale` form. ICU4X's `Language` type is
/// restricted to 2–3 letters; ECMA-402 also accepts the 5–8 letter
/// `unicode_language_subtag` form (`posix`, `abcdefgh`, ...), so it is kept as
/// text here. The ICU-side representation uses `und` as a surrogate for those
/// long languages: ICU4X has no likely-subtags or formatter data keyed by a
/// 5–8 letter language, and `Intl.Locale` treats them as unrecognized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntlLanguage {
    text: String,
}

impl IntlLanguage {
    fn new(text: String) -> Self {
        Self { text }
    }

    /// The canonical language subtag text (`en`, `und`, `abcdefgh`, ...).
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for IntlLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The base identifier (`language-script-region-variants`) of an
/// `Intl.Locale` instance, in the shape `js_locale` reads from
/// [`LocaleRecord::locale`].
#[derive(Debug, Clone)]
pub struct IntlLocaleId {
    pub language: IntlLanguage,
    pub script: Option<Script>,
    pub region: Option<Region>,
    pub variants: Variants,
}

impl fmt::Display for IntlLocaleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.language.as_str())?;
        if let Some(script) = self.script {
            write!(f, "-{}", script.as_str())?;
        }
        if let Some(region) = self.region {
            write!(f, "-{}", region.as_str())?;
        }
        for variant in self.variants.iter() {
            write!(f, "-{}", variant.as_str())?;
        }
        Ok(())
    }
}

/// The canonical `Intl.Locale` value. The ICU representation keeps the
/// canonical subtag casing, aliases and extension ordering; for 5–8 letter
/// language subtags ICU4X cannot store the language, so `icu` carries `und`
/// plus the same script/region/variants/keywords and `long_language` carries
/// the real text.
#[derive(Debug, Clone)]
pub struct IntlLocale {
    pub id: IntlLocaleId,
    icu: Locale,
    long_language: Option<String>,
}

impl IntlLocale {
    fn from_icu(icu: Locale) -> Self {
        let mut locale = Self {
            id: IntlLocaleId {
                language: IntlLanguage::new(String::new()),
                script: None,
                region: None,
                variants: Variants::new(),
            },
            icu,
            long_language: None,
        };
        locale.refresh_id();
        locale
    }

    fn from_long_language(icu: Locale, language: String) -> Self {
        let mut locale = Self::from_icu(icu);
        locale.long_language = Some(language);
        locale.refresh_id();
        locale
    }

    fn refresh_id(&mut self) {
        let language = match &self.long_language {
            Some(language) => language.clone(),
            None => self.icu.id.language.as_str().to_owned(),
        };
        self.id.language = IntlLanguage::new(language);
        self.id.script = self.icu.id.script;
        self.id.region = self.icu.id.region;
        self.id.variants = self.icu.id.variants.clone();
    }

    pub(crate) fn is_long_language(&self) -> bool {
        self.long_language.is_some()
    }

    /// The ICU-side locale representation (ICU4X preferences convert from it).
    pub(crate) fn icu_locale(&self) -> &Locale {
        &self.icu
    }

    /// Drops every locale extension (Unicode, transform, private use) so ICU4X
    /// preferences are sourced only from the base identifier.
    pub(crate) fn clear_extensions(&mut self) {
        self.icu.extensions = icu::locale::extensions::Extensions::new();
    }
}

impl fmt::Display for IntlLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.long_language.is_some() {
            // The ICU surrogate's base identifier begins with `und` and shares
            // the script/region/variants with `id`; only the extension suffix
            // follows the surrogate base.
            let icu_base = self.icu.id.to_string();
            let icu_full = self.icu.to_string();
            let suffix = icu_full.strip_prefix(&icu_base).unwrap_or("");
            write!(f, "{}{}", self.id, suffix)
        } else {
            write!(f, "{}", self.icu)
        }
    }
}

/// The built internal slots of `Intl.Locale` (ECMA-402 §15.2.2):
/// `[[Locale]]` plus the keyword-derived slots. The internal slots use the
/// canonical keyword value: a `true` value serializes to the empty string `""`
/// (e.g. `{firstDayOfWeek: true}` yields `""`), while a bare keyword parsed
/// from a tag keeps its parsing spelling. `locale` is the canonical serialized
/// tag.
#[derive(Debug, Clone)]
pub(crate) struct LocaleRecord {
    pub(crate) locale: IntlLocale,
    pub(crate) calendar: Option<String>,
    pub(crate) collation: Option<String>,
    pub(crate) first_day_of_week: Option<String>,
    pub(crate) hour_cycle: Option<String>,
    pub(crate) case_first: Option<String>,
    pub(crate) numbering_system: Option<String>,
    pub(crate) numeric: bool,
}

#[derive(Debug, Default)]
struct AppliedSlots {
    calendar: Option<String>,
    collation: Option<String>,
    first_day_of_week: Option<String>,
    hour_cycle: Option<String>,
    case_first: Option<String>,
    numbering_system: Option<String>,
    numeric: bool,
}

impl LocaleRecord {
    /// Builds the slots from a canonical locale value alone (the construction
    /// path used by `maximize`/`minimize`, whose `Construct(%Intl.Locale%)`
    /// reparses the resulting tag with no options).
    pub(crate) fn from_locale(mut locale: IntlLocale) -> Self {
        canonicalize_locale_in_place(&mut locale);
        let calendar = property(&locale, "ca");
        let collation = property(&locale, "co");
        let first_day_of_week = property(&locale, "fw");
        let hour_cycle = property(&locale, "hc");
        let case_first = property(&locale, "kf");
        let numbering_system = property(&locale, "nu");
        let numeric = matches!(property(&locale, "kn").as_deref(), Some("") | Some("true"));
        Self {
            locale,
            calendar,
            collation,
            first_day_of_week,
            hour_cycle,
            case_first,
            numbering_system,
            numeric,
        }
    }
}

/// Parse a BCP-47 locale tag.
///
/// ECMA-402 accepts the 5–8 letter `unicode_language_subtag` form, which
/// ICU4X's `Language` type cannot represent (it is a 2–3 letter subtag). Such
/// tags are parsed with `und` in the language position so script/region/
/// variants/extensions still go through ICU4X, and the real language text is
/// kept on the returned [`IntlLocale`].
pub fn parse_locale(tag: &str) -> Result<IntlLocale, IntlError> {
    match Locale::try_from_str(tag) {
        Ok(icu) => Ok(IntlLocale::from_icu(icu)),
        Err(error) => match parse_long_language(tag) {
            Some((language, icu)) => Ok(IntlLocale::from_long_language(icu, language)),
            None => Err(IntlError::LocaleParse(error.to_string())),
        },
    }
}

fn parse_icu_locale(tag: &str) -> Result<Locale, IntlError> {
    Locale::try_from_str(tag).map_err(|e| IntlError::LocaleParse(e.to_string()))
}

/// Parses a tag whose first subtag is a 5–8 letter language by substituting
/// `und` for the language and delegating the remaining subtags to ICU4X.
fn parse_long_language(tag: &str) -> Option<(String, Locale)> {
    let mut parts = tag.split('-');
    let language = parts.next()?;
    if !(5..=8).contains(&language.len())
        || !language.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    let rest: Vec<&str> = parts.collect();
    if rest.iter().any(|part| part.is_empty()) {
        return None;
    }
    let surrogate = if rest.is_empty() {
        "und".to_owned()
    } else {
        format!("und-{}", rest.join("-"))
    };
    let icu = Locale::try_from_str(&surrogate).ok()?;
    Some((language.to_ascii_lowercase(), icu))
}

/// CLDR 49 `keyword.u` type aliases (`_alias` field): each alias maps to its
/// canonical value. Host-applied here because ICU4X 2.4's
/// `LocaleCanonicalizer` does not carry the CLDR bcp47 type aliases (UTS #35
/// §3.2.1). Type aliases are per-key: `ks primary -> level1`, `ms imperial ->
/// uksystem`; T-extension `t m0 names -> prprname`.
const COLLATION_STRENGTH_ALIASES: &[(&str, &str)] = &[
    ("primary", "level1"),
    ("secondary", "level2"),
    ("tertiary", "level3"),
    ("quaternary", "level4"),
    ("quarternary", "level4"),
    ("identical", "identic"),
];
const MEASUREMENT_SYSTEM_ALIASES: &[(&str, &str)] = &[("imperial", "uksystem")];
const TRANSFORM_EXTENSION_ALIASES: &[(&str, &str)] = &[("names", "prprname")];

/// UTS #35 keyword value canonicalization: ASCII-lowercase plus the documented
/// ICU4X calendar aliases (`islamicc` → `islamic-civil`,
/// `ethiopic-amete-alem` → `ethioaa`), the CLDR bcp47 type aliases
/// (`ks primary -> level1`, `ms imperial -> uksystem`,
/// `t m0 names -> prprname`, ...), and the CLDR 49 `tz` timezone aliases
/// (`cnckg` -> `cnsha`, `eire` -> `iedub`, `est` -> `papty`, `gmt0` -> `gmt`,
/// `uct`/`zulu` -> `utc`, ...) from the generated
/// [`crate::intl::locale_alias_data::TZ_ALIASES`] table (UTS #35 §3.6.4 /
/// §3.7.1). Unknown values stay lowercase.
pub(crate) fn canonicalize_uvalue(key: &str, value: &str) -> String {
    let key = key.to_ascii_lowercase();
    let lower = value.to_ascii_lowercase();
    if key.as_str() == "ca"
        && let Ok(parsed) = Value::try_from_str(&lower)
        && let Ok(algorithm) = CalendarAlgorithm::try_from(&parsed)
    {
        return algorithm.as_str().to_owned();
    }
    if key.as_str() == "tz"
        && let Some(canonical) = lookup_tz_alias(&lower)
    {
        return canonical.to_owned();
    }
    // CLDR bcp47 type aliases are per key, so dispatch on the key.
    if key.as_str() == "ks" {
        if let Some(canonical) = COLLATION_STRENGTH_ALIASES
            .iter()
            .find_map(|(alias, canonical)| (*alias == lower).then_some(*canonical))
        {
            return canonical.to_owned();
        }
    }
    if key.as_str() == "ms" {
        if let Some(canonical) = MEASUREMENT_SYSTEM_ALIASES
            .iter()
            .find_map(|(alias, canonical)| (*alias == lower).then_some(*canonical))
        {
            return canonical.to_owned();
        }
    }
    // T-extension keywords carry their key as part of the alias lookup target.
    if key.as_str() == "m0" {
        if let Some(canonical) = TRANSFORM_EXTENSION_ALIASES
            .iter()
            .find_map(|(alias, canonical)| (*alias == lower).then_some(*canonical))
        {
            return canonical.to_owned();
        }
    }
    lower
}

fn keyword_value_from_string(value: &str) -> Result<Value, IntlError> {
    if value.is_empty() {
        return Ok(Value::new_empty());
    }
    Value::try_from_str(value)
        .map_err(|error| IntlError::InvalidValue(format!("keyword value `{value}`: {error}")))
}

/// Rewrites canonicalizable Unicode extension keyword values on a parsed
/// locale: currently the CLDR `ca` aliases `islamicc` and
/// `ethiopic-amete-alem`, which ICU4X 2.4 documents as not yet handled by its
/// `LocaleCanonicalizer` data.
pub(crate) fn canonicalize_keyword_values(locale: &mut Locale) {
    let ca = key!("ca");
    if let Some(current) = locale.extensions.unicode.keywords.get(&ca).cloned() {
        let raw = current.to_string();
        let canonical = canonicalize_uvalue("ca", &raw);
        if canonical != raw
            && let Ok(parsed) = Value::try_from_str(&canonical)
        {
            locale.extensions.unicode.keywords.set(ca, parsed);
        }
    }

    // CLDR 49 `timezone.json` `keyword.u.tz` alias canonicalization (UTS #35
    // §3.6.4 / §3.7.1): ICU4X 2.4's `LocaleCanonicalizer` data does not carry
    // the `tz` aliases, so rewrite the parsed keyword value through the
    // generated alias table.
    let tz = key!("tz");
    if let Some(current) = locale.extensions.unicode.keywords.get(&tz).cloned() {
        let raw = current.to_string();
        let canonical = canonicalize_uvalue("tz", &raw);
        if canonical != raw
            && let Ok(parsed) = Value::try_from_str(&canonical)
        {
            locale.extensions.unicode.keywords.set(tz, parsed);
        }
    }

    // CLDR bcp47/collation.xml `keyword.u.ks` (collation strength) and
    // bcp47/measurement.xml `keyword.u.ms` (measurement system) type aliases:
    // `ks primary -> level1`, `ms imperial -> uksystem`. ICU4X 2.4's
    // `LocaleCanonicalizer` data does not carry these type aliases, so rewrite
    // the parsed keyword values through the alias tables.
    for key_text in ["ks", "ms"] {
        let Ok(k) = Key::try_from_str(key_text) else {
            continue;
        };
        let Some(current) = locale.extensions.unicode.keywords.get(&k).cloned() else {
            continue;
        };
        let raw = current.to_string();
        let canonical = canonicalize_uvalue(key_text, &raw);
        if canonical != raw
            && let Ok(parsed) = Value::try_from_str(&canonical)
        {
            locale.extensions.unicode.keywords.set(k, parsed);
        }
    }

    // CLDR bcp47/collation.xml declares "yes" as an alias for "true" for the
    // boolean collation keys kb, kc, kh, kk and kn; UTS #35 represents a true
    // keyword value by the bare key (ICU4X's `Value` drops the "true" subtag,
    // but not the alias).
    for key_text in ["kb", "kc", "kh", "kk", "kn"] {
        let Ok(k) = Key::try_from_str(key_text) else {
            continue;
        };
        let Some(current) = locale.extensions.unicode.keywords.get(&k).cloned() else {
            continue;
        };
        if current.to_string() == "yes" {
            locale
                .extensions
                .unicode
                .keywords
                .set(k, Value::new_empty());
        }
    }

    // CLDR bcp47/transform.xml `keyword.t.m0` type alias canonicalization
    // (`names` -> `prprname`): ICU4X 2.4's `LocaleCanonicalizer` data does not
    // carry the CLDR transform type aliases, so rewrite the parsed T-extension
    // value through the alias table.
    let m0_key = transform_key!("m0");
    if let Some(current) = locale.extensions.transform.fields.get(&m0_key).cloned() {
        let raw = current.to_string();
        let canonical = canonicalize_uvalue("m0", &raw);
        if canonical != raw
            && let Ok(parsed) = TransformValue::try_from_str(&canonical)
        {
            locale.extensions.transform.fields.set(m0_key, parsed);
        }
    }
}

fn canonicalize_icu_locale_in_place(locale: &mut Locale) {
    let canonicalizer = LocaleCanonicalizer::new_extended();
    let _ = canonicalizer.canonicalize(locale);
    canonicalize_keyword_values(locale);
}

/// Applies UTS #35 Annex C canonicalization plus the host alias rules in
/// place.
pub(crate) fn canonicalize_locale_in_place(locale: &mut IntlLocale) {
    canonicalize_icu_locale_in_place(&mut locale.icu);
    locale.refresh_id();
}

/// Canonicalize a locale tag per UTS #35 Annex C.
pub fn canonicalize(tag: &str) -> Result<String, IntlError> {
    let mut locale = parse_locale(tag)?;
    canonicalize_locale_in_place(&mut locale);
    Ok(locale.to_string())
}

/// ECMA-402 GetCanonicalLocales: parse + canonicalize + dedupe (preserving order).
pub fn get_canonical_locales(tags: &[&str]) -> Result<Vec<String>, IntlError> {
    let mut seen: Vec<String> = Vec::new();
    for tag in tags {
        let canonical = canonicalize(tag)?;
        if !seen.contains(&canonical) {
            seen.push(canonical);
        }
    }
    Ok(seen)
}

fn validate_unicode_type_value(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|part| {
            (3..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

/// Option-level validation mirrors the constructor's UpdateLanguageId /
/// GetStringOption checks so validation errors surface at the option's getter
/// position (before later getters run).
pub(crate) fn validate_language_option(raw: &str) -> Result<(), IntlError> {
    normalize_language_option(raw).map(|_| ())
}

/// A language option canonicalized into either an ICU4X `Language` (2–3
/// letters) or the 5–8 letter text form.
enum NormalizedLanguage {
    Short(Language),
    Long(String),
}

pub(crate) fn validate_script_option(raw: &str) -> Result<(), IntlError> {
    Script::try_from_str(raw)
        .map(|_| ())
        .map_err(|_| invalid_option("script", raw))
}

pub(crate) fn validate_region_option(raw: &str) -> Result<(), IntlError> {
    Region::try_from_str(raw)
        .map(|_| ())
        .map_err(|_| invalid_option("region", raw))
}

pub(crate) fn validate_variants_option(raw: &str) -> Result<(), IntlError> {
    parse_variants_option(raw).map(|_| ())
}

pub(crate) fn validate_unicode_type_option(option: &str, raw: &str) -> Result<(), IntlError> {
    if validate_unicode_type_value(raw) {
        Ok(())
    } else {
        Err(invalid_option(option, raw))
    }
}

fn invalid_option(option: &str, value: &str) -> IntlError {
    IntlError::InvalidValue(format!("{option} `{value}`"))
}

/// Extracts the legacy `ca` keyword string for the slot.
fn keyword_slot(locale: &IntlLocale, key: &str) -> Option<String> {
    property(locale, key)
}

fn apply_base_options(locale: &mut IntlLocale, options: &LocaleOptions) -> Result<(), IntlError> {
    if let Some(raw) = &options.language {
        match normalize_language_option(raw)? {
            NormalizedLanguage::Short(language) => {
                locale.icu.id.language = language;
                locale.long_language = None;
            }
            NormalizedLanguage::Long(text) => {
                locale.icu.id.language = Language::UNKNOWN;
                locale.long_language = Some(text);
            }
        }
    }
    if let Some(raw) = &options.script {
        let script = Script::try_from_str(raw).map_err(|_| invalid_option("script", raw))?;
        locale.icu.id.script = Some(script);
    }
    if let Some(raw) = &options.region {
        let region = Region::try_from_str(raw).map_err(|_| invalid_option("region", raw))?;
        locale.icu.id.region = Some(region);
    }
    if let Some(raw) = &options.variants {
        locale.icu.id.variants = parse_variants_option(raw)?;
    }
    locale.refresh_id();
    Ok(())
}

fn normalize_language_option(raw: &str) -> Result<NormalizedLanguage, IntlError> {
    let lower = raw.to_ascii_lowercase();
    if lower.is_empty() || !lower.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err(invalid_option("language", raw));
    }
    match lower.len() {
        2..=3 => Language::try_from_str(&lower)
            .map(NormalizedLanguage::Short)
            .map_err(|_| invalid_option("language", raw)),
        // ECMA-402 accepts the 5–8 letter unicode_language_subtag form; ICU4X
        // cannot store it in `Language`, so the text is kept on `IntlLocale`.
        5..=8 => Ok(NormalizedLanguage::Long(lower)),
        _ => Err(invalid_option("language", raw)),
    }
}

fn parse_variants_option(raw: &str) -> Result<Variants, IntlError> {
    if raw.is_empty() {
        return Err(invalid_option("variants", raw));
    }
    let lower = raw.to_ascii_lowercase();
    let mut variants = Variants::new();
    for part in lower.split('-') {
        if part.is_empty() {
            return Err(invalid_option("variants", raw));
        }
        let variant = Variant::try_from_str(part).map_err(|_| invalid_option("variants", raw))?;
        if !variants.push(variant) {
            return Err(invalid_option("variants", raw));
        }
    }
    Ok(variants)
}

/// ECMA-402 WeekdayToUValue (Table 26): numeric day strings map to the
/// corresponding UTS #35 first-day identifier; any other string is unchanged.
pub(crate) fn weekday_to_uvalue(fw: &str) -> String {
    let mapped = match fw {
        "0" => "sun",
        "1" => "mon",
        "2" => "tue",
        "3" => "wed",
        "4" => "thu",
        "5" => "fri",
        "6" => "sat",
        "7" => "sun",
        other => other,
    };
    mapped.to_owned()
}

/// ECMA-402 WeekdayUValueToNumber: canonical UTS #35 first-day identifier to
/// ISO 8601 day number (Monday = 1 .. Sunday = 7).
pub(crate) fn weekday_uvalue_to_number(fw: &str) -> Option<u8> {
    match fw {
        "mon" => Some(1),
        "tue" => Some(2),
        "wed" => Some(3),
        "thu" => Some(4),
        "fri" => Some(5),
        "sat" => Some(6),
        "sun" => Some(7),
        _ => None,
    }
}

fn apply_keyword_option(
    locale: &mut IntlLocale,
    keyword: &str,
    option_name: &str,
    raw: Option<&str>,
    validate: bool,
) -> Result<Option<String>, IntlError> {
    let key =
        Key::try_from_str(keyword).map_err(|_| invalid_option(option_name, raw.unwrap_or("")))?;
    let Some(raw) = raw else {
        return Ok(keyword_slot(locale, keyword));
    };
    if validate && !validate_unicode_type_value(raw) {
        return Err(invalid_option(option_name, raw));
    }
    let canonical = canonicalize_uvalue(keyword, raw);
    let parsed = keyword_value_from_string(&canonical)?;
    let serialized = parsed.to_string();
    locale.icu.extensions.unicode.keywords.set(key, parsed);
    // The internal slot is the canonical keyword value: the special-cased
    // "true" value serializes to the empty string (e.g. `firstDayOfWeek: true`
    // yields `""`, while `false` yields `"false"`).
    Ok(Some(serialized))
}

fn apply_options_core(
    locale: &mut IntlLocale,
    options: &LocaleOptions,
) -> Result<AppliedSlots, IntlError> {
    apply_base_options(locale, options)?;

    let calendar =
        apply_keyword_option(locale, "ca", "calendar", options.calendar.as_deref(), true)?;
    let collation = apply_keyword_option(
        locale,
        "co",
        "collation",
        options.collation.as_deref(),
        true,
    )?;
    let first_day_of_week = match options.first_day_of_week.as_deref() {
        None => keyword_slot(locale, "fw"),
        Some(raw) => {
            let mapped = weekday_to_uvalue(raw);
            apply_keyword_option(locale, "fw", "firstDayOfWeek", Some(&mapped), true)?
        }
    };
    let hour_cycle = match options.hour_cycle {
        None => keyword_slot(locale, "hc"),
        Some(hour_cycle) => {
            let value = match hour_cycle {
                HourCycleOption::H11 => "h11",
                HourCycleOption::H12 => "h12",
                HourCycleOption::H23 => "h23",
                HourCycleOption::H24 => "h24",
            };
            apply_keyword_option(locale, "hc", "hourCycle", Some(value), false)?
        }
    };
    let case_first = match options.case_first {
        None => keyword_slot(locale, "kf"),
        Some(case_first) => {
            let value = match case_first {
                CaseFirstOption::Upper => "upper",
                CaseFirstOption::Lower => "lower",
                CaseFirstOption::False => "false",
            };
            apply_keyword_option(locale, "kf", "caseFirst", Some(value), false)?
        }
    };
    let numbering_system = apply_keyword_option(
        locale,
        "nu",
        "numberingSystem",
        options.numbering_system.as_deref(),
        true,
    )?;
    let numeric = match options.numeric {
        Some(flag) => {
            let raw = if flag { "true" } else { "false" };
            let canonical = canonicalize_uvalue("kn", raw);
            let parsed = keyword_value_from_string(&canonical)?;
            locale
                .icu
                .extensions
                .unicode
                .keywords
                .set(key!("kn"), parsed);
            matches!(canonical.as_str(), "" | "true")
        }
        None => matches!(
            keyword_slot(locale, "kn").as_deref(),
            Some("") | Some("true")
        ),
    };
    locale.refresh_id();

    Ok(AppliedSlots {
        calendar,
        collation,
        first_day_of_week,
        hour_cycle,
        case_first,
        numbering_system,
        numeric,
    })
}

/// Apply ECMA-402 Locale options onto a parsed locale (host composition of
/// base subtags and Unicode extension keywords), then canonicalize it per UTS
/// #35.
pub fn apply_options(locale: &mut IntlLocale, options: &LocaleOptions) -> Result<(), IntlError> {
    let _ = apply_options_core(locale, options)?;
    canonicalize_locale_in_place(locale);
    Ok(())
}

fn build_locale(
    tag: &str,
    options: &LocaleOptions,
) -> Result<(IntlLocale, AppliedSlots), IntlError> {
    let mut locale = parse_locale(tag)?;
    canonicalize_locale_in_place(&mut locale);
    let slots = apply_options_core(&mut locale, options)?;
    canonicalize_locale_in_place(&mut locale);
    Ok((locale, slots))
}

/// Build a locale from a tag + options (two UTS #35 canonicalizations:
/// before applying options, so tag aliases like `und-Armn-SU` are canonical
/// before overrides, and after, so option values and the rebuilt base name
/// canonicalize).
pub fn locale_from(tag: &str, options: &LocaleOptions) -> Result<IntlLocale, IntlError> {
    Ok(build_locale(tag, options)?.0)
}

/// Build the `Intl.Locale` internal-slot record from a tag + options.
pub(crate) fn locale_record_from(
    tag: &str,
    options: &LocaleOptions,
) -> Result<LocaleRecord, IntlError> {
    let (locale, slots) = build_locale(tag, options)?;
    Ok(LocaleRecord {
        locale,
        calendar: slots.calendar,
        collation: slots.collation,
        first_day_of_week: slots.first_day_of_week,
        hour_cycle: slots.hour_cycle,
        case_first: slots.case_first,
        numbering_system: slots.numbering_system,
        numeric: slots.numeric,
    })
}

/// ECMA-402 Intl.Locale.prototype.maximize: Add Likely Subtags.
///
/// ICU4X's maximizer intentionally leaves a bare `und` and unresolved
/// `und+script/region` identifiers unchanged. UTS #35 Add Likely Subtags maps
/// the `und` row to `en-Latn-US` and fills only missing subtags, so explicit
/// script/region subtags are preserved (`und-AQ` → `en-Latn-AQ`). 5–8 letter
/// language subtags have no likely-subtags data (ICU4X's narrow `Language`
/// cannot address them); they stay unchanged, matching the "unrecognized
/// language" result.
pub fn maximize(locale: &IntlLocale) -> IntlLocale {
    if locale.is_long_language() {
        return locale.clone();
    }
    let expander = LocaleExpander::new_extended();
    let mut result = locale.clone();
    let _ = expander.maximize(&mut result.icu.id);
    if result.icu.id.language.is_unknown() {
        result.icu.id.language = language!("en");
        if result.icu.id.script.is_none() {
            result.icu.id.script = Some(script!("Latn"));
        }
        if result.icu.id.region.is_none() {
            result.icu.id.region = Some(region!("US"));
        }
    }
    result.refresh_id();
    result
}

/// ECMA-402 Intl.Locale.prototype.minimize: Remove Likely Subtags.
///
/// UTS #35 Remove Likely Subtags starts with Add Likely Subtags; applying
/// [`maximize`](Self) first supplies the `und` → `en-Latn-US` fallback so
/// `new Intl.Locale("und").minimize()` yields `en`.
pub fn minimize(locale: &IntlLocale, favor_script: bool) -> IntlLocale {
    if locale.is_long_language() {
        return locale.clone();
    }
    let mut result = maximize(locale);
    let expander = LocaleExpander::new_extended();
    let _ = if favor_script {
        expander.minimize_favor_script(&mut result.icu.id)
    } else {
        expander.minimize(&mut result.icu.id)
    };
    result.refresh_id();
    result
}

/// ECMA-402 Locale properties (host-composed from Unicode extension keywords).
///
/// The returned value is the raw keyword text. The `kn` keyword in particular
/// uses the Unicode special-case representation: `kn` (numeric = true) parses
/// to the empty `Value`, whose `to_string()` is the empty string, and
/// `kn-false` parses to `"false"`. The JS `numeric` accessor maps "true or
/// empty" to the boolean `true` and every other value/absence to `false`.
fn property_icu(locale: &Locale, key: &str) -> Option<String> {
    let k = Key::try_from_str(key).ok()?;
    locale
        .extensions
        .unicode
        .keywords
        .get(&k)
        .map(|v| v.to_string())
}

pub fn property(locale: &IntlLocale, key: &str) -> Option<String> {
    property_icu(&locale.icu, key)
}

/// Whether the Unicode extension carries the named keyword at all (its value
/// may be the empty special-case representation, e.g. `kn`).
pub fn has_keyword(locale: &IntlLocale, key: &str) -> bool {
    let Ok(k) = Key::try_from_str(key) else {
        return false;
    };
    locale.icu.extensions.unicode.keywords.get(&k).is_some()
}

/// ECMA-402 `Intl.Locale.prototype.baseName`: the locale without extensions
/// (language-script-region-variants).
pub fn base_name(locale: &IntlLocale) -> String {
    locale.id.to_string()
}

// ---------------------------------------------------------------------------
// Available locales, FilterLocales and ResolveLocale.
// ---------------------------------------------------------------------------

fn locale_language_available(prefix: &str) -> bool {
    let Ok(lid) = prefix.parse::<LanguageIdentifier>() else {
        return false;
    };
    if lid.language.is_unknown() {
        return false;
    }
    // Availability is decided at the language level from ICU4X's compiled
    // likely-subtags dataset: maximum likely subtags exist for every language
    // in that dataset, so maximizing a language-only identifier modifies it
    // when the language is known and leaves it unchanged when the language has
    // no likely-subtags entry (e.g. private-use/unknown and ISO special codes).
    // `maximize` on a language-only identifier avoids the early return that
    // an already-scripted/regional identifier would take.
    let mut language_lid = LanguageIdentifier {
        language: lid.language,
        script: None,
        region: None,
        variants: Variants::new(),
    };
    match LocaleExpander::new_extended().maximize(&mut language_lid) {
        TransformResult::Modified => true,
        TransformResult::Unmodified => false,
    }
}

fn lookup_matching_base(prefix: &str) -> Result<Option<String>, IntlError> {
    let mut current = prefix.to_owned();
    while !current.is_empty() {
        if locale_language_available(&current) {
            return Ok(Some(current));
        }
        let bytes = current.as_bytes();
        let mut pos = current.rfind('-').unwrap_or(0);
        while pos >= 2 && bytes[pos - 2] == b'-' {
            pos -= 2;
        }
        current.truncate(pos);
    }
    Ok(None)
}

fn lookup_matching_locale(
    requested_locales: &[String],
    _matcher: LocaleMatcher,
) -> Result<Option<(String, Vec<(String, String)>)>, IntlError> {
    for tag in requested_locales {
        let locale = parse_locale(tag)?;
        // Matching is over the ICU-representable base identifier; 5–8 letter
        // languages are unregistered and their surrogate base is `und`.
        let base = locale.icu.id.to_string();
        if let Some(matched) = lookup_matching_base(&base)? {
            let keywords = locale
                .icu
                .extensions
                .unicode
                .keywords
                .iter()
                .map(|(key, value)| (key.as_str().to_owned(), value.to_string()))
                .collect();
            return Ok(Some((matched, keywords)));
        }
    }
    Ok(None)
}

fn insert_unicode_extension_and_canonicalize(
    base: &str,
    ufields: &[(String, String)],
) -> Result<String, IntlError> {
    if ufields.is_empty() {
        return canonicalize(base);
    }
    let mut locale = parse_icu_locale(base)?;
    let _ = locale.extensions.unicode.attributes.clear();
    let _ = locale.extensions.unicode.keywords.clear();
    for (keyword, value) in ufields {
        let parsed_key = Key::try_from_str(keyword)
            .map_err(|_| IntlError::InvalidValue(format!("keyword `{keyword}`")))?;
        let parsed_value = keyword_value_from_string(value)?;
        locale
            .extensions
            .unicode
            .keywords
            .set(parsed_key, parsed_value);
    }
    canonicalize_icu_locale_in_place(&mut locale);
    Ok(locale.to_string())
}

/// ECMA-402 §9.2.7 ResolveLocale over ICU4X's available locale set.
///
/// `supported_values(data_locale, key)` returns the locale data's supported
/// values for `key`, with the default value (or `None` for JS `null`) first;
/// for example Collator's `"co"` list starts with `None` followed by the
/// locale's supported tailorings, and `"kn"` lists `"false"`/`"true"`.
pub(crate) fn resolve_locale(
    requested_locales: &[String],
    locale_matcher: LocaleMatcher,
    relevant_extension_keys: &[&str],
    option_values: &[(&str, Option<String>)],
    mut supported_values: impl FnMut(&str, &str) -> Result<Vec<Option<String>>, IntlError>,
) -> Result<ResolveLocaleResult, IntlError> {
    let (found_locale, extension_keywords) =
        match lookup_matching_locale(requested_locales, locale_matcher)? {
            Some((locale, keywords)) => (locale, keywords),
            None => ("en-US".to_owned(), Vec::new()),
        };
    let mut values = Vec::with_capacity(relevant_extension_keys.len());
    let mut retained_ufields: Vec<(String, String)> = Vec::new();
    for key in relevant_extension_keys {
        let supported = supported_values(&found_locale, key)?;
        let mut value = supported.first().cloned().flatten();
        let mut retained_ufield: Option<(String, String)> = None;
        if let Some((_, raw_extension)) = extension_keywords
            .iter()
            .find(|(extension_key, _)| extension_key.as_str().eq_ignore_ascii_case(*key))
        {
            let uvalue = if raw_extension.is_empty() {
                "true".to_owned()
            } else {
                canonicalize_uvalue(key, raw_extension)
            };
            if supported
                .iter()
                .any(|candidate| candidate.as_deref() == Some(uvalue.as_str()))
            {
                value = Some(uvalue);
                retained_ufield = Some(((*key).to_owned(), raw_extension.clone()));
            }
        }
        if let Some(raw_option) = option_values
            .iter()
            .find(|(option_key, _)| *option_key == *key)
            .and_then(|(_, option_value)| option_value.clone())
        {
            let mut options_value = canonicalize_uvalue(key, &raw_option);
            if options_value.is_empty() {
                options_value = "true".to_owned();
            }
            if value.as_deref() != Some(options_value.as_str())
                && supported
                    .iter()
                    .any(|candidate| candidate.as_deref() == Some(options_value.as_str()))
            {
                value = Some(options_value);
                retained_ufield = None;
            }
        }
        if let Some(ufield) = retained_ufield {
            retained_ufields.push(ufield);
        }
        values.push(value);
    }
    let locale = if retained_ufields.is_empty() {
        found_locale.clone()
    } else {
        insert_unicode_extension_and_canonicalize(&found_locale, &retained_ufields)?
    };
    Ok(ResolveLocaleResult {
        locale,
        data_locale: found_locale,
        values,
    })
}

/// ECMA-402 §9.2.9 FilterLocales: the requested locales for which a matching
/// available locale exists, preserving requested order and tags.
pub(crate) fn filter_locales(
    requested_locales: &[String],
    matcher: LocaleMatcher,
) -> Result<Vec<String>, IntlError> {
    let mut subset = Vec::new();
    for tag in requested_locales {
        let locale = parse_locale(tag)?;
        let base = locale.icu.id.to_string();
        if lookup_matching_locale(std::slice::from_ref(&base), matcher)?.is_some() {
            subset.push(tag.clone());
        }
    }
    Ok(subset)
}

// ---------------------------------------------------------------------------
// Locale-info abstract operations (§15.5).
// ---------------------------------------------------------------------------

/// CLDR 49.0.0 `cldr-core/supplemental/calendarPreferenceData.json`, the
/// ordered per-region calendar preferences, mapped to ECMA-402 identifiers
/// (`gregorian` -> `gregory`). This is the data source for
/// `CalendarsOfLocale` (ECMA-402's ordered list); entries absent from the
/// table fall back to the world region `001` (`["gregory"]`).
const CALENDAR_PREFERENCES: &[(&str, &[&str])] = &[
    ("001", &["gregory"]),
    (
        "AE",
        &[
            "gregory",
            "islamic-umalqura",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    (
        "AF",
        &[
            "persian",
            "gregory",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    ("AL", &["gregory", "islamic-civil", "islamic-tbla"]),
    ("AZ", &["gregory", "islamic-civil", "islamic-tbla"]),
    (
        "BD",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "BH",
        &[
            "gregory",
            "islamic-umalqura",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    ("CN", &["gregory", "chinese"]),
    ("CX", &["gregory", "chinese"]),
    (
        "DJ",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "DZ",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "EG",
        &[
            "gregory",
            "coptic",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    (
        "EH",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "ER",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("ET", &["gregory", "ethiopic"]),
    ("HK", &["gregory", "chinese"]),
    (
        "ID",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "IL",
        &[
            "gregory",
            "hebrew",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    ("IN", &["gregory", "indian"]),
    (
        "IQ",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "IR",
        &[
            "persian",
            "gregory",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    (
        "JO",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("JP", &["gregory", "japanese"]),
    (
        "KM",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("KR", &["gregory", "dangi"]),
    (
        "KW",
        &[
            "gregory",
            "islamic-umalqura",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    (
        "LB",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "LY",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "MA",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("MO", &["gregory", "chinese"]),
    (
        "MR",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("MV", &["gregory", "islamic-civil", "islamic-tbla"]),
    (
        "MY",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "NE",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "OM",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "PK",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "PS",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "QA",
        &[
            "gregory",
            "islamic-umalqura",
            "islamic",
            "islamic-civil",
            "islamic-tbla",
        ],
    ),
    (
        "SA",
        &["gregory", "islamic-umalqura", "islamic", "islamic-rgsa"],
    ),
    (
        "SD",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("SG", &["gregory", "chinese"]),
    (
        "SY",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    (
        "TD",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("TH", &["buddhist", "gregory"]),
    ("TJ", &["gregory", "islamic-civil", "islamic-tbla"]),
    ("TM", &["gregory", "islamic-civil", "islamic-tbla"]),
    (
        "TN",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
    ("TR", &["gregory", "islamic-civil", "islamic-tbla"]),
    ("TW", &["gregory", "roc", "chinese"]),
    ("UZ", &["gregory", "islamic-civil", "islamic-tbla"]),
    ("XK", &["gregory", "islamic-civil", "islamic-tbla"]),
    (
        "YE",
        &["gregory", "islamic", "islamic-civil", "islamic-tbla"],
    ),
];

/// CLDR `CanonicalUnicodeSubdivision`: the region prefix of a `rg`/`sd`
/// subdivision keyword value (`gbzzzz`, `gbeng`, `th10`, ...).
fn canonical_subdivision_region(locale: &IntlLocale, keyword: &str) -> Option<Region> {
    let raw = property(locale, keyword)?;
    let value = Value::try_from_str(&raw).ok()?;
    RegionalSubdivision::try_from(value)
        .ok()
        .map(|subdivision| subdivision.region)
}

/// ECMA-402 `RegionPreference`: `[[Region]]` (region subtag, else `sd`,
/// else Add Likely Subtags, else `"001"`) and `[[RegionOverride]]` (the `rg`
/// subdivision's region).
fn region_preference(locale: &IntlLocale) -> (Region, Option<Region>) {
    let region_override = canonical_subdivision_region(locale, "rg");
    let mut region = locale.id.region;
    if region.is_none() {
        region = canonical_subdivision_region(locale, "sd");
    }
    if region.is_none() {
        region = maximize(locale).icu.id.region;
    }
    (region.unwrap_or_else(|| region!("001")), region_override)
}

/// The region used to look up region-specific data: the `rg` override when
/// present, otherwise `RegionPreference`'s `[[Region]]`.
fn region_preference_lookup_region(locale: &IntlLocale) -> Region {
    let (region, region_override) = region_preference(locale);
    region_override.unwrap_or(region)
}

fn calendar_preferences(region: &Region) -> &'static [&'static str] {
    CALENDAR_PREFERENCES
        .iter()
        .find(|(key, _)| *key == region.as_str())
        .map(|(_, list)| *list)
        .or_else(|| {
            CALENDAR_PREFERENCES
                .iter()
                .find(|(key, _)| *key == "001")
                .map(|(_, list)| *list)
        })
        .unwrap_or(&["gregory"])
}

/// ECMA-402 CalendarsOfLocale. An explicit `[[Calendar]]` is returned as the
/// single-element list; otherwise the ordered CLDR 49 calendar preference for
/// the RegionPreference lookup region is returned.
pub(crate) fn calendars_of_locale(
    locale: &IntlLocale,
    calendar: Option<&str>,
) -> Result<Vec<String>, IntlError> {
    if let Some(calendar) = calendar {
        return Ok(vec![calendar.to_owned()]);
    }
    let lookup_region = region_preference_lookup_region(locale);
    Ok(calendar_preferences(&lookup_region)
        .iter()
        .map(|calendar| (*calendar).to_owned())
        .collect())
}

const TAILORING_COLLATIONS: [CollationType; 13] = [
    CollationType::Compat,
    CollationType::Dict,
    CollationType::Ducet,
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

/// ECMA-402 CollationsOfLocale. Explicit `[[Collation]]` is returned as the
/// single-element list; otherwise the locale's supported tailoring collations
/// are probed from ICU4X's `CollationMetadataV1` data in both providers —
/// the baked `icu_collator_data` tries and the official datagen blob embedded
/// at `crates/interpreter/data/collator_search.blob`
/// (`tools/icu-collator-datagen`, CLDR 49.0.0 with `search*` collations
/// enabled). The blob contributes `ko<0x1E>searchjl` and `ln<0x1E>phonetic`,
/// which the baked tries omit (`Collator::try_new_with_buffer_provider` over
/// the blob is the constructor used by `usage: "search"`, so the data is
/// backing real collators).
pub(crate) fn collations_of_locale(
    locale: &IntlLocale,
    collation: Option<&str>,
) -> Result<Vec<String>, IntlError> {
    if let Some(collation) = collation {
        return Ok(vec![collation.to_owned()]);
    }
    let prefs: CollatorPreferences = (&locale.icu).into();
    let data_locale = CollationMetadataV1::INFO.make_locale(prefs.locale_preferences);
    let mut list = Vec::new();
    for candidate in TAILORING_COLLATIONS {
        let attrs = DataMarkerAttributes::try_from_str(candidate.as_str()).map_err(|_| {
            IntlError::DataUnavailable(format!(
                "invalid collation marker attribute `{}`",
                candidate.as_str()
            ))
        })?;
        let mut metadata = DataRequestMetadata::default();
        metadata.silent = true;
        let request = DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, &data_locale),
            metadata,
        };
        let baked = match <CollatorBaked as DataProvider<CollationMetadataV1>>::load(
            &CollatorBaked,
            request,
        ) {
            Ok(_) => true,
            Err(error) if matches!(error.kind, DataErrorKind::IdentifierNotFound) => false,
            Err(error) => return Err(IntlError::DataUnavailable(error.to_string())),
        };
        let blob = if baked {
            false
        } else {
            crate::intl::collator::blob_collation_metadata_present(&data_locale, candidate)?
        };
        if baked || blob {
            list.push(candidate.as_str().to_owned());
        }
    }
    list.sort();
    list.dedup();
    Ok(list)
}

/// ECMA-402 HourCyclesOfLocale. Explicit `[[HourCycle]]` is returned as the
/// single-element list; otherwise the CLDR 49 `timeData.json` region preference
/// (`lookup_hour_cycle_region_preference`) is consulted first for the
/// `RegionPreference` lookup region. Region `JP` is deliberately excluded from
/// that table: ICU4X 2.4 keeps Japan's special case using pattern H11
/// (`Hour::from_prefs` `Clock12` → `Some(JP) => H11`), so JP falls through to
/// ICU4X and preserves its H11 behavior. Region override (`rg`) deliberately
/// stays in the lookup locale because ICU4X's region-priority fallback reads
/// `region_override` first, then the region/subdivision; a locale without a
/// likely region falls back to world region `001` before resolving the hour
/// pattern.
pub(crate) fn hour_cycles_of_locale(
    locale: &IntlLocale,
    hour_cycle: Option<&str>,
) -> Result<Vec<String>, IntlError> {
    if let Some(hour_cycle) = hour_cycle {
        return Ok(vec![hour_cycle.to_owned()]);
    }
    let lookup_region = region_preference_lookup_region(locale);
    // ECMA-402 HourCyclesOfLocale steps 5-6: the `language-region` combination
    // is consulted before the region-only table. CLDR 49 timeData.json carries
    // 24 language-region keys (fr-CA h23 vs en-CA h12, ku-SY, ar-001, ...);
    // `und` has no language-region key and falls through to the region table.
    if locale.id.language.as_str() != "und" {
        let language_region = format!(
            "{}-{}",
            locale.id.language.as_str().to_ascii_lowercase(),
            lookup_region.as_str().to_ascii_lowercase()
        );
        if let Some(pref) = lookup_hour_cycle_language_region_preference(&language_region) {
            return Ok(vec![pref.to_owned()]);
        }
    }
    // CLDR 49 timeData region preference: h12 / h23 for the lookup region.
    // JP is absent from the table so its ICU4X H11 special case is preserved.
    if let Some(region_pref) =
        lookup_hour_cycle_region_preference(&lookup_region.as_str().to_ascii_uppercase())
    {
        return Ok(vec![region_pref.to_owned()]);
    }
    let mut lookup = locale.icu.clone();
    lookup.id.region = Some(lookup_region);
    let prefs: DateTimeFormatterPreferences = (&lookup).into();
    let formatter = NoCalendarFormatter::try_new(prefs, fieldsets::T::long())
        .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let formatted = formatter.format(&Time::noon());
    let pattern = formatted.pattern();
    let bag = Bag::from(&pattern);
    let resolved = match bag.hour_cycle {
        Some(icu::locale::preferences::extensions::unicode::keywords::HourCycle::H11) => "h11",
        Some(icu::locale::preferences::extensions::unicode::keywords::HourCycle::H12) => "h12",
        Some(icu::locale::preferences::extensions::unicode::keywords::HourCycle::H23) => "h23",
        Some(other) => {
            return Err(IntlError::DataUnavailable(format!(
                "time pattern carries unsupported hour cycle {other:?}"
            )));
        }
        None => {
            return Err(IntlError::DataUnavailable(
                "time pattern data has no hour cycle".to_owned(),
            ));
        }
    };
    Ok(vec![resolved.to_owned()])
}

/// Probes the numbering-system attribute requested from `DecimalDigitsV1`
/// during `DecimalFormatter` construction (the documented ICU4X pattern for
/// reading the resolved numbering system).
struct DecimalDigitsProbe<P> {
    inner: P,
    numbering_system: RefCell<Option<String>>,
}

impl<M, P> DataProvider<M> for DecimalDigitsProbe<P>
where
    M: DataMarker,
    P: DataProvider<M>,
{
    fn load(
        &self,
        req: DataRequest,
    ) -> Result<icu_provider::DataResponse<M>, icu_provider::DataError> {
        if TypeId::of::<M>() == TypeId::of::<DecimalDigitsV1>() {
            *self.numbering_system.borrow_mut() =
                Some(req.id.marker_attributes.as_str().to_owned());
        }
        self.inner.load(req)
    }
}

/// CLDR 49.0.0 `cldr-numbers-full/main/<locale>/numbers.json`
/// `otherNumberingSystems` identifiers that differ from the locale's default
/// and have ICU4X `DecimalDigitsV1` data. `NumberingSystemsOfLocale` returns
/// the resolved default followed by these. Locales absent from this table
/// have no additional numbering system beyond their default.
const NUMBERING_SYSTEM_EXTRAS: &[(&str, &[&str])] = &[
    ("ar", &["arab"]),
    ("ar-AE", &["arab"]),
    ("ar-DZ", &["arab"]),
    ("ar-EH", &["arab"]),
    ("ar-LY", &["arab"]),
    ("ar-MA", &["arab"]),
    ("ar-TN", &["arab"]),
    ("bgc", &["latn"]),
    ("bho", &["latn"]),
    ("bn-IN", &["beng"]),
    ("bo", &["tibt"]),
    ("bo-IN", &["tibt"]),
    ("brx", &["deva"]),
    ("doi", &["deva"]),
    ("gu", &["gujr"]),
    ("hi", &["deva"]),
    ("km", &["khmr"]),
    ("kn", &["knda"]),
    ("kok", &["deva"]),
    ("kok-Deva", &["deva"]),
    ("kxv-Deva", &["deva"]),
    ("kxv-Orya", &["orya"]),
    ("kxv-Telu", &["telu"]),
    ("lo", &["laoo"]),
    ("mai", &["deva"]),
    ("ml", &["mlym"]),
    ("mni", &["latn"]),
    ("mni-Beng", &["latn"]),
    ("or", &["orya"]),
    ("pa", &["guru"]),
    ("pa-Guru", &["guru"]),
    ("raj", &["latn"]),
    ("sat", &["latn"]),
    ("sat-Olck", &["latn"]),
    ("ta", &["tamldec"]),
    ("ta-LK", &["tamldec"]),
    ("ta-MY", &["tamldec"]),
    ("ta-SG", &["tamldec"]),
    ("te", &["telu"]),
    ("th", &["thai"]),
    ("ug", &["arabext"]),
    ("ur", &["arabext"]),
    ("vai", &["vaii"]),
    ("vai-Latn", &["vaii"]),
    ("vai-Vaii", &["vaii"]),
    ("xnr", &["deva"]),
    ("yue", &["hanidec"]),
    ("yue-Hans", &["hanidec"]),
    ("yue-Hant", &["hanidec"]),
    ("yue-Hant-CN", &["hanidec"]),
    ("yue-Hant-MO", &["hanidec"]),
    ("zh", &["hanidec"]),
    ("zh-Hans", &["hanidec"]),
    ("zh-Hans-HK", &["hanidec"]),
    ("zh-Hans-MO", &["hanidec"]),
    ("zh-Hans-MY", &["hanidec"]),
    ("zh-Hans-SG", &["hanidec"]),
    ("zh-Hant", &["hanidec"]),
    ("zh-Hant-HK", &["hanidec"]),
    ("zh-Hant-MO", &["hanidec"]),
    ("zh-Hant-MY", &["hanidec"]),
];

/// LookupMatchingLocaleByPrefix over the CLDR numbering-system table: the
/// exact base identifier first, then progressively shorter prefixes.
fn numbering_system_extras(locale: &IntlLocale) -> &'static [&'static str] {
    let base = locale.icu.id.to_string();
    let mut current = base.as_str();
    loop {
        if let Some((_, list)) = NUMBERING_SYSTEM_EXTRAS
            .iter()
            .find(|(key, _)| *key == current)
        {
            return *list;
        }
        match current.rfind('-') {
            Some(index) => current = &current[..index],
            None => return &[],
        }
    }
}

fn supported_numbering_systems() -> &'static [String] {
    static SUPPORTED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    SUPPORTED.get_or_init(|| super::supported_values_of("numberingSystem").unwrap_or_default())
}

/// The default numbering system ICU4X's decimal formatter resolves for a
/// locale (the last `DecimalDigitsV1` request made during construction).
pub(crate) fn default_numbering_system_of(locale: &Locale) -> Result<String, IntlError> {
    let prefs: DecimalFormatterPreferences = locale.into();
    let probe = DecimalDigitsProbe {
        inner: DecimalBaked,
        numbering_system: RefCell::new(None),
    };
    let _formatter =
        DecimalFormatter::try_new_unstable(&probe, prefs, DecimalFormatterOptions::default())
            .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let resolved = probe.numbering_system.borrow().clone();
    match resolved {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(IntlError::DataUnavailable(
            "decimal formatter requested no numbering system".to_owned(),
        )),
    }
}

/// ECMA-402 NumberingSystemsOfLocale. An explicit `[[NumberingSystem]]` is
/// returned as the single-element list. Otherwise a locale that
/// `Intl.NumberFormat` cannot match falls back to `["latn"]`; a matched
/// locale returns its resolved default followed by the CLDR
/// `otherNumberingSystems` identifiers with digit data.
pub(crate) fn numbering_systems_of_locale(
    locale: &IntlLocale,
    numbering_system: Option<&str>,
) -> Result<Vec<String>, IntlError> {
    if let Some(numbering_system) = numbering_system {
        return Ok(vec![numbering_system.to_owned()]);
    }
    if locale.is_long_language() || !locale_language_available(&locale.icu.id.to_string()) {
        return Ok(vec!["latn".to_owned()]);
    }
    let default = default_numbering_system_of(&locale.icu)?;
    let supported = supported_numbering_systems();
    let mut list = vec![default.clone()];
    for extra in numbering_system_extras(locale) {
        if *extra != default.as_str()
            && supported.iter().any(|value| value.as_str() == *extra)
            && !list.iter().any(|value| value.as_str() == *extra)
        {
            list.push((*extra).to_owned());
        }
    }
    Ok(list)
}

/// ECMA-402 TimeZonesOfLocale: `None` when the locale has no region (JS
/// `undefined`); otherwise the canonical IANA zones in common use for that
/// region, sorted in code-unit order.
pub(crate) fn time_zones_of_locale(locale: &IntlLocale) -> Result<Option<Vec<String>>, IntlError> {
    let Some(region) = locale.id.region else {
        return Ok(None);
    };
    let prefix = region.as_str().to_ascii_lowercase();
    let parser = IanaParserExtended::new();
    let mut zones = Vec::new();
    for entry in parser.iter() {
        let bcp47 = entry.time_zone.as_str();
        if bcp47.len() < 5 || !bcp47.bytes().all(|byte| byte.is_ascii_lowercase()) {
            continue;
        }
        if !bcp47.starts_with(&prefix) {
            continue;
        }
        let canonical = entry.canonical;
        if !canonical.contains('/') || canonical.starts_with("Etc/") {
            continue;
        }
        zones.push(canonical.to_owned());
    }
    zones.sort();
    zones.dedup();
    Ok(Some(zones))
}

/// ECMA-402 TextDirectionOfLocale: the direction of the explicit script
/// subtag, or of the script obtained from Add Likely Subtags when the script
/// is missing. Scripts whose direction metadata is UNKNOWN (including the
/// `Zzzz` placeholder) return `None` (JS `undefined`).
pub(crate) fn text_direction_of_locale(locale: &IntlLocale) -> Option<&'static str> {
    let script = match locale.icu.id.script {
        Some(script) => script,
        None => {
            let maximal = maximize(locale);
            maximal.icu.id.script?
        }
    };
    if script == script!("Zzzz") {
        // The "uncoded script" placeholder has UNKNOWN direction metadata; it
        // must not be replaced by the language's likely script.
        return None;
    }
    // Direction is a property of the script. A script-only identifier keeps
    // an explicit script from being overridden by language inference.
    let identifier = LanguageIdentifier {
        language: Language::UNKNOWN,
        script: Some(script),
        region: None,
        variants: Variants::new(),
    };
    let directionality = LocaleDirectionality::new_extended();
    match directionality.get(&identifier) {
        Some(Direction::LeftToRight) => Some("ltr"),
        Some(Direction::RightToLeft) => Some("rtl"),
        _ => None,
    }
}

/// ECMA-402 WeekInfoOfLocale: `(first_day, weekend)` with ISO 8601 day numbers
/// (Monday = 1 .. Sunday = 7) and the weekend sorted ascending.
pub(crate) fn week_info_of_locale(locale: &IntlLocale) -> Result<(u8, Vec<u8>), IntlError> {
    let prefs: WeekPreferences = (&locale.icu).into();
    let info = WeekInformation::try_new(prefs)
        .map_err(|error| IntlError::DataUnavailable(error.to_string()))?;
    let first_day = info.first_weekday as u8;
    let mut weekend: Vec<u8> = info.weekend().map(|day| day as u8).collect();
    weekend.sort_unstable();
    weekend.dedup();
    Ok((first_day, weekend))
}

#[cfg(test)]
mod tests {
    use super::{base_name, parse_locale};

    #[test]
    fn base_name_strips_extensions() {
        let locale = parse_locale("en-US-u-ca-gregory").unwrap();
        assert_eq!(base_name(&locale), "en-US");
    }
}
