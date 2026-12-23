//! `Intl.DisplayNames` service layer.
//!
//! The four types ICU4X 2.4 ships (language/region/script/variant) are served
//! directly by the `icu_experimental` multi formatters. The three types
//! ECMA-402 also requires (currency/calendar/dateTimeField) have no ICU4X
//! formatter, so those three are served from the CLDR-generated
//! [`crate::intl::displaynames_data::TABLES`]. When a lookup cannot be
//! resolved, the service follows the ECMA-402 `fallback` rule (`code` returns
//! the code itself; `none` returns `None`) and never fabricates a display name.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034
use crate::intl::displaynames_data::TABLES;
use crate::intl::error::{IntlError, UnsupportedReason};

use icu::experimental::displaynames::DisplayNamesOptions;
use icu::experimental::displaynames::DisplayNamesPreferences;
use icu::experimental::displaynames::multi::{
    LanguageDisplayNames, LocaleDisplayNamesFormatter, RegionDisplayNames, ScriptDisplayNames,
    VariantDisplayNames,
};
use icu::experimental::displaynames::{Fallback, LanguageDisplay, Style};
use icu::locale::subtags::{Region, Script, Variant};
use icu::locale::{LanguageIdentifier, Locale};

/// The ECMA-402 `Intl.DisplayNames` `type` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayNamesType {
    Language,
    Region,
    Script,
    Currency,
    Calendar,
    DateTimeField,
    Variant,
}

impl DisplayNamesType {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "language" => Self::Language,
            "region" => Self::Region,
            "script" => Self::Script,
            "currency" => Self::Currency,
            "calendar" => Self::Calendar,
            "dateTimeField" => Self::DateTimeField,
            "variant" => Self::Variant,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Language => "language",
            Self::Region => "region",
            Self::Script => "script",
            Self::Currency => "currency",
            Self::Calendar => "calendar",
            Self::DateTimeField => "dateTimeField",
            Self::Variant => "variant",
        }
    }
}

/// The ECMA-402 `style` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayNamesStyle {
    #[default]
    Long,
    Short,
    Narrow,
}

impl DisplayNamesStyle {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "long" => Self::Long,
            "short" => Self::Short,
            "narrow" => Self::Narrow,
            _ => return None,
        })
    }
}

/// The ECMA-402 `fallback` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayNamesFallback {
    #[default]
    Code,
    None,
}

/// The ECMA-402 `languageDisplay` option values (validated for every type;
/// the `[[LanguageDisplay]]` slot is only set for `type: "language"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DisplayNamesLanguageDisplay {
    #[default]
    Dialect,
    Standard,
}

impl DisplayNamesLanguageDisplay {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "dialect" => Self::Dialect,
            "standard" => Self::Standard,
            _ => return None,
        })
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Dialect => "dialect",
            Self::Standard => "standard",
        }
    }
}

/// One built `Intl.DisplayNames`.
#[derive(Debug, Clone)]
pub struct DisplayNames {
    pub locale: String,
    pub kind: DisplayNamesType,
    pub style: DisplayNamesStyle,
    pub fallback: DisplayNamesFallback,
    pub(crate) language_display: Option<DisplayNamesLanguageDisplay>,
}

impl DisplayNames {
    pub fn new(
        locale: String,
        kind: DisplayNamesType,
        style: DisplayNamesStyle,
        fallback: DisplayNamesFallback,
    ) -> Self {
        Self::new_with_language_display(
            locale,
            kind,
            style,
            fallback,
            DisplayNamesLanguageDisplay::Dialect,
        )
    }

    pub(crate) fn new_with_language_display(
        locale: String,
        kind: DisplayNamesType,
        style: DisplayNamesStyle,
        fallback: DisplayNamesFallback,
        language_display: DisplayNamesLanguageDisplay,
    ) -> Self {
        let language_display = if kind == DisplayNamesType::Language {
            Some(language_display)
        } else {
            None
        };
        Self {
            locale,
            kind,
            style,
            fallback,
            language_display,
        }
    }

    /// Resolves a code to its display name. The four ICU4X-backed types
    /// (language/region/script/variant) are served by the
    /// `icu_experimental` multi formatters; the three table-backed types
    /// (currency/calendar/dateTimeField) are served from `TABLES`.
    ///
    /// @trace REQ-BAOJS-007
    pub fn of(&self, code: &str) -> Result<Option<String>, IntlError> {
        match self.kind {
            DisplayNamesType::Language => self.of_language(code),
            DisplayNamesType::Region | DisplayNamesType::Script | DisplayNamesType::Variant => {
                self.of_icu(code)
            }
            DisplayNamesType::Currency
            | DisplayNamesType::Calendar
            | DisplayNamesType::DateTimeField => self.of_tables(code),
        }
    }

