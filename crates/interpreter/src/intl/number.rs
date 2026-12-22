//! NumberFormat for the Intl service module, backed by ICU4X 2.4.x.
//!
//! Coverage against ECMA-402 (docs/icu4x-evaluation.md §4.4):
//! - **A (direct)**: decimal, grouping strategy, numbering system,
//!   compact notation (`CompactDecimalFormatter`, `icu_decimal/unstable`).
//! - **B (host-composed)**: percent, currency, unit style, scientific /
//!   engineering notation, ECMA-402 digit/rounding options
//!   (`SetNumberFormatDigitOptions`, `FormatNumericToString`,
//!   `PartitionNumberPattern`) and range formatting
//!   (`formatRange` / `formatRangeToParts`).
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-033
use std::sync::OnceLock;

use crate::intl::error::IntlError;
use crate::intl::locale::{self, LocaleMatcher};
use crate::intl::numbering_digits_data;
use crate::intl::units::{UnitFormatter, UnitIdentifier, UnitSegment};
use fixed_decimal::{Decimal, RoundingIncrement, Sign, SignedRoundingMode, UnsignedRoundingMode};
use icu::decimal::options::{
    CompactDecimalFormatterOptions, DecimalFormatterOptions, GroupingStrategy,
};
use icu::decimal::preferences::{CompactDecimalFormatterPreferences, DecimalFormatterPreferences};
use icu::decimal::{CompactDecimalFormatter, DecimalFormatter};
use icu::experimental::dimension::currency::CurrencyType;
use icu::experimental::dimension::currency::formatter::CurrencyFormatter;
use icu::experimental::dimension::currency::options::{CurrencyFormatterOptions, CurrencyUsage};
use icu::experimental::dimension::percent::formatter::PercentFormatter;
use icu::experimental::dimension::percent::options::PercentFormatterOptions as IcuPercentOptions;
use icu::experimental::dimension::provider::currency::essentials::CurrencyEssentialsV1;
use icu::experimental::dimension::provider::currency::extended::CurrencyExtendedDataV1;
use icu::experimental::dimension::provider::currency::fractions::CurrencyFractionsV1;
use icu::experimental::dimension::provider::currency::no_currency::CurrencyPatternsNoCurrencyV1;
use icu::experimental::dimension::provider::currency::patterns::CurrencyPatternsDataV1;
use icu::experimental::dimension::provider::currency::symbols::{
    CurrencySymbolWidth, CurrencySymbolsV1,
};
use icu::experimental::dimension::provider::percent::DecimalPercentV1;
use icu::experimental::provider::Baked as ExperimentalBaked;
use icu::locale::Locale;
use icu::locale::extensions::unicode::{Value, key};
use icu::locale::fallback::LocaleFallbacker;
use icu::pattern::{DoublePlaceholderKey, PatternItem, SinglePlaceholderKey};
use icu::plurals::{PluralOperands, PluralRules, PluralRulesOptions};
use icu_provider::prelude::{
    DataErrorKind, DataIdentifierBorrowed, DataLocale, DataMarkerAttributes, DataProvider,
    DataRequest,
};
use writeable::{Part, PartsWrite, Writeable};

include!("number_range_data.rs");
include!("number_separator_data.rs");
include!("number_symbol_data.rs");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberFormatStyle {
    Decimal,
    Percent,
    Currency,
    Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberNotation {
    Standard,
    CompactShort,
    CompactLong,
    Scientific,
    Engineering,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberUseGrouping {
    Auto,
    Never,
    Always,
    Min2,
}

impl From<NumberUseGrouping> for GroupingStrategy {
    fn from(g: NumberUseGrouping) -> Self {
        match g {
            NumberUseGrouping::Auto => GroupingStrategy::Auto,
            NumberUseGrouping::Never => GroupingStrategy::Never,
            NumberUseGrouping::Always => GroupingStrategy::Always,
            NumberUseGrouping::Min2 => GroupingStrategy::Min2,
        }
    }
}

/// ECMA-402 `signDisplay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SignDisplay {
    #[default]
    Auto,
    Never,
    Always,
    ExceptZero,
    Negative,
}

/// ECMA-402 `roundingMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoundingMode {
    #[default]
    HalfExpand,
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfTrunc,
    HalfEven,
}

impl RoundingMode {
    fn to_signed(self) -> SignedRoundingMode {
        match self {
            RoundingMode::Ceil => SignedRoundingMode::Ceil,
            RoundingMode::Floor => SignedRoundingMode::Floor,
            RoundingMode::HalfCeil => SignedRoundingMode::HalfCeil,
            RoundingMode::HalfFloor => SignedRoundingMode::HalfFloor,
            RoundingMode::Expand => SignedRoundingMode::Unsigned(UnsignedRoundingMode::Expand),
            RoundingMode::Trunc => SignedRoundingMode::Unsigned(UnsignedRoundingMode::Trunc),
            RoundingMode::HalfExpand => {
                SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfExpand)
            }
            RoundingMode::HalfTrunc => {
                SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfTrunc)
            }
            RoundingMode::HalfEven => SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfEven),
        }
    }
}

/// The full ECMA-402 `Intl.NumberFormat` option bag this layer accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberFormatOptions {
    pub style: NumberFormatStyle,
    pub notation: NumberNotation,
    pub use_grouping: NumberUseGrouping,
    pub currency: Option<String>,
    pub currency_display: CurrencyDisplay,
    pub currency_sign: CurrencySign,
    pub unit: Option<String>,
    pub unit_display: UnitDisplay,
    pub sign_display: SignDisplay,
    pub rounding_mode: RoundingMode,
    pub minimum_integer_digits: Option<u8>,
    pub minimum_fraction_digits: Option<u8>,
    pub maximum_fraction_digits: Option<u8>,
    pub minimum_significant_digits: Option<u8>,
    pub maximum_significant_digits: Option<u8>,
    /// Resolved locale tag (ECMA-402 `[[Locale]]`).
    pub locale: String,
    /// Resolved numbering system (ECMA-402 `[[NumberingSystem]]`).
    pub numbering_system: String,
    /// ECMA-402 `roundingIncrement` (1, 2, 5, 10, ... 5000).
    pub rounding_increment: u16,
    /// ECMA-402 `ComputedRoundingPriority` (`auto`/`morePrecision`/`lessPrecision`).
    pub rounding_priority: String,
    /// ECMA-402 `trailingZeroDisplay` (`auto`/`stripIfInteger`).
    pub trailing_zero_display: String,
    /// ECMA-402 `compactDisplay` (`short`/`long`).
    pub compact_display: String,
    /// Whether an explicit boolean `false` (or null/0) was supplied to `useGrouping`.
    pub use_grouping_is_false: bool,
    /// Internal resolved rounding type (`fraction-digits`, `significant-digits`,
    /// `more-precision`, `less-precision`).
    pub rounding_type: String,
}

impl Default for NumberFormatOptions {
    fn default() -> Self {
        Self {
            style: NumberFormatStyle::Decimal,
            notation: NumberNotation::Standard,
            use_grouping: NumberUseGrouping::Auto,
            currency: None,
            currency_display: CurrencyDisplay::Symbol,
            currency_sign: CurrencySign::Standard,
            unit: None,
            unit_display: UnitDisplay::Short,
            sign_display: SignDisplay::Auto,
            rounding_mode: RoundingMode::default(),
            minimum_integer_digits: None,
            minimum_fraction_digits: None,
            maximum_fraction_digits: None,
            minimum_significant_digits: None,
            maximum_significant_digits: None,
            locale: String::new(),
            numbering_system: String::new(),
            rounding_increment: 1,
            rounding_priority: "auto".to_owned(),
            trailing_zero_display: "auto".to_owned(),
            compact_display: "short".to_owned(),
            use_grouping_is_false: false,
            rounding_type: "fraction-digits".to_owned(),
        }
    }
}

/// ECMA-402 `currencySign`.
///
/// @trace REQ-BAOJS-007
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CurrencySign {
    #[default]
    Standard,
    Accounting,
}

/// ECMA-402 `currencyDisplay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CurrencyDisplay {
    #[default]
    Symbol,
    NarrowSymbol,
    Code,
    Name,
}

/// ECMA-402 `unitDisplay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnitDisplay {
    #[default]
    Short,
    Narrow,
    Long,
}

/// A built `NumberFormat`.
pub enum NumberFormat {
    Decimal(DecimalFormatter, NumberFormatOptions),
    CompactShort(CompactDecimalFormatter, NumberFormatOptions),
    CompactLong(CompactDecimalFormatter, NumberFormatOptions),
    Percent(PercentFormatter<DecimalFormatter>, NumberFormatOptions),
    Currency(
        Box<CurrencyFormatter<DecimalFormatter>>,
        NumberFormatOptions,
    ),
    Scientific(DecimalFormatter, NumberFormatOptions),
    Unit {
        number: Box<NumberFormat>,
        units: UnitFormatter,
        options: NumberFormatOptions,
    },
}

impl std::fmt::Debug for NumberFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decimal(..) => write!(f, "Decimal"),
            Self::CompactShort(..) => write!(f, "CompactShort"),
            Self::CompactLong(..) => write!(f, "CompactLong"),
            Self::Percent(..) => write!(f, "Percent"),
            Self::Currency(..) => write!(f, "Currency"),
            Self::Scientific(..) => write!(f, "Scientific"),
            Self::Unit { .. } => write!(f, "Unit"),
        }
    }
}

const ALLOWED_ROUNDING_INCREMENTS: [u16; 15] = [
    1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
];

/// Raw digit option values read from the JS options bag before conversion.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RawDigitOptions {
    pub(crate) minimum_fraction_digits: Option<f64>,
    pub(crate) maximum_fraction_digits: Option<f64>,
    pub(crate) minimum_significant_digits: Option<f64>,
    pub(crate) maximum_significant_digits: Option<f64>,
}

impl NumberFormat {
    pub fn new(locale_tag: &str, options: &NumberFormatOptions) -> Result<Self, IntlError> {
        let identifier = match options.unit.as_deref() {
            Some(unit) => Some(UnitIdentifier::parse(unit)?),
            None => None,
        };
        if let Some(code) = options.currency.as_deref() {
            validate_currency_code(code)?;
        }
        let requested_ns = if options.numbering_system.is_empty() {
            None
        } else {
            Some(options.numbering_system.as_str())
        };
        let requested_locales = vec![locale_tag.to_owned()];
        let (resolved_locale, resolved_ns) =
            resolve_number_format_locale(&requested_locales, LocaleMatcher::BestFit, requested_ns)?;
        let mut normalized = options.clone();
        normalized.locale = resolved_locale;
        normalized.numbering_system = resolved_ns;
        normalize_digit_options(&mut normalized)?;
        let formatting_locale = formatting_locale(&normalized)?;
        match normalized.style {
            NumberFormatStyle::Currency => {
                let formatter = build_currency(&formatting_locale, &normalized)?;
                Ok(Self::Currency(Box::new(formatter), normalized))
            }
            NumberFormatStyle::Percent => {
                let prefs = (&formatting_locale).into();
                let formatter = PercentFormatter::try_new(prefs, IcuPercentOptions::default())
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                Ok(Self::Percent(formatter, normalized))
            }
            NumberFormatStyle::Unit => Self::build_unit(&normalized, identifier),
            NumberFormatStyle::Decimal => {
                Self::build_decimal_variant(&formatting_locale, normalized)
            }
        }
    }

    fn build_decimal_variant(
        locale: &Locale,
        options: NumberFormatOptions,
    ) -> Result<Self, IntlError> {
        let grouping = GroupingStrategy::from(options.use_grouping);
        match options.notation {
            NumberNotation::Scientific | NumberNotation::Engineering => {
                let prefs: DecimalFormatterPreferences = locale.into();
                let mut icu_options = DecimalFormatterOptions::default();
                icu_options.grouping_strategy = Some(grouping);
                let formatter = DecimalFormatter::try_new(prefs, icu_options)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                Ok(Self::Scientific(formatter, options))
            }
            NumberNotation::CompactShort => {
                let prefs: CompactDecimalFormatterPreferences = locale.into();
                let mut icu_options = CompactDecimalFormatterOptions::default();
                icu_options.grouping_strategy = Some(grouping);
                let formatter = CompactDecimalFormatter::try_new_short(prefs, icu_options)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                Ok(Self::CompactShort(formatter, options))
            }
            NumberNotation::CompactLong => {
                let prefs: CompactDecimalFormatterPreferences = locale.into();
                let mut icu_options = CompactDecimalFormatterOptions::default();
                icu_options.grouping_strategy = Some(grouping);
                let formatter = CompactDecimalFormatter::try_new_long(prefs, icu_options)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                Ok(Self::CompactLong(formatter, options))
            }
            NumberNotation::Standard => {
                let prefs: DecimalFormatterPreferences = locale.into();
                let mut icu_options = DecimalFormatterOptions::default();
                icu_options.grouping_strategy = Some(grouping);
                let formatter = DecimalFormatter::try_new(prefs, icu_options)
                    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
                Ok(Self::Decimal(formatter, options))
            }
        }
    }

