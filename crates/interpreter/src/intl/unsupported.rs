//! Historical typed-reason taxonomy for the Intl service module.
//!
//! The surfaces originally registered here as unsupported are now delivered by
//! the service layer:
//! - `Intl.DisplayNames` — ICU4X `icu_experimental::displaynames::multi`
//!   formatters (language/region/script/variant) plus the CLDR 49 tables in
//!   `displaynames_data.rs` (currency/calendar/dateTimeField);
//! - `Intl.RelativeTimeFormat` — `icu_experimental::relativetime`;
//! - `Intl.NumberFormat` scientific/engineering notation — host composition
//!   over `fixed_decimal` + `DecimalFormatter` in `number.rs`;
//! - `Intl.NumberFormat` unit style — CLDR 49 unit-pattern tables in
//!   `units_data.rs` with ECMA-402 sanctioned identifiers in `units.rs`;
//! - `Intl.DateTimeFormat`/`Intl.NumberFormat`/`Intl.ListFormat`
//!   `formatToParts` — `writeable::Part` annotations plus host part
//!   collection;
//! - `Intl.DateTimeFormat.prototype.formatRange` — ICU4X range formatters and
//!   baked range-glue composition.
//!
//! [`UnsupportedApi`] and the matching [`UnsupportedReason`] variants remain
//! as a compatibility taxonomy consumed by the existing regression tests; no
//! service-layer code path returns these reasons for the delivered surfaces.
//! A surface that truly has no data-backed implementation still fails closed
//! through [`IntlError`] rather than fabricating a result.
//!
//! @trace REQ-PURE-015 @trace REQ-BAOJS-007
use crate::intl::error::{IntlError, UnsupportedReason};

/// The typed unsupported-reason taxonomy entries retained for compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedApi {
    DisplayNames,
    RelativeTimeFormat,
    ScientificNotation,
    EngineeringNotation,
    UnitStyle,
    FormatToParts,
    FormatRange,
}

impl UnsupportedApi {
    /// Construct the typed reason error for this taxonomy entry.
    pub fn error(self) -> IntlError {
        IntlError::Unsupported(match self {
            Self::DisplayNames => UnsupportedReason::DisplayNames,
            Self::RelativeTimeFormat => UnsupportedReason::RelativeTimeFormat,
            Self::ScientificNotation => UnsupportedReason::ScientificNotation,
            Self::EngineeringNotation => UnsupportedReason::EngineeringNotation,
            Self::UnitStyle => UnsupportedReason::UnitFormat,
            Self::FormatToParts => UnsupportedReason::FormatToParts,
            Self::FormatRange => UnsupportedReason::FormatRange,
        })
    }

    /// A short status note for this taxonomy entry.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::DisplayNames => {
                "historical taxonomy entry: Intl.DisplayNames is delivered via \
                 icu_experimental multi formatters and CLDR 49 display-name tables"
            }
            Self::RelativeTimeFormat => {
                "historical taxonomy entry: Intl.RelativeTimeFormat is delivered \
                 via icu_experimental::relativetime"
            }
            Self::ScientificNotation => {
                "historical taxonomy entry: scientific notation is host-composed \
                 over fixed_decimal and DecimalFormatter"
            }
            Self::EngineeringNotation => {
                "historical taxonomy entry: engineering notation is host-composed \
                 over fixed_decimal and DecimalFormatter"
            }
            Self::UnitStyle => {
                "historical taxonomy entry: unit style is delivered through the \
                 CLDR 49 unit-pattern tables with sanctioned unit identifiers"
            }
            Self::FormatToParts => {
                "historical taxonomy entry: formatToParts is delivered through \
                 writeable Part annotations and host part collection"
            }
            Self::FormatRange => {
                "historical taxonomy entry: formatRange is delivered through \
                 ICU4X range formatters and baked range-glue composition"
            }
        }
    }

    /// The error message for reporting: reason plus explanation.
    pub fn message(self) -> String {
        format!("{}: {}", self.error(), self.explanation())
    }
}
