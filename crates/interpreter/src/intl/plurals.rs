//! PluralRules for the Intl service module, backed by ICU4X 2.4.x plus the
//! complete CLDR 49 plural-rule tables.
//!
//! Coverage against ECMA-402 (docs/icu4x-evaluation.md §4.3):
//! - **A (direct)**: plural category selection (cardinal/ordinal),
//!   `selectRange` via `PluralRulesWithRanges` (`icu_plurals/unstable`,
//!   enabled through the `icu` meta crate's `unstable` feature).
//! - **B (host-composed)**: ECMA-402 option resolution
//!   (`localeMatcher`/`type`/`notation`/`compactDisplay` + digit options),
//!   rounding-aware `select`/`selectRange`, and `resolvedOptions`.
//!
//! Rule data: ICU4X 2.4's compiled `plurals_cardinal_v1` payload omits 105 of
//! CLDR 49's 225 cardinal locales (including `gv`, whose unique
//! `one/two/few/many/other` rules are required by the pinned test262
//! `PluralRules/prototype/resolvedOptions/plural-categories-order.js`), and 67
//! of 109 ordinal locales. The generated CLDR 49 tables in
//! `number_plural_data.rs` cover every CLDR locale and rule set; this module
//! reconstructs ICU4X `PluralRulesData` through the public provider/AST APIs and
//! resolves locale fallback with the same ICU4X `LocaleFallbacker` chain the
//! baked provider uses. The plural range payload (`pluralRanges.json`)
//! continues to come from ICU4X's `PluralsRangesV1` compiled data.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-033 @trace REQ-BAOJS-039
use crate::intl::error::IntlError;
use crate::intl::number::{self, NumberFormatOptions, NumberNotation};
use icu::locale::Locale;
use icu::locale::fallback::LocaleFallbacker;
use icu::plurals::provider::rules::reference::ast as reference_ast;
use icu::plurals::provider::rules::runtime::ast as runtime_ast;
use icu::plurals::provider::{PluralRulesData, PluralsCardinalV1, PluralsOrdinalV1};
use icu::plurals::{
    PluralRules, PluralRulesOptions, PluralRulesPreferences, PluralRulesWithRanges,
};
use icu_provider::prelude::{
    DataError, DataErrorKind, DataLocale, DataMarker, DataPayload, DataProvider, DataRequest,
    DataResponse, DataResponseMetadata,
};

include!("number_plural_data.rs");
include!("number_plural_data_cardinal.rs");
include!("number_plural_data_ordinal.rs");