    fn build_unit(
        options: &NumberFormatOptions,
        identifier: Option<UnitIdentifier>,
    ) -> Result<Self, IntlError> {
        let Some(identifier) = identifier else {
            return Err(IntlError::MissingOption(
                "Intl.NumberFormat style \"unit\" requires a unit option".into(),
            ));
        };
        let width = match options.unit_display {
            UnitDisplay::Long => "long",
            UnitDisplay::Short => "short",
            UnitDisplay::Narrow => "narrow",
        };
        let units = UnitFormatter::new(&options.locale, identifier, width)?;
        let mut inner_options = options.clone();
        inner_options.style = NumberFormatStyle::Decimal;
        inner_options.unit = None;
        let number = Self::new(&options.locale, &inner_options)?;
        Ok(Self::Unit {
            number: Box::new(number),
            units,
            options: options.clone(),
        })
    }

    /// Formats an `f64`. The ECMA-402 `Intl.NumberFormat` input is a Number.
    pub fn format(&self, value: f64) -> Result<String, IntlError> {
        let parts = self.format_input_parts(&NumberInput::from_f64(value)?)?;
        Ok(join_parts(&parts))
    }

    /// Formats a decimal string exactly: the input's precision is preserved
    /// within the effective digit options (e.g. "2000.50" -> "2,000.50").
    pub fn format_str(&self, value: &str) -> Result<String, IntlError> {
        let parts = self.format_str_to_parts(value)?;
        Ok(join_parts(&parts))
    }

    /// `formatToParts` for an exact decimal string input.
    pub(crate) fn format_str_to_parts(&self, value: &str) -> Result<Vec<NumberPart>, IntlError> {
        let (decimal, input_fraction_digits) = parse_decimal_input(value)?;
        self.format_input_parts_with_precision(
            &NumberInput::Finite(decimal),
            Some(input_fraction_digits),
        )
    }

    /// The options echoed by `resolvedOptions`.
    pub fn options(&self) -> &NumberFormatOptions {
        match self {
            Self::Decimal(_, options)
            | Self::CompactShort(_, options)
            | Self::CompactLong(_, options)
            | Self::Percent(_, options)
            | Self::Currency(_, options)
            | Self::Scientific(_, options)
            | Self::Unit { options, .. } => options,
        }
    }

    /// `formatToParts` entry for one value.
    #[allow(clippy::wrong_self_convention)]
    pub fn format_to_parts(&self, value: f64) -> Result<Vec<NumberPart>, IntlError> {
        self.format_input_parts(&NumberInput::from_f64(value)?)
    }

    fn format_input_parts(&self, input: &NumberInput) -> Result<Vec<NumberPart>, IntlError> {
        self.format_input_parts_with_precision(input, None)
    }

    fn format_input_parts_with_precision(
        &self,
        input: &NumberInput,
        input_fraction_digits: Option<u8>,
    ) -> Result<Vec<NumberPart>, IntlError> {
        let mut parts =
            self.format_input_parts_with_precision_inner(input, input_fraction_digits)?;
        let options = self.options();
        apply_numbering_system_digits(&options.numbering_system, &mut parts);
        apply_numbering_system_separators(options, &mut parts)?;
        Ok(parts)
    }

    fn format_input_parts_with_precision_inner(
        &self,
        input: &NumberInput,
        input_fraction_digits: Option<u8>,
    ) -> Result<Vec<NumberPart>, IntlError> {
        match self {
            Self::Unit {
                number,
                units,
                options,
            } => {
                let placement_decimal = match input {
                    NumberInput::Finite(decimal) => {
                        round_numeric_to_decimal(decimal, options, input_fraction_digits, None)?
                    }
                    NumberInput::Nan | NumberInput::Inf(_) => Decimal::try_from_str("1.5")
                        .map_err(|_| IntlError::InvalidValue("unit plural probe".into()))?,
                };
                let placement = units.segments(&placement_decimal)?;
                let number_parts =
                    number.format_input_parts_with_precision_inner(input, input_fraction_digits)?;
                let mut result = Vec::new();
                for segment in &placement.prefix {
                    result.push(unit_segment_part(segment));
                }
                if placement.has_number {
                    result.extend(number_parts);
                }
                for segment in &placement.suffix {
                    result.push(unit_segment_part(segment));
                }
                Ok(result)
            }
            _ => self.format_nonunit_parts(input, input_fraction_digits),
        }
    }

    fn format_nonunit_parts(
        &self,
        input: &NumberInput,
        input_fraction_digits: Option<u8>,
    ) -> Result<Vec<NumberPart>, IntlError> {
        let options = self.options();
        match input {
            NumberInput::Nan => {
                let action = sign_action_for_special(false, true, options.sign_display);
                self.format_special_parts(
                    options,
                    action,
                    NumberPart {
                        part_type: "nan",
                        value: special_symbol(options, true)?.to_owned(),
                    },
                )
            }
            NumberInput::Inf(negative) => {
                let action = sign_action_for_special(*negative, false, options.sign_display);
                self.format_special_parts(
                    options,
                    action,
                    NumberPart {
                        part_type: "infinity",
                        value: special_symbol(options, false)?.to_owned(),
                    },
                )
            }
            NumberInput::Finite(decimal) => {
                let mut working = decimal.clone();
                if options.style == NumberFormatStyle::Percent {
                    working.multiply_pow10(2);
                    working.trim_start();
                }
                let exponent = self.compute_exponent(&working, options)?;
                if exponent != 0 {
                    working.multiply_pow10(-exponent);
                    working.trim_start();
                }
                let rounded =
                    round_numeric_to_decimal(&working, options, input_fraction_digits, None)?;
                let action = sign_action_for_finite(&rounded, options.sign_display);
                match options.style {
                    NumberFormatStyle::Decimal => {
                        let signed = apply_sign_to_decimal(rounded, action);
                        format_number_notation_parts(&signed, exponent, options)
                    }
                    NumberFormatStyle::Percent => {
                        let unsigned = rounded.with_sign(Sign::None);
                        let number_parts =
                            format_number_notation_parts(&unsigned, exponent, options)?;
                        format_percent_pattern_parts(options, action, number_parts)
                    }
                    NumberFormatStyle::Currency => {
                        let unsigned = rounded.with_sign(Sign::None);
                        let number_parts =
                            format_number_notation_parts(&unsigned, exponent, options)?;
                        format_currency_pattern_parts(options, action, &unsigned, number_parts)
                    }
                    NumberFormatStyle::Unit => {
                        unreachable!("unit style is handled by format_input_parts_with_precision")
                    }
                }
            }
        }
    }

    fn format_special_parts(
        &self,
        options: &NumberFormatOptions,
        action: SignAction,
        value_part: NumberPart,
    ) -> Result<Vec<NumberPart>, IntlError> {
        match options.style {
            NumberFormatStyle::Decimal | NumberFormatStyle::Currency => {
                if options.style == NumberFormatStyle::Currency {
                    let plural_probe = Decimal::try_from_str("1.5")
                        .map_err(|_| IntlError::InvalidValue("currency plural probe".into()))?;
                    return format_currency_pattern_parts(
                        options,
                        action,
                        &plural_probe,
                        vec![value_part],
                    );
                }
                let mut parts = sign_prefixed_parts(options, action)?;
                parts.push(value_part);
                append_sign_suffix_parts(options, action, &mut parts)?;
                Ok(parts)
            }
            NumberFormatStyle::Percent => {
                format_percent_pattern_parts(options, action, vec![value_part])
            }
            NumberFormatStyle::Unit => {
                unreachable!("unit style handles special values in unit wrapper")
            }
        }
    }

    fn compute_exponent(
        &self,
        decimal: &Decimal,
        options: &NumberFormatOptions,
    ) -> Result<i16, IntlError> {
        compute_exponent_for_value(decimal, options)
    }

    /// ECMA-402 `formatRange`: formats the range `start`..`end`.
    pub fn format_range(&self, start: f64, end: f64) -> Result<String, IntlError> {
        let parts = self.format_range_to_parts(start, end)?;
        Ok(parts
            .iter()
            .map(|part| part.value.as_str())
            .collect::<String>())
    }

    /// `formatRange` for exact decimal string endpoints.
    pub(crate) fn format_range_str(&self, start: &str, end: &str) -> Result<String, IntlError> {
        let parts = self.format_range_to_parts_str(start, end)?;
        Ok(parts
            .iter()
            .map(|part| part.value.as_str())
            .collect::<String>())
    }

    /// ECMA-402 `formatRangeToParts`.
    pub fn format_range_to_parts(
        &self,
        start: f64,
        end: f64,
    ) -> Result<Vec<NumberRangePart>, IntlError> {
        if start.is_nan() || end.is_nan() {
            return Err(IntlError::InvalidValue(
                "startRange/endRange must not be NaN".into(),
            ));
        }
        let start_input = NumberInput::from_f64(start)?;
        let end_input = NumberInput::from_f64(end)?;
        let start_parts = self.format_input_parts(&start_input)?;
        let end_parts = self.format_input_parts(&end_input)?;
        // ECMA-402 PartitionNumberRangePattern defines equality by
        // `FormatNumeric(nf, x) is FormatNumeric(nf, y)`. ICU4C
        // `NumberRangeFormatterImpl::format` additionally requires the
        // endpoints to be equal before rounding or to have identical rounded
        // quantities (including sign flag and exponent) when the modifier
        // graphs are semantically equal. That distinguishes rendered-equal
        // ranges such as `signDisplay: "never"` `formatRange(-3, 3)` -> "3–3"
        // and `exceptZero` `formatRange(-0.0001, 0.0001)` -> "0–0"
        // (node v26.13.1) from true equal endpoints. `start == end` covers
        // equal-before-rounding for doubles (including `-0.0 == 0.0`).
        let start_text = join_parts(&start_parts);
        let end_text = join_parts(&end_parts);
        let endpoints_equal = if start == end {
            true
        } else if start.is_finite() && end.is_finite() {
            rounded_range_key(self.options(), start)? == rounded_range_key(self.options(), end)?
        } else {
            false
        };
        if start_text == end_text && endpoints_equal {
            return self.approximately_parts(&start_input, None, &start_parts);
        }
        Ok(self.format_range_parts(start_parts, end_parts))
    }

    /// `formatRangeToParts` for exact decimal string endpoints.
    pub(crate) fn format_range_to_parts_str(
        &self,
        start: &str,
        end: &str,
    ) -> Result<Vec<NumberRangePart>, IntlError> {
        let (start_decimal, start_fraction_digits) = parse_decimal_input(start)?;
        let (end_decimal, end_fraction_digits) = parse_decimal_input(end)?;
        let start_parts = self.format_input_parts_with_precision(
            &NumberInput::Finite(start_decimal.clone()),
            Some(start_fraction_digits),
        )?;
        let end_parts = self.format_input_parts_with_precision(
            &NumberInput::Finite(end_decimal.clone()),
            Some(end_fraction_digits),
        )?;
        let start_text = join_parts(&start_parts);
        let end_text = join_parts(&end_parts);
        if start_text == end_text && start_decimal == end_decimal {
            return self.approximately_parts(
                &NumberInput::Finite(start_decimal),
                Some(start_fraction_digits),
                &start_parts,
            );
        }
        Ok(self.format_range_parts(start_parts, end_parts))
    }

    fn format_range_parts(
        &self,
        start_parts: Vec<NumberPart>,
        end_parts: Vec<NumberPart>,
    ) -> Vec<NumberRangePart> {
        // ECMA-402 PartitionNumberRangePattern formats each endpoint with
        // PartitionNumberPattern and inserts the locale range separator. The
        // CLDR `miscPatterns-numberSystem-latn.range` template is always
        // `{0}<infix>{1}` for all 657 CLDR 49 locale directories (no prefix or
        // suffix), so the template supplies only the infix literal
        // (`cldr_range_infix`). Redundancy removal and spacing are the
        // implementation-defined ECMA-402 `CollapseNumberRange` hook
        // (§16.5.20), not CLDR template content: the host preserves the
        // per-endpoint parts and applies ICU4C `NumberRangeFormatter` AUTO
        // collapse (`collapse_range_affixes`) plus ICU4C's data-independent
        // spacing heuristic (`range_separator_for_parts`). Shared parts carry
        // source `shared`, matching node v26.13.1 `formatRangeToParts`.
        if let Some(collapsed) = collapse_range_affixes(self.options(), &start_parts, &end_parts) {
            let mut result = Vec::new();
            push_range_parts(&mut result, &collapsed.shared_prefix, "shared");
            push_range_parts(&mut result, &collapsed.start_parts, "startRange");
            result.push(NumberRangePart {
                part_type: "literal".to_owned(),
                value: collapsed.separator,
                source: "shared".to_owned(),
            });
            push_range_parts(&mut result, &collapsed.end_parts, "endRange");
            push_range_parts(&mut result, &collapsed.shared_suffix, "shared");
            return result;
        }
        let separator = range_separator_for_parts(self.options(), &start_parts);
        let mut result = Vec::with_capacity(start_parts.len() + end_parts.len() + 1);
        push_range_parts(&mut result, &start_parts, "startRange");
        result.push(NumberRangePart {
            part_type: "literal".to_owned(),
            value: separator,
            source: "shared".to_owned(),
        });
        push_range_parts(&mut result, &end_parts, "endRange");
        result
    }