    fn of_tables(&self, code: &str) -> Result<Option<String>, IntlError> {
        let kind = self.kind.as_str();
        // CanonicalCodeForDisplayNames returns the case-regularized code
        // (uppercase currency, lowercase calendar); the same canonical string
        // is the lookup key and the `fallback: "code"` return value.
        let canonical = match self.kind {
            DisplayNamesType::Currency => validate_currency_code(code)?,
            DisplayNamesType::Calendar => validate_calendar_code(code)?,
            DisplayNamesType::DateTimeField => validate_date_time_field_code(code)?,
            _ => code.to_owned(),
        };
        if !TABLES.iter().any(|row| row.kind == kind) {
            return Err(IntlError::Unsupported(UnsupportedReason::DisplayNames));
        }
        let candidates = locale_candidates(&self.locale);
        for candidate in &candidates {
            if let Some(row) = TABLES.iter().find(|row| {
                row.kind == kind
                    && row.code == canonical.as_str()
                    && row.locale == candidate.as_str()
            }) {
                return Ok(Some(row.name.to_owned()));
            }
        }
        Ok(self.fallback_value(&canonical))
    }

    /// Resolves a `type: "language"` code. ECMA-402 CanonicalCodeForDisplayNames
    /// requires a well-formed Unicode language identifier (no extensions),
    /// canonicalized before lookup; `languageDisplay` selects the dialect vs
    /// standard composition from ICU4X's `LocaleDisplayNamesFormatter`.
    ///
    /// @trace REQ-BAOJS-034
    fn of_language(&self, code: &str) -> Result<Option<String>, IntlError> {
        let code_locale = match LanguageIdentifier::try_from_str(code) {
            Ok(_) => {
                // UTS #35 CanonicalizeUnicodeLocaleId (case and alias
                // canonicalization, e.g. `zh-hant` -> `zh-Hant`).
                let canonical = super::locale::canonicalize(code)?;
                Locale::try_from_str(&canonical).map_err(|_| {
                    IntlError::InvalidValue(format!(
                        "`{code}` is not a structurally valid language code"
                    ))
                })?
            }
            Err(_) => {
                if let Some(canonical) = canonicalize_unicode_language_id(code) {
                    // Structurally valid 5-8 letter language subtag: outside
                    // ICU4X's 2-3 letter Language representation, so no
                    // display data can exist and the fallback option applies.
                    return Ok(self.fallback_value(&canonical));
                }
                return Err(IntlError::InvalidValue(format!(
                    "`{code}` is not a structurally valid language code"
                )));
            }
        };
        let options = self.icu_options();
        let candidates = locale_candidates(&self.locale);
        let mut last_build_error: Option<String> = None;
        let mut any_built = false;
        for candidate in &candidates {
            let locale = Locale::try_from_str(candidate)
                .map_err(|error| IntlError::LocaleParse(error.to_string()))?;
            let prefs = DisplayNamesPreferences::from(&locale);
            let formatter = match LocaleDisplayNamesFormatter::try_new(prefs, options) {
                Ok(formatter) => formatter,
                Err(error) => {
                    last_build_error = Some(error.to_string());
                    continue;
                }
            };
            any_built = true;
            if self.fallback == DisplayNamesFallback::None {
                // `LocaleDisplayNamesFormatter` composes whatever subtags it
                // can and falls back to the code text; `fallback: "none"`
                // returns undefined when the language itself has no name.
                let name_present = match LanguageDisplayNames::try_new(prefs, options) {
                    Ok(names) => names.of(code_locale.id.language).is_some(),
                    Err(error) => {
                        last_build_error = Some(error.to_string());
                        continue;
                    }
                };
                if !name_present {
                    continue;
                }
            }
            return Ok(Some(formatter.of(&code_locale).into_owned()));
        }
        if !any_built && let Some(message) = last_build_error {
            return Err(IntlError::DataUnavailable(message));
        }
        Ok(self.fallback_value(&code_locale.to_string()))
    }

