//! `Intl.NumberFormat` style "unit": ECMA-402 unit identifier validation,
//! CLDR locale fallback, and unit-pattern composition.
//!
//! Data source: [`crate::intl::units_data`], generated from CLDR 49.0.0
//! `cldr-units-full` by `tools/cldr-extract/extract_units.py`.
//!
//! # ECMA-402 semantics implemented here
//!
//! * `IsWellFormedUnitIdentifier` (ECMA-402 6.2 Measurement Unit
//!   Identifiers): the `unit` option is accepted only when it is a sanctioned
//!   single unit identifier (Table "Single units sanctioned for use in
//!   ECMAScript", 45 entries) or an exact `single-per-single` compound of two
//!   sanctioned identifiers. Everything else — case variants, non-sanctioned
//!   CLDR ids (`g-force`, `acre-foot`, ...), CLDR power ids
//!   (`square-meter`, `cubic-foot`), SI-prefixed non-sanctioned ids, `times`
//!   compounds — is the specified RangeError.
//! * `unitDisplay` (`long`/`short`/`narrow`) selects the CLDR width.
//! * The unit string is an ILD string: the CLDR
//!   `unitPattern-count-<category>` selected by the plural category of the
//!   formatted number (via [`crate::intl::plurals::IntlPluralRules`]), with
//!   `{0}` substituted by the formatted number. A pattern that omits `{0}`
//!   (CLDR explicit one/two forms such as Arabic `متر`) renders the unit
//!   alone; ECMA-402 PartitionNumberPattern allows this ("it may not include
//!   `{0}`").
//! * Compound `A-per-B` is composed per TR35 Part 2 §6.2:
//!   1. *Precomposed*: CLDR 49 carries its own unit entries for five
//!      sanctioned compounds (`kilometer-per-hour`, `liter-per-kilometer`,
//!      `meter-per-second`, `mile-per-gallon`, `mile-per-hour`). TR35
//!      "Precomposed Compound Units" requires using the precomposed form
//!      over composition.
//!   2. *Denominator with `perUnitPattern`* (e.g. `hour` in `xxx-per-hour`):
//!      TR35 "The `perUnitPattern` should be applied if the denominator has
//!      only one element"; its `{0}` receives the numerator text.
//!   3. *Otherwise*: the numerator unit pattern (plural category of the
//!      number) and the denominator unit pattern are joined by the locale's
//!      `per` `compoundUnitPattern`. TR35 "Deriving the Plural Category of
//!      Unit Components" fixes the denominator to the `one` category
//!      (`value1="one"` for the `per` structure), and in CLDR data the
//!      denominator's number is not shown (`meter-per-byte` -> "meters per
//!      byte"), so `{0}` is removed from the denominator pattern and the
//!      surrounding whitespace trimmed.
//!
//! Locale resolution walks the ICU4X `LocaleFallbacker` chain (likely subtags
//! + CLDR `parentLocale` overrides — the algorithm ICU4X uses for its own
//! data) and takes the first locale that carries a units payload. Pattern
//! data is deduplicated per distinct locale payload (see `units_data.rs`);
//! `LOCALE_GROUPS` maps a CLDR locale directory name to its group id.
//!
//! @trace REQ-BAOJS-007
use crate::intl::error::IntlError;
use crate::intl::plurals::{IntlPluralRules, PluralCategory};
use crate::intl::units_data::{
    LOCALE_GROUPS, SANCTIONED_SINGLE_UNITS, UNIT_COMPOUNDS, UNIT_PATTERNS, UNIT_PER_UNITS,
};
use fixed_decimal::Decimal;
use icu::locale::fallback::LocaleFallbacker;
use icu::locale::{DataLocale, Locale};

/// Sentinel marking the number's position while composing unit patterns.
/// U+FFFF is a Unicode noncharacter: it can never occur in CLDR data.
const NUMBER_MARKER: char = '\u{FFFF}';
const NUMBER_MARKER_STR: &str = "\u{FFFF}";