    /// Equal-endpoint `formatRangeToParts` result: every endpoint part carries
    /// `source: "shared"` and the locale's approximately sign is inserted at
    /// the sign position of the active pattern (ECMA-402 `FormatApproximately`).
    ///
    /// The insertion index follows ICU's pattern-sign placement
    /// (`PatternStringUtils.patternInfoToStringBuilder`):
    /// - when the formatted endpoint already carries a sign (`minusSign` /
    ///   `plusSign`) the approximately sign precedes it;
    /// - an accounting negative encoded as parentheses (negative subpattern
    ///   without a sign token) has no approximately sign, matching node
    ///   v26.13.1 `formatRange(-3, -3)` -> `($3.00)`;
    /// - otherwise the position is the sign location of the negative pattern:
    ///   ICU analyzes the negative subpattern when it has a minus sign and
    ///   otherwise prepends the approximately sign to the positive prefix. The
    ///   host probes that location by formatting the negated endpoint with
    ///   `signDisplay: "auto"` (same locale/style/unit/currency options) and
    ///   reading the sign part index; a negative pattern without a sign token
    ///   yields index 0 (prefix start). `signDisplay: "never"` drops accounting
    ///   in ECMA-402/ICU (node v26.13.1), so the probe uses the standard
    ///   currency pattern in that case.
    fn approximately_parts(
        &self,
        input: &NumberInput,
        input_fraction_digits: Option<u8>,
        formatted: &[NumberPart],
    ) -> Result<Vec<NumberRangePart>, IntlError> {
        let options = self.options();
        let approx = approximately_sign(options)?;
        let insertion = match first_sign_index(formatted) {
            Some(index) => Some(index),
            None if approx.is_empty() => None,
            None => {
                let probe_slot = approximately_probe_slot(options, input, input_fraction_digits)?;
                let accounting_negative_without_sign = options.style == NumberFormatStyle::Currency
                    && options.currency_sign == CurrencySign::Accounting
                    && options.sign_display != SignDisplay::Never
                    && rounded_sign_action(options, input, input_fraction_digits)?
                        == SignAction::Minus
                    && probe_slot.is_none();
                if accounting_negative_without_sign {
                    // Accounting parentheses encode the negative without a sign
                    // token, so the approximately formatter has no sign slot
                    // (node v26.13.1 `formatRange(-3, -3)` -> `($3.00)`);
                    // a positive endpoint uses the positive prefix (index 0).
                    None
                } else {
                    Some(probe_slot.unwrap_or(0))
                }
            }
        };
        let Some(insertion) = insertion else {
            return Ok(formatted
                .iter()
                .map(|part| NumberRangePart {
                    part_type: part.part_type.to_owned(),
                    value: part.value.clone(),
                    source: "shared".to_owned(),
                })
                .collect());
        };
        let mut result = Vec::with_capacity(formatted.len() + usize::from(!approx.is_empty()));
        for (index, part) in formatted.iter().enumerate() {
            if index == insertion && !approx.is_empty() {
                result.push(NumberRangePart {
                    part_type: "approximatelySign".to_owned(),
                    value: approx.clone(),
                    source: "shared".to_owned(),
                });
            }
            result.push(NumberRangePart {
                part_type: part.part_type.to_owned(),
                value: part.value.clone(),
                source: "shared".to_owned(),
            });
        }
        if insertion >= formatted.len() && !approx.is_empty() {
            result.push(NumberRangePart {
                part_type: "approximatelySign".to_owned(),
                value: approx,
                source: "shared".to_owned(),
            });
        }
        Ok(result)
    }
}

/// Sign action the formatter applies to `value` after digit rounding. Used by
/// [`NumberFormat::approximately_parts`] to distinguish an accounting
/// negative encoded by the negative pattern from a sign suppressed by
/// `signDisplay` (`exceptZero` / `negative`) on a negative zero.
fn rounded_sign_action(
    options: &NumberFormatOptions,
    input: &NumberInput,
    input_fraction_digits: Option<u8>,
) -> Result<SignAction, IntlError> {
    match input {
        NumberInput::Nan => Ok(sign_action_for_special(false, true, options.sign_display)),
        NumberInput::Inf(negative) => Ok(sign_action_for_special(
            *negative,
            false,
            options.sign_display,
        )),
        NumberInput::Finite(decimal) => {
            let mut working = decimal.clone();
            if options.style == NumberFormatStyle::Percent {
                working.multiply_pow10(2);
                working.trim_start();
            }
            let exponent = compute_exponent_for_value(&working, options)?;
            if exponent != 0 {
                working.multiply_pow10(-exponent);
                working.trim_start();
            }
            let rounded = round_numeric_to_decimal(&working, options, input_fraction_digits, None)?;
            Ok(sign_action_for_finite(&rounded, options.sign_display))
        }
    }
}

/// Rounded quantity and notation exponent used as ICU's `DecimalQuantity`
/// identity key for range equality (`NumberRangeFormatterImpl::format`):
/// two endpoints with identical rounded values (sign flag included) and
/// exponent collapse to the approximately-equal output. The sign flag is
/// the input sign before `signDisplay` modulation, matching ICU: e.g.
/// `exceptZero` `formatRange(-0.0001, 0.0001)` rounds to negative/positive
/// zero quantities (different flags) so it stays a range (`"0–0"`), while
/// numeric-equal inputs (`-0`, `0`) take the equal-before-rounding path.
fn rounded_range_key(
    options: &NumberFormatOptions,
    value: f64,
) -> Result<(Decimal, i16), IntlError> {
    let mut working = decimal_from_f64(value)?;
    if options.style == NumberFormatStyle::Percent {
        working.multiply_pow10(2);
        working.trim_start();
    }
    let exponent = compute_exponent_for_value(&working, options)?;
    if exponent != 0 {
        working.multiply_pow10(-exponent);
        working.trim_start();
    }
    let rounded = round_numeric_to_decimal(&working, options, None, None)?;
    Ok((rounded, exponent))
}

/// Sign-slot index used for the approximately sign when the formatted endpoint
/// carries no sign part: format the negated endpoint with the same options and
/// `signDisplay: "auto"` and read the sign part index. Validated against the
/// CLDR 49 pattern shapes and node v26.13.1 outputs: the negative subpattern's
/// minus position is where ICU places the approximately sign (`nl` standard
/// `¤ NBSP -N` -> `€ NBSP ~3,00`; `de-CH` `¤-N` -> `CHF≈3.00`; `fy` suffix
/// minus `...-` -> `€ 3,00~`). `None` means the negative pattern has no sign
/// token (accounting parentheses): ICU prepends the approximately sign to the
/// positive prefix for positive values and emits no approximately sign for the
/// accounting negative (`nl` accounting `~€ NBSP 3,00` / `(€ NBSP 3,00)`).
/// `signDisplay: "never"` drops accounting in ECMA-402/ICU (node v26.13.1),
/// so the probe uses the standard currency pattern in that case.
fn approximately_probe_slot(
    options: &NumberFormatOptions,
    input: &NumberInput,
    input_fraction_digits: Option<u8>,
) -> Result<Option<usize>, IntlError> {
    let mut probe_options = options.clone();
    probe_options.sign_display = SignDisplay::Auto;
    if options.sign_display == SignDisplay::Never {
        // ECMA-402 / ICU: signDisplay "never" takes the standard currency
        // pattern even when currencySign is "accounting".
        probe_options.currency_sign = CurrencySign::Standard;
    }
    let probe_input = negated_probe_input(input);
    let probe = NumberFormat::new(&options.locale, &probe_options)?;
    let probe_parts =
        probe.format_input_parts_with_precision(&probe_input, input_fraction_digits)?;
    Ok(first_sign_index(&probe_parts))
}

/// The endpoint input to probe for the approximately-sign slot: a negative
/// input is kept, a non-negative one is negated (mirroring the f64
/// `value.is_sign_negative()` probe).
fn negated_probe_input(input: &NumberInput) -> NumberInput {
    match input {
        NumberInput::Finite(decimal) => {
            if decimal.sign == Sign::Negative {
                NumberInput::Finite(decimal.clone())
            } else {
                NumberInput::Finite(decimal.clone().with_sign(Sign::Negative))
            }
        }
        NumberInput::Inf(_) => NumberInput::Inf(true),
        NumberInput::Nan => NumberInput::Nan,
    }
}

/// Parses an exact decimal string input and its source fraction digit count
/// (the `input_fraction_digits` precision hint of `format_input_parts_with_precision`).
fn parse_decimal_input(value: &str) -> Result<(Decimal, u8), IntlError> {
    let decimal = Decimal::try_from_str(value)
        .map_err(|_| IntlError::InvalidValue(format!("invalid decimal string `{value}`")))?;
    let input_fraction_digits = value
        .split_once('.')
        .filter(|(_, fraction)| fraction.chars().all(|c| c.is_ascii_digit()))
        .map(|(_, fraction)| fraction.chars().count().min(u8::MAX as usize) as u8)
        .unwrap_or(0);
    Ok((decimal, input_fraction_digits))
}

/// One `formatRangeToParts` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberRangePart {
    pub part_type: String,
    pub value: String,
    pub source: String,
}

/// `formatToParts` entry, mirroring the `{ type, value }` shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberPart {
    pub part_type: &'static str,
    pub value: String,
}

enum NumberInput {
    Finite(Decimal),
    Nan,
    Inf(bool),
}

impl NumberInput {
    fn from_f64(value: f64) -> Result<Self, IntlError> {
        if value.is_nan() {
            return Ok(Self::Nan);
        }
        if value.is_infinite() {
            return Ok(Self::Inf(value.is_sign_negative()));
        }
        Ok(Self::Finite(decimal_from_f64(value)?))
    }
}

/// Converts a finite `f64` to an ICU4X `Decimal` without losing precision.
/// `crate::number::to_string` follows ECMAScript `Number::toString`, which
/// switches to exponential notation at 1e21 / below 1e-6; `fixed_decimal`
/// only parses plain decimal strings, so exponential forms are expanded here.
fn plain_decimal_string(value: f64) -> String {
    if value == 0.0 {
        if value.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        }
    } else {
        expand_exponential(&crate::number::to_string(value))
    }
}

fn decimal_from_f64(value: f64) -> Result<Decimal, IntlError> {
    let text = plain_decimal_string(value);
    Decimal::try_from_str(&text)
        .map_err(|_| IntlError::InvalidValue(format!("cannot format number `{value}`")))
}

fn expand_exponential(text: &str) -> String {
    let (sign, mantissa) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let Some((base, exponent_text)) = mantissa.split_once(['e', 'E']) else {
        return text.to_owned();
    };
    let Ok(exponent) = exponent_text.parse::<i32>() else {
        return text.to_owned();
    };
    let (integer_part, fraction_part) = match base.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (base, ""),
    };
    let digits = format!("{integer_part}{fraction_part}");
    let decimal_index = integer_part.len() as i64 + i64::from(exponent);
    let mut expanded = String::with_capacity(text.len() + exponent.unsigned_abs() as usize + 2);
    expanded.push_str(sign);
    if decimal_index <= 0 {
        expanded.push_str("0.");
        for _ in 0..decimal_index.unsigned_abs() {
            expanded.push('0');
        }
        expanded.push_str(&digits);
    } else if decimal_index as usize >= digits.len() {
        expanded.push_str(&digits);
        for _ in 0..(decimal_index as usize - digits.len()) {
            expanded.push('0');
        }
    } else {
        let split = decimal_index as usize;
        expanded.push_str(&digits[..split]);
        expanded.push('.');
        expanded.push_str(&digits[split..]);
    }
    expanded
}

fn join_parts(parts: &[NumberPart]) -> String {
    let mut out = String::new();
    for part in parts {
        out.push_str(&part.value);
    }
    out
}

/// Rewrites the digit glyphs of `integer`/`fraction`/`exponentInteger` parts
/// into the resolved numbering system's CLDR simple-digit table. ICU4X only
/// carries compiled `DecimalDigitsV1` data for 23 of the 78 CLDR simple-digit
/// systems and falls back to the locale's default digits for the rest;
/// decoding any known simple-digit glyph to its value and re-encoding into the
/// target table is idempotent for ICU-native systems and fixes the 55 remapped
/// ones (including `exponentInteger`, which the host produces in ASCII).
fn apply_numbering_system_digits(system: &str, parts: &mut [NumberPart]) {
    let Some(target) = numbering_digits_data::digits_for(system) else {
        return;
    };
    for part in parts {
        if !matches!(part.part_type, "integer" | "fraction" | "exponentInteger") {
            continue;
        }
        if let Some(remapped) = remap_digit_glyphs(&part.value, target) {
            part.value = remapped;
        }
    }
}