    fn of_icu(&self, code: &str) -> Result<Option<String>, IntlError> {
        // ECMA-402 CanonicalCodeForDisplayNames: a structurally invalid code
        // throws a RangeError, while a valid-but-unknown code follows the
        // `fallback` option with the case-regularized code. The two are
        // separate: ICU4X subtag parsers own the syntax check (their `Err` is
        // the structural failure), and a code that parses but has no data
        // lands in the fallback below.
        let canonical_code = match self.kind {
            DisplayNamesType::Region => structural_code::<Region>(code, "region")?
                .as_str()
                .to_owned(),
            DisplayNamesType::Script => structural_code::<Script>(code, "script")?
                .as_str()
                .to_owned(),
            DisplayNamesType::Variant => structural_code::<Variant>(code, "variant")?
                .as_str()
                .to_owned(),
            _ => code.to_owned(),
        };
        let options = self.icu_options();
        let candidates = locale_candidates(&self.locale);

        let mut last_build_error: Option<String> = None;
        let mut any_built = false;

        match self.kind {
            DisplayNamesType::Region => {
                let subtag = structural_code::<Region>(&canonical_code, "region")?;
                for candidate in &candidates {
                    let locale = Locale::try_from_str(candidate)
                        .map_err(|e| IntlError::LocaleParse(e.to_string()))?;
                    let prefs = DisplayNamesPreferences::from(&locale);
                    match RegionDisplayNames::try_new(prefs, options) {
                        Ok(formatter) => {
                            any_built = true;
                            if let Some(name) = formatter.of(subtag) {
                                return Ok(Some(name.to_owned()));
                            }
                        }
                        Err(error) => last_build_error = Some(error.to_string()),
                    }
                }
            }
            DisplayNamesType::Script => {
                let subtag = structural_code::<Script>(&canonical_code, "script")?;
                for candidate in &candidates {
                    let locale = Locale::try_from_str(candidate)
                        .map_err(|e| IntlError::LocaleParse(e.to_string()))?;
                    let prefs = DisplayNamesPreferences::from(&locale);
                    match ScriptDisplayNames::try_new(prefs, options) {
                        Ok(formatter) => {
                            any_built = true;
                            if let Some(name) = formatter.of(subtag) {
                                return Ok(Some(name.to_owned()));
                            }
                        }
                        Err(error) => last_build_error = Some(error.to_string()),
                    }
                }
            }
            DisplayNamesType::Variant => {
                let subtag = structural_code::<Variant>(&canonical_code, "variant")?;
                for candidate in &candidates {
                    let locale = Locale::try_from_str(candidate)
                        .map_err(|e| IntlError::LocaleParse(e.to_string()))?;
                    let prefs = DisplayNamesPreferences::from(&locale);
                    match VariantDisplayNames::try_new(prefs, options) {
                        Ok(formatter) => {
                            any_built = true;
                            if let Some(name) = formatter.of(subtag) {
                                return Ok(Some(name.to_owned()));
                            }
                        }
                        Err(error) => last_build_error = Some(error.to_string()),
                    }
                }
            }
            _ => {}
        }

        if !any_built {
            if let Some(message) = last_build_error {
                return Err(IntlError::DataUnavailable(message));
            }
        }
        Ok(self.fallback_value(&canonical_code))
    }

    fn icu_options(&self) -> DisplayNamesOptions {
        // ECMA-402 "long" is the canonical display name (node v26.13.1
        // oracle: zh-Hant -> "Traditional Chinese"); ICU4X's `Style::Long`
        // selects CLDR `alt=long` entries (zh-Hant -> "Traditional Mandarin
        // Chinese") that diverge from the ECMA-402 base names, so "long"
        // leaves the ICU4X style unset and uses `names`.
        let style = match self.style {
            DisplayNamesStyle::Long => None,
            DisplayNamesStyle::Short => Some(Style::Short),
            DisplayNamesStyle::Narrow => Some(Style::Narrow),
        };
        let fallback = match self.fallback {
            DisplayNamesFallback::Code => Fallback::Code,
            DisplayNamesFallback::None => Fallback::None,
        };
        let language_display = match self.language_display.unwrap_or_default() {
            DisplayNamesLanguageDisplay::Dialect => LanguageDisplay::Dialect,
            DisplayNamesLanguageDisplay::Standard => LanguageDisplay::Standard,
        };
        let mut options = DisplayNamesOptions::default();
        options.style = style;
        options.fallback = fallback;
        options.language_display = language_display;
        options
    }

    fn fallback_value(&self, code: &str) -> Option<String> {
        match self.fallback {
            DisplayNamesFallback::Code => Some(code.to_owned()),
            DisplayNamesFallback::None => None,
        }
    }
}

/// ECMA-402 CanonicalCodeForDisplayNames structural step: a code whose subtag
/// grammar is rejected by the ICU4X parser is structurally invalid and raises
/// the RangeError (`IntlError::InvalidValue` maps to `JsrRangeError` in
/// `js_support::to_js_error`). A code that parses is structurally valid; its
/// unknown-ness is decided by the lookup, not here.
fn structural_code<T>(code: &str, type_name: &str) -> Result<T, IntlError>
where
    T: std::str::FromStr,
{
    code.parse::<T>().map_err(|_| {
        IntlError::InvalidValue(format!(
            "`{code}` is not a structurally valid {type_name} code"
        ))
    })
}

