//! Intl semantic regression for the `baojs_interpreter::intl` service module.
//!
//! @trace REQ-BAOJS-007 (ECMA-402 / ES2020 Intl; ICU4X 2.4.x; a surface that is
//! not wired must never fake support).
//!
//! Oracle sources, all pinned in the workspace dependency set:
//! - `icu_segmenter` 2.4.0: `tests/testdata/GraphemeBreakTest.txt`,
//!   `src/{word,sentence}.rs` doc examples, `tests/word_rule_status.rs`, and the
//!   empty-input breakpoint in `src/rule_segmenter_v1.rs`.
//! - `icu_collator` 2.4.1: `src/lib.rs` / `src/options.rs` doc assertions
//!   (sensitivity levels, numeric ordering, case-first, shifted punctuation,
//!   `es-u-co-trad` tailoring) and the `compare_utf16` unpaired-surrogate rule.
//! - `icu_decimal` 2.4.0 / `fixed_decimal` 0.7.3: crate docs for Bangla and Thai
//!   grouping, `GroupingStrategy::Min2`, visible fraction digits, negative
//!   signs, and the compact formatter examples (`mille`, `3536万`, `৩.৫ কোটি`).
//! - `icu_datetime` 2.4.0 `tests/simple_test.rs` (YMD long/medium/short and
//!   YMDT medium/short for en/fr/zh) plus `icu_calendar`/`icu_time` range rules.
//! - `icu_plurals` 2.4.0 crate docs (ru/pl/ja/fr cardinal, en ordinal, and the
//!   `1` vs `1.0` visible-fraction distinction).
//! - `icu_list` 2.4.0 crate docs (es conditional `e`, th `หรือ`, fr `et`, unit
//!   list, and the empty/single arity rules in `src/list_formatter.rs`).
//! - `icu_locale` 2.4.0 `tests/fixtures/canonicalize.json` and `expander.rs`
//!   doc/tests (maximize, minimize, `minimize_favor_script`).
//! - `icu_locale_core` 2.4.0 unicode extension rules: the `true` keyword value
//!   serializes as the bare key, so `kn` is a tri-state
//!   (absent / bare `kn` / `kn-false`).
//!
//! JS-level cases run real scripts through `execute_with_host`/`Realm` and
//! assert the JS-observable contract: UTF-16 string measures and the wired
//! `Intl` namespace (all nine constructors plus `getCanonicalLocales` are
//! installed by `builtins::install_intl`).
//!
//! Tests are written, not executed, in this wave (V-wave runs them).

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::intl::{
    CaseFirstOption, CollatorCaseFirst, CollatorOptionsIn, CollatorSensitivity, CollatorUsage,
    DisplayNames, DisplayNamesFallback, DisplayNamesStyle, DisplayNamesType, GraphemeSegmenter,
    HourCycleOption, IntlCollator, IntlError, IntlListFormat, IntlPluralRules, ListFormatOptions,
    ListStyle, ListType, LocaleOptions, NumberFormat, NumberFormatOptions, NumberFormatStyle,
    NumberNotation, NumberUseGrouping, PluralCategory, PluralRuleKind, SentenceSegmenter,
    UnsupportedApi, UnsupportedReason, WordSegmenter, apply_options, canonicalize,
    get_canonical_locales, locale_from, maximize, minimize, parse_locale, property,
};
use baojs_interpreter::{ErrorKind, HostHooks, execute_with_host};

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn expect_unsupported(error: IntlError, expected: UnsupportedReason) {
    match error {
        IntlError::Unsupported(reason) => assert_eq!(reason, expected),
        other => panic!("expected Unsupported({expected:?}), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Intl.Locale: numeric (`kn`) tri-state, option override, canonical order.
// ---------------------------------------------------------------------------

#[test]
fn locale_numeric_keyword_is_tri_state() {
    // ECMA-402 14.1.1 `numeric`; UTS #35: a `true` keyword value serializes as
    // the bare key (icu_locale_core Keywords doc: "und-u-hc-h23-kc-true"
    // renders "hc-h23-kc"), so the keyword is absent / bare / `-false`.
    let absent = parse_locale("en").unwrap();
    assert_eq!(property(&absent, "kn"), None, "no kn keyword is absent");

    let bare = parse_locale("und-u-kn").unwrap();
    assert_eq!(property(&bare, "kn").as_deref(), Some(""));
    assert_eq!(bare.to_string(), "und-u-kn", "true value stays a bare key");

    let explicit_false = parse_locale("und-u-kn-false").unwrap();
    assert_eq!(property(&explicit_false, "kn").as_deref(), Some("false"));

    let mut enabled = parse_locale("und").unwrap();
    apply_options(
        &mut enabled,
        &LocaleOptions {
            numeric: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(property(&enabled, "kn").as_deref(), Some(""));
    assert_eq!(enabled.to_string(), "und-u-kn");

    let mut disabled = parse_locale("und-u-kn").unwrap();
    apply_options(
        &mut disabled,
        &LocaleOptions {
            numeric: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(property(&disabled, "kn").as_deref(), Some("false"));
    assert_eq!(disabled.to_string(), "und-u-kn-false");

    let mut untouched = parse_locale("en").unwrap();
    apply_options(
        &mut untouched,
        &LocaleOptions {
            numeric: None,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(property(&untouched, "kn"), None, "None leaves kn absent");
}

#[test]
fn locale_options_override_keywords_and_serialize_canonically() {
    // The option wins over the tag's existing keyword for the same key, and
    // the serialized form is the UTS #35 key order with a bare `kn` for true.
    let locale = locale_from(
        "en-u-ca-gregory-hc-h12",
        &LocaleOptions {
            calendar: Some("buddhist".to_owned()),
            collation: Some("phonebk".to_owned()),
            case_first: Some(CaseFirstOption::Upper),
            hour_cycle: Some(HourCycleOption::H23),
            numbering_system: Some("thai".to_owned()),
            numeric: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(property(&locale, "ca").as_deref(), Some("buddhist"));
    assert_eq!(property(&locale, "co").as_deref(), Some("phonebk"));
    assert_eq!(property(&locale, "kf").as_deref(), Some("upper"));
    assert_eq!(property(&locale, "hc").as_deref(), Some("h23"));
    assert_eq!(property(&locale, "kn").as_deref(), Some(""));
    assert_eq!(property(&locale, "nu").as_deref(), Some("thai"));
    let serialized = locale.to_string();
    // icu_locale_core stores keywords in a sorted LiteMap and serializes them
    // in key order; the `true` value keeps a bare key.
    let expected_order = [
        "-ca-buddhist",
        "-co-phonebk",
        "-hc-h23",
        "-kf-upper",
        "-kn",
        "-nu-thai",
    ];
    let mut cursor = 0;
    for fragment in expected_order {
        let found = serialized[cursor..]
            .find(fragment)
            .unwrap_or_else(|| panic!("{fragment:?} missing from {serialized:?}"));
        cursor += found + fragment.len();
    }
    assert!(
        serialized.starts_with("en-u-"),
        "locale keeps its base id and u-extension: {serialized}"
    );
    assert!(
        !serialized.contains("kn-true"),
        "the true value must stay a bare keyword: {serialized}"
    );

    let untouched = locale_from("en-u-ca-gregory", &LocaleOptions::default()).unwrap();
    assert_eq!(property(&untouched, "ca").as_deref(), Some("gregory"));
    assert_eq!(untouched.to_string(), "en-u-ca-gregory");
}

#[test]
fn locale_options_reject_invalid_keyword_values_typed() {
    // ECMA-402 §15.1.1: malformed Unicode extension option values (calendar,
    // numberingSystem, ...) are a RangeError, surfaced as InvalidValue.
    let mut locale = parse_locale("und").unwrap();
    let bad_calendar = apply_options(
        &mut locale,
        &LocaleOptions {
            calendar: Some("waytoolongvalue".to_owned()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(&bad_calendar, IntlError::InvalidValue(_)),
        "expected InvalidValue (RangeError) for calendar, got {bad_calendar:?}"
    );

    let mut locale = parse_locale("und").unwrap();
    let bad_numbering = apply_options(
        &mut locale,
        &LocaleOptions {
            numbering_system: Some("bad!".to_owned()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(&bad_numbering, IntlError::InvalidValue(_)),
        "expected InvalidValue (RangeError) for numberingSystem, got {bad_numbering:?}"
    );
}

#[test]
fn locale_parse_and_canonical_list_errors_are_fail_closed() {
    for tag in ["en_US", "not a tag", "x", ""] {
        assert!(
            matches!(parse_locale(tag), Err(IntlError::LocaleParse(_))),
            "tag {tag:?} must be a typed LocaleParse error"
        );
    }
    assert!(matches!(
        canonicalize("en_US"),
        Err(IntlError::LocaleParse(_))
    ));

    // GetCanonicalLocales is all-or-nothing: one malformed tag fails the call
    // and never yields a partially canonicalized list.
    let error = get_canonical_locales(&["en-US", "bad_tag", "fr-FR"]).unwrap_err();
    assert!(matches!(error, IntlError::LocaleParse(_)));
}

#[test]
fn locale_canonicalize_applies_uts35_aliases() {
    // icu_locale 2.4.0 tests/fixtures/canonicalize.json cases.
    let cases = [
        ("sh", "sr-Latn"),
        ("no-nynorsk", "nn"),
        ("und-aaland", "und-AX"),
        ("en-554", "en-NZ"),
        ("ja-Latn-hepburn-heploc", "ja-Latn-alalc97"),
        ("cze", "cs"),
        ("art-lojban", "jbo"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            canonicalize(input).unwrap(),
            expected,
            "canonicalize({input})"
        );
    }
    // Canonicalization is idempotent.
    let once = canonicalize("sh").unwrap();
    assert_eq!(canonicalize(&once).unwrap(), once);
}

#[test]
fn locale_maximize_minimize_likely_subtags() {
    // icu_locale 2.4.0 expander docs and tests.
    let zh = maximize(&parse_locale("zh-CN").unwrap());
    assert_eq!(zh.to_string(), "zh-Hans-CN");
    // maximize.json fixture entries.
    assert_eq!(
        maximize(&parse_locale("en-US").unwrap()).to_string(),
        "en-Latn-US"
    );
    assert_eq!(
        maximize(&parse_locale("it").unwrap()).to_string(),
        "it-Latn-IT"
    );
    assert_eq!(
        maximize(&parse_locale("und-PL").unwrap()).to_string(),
        "pl-Latn-PL"
    );
    // `und` maximizes through the likely-subtag chain to en-Latn-US
    // (ICU4X 2.4 / CLDR 49; node v26.13.1 agrees).
    assert_eq!(
        maximize(&parse_locale("und").unwrap()).to_string(),
        "en-Latn-US"
    );

    assert_eq!(minimize(&zh, false).to_string(), "zh");

    // favor-script keeps the script subtag; the default removes it
    // (expander test_minimize_favor_script / test_minimize_favor_region).
    let yue = parse_locale("yue-Hans").unwrap();
    assert_eq!(minimize(&yue, true).to_string(), "yue-Hans");
    assert_eq!(minimize(&yue, false).to_string(), "yue-CN");
}

// ---------------------------------------------------------------------------
// Intl.Segmenter: UTF-16 offsets on non-BMP, combining, Thai and Japanese.
// ---------------------------------------------------------------------------

#[test]
fn segmenter_grapheme_utf16_boundaries() {
    let segmenter = GraphemeSegmenter::new();
    // Empty input still reports the single SOT/EOT breakpoint
    // (rule_segmenter_v1.rs empty-string arm).
    assert_eq!(segmenter.segment_utf16(&[]), vec![0]);

    // GraphemeBreakTest.txt: "0061 0308 0062" -> (0, 2, 3).
    assert_eq!(segmenter.segment_utf16(&utf16("a\u{0308}b")), vec![0, 2, 3]);

    // GraphemeBreakTest.txt: "000D 000A" forms one cluster -> (0, 2).
    assert_eq!(segmenter.segment_utf16(&utf16("\r\n")), vec![0, 2]);

    // One non-BMP scalar occupies two UTF-16 units and one cluster.
    assert_eq!(segmenter.segment_utf16(&utf16("\u{1F600}")), vec![0, 2]);

    // GraphemeBreakTest.txt RI pair: (0, 4) in UTF-16 units, not UTF-8 bytes.
    assert_eq!(
        segmenter.segment_utf16(&utf16("\u{1F1E6}\u{1F1E6}")),
        vec![0, 4]
    );

    // GraphemeBreakTest.txt: "094D 0308 200D" -> (0, 3).
    assert_eq!(
        segmenter.segment_utf16(&utf16("\u{094D}\u{0308}\u{200D}")),
        vec![0, 3]
    );
}

#[test]
fn segmenter_word_utf16_boundaries_and_word_like_flags() {
    let segmenter = WordSegmenter::new();
    assert!(segmenter.segment_utf16(&[]).is_empty());

    let ascii = segmenter.segment_utf16(&utf16("hello world 123"));
    let spans: Vec<(usize, usize, bool)> = ascii
        .iter()
        .map(|segment| (segment.start, segment.end, segment.is_word_like))
        .collect();
    // word.rs doc example boundaries plus the Number word type.
    assert_eq!(
        spans,
        vec![
            (0, 5, true),
            (5, 6, false),
            (6, 11, true),
            (11, 12, false),
            (12, 15, true),
        ]
    );

    // word_rule_status.rs: "one." -> [0, 3, 4], Letter then punctuation.
    let trailing = segmenter.segment_utf16(&utf16("one."));
    let spans: Vec<(usize, usize, bool)> = trailing
        .iter()
        .map(|segment| (segment.start, segment.end, segment.is_word_like))
        .collect();
    assert_eq!(spans, vec![(0, 3, true), (3, 4, false)]);

    // word_rule_status.rs dictionary breaks for Thai re-expressed in UTF-16
    // units: UTF-8 [0, 12, 21, 33, 42] -> UTF-16 [0, 4, 7, 11, 14].
    let thai = segmenter.segment_utf16(&utf16("ภาษาไทยภาษาไทย"));
    let spans: Vec<(usize, usize)> = thai
        .iter()
        .map(|segment| (segment.start, segment.end))
        .collect();
    assert_eq!(spans, vec![(0, 4), (4, 7), (7, 11), (11, 14)]);
    assert!(
        thai.iter().all(|segment| segment.is_word_like),
        "Thai dictionary words are word-like"
    );

    // word.rs doc example: "ทุกสองสัปดาห์" -> UTF-8 [0, 9, 18, 39] -> UTF-16
    // [0, 3, 6, 13].
    let doc_thai = segmenter.segment_utf16(&utf16("ทุกสองสัปดาห์"));
    let spans: Vec<(usize, usize)> = doc_thai
        .iter()
        .map(|segment| (segment.start, segment.end))
        .collect();
    assert_eq!(spans, vec![(0, 3), (3, 6), (6, 13)]);

    // word.rs doc example: "こんにちは世界" -> UTF-8 [0, 15, 21] -> UTF-16
    // [0, 5, 7].
    let japanese = segmenter.segment_utf16(&utf16("こんにちは世界"));
    let spans: Vec<(usize, usize)> = japanese
        .iter()
        .map(|segment| (segment.start, segment.end))
        .collect();
    assert_eq!(spans, vec![(0, 5), (5, 7)]);

    // WordBreakTest.txt "a\u{0308}\u{200D}\u{0308}b" -> [0, 5] (one word):
    // combining marks and ZWJ extend the word run.
    let combined = segmenter.segment_utf16(&utf16("a\u{0308}\u{200D}\u{0308}b"));
    let spans: Vec<(usize, usize)> = combined
        .iter()
        .map(|segment| (segment.start, segment.end))
        .collect();
    assert_eq!(spans, vec![(0, 5)]);
    assert!(combined[0].is_word_like);

    // WordBreakTest.txt digits "00" -> [0, 2] and word_rule_status.rs reports
    // "123" as a single Number segment (12..15 in "hello world 123").
    let number = segmenter.segment_utf16(&utf16("00"));
    assert_eq!(number.len(), 1);
    assert_eq!((number[0].start, number[0].end), (0, 2));
    assert!(number[0].is_word_like, "numbers are word-like");
}

#[test]
fn segmenter_sentence_boundaries_and_granularity_contrast() {
    let segmenter = SentenceSegmenter::new();
    assert!(segmenter.segment_utf16(&[]).is_empty());

    // sentence.rs doc example: a semicolon is not a sentence break.
    let one = segmenter.segment_utf16(&utf16("hello; world"));
    assert_eq!(one.len(), 1);
    assert_eq!((one[0].start, one[0].end), (0, 12));

    // SentenceBreakTest.txt fixture "U.S.A\u{0300}? He" -> [0, 8, 10]: the
    // question mark plus following upper-case letter ends the sentence.
    let input = utf16("U.S.A\u{0300}? He");
    let two = segmenter.segment_utf16(&input);
    let spans: Vec<(usize, usize)> = two
        .iter()
        .map(|segment| (segment.start, segment.end))
        .collect();
    assert_eq!(spans, vec![(0, 8), (8, 10)]);

    // The same input splits per granularity: the grapheme segmenter breaks
    // inside "a\u{0308}b" ([0, 2, 3] fixture), the word segmenter keeps one
    // word spanning the whole run ("a\u{0308}\u{200D}\u{0308}b" -> [0, 5]).
    assert_eq!(
        GraphemeSegmenter::new().segment_utf16(&utf16("a\u{0308}b")),
        vec![0, 2, 3]
    );
    let word = WordSegmenter::new().segment_utf16(&utf16("a\u{0308}\u{200D}\u{0308}b"));
    assert_eq!((word[0].start, word[0].end), (0, 5));
}

// ---------------------------------------------------------------------------
// Intl.Collator: sensitivity levels, numeric, case-first, punctuation, usage.
// ---------------------------------------------------------------------------

#[test]
fn collator_sensitivity_levels_follow_ecma402() {
    // icu_collator 2.4.1 src/lib.rs and src/options.rs doc assertions.
    let primary = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            sensitivity: CollatorSensitivity::Base,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        primary.compare("A", "Ⓐ"),
        std::cmp::Ordering::Equal,
        "base ignores case and symbol form on the primary level"
    );
    assert_eq!(primary.compare("a", "b"), std::cmp::Ordering::Less);

    let secondary = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            sensitivity: CollatorSensitivity::Accent,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(secondary.compare("as", "às"), std::cmp::Ordering::Less);
    assert_eq!(
        secondary.compare("ao", "Ao"),
        std::cmp::Ordering::Equal,
        "accent strength ignores case"
    );

    let tertiary = IntlCollator::new("en", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(tertiary.compare("ao", "Ao"), std::cmp::Ordering::Less);

    let case_sensitivity = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            sensitivity: CollatorSensitivity::Case,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        case_sensitivity.compare("dejavu", "dejAvu"),
        std::cmp::Ordering::Less,
        "case level distinguishes case"
    );
    assert_eq!(
        case_sensitivity.compare("dejavu", "déjavu"),
        std::cmp::Ordering::Equal,
        "case level ignores accents"
    );
}

#[test]
fn collator_numeric_ordering() {
    let numeric = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            numeric: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(numeric.compare("a10b", "a2b"), std::cmp::Ordering::Greater);
    // The resolved option is the pinned ICU4X enum; its derived Debug name is
    // the stable observable in this crate (the harness cannot name the type).
    assert_eq!(format!("{:?}", numeric.resolved_numeric()), "True");

    let plain = IntlCollator::new("en", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(plain.compare("a10b", "a2b"), std::cmp::Ordering::Less);
    assert_eq!(format!("{:?}", plain.resolved_numeric()), "False");
}

#[test]
fn collator_case_first() {
    let upper_first = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            case_first: CollatorCaseFirst::Upper,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        upper_first.compare("AB", "ab"),
        std::cmp::Ordering::Less,
        "caseFirst=upper sorts uppercase first"
    );

    let lower_first = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            case_first: CollatorCaseFirst::Lower,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        lower_first.compare("ab", "AB"),
        std::cmp::Ordering::Less,
        "caseFirst=lower sorts lowercase first"
    );
}

#[test]
fn collator_ignore_punctuation_uses_shifted_handling() {
    let ignored = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            ignore_punctuation: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        ignored.compare("di Silva", "diSilva"),
        std::cmp::Ordering::Equal
    );
    assert_eq!(ignored.compare("U.S.A.", "USA"), std::cmp::Ordering::Equal);

    let kept = IntlCollator::new("en", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(
        kept.compare("U.S.A.", "USA"),
        std::cmp::Ordering::Less,
        "punctuation is significant without shifted handling"
    );
}

#[test]
fn collator_tailoring_and_strength_resolution() {
    // lib.rs doc: es-u-co-trad "pollo" > "polvo" at primary strength, while
    // English rules give the opposite order.
    let traditional = IntlCollator::new(
        "es-u-co-trad",
        &CollatorOptionsIn {
            sensitivity: CollatorSensitivity::Base,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        traditional.compare("pollo", "polvo"),
        std::cmp::Ordering::Greater
    );
    let english = IntlCollator::new(
        "en",
        &CollatorOptionsIn {
            sensitivity: CollatorSensitivity::Base,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(english.compare("pollo", "polvo"), std::cmp::Ordering::Less);

    // The intl module re-exports the ICU strength type as `IcuStrength`; the
    // variant identity is asserted through Debug so the test compiles without
    // naming the ICU crate directly.
    assert_eq!(
        format!(
            "{:?}",
            IntlCollator::new("en", &CollatorOptionsIn::default())
                .unwrap()
                .resolved_strength()
        ),
        "Tertiary",
        "variant sensitivity resolves to tertiary strength"
    );
    assert_eq!(
        format!(
            "{:?}",
            IntlCollator::new(
                "en",
                &CollatorOptionsIn {
                    sensitivity: CollatorSensitivity::Base,
                    ..Default::default()
                },
            )
            .unwrap()
            .resolved_strength()
        ),
        "Primary"
    );
}

#[test]
fn collator_search_usage_uses_search_collation() {
    // ECMA-402 10.1.1 usage: "search"; test262 intl402/Collator/usage-de.js
    // pins German ordering: sort orders ["Ä", "AE"], search orders ["AE", "Ä"].
    // The search collation comes from the official ICU4X datagen blob
    // (REQ-BAOJS-026).
    let sort = IntlCollator::new("de", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(sort.compare("\u{00C4}", "AE"), std::cmp::Ordering::Less);

    let search = IntlCollator::new(
        "de",
        &CollatorOptionsIn {
            usage: CollatorUsage::Search,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(search.compare("AE", "\u{00C4}"), std::cmp::Ordering::Less);
    assert_eq!(search.resolved_collation(), "default");
    assert_eq!(search.requested_options().usage, CollatorUsage::Search);
    assert_eq!(
        search.requested_options().sensitivity,
        CollatorSensitivity::Variant
    );
    assert!(!search.requested_options().ignore_punctuation);

    // node v26.13.1 oracle: JS-level resolvedOptions for usage "search".
    let lines = run("var search = new Intl.Collator('de', {usage: 'search'});\n\
         var ro = search.resolvedOptions();\n\
         console.log(ro.usage);\n\
         console.log(ro.sensitivity);\n\
         console.log(ro.ignorePunctuation);\n\
         console.log(ro.collation);\n\
         var arr = ['AE', '\\u00C4'];\n\
         if (search.compare(arr[0], arr[1]) > 0) {\n\
           var t = arr[0];\n\
           arr[0] = arr[1];\n\
           arr[1] = t;\n\
         }\n\
         console.log(arr.join('|'));\n")
    .unwrap();
    assert_eq!(lines, vec!["search", "variant", "false", "default", "AE|Ä"]);
}

#[test]
fn collator_collation_extension_masking_and_resolution() {
    // ECMA-402 §9.2.7 / §10.2.3: `-u-co-search` and a `collation: "search"`
    // option must never select the search table under usage "sort"; "search",
    // "standard" and unknown values resolve to "default"; supported
    // tailorings are applied and echoed.
    let masked = IntlCollator::new("de-u-co-search", &CollatorOptionsIn::default()).unwrap();
    assert_eq!(masked.resolved_collation(), "default");
    assert_eq!(masked.compare("\u{00C4}", "AE"), std::cmp::Ordering::Less);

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

    let phonebk = IntlCollator::new(
        "de",
        &CollatorOptionsIn {
            collation: Some("phonebk".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(phonebk.resolved_collation(), "phonebk");
    let traditional = IntlCollator::new(
        "es",
        &CollatorOptionsIn {
            collation: Some("trad".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(traditional.resolved_collation(), "trad");

    // Ill-formed option value is a RangeError (InvalidValue).
    let malformed = IntlCollator::new(
        "de",
        &CollatorOptionsIn {
            collation: Some("phonebk-kn".to_owned()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(malformed, IntlError::InvalidValue(_)));
    // Invalid usage / sensitivity options are RangeError at the JS boundary;
    // invalid `co` extension values are ignored, not fatal.
    for source in [
        "new Intl.Collator('de', {usage: 'bogus'}).resolvedOptions();",
        "new Intl.Collator('de', {sensitivity: 'bogus'}).resolvedOptions();",
        "new Intl.Collator('de', {collation: 'phonebk-kn'}).resolvedOptions();",
    ] {
        let error = run(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Range, "{source}");
    }
    let lines = run(
        "console.log(new Intl.Collator('de-u-co-invalid').resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de', {collation: 'phonebk'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('de', {collation: 'bogus'}).resolvedOptions().collation);\n\
         console.log(new Intl.Collator('en-US-u-ka-noignore').resolvedOptions().locale);\n\
         console.log(new Intl.Collator('de-u-co-phonebk', {usage: 'search'}).resolvedOptions().locale);\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec!["default", "phonebk", "default", "en-US", "de-u-co-phonebk"]
    );
}

#[test]
fn collator_compare_utf16_handles_astral_and_lone_surrogates() {
    let collator = IntlCollator::new("en", &CollatorOptionsIn::default()).unwrap();
    // Astral scalars are compared through their code points, not code units.
    assert_eq!(
        collator.compare("\u{1F600}", "\u{1F600}"),
        std::cmp::Ordering::Equal
    );
    assert_eq!(
        collator.compare_utf16(&utf16("\u{1F1FA}\u{1F1F8}"), &utf16("\u{1F1FA}\u{1F1F8}")),
        std::cmp::Ordering::Equal
    );
    // icu_collator compare_utf16 doc: unpaired surrogates compare as U+FFFD,
    // so a lone surrogate equals the replacement character.
    assert_eq!(
        collator.compare_utf16(&[0xD800], &utf16("\u{FFFD}")),
        std::cmp::Ordering::Equal
    );
    // Cross-check the str and utf16 entry points agree on well-formed input.
    assert_eq!(
        collator.compare("résumé", "resume"),
        collator.compare_utf16(&utf16("résumé"), &utf16("resume"))
    );
}

// ---------------------------------------------------------------------------
// Intl.NumberFormat: grouping, digits, notation, unsupported styles.
// ---------------------------------------------------------------------------

fn format_number(locale: &str, value: &str) -> String {
    NumberFormat::new(locale, &NumberFormatOptions::default())
        .unwrap()
        .format_str(value)
        .unwrap()
}

#[test]
fn number_format_grouping_and_visible_fraction_digits() {
    assert_eq!(format_number("en-US", "1000"), "1,000");
    assert_eq!(format_number("en-US", "123456789"), "123,456,789");
    // icu_decimal docs: a 2-fraction-digit decimal keeps its trailing zero.
    assert_eq!(format_number("en-US", "2000.50"), "2,000.50");
    assert_eq!(format_number("en-US", "0.25"), "0.25");
    assert_eq!(format_number("en-US", "0"), "0");
}

#[test]
fn number_format_negative_values_and_grouping_strategies() {
    let negative = NumberFormat::new("en-US", &NumberFormatOptions::default())
        .unwrap()
        .format_str("-1234.5")
        .unwrap();
    assert_eq!(negative, "-1,234.5");

    let never = NumberFormat::new(
        "en-US",
        &NumberFormatOptions {
            use_grouping: NumberUseGrouping::Never,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(never.format_str("1000").unwrap(), "1000");

    // icu_decimal GroupingStrategy::Min2 docs: 1000 has no separator, 10000
    // does.
    let min2 = NumberFormat::new(
        "en-US",
        &NumberFormatOptions {
            use_grouping: NumberUseGrouping::Min2,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(min2.format_str("1000").unwrap(), "1000");
    assert_eq!(min2.format_str("10000").unwrap(), "10,000");
}

#[test]
fn number_format_locale_digits_and_grouping_shape() {
    // icu_decimal crate docs for Bangla and Thai.
    assert_eq!(format_number("bn", "1000007"), "১০,০০,০০৭");
    assert_eq!(format_number("th-u-nu-thai", "1000007"), "๑,๐๐๐,๐๐๗");
}

#[test]
fn number_format_always_grouping_matches_auto_for_decimal() {
    // icu_decimal options.rs: for DecimalFormatter, GroupingStrategy::Always
    // behaves exactly like Auto; both group 1000 as "1,000".
    let always = NumberFormat::new(
        "en-US",
        &NumberFormatOptions {
            use_grouping: NumberUseGrouping::Always,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(always.format_str("1000").unwrap(), "1,000");
    assert_eq!(always.format_str("999").unwrap(), "999");
}

#[test]
fn number_format_compact_notation() {
    // icu_decimal compact_formatter.rs crate docs (exact code points):
    // short_french 35_357_670 -> "35\u{a0}M", long_french 1000 -> "mille",
    // long_japanese 3535_7670 -> "3536万", long_bangla 3_53_57_670 ->
    // "৩.৫ কোটি", sv short 1234 -> "1,2\u{a0}tn", sv long 1234 -> "1,2 tusen"
    // (plain space in the long form).
    let short_french = NumberFormat::new(
        "fr",
        &NumberFormatOptions {
            notation: NumberNotation::CompactShort,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(short_french.format_str("35357670").unwrap(), "35\u{a0}M");

    let long_french = NumberFormat::new(
        "fr",
        &NumberFormatOptions {
            notation: NumberNotation::CompactLong,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(long_french.format_str("1000").unwrap(), "mille");
    assert_eq!(long_french.format_str("35357670").unwrap(), "35 millions");

    let long_japanese = NumberFormat::new(
        "ja",
        &NumberFormatOptions {
            notation: NumberNotation::CompactLong,
            ..Default::default()
        },
    )
    .unwrap();
    // The module passes GroupingStrategy::Auto (not the compact default Min2),
    // so the 4-digit significand 3536 is grouped (grouper.rs: Auto's
    // min_grouping is 1, so a 4-digit number has a separator). The magnitude
    // word 万 is unchanged from the doc example.
    assert_eq!(long_japanese.format_str("35357670").unwrap(), "3,536万");

    let long_bangla = NumberFormat::new(
        "bn",
        &NumberFormatOptions {
            notation: NumberNotation::CompactLong,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(long_bangla.format_str("35357670").unwrap(), "৩.৫ কোটি");

    let short_swedish = NumberFormat::new(
        "sv",
        &NumberFormatOptions {
            notation: NumberNotation::CompactShort,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(short_swedish.format_str("1234").unwrap(), "1,2\u{a0}tn");

    let long_swedish = NumberFormat::new(
        "sv",
        &NumberFormatOptions {
            notation: NumberNotation::CompactLong,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(long_swedish.format_str("1234").unwrap(), "1,2 tusen");
}

#[test]
fn number_format_percent_style_formats() {
    // Percent style scales the input by 100 and appends the locale's percent
    // sign (number.rs format_value: Percent arm multiply_pow10(2)).
    let percent = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Percent,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(percent.format(0.25).unwrap(), "25%");
    assert_eq!(percent.format(1.2345).unwrap(), "123%");
}

#[test]
fn number_format_currency_style_formats() {
    // Currency style delegates to ICU4X CurrencyFormatter::format_fixed_decimal;
    // en-US USD symbol renders two fraction digits (icu_experimental
    // currency/format.rs test_en_us: "$12,345.67" for 12345.67).
    let currency = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Currency,
            currency: Some("USD".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(currency.format(12345.67).unwrap(), "$12,345.67");
    assert_eq!(currency.format(123.0).unwrap(), "$123.00");
}

#[test]
fn number_format_scientific_and_engineering_notation_format() {
    // Host-composed scientific/engineering notation over DecimalFormatter
    // (number.rs scientific_string): magnitude 3 for 1234.5, already a
    // multiple of three, so both notations yield the same significand. The
    // exponent separator is upper-case `E` (ECMA-402 PartitionNumberPattern,
    // test262 engineering-scientific-en-US.js).
    let scientific = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            notation: NumberNotation::Scientific,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(scientific.format(1234.5).unwrap(), "1.235E3");

    let engineering = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            notation: NumberNotation::Engineering,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(engineering.format(1234.5).unwrap(), "1.235E3");
}

#[test]
fn number_format_unit_style_missing_and_valid() {
    // ECMA-402 SetNumberFormatUnitOptions: `style: "unit"` without a `unit`
    // option is a TypeError; the service layer surfaces it as a typed
    // MissingOption from `build_unit`, never as Unsupported.
    let error = NumberFormat::new(
        "en",
        &NumberFormatOptions {
            style: NumberFormatStyle::Unit,
            unit: None,
            ..Default::default()
        },
    )
    .unwrap_err();
    match error {
        IntlError::MissingOption(message) => {
            assert!(!message.is_empty(), "MissingOption must carry a message");
            assert!(
                message.contains("unit"),
                "message must name the required unit option: {message}"
            );
        }
        other => panic!("expected MissingOption, got {other:?}"),
    }

    // Sanctioned unit identifiers: a single unit (`kilometer`, present in
    // SANCTIONED_SINGLE_UNITS) and a `single-per-single` compound
    // (`meter-per-second`, both parts sanctioned) build a Unit formatter.
    for unit in ["kilometer", "meter-per-second"] {
        match NumberFormat::new(
            "en",
            &NumberFormatOptions {
                style: NumberFormatStyle::Unit,
                unit: Some(unit.to_owned()),
                ..Default::default()
            },
        ) {
            Ok(NumberFormat::Unit { .. }) => {}
            Ok(other) => panic!("unit `{unit}` must build a Unit formatter, got {other:?}"),
            Err(error) => panic!("sanctioned unit `{unit}` must construct, got {error:?}"),
        }
    }

    // `IsWellFormedUnitIdentifier` rejects non-sanctioned identifiers — CLDR
    // power ids (`square-meter`) and case variants (`Kilometer`) — with the
    // typed InvalidValue error from `UnitIdentifier::parse`.
    for unit in ["square-meter", "Kilometer"] {
        let error = NumberFormat::new(
            "en",
            &NumberFormatOptions {
                style: NumberFormatStyle::Unit,
                unit: Some(unit.to_owned()),
                ..Default::default()
            },
        )
        .unwrap_err();
        match error {
            IntlError::InvalidValue(message) => {
                assert!(!message.is_empty(), "InvalidValue must carry a message");
                assert!(
                    message.contains(unit),
                    "message must name the rejected unit identifier `{unit}`: {message}"
                );
            }
            other => panic!("expected InvalidValue for `{unit}`, got {other:?}"),
        }
    }
}

#[test]
fn number_format_invalid_values_and_locales_fail_closed() {
    let formatter = NumberFormat::new("en", &NumberFormatOptions::default()).unwrap();
    // fixed_decimal 0.7.3 parse rules (try_from_no_sign_utf8): empty input, a
    // bare sign, a trailing dot, thousands separators and stray symbols are
    // Syntax errors. A leading dot is explicitly accepted (the code comment
    // "We support strings like `0.x` and `.x`").
    for value in ["", "-", "5.", "1,000", "1..2", "abc", "1_000"] {
        assert!(
            matches!(formatter.format_str(value), Err(IntlError::InvalidValue(_))),
            "value {value:?} must be a typed InvalidValue error"
        );
    }
    assert_eq!(formatter.format_str(".5").unwrap(), "0.5");
    assert!(matches!(
        NumberFormat::new("en_US", &NumberFormatOptions::default()),
        Err(IntlError::LocaleParse(_))
    ));
}

// ---------------------------------------------------------------------------
// Intl.DateTimeFormat: dateStyle/timeStyle via the real JS surface.
// ---------------------------------------------------------------------------
fn fails(source: &str, kind: ErrorKind) {
    match run(source) {
        Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}\nscript:\n{source}"),
        Err(error) => assert_eq!(error.kind, kind, "{error}\nscript:\n{source}"),
    }
}

// The 2023-12-22T21:22:53Z sample below is the same instant the icu_datetime
// tests/simple_test.rs oracle pins (epoch milliseconds, since the engine has
// no `Date` builtin).

#[test]
fn datetime_format_date_styles_en() {
    // icu_datetime tests/simple_test.rs EXPECTED_DATE: YMD long/medium/short
    // for en on 2023-12-22 (the weekday belongs to YMDE, not YMD). The engine
    // has no Date builtin, so the ECMA-402 input is epoch milliseconds.
    let lines = run("var d = 1703280173000;\
         console.log(new Intl.DateTimeFormat('en', {dateStyle: 'long'}).format(d));\
         console.log(new Intl.DateTimeFormat('en', {dateStyle: 'medium'}).format(d));\
         console.log(new Intl.DateTimeFormat('en', {dateStyle: 'short'}).format(d));")
    .unwrap();
    assert_eq!(lines, vec!["December 22, 2023", "Dec 22, 2023", "12/22/23"]);
}

#[test]
fn datetime_format_date_styles_locale_ordering() {
    // simple_test.rs: fr uses day-month-year and a lowercase month; zh uses
    // year-month-day with CJK markers.
    let lines = run("var d = 1703280173000;\
         console.log(new Intl.DateTimeFormat('fr', {dateStyle: 'medium'}).format(d));\
         console.log(new Intl.DateTimeFormat('zh', {dateStyle: 'medium'}).format(d));\
         console.log(new Intl.DateTimeFormat('fr', {dateStyle: 'short'}).format(d));\
         console.log(new Intl.DateTimeFormat('zh', {dateStyle: 'short'}).format(d));")
    .unwrap();
    assert_eq!(
        lines,
        vec!["22 déc. 2023", "2023年12月22日", "22/12/2023", "2023/12/22"]
    );
}

#[test]
fn datetime_format_combined_date_and_time() {
    // simple_test.rs EXPECTED_DATETIME: YMDT medium+hms -> "Dec 22, 2023,
    // 9:22:53 PM", YMDT short+hm -> "12/22/23, 9:22 PM"; the host normalizes
    // ICU4X's U+202F day-period separator to ASCII space like V8/JSC. fr
    // medium+short time keeps a 24-hour clock: "22 déc. 2023, 21:22".
    let lines = run("var d = 1703280173000;\
         console.log(new Intl.DateTimeFormat('en', {dateStyle: 'medium', timeStyle: 'medium'}).format(d));\
         console.log(new Intl.DateTimeFormat('en', {dateStyle: 'short', timeStyle: 'short'}).format(d));\
         console.log(new Intl.DateTimeFormat('fr', {dateStyle: 'medium', timeStyle: 'short'}).format(d));")
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "Dec 22, 2023, 9:22:53 PM",
            "12/22/23, 9:22 PM",
            "22 déc. 2023, 21:22",
        ]
    );
}

#[test]
fn datetime_format_time_only() {
    // NoCalendarFormatter over fieldsets::T: medium keeps seconds, short drops
    // them (the module maps Medium -> TimePrecision::Second, Short -> Minute).
    // en day periods use ASCII space after host normalization; zh uses a
    // 24-hour clock without a day period (simple_test.rs shows "21:22:53").
    let lines = run("var d = 1703280173000;\
         console.log(new Intl.DateTimeFormat('en', {timeStyle: 'short'}).format(d));\
         console.log(new Intl.DateTimeFormat('en', {timeStyle: 'medium'}).format(d));\
         console.log(new Intl.DateTimeFormat('zh', {timeStyle: 'medium'}).format(d));")
    .unwrap();
    assert_eq!(lines, vec!["9:22 PM", "9:22:53 PM", "21:22:53"]);
}

#[test]
fn datetime_format_time_style_full_and_long_include_zone_name() {
    // test262 DateTimeFormat/prototype/format/timedatestyle-en.js: CLDR
    // timeStyle "full" uses `zzzz` (specific long zone name, UTC =>
    // "Coordinated Universal Time") and "long" uses `z` (specific short zone
    // name, UTC => "UTC"); medium/short show no zone name. Node v26.13.1
    // oracles for 1886-05-01T14:12:47Z with timeZone "UTC".
    let lines = run("var d = new Date('1886-05-01T14:12:47Z');\
         console.log(new Intl.DateTimeFormat('en-US', {timeStyle: 'full', timeZone: 'UTC'}).format(d));\
         console.log(new Intl.DateTimeFormat('en-US', {timeStyle: 'long', timeZone: 'UTC'}).format(d));\
         console.log(new Intl.DateTimeFormat('en-US', {timeStyle: 'medium', timeZone: 'UTC'}).format(d));\
         console.log(new Intl.DateTimeFormat('en-US', {timeStyle: 'short', timeZone: 'UTC'}).format(d));\
         console.log(new Intl.DateTimeFormat('en-US', {dateStyle: 'full', timeStyle: 'long', timeZone: 'UTC'}).format(d));\
         console.log(new Intl.DateTimeFormat('en-US', {timeStyle: 'full', timeZone: 'UTC'}).resolvedOptions().timeZoneName === undefined);")
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "2:12:47 PM Coordinated Universal Time",
            "2:12:47 PM UTC",
            "2:12:47 PM",
            "2:12 PM",
            "Saturday, May 1, 1886 at 2:12:47 PM UTC",
            "true",
        ]
    );
}

#[test]
fn datetime_format_invalid_combinations_and_values_are_typed() {
    // ECMA-402 FormatDateTime: an absent/`undefined` date argument is the
    // current time (`%Date.now%`), so `format()` succeeds with one non-empty
    // line; the Invalid time value RangeError is reserved for a non-finite
    // ToNumber result (asserted below). Node v26.13.1 returns a non-empty
    // string for `.format()`, and the same-wave
    // intl_datetime_residual_g9c.rs `datetime_format_undefined_date_uses_current_time`
    // pins this contract on the service surface.
    let current =
        run("console.log(new Intl.DateTimeFormat('en', {dateStyle: 'medium'}).format());").unwrap();
    assert_eq!(
        current.len(),
        1,
        "format() logs exactly one line: {current:?}"
    );
    assert!(
        !current[0].is_empty(),
        "format() must yield a non-empty string"
    );
    fails(
        "new Intl.DateTimeFormat('en', {dateStyle: 'medium'}).format(NaN);",
        ErrorKind::Range,
    );
    // An unknown locale tag surfaces as RangeError through the Intl binding.
    fails(
        "new Intl.DateTimeFormat('en_US', {dateStyle: 'medium'});",
        ErrorKind::Range,
    );
    fails(
        "new Intl.DateTimeFormat('en', {dateStyle: 'waytoolong'});",
        ErrorKind::Range,
    );
    // timeZone/timeZoneName are implemented (jiff IANA TZDB + ICU4X 2.4 zone
    // fieldsets): the default timeZone is the pinned UTC, explicit IANA zones
    // convert the instant, and unknown zones are the specified RangeError.
    let lines = run("var utc = new Intl.DateTimeFormat('en', {timeZone: 'UTC', dateStyle: 'medium'});\
         console.log(utc.resolvedOptions().timeZone);\
         console.log(utc.format(1703280173000));\
         var tokyo = new Intl.DateTimeFormat('en', {timeZone: 'Asia/Tokyo', dateStyle: 'medium'});\
         console.log(tokyo.resolvedOptions().timeZone);\
         console.log(tokyo.format(1703280173000));\
         console.log(new Intl.DateTimeFormat('en', {dateStyle: 'medium'}).resolvedOptions().timeZone);")
    .unwrap();
    assert_eq!(
        lines,
        vec!["UTC", "Dec 22, 2023", "Asia/Tokyo", "Dec 23, 2023", "UTC"]
    );
    fails(
        "new Intl.DateTimeFormat('en', {timeZone: 'Invalid/Zone'});",
        ErrorKind::Range,
    );
}

// ---------------------------------------------------------------------------
// Intl.PluralRules: cardinal/ordinal categories, visible-fraction distinction.
// ---------------------------------------------------------------------------

#[test]
fn plural_rules_cardinal_english() {
    let rules = IntlPluralRules::new_cardinal("en").unwrap();
    assert_eq!(rules.select_usize(1), PluralCategory::One);
    assert_eq!(rules.select_usize(2), PluralCategory::Other);
    assert_eq!(rules.select_usize(0), PluralCategory::Other);
    // CLDR: "1" is One but "1.0" (visible fraction digit 0) is Other.
    assert_eq!(rules.select_str("1").unwrap(), PluralCategory::One);
    assert_eq!(rules.select_str("1.0").unwrap(), PluralCategory::Other);
    assert_eq!(rules.select_str("0.5").unwrap(), PluralCategory::Other);
}

#[test]
fn plural_rules_cardinal_other_locales() {
    // icu_plurals crate docs and categories.json.
    let ru = IntlPluralRules::new_cardinal("ru").unwrap();
    assert_eq!(ru.select_usize(1), PluralCategory::One);
    assert_eq!(ru.select_usize(2), PluralCategory::Few);
    assert_eq!(ru.select_usize(5), PluralCategory::Many);

    let ja = IntlPluralRules::new_cardinal("ja").unwrap();
    assert_eq!(ja.select_usize(1), PluralCategory::Other);

    let fr = IntlPluralRules::new_cardinal("fr").unwrap();
    // CLDR fr: 0 and 1 are One, 2 is Other.
    assert_eq!(fr.select_usize(0), PluralCategory::One);
    assert_eq!(fr.select_usize(1), PluralCategory::One);
    assert_eq!(fr.select_usize(2), PluralCategory::Other);

    let pl = IntlPluralRules::new_cardinal("pl").unwrap();
    assert_eq!(pl.select_usize(1), PluralCategory::One);
    assert_eq!(pl.select_usize(2), PluralCategory::Few);
    assert_eq!(pl.select_usize(5), PluralCategory::Many);
}

#[test]
fn plural_rules_ordinal_english() {
    let rules = IntlPluralRules::new_ordinal("en").unwrap();
    assert_eq!(rules.select_usize(1), PluralCategory::One);
    assert_eq!(rules.select_usize(2), PluralCategory::Two);
    assert_eq!(rules.select_usize(3), PluralCategory::Few);
    assert_eq!(rules.select_usize(4), PluralCategory::Other);
    assert_eq!(rules.select_usize(11), PluralCategory::Other);
    assert_eq!(rules.select_usize(21), PluralCategory::One);
    assert_eq!(rules.select_usize(22), PluralCategory::Two);
}

#[test]
fn plural_rules_kind_dispatch_matches_constructors() {
    let cardinal = IntlPluralRules::new("en", PluralRuleKind::Cardinal).unwrap();
    let ordinal = IntlPluralRules::new("en", PluralRuleKind::Ordinal).unwrap();
    assert_eq!(cardinal.select_usize(2), PluralCategory::Other);
    assert_eq!(ordinal.select_usize(2), PluralCategory::Two);
    assert_ne!(
        cardinal.select_usize(3),
        ordinal.select_usize(3),
        "cardinal and ordinal disagree on 3"
    );
}

#[test]
fn plural_rules_invalid_values_and_locales_fail_closed() {
    let rules = IntlPluralRules::new_cardinal("en").unwrap();
    for value in ["", "x", "1..2"] {
        assert!(
            matches!(rules.select_str(value), Err(IntlError::InvalidValue(_))),
            "value {value:?} must be a typed InvalidValue error"
        );
    }
    assert!(matches!(
        IntlPluralRules::new_cardinal("bad tag"),
        Err(IntlError::LocaleParse(_))
    ));
}

// ---------------------------------------------------------------------------
// Intl.ListFormat: conjunction/disjunction/unit, style, arity, conditionals.
// ---------------------------------------------------------------------------

#[test]
fn list_format_en_conjunction_and_disjunction() {
    let and = IntlListFormat::new(
        "en",
        ListType::Conjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    assert_eq!(
        and.format(&["apples", "oranges", "pears"]),
        "apples, oranges, and pears"
    );
    assert_eq!(and.format(&["apples", "oranges"]), "apples and oranges");

    let or = IntlListFormat::new(
        "en",
        ListType::Disjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    assert_eq!(
        or.format(&["apples", "oranges", "pears"]),
        "apples, oranges, or pears"
    );
    assert_eq!(or.format(&["yes", "no"]), "yes or no");
}

#[test]
fn list_format_arity_and_unit_lists() {
    let unit = IntlListFormat::new(
        "en",
        ListType::Unit,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    // icu_list crate docs: unit list of measurements is a plain comma join.
    assert_eq!(unit.format(&["1ft", "2in"]), "1ft, 2in");

    let and =
        IntlListFormat::new("en", ListType::Conjunction, ListFormatOptions::default()).unwrap();
    // list_formatter.rs write_to: empty -> no output, single -> the element.
    assert_eq!(and.format(&[]), "");
    assert_eq!(and.format(&["solo"]), "solo");
}

#[test]
fn list_format_locale_conditionals() {
    // icu_list crate docs: Spanish "y" becomes "e" before an /i/ sound, Thai
    // uses หรือ, French uses et.
    let spanish = IntlListFormat::new(
        "es",
        ListType::Conjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    assert_eq!(
        spanish.format(&["España", "Suiza", "Italia"]),
        "España, Suiza e Italia"
    );

    let thai = IntlListFormat::new(
        "th",
        ListType::Disjunction,
        ListFormatOptions {
            style: Some(ListStyle::Short),
        },
    )
    .unwrap();
    assert_eq!(thai.format(&["1", "2", "3"]), "1, 2 หรือ 3");

    let french = IntlListFormat::new(
        "fr",
        ListType::Conjunction,
        ListFormatOptions {
            style: Some(ListStyle::Long),
        },
    )
    .unwrap();
    assert_eq!(
        french.format(&["Italie", "France", "Espagne", "Allemagne"]),
        "Italie, France, Espagne et Allemagne"
    );
}

#[test]
fn list_format_invalid_locale_fails_closed() {
    assert!(matches!(
        IntlListFormat::new(
            "bad tag",
            ListType::Conjunction,
            ListFormatOptions::default()
        ),
        Err(IntlError::LocaleParse(_))
    ));
}

// ---------------------------------------------------------------------------
// Unsupported surface: every gap carries a distinct typed reason; nothing
// pretends to succeed (REQ-BAOJS-007 "未接线不得伪装支持").
// ---------------------------------------------------------------------------

#[test]
fn unsupported_unit_style_is_typed() {
    // Unit style with an arbitrary unit string remains unsupported: ICU4X's
    // unit formatters need a closed-category CategorizedMeasureUnit and the
    // service layer rejects every unit option with the typed error
    // (number.rs NumberFormat::new, line 204-206).
    let error = UnsupportedApi::UnitStyle.error();
    expect_unsupported(error, UnsupportedReason::UnitFormat);
    let message = UnsupportedApi::UnitStyle.message();
    assert!(
        message.contains("UnitFormat"),
        "message must name its reason: {message}"
    );
    assert!(
        !UnsupportedApi::UnitStyle.explanation().is_empty(),
        "UnitStyle unsupported surface explains itself"
    );
}

#[test]
fn unsupported_reasons_are_not_interchangeable() {
    // A caller distinguishing FormatToParts from FormatRange must not be able
    // to match one with the other.
    assert_ne!(
        UnsupportedApi::FormatToParts.error(),
        UnsupportedApi::FormatRange.error()
    );
    assert_ne!(
        UnsupportedApi::ScientificNotation.error(),
        UnsupportedApi::EngineeringNotation.error()
    );
    // A typed Unsupported reason is distinct from a parse error carrying a
    // message.
    assert_ne!(
        UnsupportedApi::UnitStyle.error(),
        IntlError::LocaleParse("x".to_owned())
    );
}

// ---------------------------------------------------------------------------
// The `Intl` global is wired: `builtins::install` calls `install_intl`, which
// defines the namespace object, all nine constructors, and
// `getCanonicalLocales` on the realm global.
// ---------------------------------------------------------------------------

#[test]
fn intl_global_is_wired_in_the_js_realm() {
    // ECMA-402 §8: `Intl` is an ordinary object namespace.
    let lines = run("console.log(typeof Intl);").unwrap();
    assert_eq!(lines, vec!["object"]);

    // Every constructor is a function and reachable through the namespace.
    let lines = run("console.log(typeof Intl.NumberFormat);\
         console.log(typeof Intl.Collator);\
         console.log(typeof Intl.DateTimeFormat);\
         console.log(typeof Intl.PluralRules);\
         console.log(typeof Intl.ListFormat);\
         console.log(typeof Intl.Segmenter);\
         console.log(typeof Intl.DisplayNames);\
         console.log(typeof Intl.RelativeTimeFormat);\
         console.log(typeof Intl.Locale);")
    .unwrap();
    assert_eq!(lines, vec!["function"; 9]);

    // ECMA-402 §8.2.1 `Intl.getCanonicalLocales` canonicalizes and dedupes an
    // input list; `sh` -> `sr-Latn` (UTS #35 alias), duplicate removed.
    let lines = run(
        "var tags = Intl.getCanonicalLocales(['sh', 'en-US', 'sh']);\
         console.log(tags.length);\
         console.log(tags[0]);\
         console.log(tags[1]);",
    )
    .unwrap();
    assert_eq!(lines, vec!["2", "sr-Latn", "en-US"]);

    // A lone string argument is one locale per CanonicalizeLocaleList.
    let lines = run("var tags = Intl.getCanonicalLocales('EN-us');\
         console.log(tags.length);\
         console.log(tags[0]);")
    .unwrap();
    assert_eq!(lines, vec!["1", "en-US"]);
}

// ---------------------------------------------------------------------------
// JS UTF-16 semantics the Intl wiring must build on: string length and code
// units reflect UTF-16, matching the segmenter's unit contract.
// ---------------------------------------------------------------------------

struct Recording(Rc<RefCell<Vec<String>>>);

impl HostHooks for Recording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn run(source: &str) -> Result<Vec<String>, baojs_interpreter::Error> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    execute_with_host(source, Box::new(Recording(lines.clone())))?;
    Ok(lines.borrow().clone())
}

#[test]
fn js_strings_measure_utf16_units() {
    let lines = run("console.log('\\uD83D\\uDE00'.length);\
         console.log('a\\u0301'.length);\
         console.log('a\\uD83C\\uDDE6\\uD83C\\uDDE7'.length);")
    .unwrap();
    // An astral scalar is a surrogate pair (2 units); 'a' + combining accent
    // is 2 units; 'a' + two regional indicators is 1 + 2 + 2 = 5 units.
    assert_eq!(lines, vec!["2", "2", "5"]);
}

#[test]
fn js_char_at_indexes_utf16_code_units() {
    // charAt indexes UTF-16 code units, so an astral scalar yields two
    // half-surrogate characters and an out-of-range index is "".
    let lines = run("var s = '\\uD83D\\uDE00';\
         console.log(s.charAt(0).length);\
         console.log(s.charAt(1).length);\
         console.log(s.charAt(2).length);\
         console.log(s.charAt(0) === '\\uD83D');")
    .unwrap();
    assert_eq!(lines, vec!["1", "1", "0", "true"]);
}

#[test]
fn js_string_iteration_is_by_code_point() {
    // String.prototype[Symbol.iterator] yields one code point per step, so a
    // surrogate pair counts once (mirrors the segmenter grapheme contract).
    // builtins.rs string_iterator_next advances by 2 for a valid surrogate
    // pair. Driving the iterator via `next()` keeps the assertion independent
    // of for-of compilation details.
    let lines = run("var it = '\\uD83D\\uDE00a'[Symbol.iterator]();\
         var first = it.next();\
         var second = it.next();\
         var third = it.next();\
         console.log(first.value.length);\
         console.log(second.value);\
         console.log(third.done);")
    .unwrap();
    // The first value is the full 2-unit surrogate pair; the second is 'a';
    // the third call is done.
    assert_eq!(lines, vec!["2", "a", "true"]);
}

#[test]
fn realm_intl_namespace_is_stable_when_read_again() {
    // The namespace is installed once per realm and stable across reads: two
    // separate scripts and repeated probes observe the same object shape.
    let lines = run("console.log(typeof Intl);\
         console.log(typeof Intl === 'object');\
         console.log(typeof Intl);")
    .unwrap();
    assert_eq!(lines, vec!["object", "true", "object"]);

    // Reading a constructor produces a callable value, not a ReferenceError.
    let lines = run("var ctor = Intl.NumberFormat;\
         console.log(typeof ctor);\
         console.log(ctor === Intl.NumberFormat);")
    .unwrap();
    assert_eq!(lines, vec!["function", "true"]);
}

#[test]
fn intl_locale_numeric_property_is_boolean() {
    // ECMA-402 §14.4: `Intl.Locale.prototype.numeric` is a boolean.
    // The service layer maps the bare `kn` keyword onto `has_keyword` (true)
    // and an absent keyword onto false (js_locale.rs: locale_numeric).
    let lines = run("var withKn = new Intl.Locale('en-u-kn');\
         var without = new Intl.Locale('en');\
         console.log(typeof withKn.numeric);\
         console.log(withKn.numeric);\
         console.log(typeof without.numeric);\
         console.log(without.numeric);")
    .unwrap();
    assert_eq!(lines, vec!["boolean", "true", "boolean", "false"]);
}

// ---------------------------------------------------------------------------
// DisplayNames: all seven ECMA-402 types via the service layer and the JS
// surface, plus the fallback rule, parse, and the currencySign accounting path.
// ---------------------------------------------------------------------------

#[test]
fn display_names_seven_types_resolve_against_cldr_and_icu4x() {
    use baojs_interpreter::intl::DisplayNames as Dn;
    use baojs_interpreter::intl::DisplayNamesFallback as Fallback;
    use baojs_interpreter::intl::DisplayNamesStyle as Style;
    use baojs_interpreter::intl::DisplayNamesType as Type;

    let dn = |locale: &str, kind: Type, fallback: Fallback| {
        Dn::new(locale.to_owned(), kind, Style::Long, fallback)
    };

    // ICU4X-backed types (language, region, script, variant).
    assert_eq!(
        dn("en", Type::Language, Fallback::Code)
            .of("en")
            .unwrap()
            .as_deref(),
        Some("English")
    );
    assert_eq!(
        dn("en", Type::Language, Fallback::Code)
            .of("fr")
            .unwrap()
            .as_deref(),
        Some("French")
    );
    assert_eq!(
        dn("zh", Type::Language, Fallback::Code)
            .of("en")
            .unwrap()
            .as_deref(),
        Some("英语")
    );
    assert_eq!(
        dn("en", Type::Region, Fallback::Code)
            .of("US")
            .unwrap()
            .as_deref(),
        Some("United States")
    );
    assert_eq!(
        dn("en", Type::Region, Fallback::Code)
            .of("GB")
            .unwrap()
            .as_deref(),
        Some("United Kingdom")
    );
    assert_eq!(
        dn("zh", Type::Region, Fallback::Code)
            .of("US")
            .unwrap()
            .as_deref(),
        Some("美国")
    );
    assert_eq!(
        dn("en", Type::Script, Fallback::Code)
            .of("Latn")
            .unwrap()
            .as_deref(),
        Some("Latin")
    );
    assert_eq!(
        dn("en", Type::Script, Fallback::Code)
            .of("Cyrl")
            .unwrap()
            .as_deref(),
        Some("Cyrillic")
    );
    assert_eq!(
        dn("zh", Type::Script, Fallback::Code)
            .of("Latn")
            .unwrap()
            .as_deref(),
        Some("拉丁文")
    );
    assert_eq!(
        dn("en", Type::Variant, Fallback::Code)
            .of("posix")
            .unwrap()
            .as_deref(),
        Some("Computer")
    );
    assert_eq!(
        dn("en", Type::Variant, Fallback::Code)
            .of("valencia")
            .unwrap()
            .as_deref(),
        Some("Valencian")
    );

    // CLDR-table-backed types (currency, calendar, dateTimeField).
    assert_eq!(
        dn("en", Type::Currency, Fallback::Code)
            .of("USD")
            .unwrap()
            .as_deref(),
        Some("US Dollar")
    );
    assert_eq!(
        dn("en", Type::Currency, Fallback::Code)
            .of("EUR")
            .unwrap()
            .as_deref(),
        Some("Euro")
    );
    assert_eq!(
        dn("en", Type::Currency, Fallback::Code)
            .of("JPY")
            .unwrap()
            .as_deref(),
        Some("Japanese Yen")
    );
    assert_eq!(
        dn("zh", Type::Currency, Fallback::Code)
            .of("USD")
            .unwrap()
            .as_deref(),
        Some("美元")
    );
    assert_eq!(
        dn("zh", Type::Currency, Fallback::Code)
            .of("CNY")
            .unwrap()
            .as_deref(),
        Some("人民币")
    );
    assert_eq!(
        dn("fr", Type::Currency, Fallback::Code)
            .of("USD")
            .unwrap()
            .as_deref(),
        Some("dollar des États-Unis")
    );
    assert_eq!(
        dn("en", Type::Calendar, Fallback::Code)
            .of("gregory")
            .unwrap()
            .as_deref(),
        Some("Gregorian Calendar")
    );
    assert_eq!(
        dn("en", Type::Calendar, Fallback::Code)
            .of("buddhist")
            .unwrap()
            .as_deref(),
        Some("Buddhist Calendar")
    );
    assert_eq!(
        dn("zh", Type::Calendar, Fallback::Code)
            .of("gregory")
            .unwrap()
            .as_deref(),
        Some("公历")
    );
    assert_eq!(
        dn("fr", Type::Calendar, Fallback::Code)
            .of("gregory")
            .unwrap()
            .as_deref(),
        Some("calendrier grégorien")
    );
    assert_eq!(
        dn("de", Type::Calendar, Fallback::Code)
            .of("gregory")
            .unwrap()
            .as_deref(),
        Some("Gregorianischer Kalender")
    );
    assert_eq!(
        dn("en", Type::DateTimeField, Fallback::Code)
            .of("year")
            .unwrap()
            .as_deref(),
        Some("year")
    );
    assert_eq!(
        dn("en", Type::DateTimeField, Fallback::Code)
            .of("month")
            .unwrap()
            .as_deref(),
        Some("month")
    );
    assert_eq!(
        dn("en", Type::DateTimeField, Fallback::Code)
            .of("weekOfYear")
            .unwrap()
            .as_deref(),
        Some("week")
    );
    assert_eq!(
        dn("en", Type::DateTimeField, Fallback::Code)
            .of("dayPeriod")
            .unwrap()
            .as_deref(),
        Some("AM/PM")
    );
    assert_eq!(
        dn("zh", Type::DateTimeField, Fallback::Code)
            .of("year")
            .unwrap()
            .as_deref(),
        Some("年")
    );
    assert_eq!(
        dn("zh", Type::DateTimeField, Fallback::Code)
            .of("month")
            .unwrap()
            .as_deref(),
        Some("月")
    );
    assert_eq!(
        dn("fr", Type::DateTimeField, Fallback::Code)
            .of("year")
            .unwrap()
            .as_deref(),
        Some("année")
    );
    assert_eq!(
        dn("de", Type::DateTimeField, Fallback::Code)
            .of("year")
            .unwrap()
            .as_deref(),
        Some("Jahr")
    );

    // Locale fallback chain: an unregistered locale falls back to the English
    // CLDR data, and unknown codes follow the fallback option.
    let locale_fallback = baojs_interpreter::intl::DisplayNames::new(
        "xx".to_owned(),
        Type::Currency,
        baojs_interpreter::intl::DisplayNamesStyle::Long,
        Fallback::Code,
    );
    assert_eq!(
        locale_fallback.of("USD").unwrap().as_deref(),
        Some("US Dollar")
    );
    assert_eq!(locale_fallback.of("XYZ").unwrap().as_deref(), Some("XYZ"));
    let none_fallback = baojs_interpreter::intl::DisplayNames::new(
        "xx".to_owned(),
        Type::Currency,
        baojs_interpreter::intl::DisplayNamesStyle::Long,
        Fallback::None,
    );
    assert_eq!(none_fallback.of("XYZ").unwrap(), None);
}

#[test]
fn display_names_type_and_style_parse() {
    use baojs_interpreter::intl::DisplayNamesFallback as Fallback;
    use baojs_interpreter::intl::DisplayNamesStyle as Style;
    use baojs_interpreter::intl::DisplayNamesType as Type;
    for (text, kind) in [
        ("language", Type::Language),
        ("region", Type::Region),
        ("script", Type::Script),
        ("currency", Type::Currency),
        ("calendar", Type::Calendar),
        ("dateTimeField", Type::DateTimeField),
        ("variant", Type::Variant),
    ] {
        assert_eq!(Type::parse(text), Some(kind));
        assert_eq!(kind.as_str(), text);
    }
    assert_eq!(Type::parse("bogus"), None);
    assert_eq!(Type::parse("dateTime"), None);
    for style_text in ["long", "short", "narrow"] {
        assert!(Style::parse(style_text).is_some());
    }
    assert!(Style::parse("wide").is_none());
    assert_eq!(Fallback::Code, Fallback::Code);
    assert_ne!(Fallback::Code, Fallback::None);
}

#[test]
fn display_names_style_short_uses_icu_short_names() {
    use baojs_interpreter::intl::DisplayNamesFallback as Fallback;
    use baojs_interpreter::intl::DisplayNamesStyle as Style;
    use baojs_interpreter::intl::DisplayNamesType as Type;
    let dn = baojs_interpreter::intl::DisplayNames::new(
        "en-001".to_owned(),
        Type::Region,
        Style::Short,
        Fallback::Code,
    );
    assert_eq!(dn.of("BA").unwrap().as_deref(), Some("Bosnia"));
}

#[test]
fn display_names_js_resolves_all_seven_types() {
    let lines = run(
        "var lang = new Intl.DisplayNames(['en'], {type: 'language'});\n\
        console.log(lang.of('en'));\n\
        console.log(lang.of('fr'));\n\
        var region = new Intl.DisplayNames(['en'], {type: 'region'});\n\
        console.log(region.of('US'));\n\
        var script = new Intl.DisplayNames(['en'], {type: 'script'});\n\
        console.log(script.of('Latn'));\n\
        var variant = new Intl.DisplayNames(['en'], {type: 'variant'});\n\
        console.log(variant.of('valencia'));\n\
        var currency = new Intl.DisplayNames(['en'], {type: 'currency'});\n\
        console.log(currency.of('USD'));\n\
        var calendar = new Intl.DisplayNames(['en'], {type: 'calendar'});\n\
        console.log(calendar.of('gregory'));\n\
        var dtf = new Intl.DisplayNames(['en'], {type: 'dateTimeField'});\n\
        console.log(dtf.of('year'));\n\
        console.log(dtf.of('weekOfYear'));",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "English",
            "French",
            "United States",
            "Latin",
            "Valencian",
            "US Dollar",
            "Gregorian Calendar",
            "year",
            "week",
        ]
    );
}

#[test]
fn display_names_js_resolved_options_and_fallback() {
    let lines = run("var dn = new Intl.DisplayNames(['en'], {type: 'region', style: 'short', fallback: 'none'});\n\
        var o = dn.resolvedOptions();\n\
        console.log(o.type);\n\
        console.log(o.style);\n\
        console.log(o.fallback);\n\
        console.log(o.locale);\n\
        var def = new Intl.DisplayNames(['en'], {type: 'currency'});\n\
        console.log(def.of('XYZ'));\n\
        console.log(def.resolvedOptions().style);\n\
        console.log(def.resolvedOptions().fallback);")
    .unwrap();
    assert_eq!(
        lines,
        vec!["region", "short", "none", "en", "XYZ", "long", "code"]
    );
}

#[test]
fn display_names_js_rejects_missing_or_invalid_type() {
    fails("new Intl.DisplayNames(['en'], {});", ErrorKind::Type);
    fails(
        "new Intl.DisplayNames(['en'], {type: 'bogus'});",
        ErrorKind::Range,
    );
    fails(
        "new Intl.DisplayNames(['en'], {type: 'language', style: 'bogus'});",
        ErrorKind::Range,
    );
    fails(
        "new Intl.DisplayNames(['en'], {type: 'language', fallback: 'bogus'});",
        ErrorKind::Range,
    );
}

#[test]
fn number_format_js_currency_sign_accounting() {
    let lines = run("var acct = new Intl.NumberFormat('en', {style: 'currency', currency: 'USD', currencySign: 'accounting'});\n\
        var std = new Intl.NumberFormat('en', {style: 'currency', currency: 'USD'});\n\
        console.log(acct.format(-1));\n\
        console.log(acct.format(1));\n\
        console.log(acct.resolvedOptions().currencySign);\n\
        console.log(std.format(-1));\n\
        console.log(std.resolvedOptions().currencySign);")
    .unwrap();
    assert_eq!(
        lines,
        vec!["($1.00)", "$1.00", "accounting", "-$1.00", "standard"]
    );
}

#[test]
fn number_format_js_rejects_missing_currency_code() {
    fails(
        "new Intl.NumberFormat('en', {style: 'currency'});",
        ErrorKind::Type,
    );
}

// ---------------------------------------------------------------------------
// Intl.DateTimeFormat: residual gap closures (calendar-period + time/zone,
// default date fields, time-only, era, year+day best fit).
// ---------------------------------------------------------------------------
#[test]
fn datetime_format_calendar_period_zone_composition() {
    // node v26.13.1 oracles (en, America/Los_Angeles, 1626030000000 ms =
    // 2021-07-11T19:00Z = 2021-07-11 12:00 PDT) for the ICU4X baked glue
    // joins: DateTime medium/short "{1}, {0}", long "{1} at {0}"; the
    // calendar-period date formatter and the zone formatter are separate
    // ICU4X fieldsets composed with that glue (date in slot 1, time or zone
    // in slot 0). Time uses ASCII space before AM/PM after host
    // normalization of ICU4X's U+202F (matching V8/JSC).
    let lines = run(
        "var LA = 'America/Los_Angeles';\n\
         var d = 1626030000000;\n\
         console.log(new Intl.DateTimeFormat('en', {year: 'numeric', timeZoneName: 'short', timeZone: LA}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {month: 'long', timeZoneName: 'short', timeZone: LA}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {year: 'numeric', month: 'long', timeZoneName: 'short', timeZone: LA}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {year: 'numeric', timeZoneName: 'long', timeZone: LA}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {year: 'numeric', hour: 'numeric', timeZone: LA}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {year: 'numeric', hour: 'numeric', timeZoneName: 'short', timeZone: LA}).format(d));\n\
         var f = new Intl.DateTimeFormat('en', {year: 'numeric', month: 'long', timeZoneName: 'short', timeZone: LA});\n\
         var parts = f.formatToParts(d);\n\
         var desc = [];\n\
         var joined = '';\n\
         for (var i = 0; i < parts.length; i++) {\n\
             desc.push(parts[i].type + ':' + parts[i].value);\n\
             joined = joined + parts[i].value;\n\
         }\n\
         console.log(desc.join('|'));\n\
         console.log(joined === f.format(d));\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "2021, PDT",
            "July at PDT",
            "July 2021 at PDT",
            "2021, Pacific Daylight Time",
            "2021, 12 PM",
            "2021, 12 PM PDT",
            "month:July|literal: |year:2021|literal: at |timeZoneName:PDT",
            "true",
        ]
    );
}

#[test]
fn datetime_format_calendar_period_zone_range() {
    // node v26.13.1 formatRange oracles (en, America/Los_Angeles):
    // jul11 = 2021-07-11T19:00Z (12:00 PDT), jul12 = 2021-07-12T19:00Z,
    // aug11 = 2021-08-11T19:00Z, jul11_2022 = 2022-07-11T19:00Z,
    // jan11_2022 = 2022-01-11T19:00Z (11:00 PST).
    // The host-composed range collapses equal-granularity endpoints and
    // otherwise joins the full endpoint compositions with ICU4X range glue
    // "{0}\u{2009}–\u{2009}{1}".
    let lines = run(
        "var LA = 'America/Los_Angeles';\n\
         var jul11 = 1626030000000;\n\
         var jul12 = 1626116400000;\n\
         var aug11 = 1628708400000;\n\
         var jul11_2022 = 1657566000000;\n\
         var jan11_2022 = 1641927600000;\n\
         var year = new Intl.DateTimeFormat('en', {year: 'numeric', timeZoneName: 'short', timeZone: LA});\n\
         console.log(year.formatRange(jul11, jul12));\n\
         console.log(year.formatRange(jul11, jan11_2022));\n\
         var month = new Intl.DateTimeFormat('en', {month: 'long', timeZoneName: 'short', timeZone: LA});\n\
         console.log(month.formatRange(jul11, jul12));\n\
         console.log(month.formatRange(jul11, aug11));\n\
         console.log(month.formatRange(jul11, jul11_2022));\n\
         var ym = new Intl.DateTimeFormat('en', {year: 'numeric', month: 'long', timeZoneName: 'short', timeZone: LA});\n\
         console.log(ym.formatRange(jul11, jul12));\n\
         console.log(ym.formatRange(jul11, aug11));\n\
         var era = new Intl.DateTimeFormat('en', {era: 'short', year: 'numeric', timeZoneName: 'short', timeZone: LA});\n\
         console.log(era.formatRange(jul11, jan11_2022));\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "2021, PDT",
            "2021, PDT\u{2009}–\u{2009}2022, PST",
            "July at PDT",
            "July at PDT\u{2009}–\u{2009}August at PDT",
            "July at PDT\u{2009}–\u{2009}July at PDT",
            "July 2021 at PDT",
            "July 2021 at PDT\u{2009}–\u{2009}August 2021 at PDT",
            "2021 AD, PDT\u{2009}–\u{2009}2022 AD, PST",
        ]
    );
}

#[test]
fn datetime_format_default_fields_and_time_only() {
    // ECMA-402 ToDateTimeOptions: with no date/time fields, year/month/day
    // default to numeric; only genuinely time-only sets skip that default.
    // The default time zone is the pinned UTC, so 1626030000000 ms is
    // 7/11/2021; 1626051600000 ms is 2021-07-12T01:00Z = 7/12/2021 UTC but
    // 7/11/2021 18:00 PDT in America/Los_Angeles (node v26.13.1 oracles).
    let lines = run(
        "var d = 1626030000000;\n\
         var late = 1626051600000;\n\
         var plain = new Intl.DateTimeFormat('en');\n\
         console.log(plain.format(d));\n\
         console.log(plain.resolvedOptions().timeZone);\n\
         var ro = plain.resolvedOptions();\n\
         console.log(ro.year + '|' + ro.month + '|' + ro.day);\n\
         console.log(new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {timeZoneName: 'short', timeZone: 'America/Los_Angeles'}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {timeZoneName: 'long', timeZone: 'America/Los_Angeles'}).format(d));\n\
         var timeOnly = new Intl.DateTimeFormat('en', {hour: 'numeric', timeZoneName: 'short', timeZone: 'America/Los_Angeles'});\n\
         console.log(timeOnly.format(d));\n\
         console.log(timeOnly.resolvedOptions().year === undefined);\n\
         console.log(new Intl.DateTimeFormat('en', {timeZone: 'America/Los_Angeles'}).format(late));\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "7/11/2021",
            "UTC",
            "numeric|numeric|numeric",
            "7/11/2021",
            "7/11/2021, PDT",
            "7/11/2021, Pacific Daylight Time",
            "12 PM PDT",
            "true",
            "7/11/2021",
        ]
    );
}

#[test]
fn datetime_format_era_and_year_day_best_fit() {
    // era alone defaults year/month/day via ToDateTimeOptions and applies
    // YearStyle::WithEra: Node v26.13.1 UTC oracle yields "7/11/2021 AD".
    // era -> ICU4X YearStyle::WithEra (DateFields::Y for era/era+year; YM for
    // era+month+year): en Y medium WithEra "2021 AD", YM long WithEra
    // "July 2021 AD" (icu_datetime components fixture "2020 AD" era layout).
    // year+day uses ICU4X DateTimeFieldBag best fit (yd -> YMD, ydE -> YMDE,
    // implied month), pinned to ICU4X's observable output ("Jul 11, 2021" /
    // "Sun, Jul 11, 2021"); node/ICU C++ formats these differently ("2021
    // (day: 11)" / "11 Sun 2021"), which is an honest ICU4X behavior note.
    let lines = run(
        "var d = 1626030000000;\n\
         console.log(new Intl.DateTimeFormat('en', {era: 'short', year: 'numeric'}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {era: 'short'}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {era: 'short'}).resolvedOptions().era);\n\
         console.log(new Intl.DateTimeFormat('en', {era: 'short', year: 'numeric', month: 'long'}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {year: 'numeric', day: 'numeric'}).format(d));\n\
         console.log(new Intl.DateTimeFormat('en', {weekday: 'short', year: 'numeric', day: 'numeric'}).format(d));\n",
    )
    .unwrap();
    assert_eq!(
        lines,
        vec![
            "2021 AD",
            "7/11/2021 AD",
            "short",
            "July 2021 AD",
            "Jul 11, 2021",
            "Sun, Jul 11, 2021",
        ]
    );
}