pub use icu::plurals::{PluralCategory, PluralRuleType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluralRuleKind {
    Cardinal,
    Ordinal,
}

/// A built `Intl.PluralRules`.
#[derive(Debug)]
pub struct IntlPluralRules {
    rules: PluralRules,
    ranges: PluralRulesWithRanges<PluralRules>,
    kind: PluralRuleKind,
    locale: String,
    options: NumberFormatOptions,
}

impl IntlPluralRules {
    pub fn new(locale_tag: &str, kind: PluralRuleKind) -> Result<Self, IntlError> {
        Self::new_with_options(locale_tag, kind, NumberFormatOptions::default())
    }

    pub(crate) fn new_with_options(
        locale_tag: &str,
        kind: PluralRuleKind,
        mut options: NumberFormatOptions,
    ) -> Result<Self, IntlError> {
        if options.locale.is_empty() {
            options.locale = locale_tag.to_owned();
        }
        number::normalize_digit_options(&mut options)?;
        let locale =
            Locale::try_from_str(locale_tag).map_err(|e| IntlError::LocaleParse(e.to_string()))?;
        let provider = CldrPluralProvider;
        let rules = build_plural_rules(&provider, &locale, kind)?;
        let prefs: PluralRulesPreferences = (&locale).into();
        let rules_options = PluralRulesOptions::default().with_type(match kind {
            PluralRuleKind::Cardinal => PluralRuleType::Cardinal,
            PluralRuleKind::Ordinal => PluralRuleType::Ordinal,
        });
        // Range formatting keeps ICU4X's compiled rules/ranges payload contract
        // (`PluralsRangesV1` has no full CLDR 49 coverage either); select and
        // pluralCategories use the complete CLDR 49 rules above.
        let ranges = PluralRulesWithRanges::try_new(prefs, rules_options)
            .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
        Ok(Self {
            rules,
            ranges,
            kind,
            locale: locale_tag.to_owned(),
            options,
        })
    }

    pub fn kind(&self) -> PluralRuleKind {
        self.kind
    }

    pub(crate) fn locale(&self) -> &str {
        &self.locale
    }

    pub(crate) fn options(&self) -> &NumberFormatOptions {
        &self.options
    }

    pub(crate) fn notation(&self) -> NumberNotation {
        self.options.notation
    }

    pub fn new_cardinal(locale_tag: &str) -> Result<Self, IntlError> {
        Self::new(locale_tag, PluralRuleKind::Cardinal)
    }

    pub fn new_ordinal(locale_tag: &str) -> Result<Self, IntlError> {
        Self::new(locale_tag, PluralRuleKind::Ordinal)
    }

    pub fn select(&self, value: &icu::decimal::input::Decimal) -> PluralCategory {
        self.rules.category_for(value)
    }

    pub fn select_usize(&self, value: usize) -> PluralCategory {
        self.rules.category_for(value)
    }

    /// ECMA-402 `select(n)` for a Number input: rounds with the resolved
    /// digit/rounding options, then selects the plural category. A
    /// non-finite value maps to `other` per `ResolvePlural`.
    ///
    /// `notation: "compact"` selects from the compact significand and its
    /// exponent (`PluralOperands::from_significand_and_exponent`, exposed by
    /// ICU4X as the operands of `FormattedUnsignedCompactDecimal`), which is
    /// how test262 `PluralRules/prototype/select/notation.js` gets
    /// `fr` compact `1.5e6 -> "many"` while standard notation stays `"other"`.
    pub fn select_f64(&self, value: f64) -> PluralCategory {
        if !value.is_finite() {
            return PluralCategory::Other;
        }
        if matches!(
            self.options.notation,
            NumberNotation::CompactShort | NumberNotation::CompactLong
        ) {
            return match number::compact_plural_significand(&self.options, value) {
                Ok((significand, exponent)) => {
                    let operands = icu::plurals::PluralOperands::from_significand_and_exponent(
                        &significand.absolute,
                        exponent,
                    );
                    self.rules.category_for(operands)
                }
                Err(_) => PluralCategory::Other,
            };
        }
        match number::round_decimal_for_plural(value, &self.options) {
            Ok(decimal) => self.rules.category_for(&decimal),
            Err(_) => PluralCategory::Other,
        }
    }

    pub fn select_str(&self, value: &str) -> Result<PluralCategory, IntlError> {
        let decimal = icu::decimal::input::Decimal::try_from_str(value)
            .map_err(|_| IntlError::InvalidValue(value.to_string()))?;
        Ok(self.rules.category_for(&decimal))
    }

    /// ECMA-402 `selectRange(start, end)`: the plural category of the range.
    /// NaN endpoints are a RangeError; infinities map to `other`.
    pub fn select_range(&self, start: f64, end: f64) -> Result<PluralCategory, IntlError> {
        if start.is_nan() || end.is_nan() {
            return Err(IntlError::InvalidValue(
                "plural range endpoint is NaN".into(),
            ));
        }
        if !start.is_finite() || !end.is_finite() {
            return Ok(PluralCategory::Other);
        }
        let start_decimal = number::round_decimal_for_plural(start, &self.options)?;
        let end_decimal = number::round_decimal_for_plural(end, &self.options)?;
        let start_operands = icu::plurals::PluralOperands::from(&start_decimal);
        let end_operands = icu::plurals::PluralOperands::from(&end_decimal);
        Ok(self.ranges.category_for_range(start_operands, end_operands))
    }

    /// The plural categories supported for this locale and rule type, in UTS
    /// 35 order (ECMA-402 `resolvedOptions().pluralCategories`).
    pub fn categories(&self) -> Vec<PluralCategory> {
        self.rules.categories().collect()
    }
}

/// Data provider reconstructing ICU4X `PluralRulesData` from the complete
/// CLDR 49 rules in `number_plural_data`.
struct CldrPluralProvider;

impl CldrPluralProvider {
    fn load_rules(
        kind: PluralRuleKind,
        locale: &DataLocale,
    ) -> Result<Option<(PluralRulesData<'static>, DataLocale)>, DataError> {
        let fallbacker = LocaleFallbacker::new();
        let mut iterator = fallbacker
            .for_config(Default::default())
            .fallback_for(*locale);
        loop {
            let (tag, unknown, matched_locale) = {
                let current = iterator.get();
                (current.to_string(), current.is_unknown(), current.clone())
            };
            if let Some(rule_set) = cldr_plural_rule_set(kind, &tag) {
                let data = build_plural_rules_data(rule_set)?;
                return Ok(Some((data, matched_locale)));
            }
            if unknown {
                return Ok(None);
            }
            iterator.step();
        }
    }
}

impl DataProvider<PluralsCardinalV1> for CldrPluralProvider {
    fn load(&self, req: DataRequest) -> Result<DataResponse<PluralsCardinalV1>, DataError> {
        match Self::load_rules(PluralRuleKind::Cardinal, req.id.locale)? {
            Some((data, locale)) => {
                let mut metadata = DataResponseMetadata::default();
                metadata.locale = Some(locale);
                Ok(DataResponse {
                    metadata,
                    payload: DataPayload::<PluralsCardinalV1>::from_owned(data),
                })
            }
            None => Err(DataErrorKind::IdentifierNotFound.with_req(PluralsCardinalV1::INFO, req)),
        }
    }
}

impl DataProvider<PluralsOrdinalV1> for CldrPluralProvider {
    fn load(&self, req: DataRequest) -> Result<DataResponse<PluralsOrdinalV1>, DataError> {
        match Self::load_rules(PluralRuleKind::Ordinal, req.id.locale)? {
            Some((data, locale)) => {
                let mut metadata = DataResponseMetadata::default();
                metadata.locale = Some(locale);
                Ok(DataResponse {
                    metadata,
                    payload: DataPayload::<PluralsOrdinalV1>::from_owned(data),
                })
            }
            None => Err(DataErrorKind::IdentifierNotFound.with_req(PluralsOrdinalV1::INFO, req)),
        }
    }
}

/// CLDR plural rule-set lookup from the generated table (ASCII locale order).
fn cldr_plural_rule_set(kind: PluralRuleKind, locale: &str) -> Option<&'static CldrPluralRuleSet> {
    let (locales, rule_sets) = match kind {
        PluralRuleKind::Cardinal => (CLDR_PLURAL_CARDINAL_LOCALES, CLDR_PLURAL_CARDINAL_RULE_SETS),
        PluralRuleKind::Ordinal => (CLDR_PLURAL_ORDINAL_LOCALES, CLDR_PLURAL_ORDINAL_RULE_SETS),
    };
    let index = locales
        .binary_search_by(|row| row.locale.cmp(locale))
        .ok()
        .and_then(|pos| locales.get(pos))
        .map(|row| usize::from(row.rule_set))?;
    rule_sets.get(index)
}

