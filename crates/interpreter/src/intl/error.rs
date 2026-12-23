//! Error type for the Intl service module.
//!
//! Every operation that cannot be fulfilled by the ICU4X direct-use surface
//! returns [`IntlError::Unsupported`] with a typed [`UnsupportedReason`], never
//! panics or silently degrades. ECMA-402 `RangeError` conditions map to
//! [`IntlError::LocaleParse`] / [`IntlError::InvalidValue`] /
//! [`IntlError::DataUnavailable`]; a required-but-absent option (ECMA-402
//! `TypeError`, e.g. `style: "unit"` without `unit`) is
//! [`IntlError::MissingOption`].
//!
//! @trace REQ-PURE-015 @trace REQ-BAOJS-007
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntlError {
    /// The locale string could not be parsed.
    LocaleParse(String),
    /// The ICU4X data provider could not load data for the requested locale.
    DataUnavailable(String),
    /// The supplied numeric value is out of range for the operation.
    InvalidValue(String),
    /// A required option combination is absent (ECMA-402 `TypeError`, e.g.
    /// `style: "unit"` without a `unit` option).
    MissingOption(String),
    /// The requested feature is not part of the delivered ICU4X direct-use
    /// surface and is explicitly unsupported (no silent fallback).
    Unsupported(UnsupportedReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    DisplayNames,
    RelativeTimeFormat,
    ScientificNotation,
    EngineeringNotation,
    CurrencyFormat,
    UnitFormat,
    PercentFormat,
    SignDisplay,
    RoundingMode,
    RoundingIncrement,
    FractionDigitsRange,
    SignificantDigitsRange,
    Calendar,
    DateStyle,
    TimeStyle,
    FormatToParts,
    FormatRange,
    LocaleExtension(&'static str),
}

impl std::fmt::Display for IntlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocaleParse(s) => write!(f, "Locale parse error: {s}"),
            Self::DataUnavailable(s) => write!(f, "ICU4X data unavailable: {s}"),
            Self::InvalidValue(s) => write!(f, "Invalid value: {s}"),
            Self::MissingOption(s) => write!(f, "Missing required option: {s}"),
            Self::Unsupported(r) => write!(f, "Unsupported: {r:?}"),
        }
    }
}

impl std::error::Error for IntlError {}