/// ECMA-402 IsWellFormedCurrencyCode: exactly three ASCII letters. The CLDR
/// table is keyed by the upper-case ISO 4217 code; lookup is case-insensitive
/// while the `fallback: "code"` return keeps the caller's text.
fn validate_currency_code(code: &str) -> Result<String, IntlError> {
    if code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        Ok(code.to_ascii_uppercase())
    } else {
        Err(IntlError::InvalidValue(format!(
            "`{code}` is not a well-formed currency code"
        )))
    }
}

/// ECMA-402 CanonicalCodeForDisplayNames for `calendar`: the Unicode
/// locale-identifier `type` nonterminal (`alphanum{3,8}` subtags separated by
/// `-`), returned in ASCII-lowercase.
fn validate_calendar_code(code: &str) -> Result<String, IntlError> {
    super::locale::validate_unicode_type_option("calendar", code)?;
    Ok(code.to_ascii_lowercase())
}

/// ECMA-402 dateTimeField codes (Unicode Date Field Symbols).
const DATE_TIME_FIELDS: [&str; 12] = [
    "era",
    "year",
    "quarter",
    "month",
    "weekOfYear",
    "weekday",
    "day",
    "dayPeriod",
    "hour",
    "minute",
    "second",
    "timeZoneName",
];

/// ECMA-402 CanonicalCodeForDisplayNames for `dateTimeField`: the code must
/// be one of the Unicode Date Field Symbols, otherwise the RangeError.
fn validate_date_time_field_code(code: &str) -> Result<String, IntlError> {
    if DATE_TIME_FIELDS.contains(&code) {
        Ok(code.to_owned())
    } else {
        Err(IntlError::InvalidValue(format!(
            "`{code}` is not a Unicode date field symbol"
        )))
    }
}

fn is_script_subtag(part: &str) -> bool {
    part.len() == 4 && part.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn is_region_subtag(part: &str) -> bool {
    (part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_alphabetic()))
        || (part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_variant_subtag(part: &str) -> bool {
    let bytes = part.as_bytes();
    ((5..=8).contains(&bytes.len()) || (bytes.len() == 4 && bytes[0].is_ascii_digit()))
        && bytes.iter().all(|byte| byte.is_ascii_alphanumeric())
}

/// Syntactic UTS #35 `unicode_language_id` validation and case
/// canonicalization for the codes outside ICU4X's 2-3 letter `Language`
/// representation (5-8 letter language subtags): language, optional script,
/// optional region, then variants (no extensions, no duplicate variants).
/// Returns the canonicalized tag (`zzzzzzzz-Latn-AB-abcde` shape) or `None`.
fn canonicalize_unicode_language_id(code: &str) -> Option<String> {
    let mut parts = code.split('-');
    let language = parts.next()?;
    let language_len = language.len();
    let language_ok = (matches!(language_len, 2..=3) || (5..=8).contains(&language_len))
        && language.bytes().all(|byte| byte.is_ascii_alphabetic());
    if !language_ok {
        return None;
    }
    let mut output = vec![language.to_ascii_lowercase()];
    // 0: script/region/variant allowed, 1: region/variant allowed,
    // 2: variant only (variants may repeat structurally but never duplicate).
    let mut phase = 0u8;
    let mut variants: Vec<String> = Vec::new();
    for part in parts {
        if phase == 0 && is_script_subtag(part) {
            let mut characters = part.chars();
            let mut script = String::new();
            if let Some(first) = characters.next() {
                script.push(first.to_ascii_uppercase());
            }
            script.push_str(&characters.as_str().to_ascii_lowercase());
            output.push(script);
            phase = 1;
            continue;
        }
        if phase <= 1 && is_region_subtag(part) {
            output.push(part.to_ascii_uppercase());
            phase = 2;
            continue;
        }
        if is_variant_subtag(part) {
            let key = part.to_ascii_lowercase();
            if variants.contains(&key) {
                return None;
            }
            variants.push(key);
            phase = 2;
            continue;
        }
        return None;
    }
    variants.sort();
    output.extend(variants);
    Some(output.join("-"))
}

/// The CLDR fallback chain for a display-name lookup.
fn locale_candidates(locale: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Ok(parsed) = icu::locale::Locale::try_from_str(locale) {
        candidates.push(parsed.to_string());
        candidates.push(parsed.id.language.as_str().to_owned());
    }
    if !candidates.iter().any(|candidate| candidate == "en") {
        candidates.push("en".to_owned());
    }
    candidates
}