/// Returns the digit-remapped text, or `None` when every glyph already matches
/// `target` (or the character is not a simple-digit glyph). The reverse lookup
/// decodes glyphs from any of the 78 tables, since ICU4X emits the locale
/// default digits (for example `thai` under `th`, `arab` under `ar-EG`) for
/// systems lacking `DecimalDigitsV1` data.
fn remap_digit_glyphs(text: &str, target: &[char; 10]) -> Option<String> {
    let needs_remap = text.chars().any(|ch| {
        numbering_digits_data::digit_value(ch).is_some_and(|value| target[usize::from(value)] != ch)
    });
    if !needs_remap {
        return None;
    }
    Some(
        text.chars()
            .map(|ch| match numbering_digits_data::digit_value(ch) {
                Some(value) => target[usize::from(value)],
                None => ch,
            })
            .collect(),
    )
}

fn formatting_locale(options: &NumberFormatOptions) -> Result<Locale, IntlError> {
    let mut locale =
        Locale::try_from_str(&options.locale).map_err(|e| IntlError::LocaleParse(e.to_string()))?;
    if !options.numbering_system.is_empty() {
        let value = Value::try_from_str(&options.numbering_system)
            .map_err(|e| IntlError::InvalidValue(format!("numberingSystem: {e}")))?;
        locale.extensions.unicode.keywords.set(key!("nu"), value);
    }
    Ok(locale)
}

/// CLDR 49 separator pair `(decimal, group)` for `(locale, numbering_system)`,
/// resolved through the ICU4X locale fallback chain over the generated
/// [`CLDR_SEPARATORS`] table (`tools/cldr-extract/extract_separators.py`).
///
/// The table stores only rows whose separators differ from the locale's
/// `latn` pair; `latn` and every numbering system aliased to it (all except
/// `arab`/`arabext` unless the locale block overrides a field) resolve to the
/// locale's `latn` separators, which ICU4X's own `DecimalSymbolsV1` already
/// applies. Returns `None` when the requested numbering system resolves to the
/// locale's `latn` pair, so callers leave ICU4X's parts untouched (reaching the
/// `und` row with no match means the system shares the locale's `latn`
/// separators, which is the default for every system without a stored row).
fn numbering_system_separators(
    options: &NumberFormatOptions,
) -> Result<Option<(&'static str, &'static str)>, IntlError> {
    let locale = formatting_locale(options)?;
    Ok(number_separators_for_data_locale(
        &DataLocale::from(&locale),
        &options.numbering_system,
    ))
}

/// CLDR 49 `(decimal, group)` separator pair for an ICU4X data locale and
/// numbering system. Walks the ICU4X locale fallback chain over the generated
/// [`CLDR_SEPARATORS`] table; `None` means the resolved separators equal the
/// locale's `latn` pair (no stored row along the chain, including `latn`
/// itself), so callers leave the ICU4X-rendered parts untouched.
pub(crate) fn number_separators_for_data_locale(
    data_locale: &DataLocale,
    numbering_system: &str,
) -> Option<(&'static str, &'static str)> {
    if numbering_system.is_empty() || numbering_system == "latn" {
        return None;
    }
    let fallbacker = LocaleFallbacker::new();
    let mut iterator = fallbacker
        .for_config(Default::default())
        .fallback_for(*data_locale);
    loop {
        let current = *iterator.get();
        let tag = current.to_string();
        if let Some(row) = separator_row_for(&tag, numbering_system) {
            return Some((row.decimal, row.group));
        }
        if current.is_unknown() {
            return None;
        }
        iterator.step();
    }
}

fn separator_row_for(locale: &str, numbering_system: &str) -> Option<&'static CldrSeparatorRow> {
    CLDR_SEPARATORS
        .binary_search_by(|row| {
            row.locale
                .cmp(locale)
                .then_with(|| row.numbering_system.cmp(numbering_system))
        })
        .ok()
        .and_then(|index| CLDR_SEPARATORS.get(index))
}

/// Rewrites the `decimal` and `group` parts of a formatted number with the
/// CLDR 49 symbols of the resolved `(locale, numbering_system)` pair
/// (`numbering_system_separators`). ICU4X 2.4's `DecimalFormatter` formats a
/// non-latn numbering system with the locale's `latn` separators whenever
/// the numbering system has no compiled `DecimalSymbolsV1` entry of its own
/// (for example `en` + `arab` renders `١,٢٣٤.٥`), whereas CLDR 49 gives
/// `arab`/`arabext` the root pair `٫`/`٬`; this pass restores the CLDR value
/// so `format`, `formatToParts`, `formatRange`, and the currency/percent/unit
/// compositions all agree on the same text.
fn apply_numbering_system_separators(
    options: &NumberFormatOptions,
    parts: &mut [NumberPart],
) -> Result<(), IntlError> {
    let Some((decimal, group)) = numbering_system_separators(options)? else {
        return Ok(());
    };
    for part in parts {
        match part.part_type {
            "decimal" => part.value = decimal.to_owned(),
            "group" => part.value = group.to_owned(),
            _ => {}
        }
    }
    Ok(())
}

fn decimal_formatter_for(options: &NumberFormatOptions) -> Result<DecimalFormatter, IntlError> {
    let locale = formatting_locale(options)?;
    let prefs: DecimalFormatterPreferences = (&locale).into();
    let mut icu_options = DecimalFormatterOptions::default();
    icu_options.grouping_strategy = Some(GroupingStrategy::from(options.use_grouping));
    DecimalFormatter::try_new(prefs, icu_options)
        .map_err(|e| IntlError::DataUnavailable(e.to_string()))
}

fn compact_formatter_for(
    options: &NumberFormatOptions,
    long: bool,
) -> Result<CompactDecimalFormatter, IntlError> {
    let locale = formatting_locale(options)?;
    let prefs: CompactDecimalFormatterPreferences = (&locale).into();
    let mut icu_options = CompactDecimalFormatterOptions::default();
    icu_options.grouping_strategy = Some(GroupingStrategy::from(options.use_grouping));
    let result = if long {
        CompactDecimalFormatter::try_new_long(prefs, icu_options)
    } else {
        CompactDecimalFormatter::try_new_short(prefs, icu_options)
    };
    result.map_err(|e| IntlError::DataUnavailable(e.to_string()))
}

pub(crate) fn validate_currency_code(code: &str) -> Result<(), IntlError> {
    if code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        Ok(())
    } else {
        Err(IntlError::InvalidValue(format!(
            "invalid currency code `{code}`"
        )))
    }
}

pub(crate) fn validate_unit_identifier(unit: &str) -> Result<(), IntlError> {
    UnitIdentifier::parse(unit).map(|_| ())
}

fn currency_type(code: &str) -> Result<CurrencyType, IntlError> {
    let lower = code.to_ascii_lowercase();
    CurrencyType::try_from_str(&lower)
        .map_err(|_| IntlError::InvalidValue(format!("invalid currency code `{code}`")))
}

fn currency_fraction_digits(code: &str) -> Result<u8, IntlError> {
    let currency = currency_type(code)?;
    let response = <ExperimentalBaked as DataProvider<CurrencyFractionsV1>>::load(
        &ExperimentalBaked,
        DataRequest::default(),
    )
    .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
    Ok(response.payload.get().resolve(currency).digits)
}

fn available_numbering_systems() -> &'static [String] {
    static AVAILABLE: OnceLock<Vec<String>> = OnceLock::new();
    AVAILABLE
        .get_or_init(|| super::supported_values_of("numberingSystem").unwrap_or_default())
        .as_slice()
}

/// Resolve the locale and numbering system for `Intl.NumberFormat`
/// (`ResolveLocale` with relevant extension key `nu`).
pub(crate) fn resolve_number_format_locale(
    requested_locales: &[String],
    matcher: LocaleMatcher,
    requested_ns: Option<&str>,
) -> Result<(String, String), IntlError> {
    let option_candidate = requested_ns.map(|value| value.to_owned());
    let requested_extension = requested_locales.first().and_then(|tag| {
        locale::parse_locale(tag)
            .ok()
            .and_then(|parsed| locale::property(&parsed, "nu"))
    });
    let supported = available_numbering_systems();
    let option_values = [("nu", option_candidate.clone())];
    let result = locale::resolve_locale(
        requested_locales,
        matcher,
        &["nu"],
        &option_values,
        |found, key| {
            if key != "nu" {
                return Ok(Vec::new());
            }
            let parsed = locale::parse_locale(found)?;
            let mut values = locale::numbering_systems_of_locale(&parsed, None)
                .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
            for candidate in [option_candidate.as_deref(), requested_extension.as_deref()]
                .into_iter()
                .flatten()
            {
                if supported.iter().any(|system| system.as_str() == candidate)
                    && !values.iter().any(|system| system.as_str() == candidate)
                {
                    values.push(candidate.to_owned());
                }
            }
            Ok(values.into_iter().map(Some).collect())
        },
    )?;
    let numbering_system = result
        .values
        .first()
        .cloned()
        .flatten()
        .unwrap_or_else(|| "latn".to_owned());
    Ok((result.locale, numbering_system))
}

pub(crate) fn normalize_digit_options(options: &mut NumberFormatOptions) -> Result<(), IntlError> {
    let raw = RawDigitOptions {
        minimum_fraction_digits: options.minimum_fraction_digits.map(f64::from),
        maximum_fraction_digits: options.maximum_fraction_digits.map(f64::from),
        minimum_significant_digits: options.minimum_significant_digits.map(f64::from),
        maximum_significant_digits: options.maximum_significant_digits.map(f64::from),
    };
    resolve_digit_options(options, raw)
}

/// ECMA-402 `SetNumberFormatDigitOptions` value resolution (steps after the
/// option reads).
pub(crate) fn resolve_digit_options(
    options: &mut NumberFormatOptions,
    raw: RawDigitOptions,
) -> Result<(), IntlError> {
    match options.minimum_integer_digits {
        None => options.minimum_integer_digits = Some(1),
        Some(value) if !(1..=21).contains(&value) => {
            return Err(IntlError::InvalidValue(
                "minimumIntegerDigits value is out of range".into(),
            ));
        }
        Some(_) => {}
    }
    let notation_compact = matches!(
        options.notation,
        NumberNotation::CompactShort | NumberNotation::CompactLong
    );
    let (mut min_fd_default, mut max_fd_default): (u8, u8) = if options.style
        == NumberFormatStyle::Currency
        && options.notation == NumberNotation::Standard
    {
        let code = options.currency.as_deref().ok_or_else(|| {
            IntlError::MissingOption("currency style requires a currency code".into())
        })?;
        let digits = currency_fraction_digits(code)?;
        (digits, digits)
    } else if options.style == NumberFormatStyle::Percent {
        (0, 0)
    } else {
        (0, 3)
    };
    if !ALLOWED_ROUNDING_INCREMENTS.contains(&options.rounding_increment) {
        return Err(IntlError::InvalidValue(
            "roundingIncrement value is out of range".into(),
        ));
    }
    if options.rounding_increment != 1 {
        max_fd_default = min_fd_default;
    }
    match options.rounding_priority.as_str() {
        "auto" | "morePrecision" | "lessPrecision" => {}
        other => {
            return Err(IntlError::InvalidValue(format!(
                "roundingPriority `{other}`"
            )));
        }
    }
    match options.trailing_zero_display.as_str() {
        "auto" | "stripIfInteger" => {}
        other => {
            return Err(IntlError::InvalidValue(format!(
                "trailingZeroDisplay `{other}`"
            )));
        }
    }
    let has_fd = raw.minimum_fraction_digits.is_some() || raw.maximum_fraction_digits.is_some();
    let has_sd =
        raw.minimum_significant_digits.is_some() || raw.maximum_significant_digits.is_some();
    let priority = options.rounding_priority.clone();
    let (need_sd, need_fd) = if priority == "auto" {
        let need_sd = has_sd;
        let ignore_fd = notation_compact && !has_fd;
        let need_fd = !(has_sd || ignore_fd);
        (need_sd, need_fd)
    } else {
        (true, true)
    };
    if need_sd {
        let min_sd = match default_number_option(raw.minimum_significant_digits, 1.0, 21.0)? {
            Some(value) => value,
            None => 1,
        };
        let max_sd =
            match default_number_option(raw.maximum_significant_digits, f64::from(min_sd), 21.0)? {
                Some(value) => value,
                None => 21,
            };
        options.minimum_significant_digits = Some(min_sd);
        options.maximum_significant_digits = Some(max_sd);
    } else {
        options.minimum_significant_digits = None;
        options.maximum_significant_digits = None;
    }
    if need_fd {
        if has_fd {
            let resolved_min = default_number_option(raw.minimum_fraction_digits, 0.0, 100.0)?;
            let resolved_max = default_number_option(raw.maximum_fraction_digits, 0.0, 100.0)?;
            let (min_fd, max_fd) = match (resolved_min, resolved_max) {
                (None, Some(max_fd)) => (min_fd_default.min(max_fd), max_fd),
                (Some(min_fd), None) => (min_fd, max_fd_default.max(min_fd)),
                (Some(min_fd), Some(max_fd)) => {
                    if min_fd > max_fd {
                        return Err(IntlError::InvalidValue(
                            "maximumFractionDigits value is out of range".into(),
                        ));
                    }
                    (min_fd, max_fd)
                }
                (None, None) => (min_fd_default, max_fd_default),
            };
            options.minimum_fraction_digits = Some(min_fd);
            options.maximum_fraction_digits = Some(max_fd);
        } else {
            options.minimum_fraction_digits = Some(min_fd_default);
            options.maximum_fraction_digits = Some(max_fd_default);
        }
    } else if need_sd {
        options.minimum_fraction_digits = None;
        options.maximum_fraction_digits = None;
    }
    if !need_sd && !need_fd {
        options.minimum_fraction_digits = Some(0);
        options.maximum_fraction_digits = Some(0);
        options.minimum_significant_digits = Some(1);
        options.maximum_significant_digits = Some(2);
        options.rounding_type = "more-precision".to_owned();
        options.rounding_priority = "morePrecision".to_owned();
    } else if priority == "morePrecision" {
        options.rounding_type = "more-precision".to_owned();
        options.rounding_priority = "morePrecision".to_owned();
    } else if priority == "lessPrecision" {
        options.rounding_type = "less-precision".to_owned();
        options.rounding_priority = "lessPrecision".to_owned();
    } else if has_sd {
        options.rounding_type = "significant-digits".to_owned();
        options.rounding_priority = "auto".to_owned();
    } else {
        options.rounding_type = "fraction-digits".to_owned();
        options.rounding_priority = "auto".to_owned();
    }
    if options.rounding_increment != 1 {
        if options.rounding_type != "fraction-digits" {
            return Err(IntlError::MissingOption(
                "RoundingType is not fractionDigits".into(),
            ));
        }
        if options.minimum_fraction_digits != options.maximum_fraction_digits {
            return Err(IntlError::InvalidValue(
                "maximumFractionDigits value is out of range".into(),
            ));
        }
    }
    Ok(())
}