fn build_plural_rules_data(
    rule_set: &'static CldrPluralRuleSet,
) -> Result<PluralRulesData<'static>, DataError> {
    let mut data: PluralRulesData<'static> = PluralRulesData::default();
    for rule in rule_set.rules {
        let condition = build_reference_condition(rule.relations)?;
        let reference = reference_ast::Rule {
            condition,
            samples: None,
        };
        let runtime: runtime_ast::Rule<'static> = runtime_ast::Rule::try_from(&reference)
            .map_err(|_| DataError::custom("CLDR plural relation value out of range"))?;
        match rule.category {
            "zero" => data.zero = Some(runtime),
            "one" => data.one = Some(runtime),
            "two" => data.two = Some(runtime),
            "few" => data.few = Some(runtime),
            "many" => data.many = Some(runtime),
            "other" => {
                return Err(DataError::custom("CLDR other rule must have no condition"));
            }
            _ => return Err(DataError::custom("unknown CLDR plural category")),
        }
    }
    Ok(data)
}

fn build_reference_condition(
    relations: &'static [CldrPluralRelation],
) -> Result<reference_ast::Condition, DataError> {
    let mut groups: Vec<reference_ast::AndCondition> = Vec::new();
    for relation in relations {
        let operand = match relation.operand {
            b'n' => reference_ast::Operand::N,
            b'i' => reference_ast::Operand::I,
            b'v' => reference_ast::Operand::V,
            b'w' => reference_ast::Operand::W,
            b'f' => reference_ast::Operand::F,
            b't' => reference_ast::Operand::T,
            b'c' => reference_ast::Operand::C,
            b'e' => reference_ast::Operand::E,
            _ => return Err(DataError::custom("unknown CLDR plural operand")),
        };
        let range_list = reference_ast::RangeList(
            relation
                .ranges
                .iter()
                .map(|&(lo, hi)| {
                    if lo == hi {
                        reference_ast::RangeListItem::Value(reference_ast::Value(u64::from(lo)))
                    } else {
                        reference_ast::RangeListItem::Range(
                            reference_ast::Value(u64::from(lo))
                                ..=reference_ast::Value(u64::from(hi)),
                        )
                    }
                })
                .collect(),
        );
        let reference_relation = reference_ast::Relation {
            expression: reference_ast::Expression {
                operand,
                modulus: if relation.modulus == 0 {
                    None
                } else {
                    Some(reference_ast::Value(u64::from(relation.modulus)))
                },
            },
            operator: if relation.negated {
                reference_ast::Operator::NotEq
            } else {
                reference_ast::Operator::Eq
            },
            range_list,
        };
        if relation.connector == "or" || groups.is_empty() {
            groups.push(reference_ast::AndCondition(vec![reference_relation]));
        } else if relation.connector == "and" {
            if let Some(last) = groups.last_mut() {
                last.0.push(reference_relation);
            }
        } else {
            return Err(DataError::custom("unknown CLDR plural connector"));
        }
    }
    Ok(reference_ast::Condition(groups))
}

fn build_plural_rules(
    provider: &CldrPluralProvider,
    locale: &Locale,
    kind: PluralRuleKind,
) -> Result<PluralRules, IntlError> {
    let prefs: PluralRulesPreferences = locale.into();
    let result = match kind {
        PluralRuleKind::Cardinal => PluralRules::try_new_cardinal_unstable(provider, prefs),
        PluralRuleKind::Ordinal => PluralRules::try_new_ordinal_unstable(provider, prefs),
    };
    result.map_err(|e| IntlError::DataUnavailable(e.to_string()))
}