/// One validated ECMA-402 unit identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitIdentifier {
    /// A sanctioned single unit identifier (`meter`, `kilometer`, ...).
    Single(&'static str),
    /// A sanctioned `numerator-per-denominator` compound; both parts are
    /// sanctioned single identifiers.
    Per(&'static str, &'static str),
}

impl UnitIdentifier {
    /// `IsWellFormedUnitIdentifier` (ECMA-402 6.2).
    pub fn parse(text: &str) -> Result<Self, IntlError> {
        if let Some(unit) = sanctioned_single(text) {
            return Ok(Self::Single(unit));
        }
        let mut parts = text.split("-per-");
        let (Some(numerator), Some(denominator), None) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(not_well_formed(text));
        };
        match (sanctioned_single(numerator), sanctioned_single(denominator)) {
            (Some(numerator), Some(denominator)) => Ok(Self::Per(numerator, denominator)),
            _ => Err(not_well_formed(text)),
        }
    }
}

fn not_well_formed(text: &str) -> IntlError {
    IntlError::InvalidValue(format!(
        "`{text}` is not a sanctioned measurement unit identifier"
    ))
}

fn sanctioned_single(text: &str) -> Option<&'static str> {
    SANCTIONED_SINGLE_UNITS
        .iter()
        .copied()
        .find(|unit| *unit == text)
}

/// One piece of the unit-side output around the number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitSegment {
    /// Unit text; ECMA-402 `formatToParts` type `unit`.
    Unit(String),
    /// Separator text; ECMA-402 `formatToParts` type `literal`.
    Literal(String),
}

impl UnitSegment {
    /// The rendered text of this segment.
    pub fn text(&self) -> &str {
        match self {
            Self::Unit(text) | Self::Literal(text) => text,
        }
    }

    /// The ECMA-402 `formatToParts` type for this segment.
    pub fn part_type(&self) -> &'static str {
        match self {
            Self::Unit(_) => "unit",
            Self::Literal(_) => "literal",
        }
    }
}

/// The unit text around the number, as produced by [`UnitFormatter::segments`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPlacement {
    /// Segments before the number (prefix units such as Japanese `時速`).
    pub prefix: Vec<UnitSegment>,
    /// Segments after the number (suffix units such as `meters`).
    pub suffix: Vec<UnitSegment>,
    /// Whether the pattern contains `{0}` at all. CLDR explicit one/two forms
    /// (Arabic `متر`) omit the number and the sign.
    pub has_number: bool,
}

/// A resolved unit formatter for one (locale, unit, unitDisplay) triple.
#[derive(Debug)]
pub struct UnitFormatter {
    group: u16,
    width: &'static str,
    identifier: UnitIdentifier,
    plurals: IntlPluralRules,
}

impl UnitFormatter {
    /// Resolves the CLDR data group for `locale_tag`.
    ///
    /// `identifier` must already be a validated [`UnitIdentifier`]; `width`
    /// is the CLDR width name (`long`/`short`/`narrow`).
    pub fn new(
        locale_tag: &str,
        identifier: UnitIdentifier,
        width: &'static str,
    ) -> Result<Self, IntlError> {
        let locale =
            Locale::try_from_str(locale_tag).map_err(|e| IntlError::LocaleParse(e.to_string()))?;
        let group = resolve_group(&locale).ok_or_else(|| {
            IntlError::DataUnavailable(format!("no unit data for locale `{locale_tag}`"))
        })?;
        let plurals = IntlPluralRules::new_cardinal(locale_tag)?;
        Ok(Self {
            group,
            width,
            identifier,
            plurals,
        })
    }

    /// Renders the unit-side segments for `number`: the segments before the
    /// number, the segments after it, and whether the pattern shows the
    /// number at all.
    ///
    /// The plural category is selected from `number` (sign-independent).
    pub fn segments(&self, number: &Decimal) -> Result<UnitPlacement, IntlError> {
        let composed = self.composed_pattern(number)?;
        match composed.split_once(NUMBER_MARKER) {
            Some((prefix, suffix)) => Ok(UnitPlacement {
                prefix: split_prefix(prefix),
                suffix: split_suffix(suffix),
                has_number: true,
            }),
            None => Ok(UnitPlacement {
                prefix: split_prefix(&composed),
                suffix: Vec::new(),
                has_number: false,
            }),
        }
    }