fn default_number_option(raw: Option<f64>, min: f64, max: f64) -> Result<Option<u8>, IntlError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    if !value.is_finite() || value < min || value > max {
        return Err(IntlError::InvalidValue(
            "digit option value is out of range".into(),
        ));
    }
    Ok(Some(value.floor() as u8))
}

fn increment_mapping(increment: u16, max_fraction_digits: u8) -> (i16, RoundingIncrement) {
    let (power, kind) = match increment {
        1 => (0, RoundingIncrement::MultiplesOf1),
        2 => (0, RoundingIncrement::MultiplesOf2),
        5 => (0, RoundingIncrement::MultiplesOf5),
        10 => (1, RoundingIncrement::MultiplesOf1),
        20 => (1, RoundingIncrement::MultiplesOf2),
        25 => (0, RoundingIncrement::MultiplesOf25),
        50 => (1, RoundingIncrement::MultiplesOf5),
        100 => (2, RoundingIncrement::MultiplesOf1),
        200 => (2, RoundingIncrement::MultiplesOf2),
        250 => (1, RoundingIncrement::MultiplesOf25),
        500 => (2, RoundingIncrement::MultiplesOf5),
        1000 => (3, RoundingIncrement::MultiplesOf1),
        2000 => (3, RoundingIncrement::MultiplesOf2),
        2500 => (2, RoundingIncrement::MultiplesOf25),
        5000 => (3, RoundingIncrement::MultiplesOf5),
        _ => (0, RoundingIncrement::MultiplesOf1),
    };
    (-(max_fraction_digits as i16) + power, kind)
}

fn round_numeric_to_decimal(
    decimal: &Decimal,
    options: &NumberFormatOptions,
    input_fraction_digits: Option<u8>,
    _unused: Option<()>,
) -> Result<Decimal, IntlError> {
    let rounding_type = options.rounding_type.as_str();
    let min_integer = options.minimum_integer_digits.unwrap_or(1) as i16;
    let min_fraction = options.minimum_fraction_digits.unwrap_or(0);
    let max_fraction = options.maximum_fraction_digits.unwrap_or(3);
    let min_significant = options.minimum_significant_digits.unwrap_or(1);
    let max_significant = options.maximum_significant_digits.unwrap_or(21);
    let effective_min_fraction = match input_fraction_digits {
        Some(input) if input <= max_fraction => min_fraction.max(input),
        _ => min_fraction,
    };
    let mut result = match rounding_type {
        "significant-digits" => {
            to_raw_precision(
                decimal,
                min_significant,
                max_significant,
                options.rounding_mode,
            )
            .0
        }
        "more-precision" | "less-precision" => {
            let (fixed, fixed_magnitude) = to_raw_fixed(
                decimal,
                effective_min_fraction,
                max_fraction,
                options.rounding_increment,
                options.rounding_mode,
            );
            let (significant, significant_magnitude) = to_raw_precision(
                decimal,
                min_significant,
                max_significant,
                options.rounding_mode,
            );
            let fixed_is_more_precise = fixed_magnitude < significant_magnitude;
            if rounding_type == "more-precision" {
                if fixed_is_more_precise {
                    fixed
                } else {
                    significant
                }
            } else if !fixed_is_more_precise {
                fixed
            } else {
                significant
            }
        }
        _ => {
            to_raw_fixed(
                decimal,
                effective_min_fraction,
                max_fraction,
                options.rounding_increment,
                options.rounding_mode,
            )
            .0
        }
    };
    if options.trailing_zero_display == "stripIfInteger"
        && (result.absolute.is_zero() || result.absolute.nonzero_magnitude_end() >= 0)
    {
        result.absolute.trim_end_if_integer();
    }
    result.absolute.pad_start(min_integer);
    Ok(result)
}

fn to_raw_fixed(
    decimal: &Decimal,
    min_fraction: u8,
    max_fraction: u8,
    increment: u16,
    mode: RoundingMode,
) -> (Decimal, i16) {
    let mut value = decimal.clone();
    let (position, kind) = increment_mapping(increment, max_fraction);
    value.round_with_mode_and_increment(position, mode.to_signed(), kind);
    if max_fraction == 0 {
        value.absolute.pad_end(0);
    } else {
        let f = max_fraction as i16;
        value.absolute.pad_end(-f);
        let mut lower = -f;
        let target = -(min_fraction as i16);
        while lower < target && value.absolute.digit_at(lower) == 0 {
            lower += 1;
        }
        value.absolute.pad_end(lower);
    }
    (value, -(max_fraction as i16))
}

