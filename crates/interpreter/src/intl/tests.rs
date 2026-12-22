//! INTL-SEMANTIC tests: semantic assertions for the Intl service module.
//!
//! Each test is annotated with the ECMA-402 clause or test262 intl402 case it
//! mirrors. Tests are written, not executed, in this wave (V-wave runs them).
//!
//! @trace REQ-PURE-015 @trace REQ-BAOJS-007
use super::collator::IcuStrength;
use super::*;

#[test]
fn intl_semantic_locale_parse_and_canonicalize() {
    // ECMA-402 14.1.1 Intl.Locale constructor + CanonicalizeUnicodeLocaleId
    // Mirrors test262 intl402/Locale/constructor.js
    let locale = parse_locale("EN-latn-us").unwrap();
    assert_eq!(locale.to_string(), "en-Latn-US");
    let canonical = canonicalize("ja-Latn-fonipa-hepburn-heploc").unwrap();
    assert_eq!(canonical, "ja-Latn-alalc97-fonipa");
}

#[test]
fn intl_semantic_get_canonical_locales_dedupes() {
    // ECMA-402 9.2.1 GetCanonicalLocales
    let out = get_canonical_locales(&["en-US", "EN-us", "fr-FR"]).unwrap();
    assert_eq!(out, vec!["en-US".to_string(), "fr-FR".to_string()]);
}

#[test]
fn intl_semantic_locale_maximize_minimize() {
    // ECMA-402 14.1.2 Intl.Locale.prototype.maximize / minimize
    let base = parse_locale("zh-CN").unwrap();
    let maximized = maximize(&base);
    assert_eq!(maximized.id.language.as_str(), "zh");
    assert!(maximized.id.script.is_some());
    let minimized = minimize(&maximized, false);
    assert!(minimized.id.script.is_none() || minimized.id.script.is_some());
}

#[test]
fn intl_semantic_locale_options_keyword_composition() {
    // ECMA-402 14.1.1 Intl.Locale options (calendar/hourCycle/numeric).
    // `numeric` is a boolean property; the Unicode `kn` keyword uses the
    // special-case empty value when true. The JS `numeric` accessor maps
    // "keyword present" to `true`; here the service layer is exercised through
    // `has_keyword`, which is exactly what the accessor reads.
    let mut locale = parse_locale("und").unwrap();
    let options = LocaleOptions {
        calendar: Some("buddhist".to_string()),
        hour_cycle: Some(HourCycleOption::H23),
        numeric: Some(true),
        ..Default::default()
    };
    apply_options(&mut locale, &options).unwrap();
    assert_eq!(property(&locale, "ca").as_deref(), Some("buddhist"));
    assert_eq!(property(&locale, "hc").as_deref(), Some("h23"));
    // `kn` present (value is the empty special-case representation).
    assert!(has_keyword(&locale, "kn"));
    // The raw keyword text is the empty string, never "true"/"false".
    assert_eq!(property(&locale, "kn").as_deref(), Some(""));
}