    /// Joins a placement with the formatted number text (prefix segments,
    /// number text when the pattern carries `{0}`, suffix segments).
    pub fn render(&self, placement: &UnitPlacement, number_text: &str) -> String {
        let mut out = String::new();
        for segment in &placement.prefix {
            out.push_str(segment.text());
        }
        if placement.has_number {
            out.push_str(number_text);
        }
        for segment in &placement.suffix {
            out.push_str(segment.text());
        }
        out
    }

    /// The composed pattern template (with [`NUMBER_MARKER`] standing for the
    /// number), selected by the number's plural category.
    fn composed_pattern(&self, number: &Decimal) -> Result<String, IntlError> {
        let category = self.plural_category(number);
        match self.identifier {
            UnitIdentifier::Single(unit) => {
                let pattern = row_pattern(self.group, self.width, unit, category)?;
                Ok(with_number_marker(pattern))
            }
            UnitIdentifier::Per(numerator, denominator) => {
                let spelling = format!("{numerator}-per-{denominator}");
                // TR35 Precomposed Compound Units: a CLDR unit entry whose
                // core identifier equals the compound spelling wins.
                if has_pattern(self.group, self.width, &spelling) {
                    let pattern = row_pattern(self.group, self.width, &spelling, category)?;
                    return Ok(with_number_marker(pattern));
                }
                let numerator_pattern = row_pattern(self.group, self.width, numerator, category)?;
                let numerator = with_number_marker(numerator_pattern);
                // TR35: use the denominator's perUnitPattern when present.
                if let Some(per_unit) = per_unit_pattern(self.group, self.width, denominator) {
                    return Ok(per_unit.replace("{0}", &numerator));
                }
                let denominator = denominator_text(self.group, self.width, denominator)?;
                let per = per_compound_pattern(self.group, self.width)?;
                Ok(per.replace("{0}", &numerator).replace("{1}", &denominator))
            }
        }
    }

    fn plural_category(&self, number: &Decimal) -> &'static str {
        category_name(self.plurals.select(number))
    }
}

fn with_number_marker(pattern: &str) -> String {
    pattern.replace("{0}", NUMBER_MARKER_STR)
}

