//! Unit tests for the ECMA-402 `Intl.supportedValuesOf` service layer
//! (REQ-BAOJS-035).
//!
//! @trace REQ-BAOJS-035
use super::datetime::{DateTimeFormat, DateTimeFormatOptions};
use super::displaynames_data::TABLES;
use super::error::IntlError;
use super::numbering_digits_data::{SIMPLE_DIGIT_SYSTEMS, digit_value};
use super::supported_values::supported_values_of;
use super::units::UnitIdentifier;
use super::units_data::SANCTIONED_SINGLE_UNITS;

fn assert_sorted_unique(values: &[String]) {
    for pair in values.windows(2) {
        assert!(
            pair[0] < pair[1],
            "list must be sorted and duplicate-free: {pair:?}"
        );
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn supported_values_of_rejects_invalid_keys() {
    for key in [
        "",
        "bogus",
        "Calendar",
        "calendars",
        "numberingsystem",
        "timezone",
        "UNIT",
        "calendar\0",
        "hourCycle",
        "locale",
    ] {
        let error = supported_values_of(key).unwrap_err();
        assert!(
            matches!(error, IntlError::InvalidValue(_)),
            "key {key:?} must be InvalidValue (RangeError), got {error:?}"
        );
    }
}

#[test]
fn supported_values_of_calendar_matches_icu4x_calendar_algorithms() {
    let calendars = supported_values_of("calendar").unwrap();
    assert_sorted_unique(&calendars);
    assert_eq!(
        calendars,
        strings(&[
            "buddhist",
            "chinese",
            "coptic",
            "dangi",
            "ethioaa",
            "ethiopic",
            "gregory",
            "hebrew",
            "indian",
            "islamic",
            "islamic-civil",
            "islamic-rgsa",
            "islamic-tbla",
            "islamic-umalqura",
            "iso8601",
            "japanese",
            "persian",
            "roc",
        ])
    );
}

#[test]
fn supported_values_of_collation_matches_icu4x_collation_metadata() {
    // 12 tailors: the 11 with baked `icu_collator_data` CollationMetadataV1
    // entries plus `searchjl`, whose metadata and tailoring live in the
    // embedded official datagen blob (`collator_search.blob`, CLDR 49.0.0
    // `ko<0x1E>searchjl`).
    let collations = supported_values_of("collation").unwrap();
    assert_sorted_unique(&collations);
    assert_eq!(
        collations,
        strings(&[
            "compat", "dict", "emoji", "eor", "phonebk", "phonetic", "pinyin", "searchjl",
            "stroke", "trad", "unihan", "zhuyin",
        ])
    );
    for excluded in [
        "standard", "search", "ducet", "big5han", "direct", "gb2312", "reformed",
    ] {
        assert!(
            !collations.contains(&excluded.to_owned()),
            "{excluded} must not be reported"
        );
    }
}

#[test]
fn supported_values_of_currencies_match_display_names_table() {
    let currencies = supported_values_of("currency").unwrap();
    assert_sorted_unique(&currencies);
    let mut expected: Vec<String> = TABLES
        .iter()
        .filter(|row| row.kind == "currency" && row.locale == "en")
        .map(|row| row.code.to_owned())
        .collect();
    expected.sort();
    expected.dedup();
    assert_eq!(currencies, expected);
    assert_eq!(currencies.len(), 306);
    assert!(
        currencies
            .iter()
            .all(|code| code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_uppercase()))
    );
    assert!(currencies.contains(&"USD".to_owned()));
    assert!(!currencies.contains(&"XYZ".to_owned()));
}

#[test]
fn supported_values_of_numbering_systems_match_cldr_simple_digit_table() {
    let numbering_systems = supported_values_of("numberingSystem").unwrap();
    assert_sorted_unique(&numbering_systems);
    let expected = strings(&[
        "adlm", "ahom", "arab", "arabext", "bali", "beng", "bhks", "brah", "cakm", "cham", "deva",
        "diak", "fullwide", "gara", "gong", "gonm", "gujr", "gukh", "guru", "hanidec", "hmng",
        "hmnp", "java", "kali", "kawi", "khmr", "knda", "krai", "lana", "lanatham", "laoo", "latn",
        "lepc", "limb", "mathbold", "mathdbl", "mathmono", "mathsanb", "mathsans", "mlym", "modi",
        "mong", "mroo", "mtei", "mymr", "mymrepka", "mymrpao", "mymrshan", "mymrtlng", "nagm",
        "newa", "nkoo", "olck", "onao", "orya", "osma", "outlined", "rohg", "saur", "segment",
        "shrd", "sind", "sinh", "sora", "sund", "sunu", "takr", "talu", "tamldec", "telu", "thai",
        "tibt", "tirh", "tnsa", "tols", "vaii", "wara", "wcho",
    ]);
    assert_eq!(numbering_systems, expected);
    assert_eq!(numbering_systems.len(), 78);
    let table_names: Vec<String> = SIMPLE_DIGIT_SYSTEMS
        .iter()
        .map(|(system, _)| (*system).to_owned())
        .collect();
    assert_eq!(table_names, expected);
    let mut non_bmp_systems = 0usize;
    for (system, digits) in SIMPLE_DIGIT_SYSTEMS {
        let mut seen = std::collections::BTreeSet::new();
        for (value, &glyph) in digits.iter().enumerate() {
            assert!(seen.insert(glyph), "{system} repeats digit glyph `{glyph}`");
            assert_eq!(
                digit_value(glyph),
                Some(u8::try_from(value).unwrap()),
                "{system} digit {value} reverse lookup"
            );
        }
        assert_eq!(seen.len(), 10, "{system} must have 10 distinct digits");
        if digits.iter().any(|glyph| u32::from(*glyph) > 0xFFFF) {
            non_bmp_systems += 1;
        }
    }
    assert_eq!(non_bmp_systems, 40);
    for required in [
        "ahom", "gara", "gukh", "krai", "mymrepka", "fullwide", "hanidec",
    ] {
        assert!(
            numbering_systems.contains(&required.to_owned()),
            "numberingSystem list must contain {required}"
        );
    }
    for excluded in [
        "armn", "armnlow", "cyrl", "ethi", "geor", "grek", "greklow", "hanidays", "hans",
        "hansfin", "hant", "hantfin", "hebr", "jpan", "jpanfin", "jpanyear", "roman", "romanlow",
        "taml", "finance", "native", "traditio",
    ] {
        assert!(
            !numbering_systems.contains(&excluded.to_owned()),
            "{excluded} must not be reported"
        );
    }
}

#[test]
fn supported_values_of_time_zones_are_canonical_jiff_identifiers() {
    let zones = supported_values_of("timeZone").unwrap();
    assert_sorted_unique(&zones);
    for expected in [
        "UTC",
        "Etc/GMT+1",
        "Etc/GMT-14",
        "America/Los_Angeles",
        "Asia/Tokyo",
        "Asia/Kolkata",
        "Europe/London",
    ] {
        assert!(
            zones.contains(&expected.to_owned()),
            "timeZone list must contain {expected}"
        );
    }
    for excluded in [
        "Etc/UTC",
        "Etc/GMT",
        "GMT",
        "US/Pacific",
        "Asia/Calcutta",
        "Invalid/Zone",
    ] {
        assert!(
            !zones.contains(&excluded.to_owned()),
            "timeZone list must not contain {excluded}"
        );
    }
    for zone in [
        "UTC",
        "Etc/GMT+1",
        "America/Los_Angeles",
        "Asia/Kolkata",
        "Asia/Tokyo",
        "Europe/Berlin",
    ] {
        let formatter = DateTimeFormat::new(
            "en",
            &DateTimeFormatOptions {
                time_zone: Some(zone.to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            formatter.resolved_time_zone(),
            zone,
            "DateTimeFormat must resolve {zone} back to the reported identifier"
        );
    }
}

#[test]
fn supported_values_of_units_match_sanctioned_simple_units() {
    let units = supported_values_of("unit").unwrap();
    assert_sorted_unique(&units);
    let mut expected: Vec<String> = SANCTIONED_SINGLE_UNITS
        .iter()
        .map(|unit| (*unit).to_owned())
        .collect();
    expected.sort();
    expected.dedup();
    assert_eq!(units, expected);
    assert_eq!(units.len(), 45);
    for unit in &units {
        assert!(
            UnitIdentifier::parse(unit).is_ok(),
            "NumberFormat must accept supported unit `{unit}`"
        );
        assert!(!unit.contains("-per-"), "no compound units are reported");
    }
}