fn to_raw_precision(
    decimal: &Decimal,
    min_precision: u8,
    max_precision: u8,
    mode: RoundingMode,
) -> (Decimal, i16) {
    let p = max_precision as i16;
    let min_p = min_precision as i16;
    let rounding_magnitude_zero = 1 - p;
    if decimal.absolute.is_zero() {
        let mut value = decimal.clone();
        let fraction = if p > min_p {
            min_p.saturating_sub(1)
        } else {
            p.saturating_sub(1)
        };
        value.absolute.pad_end(-(fraction as i16));
        return (value, rounding_magnitude_zero);
    }
    let original_e = decimal.absolute.nonzero_magnitude_start();
    let position = original_e - p + 1;
    let mut value = decimal.clone();
    value.round_with_mode_and_increment(
        position,
        mode.to_signed(),
        RoundingIncrement::MultiplesOf1,
    );
    if value.absolute.is_zero() {
        let fraction = if p > min_p {
            min_p.saturating_sub(1)
        } else {
            p.saturating_sub(1)
        };
        value.absolute.pad_end(-(fraction as i16));
        return (value, rounding_magnitude_zero);
    }
    let new_e = value.absolute.nonzero_magnitude_start();
    if new_e >= p - 1 {
        value.absolute.pad_end(0);
    } else {
        let new_lower = new_e - p + 1;
        value.absolute.pad_end(new_lower);
        let mut lower = new_lower;
        let target = new_e - min_p + 1;
        while lower < target && lower < 0 && value.absolute.digit_at(lower) == 0 {
            lower += 1;
        }
        value.absolute.pad_end(lower);
    }
    (value, new_e - p + 1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SignAction {
    None,
    Minus,
    Plus,
}

fn sign_action_for_finite(decimal: &Decimal, sign_display: SignDisplay) -> SignAction {
    let is_negative = decimal.sign == Sign::Negative;
    let is_zero = decimal.absolute.is_zero();
    sign_action(is_negative, is_zero, false, sign_display)
}

fn sign_action_for_special(
    is_negative: bool,
    is_nan: bool,
    sign_display: SignDisplay,
) -> SignAction {
    sign_action(is_negative, false, is_nan, sign_display)
}

fn sign_action(
    is_negative: bool,
    is_zero: bool,
    is_nan: bool,
    sign_display: SignDisplay,
) -> SignAction {
    match sign_display {
        SignDisplay::Auto => {
            if is_negative {
                SignAction::Minus
            } else {
                SignAction::None
            }
        }
        SignDisplay::Never => SignAction::None,
        SignDisplay::Always => {
            if is_negative {
                SignAction::Minus
            } else {
                SignAction::Plus
            }
        }
        SignDisplay::ExceptZero => {
            if is_zero || is_nan {
                SignAction::None
            } else if is_negative {
                SignAction::Minus
            } else {
                SignAction::Plus
            }
        }
        SignDisplay::Negative => {
            if is_negative && !is_zero && !is_nan {
                SignAction::Minus
            } else {
                SignAction::None
            }
        }
    }
}

fn apply_sign_to_decimal(decimal: Decimal, action: SignAction) -> Decimal {
    match action {
        SignAction::None => decimal.with_sign(Sign::None),
        SignAction::Minus => decimal.with_sign(Sign::Negative),
        SignAction::Plus => decimal.with_sign(Sign::Positive),
    }
}

/// ECMA-402 `ComputeExponent` for one value: the initial magnitude-based
/// exponent, then re-checked against the rounded significand (a rounding carry
/// can bump the magnitude, in which case the exponent is chosen for
/// `magnitude + 1`).
fn compute_exponent_for_value(
    decimal: &Decimal,
    options: &NumberFormatOptions,
) -> Result<i16, IntlError> {
    if matches!(options.notation, NumberNotation::Standard) {
        return Ok(0);
    }
    if decimal.absolute.is_zero() {
        return Ok(0);
    }
    let magnitude = decimal.absolute.nonzero_magnitude_start();
    let exponent = compute_exponent_for_magnitude(options, magnitude)?;
    let mut scaled = decimal.clone();
    if exponent != 0 {
        scaled.multiply_pow10(-exponent);
        scaled.trim_start();
    }
    let rounded = round_numeric_to_decimal(&scaled, options, None, None)?;
    if rounded.absolute.is_zero() {
        return Ok(exponent);
    }
    let new_magnitude = rounded.absolute.nonzero_magnitude_start();
    if new_magnitude == magnitude - exponent {
        Ok(exponent)
    } else {
        compute_exponent_for_magnitude(options, magnitude + 1)
    }
}

/// The rounded significand and compact exponent that `notation: "compact"`
/// would display for `value`. Used by `Intl.PluralRules.prototype.select`
/// (ECMA-402 `ResolvePlural` with compact notation: plural operands are taken
/// from the formatted significand and its exponent, `c` in CLDR operands).
pub(crate) fn compact_plural_significand(
    options: &NumberFormatOptions,
    value: f64,
) -> Result<(Decimal, u8), IntlError> {
    let decimal = decimal_from_f64(value)?;
    let exponent = compute_exponent_for_value(&decimal, options)?;
    let mut scaled = decimal;
    if exponent != 0 {
        scaled.multiply_pow10(-exponent);
        scaled.trim_start();
    }
    let rounded = round_numeric_to_decimal(&scaled, options, None, None)?;
    let exponent = u8::try_from(exponent)
        .map_err(|_| IntlError::InvalidValue("compact exponent out of range".into()))?;
    Ok((rounded, exponent))
}

fn compute_exponent_for_magnitude(
    options: &NumberFormatOptions,
    magnitude: i16,
) -> Result<i16, IntlError> {
    match options.notation {
        NumberNotation::Standard => Ok(0),
        NumberNotation::Scientific => Ok(magnitude),
        NumberNotation::Engineering => Ok(magnitude.div_euclid(3) * 3),
        NumberNotation::CompactShort => {
            let formatter = compact_formatter_for(options, false)?;
            Ok(i16::from(
                formatter.compact_exponent_for_magnitude(magnitude),
            ))
        }
        NumberNotation::CompactLong => {
            let formatter = compact_formatter_for(options, true)?;
            Ok(i16::from(
                formatter.compact_exponent_for_magnitude(magnitude),
            ))
        }
    }
}

fn format_number_notation_parts(
    decimal: &Decimal,
    exponent: i16,
    options: &NumberFormatOptions,
) -> Result<Vec<NumberPart>, IntlError> {
    let notation = options.notation;
    match notation {
        NumberNotation::CompactShort | NumberNotation::CompactLong => {
            let formatter =
                compact_formatter_for(options, notation == NumberNotation::CompactLong)?;
            let exponent_value = u8::try_from(exponent)
                .map_err(|_| IntlError::InvalidValue("compact exponent out of range".into()))?;
            let formatted = formatter
                .format_with_exponent(decimal, exponent_value)
                .map_err(|e| IntlError::InvalidValue(e.to_string()))?;
            let mut collector = NumberPartCollector::default();
            formatted
                .write_to_parts(&mut collector)
                .map_err(|_| IntlError::InvalidValue("formatToParts write failed".into()))?;
            Ok(split_compact_affix_parts(collector.finish()))
        }
        NumberNotation::Scientific | NumberNotation::Engineering => {
            let formatter = decimal_formatter_for(options)?;
            let mut collector = NumberPartCollector::default();
            formatter
                .format(decimal)
                .write_to_parts(&mut collector)
                .map_err(|_| IntlError::InvalidValue("formatToParts write failed".into()))?;
            let mut parts = collector.finish();
            append_exponent_parts(&mut parts, exponent);
            Ok(parts)
        }
        NumberNotation::Standard => {
            let formatter = decimal_formatter_for(options)?;
            let mut collector = NumberPartCollector::default();
            formatter
                .format(decimal)
                .write_to_parts(&mut collector)
                .map_err(|_| IntlError::InvalidValue("formatToParts write failed".into()))?;
            Ok(collector.finish())
        }
    }
}

/// ECMA-402 `formatToParts` for compact notation reports the locale compact
/// affix (for example `M` / `million` / `億`) as a `compact` part. ICU4X's
/// `CompactDecimalFormatter` writes the whole compact pattern through
/// `Pattern::interpolate`, and `icu_pattern` does not annotate the affix
/// (`icu_decimal-2.4.0/src/compact_formatter.rs` `format_with_exponent`), so
/// the affix arrives here as an unannotated literal run. The affix is the
/// non-whitespace text of that run; any leading pattern whitespace (U+0020 or
/// U+00A0, e.g. de-DE " Mio." / en-US " million") stays a `literal` part.
/// CLDR compact patterns are single-placeholder suffix patterns, so there is
/// exactly one such affix run per formatted number.
fn split_compact_affix_parts(parts: Vec<NumberPart>) -> Vec<NumberPart> {
    let mut result = Vec::with_capacity(parts.len() + 1);
    for part in parts {
        if part.part_type != "literal" || part.value.is_empty() {
            result.push(part);
            continue;
        }
        let value = part.value;
        let affix_start = value
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(index, _)| index)
            .unwrap_or(value.len());
        let leading = &value[..affix_start];
        let affix = &value[affix_start..];
        if !leading.is_empty() {
            result.push(NumberPart {
                part_type: "literal",
                value: leading.to_owned(),
            });
        }
        if !affix.is_empty() {
            result.push(NumberPart {
                part_type: "compact",
                value: affix.to_owned(),
            });
        }
    }
    result
}

fn append_exponent_parts(parts: &mut Vec<NumberPart>, exponent: i16) {
    parts.push(NumberPart {
        part_type: "exponentSeparator",
        // ECMA-402 PartitionNumberPattern uses the locale's exponent
        // separator; the CLDR compact/scientific patterns for the shipped
        // locales spell it with an upper-case `E` (test262
        // NumberFormat/prototype/format/engineering-scientific-*.js pins
        // "345E-6", node v26.13.1 agrees), while ICU4X's DecimalFormatter has
        // no scientific notation of its own.
        value: "E".to_owned(),
    });
    if exponent < 0 {
        parts.push(NumberPart {
            part_type: "exponentMinusSign",
            value: "-".to_owned(),
        });
    }
    parts.push(NumberPart {
        part_type: "exponentInteger",
        value: exponent.unsigned_abs().to_string(),
    });
}

fn load_required<M>(request: DataRequest) -> Result<icu_provider::DataResponse<M>, IntlError>
where
    M: icu_provider::DataMarker,
    ExperimentalBaked: DataProvider<M>,
{
    match <ExperimentalBaked as DataProvider<M>>::load(&ExperimentalBaked, request) {
        Ok(response) => Ok(response),
        Err(error) => Err(IntlError::DataUnavailable(error.to_string())),
    }
}

fn load_optional<M>(
    request: DataRequest,
) -> Result<Option<icu_provider::DataResponse<M>>, IntlError>
where
    M: icu_provider::DataMarker,
    ExperimentalBaked: DataProvider<M>,
{
    match <ExperimentalBaked as DataProvider<M>>::load(&ExperimentalBaked, request) {
        Ok(response) => Ok(Some(response)),
        Err(error) if matches!(error.kind, DataErrorKind::IdentifierNotFound) => Ok(None),
        Err(error) => Err(IntlError::DataUnavailable(error.to_string())),
    }
}

fn data_locale(locale: &Locale) -> DataLocale {
    DataLocale::from(locale)
}

fn load_percent_essentials(
    locale: &Locale,
) -> Result<icu_provider::DataResponse<DecimalPercentV1>, IntlError> {
    let locale = data_locale(locale);
    load_required::<DecimalPercentV1>(DataRequest {
        id: DataIdentifierBorrowed::for_locale(&locale),
        ..Default::default()
    })
}

fn format_percent_pattern_parts(
    options: &NumberFormatOptions,
    action: SignAction,
    number_parts: Vec<NumberPart>,
) -> Result<Vec<NumberPart>, IntlError> {
    let locale = formatting_locale(options)?;
    let response = load_percent_essentials(&locale)?;
    let essentials = response.payload.get();
    let mut result = Vec::new();
    match action {
        SignAction::None => {
            for item in essentials.unsigned_pattern.iter() {
                match item {
                    PatternItem::Literal(text) => push_percent_literal(&mut result, text),
                    PatternItem::Placeholder(SinglePlaceholderKey::Singleton) => {
                        result.extend(number_parts.iter().cloned());
                    }
                }
            }
        }
        SignAction::Minus | SignAction::Plus => {
            let sign_text: &str = match action {
                SignAction::Minus => essentials.minus_sign.as_ref(),
                SignAction::Plus => essentials.plus_sign.as_ref(),
                SignAction::None => "",
            };
            let sign_type = match action {
                SignAction::Minus => "minusSign",
                _ => "plusSign",
            };
            for item in essentials.signed_pattern.iter() {
                match item {
                    PatternItem::Literal(text) => push_percent_literal(&mut result, text),
                    PatternItem::Placeholder(DoublePlaceholderKey::Place0) => {
                        result.extend(number_parts.iter().cloned());
                    }
                    PatternItem::Placeholder(DoublePlaceholderKey::Place1) => {
                        result.push(NumberPart {
                            part_type: sign_type,
                            value: sign_text.to_owned(),
                        });
                    }
                }
            }
        }
    }
    Ok(result)
}

fn push_percent_literal(result: &mut Vec<NumberPart>, text: &str) {
    let mut literal = String::new();
    for ch in text.chars() {
        if matches!(ch, '%' | '٪' | '％') {
            if !literal.is_empty() {
                result.push(NumberPart {
                    part_type: "literal",
                    value: std::mem::take(&mut literal),
                });
            }
            result.push(NumberPart {
                part_type: "percentSign",
                value: ch.to_string(),
            });
        } else {
            literal.push(ch);
        }
    }
    if !literal.is_empty() {
        result.push(NumberPart {
            part_type: "literal",
            value: literal,
        });
    }
}

fn format_currency_pattern_parts(
    options: &NumberFormatOptions,
    action: SignAction,
    plural_value: &Decimal,
    number_parts: Vec<NumberPart>,
) -> Result<Vec<NumberPart>, IntlError> {
    let code = options.currency.as_deref().ok_or_else(|| {
        IntlError::MissingOption("currency style requires a currency code".into())
    })?;
    validate_currency_code(code)?;
    let currency = currency_type(code)?;
    let locale = formatting_locale(options)?;
    let locale_data = data_locale(&locale);
    let accounting = options.currency_sign == CurrencySign::Accounting
        && options.sign_display != SignDisplay::Never;
    let iso_code = currency.iso_code();
    let iso_string = iso_code.as_str();
    let plural_rules = PluralRules::try_new((&locale).into(), PluralRulesOptions::default())
        .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
    let operands = PluralOperands::from(plural_value);
    let mut result = Vec::new();
    if options.currency_display == CurrencyDisplay::Name {
        let attributes = DataMarkerAttributes::try_from_str(iso_string)
            .map_err(|_| IntlError::InvalidValue("currency marker attributes".into()))?;
        let extended = load_optional::<CurrencyExtendedDataV1>(DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, &locale_data),
            ..Default::default()
        })?;
        let patterns_response = load_required::<CurrencyPatternsDataV1>(DataRequest {
            id: DataIdentifierBorrowed::for_locale(&locale_data),
            ..Default::default()
        })?;
        let patterns = patterns_response.payload.get();
        let pattern = patterns.get(operands, &plural_rules);
        let currency_text = match &extended {
            Some(response) => response
                .payload
                .get()
                .get(operands, &plural_rules)
                .to_owned(),
            None => iso_string.to_owned(),
        };
        push_currency_pattern(&mut result, pattern, &number_parts, &currency_text);
        apply_currency_sign_wrapper(options, action, &mut result)?;
        return Ok(result);
    }
    let mut currency_text = iso_string.to_owned();
    let mut starts_with_letter = true;
    let mut ends_with_letter = true;
    let mut no_currency_patterns: Option<icu_provider::DataResponse<CurrencyPatternsNoCurrencyV1>> =
        None;
    if matches!(
        options.currency_display,
        CurrencyDisplay::Symbol | CurrencyDisplay::NarrowSymbol
    ) {
        let width = if options.currency_display == CurrencyDisplay::NarrowSymbol {
            CurrencySymbolWidth::Narrow
        } else {
            CurrencySymbolWidth::Short
        };
        let attr_string = if width == CurrencySymbolWidth::Narrow {
            format!("{iso_string}n")
        } else {
            iso_string.to_owned()
        };
        let attributes = DataMarkerAttributes::try_from_str(&attr_string)
            .map_err(|_| IntlError::InvalidValue("currency symbol attributes".into()))?;
        let symbol_response = load_optional::<CurrencySymbolsV1>(DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, &locale_data),
            ..Default::default()
        })?;
        if let Some(response) = symbol_response {
            let symbol = response.payload.get();
            if symbol.as_str().is_empty() {
                no_currency_patterns = Some(load_required::<CurrencyPatternsNoCurrencyV1>(
                    DataRequest {
                        id: DataIdentifierBorrowed::for_locale(&locale_data),
                        ..Default::default()
                    },
                )?);
            } else {
                currency_text = symbol.as_str().to_owned();
                starts_with_letter = symbol.starts_with_letter();
                ends_with_letter = symbol.ends_with_letter();
            }
        }
    }
    if let Some(no_currency) = no_currency_patterns {
        let patterns = no_currency.payload.get();
        let positive = if accounting {
            patterns.get_positive_accounting()
        } else {
            patterns.get_positive()
        };
        let negative = if accounting {
            patterns.get_negative_accounting()
        } else {
            patterns.get_negative()
        };
        let wrap = push_currency_signed_pattern(
            &mut result,
            action,
            positive,
            negative,
            &number_parts,
            "",
        );
        if wrap {
            apply_currency_sign_wrapper(options, action, &mut result)?;
        }
        return Ok(result);
    }
    let essentials_response = load_required::<CurrencyEssentialsV1>(DataRequest {
        id: DataIdentifierBorrowed::for_locale(&locale_data),
        ..Default::default()
    })?;
    let essentials = essentials_response.payload.get();
    let positive = if accounting {
        essentials.get_positive_accounting(starts_with_letter, ends_with_letter)
    } else {
        essentials.get_positive(starts_with_letter, ends_with_letter)
    };
    let negative = if accounting {
        essentials.get_negative_accounting(starts_with_letter, ends_with_letter)
    } else {
        essentials.get_negative(starts_with_letter, ends_with_letter)
    };
    let wrap = push_currency_signed_pattern(
        &mut result,
        action,
        positive,
        negative,
        &number_parts,
        &currency_text,
    );
    if wrap {
        apply_currency_sign_wrapper(options, action, &mut result)?;
    }
    Ok(result)
}