/// Characters treated as the "separator run" between the number and the unit
/// text. Whitespace plus bidi/format controls that ICU keeps in the literal
/// run (verified against ICU output: Persian `"{0}\u{200e} fl oz"` renders
/// `integer`, `literal "\u{200e} "`, `unit "fl oz"`). Join controls (ZWNJ/
/// ZWJ) are word-internal and stay with the unit text.
fn is_separator(ch: char) -> bool {
    if ch.is_whitespace() {
        return true;
    }
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn split_prefix(prefix: &str) -> Vec<UnitSegment> {
    if prefix.is_empty() {
        return Vec::new();
    }
    let unit_len = prefix
        .char_indices()
        .rev()
        .find(|(_, ch)| !is_separator(*ch))
        .map(|(index, ch)| index + ch.len_utf8())
        .unwrap_or(0);
    let (unit, literal) = prefix.split_at(unit_len);
    let mut out = Vec::new();
    if !unit.is_empty() {
        out.push(UnitSegment::Unit(unit.to_owned()));
    }
    if !literal.is_empty() {
        out.push(UnitSegment::Literal(literal.to_owned()));
    }
    out
}

fn split_suffix(suffix: &str) -> Vec<UnitSegment> {
    if suffix.is_empty() {
        return Vec::new();
    }
    let literal_len = suffix
        .char_indices()
        .find(|(_, ch)| !is_separator(*ch))
        .map(|(index, _)| index)
        .unwrap_or(suffix.len());
    let (literal, unit) = suffix.split_at(literal_len);
    let mut out = Vec::new();
    if !literal.is_empty() {
        out.push(UnitSegment::Literal(literal.to_owned()));
    }
    if !unit.is_empty() {
        out.push(UnitSegment::Unit(unit.to_owned()));
    }
    out
}

fn category_name(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

fn pattern_position(group: u16, width: &str, unit: &str, category: &str) -> Result<usize, usize> {
    UNIT_PATTERNS.binary_search_by(|row| {
        row.group
            .cmp(&group)
            .then_with(|| row.width.cmp(width))
            .then_with(|| row.unit.cmp(unit))
            .then_with(|| row.category.cmp(category))
    })
}

fn has_pattern(group: u16, width: &str, unit: &str) -> bool {
    // Every unit entry in the generated table carries an `other` row.
    pattern_position(group, width, unit, "other").is_ok()
}

fn pattern_row(group: u16, width: &str, unit: &str, category: &str) -> Option<&'static str> {
    UNIT_PATTERNS
        .get(pattern_position(group, width, unit, category).ok()?)
        .map(|row| row.pattern)
}

fn row_pattern(
    group: u16,
    width: &str,
    unit: &str,
    category: &str,
) -> Result<&'static str, IntlError> {
    if let Some(pattern) = pattern_row(group, width, unit, category) {
        return Ok(pattern);
    }
    if category != "other"
        && let Some(pattern) = pattern_row(group, width, unit, "other")
    {
        return Ok(pattern);
    }
    Err(missing_pattern(unit, category))
}

fn missing_pattern(unit: &str, category: &str) -> IntlError {
    IntlError::DataUnavailable(format!(
        "missing CLDR unit pattern for `{unit}` ({category})"
    ))
}

fn per_unit_pattern(group: u16, width: &str, unit: &str) -> Option<&'static str> {
    UNIT_PER_UNITS
        .binary_search_by(|row| {
            row.group
                .cmp(&group)
                .then_with(|| row.width.cmp(width))
                .then_with(|| row.unit.cmp(unit))
        })
        .ok()
        .and_then(|index| UNIT_PER_UNITS.get(index))
        .map(|row| row.pattern)
}

/// The compound denominator text: the denominator's `one`-category pattern
/// with the number placeholder removed (TR35 deriveComponent fixes the
/// denominator plural category to `one`; CLDR/ICU do not render the
/// denominator's number in a per-phrase).
fn denominator_text(group: u16, width: &str, unit: &str) -> Result<String, IntlError> {
    let pattern = row_pattern(group, width, unit, "one")?;
    Ok(pattern.replace("{0}", "").trim().to_owned())
}

fn per_compound_pattern(group: u16, width: &str) -> Result<&'static str, IntlError> {
    UNIT_COMPOUNDS
        .binary_search_by(|row| row.group.cmp(&group).then_with(|| row.width.cmp(width)))
        .ok()
        .and_then(|index| UNIT_COMPOUNDS.get(index))
        .map(|row| row.pattern)
        .ok_or_else(|| {
            IntlError::DataUnavailable(format!("missing CLDR per-compound pattern ({width})"))
        })
}

/// Locale fallback: the first locale in the ICU4X fallback chain with a CLDR
/// units payload.
fn resolve_group(locale: &Locale) -> Option<u16> {
    let fallbacker = LocaleFallbacker::new();
    let mut iterator = fallbacker
        .for_config(Default::default())
        .fallback_for(DataLocale::from(locale));
    loop {
        let (tag, unknown) = {
            let current = iterator.get();
            (current.to_string(), current.is_unknown())
        };
        if let Some(group) = locale_group(&tag) {
            return Some(group);
        }
        if unknown {
            return None;
        }
        iterator.step();
    }
}

fn locale_group(tag: &str) -> Option<u16> {
    LOCALE_GROUPS
        .binary_search_by(|row| row.locale.cmp(tag))
        .ok()
        .and_then(|index| LOCALE_GROUPS.get(index))
        .map(|row| row.group)
}