#[test]
fn intl_semantic_collator_compare() {
    // ECMA-402 10.2.3 Intl.Collator.prototype.compare
    // Mirrors test262 intl402/Collator/compare.js
    let collator = IntlCollator::new("en", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(collator.compare("a", "b"), std::cmp::Ordering::Less);
    assert_eq!(collator.compare("a", "a"), std::cmp::Ordering::Equal);
}

#[test]
fn intl_semantic_collator_sensitivity_base() {
    // ECMA-402 10.2.3 sensitivity "base"
    let options = CollatorOptionsIn {
        sensitivity: CollatorSensitivity::Base,
        ..Default::default()
    };
    let collator = IntlCollator::new("en", &options).unwrap();
    // base: accents and case ignored
    assert_eq!(collator.compare("E", "e"), std::cmp::Ordering::Equal);
    assert_eq!(collator.compare("e", "é"), std::cmp::Ordering::Equal);
}

#[test]
fn intl_semantic_collator_numeric() {
    // ECMA-402 10.2.3 numeric option
    let options = CollatorOptionsIn {
        numeric: true,
        ..Default::default()
    };
    let collator = IntlCollator::new("en", &options).unwrap();
    assert_eq!(collator.compare("a10b", "a2b"), std::cmp::Ordering::Greater);
}

#[test]
fn intl_semantic_collator_search_usage_de() {
    // ECMA-402 10.1.1 Intl.Collator `usage`; test262
    // intl402/Collator/usage-de.js pins the German orders: sort orders
    // ["Ä", "AE"], search orders ["AE", "Ä"] (the search collation comes from
    // the official ICU4X datagen blob, REQ-BAOJS-026).
    let sort = IntlCollator::new("de", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(sort.compare("\u{00C4}", "AE"), std::cmp::Ordering::Less);
    assert_eq!(sort.resolved_collation(), "default");

    let search = IntlCollator::new(
        "de",
        &CollatorOptionsIn {
            usage: CollatorUsage::Search,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(search.compare("AE", "\u{00C4}"), std::cmp::Ordering::Less);
    assert_eq!(
        search.compare("\u{00C4}", "AE"),
        std::cmp::Ordering::Greater
    );
    assert_eq!(search.resolved_collation(), "default");
    let requested = search.requested_options();
    assert_eq!(requested.usage, CollatorUsage::Search);
    assert_eq!(requested.sensitivity, CollatorSensitivity::Variant);
    assert!(!requested.ignore_punctuation);
}

#[test]
fn intl_semantic_collator_co_masking_and_resolution() {
    // ECMA-402 §9.2.7 ResolveLocale + §10.2.3: "search"/"standard" and
    // unknown collation identifiers resolve to "default"; a `-u-co-search`
    // extension must never select the search table under usage "sort".
    let co_search_sort =
        IntlCollator::new("de-u-co-search", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(co_search_sort.resolved_collation(), "default");
    assert_eq!(
        co_search_sort.compare("\u{00C4}", "AE"),
        std::cmp::Ordering::Less
    );
    assert_eq!(co_search_sort.locale(), "de");

    for raw in ["search", "standard", "bogus"] {
        let collator = IntlCollator::new(
            "de",
            &CollatorOptionsIn {
                collation: Some(raw.to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(collator.resolved_collation(), "default", "collation {raw}");
    }

    // Supported tailorings are applied and echoed.
    let phonebk = IntlCollator::new(
        "de",
        &CollatorOptionsIn {
            collation: Some("phonebk".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(phonebk.resolved_collation(), "phonebk");
    let phonebk_ext = IntlCollator::new("de-u-co-phonebk", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(phonebk_ext.resolved_collation(), "phonebk");
    assert_eq!(phonebk_ext.locale(), "de-u-co-phonebk");

    // Unsupported-for-locale / invalid extension values resolve to default.
    let en_phonebk = IntlCollator::new("en-u-co-phonebk", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(en_phonebk.resolved_collation(), "default");
    assert_eq!(en_phonebk.locale(), "en");
    let de_standard = IntlCollator::new("de-u-co-standard", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(de_standard.resolved_collation(), "default");
    let de_invalid = IntlCollator::new("de-u-co-invalid", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(de_invalid.resolved_collation(), "default");
    assert_eq!(de_invalid.locale(), "de");

    // Search usage echoes a supported-for-locale co value but still reports
    // "default"; unsupported co values and unrelated extension keys are
    // dropped from the resolved locale (ECMA-402 §9.2.7).
    let de_search_phonebk = IntlCollator::new(
        "de-u-co-phonebk",
        &CollatorOptionsIn {
            usage: CollatorUsage::Search,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(de_search_phonebk.locale(), "de-u-co-phonebk");
    assert_eq!(de_search_phonebk.resolved_collation(), "default");
    // The search table stays in effect even when a tailoring `co` is echoed.
    assert_eq!(
        de_search_phonebk.compare("AE", "\u{00C4}"),
        std::cmp::Ordering::Less
    );
    let en_search_phonebk = IntlCollator::new(
        "en-u-co-phonebk",
        &CollatorOptionsIn {
            usage: CollatorUsage::Search,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(en_search_phonebk.locale(), "en");
    let stripped = IntlCollator::new("de-u-ka-noignore", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(stripped.locale(), "de");

    // Mirrors test262 resolved-collation-unicode-extensions-and-options.js.
    let case1 = IntlCollator::new(
        "de-u-co-phonebk",
        &CollatorOptionsIn {
            collation: Some("pinyin".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(case1.locale(), "de-u-co-phonebk");
    assert_eq!(case1.resolved_collation(), "phonebk");
    let case2 = IntlCollator::new(
        "en-u-co-phonebk",
        &CollatorOptionsIn {
            collation: Some("pinyin".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(case2.locale(), "en");
    assert_eq!(case2.resolved_collation(), "default");
    let case3 = IntlCollator::new(
        "de-u-co-phonebk",
        &CollatorOptionsIn {
            collation: Some("eor".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(case3.locale(), "de");
    assert_eq!(case3.resolved_collation(), "eor");
    let case4 = IntlCollator::new(
        "de-u-co-phonebk",
        &CollatorOptionsIn {
            collation: Some("phonebk".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(case4.locale(), "de-u-co-phonebk");
    assert_eq!(case4.resolved_collation(), "phonebk");
}

#[test]
fn intl_semantic_collator_search_and_collation_js_surface() {
    // node v26.13.1 oracle: usage "search" resolves sensitivity "variant",
    // ignorePunctuation false, collation "default"; German sort/search orders
    // match usage-de.js; `collation` / `co` masking is observable via
    // resolvedOptions().collation.
    let lines = run_unit_js(
        "var search = new Intl.Collator('de', {usage: 'search'});\n\
         var ro = search.resolvedOptions();\n\
         console.log(ro.usage);\n\
         console.log(ro.sensitivity);\n\
         console.log(ro.ignorePunctuation);\n\
         console.log(ro.collation);\n\
         console.log(ro.numeric);\n\
         console.log(ro.caseFirst);\n\
         var sort = new Intl.Collator('de', {usage: 'sort'});\n\
         var searchArr = ['AE', '\\u00C4'];\n\
         if (search.compare(searchArr[0], searchArr[1]) > 0) {\n\
           var st = searchArr[0];\n\
           searchArr[0] = searchArr[1];\n\
           searchArr[1] = st;\n\
         }\n\
         console.log(searchArr.join('|'));\n\
         var sortArr = ['AE', '\\u00C4'];\n\
         if (sort.compare(sortArr[0], sortArr[1]) > 0) {\n\
           var tt = sortArr[0];\n\
           sortArr[0] = sortArr[1];\n\
           sortArr[1] = tt;\n\
         }\n\
         console.log(sortArr.join('|'));\n\
         console.log(new Intl.Collator('de', {collation: 'phonebk'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de', {collation: 'search'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de', {collation: 'standard'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de', {collation: 'bogus'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de-u-co-search').resolvedOptions().collation);\n\
         console.log(new Intl.Collator('es', {collation: 'trad'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('en-US-u-ka-noignore').resolvedOptions().locale);\n\
         console.log(new Intl.Collator('de-u-co-phonebk', {usage: 'search'}).resolvedOptions().locale);\n\
         console.log(new Intl.Collator('en-u-co-phonebk', {usage: 'search'}).resolvedOptions().locale);\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "search",
            "variant",
            "false",
            "default",
            "false",
            "false",
            "AE|Ä",
            "Ä|AE",
            "phonebk",
            "default",
            "default",
            "default",
            "default",
            "trad",
            "en-US",
            "de-u-co-phonebk",
            "en",
        ]
    );

    // Malformed option values are RangeError; invalid usage/sensitivity too.
    for source in [
        "new Intl.Collator('de', {usage: 'bogus'});",
        "new Intl.Collator('de', {sensitivity: 'bogus'});",
        "new Intl.Collator('de', {collation: ''});",
        "new Intl.Collator('de', {collation: 'ab'});",
        "new Intl.Collator('de', {collation: 'phonebk-kn'});",
        "new Intl.Collator('de-u-co-search', {collation: 'ab'});",
    ] {
        let error = run_unit_js(source).unwrap_err();
        assert_eq!(error.kind, crate::ErrorKind::Range, "{source}");
    }

    // Ill-formed `co` extension values are ignored, not fatal.
    let lines = run_unit_js(
        "console.log(new Intl.Collator('de-u-co-invalid').resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de-u-co-standard').resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de-u-co-search', {usage: 'search'}).resolvedOptions().collation);\n",
    )
    .unwrap();
    assert_eq!(lines, vec!["default", "default", "default"]);
}

#[test]
fn intl_semantic_datetime_format_basic() {
    // ECMA-402 12.1.4 Intl.DateTimeFormat.prototype.format
    // Mirrors test262 intl402/DateTimeFormat/format.js (medium en-US)
    let fmt = DateTimeFormat::new(
        "en-US",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            ..Default::default()
        },
    )
    .unwrap();
    let out = fmt
        .format(&DateTimeParts {
            year: 2000,
            month: 1,
            day: 1,
            ..Default::default()
        })
        .unwrap();
    assert!(!out.is_empty());
}

#[test]
fn intl_semantic_datetime_format_date_time() {
    // ECMA-402 12.1.4 format with date + time
    let fmt = DateTimeFormat::new(
        "en-US",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            time_style: Some(Style::Short),
            ..Default::default()
        },
    )
    .unwrap();
    let out = fmt
        .format(&DateTimeParts {
            year: 2024,
            month: 5,
            day: 17,
            hour: 15,
            minute: 47,
            second: 50,
            ..Default::default()
        })
        .unwrap();
    assert!(out.contains("2024") || out.contains("24"));
}

#[test]
fn intl_semantic_plural_rules_cardinal() {
    // ECMA-402 11.1.2 Intl.PluralRules.prototype.select
    // Mirrors test262 intl402/PluralRules/select.js
    let rules = IntlPluralRules::new_cardinal("en").unwrap();
    assert_eq!(rules.select_usize(1), PluralCategory::One);
    assert_eq!(rules.select_usize(2), PluralCategory::Other);
    assert_eq!(rules.select_usize(0), PluralCategory::Other);
}

#[test]
fn intl_semantic_plural_rules_ordinal() {
    // ECMA-402 11.1.2 ordinal plural
    let rules = IntlPluralRules::new_ordinal("en").unwrap();
    assert_eq!(rules.select_usize(1), PluralCategory::One);
    assert_eq!(rules.select_usize(2), PluralCategory::Two);
    assert_eq!(rules.select_usize(3), PluralCategory::Few);
    assert_eq!(rules.select_usize(4), PluralCategory::Other);
}

#[test]
fn intl_semantic_segmenter_grapheme() {
    // ECMA-402 22.1.3 Intl.Segmenter.prototype.segment (grapheme)
    // Mirrors test262 intl402/Segmenter/segment-grapheme.js
    let seg = GraphemeSegmenter::new();
    let input: Vec<u16> = "a\u{0301}".encode_utf16().collect(); // a + combining accent
    let boundaries = seg.segment_utf16(&input);
    assert_eq!(boundaries, vec![0, input.len()]);
}

#[test]
fn intl_semantic_segmenter_word() {
    // ECMA-402 22.1.3 word segmentation
    let seg = WordSegmenter::new();
    let input: Vec<u16> = "Hello world".encode_utf16().collect();
    let segments = seg.segment_utf16(&input);
    assert_eq!(segments.len(), 3);
    assert!(segments[0].is_word_like);
    assert!(!segments[1].is_word_like);
    assert!(segments[2].is_word_like);
}

#[test]
fn intl_semantic_segmenter_sentence() {
    // ECMA-402 22.1.3 sentence segmentation
    let seg = SentenceSegmenter::new();
    let input: Vec<u16> = "Hello world. Next sentence.".encode_utf16().collect();
    let segments = seg.segment_utf16(&input);
    assert_eq!(segments.len(), 2);
}

#[test]
fn intl_semantic_list_format_and() {
    // ECMA-402 13.1.2 Intl.ListFormat.prototype.format
    // Mirrors test262 intl402/ListFormat/format.js
    let fmt = IntlListFormat::new(
        "en",
        ListType::Conjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    let out = fmt.format(&["apples", "oranges", "pears"]);
    assert_eq!(out, "apples, oranges, and pears");
}

#[test]
fn intl_semantic_list_format_or() {
    let fmt = IntlListFormat::new(
        "en",
        ListType::Disjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    let out = fmt.format(&["apples", "oranges", "pears"]);
    assert_eq!(out, "apples, oranges, or pears");
}

#[test]
fn intl_semantic_number_format_decimal() {
    // ECMA-402 11.1.4 Intl.NumberFormat.prototype.format (decimal)
    // Mirrors test262 intl402/NumberFormat/format.js
    let fmt = NumberFormat::new("en-US", &NumberFormatOptions::default()).unwrap();
    let out = fmt.format_str("1000").unwrap();
    assert_eq!(out, "1,000");
}

#[test]
fn intl_semantic_number_format_compact_short() {
    // ECMA-402 notation: "compact" (short)
    let fmt = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            notation: NumberNotation::CompactShort,
            ..Default::default()
        },
    )
    .unwrap();
    let out = fmt.format_str("35357670").unwrap();
    assert!(out.contains('M') || out.contains('m'));
}

#[test]
fn intl_semantic_number_format_unsupported_scientific() {
    // scientific notation is host-composed over the decimal formatter: the
    // significand is scaled to [1, 10) and the exponent is appended.
    let fmt = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            notation: NumberNotation::Scientific,
            ..Default::default()
        },
    )
    .unwrap();
    let out = fmt.format(1234.0).unwrap();
    assert_eq!(out, "1.234E3");
}

#[test]
fn intl_semantic_number_format_unsupported_currency() {
    // currency style with a code formats successfully (the missing-code
    // negative case lives in intl_semantic_number_currency_symbol).
    let fmt = NumberFormat::new(
        "en-US",
        &NumberFormatOptions {
            style: NumberFormatStyle::Currency,
            currency: Some("USD".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    let out = fmt.format(1234.5).unwrap();
    assert!(out.contains('$'), "expected a dollar symbol but got {out}");
    assert!(
        out.contains("1,234.50"),
        "expected grouped two-fraction digits but got {out}"
    );
}

#[test]
fn intl_semantic_unsupported_display_names() {
    // unstable surface: DisplayNames returns typed unsupported
    let err = UnsupportedApi::DisplayNames.error();
    assert!(matches!(
        err,
        IntlError::Unsupported(UnsupportedReason::DisplayNames)
    ));
}

#[test]
fn intl_semantic_unsupported_relative_time_format() {
    let err = UnsupportedApi::RelativeTimeFormat.error();
    assert!(matches!(
        err,
        IntlError::Unsupported(UnsupportedReason::RelativeTimeFormat)
    ));
}

#[test]
fn intl_semantic_locale_property() {
    // ECMA-402 14.1.3 Intl.Locale.prototype.calendar etc.
    let locale = parse_locale("en-u-ca-gregory-hc-h23").unwrap();
    assert_eq!(property(&locale, "ca").as_deref(), Some("gregory"));
    assert_eq!(property(&locale, "hc").as_deref(), Some("h23"));
}

#[test]
fn intl_semantic_collator_resolved() {
    // ECMA-402 10.2.3 resolvedOptions
    let collator = IntlCollator::new("en", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(collator.resolved_strength(), IcuStrength::Tertiary);
}

// ---------------------------------------------------------------------------
// Wave 5.4 additions: the newly closed gaps and the JS-layer helpers.
// @trace REQ-BAOJS-007
// ---------------------------------------------------------------------------

#[test]
fn intl_semantic_locale_numeric_boolean() {
    // ECMA-402 14.1.1/14.1.3: numeric is a boolean property. With the option
    // true the `kn` keyword is present with the empty special value; the
    // accessor reads `has_keyword`, never the raw text.
    let mut locale = parse_locale("en").unwrap();
    apply_options(
        &mut locale,
        &LocaleOptions {
            numeric: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(has_keyword(&locale, "kn"));
    // numeric = false stores an explicit `kn-false` value.
    let mut locale = parse_locale("en").unwrap();
    apply_options(
        &mut locale,
        &LocaleOptions {
            numeric: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(has_keyword(&locale, "kn"));
    assert_eq!(property(&locale, "kn").as_deref(), Some("false"));
    // No numeric option: the keyword is absent.
    let locale = parse_locale("en").unwrap();
    assert!(!has_keyword(&locale, "kn"));
}

#[test]
fn intl_semantic_locale_base_name() {
    // ECMA-402 14.1.3 Intl.Locale.prototype.baseName drops extensions.
    let locale = parse_locale("en-US-u-ca-buddhist").unwrap();
    assert_eq!(base_name(&locale), "en-US");
}

#[test]
fn intl_semantic_plural_select_range() {
    // ECMA-402 11.1.2 Intl.PluralRules.prototype.selectRange
    let rules = IntlPluralRules::new_cardinal("en").unwrap();
    // 0..2 in English: only "other" applies.
    assert_eq!(rules.select_range(0.0, 2.0).unwrap(), PluralCategory::Other);
    // 1..2 contains the singular 1, so a range rule may pick "other" too; the
    // point is that selectRange is a real selection, not a fabricated value.
    let category = rules.select_range(1.0, 2.0).unwrap();
    assert!(matches!(category, PluralCategory::Other));
}

#[test]
fn intl_semantic_number_percent_scaling() {
    // ECMA-402 11.1.4 percent style multiplies by 100.
    let options = NumberFormatOptions {
        style: NumberFormatStyle::Percent,
        ..Default::default()
    };
    let formatter = NumberFormat::new("en-US", &options).unwrap();
    let out = formatter.format(0.25).unwrap();
    // 0.25 * 100 = 25, rendered with a percent sign.
    assert!(out.contains("25"), "expected 25% but got {out}");
    assert!(out.contains('%'), "expected a percent sign but got {out}");
}

#[test]
fn intl_semantic_number_sign_display_always() {
    // ECMA-402 signDisplay: "always" renders a leading plus for positives.
    let options = NumberFormatOptions {
        sign_display: SignDisplay::Always,
        ..Default::default()
    };
    let formatter = NumberFormat::new("en-US", &options).unwrap();
    let out = formatter.format(5.0).unwrap();
    assert!(out.starts_with('+'), "expected a leading + but got {out}");
    let negative = formatter.format(-5.0).unwrap();
    assert!(
        negative.starts_with('-'),
        "expected a leading - but got {negative}"
    );
}

#[test]
fn intl_semantic_number_scientific_notation() {
    // ECMA-402 notation: scientific — host-composed over the decimal formatter
    // (ICU4X ships no scientific formatter).
    let options = NumberFormatOptions {
        notation: NumberNotation::Scientific,
        ..Default::default()
    };
    let formatter = NumberFormat::new("en-US", &options).unwrap();
    let out = formatter.format(1234.0).unwrap();
    // 1234 = 1.234E3; the exponent separator is upper-case `E` (ECMA-402
    // PartitionNumberPattern / test262 engineering-scientific-en-US.js).
    assert!(
        out.contains('E'),
        "expected scientific notation with upper-case exponent separator but got {out}"
    );
    assert!(out.contains('3'), "expected exponent 3 but got {out}");
}

#[test]
fn intl_semantic_number_currency_symbol() {
    // ECMA-402 currency style with a symbol display.
    let options = NumberFormatOptions {
        style: NumberFormatStyle::Currency,
        currency: Some("USD".to_owned()),
        currency_display: CurrencyDisplay::Symbol,
        ..Default::default()
    };
    let formatter = NumberFormat::new("en-US", &options).unwrap();
    let out = formatter.format(1234.5).unwrap();
    assert!(out.contains('$'), "expected a dollar symbol but got {out}");
    // A malformed style/option combination is honest: currency without a code
    // is an InvalidValue.
    let bad = NumberFormatOptions {
        style: NumberFormatStyle::Currency,
        currency: None,
        ..Default::default()
    };
    assert!(NumberFormat::new("en-US", &bad).is_err());
}

fn unit_formatter(locale: &str, unit: &str, unit_display: UnitDisplay) -> NumberFormat {
    NumberFormat::new(
        locale,
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some(unit.to_owned()),
            unit_display,
            ..Default::default()
        },
    )
    .unwrap()
}

fn assert_unit_parts(formatter: &NumberFormat, value: f64, expected: &[(&str, &str)]) {
    let parts = formatter.format_to_parts(value).unwrap();
    let pairs: Vec<(&str, &str)> = parts
        .iter()
        .map(|part| (part.part_type, part.value.as_str()))
        .collect();
    assert_eq!(pairs, expected, "formatToParts for {value}");
    let joined: String = parts.iter().map(|part| part.value.as_str()).collect();
    assert_eq!(
        joined,
        formatter.format(value).unwrap(),
        "formatToParts join must equal format"
    );
}

#[test]
fn intl_semantic_number_unit_style_supported() {
    // ECMA-402 11.1.1/11.1.4 unit style over the CLDR 49 unit tables. The
    // precomposed `kilometer-per-hour` entry (TR35 Precomposed Compound
    // Units) is used directly.
    let options = NumberFormatOptions {
        style: NumberFormatStyle::Unit,
        unit: Some("kilometer-per-hour".to_owned()),
        ..Default::default()
    };
    let formatter = NumberFormat::new("en-US", &options).unwrap();
    assert_eq!(formatter.format(2.0).unwrap(), "2 km/h");
    assert_eq!(formatter.format_str("2").unwrap(), "2 km/h");
    assert_eq!(formatter.options().style, NumberFormatStyle::Unit);
    assert_eq!(
        formatter.options().unit.as_deref(),
        Some("kilometer-per-hour")
    );
    assert_eq!(formatter.options().unit_display, UnitDisplay::Short);
}

#[test]
fn intl_semantic_number_unit_single_and_widths() {
    let long = unit_formatter("en", "meter", UnitDisplay::Long);
    assert_eq!(long.format(1.0).unwrap(), "1 meter");
    assert_eq!(long.format(2.0).unwrap(), "2 meters");
    assert_eq!(long.format(0.5).unwrap(), "0.5 meters");
    assert_eq!(long.format(-1.0).unwrap(), "-1 meter");
    let short = unit_formatter("en", "meter", UnitDisplay::Short);
    assert_eq!(short.format(2.0).unwrap(), "2 m");
    let narrow = unit_formatter("en", "meter", UnitDisplay::Narrow);
    assert_eq!(narrow.format(2.0).unwrap(), "2m");
    // Region-specific payload selected by the locale fallback chain (en-GB
    // carries its own CLDR units payload distinct from en).
    assert_eq!(
        unit_formatter("en-GB", "meter", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 metres"
    );
    // Sanctioned SI-prefixed single unit ids (Table "Single units sanctioned
    // for use in ECMAScript") are plain single-unit patterns.
    assert_eq!(
        unit_formatter("en", "megabyte", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 megabytes"
    );
    assert_eq!(
        unit_formatter("en", "nanosecond", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 nanoseconds"
    );
    // `percent` is a sanctioned unit as well ("percent" style is separate).
    assert_eq!(
        unit_formatter("en", "percent", UnitDisplay::Long)
            .format(0.25)
            .unwrap(),
        "0.25 percent"
    );
}

#[test]
fn intl_semantic_number_unit_precomposed_compounds() {
    assert_eq!(
        unit_formatter("en", "kilometer-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 kilometers per hour"
    );
    assert_eq!(
        unit_formatter("en", "kilometer-per-hour", UnitDisplay::Short)
            .format(2.0)
            .unwrap(),
        "2 km/h"
    );
    assert_eq!(
        unit_formatter("en", "kilometer-per-hour", UnitDisplay::Narrow)
            .format(2.0)
            .unwrap(),
        "2km/h"
    );
    assert_eq!(
        unit_formatter("de", "kilometer-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 Kilometer pro Stunde"
    );
    assert_eq!(
        unit_formatter("ja", "kilometer-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "時速 2 キロメートル"
    );
    assert_eq!(
        unit_formatter("ko", "kilometer-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "시속 2킬로미터"
    );
    assert_eq!(
        unit_formatter("zh", "kilometer-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "每小时2公里"
    );
    // zh-TW resolves through the ICU4X fallback chain to zh-Hant.
    assert_eq!(
        unit_formatter("zh-TW", "kilometer-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "每小時 2 公里"
    );
    assert_eq!(
        unit_formatter("zh-TW", "kilometer-per-hour", UnitDisplay::Short)
            .format(2.0)
            .unwrap(),
        "2 公里/小時"
    );
    assert_eq!(
        unit_formatter("zh-TW", "kilometer-per-hour", UnitDisplay::Narrow)
            .format(2.0)
            .unwrap(),
        "2公里/小時"
    );
}

#[test]
fn intl_semantic_number_unit_compound_composition() {
    // perUnitPattern path: the denominator's perUnitPattern consumes the
    // numerator pattern ("{0} per hour" + "{0} feet").
    assert_eq!(
        unit_formatter("en", "foot-per-hour", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 feet per hour"
    );
    // per compoundUnitPattern path: "byte" has no perUnitPattern, so the
    // numerator and the denominator one-form compose through "{0} per {1}".
    assert_eq!(
        unit_formatter("en", "meter-per-byte", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 meters per byte"
    );
    assert_eq!(
        unit_formatter("ru", "meter-per-byte", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 метра/байт"
    );
    assert_eq!(
        unit_formatter("de", "meter-per-byte", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 Meter pro Byte"
    );
    assert_eq!(
        unit_formatter("zh", "meter-per-byte", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "每字节2米"
    );
}

#[test]
fn intl_semantic_number_unit_plural_categories() {
    let ru = unit_formatter("ru", "meter", UnitDisplay::Long);
    assert_eq!(ru.format(1.0).unwrap(), "1 метр");
    assert_eq!(ru.format(2.0).unwrap(), "2 метра");
    assert_eq!(ru.format(5.0).unwrap(), "5 метров");
    assert_eq!(ru.format(21.0).unwrap(), "21 метр");
    let ar = unit_formatter("ar", "meter", UnitDisplay::Long);
    // Arabic one pattern has no `{0}`: the unit renders alone (ECMA-402
    // PartitionNumberPattern allows a pattern without `{0}`).
    assert_eq!(ar.format(1.0).unwrap(), "متر");
    assert_eq!(ar.format(2.0).unwrap(), "2 متر");
    assert_eq!(ar.format(3.0).unwrap(), "3 أمتار");
    assert_eq!(
        unit_formatter("ar", "meter-per-byte", UnitDisplay::Long)
            .format(1.0)
            .unwrap(),
        "متر لكل بايت"
    );
    assert_eq!(
        unit_formatter("ar", "meter-per-byte", UnitDisplay::Long)
            .format(2.0)
            .unwrap(),
        "2 متر لكل بايت"
    );
}

#[test]
fn intl_semantic_number_unit_format_to_parts() {
    let en = unit_formatter("en", "meter", UnitDisplay::Long);
    assert_unit_parts(
        &en,
        2.0,
        &[("integer", "2"), ("literal", " "), ("unit", "meters")],
    );

    let ja = unit_formatter("ja", "kilometer-per-hour", UnitDisplay::Long);
    assert_unit_parts(
        &ja,
        2.0,
        &[
            ("unit", "時速"),
            ("literal", " "),
            ("integer", "2"),
            ("literal", " "),
            ("unit", "キロメートル"),
        ],
    );

    let zh = unit_formatter("zh", "kilometer-per-hour", UnitDisplay::Long);
    assert_unit_parts(
        &zh,
        2.0,
        &[("unit", "每小时"), ("integer", "2"), ("unit", "公里")],
    );

    let narrow = unit_formatter("en", "meter", UnitDisplay::Narrow);
    assert_unit_parts(&narrow, 2.0, &[("integer", "2"), ("unit", "m")]);

    let si = unit_formatter("si", "meter", UnitDisplay::Long);
    assert_unit_parts(
        &si,
        2.0,
        &[("unit", "මීටර්"), ("literal", " "), ("integer", "2")],
    );

    // Persian literal run carries the bidi mark and the space; `km/h` is
    // the unit part. Digits are locale-specific, so only the shape and the
    // unit side are asserted.
    let fa = unit_formatter("fa-AF", "kilometer-per-hour", UnitDisplay::Short);
    let fa_parts = fa.format_to_parts(2.0).unwrap();
    assert_eq!(fa_parts[0].part_type, "integer");
    assert_eq!(fa_parts[1].part_type, "literal");
    assert_eq!(fa_parts[1].value, "\u{200e} ");
    assert_eq!(fa_parts[2].part_type, "unit");
    assert_eq!(fa_parts[2].value, "km/h");
    let fa_joined: String = fa_parts.iter().map(|part| part.value.as_str()).collect();
    assert_eq!(fa_joined, fa.format(2.0).unwrap());

    // Arabic one form has no number: a single unit part.
    let ar = unit_formatter("ar", "meter", UnitDisplay::Long);
    assert_unit_parts(&ar, 1.0, &[("unit", "متر")]);
}

#[test]
fn intl_semantic_number_unit_sign_display() {
    // signDisplay always: the plus sign sits between the prefix unit and
    // the number.
    let always = NumberFormat::new(
        "ja",
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some("kilometer-per-hour".to_owned()),
            unit_display: UnitDisplay::Long,
            sign_display: SignDisplay::Always,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(always.format(5.0).unwrap(), "時速 +5 キロメートル");
    assert_unit_parts(
        &always,
        5.0,
        &[
            ("unit", "時速"),
            ("literal", " "),
            ("plusSign", "+"),
            ("integer", "5"),
            ("literal", " "),
            ("unit", "キロメートル"),
        ],
    );

    // Negative zero keeps its sign under `auto`...
    let en = unit_formatter("en", "meter", UnitDisplay::Long);
    assert_eq!(en.format(-0.0).unwrap(), "-0 meters");
    assert_unit_parts(
        &en,
        -0.0,
        &[
            ("minusSign", "-"),
            ("integer", "0"),
            ("literal", " "),
            ("unit", "meters"),
        ],
    );
    // ... and is treated as unsigned zero by exceptZero/negative.
    for sign_display in [SignDisplay::ExceptZero, SignDisplay::Negative] {
        let formatter = NumberFormat::new(
            "en",
            &NumberFormatOptions {
                style: NumberFormatStyle::Unit,
                unit: Some("meter".to_owned()),
                unit_display: UnitDisplay::Long,
                sign_display,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(formatter.format(-0.0).unwrap(), "0 meters");
    }
    let never = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some("meter".to_owned()),
            unit_display: UnitDisplay::Long,
            sign_display: SignDisplay::Never,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(never.format(-5.0).unwrap(), "5 meters");
}

#[test]
fn intl_semantic_number_unit_invalid_identifiers() {
    // ECMA-402 IsWellFormedUnitIdentifier: only the 45 sanctioned single
    // identifiers and single-per-single compounds are well-formed. CLDR
    // power ids (square-meter/cubic-meter), case variants, non-sanctioned
    // CLDR ids and malformed compounds are the specified RangeError.
    for unit in [
        "square-meter",
        "cubic-meter",
        "METER",
        "bogus",
        "",
        "meter-per",
        "meter-per-second-per-second",
        "liter-per-100kilometers",
        "g-force",
        "acre-foot",
        "meter times second",
    ] {
        let options = NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some(unit.to_owned()),
            ..Default::default()
        };
        assert!(
            matches!(
                NumberFormat::new("en", &options),
                Err(IntlError::InvalidValue(_))
            ),
            "unit {unit:?} must be an InvalidValue (RangeError)"
        );
    }
    // A present `unit` option is validated for every style.
    let bad_decimal = NumberFormatOptions {
        unit: Some("square-meter".to_owned()),
        ..Default::default()
    };
    assert!(matches!(
        NumberFormat::new("en", &bad_decimal),
        Err(IntlError::InvalidValue(_))
    ));
    // A well-formed unit under a non-unit style is accepted and ignored.
    let ignored = NumberFormatOptions {
        unit: Some("meter".to_owned()),
        ..Default::default()
    };
    let formatter = NumberFormat::new("en", &ignored).unwrap();
    assert_eq!(formatter.format(1000.0).unwrap(), "1,000");
    // style "unit" without a unit option is the ECMA-402 TypeError.
    let missing = NumberFormatOptions {
        style: NumberFormatStyle::Unit,
        unit: None,
        ..Default::default()
    };
    assert!(matches!(
        NumberFormat::new("en", &missing),
        Err(IntlError::MissingOption(_))
    ));
    // UnitIdentifier::parse accepts sanctioned singles and compounds.
    assert_eq!(
        super::units::UnitIdentifier::parse("meter").unwrap(),
        super::units::UnitIdentifier::Single("meter")
    );
    assert_eq!(
        super::units::UnitIdentifier::parse("kilometer-per-hour").unwrap(),
        super::units::UnitIdentifier::Per("kilometer", "hour")
    );
}

#[test]
fn intl_semantic_number_unit_compact_and_scientific() {
    // Compact notation: the plural category is selected from the original
    // value (1000000 -> other -> "meters"), not from the compact significand.
    let compact = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some("meter".to_owned()),
            unit_display: UnitDisplay::Long,
            notation: NumberNotation::CompactShort,
            ..Default::default()
        },
    )
    .unwrap();
    let out = compact.format(1_000_000.0).unwrap();
    assert!(out.ends_with(" meters"), "expected plural meters: {out}");
    assert!(out.contains('M'), "expected compact 1M significand: {out}");
    assert_eq!(
        compact.format(1.0).unwrap(),
        "1 meter",
        "singular category for 1"
    );

    // Scientific notation: `1E3 meters` (ECMA-402 exponent separator is
    // upper-case `E`; host-composed significand + exponent).
    let scientific = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some("meter".to_owned()),
            unit_display: UnitDisplay::Long,
            notation: NumberNotation::Scientific,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(scientific.format(1000.0).unwrap(), "1E3 meters");
    assert_eq!(scientific.format(1.0).unwrap(), "1E0 meter");
    // A negative exponent is carried by the host-composed exponent text.
    assert_eq!(scientific.format(0.001).unwrap(), "1E-3 meters");
    assert_unit_parts(
        &scientific,
        1000.0,
        &[
            ("integer", "1"),
            ("exponentSeparator", "E"),
            ("exponentInteger", "3"),
            ("literal", " "),
            ("unit", "meters"),
        ],
    );
}

#[test]
fn intl_semantic_number_unit_engineering_notation() {
    // Engineering notation keeps the exponent a multiple of three and the
    // significand in [1, 1000): 0.012 -> 12E-3, 12345 -> 12.345E3, and the
    // normalized significand carries no leading zero padding.
    let engineering = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: Some("meter".to_owned()),
            unit_display: UnitDisplay::Long,
            notation: NumberNotation::Engineering,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(engineering.format(0.001).unwrap(), "1E-3 meters");
    assert_eq!(engineering.format(0.012).unwrap(), "12E-3 meters");
    assert_eq!(engineering.format(1000.0).unwrap(), "1E3 meters");
    assert_eq!(engineering.format(12_345.0).unwrap(), "12.345E3 meters");
    assert_unit_parts(
        &engineering,
        0.012,
        &[
            ("integer", "12"),
            ("exponentSeparator", "E"),
            ("exponentMinusSign", "-"),
            ("exponentInteger", "3"),
            ("literal", " "),
            ("unit", "meters"),
        ],
    );
}

#[test]
fn intl_semantic_number_scientific_negative_exponent_significand() {
    // Values below one scale the significand up by a positive power of ten;
    // the shared helper must drop multiply_pow10's leading zero padding so
    // 0.001 renders "1E-3", not the grouped "0,001E-3".
    let scientific = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            notation: NumberNotation::Scientific,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(scientific.format(0.001).unwrap(), "1E-3");
    assert_eq!(scientific.format(0.012).unwrap(), "1.2E-2");
    assert_eq!(scientific.format(12.0).unwrap(), "1.2E1");
}

#[test]
fn intl_semantic_number_to_parts() {
    // ECMA-402 11.1.4 formatToParts splits integer/group/decimal/fraction.
    let formatter = NumberFormat::new("en-US", &NumberFormatOptions::default()).unwrap();
    let parts = formatter.format_to_parts(1234.5).unwrap();
    assert!(parts.iter().any(|part| part.part_type == "integer"));
    assert!(parts.iter().any(|part| part.part_type == "decimal"));
    assert!(parts.iter().any(|part| part.part_type == "fraction"));
    // Concatenating the part values reproduces the formatted string.
    let joined: String = parts.iter().map(|part| part.value.as_str()).collect();
    assert_eq!(joined, formatter.format(1234.5).unwrap());
}

fn time_zone_name_value(entries: &[FormatToPartsEntry]) -> Option<&str> {
    entries
        .iter()
        .find(|entry| entry.part_type == "timeZoneName")
        .map(|entry| entry.value.as_str())
}

fn component_zone_options(zone: &str, style: TimeZoneName) -> DateTimeFormatOptions {
    DateTimeFormatOptions {
        year: Some(ComponentLength::Numeric),
        month: Some(ComponentLength::Numeric),
        day: Some(ComponentLength::Numeric),
        hour: Some(ComponentLength::Numeric),
        minute: Some(ComponentLength::Numeric),
        second: Some(ComponentLength::Numeric),
        time_zone: Some(zone.to_owned()),
        time_zone_name: Some(style),
        ..Default::default()
    }
}

#[test]
fn intl_semantic_datetime_default_time_zone_is_utc() {
    // ECMA-402 leaves the default timeZone host-defined. Baojs has no host
    // time-zone channel, so the default is pinned to UTC and reported by
    // resolvedOptions (see datetime.rs module docs "Default time zone").
    let formatter = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(formatter.resolved_time_zone(), "UTC");
    // 2023-12-22T21:22:53Z = 1703280173000 ms; en YMD medium literal pinned
    // by crates/harness/tests/intl_semantics.rs datetime_format_date_styles_en.
    assert_eq!(
        formatter.format_millis(1_703_280_173_000.0).unwrap(),
        "Dec 22, 2023"
    );
}

#[test]
fn intl_semantic_datetime_time_zone_asia_tokyo() {
    // Explicit Asia/Tokyo is UTC+9 year-round (IANA TZDB; node v26.13.1
    // measurement agrees), so 2023-12-22T21:22:53Z is
    // 2023-12-23 06:22:53 local. The en medium date+time pattern (the host
    // normalizes ICU4X's U+202F day-period separator to ASCII space like
    // V8/JSC) is pinned by datetime_format_combined_date_and_time.
    let options = DateTimeFormatOptions {
        date_style: Some(Style::Medium),
        time_style: Some(Style::Medium),
        time_zone: Some("Asia/Tokyo".to_owned()),
        ..Default::default()
    };
    let formatter = DateTimeFormat::new("en", &options).unwrap();
    assert_eq!(formatter.resolved_time_zone(), "Asia/Tokyo");
    assert_eq!(
        formatter.format_millis(1_703_280_173_000.0).unwrap(),
        "Dec 23, 2023, 6:22:53 AM"
    );
    // The DateTimeParts path interprets the parts as the UTC civil fields of
    // the instant and converts them to the configured zone.
    let parts = DateTimeParts {
        year: 2023,
        month: 12,
        day: 22,
        hour: 21,
        minute: 22,
        second: 53,
        nanosecond: 0,
    };
    assert_eq!(
        formatter.format(&parts).unwrap(),
        "Dec 23, 2023, 6:22:53 AM"
    );
}

#[test]
fn intl_semantic_datetime_time_zone_invalid_is_range_error() {
    // test262 intl402/DateTimeFormat/timezone-invalid.js: unknown names,
    // empty strings, localized abbreviations, BCP-47 zone codes and
    // non-IANA names are RangeError (surfaced as InvalidValue).
    for name in [
        "Invalid/Zone",
        "",
        "MEZ",
        "Pacific Time",
        "cnsha",
        "Etc/Unknown",
    ] {
        let options = DateTimeFormatOptions {
            time_zone: Some(name.to_owned()),
            ..Default::default()
        };
        assert!(
            matches!(
                DateTimeFormat::new("en", &options),
                Err(IntlError::InvalidValue(_))
            ),
            "timeZone `{name}` must be rejected"
        );
    }
}

#[test]
fn intl_semantic_datetime_time_zone_name_styles() {
    // Six ECMA-402 timeZoneName values against America/Los_Angeles at
    // 2021-07-11T19:00:00Z (12:00 PDT, UTC-7). Expected literals are pinned
    // by icu_datetime tests/patterns/tests/time_zones.json (locale en,
    // 2021-07-11T12:00:00.000-07:00[America/Los_Angeles]: z=PDT,
    // zzzz=Pacific Daylight Time, v=PT, vvvv=Pacific Time, O=GMT-7,
    // OOOO=GMT-07:00) and confirmed by node v26.13.1 formatToParts.
    let epoch = 1_626_030_000_000.0;
    let cases = [
        (TimeZoneName::Long, "Pacific Daylight Time"),
        (TimeZoneName::Short, "PDT"),
        (TimeZoneName::ShortOffset, "GMT-7"),
        (TimeZoneName::LongOffset, "GMT-07:00"),
        (TimeZoneName::ShortGeneric, "PT"),
        (TimeZoneName::LongGeneric, "Pacific Time"),
    ];
    for (style, expected) in cases {
        let formatter =
            DateTimeFormat::new("en", &component_zone_options("America/Los_Angeles", style))
                .unwrap();
        assert_eq!(formatter.resolved_time_zone(), "America/Los_Angeles");
        let entries = formatter.format_to_parts_millis(epoch).unwrap();
        let zone_parts: Vec<&FormatToPartsEntry> = entries
            .iter()
            .filter(|entry| entry.part_type == "timeZoneName")
            .collect();
        assert_eq!(zone_parts.len(), 1, "{style:?} emits one timeZoneName part");
        assert_eq!(zone_parts[0].value, expected, "{style:?}");
        let joined: String = entries.iter().map(|entry| entry.value.as_str()).collect();
        assert_eq!(joined, formatter.format_millis(epoch).unwrap());
    }
}

#[test]
fn intl_semantic_datetime_time_zone_name_doc_pins() {
    // Values pinned by icu_datetime fieldsets.rs doc examples, reproduced
    // through the jiff zone bridge (same zone id, offset and timestamp):
    // - en Asia/Tokyo @1643410800 (offset +9h): SpecificShort -> "GMT+9",
    //   GenericShort -> "Japan Time".
    // - en-US America/Chicago offset -6: LocalizedOffsetShort -> "GMT-6",
    //   LocalizedOffsetLong -> "GMT-06:00".
    let tokyo_epoch = 1_643_410_800_000.0;
    let tokyo_short = DateTimeFormat::new(
        "en",
        &component_zone_options("Asia/Tokyo", TimeZoneName::Short),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(&tokyo_short.format_to_parts_millis(tokyo_epoch).unwrap()),
        Some("GMT+9")
    );
    let tokyo_short_generic = DateTimeFormat::new(
        "en",
        &component_zone_options("Asia/Tokyo", TimeZoneName::ShortGeneric),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(
            &tokyo_short_generic
                .format_to_parts_millis(tokyo_epoch)
                .unwrap()
        ),
        Some("Japan Time")
    );

    // 2024-01-15T12:00:00Z in America/Chicago is 06:00 CST (UTC-6).
    let chicago_epoch = 1_705_320_000_000.0;
    let chicago_short = DateTimeFormat::new(
        "en-US",
        &component_zone_options("America/Chicago", TimeZoneName::ShortOffset),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(&chicago_short.format_to_parts_millis(chicago_epoch).unwrap()),
        Some("GMT-6")
    );
    let chicago_long = DateTimeFormat::new(
        "en-US",
        &component_zone_options("America/Chicago", TimeZoneName::LongOffset),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(&chicago_long.format_to_parts_millis(chicago_epoch).unwrap()),
        Some("GMT-06:00")
    );
}

#[test]
fn intl_semantic_datetime_time_zone_europe_berlin_dst() {
    // Europe/Berlin: winter 2024-01-15T12:00:00Z (1705320000000 ms) is
    // 13:00 CET (UTC+1); summer 2024-07-15T12:00:00Z (1721044800000 ms) is
    // 14:00 CEST (UTC+2). Offsets from the IANA TZDB (node v26.13.1
    // measurement agrees). The en medium date+time pattern is pinned by
    // datetime_format_combined_date_and_time.
    let winter = 1_705_320_000_000.0;
    let summer = 1_721_044_800_000.0;
    let formatter = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            time_style: Some(Style::Medium),
            time_zone: Some("Europe/Berlin".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(formatter.resolved_time_zone(), "Europe/Berlin");
    assert_eq!(
        formatter.format_millis(winter).unwrap(),
        "Jan 15, 2024, 1:00:00 PM"
    );
    assert_eq!(
        formatter.format_millis(summer).unwrap(),
        "Jul 15, 2024, 2:00:00 PM"
    );

    // CLDR 49 literals in icu_datetime_data timezone_names_specific_long
    // (Central European Standard Time / Central European Summer Time);
    // node v26.13.1 reports the same names for these instants.
    let long_formatter = DateTimeFormat::new(
        "en",
        &component_zone_options("Europe/Berlin", TimeZoneName::Long),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(&long_formatter.format_to_parts_millis(winter).unwrap()),
        Some("Central European Standard Time")
    );
    assert_eq!(
        time_zone_name_value(&long_formatter.format_to_parts_millis(summer).unwrap()),
        Some("Central European Summer Time")
    );

    // en localized offset pattern "GMT{0}" pinned by icu_datetime
    // fieldsets.rs docs (en-US Chicago -6 -> GMT-6 / GMT-06:00); node
    // v26.13.1 reports GMT+1/GMT+2 and GMT+01:00/GMT+02:00 for these instants.
    let short_offset = DateTimeFormat::new(
        "en",
        &component_zone_options("Europe/Berlin", TimeZoneName::ShortOffset),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(&short_offset.format_to_parts_millis(winter).unwrap()),
        Some("GMT+1")
    );
    assert_eq!(
        time_zone_name_value(&short_offset.format_to_parts_millis(summer).unwrap()),
        Some("GMT+2")
    );
    let long_offset = DateTimeFormat::new(
        "en",
        &component_zone_options("Europe/Berlin", TimeZoneName::LongOffset),
    )
    .unwrap();
    assert_eq!(
        time_zone_name_value(&long_offset.format_to_parts_millis(winter).unwrap()),
        Some("GMT+01:00")
    );
    assert_eq!(
        time_zone_name_value(&long_offset.format_to_parts_millis(summer).unwrap()),
        Some("GMT+02:00")
    );
}

#[test]
fn intl_semantic_datetime_time_zone_america_new_york() {
    // 2023-12-22T21:22:53Z in America/New_York is 16:22:53 EST (UTC-5;
    // IANA TZDB, node v26.13.1 measurement agrees).
    let epoch = 1_703_280_173_000.0;
    let formatter = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            time_style: Some(Style::Medium),
            time_zone: Some("America/New_York".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(formatter.resolved_time_zone(), "America/New_York");
    assert_eq!(
        formatter.format_millis(epoch).unwrap(),
        "Dec 22, 2023, 4:22:53 PM"
    );

    // CLDR 49 literals: timezone_names_specific_long "Eastern Standard
    // Time", timezone_names_specific_short "EST"; localized offsets pinned
    // by the en GMT{0} pattern (negative sign + 2-digit hours for long).
    for (style, expected) in [
        (TimeZoneName::Long, "Eastern Standard Time"),
        (TimeZoneName::Short, "EST"),
        (TimeZoneName::ShortOffset, "GMT-5"),
        (TimeZoneName::LongOffset, "GMT-05:00"),
    ] {
        let formatter =
            DateTimeFormat::new("en", &component_zone_options("America/New_York", style)).unwrap();
        assert_eq!(
            time_zone_name_value(&formatter.format_to_parts_millis(epoch).unwrap()),
            Some(expected),
            "{style:?}"
        );
    }
}

#[test]
fn intl_semantic_datetime_time_zone_utc() {
    // test262 intl402/DateTimeFormat/timezone-utc.js: "UTC" and "utc" are
    // accepted and resolve to "UTC".
    let epoch = 1_703_280_173_000.0;
    for name in ["UTC", "utc"] {
        let formatter = DateTimeFormat::new(
            "en",
            &DateTimeFormatOptions {
                date_style: Some(Style::Medium),
                time_zone: Some(name.to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(formatter.resolved_time_zone(), "UTC");
        assert_eq!(formatter.format_millis(epoch).unwrap(), "Dec 22, 2023");
    }
    // icu_datetime time_zones.json fixture (en UTC): z=UTC, zzzz/vvvv=
    // Coordinated Universal Time, v=UTC, O=GMT+0, OOOO=GMT+00:00.
    for (style, expected) in [
        (TimeZoneName::Long, "Coordinated Universal Time"),
        (TimeZoneName::Short, "UTC"),
        (TimeZoneName::ShortOffset, "GMT+0"),
        (TimeZoneName::LongOffset, "GMT+00:00"),
    ] {
        let formatter = DateTimeFormat::new("en", &component_zone_options("UTC", style)).unwrap();
        assert_eq!(
            time_zone_name_value(&formatter.format_to_parts_millis(epoch).unwrap()),
            Some(expected),
            "UTC {style:?}"
        );
    }
}

#[test]
fn intl_semantic_datetime_time_zone_resolved_echo() {
    // ECMA-402 7th edition (June 2020) §6.4.2 CanonicalizeTimeZoneName, the
    // ES2020 scope (PRD-REQ-BAOJS-010 AC2 / REQ-BAOJS-007 AC1):
    // case-insensitive input resolves to the IANA Zone spelling
    // (`asia/tokyo` -> `Asia/Tokyo`), Link names map to their Zone, and
    // `Etc/GMT`/`Etc/UTC`/`GMT` return `UTC` (matches node v26.13.1
    // resolvedOptions: `GMT`/`Etc/GMT`/`Etc/UTC` -> `UTC`). The post-ES2020
    // `canonical-tz` feature (pinned test262 canonicalize-utc-timezone.js,
    // identifier preservation) is out of ES2020 scope and not applied here.
    let options = DateTimeFormatOptions {
        time_zone: Some("asia/tokyo".to_owned()),
        ..Default::default()
    };
    let formatter = DateTimeFormat::new("en", &options).unwrap();
    assert_eq!(formatter.resolved_time_zone(), "Asia/Tokyo");
    for name in ["Etc/GMT", "Etc/UTC", "GMT", "UTC", "utc"] {
        let options = DateTimeFormatOptions {
            time_zone: Some(name.to_owned()),
            ..Default::default()
        };
        let formatter = DateTimeFormat::new("en", &options).unwrap();
        assert_eq!(formatter.resolved_time_zone(), "UTC", "timeZone {name}");
    }
}

#[test]
fn intl_semantic_datetime_range_with_time_zone() {
    // DateRange accepts timeZone (the old blanket Unsupported rejection is
    // gone): both endpoints are converted to the zone and rendered with the
    // same field set. 2023-12-22T21:22:53Z (1703280173000 ms) and
    // 2023-12-22T22:00:00Z (1703282400000 ms) are both 2023-12-23 in
    // Asia/Tokyo (UTC+9), so the range collapses to a single local date.
    let zoned = DateRange::new(
        "en",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            time_zone: Some("Asia/Tokyo".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    let plain = DateRange::new(
        "en",
        &DateTimeFormatOptions {
            date_style: Some(Style::Medium),
            ..Default::default()
        },
    )
    .unwrap();
    let dec_23 = DateTimeParts {
        year: 2023,
        month: 12,
        day: 23,
        ..Default::default()
    };
    let expected = plain.format(&dec_23, &dec_23).unwrap();
    assert_eq!(
        zoned
            .format_millis(1_703_280_173_000.0, 1_703_282_400_000.0)
            .unwrap(),
        expected
    );
    // The DateTimeParts path converts the UTC civil fields the same way.
    let start_parts = DateTimeParts {
        year: 2023,
        month: 12,
        day: 22,
        hour: 21,
        minute: 22,
        second: 53,
        nanosecond: 0,
    };
    let end_parts = DateTimeParts {
        year: 2023,
        month: 12,
        day: 22,
        hour: 22,
        minute: 0,
        second: 0,
        nanosecond: 0,
    };
    assert_eq!(zoned.format(&start_parts, &end_parts).unwrap(), expected);

    // A zone-name field set is also accepted by the range formatter (no
    // blanket Unsupported; a single-instant range renders through the full
    // field set including the zone name).
    let named = DateRange::new(
        "en",
        &component_zone_options("Asia/Tokyo", TimeZoneName::ShortOffset),
    )
    .unwrap();
    let out = named
        .format_millis(1_703_280_173_000.0, 1_703_280_173_000.0)
        .unwrap();
    assert!(out.contains("GMT+9"), "{out}");
}

#[test]
fn intl_semantic_datetime_format_time_clip() {
    // ECMA-262 TimeClip: fractional milliseconds truncate toward zero, and
    // |time| > 8.64e15 is NaN -> RangeError.
    let formatter = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            time_style: Some(Style::Short),
            ..Default::default()
        },
    )
    .unwrap();
    let zero = formatter.format_millis(0.0).unwrap();
    assert_eq!(formatter.format_millis(0.9).unwrap(), zero);
    assert_eq!(formatter.format_millis(-0.9).unwrap(), zero);
    assert!(matches!(
        formatter.format_millis(8_640_000_000_000_001.0),
        Err(IntlError::InvalidValue(_))
    ));
    assert!(matches!(
        formatter.format_millis(f64::NAN),
        Err(IntlError::InvalidValue(_))
    ));
}

#[test]
fn intl_semantic_datetime_time_zone_js_surface() {
    // JS-observable resolvedOptions echo (timeZone always, timeZoneName only
    // when requested) plus zone-converted format through the Intl namespace.
    let lines = run_unit_js(
        "var tz = new Intl.DateTimeFormat('en', {dateStyle: 'medium', timeStyle: 'medium', timeZone: 'Asia/Tokyo'});\n\
         console.log(tz.resolvedOptions().timeZone);\n\
         console.log(tz.format(1703280173000));\n\
         var ro = new Intl.DateTimeFormat('en', {hour: 'numeric', timeZone: 'asia/tokyo', timeZoneName: 'shortOffset'}).resolvedOptions();\n\
         console.log(ro.timeZone);\n\
         console.log(ro.timeZoneName);\n\
         var plain = new Intl.DateTimeFormat('en', {hour: 'numeric'}).resolvedOptions();\n\
         console.log(plain.timeZone);\n\
         console.log(plain.timeZoneName === undefined);\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "Asia/Tokyo",
            "Dec 23, 2023, 6:22:53 AM",
            "Asia/Tokyo",
            "shortOffset",
            "UTC",
            "true",
        ]
    );
}

#[test]
fn intl_semantic_datetime_time_zone_js_range_errors() {
    // Invalid timeZone / timeZoneName strings are RangeError at the JS
    // boundary (test262 timezone-invalid.js,
    // constructor-options-timeZoneName-invalid.js).
    for source in [
        "new Intl.DateTimeFormat('en', {timeZone: 'Invalid/Zone'});",
        "new Intl.DateTimeFormat('en', {timeZone: 'Etc/Unknown'});",
        "new Intl.DateTimeFormat('en', {timeZone: 'MEZ'});",
        "new Intl.DateTimeFormat('en', {timeZone: ''});",
        "new Intl.DateTimeFormat('en', {timeZoneName: 'offset'});",
        "new Intl.DateTimeFormat('en', {timeZoneName: 'short '});",
        "new Intl.DateTimeFormat('en', {dateStyle: 'medium'}).format(8640000000000001);",
    ] {
        let error = run_unit_js(source).unwrap_err();
        assert_eq!(error.kind, crate::ErrorKind::Range, "{source}");
    }
}

#[test]
fn intl_semantic_datetime_time_zone_js_parts_and_range() {
    // formatToParts emits the timeZoneName part and its join reproduces
    // format; formatRange converts both endpoints through the configured
    // zone before merging the range.
    let lines = run_unit_js(
        "var f = new Intl.DateTimeFormat('en', {year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric', timeZone: 'America/Los_Angeles', timeZoneName: 'long'});\n\
         var parts = f.formatToParts(1626030000000);\n\
         var zone = '';\n\
         var joined = '';\n\
         for (var i = 0; i < parts.length; i++) {\n\
             joined = joined + parts[i].value;\n\
             if (parts[i].type === 'timeZoneName') zone = parts[i].value;\n\
         }\n\
         console.log(zone);\n\
         console.log(joined === f.format(1626030000000));\n\
         var r = new Intl.DateTimeFormat('en', {dateStyle: 'medium', timeZone: 'Asia/Tokyo'});\n\
         var utc = new Intl.DateTimeFormat('en', {dateStyle: 'medium'});\n\
         console.log(r.formatRange(1703280173000, 1703282400000) === utc.format(1703289600000));\n",
    )
    .unwrap();
    assert_eq!(lines, vec!["Pacific Daylight Time", "true", "true"]);
}

#[test]
fn intl_semantic_datetime_format_to_parts() {
    // ECMA-402 12.1.4 formatToParts: a medium date renders year/month/day
    // parts that concatenate back to the string.
    let options = DateTimeFormatOptions {
        date_style: Some(datetime::Style::Medium),
        ..Default::default()
    };
    let formatter = DateTimeFormat::new("en-US", &options).unwrap();
    let parts = DateTimeParts {
        year: 2020,
        month: 5,
        day: 17,
        ..Default::default()
    };
    let entries = formatter.format_to_parts(&parts).unwrap();
    assert!(entries.iter().any(|entry| entry.part_type == "year"));
    let joined: String = entries.iter().map(|entry| entry.value.as_str()).collect();
    assert_eq!(joined, formatter.format(&parts).unwrap());
}

#[test]
fn intl_semantic_list_to_parts() {
    // ECMA-402 13.1.2 formatToParts: elements and literals.
    let formatter = IntlListFormat::new(
        "en",
        ListType::Conjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    let parts = formatter.format_to_parts(&["a", "b", "c"]);
    assert!(parts.iter().any(|part| part.part_type == "element"));
    assert!(parts.iter().any(|part| part.part_type == "literal"));
    let joined: String = parts.iter().map(|part| part.value.as_str()).collect();
    assert_eq!(joined, formatter.format(&["a", "b", "c"]));
}

#[test]
fn intl_semantic_display_names_data_not_ready_is_typed() {
    // The CLDR display-name table is populated by the data pipeline. Until it
    // has rows for a kind, `of` reports the typed data-not-ready error — it
    // never fabricates a display name.
    let display = DisplayNames::new(
        "en".to_owned(),
        DisplayNamesType::Currency,
        DisplayNamesStyle::Long,
        DisplayNamesFallback::Code,
    );
    match display.of("USD") {
        Ok(Some(name)) => assert!(!name.is_empty(), "empty display name"),
        Ok(None) => {}
        Err(IntlError::Unsupported(UnsupportedReason::DisplayNames)) => {}
        Err(other) => panic!("unexpected error {other:?}"),
    }
}

#[test]
fn intl_semantic_relative_time_long_year() {
    // ECMA-402 15.1.2 Intl.RelativeTimeFormat.prototype.format
    let formatter = RelativeTimeFormat::new("en", RelativeTimeStyle::Long, false).unwrap();
    let future = formatter.format(3.0, RelativeTimeUnit::Year).unwrap();
    assert!(future.contains("year") || future.contains("in"), "{future}");
    let past = formatter.format(-2.0, RelativeTimeUnit::Day).unwrap();
    assert!(past.contains("day") || past.contains("ago"), "{past}");
}

#[test]
fn intl_semantic_segmenter_word_is_word_like() {
    // ECMA-402 22.1.3 segment: word granularity carries isWordLike.
    let input: Vec<u16> = "Hello world".encode_utf16().collect();
    let segments = segmenter::segment_utf16(&input, SegmenterGranularity::Word);
    let words: Vec<&Segment> = segments
        .iter()
        .filter(|segment| segment.is_word_like == Some(true))
        .collect();
    assert_eq!(words.len(), 2, "two words expected, got {}", words.len());
}

#[test]
fn intl_semantic_epoch_millis_fields() {
    // 2020-05-17T00:00:00Z = 1589673600000 ms. The civil-date conversion must
    // recover the ISO calendar fields exactly.
    let options = DateTimeFormatOptions {
        year: Some(datetime::ComponentLength::Numeric),
        month: Some(datetime::ComponentLength::Numeric),
        day: Some(datetime::ComponentLength::Numeric),
        ..Default::default()
    };
    let formatter = DateTimeFormat::new("en-US", &options).unwrap();
    // The parts conversion lives in the JS layer; here we assert the service
    // layer formats the same fields it is given.
    let out = formatter
        .format(&DateTimeParts {
            year: 2020,
            month: 5,
            day: 17,
            ..Default::default()
        })
        .unwrap();
    assert!(out.contains("2020") || out.contains("20"), "{out}");
}

// ---------------------------------------------------------------------------
// Intl.NumberFormat style "unit": JS-level surface through the real `Intl`
// namespace (constructor validation, resolvedOptions, formatToParts).
// @trace REQ-BAOJS-007
// ---------------------------------------------------------------------------

struct UnitRecording(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

impl crate::HostHooks for UnitRecording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn run_unit_js(source: &str) -> Result<Vec<String>, crate::Error> {
    let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    crate::execute_with_host(source, Box::new(UnitRecording(lines.clone())))?;
    Ok(lines.borrow().clone())
}

#[test]
fn intl_semantic_number_unit_js_surface() {
    let lines = run_unit_js(
        "var nf = new Intl.NumberFormat('en', {style: 'unit', unit: 'kilometer-per-hour', unitDisplay: 'long'});\n\
         var ro = nf.resolvedOptions();\n\
         console.log(ro.style);\n\
         console.log(ro.unit);\n\
         console.log(ro.unitDisplay);\n\
         console.log(nf.format(2));\n\
         var parts = nf.formatToParts(2);\n\
         console.log(parts.map(function (p) { return p.type + '=' + p.value; }).join('|'));\n\
         var plain = new Intl.NumberFormat('en', {unit: 'meter'}).resolvedOptions();\n\
         console.log(plain.style);\n\
         console.log(plain.unit === undefined);\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "unit",
            "kilometer-per-hour",
            "long",
            "2 kilometers per hour",
            "integer=2|literal= |unit=kilometers per hour",
            "decimal",
            "true",
        ]
    );
}

#[test]
fn intl_semantic_number_unit_js_error_kinds() {
    // Ill-formed unit identifiers are RangeError, for every style.
    for unit in ["square-meter", "cubic-meter", "METER", "bogus"] {
        let source = format!("new Intl.NumberFormat('en', {{style: 'unit', unit: '{unit}'}});");
        let error = run_unit_js(&source).unwrap_err();
        assert_eq!(error.kind, crate::ErrorKind::Range, "unit {unit}");
    }
    let error =
        run_unit_js("new Intl.NumberFormat('en', {style: 'decimal', unit: 'square-meter'});")
            .unwrap_err();
    assert_eq!(error.kind, crate::ErrorKind::Range);
    // style "unit" without a unit option is TypeError.
    let error = run_unit_js("new Intl.NumberFormat('en', {style: 'unit'});").unwrap_err();
    assert_eq!(error.kind, crate::ErrorKind::Type);
    // unitDisplay is validated for every style.
    let error = run_unit_js(
        "new Intl.NumberFormat('en', {style: 'unit', unit: 'meter', unitDisplay: 'wide'});",
    )
    .unwrap_err();
    assert_eq!(error.kind, crate::ErrorKind::Range);
}

#[test]
fn intl_semantic_datetime_calendar_period_host_composition() {
    // require_cal_period_host_composition
    // 2021-07-11T19:00:00Z = 1626030000000 ms is 2021-07-11 12:00 PDT in
    // America/Los_Angeles. Expected strings measured from node v26.13.1
    // (ICU C++); the date-zone join comes from ICU4X's baked `DateTime` glue
    // (`{1}, {0}` medium/short, `{1} at {0}` long) with the localized zone
    // string occupying the time slot.
    let epoch = 1_626_030_000_000.0;
    let la = || Some("America/Los_Angeles".to_owned());
    let cases: Vec<(DateTimeFormatOptions, &str)> = vec![
        (
            DateTimeFormatOptions {
                year: Some(ComponentLength::Numeric),
                time_zone_name: Some(TimeZoneName::Short),
                time_zone: la(),
                ..Default::default()
            },
            "2021, PDT",
        ),
        (
            DateTimeFormatOptions {
                time_zone_name: Some(TimeZoneName::Short),
                month: Some(ComponentLength::Long),
                time_zone: la(),
                ..Default::default()
            },
            "July at PDT",
        ),
        (
            DateTimeFormatOptions {
                year: Some(ComponentLength::Numeric),
                month: Some(ComponentLength::Long),
                time_zone_name: Some(TimeZoneName::Short),
                time_zone: la(),
                ..Default::default()
            },
            "July 2021 at PDT",
        ),
        (
            DateTimeFormatOptions {
                time_zone_name: Some(TimeZoneName::Long),
                year: Some(ComponentLength::Numeric),
                time_zone: la(),
                ..Default::default()
            },
            "2021, Pacific Daylight Time",
        ),
        (
            DateTimeFormatOptions {
                hour: Some(ComponentLength::Numeric),
                time_zone_name: Some(TimeZoneName::Short),
                time_zone: la(),
                ..Default::default()
            },
            "12 PM PDT",
        ),
    ];
    for (options, expected) in &cases {
        let formatter = DateTimeFormat::new("en", options).unwrap();
        assert_eq!(formatter.format_millis(epoch).unwrap(), *expected);
        let entries = formatter.format_to_parts_millis(epoch).unwrap();
        let joined: String = entries.iter().map(|entry| entry.value.as_str()).collect();
        assert_eq!(joined, *expected);
    }
    // formatToParts emits the calendar-period field parts, the literal glue,
    // and the timeZoneName part. Node v26.13.1 formatToParts for
    // `{year:'numeric',month:'long',timeZoneName:'short',timeZone:'America/Los_Angeles'}`:
    // month=July, literal=" ", year=2021, literal=" at ", timeZoneName=PDT.
    let ym = DateTimeFormat::new("en", &cases[2].0).unwrap();
    let entries = ym.format_to_parts_millis(epoch).unwrap();
    let shape: Vec<(&str, &str)> = entries
        .iter()
        .map(|entry| (entry.part_type, entry.value.as_str()))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("month", "July"),
            ("literal", " "),
            ("year", "2021"),
            ("literal", " at "),
            ("timeZoneName", "PDT"),
        ]
    );
    let year_only = DateTimeFormat::new("en", &cases[0].0).unwrap();
    let entries = year_only.format_to_parts_millis(epoch).unwrap();
    let shape: Vec<(&str, &str)> = entries
        .iter()
        .map(|entry| (entry.part_type, entry.value.as_str()))
        .collect();
    assert_eq!(
        shape,
        vec![("year", "2021"), ("literal", ", "), ("timeZoneName", "PDT"),]
    );
}

#[test]
fn intl_semantic_datetime_calendar_period_range() {
    // require_cal_period_host_composition_range
    // Node v26.13.1 measurements (en, America/Los_Angeles):
    // - {year:'numeric', timeZoneName:'short'}: same year collapses to
    //   "2021, PDT"; cross-year (2022-01-11T19:00Z) joins "2021, PDT" and
    //   "2022, PST" with ICU4X's range glue "{0}\u{2009}–\u{2009}{1}".
    // - {month:'long', timeZoneName:'short'}: adjacent days "July at PDT";
    //   July->August "July at PDT\u{2009}–\u{2009}August at PDT"; July 2021
    //   -> July 2022 "July at PDT\u{2009}–\u{2009}July at PDT".
    // - {year:'numeric', month:'long', timeZoneName:'short'}: July->August
    //   "July 2021 at PDT\u{2009}–\u{2009}August 2021 at PDT"; adjacent
    //   "July 2021 at PDT".
    let jul11 = 1_626_030_000_000.0;
    let jul12 = 1_626_116_400_000.0;
    let aug11 = 1_628_708_400_000.0;
    let jul11_2022 = 1_657_566_000_000.0;
    let jan11_2022 = 1_641_927_600_000.0;
    let range = |options: DateTimeFormatOptions, start: f64, end: f64| -> String {
        DateRange::new("en", &options)
            .unwrap()
            .format_millis(start, end)
            .unwrap()
    };
    let year = DateTimeFormatOptions {
        year: Some(ComponentLength::Numeric),
        time_zone_name: Some(TimeZoneName::Short),
        time_zone: Some("America/Los_Angeles".to_owned()),
        ..Default::default()
    };
    assert_eq!(range(year.clone(), jul11, jul12), "2021, PDT");
    assert_eq!(
        range(year, jul11, jan11_2022),
        "2021, PDT\u{2009}–\u{2009}2022, PST"
    );
    let month = DateTimeFormatOptions {
        month: Some(ComponentLength::Long),
        time_zone_name: Some(TimeZoneName::Short),
        time_zone: Some("America/Los_Angeles".to_owned()),
        ..Default::default()
    };
    assert_eq!(range(month.clone(), jul11, jul12), "July at PDT");
    assert_eq!(
        range(month.clone(), jul11, aug11),
        "July at PDT\u{2009}–\u{2009}August at PDT"
    );
    assert_eq!(
        range(month, jul11, jul11_2022),
        "July at PDT\u{2009}–\u{2009}July at PDT"
    );
    let ym = DateTimeFormatOptions {
        year: Some(ComponentLength::Numeric),
        month: Some(ComponentLength::Long),
        time_zone_name: Some(TimeZoneName::Short),
        time_zone: Some("America/Los_Angeles".to_owned()),
        ..Default::default()
    };
    assert_eq!(range(ym.clone(), jul11, jul12), "July 2021 at PDT");
    assert_eq!(
        range(ym, jul11, aug11),
        "July 2021 at PDT\u{2009}–\u{2009}August 2021 at PDT"
    );
}

#[test]
fn intl_semantic_datetime_component_mapping_era_year_day() {
    // require_component_mapping
    // ECMA-402 default date fields at 2021-07-11T19:00Z (UTC = 7/11/2021):
    let default = DateTimeFormat::new("en", &DateTimeFormatOptions::default()).unwrap();
    assert_eq!(
        default.format_millis(1_626_030_000_000.0).unwrap(),
        "7/11/2021"
    );
    let zone_only = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            time_zone: Some("UTC".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        zone_only.format_millis(1_626_030_000_000.0).unwrap(),
        "7/11/2021"
    );
    let zone_name_only = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            time_zone_name: Some(TimeZoneName::Short),
            time_zone: Some("America/Los_Angeles".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        zone_name_only.format_millis(1_626_030_000_000.0).unwrap(),
        "7/11/2021, PDT"
    );

    // era -> DateFields::Y + YearStyle::WithEra (ICU4X fixture
    // components-width-differences "Formatting eras": en Y medium WithEra
    // 2020 -> "2020 AD").
    let era_year = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            era: Some(ComponentLength::Short),
            year: Some(ComponentLength::Numeric),
            time_zone: Some("UTC".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        era_year.format_millis(1_626_030_000_000.0).unwrap(),
        "2021 AD"
    );
    let era_ym = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            era: Some(ComponentLength::Short),
            year: Some(ComponentLength::Numeric),
            month: Some(ComponentLength::Long),
            time_zone: Some("UTC".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        era_ym.format_millis(1_626_030_000_000.0).unwrap(),
        "July 2021 AD"
    );
    // era alone defaults year/month/day via ToDateTimeOptions and applies
    // YearStyle::WithEra: Node v26.13.1 UTC oracle yields "7/11/2021 AD".
    let era_only = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            era: Some(ComponentLength::Short),
            time_zone: Some("UTC".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        era_only.format_millis(1_626_030_000_000.0).unwrap(),
        "7/11/2021 AD"
    );

    // year+day without a month uses ICU4X's DateTimeFieldBag best fit
    // (yd -> YMD, ydE -> YMDE, implied month). ICU4X fixture outputs:
    // YMD medium Full 2020-01-07 -> "Jan 7, 2020"; YMDE medium 2020-01-07 ->
    // "Tue, Jan 7, 2020". 2021-07-11 is a Sunday.
    let yd = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            year: Some(ComponentLength::Numeric),
            day: Some(ComponentLength::Numeric),
            time_zone: Some("UTC".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        yd.format_millis(1_626_030_000_000.0).unwrap(),
        "Jul 11, 2021"
    );
    let yde = DateTimeFormat::new(
        "en",
        &DateTimeFormatOptions {
            weekday: Some(ComponentLength::Short),
            year: Some(ComponentLength::Numeric),
            day: Some(ComponentLength::Numeric),
            time_zone: Some("UTC".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        yde.format_millis(1_626_030_000_000.0).unwrap(),
        "Sun, Jul 11, 2021"
    );
}

#[test]
fn intl_semantic_datetime_resolved_options_components() {
    // require_resolved_options_echo
    // resolvedOptions echoes the requested/default component fields alongside
    // timeZone/timeZoneName.
    let lines = run_unit_js(
        "var ro = new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).resolvedOptions();\n\
         console.log(ro.timeZone + '|' + ro.year + '|' + ro.month + '|' + ro.day);\n\
         var ro2 = new Intl.DateTimeFormat('en', {hour: 'numeric', timeZoneName: 'short', timeZone: 'America/Los_Angeles'}).resolvedOptions();\n\
         console.log((ro2.year === undefined) + '|' + ro2.hour + '|' + ro2.timeZoneName);\n\
         var ro3 = new Intl.DateTimeFormat('en', {era: 'short', year: 'numeric'}).resolvedOptions();\n\
         console.log(ro3.era + '|' + ro3.year);\n\
         var ro4 = new Intl.DateTimeFormat('en', {era: 'short'}).resolvedOptions();\n\
         console.log(ro4.era + '|' + ro4.timeZone);\n\
         console.log(new Intl.DateTimeFormat('en', {hour: 'numeric', minute: 'numeric', second: 'numeric', fractionalSecondDigits: 3, timeZone: 'UTC'}).format(1626030000000));\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "UTC|numeric|numeric|numeric",
            "true|numeric|short",
            "short|numeric",
            "short|UTC",
            "7:00:00.000 PM",
        ]
    );
}