/// Pushes the currency pattern for `action` into `result`, following the CLDR
/// negative subpattern for negative values, and returns whether the localized
/// sign still has to be wrapped around the positive pattern.
///
/// ICU4C places an explicit plus sign (`signDisplay: "always"` /
/// `"exceptZero"`) at the sign token position of the negative subpattern
/// (node v26.13.1: `nl` standard `¤ NBSP -N` renders `€ NBSP +3,00`, so the
/// plus sign follows the currency symbol; `en-US` `-$3.00` renders `+$3.00`).
/// When the negative subpattern carries a minus token, the localized plus sign
/// is substituted for it; when the negative pattern is absent or encodes the
/// negative without a sign token (accounting parentheses), the positive
/// pattern is used and the caller wraps the plus sign around it.
fn push_currency_signed_pattern(
    result: &mut Vec<NumberPart>,
    action: SignAction,
    positive: &icu::pattern::DoublePlaceholderPattern,
    negative: Option<&icu::pattern::DoublePlaceholderPattern>,
    number_parts: &[NumberPart],
    currency_text: &str,
) -> bool {
    match action {
        SignAction::None => {
            push_currency_pattern(result, positive, number_parts, currency_text);
            false
        }
        SignAction::Minus => match negative {
            Some(pattern) => {
                push_currency_pattern(result, pattern, number_parts, currency_text);
                false
            }
            None => {
                push_currency_pattern(result, positive, number_parts, currency_text);
                true
            }
        },
        SignAction::Plus => {
            if let Some(pattern) = negative {
                let mut candidate = Vec::new();
                push_currency_pattern(&mut candidate, pattern, number_parts, currency_text);
                if let Some(sign) = candidate
                    .iter_mut()
                    .find(|part| part.part_type == "minusSign")
                {
                    sign.part_type = "plusSign";
                    sign.value = "+".to_owned();
                    result.extend(candidate);
                    return false;
                }
            }
            push_currency_pattern(result, positive, number_parts, currency_text);
            true
        }
    }
}

fn push_currency_pattern(
    result: &mut Vec<NumberPart>,
    pattern: &icu::pattern::DoublePlaceholderPattern,
    number_parts: &[NumberPart],
    currency_text: &str,
) {
    for item in pattern.iter() {
        match item {
            PatternItem::Literal(text) => push_currency_literal(result, text),
            PatternItem::Placeholder(DoublePlaceholderKey::Place0) => {
                result.extend(number_parts.iter().cloned());
            }
            PatternItem::Placeholder(DoublePlaceholderKey::Place1) => {
                if !currency_text.is_empty() {
                    result.push(NumberPart {
                        part_type: "currency",
                        value: currency_text.to_owned(),
                    });
                }
            }
        }
    }
}

fn push_currency_literal(result: &mut Vec<NumberPart>, text: &str) {
    let mut literal = String::new();
    for ch in text.chars() {
        if ch == '-' || ch == '−' {
            if !literal.is_empty() {
                result.push(NumberPart {
                    part_type: "literal",
                    value: std::mem::take(&mut literal),
                });
            }
            result.push(NumberPart {
                part_type: "minusSign",
                value: ch.to_string(),
            });
        } else if ch == '+' {
            if !literal.is_empty() {
                result.push(NumberPart {
                    part_type: "literal",
                    value: std::mem::take(&mut literal),
                });
            }
            result.push(NumberPart {
                part_type: "plusSign",
                value: "+".to_owned(),
            });
        } else {
            literal.push(ch);
        }
    }
    if !literal.is_empty() {
        result.push(NumberPart {
            part_type: "literal",
            value: literal,
        });
    }
}

fn sign_affixes_for_action(
    options: &NumberFormatOptions,
    action: SignAction,
) -> Result<(String, String), IntlError> {
    let sign = match action {
        SignAction::Minus => Sign::Negative,
        SignAction::Plus => Sign::Positive,
        SignAction::None => return Ok((String::new(), String::new())),
    };
    let formatter = decimal_formatter_for(options)?;
    let probe = Decimal::from(1i32).with_sign(sign);
    let mut collector = NumberPartCollector::default();
    formatter
        .format(&probe)
        .write_to_parts(&mut collector)
        .map_err(|_| IntlError::InvalidValue("sign probe write failed".into()))?;
    let parts = collector.finish();
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut seen_digit = false;
    for part in parts {
        let is_sign = part.part_type == "minusSign" || part.part_type == "plusSign";
        if is_sign && !seen_digit {
            prefix.push_str(&part.value);
        } else if is_sign {
            suffix.push_str(&part.value);
        } else {
            seen_digit = true;
        }
    }
    Ok((prefix, suffix))
}

fn apply_sign_wrapper(
    view: &mut Vec<NumberPart>,
    options: &NumberFormatOptions,
    action: SignAction,
) -> Result<(), IntlError> {
    if action == SignAction::None {
        return Ok(());
    }
    let (prefix, suffix) = sign_affixes_for_action(options, action)?;
    let part_type = match action {
        SignAction::Minus => "minusSign",
        SignAction::Plus => "plusSign",
        SignAction::None => "literal",
    };
    if !prefix.is_empty() {
        view.insert(
            0,
            NumberPart {
                part_type,
                value: prefix,
            },
        );
    }
    if !suffix.is_empty() {
        view.push(NumberPart {
            part_type,
            value: suffix,
        });
    }
    Ok(())
}

fn apply_currency_sign_wrapper(
    options: &NumberFormatOptions,
    action: SignAction,
    view: &mut Vec<NumberPart>,
) -> Result<(), IntlError> {
    apply_sign_wrapper(view, options, action)
}

fn sign_prefixed_parts(
    options: &NumberFormatOptions,
    action: SignAction,
) -> Result<Vec<NumberPart>, IntlError> {
    if action == SignAction::None {
        return Ok(Vec::new());
    }
    let (prefix, _) = sign_affixes_for_action(options, action)?;
    if prefix.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![NumberPart {
        part_type: match action {
            SignAction::Minus => "minusSign",
            SignAction::Plus => "plusSign",
            SignAction::None => "literal",
        },
        value: prefix,
    }])
}

fn append_sign_suffix_parts(
    options: &NumberFormatOptions,
    action: SignAction,
    parts: &mut Vec<NumberPart>,
) -> Result<(), IntlError> {
    if action == SignAction::None {
        return Ok(());
    }
    let (_, suffix) = sign_affixes_for_action(options, action)?;
    if !suffix.is_empty() {
        parts.push(NumberPart {
            part_type: match action {
                SignAction::Minus => "minusSign",
                SignAction::Plus => "plusSign",
                SignAction::None => "literal",
            },
            value: suffix,
        });
    }
    Ok(())
}

fn build_currency(
    locale: &Locale,
    options: &NumberFormatOptions,
) -> Result<CurrencyFormatter<DecimalFormatter>, IntlError> {
    let code = options.currency.as_deref().ok_or_else(|| {
        IntlError::MissingOption("currency style requires a currency code".into())
    })?;
    validate_currency_code(code)?;
    let currency_code = currency_type(code)?;
    let prefs = locale.into();
    let usage = match options.currency_sign {
        CurrencySign::Standard => CurrencyUsage::Standard,
        CurrencySign::Accounting => CurrencyUsage::Accounting,
    };
    let currency_options = CurrencyFormatterOptions::from(usage);
    match options.currency_display {
        CurrencyDisplay::Symbol | CurrencyDisplay::NarrowSymbol => {
            if options.currency_display == CurrencyDisplay::NarrowSymbol {
                CurrencyFormatter::try_new_symbol_narrow(prefs, currency_code, currency_options)
            } else {
                CurrencyFormatter::try_new_symbol(prefs, currency_code, currency_options)
            }
        }
        CurrencyDisplay::Code => {
            CurrencyFormatter::try_new_code(prefs, currency_code, currency_options)
        }
        CurrencyDisplay::Name => CurrencyFormatter::try_new_name(prefs, currency_code),
    }
    .map_err(|e| IntlError::DataUnavailable(e.to_string()))
}

/// The locale approximate-number sign for `formatRange` / `formatRangeToParts`
/// (ECMA-402 `FormatApproximately`).
///
/// Data source: CLDR 49 `symbols-numberSystem-latn.approximatelySign`, read
/// through ICU4X's `DecimalPercentV1` compiled data (generated from the same
/// CLDR 49 tree by ICU4X datagen) with ICU4X's own locale fallback chain
/// (`LocaleFallbacker` inside the baked provider; e.g. `nb` -> `no` parent
/// override -> `ca.`, `bs-Cyrl` -> `und` -> `~`, `fr-CA` -> `≈`).
///
/// Numbering system: CLDR 49 `common/main/root.xml` defines an explicit
/// `approximatelySign` (`~`) for `arab` and `arabext`; every other numbering
/// system is an alias of the locale's `latn` symbols. Every explicit non-latn
/// `symbols` block in the CLDR 49 locale trees carries the same value as that
/// locale's `latn` block (all `~`), so the locale's `latn` value applies to
/// every numbering system except `arab`/`arabext`, whose root value is `~`.
fn approximately_sign(options: &NumberFormatOptions) -> Result<String, IntlError> {
    if matches!(options.numbering_system.as_str(), "arab" | "arabext") {
        return Ok("~".to_owned());
    }
    let locale = formatting_locale(options)?;
    let response = load_percent_essentials(&locale)?;
    Ok(response
        .payload
        .get()
        .approximately_sign
        .as_ref()
        .to_owned())
}

/// Looks up one CLDR special-number symbol (`nan` or `infinity`) for
/// `NumberFormat`. CLDR 49 has 657 locales and 778 `(locale, number system)`
/// symbol blocks; the `latn` block is present for every locale and is the
/// per-locale fallback when a requested numbering system has no explicit
/// symbols block (node v26.13.1: `zh-Hant-u-nu-deva` renders `非數值`,
/// `dz-u-nu-deva` renders `NaN`). Missing locales fall back through the ICU4X
/// locale chain (e.g. `zh-TW` -> `zh-Hant` -> `非數值`) down to `und`.
fn special_symbol(options: &NumberFormatOptions, nan: bool) -> Result<&'static str, IntlError> {
    let locale = formatting_locale(options)?;
    let fallbacker = LocaleFallbacker::new();
    let mut iterator = fallbacker
        .for_config(Default::default())
        .fallback_for(DataLocale::from(&locale));
    loop {
        let (tag, unknown) = {
            let current = iterator.get();
            (current.to_string(), current.is_unknown())
        };
        if let Some(symbol) = special_symbol_for(&tag, &options.numbering_system, nan)
            .or_else(|| special_symbol_for(&tag, "latn", nan))
        {
            return Ok(symbol);
        }
        if unknown {
            return Err(IntlError::DataUnavailable(format!(
                "missing CLDR special symbol for locale `{}`",
                options.locale
            )));
        }
        iterator.step();
    }
}

fn special_symbol_for(locale: &str, numbering_system: &str, nan: bool) -> Option<&'static str> {
    let row = CLDR_SPECIAL_SYMBOLS
        .binary_search_by(|row| {
            row.locale
                .cmp(locale)
                .then_with(|| row.numbering_system.cmp(numbering_system))
        })
        .ok()
        .and_then(|index| CLDR_SPECIAL_SYMBOLS.get(index))?;
    Some(if nan { row.nan } else { row.infinity })
}

/// Resolves the CLDR `range` pattern infix literal for a resolved locale tag.
///
/// The data source is generated from all 657 CLDR 49
/// `miscPatterns-numberSystem-latn.range` entries (every pattern is
/// `{0}<infix>{1}` and every non-latn range entry equals latn). Lookup walks
/// the ICU4X locale fallback chain (`zh-TW` -> `zh-Hant`, `fr-CA` -> `fr`,
/// `en-US` -> `en`, ...) until a CLDR locale directory matches; the tag is the
/// ECMA-402 resolved locale, parsed to drop Unicode extensions (`-u-nu-...`).
fn cldr_range_infix(locale_tag: &str) -> &'static str {
    let Ok(locale) = Locale::try_from_str(locale_tag) else {
        return "–";
    };
    let fallbacker = LocaleFallbacker::new();
    let mut iterator = fallbacker
        .for_config(Default::default())
        .fallback_for(DataLocale::from(&locale));
    loop {
        let (tag, unknown) = {
            let current = iterator.get();
            (current.to_string(), current.is_unknown())
        };
        if let Some(infix) = range_infix_for(&tag) {
            return infix;
        }
        if unknown {
            return "–";
        }
        iterator.step();
    }
}

fn range_infix_for(locale: &str) -> Option<&'static str> {
    CLDR_RANGE_INFIXES
        .binary_search_by(|row| row.locale.cmp(locale))
        .ok()
        .and_then(|index| CLDR_RANGE_INFIXES.get(index))
        .map(|row| row.infix)
}

/// The CLDR range separator for the formatted values.
///
/// The native range pattern is `{0}<infix>{1}`. The ` – ` spacing for
/// currency/percent/unit ranges is not part of the CLDR template: it comes
/// from ICU4C's separation heuristic in `NumberRangeFormatterImpl.formatRange`
/// (`SPACING HEURISTIC`: insert one ASCII space on each side of the infix when
/// a modifier that is not collapsed contributes a non-empty affix on the
/// first endpoint and the infix edge is not already whitespace; it is
/// deliberately data-independent per ICU4J's TODO "Use a data-driven heuristic
/// like currency spacing?"). The host reproduces that rule from the start
/// endpoint's remaining (non-collapsed) affix parts: when the start parts
/// still carry an affix, the infix is padded unless it already contains
/// whitespace.
fn range_separator_for_parts(options: &NumberFormatOptions, start_parts: &[NumberPart]) -> String {
    let infix = cldr_range_infix(&options.locale);
    let start_affix = has_affix(start_parts);
    if start_affix && infix.chars().all(|ch| !ch.is_whitespace()) {
        format!(" {infix} ")
    } else {
        infix.to_owned()
    }
}

/// Whether the endpoint parts carry a non-numeric affix (sign, currency,
/// percent, unit, compact suffix, exponent or grouping literal) around the
/// numeric core.
fn has_affix(parts: &[NumberPart]) -> bool {
    parts.iter().any(|part| {
        !matches!(
            part.part_type,
            "integer" | "group" | "decimal" | "fraction" | "nan" | "infinity"
        )
    })
}

/// Whether `part` is part of the numeric core (digits, decimal mark,
/// grouping) or the NaN/Infinity symbol. Exponent parts are also fixed per
/// endpoint (ICU4X scientific/engineering inner modifier never collapses), so
/// they belong to the non-collapsible span but still count as an affix for the
/// range separator's spacing heuristic.
fn is_core_part(part: &NumberPart) -> bool {
    matches!(
        part.part_type,
        "integer"
            | "group"
            | "decimal"
            | "fraction"
            | "nan"
            | "infinity"
            | "exponentSeparator"
            | "exponentMinusSign"
            | "exponentInteger"
    )
}

/// The span of the numeric core inside `parts` (first numeric part through
/// the last core part). Affixes before/after this span are the range
/// collapsible modifiers.
fn numeric_core_span(parts: &[NumberPart]) -> Option<(usize, usize)> {
    let start = parts.iter().position(is_numeric_part)?;
    let end = parts.iter().rposition(is_core_part)?;
    Some((start, end))
}

fn is_numeric_part(part: &NumberPart) -> bool {
    matches!(part.part_type, "integer" | "fraction" | "nan" | "infinity")
}

/// Index of the first sign part (`minusSign`/`plusSign`) in `parts`.
fn first_sign_index(parts: &[NumberPart]) -> Option<usize> {
    parts
        .iter()
        .position(|part| matches!(part.part_type, "minusSign" | "plusSign"))
}

fn parts_equal(left: &[NumberPart], right: &[NumberPart]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.part_type == b.part_type && a.value == b.value)
}

fn affix_codepoint_count(parts: &[NumberPart]) -> usize {
    parts
        .iter()
        .map(|part| part.value.chars().count())
        .sum::<usize>()
}

fn is_sign_part(part: &NumberPart) -> bool {
    matches!(part.part_type, "minusSign" | "plusSign")
}

/// Collapses the repeated affixes of a range across its endpoints.
///
/// ECMA-402 `CollapseNumberRange` is implementation-defined; the host follows
/// ICU4C's `NumberRangeFormatter` AUTO collapse behavior pinned by node
/// v26.13.1:
/// - unit-style outer affixes (CLDR unit pattern prefix/suffix) always
///   collapse onto `shared` (the surrounding sign modifier stays per endpoint);
/// - currency/percent/compact middle affixes collapse when both endpoints
///   carry identical affixes whose combined code-point count exceeds one
///   (ICU's AUTO heuristic: `$` alone stays, `+$`, `€ `, `%`+space, `million`
///   collapse); scientific exponents are part of the inner modifier / fixed
///   per endpoint and never collapse;
/// - long currency names (`currencyDisplay: "name"`) are the outer modifier
///   and collapse onto `shared` independently of the sign modifier, which
///   stays per endpoint (node `+3.00 – +5.00 US dollars`).
///
/// Returns `None` when there is nothing to collapse.
struct CollapsedRange {
    shared_prefix: Vec<NumberPart>,
    start_parts: Vec<NumberPart>,
    separator: String,
    end_parts: Vec<NumberPart>,
    shared_suffix: Vec<NumberPart>,
}

fn collapse_range_affixes(
    options: &NumberFormatOptions,
    start_parts: &[NumberPart],
    end_parts: &[NumberPart],
) -> Option<CollapsedRange> {
    let (start_core_start, start_core_end) = numeric_core_span(start_parts)?;
    let (end_core_start, end_core_end) = numeric_core_span(end_parts)?;
    let start_prefix = &start_parts[..start_core_start];
    let end_prefix = &end_parts[..end_core_start];
    let start_suffix = &start_parts[start_core_end + 1..];
    let end_suffix = &end_parts[end_core_end + 1..];
    let start_core = start_parts[start_core_start..=start_core_end].to_vec();
    let end_core = end_parts[end_core_start..=end_core_end].to_vec();

    if options.style == NumberFormatStyle::Unit {
        // Unit-style outer affixes: collapse the leading unit segments (before
        // any sign) and the trailing unit segments when both endpoints carry
        // the same unit affix. Sign modifiers remain per endpoint.
        let split_prefix = |prefix: &[NumberPart]| -> (Vec<NumberPart>, Vec<NumberPart>) {
            let sign_index = prefix.iter().position(is_sign_part).unwrap_or(prefix.len());
            (prefix[..sign_index].to_vec(), prefix[sign_index..].to_vec())
        };
        let (start_unit_prefix, start_sign_prefix) = split_prefix(start_prefix);
        let (end_unit_prefix, end_sign_prefix) = split_prefix(end_prefix);
        let unit_prefix_collapses = !start_unit_prefix.is_empty()
            && start_unit_prefix
                .iter()
                .any(|part| part.part_type == "unit")
            && parts_equal(&start_unit_prefix, &end_unit_prefix);
        let unit_suffix_collapses = !start_suffix.is_empty()
            && start_suffix.iter().any(|part| part.part_type == "unit")
            && parts_equal(start_suffix, end_suffix);
        if !unit_prefix_collapses && !unit_suffix_collapses {
            return None;
        }
        let shared_prefix = if unit_prefix_collapses {
            start_unit_prefix
        } else {
            Vec::new()
        };
        let shared_suffix = if unit_suffix_collapses {
            start_suffix.to_vec()
        } else {
            Vec::new()
        };
        let start_remaining_prefix = if unit_prefix_collapses {
            start_sign_prefix
        } else {
            start_prefix.to_vec()
        };
        let end_remaining_prefix = if unit_prefix_collapses {
            end_sign_prefix
        } else {
            end_prefix.to_vec()
        };
        let start_remaining_suffix = if unit_suffix_collapses {
            Vec::new()
        } else {
            start_suffix.to_vec()
        };
        let end_remaining_suffix = if unit_suffix_collapses {
            Vec::new()
        } else {
            end_suffix.to_vec()
        };
        let mut start_remaining = start_remaining_prefix;
        start_remaining.extend(start_core);
        start_remaining.extend(start_remaining_suffix);
        let mut end_remaining = end_remaining_prefix;
        end_remaining.extend(end_core);
        end_remaining.extend(end_remaining_suffix);
        let separator = range_separator_for_parts(options, &start_remaining);
        return Some(CollapsedRange {
            shared_prefix,
            start_parts: start_remaining,
            separator,
            end_parts: end_remaining,
            shared_suffix,
        });
    }

    let middle_style = options.style == NumberFormatStyle::Currency
        || options.style == NumberFormatStyle::Percent
        || matches!(
            options.notation,
            NumberNotation::CompactShort | NumberNotation::CompactLong
        );
    if !middle_style {
        return None;
    }
    let is_long_currency_name = options.style == NumberFormatStyle::Currency
        && options.currency_display == CurrencyDisplay::Name;
    if is_long_currency_name {
        // Outer currency-name modifier collapses onto shared regardless of the
        // per-endpoint sign modifier; the sign stays on each endpoint. The
        // name can sit in the prefix (si/to/blo patterns `{1}{0}`/`{1} {0}`)
        // or the suffix (en/de/fr patterns `{0} {1}`).
        let prefix_has_currency = start_prefix.iter().any(|part| part.part_type == "currency");
        let suffix_has_currency = start_suffix.iter().any(|part| part.part_type == "currency");
        if prefix_has_currency {
            // Prefix name: the currency segment precedes any sign part.
            let split = |prefix: &[NumberPart]| -> (Vec<NumberPart>, Vec<NumberPart>) {
                let sign_index = prefix.iter().position(is_sign_part).unwrap_or(prefix.len());
                (prefix[..sign_index].to_vec(), prefix[sign_index..].to_vec())
            };
            let (start_name, start_sign) = split(start_prefix);
            let (end_name, end_sign) = split(end_prefix);
            if start_name.iter().any(|part| part.part_type == "currency")
                && parts_equal(&start_name, &end_name)
            {
                let mut start_remaining = start_sign;
                start_remaining.extend(start_core.clone());
                start_remaining.extend(start_suffix.to_vec());
                let mut end_remaining = end_sign;
                end_remaining.extend(end_core.clone());
                end_remaining.extend(end_suffix.to_vec());
                let separator = range_separator_for_parts(options, &start_remaining);
                return Some(CollapsedRange {
                    shared_prefix: start_name,
                    start_parts: start_remaining,
                    separator,
                    end_parts: end_remaining,
                    shared_suffix: Vec::new(),
                });
            }
            return None;
        }
        if suffix_has_currency && parts_equal(start_suffix, end_suffix) {
            let mut start_remaining = start_prefix.to_vec();
            start_remaining.extend(start_core);
            let mut end_remaining = end_prefix.to_vec();
            end_remaining.extend(end_core);
            let separator = range_separator_for_parts(options, &start_remaining);
            return Some(CollapsedRange {
                shared_prefix: Vec::new(),
                start_parts: start_remaining,
                separator,
                end_parts: end_remaining,
                shared_suffix: start_suffix.to_vec(),
            });
        }
        if !prefix_has_currency && !suffix_has_currency {
            return None;
        }
    }
    let prefixes_equal = parts_equal(start_prefix, end_prefix);
    let suffixes_equal = parts_equal(start_suffix, end_suffix);
    let combined_count = affix_codepoint_count(start_prefix) + affix_codepoint_count(start_suffix);
    if !prefixes_equal || !suffixes_equal || combined_count <= 1 {
        return None;
    }
    let shared_prefix = start_prefix.to_vec();
    let shared_suffix = start_suffix.to_vec();
    let separator = range_separator_for_parts(options, &start_core);
    Some(CollapsedRange {
        shared_prefix,
        start_parts: start_core,
        separator,
        end_parts: end_core,
        shared_suffix,
    })
}

/// Appends `parts` as `formatRangeToParts` entries carrying `source`.
fn push_range_parts(result: &mut Vec<NumberRangePart>, parts: &[NumberPart], source: &'static str) {
    for part in parts {
        result.push(NumberRangePart {
            part_type: part.part_type.to_owned(),
            value: part.value.clone(),
            source: source.to_owned(),
        });
    }
}

fn unit_segment_part(segment: &UnitSegment) -> NumberPart {
    NumberPart {
        part_type: segment.part_type(),
        value: segment.text().to_owned(),
    }
}

#[derive(Default)]
struct NumberPartCollector {
    entries: Vec<NumberPart>,
    current: String,
    current_part: Option<&'static str>,
}

impl NumberPartCollector {
    fn flush(&mut self) {
        if !self.current.is_empty() {
            self.entries.push(NumberPart {
                part_type: self.current_part.unwrap_or("literal"),
                value: std::mem::take(&mut self.current),
            });
        }
    }

    fn finish(mut self) -> Vec<NumberPart> {
        self.flush();
        self.entries
    }
}

impl PartsWrite for NumberPartCollector {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut f: impl FnMut(&mut Self::SubPartsWrite) -> std::fmt::Result,
    ) -> std::fmt::Result {
        let previous = self.current_part;
        self.flush();
        self.current_part = Some(number_part_type(part));
        let result = f(self);
        self.flush();
        self.current_part = previous;
        result
    }
}

impl std::fmt::Write for NumberPartCollector {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.current.push_str(s);
        Ok(())
    }
}

fn number_part_type(part: Part) -> &'static str {
    match (part.category, part.value) {
        ("decimal", "integer") => "integer",
        ("decimal", "fraction") => "fraction",
        ("decimal", "group") => "group",
        ("decimal", "decimal") => "decimal",
        ("decimal", "minusSign") => "minusSign",
        ("decimal", "plusSign") => "plusSign",
        ("percent", "literal") => "literal",
        _ => "literal",
    }
}

/// Round a numeric value according to `options` for `Intl.PluralRules.prototype.select`.
pub(crate) fn round_decimal_for_plural(
    value: f64,
    options: &NumberFormatOptions,
) -> Result<Decimal, IntlError> {
    let text = plain_decimal_string(value);
    let decimal = Decimal::try_from_str(&text)
        .map_err(|_| IntlError::InvalidValue("plural operand out of range".into()))?;
    let fraction_digits = text
        .split_once('.')
        .map(|(_, fraction)| fraction.chars().count().min(u8::MAX as usize) as u8)
        .unwrap_or(0);
    round_numeric_to_decimal(&decimal, options, Some(fraction_digits), None)
}
