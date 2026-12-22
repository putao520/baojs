//! Manifest integrity tests for `data/test262-intl402.json` and
//! `data/test262-intl402-es2020.json`, plus the harness out-of-scope feature
//! gate they depend on.
//!
//! @trace REQ-BAOJS-036 (Intl 验收门禁补盲: the pinned `test/intl402/**`
//! corpus manifest must stay aligned with the harness `PINNED_REVISION`
//! constant, cover the full pinned intl402 corpus, and carry the
//! `Manifest{revision, harness_mode, cases[{path, area}]}` shape the harness
//! deserializes; the harness gate must attribute out-of-scope feature cases
//! as `unsupported(configuration)` instead of fabricating passes).
//! @trace REQ-BAOJS-039 (AC2: Temporal/DurationFormat-class proposals stay
//! registered as out of scope; AC3: the 1,245-case es2020 manifest runs
//! through the same gate).

use std::collections::BTreeSet;

use serde::Deserialize;

const INTL402_MANIFEST: &str = include_str!("../data/test262-intl402.json");
const INTL402_ES2020_MANIFEST: &str = include_str!("../data/test262-intl402-es2020.json");
const HARNESS_SOURCE: &str = include_str!("../src/main.rs");

/// Number of regular `.js` test files under `test/intl402` at the pinned
/// revision (`169bb1606b2fa39589677883e833eb5ebf210cd9`): 3,413 files, with
/// zero `_FIXTURE` files and zero non-JS files excluded.
const PINNED_INTL402_CASE_COUNT: usize = 3413;

/// Case count of `data/test262-intl402-es2020.json`, which selects the non
/// Temporal / non-DurationFormat slice of the pinned intl402 corpus.
const PINNED_INTL402_ES2020_CASE_COUNT: usize = 1245;

/// The exact feature tags the harness must gate as outside the ES2020 Intl
/// scope (see `OUT_OF_SCOPE_FEATURES` in `src/main.rs`).
const EXPECTED_OUT_OF_SCOPE_FEATURES: [&str; 4] = [
    "Temporal",
    "canonical-tz",
    "Intl.Era-monthcode",
    "Intl.DateTimeFormat-dayPeriod",
];

/// Features the ES2020 scope exercises; gating any of them would hide real
/// regressions behind `unsupported`. The gate must not contain them.
const IN_SCOPE_FEATURES: [&str; 9] = [
    "Intl.DateTimeFormat-fractionalSecondDigits",
    "Intl.DateTimeFormat-formatRange",
    "Intl.DateTimeFormat-datetimestyle",
    "Intl.Locale",
    "Intl.Locale-info",
    "Intl-enumeration",
    "Array.prototype.includes",
    "BigInt",
    "Intl.DateTimeFormat-extend-timezonename",
];

#[derive(Deserialize)]
struct Manifest {
    schema: String,
    revision: String,
    harness_mode: String,
    counts: Counts,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Counts {
    total: usize,
    positive: usize,
    parse_negative: usize,
    negative_runtime: usize,
    excluded_fixture: usize,
    excluded_non_js: usize,
}

#[derive(Deserialize)]
struct Case {
    path: String,
    area: String,
}

fn manifest() -> Manifest {
    serde_json::from_str(INTL402_MANIFEST).expect("test262-intl402.json must parse as a manifest")
}

fn es2020_manifest() -> Manifest {
    serde_json::from_str(INTL402_ES2020_MANIFEST)
        .expect("test262-intl402-es2020.json must parse as a manifest")
}

fn harness_pinned_revision() -> &'static str {
    let marker = "const PINNED_REVISION: &str = \"";
    let start = HARNESS_SOURCE
        .find(marker)
        .expect("harness main.rs must declare PINNED_REVISION")
        + marker.len();
    let end = HARNESS_SOURCE[start..]
        .find('"')
        .expect("PINNED_REVISION declaration must close its string literal")
        + start;
    &HARNESS_SOURCE[start..end]
}

/// Parses a `const NAME: [&str; N] = [ "a", "b", ... ];` array literal out of
/// the harness source. Source-text parsing (not `include!`) keeps this test
/// independent of the harness binary and mirrors `harness_pinned_revision`.
fn harness_str_array(const_name: &str) -> Vec<String> {
    let marker = format!("const {const_name}: [&str;");
    let start = HARNESS_SOURCE
        .find(&marker)
        .unwrap_or_else(|| panic!("harness main.rs must declare {const_name}"))
        + marker.len();
    let open = HARNESS_SOURCE[start..]
        .find('[')
        .unwrap_or_else(|| panic!("{const_name} declaration must open its array"))
        + start;
    let close = HARNESS_SOURCE[open..]
        .find(']')
        .unwrap_or_else(|| panic!("{const_name} declaration must close its array"))
        + open;
    HARNESS_SOURCE[open + 1..close]
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            let inner = item
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{const_name} entry `{item}` is not a string literal"));
            inner.to_owned()
        })
        .collect()
}

/// Parses the frontmatter `features:` block of a pinned test262 file. Handles
/// both the flow-list (`features: [a, b]`) and block-list (`features:\n  - a`)
/// forms used by `test/intl402`.
fn frontmatter_features(source: &str) -> Vec<String> {
    let start = match source.find("/*---") {
        Some(index) => index + 5,
        None => return Vec::new(),
    };
    let end = match source[start..].find("---*/") {
        Some(index) => index + start,
        None => return Vec::new(),
    };
    let block = &source[start..end];
    let mut lines = block.lines();
    let mut features = Vec::new();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if let Some(rest) = trimmed.strip_prefix("features:") {
            let rest = rest.trim();
            if let Some(flow) = rest.strip_prefix('[') {
                let flow = flow.split(']').next().unwrap_or_default();
                features.extend(
                    flow.split(',')
                        .map(|item| item.trim().trim_matches(|c| c == '"' || c == '\''))
                        .filter(|item| !item.is_empty())
                        .map(str::to_owned),
                );
            }
            for item in lines.by_ref() {
                let item = item.trim_end();
                let Some(item) = item.trim_start().strip_prefix("- ") else {
                    break;
                };
                let item = item.trim().trim_matches(|c| c == '"' || c == '\'');
                if !item.is_empty() {
                    features.push(item.to_owned());
                }
            }
            break;
        }
    }
    features
}

#[test]
fn intl402_manifest_parses_with_pinned_revision_and_official_mode() {
    let manifest = manifest();
    assert_eq!(manifest.schema, "baojs-test262-intl402-v1");
    assert_eq!(manifest.harness_mode, "official");
    let pinned = harness_pinned_revision();
    assert_eq!(
        manifest.revision, pinned,
        "manifest revision must match the harness PINNED_REVISION constant"
    );
    assert_eq!(manifest.revision.len(), 40);
    assert!(
        manifest
            .revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert!(!manifest.cases.is_empty());
    assert_eq!(manifest.cases.len(), PINNED_INTL402_CASE_COUNT);
    assert_eq!(manifest.counts.total, manifest.cases.len());
    assert_eq!(
        manifest.counts.positive
            + manifest.counts.parse_negative
            + manifest.counts.negative_runtime,
        manifest.counts.total
    );
    assert_eq!(manifest.counts.positive, PINNED_INTL402_CASE_COUNT);
    assert_eq!(manifest.counts.parse_negative, 0);
    assert_eq!(manifest.counts.negative_runtime, 0);
    assert_eq!(manifest.counts.excluded_fixture, 0);
    assert_eq!(manifest.counts.excluded_non_js, 0);
}

#[test]
fn intl402_manifest_cases_are_sorted_unique_and_tagged_intl402() {
    let manifest = manifest();
    assert!(!manifest.cases.is_empty());
    let mut seen = BTreeSet::new();
    let mut previous: Option<&str> = None;
    for case in &manifest.cases {
        assert_eq!(case.area, "intl402");
        assert!(
            case.path.starts_with("test/intl402/") && case.path.ends_with(".js"),
            "unexpected intl402 path: {}",
            case.path
        );
        assert!(
            !case.path.contains("_FIXTURE"),
            "fixture path must not be listed: {}",
            case.path
        );
        if let Some(previous) = previous {
            assert!(
                previous < case.path.as_str(),
                "manifest paths must be strictly sorted: {} !< {}",
                previous,
                case.path
            );
        }
        previous = Some(case.path.as_str());
        assert!(
            seen.insert(case.path.as_str()),
            "duplicate manifest path: {}",
            case.path
        );
    }
    assert_eq!(seen.len(), manifest.cases.len());
}

#[test]
fn harness_out_of_scope_features_are_exactly_the_four_registered_tags() {
    // @trace REQ-BAOJS-036 @trace REQ-BAOJS-039 AC2: the gate constant must
    // name exactly the four registered tags and nothing else.
    let gated = harness_str_array("OUT_OF_SCOPE_FEATURES");
    assert_eq!(gated.len(), 4);
    let parsed: BTreeSet<&str> = gated.iter().map(String::as_str).collect();
    let expected: BTreeSet<&str> = EXPECTED_OUT_OF_SCOPE_FEATURES.iter().copied().collect();
    assert_eq!(parsed, expected);

    // The unrequired-proposal subset is `Temporal` alone and partitions the
    // full set with the three post-ES2020 extension tags.
    let unrequired = harness_str_array("OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES");
    assert_eq!(unrequired, vec!["Temporal".to_owned()]);
    for tag in &unrequired {
        assert!(
            parsed.contains(tag.as_str()),
            "unrequired-proposal tag {tag} is not in OUT_OF_SCOPE_FEATURES"
        );
    }
}

#[test]
fn harness_out_of_scope_features_do_not_contain_in_scope_features() {
    // @trace REQ-BAOJS-036: gating an in-scope feature would hide real
    // regressions; the two sets must stay disjoint.
    let gated = harness_str_array("OUT_OF_SCOPE_FEATURES");
    for feature in IN_SCOPE_FEATURES {
        assert!(
            !gated.iter().any(|tag| tag == feature),
            "in-scope feature {feature} must not be gated as out of scope"
        );
    }
}

#[test]
fn es2020_manifest_parses_and_matches_the_full_manifest_invariants() {
    // @trace REQ-BAOJS-039 AC3: the 1,245-case es2020 manifest is the acceptance
    // carrier; it must share the pinned revision, official harness mode, and a
    // self-consistent count breakdown.
    let es2020 = es2020_manifest();
    assert_eq!(es2020.schema, "baojs-test262-intl402-v1");
    assert_eq!(es2020.harness_mode, "official");
    assert_eq!(
        es2020.revision,
        harness_pinned_revision(),
        "es2020 manifest revision must match the harness PINNED_REVISION constant"
    );
    assert_eq!(es2020.cases.len(), PINNED_INTL402_ES2020_CASE_COUNT);
    assert_eq!(es2020.counts.total, es2020.cases.len());
    assert_eq!(
        es2020.counts.positive + es2020.counts.parse_negative + es2020.counts.negative_runtime,
        es2020.counts.total
    );
    let mut seen = BTreeSet::new();
    for case in &es2020.cases {
        assert_eq!(case.area, "intl402");
        assert!(
            case.path.starts_with("test/intl402/") && case.path.ends_with(".js"),
            "unexpected es2020 path: {}",
            case.path
        );
        assert!(
            seen.insert(case.path.as_str()),
            "duplicate es2020 case: {}",
            case.path
        );
    }
}

#[test]
fn es2020_manifest_is_a_subset_of_the_full_manifest() {
    // The es2020 slice must be drawn from the pinned full manifest, so a
    // re-selection cannot silently introduce a case the full manifest misses.
    let full: BTreeSet<String> = manifest().cases.into_iter().map(|case| case.path).collect();
    for case in es2020_manifest().cases {
        assert!(
            full.contains(&case.path),
            "es2020 case is not part of the full intl402 manifest: {}",
            case.path
        );
    }
}

#[test]
fn es2020_manifest_excludes_the_proposal_directories_outright() {
    // The es2020 slice is defined as the full intl402 corpus with every
    // `/Temporal/` and `/DurationFormat/` path removed (see the manifest's
    // `selection_note`); assert that selection rule still holds so the slice
    // cannot silently re-admit 2,058+110 proposal cases.
    let es2020 = es2020_manifest();
    for case in &es2020.cases {
        assert!(
            !case.path.contains("/Temporal/") && !case.path.contains("/DurationFormat/"),
            "es2020 slice must exclude proposal directories: {}",
            case.path
        );
    }
    let full = manifest();
    let temporal_directory_cases = full
        .cases
        .iter()
        .filter(|case| case.path.contains("/Temporal/") || case.path.contains("/DurationFormat/"))
        .count();
    assert_eq!(
        full.cases.len() - temporal_directory_cases,
        es2020.cases.len(),
        "the es2020 slice must be exactly the full manifest minus its proposal directories"
    );
}

/// Checkout-dependent half of the out-of-scope consistency assertion: reads the
/// pinned test262 frontmatter and recomputes the per-tag file counts that
/// `OUT_OF_SCOPE_FEATURES` is documented with. Ignored by default because a
/// harness test has no `--test262-root`; run it explicitly on a host holding
/// the pinned checkout:
///
/// ```text
/// TEST262_ROOT=/home/putao/code/test262-pinned \
///   cargo test -p baojs-harness --test test262_intl402_manifest -- --ignored
/// ```
#[test]
#[ignore = "requires the pinned test262 checkout via TEST262_ROOT"]
fn es2020_gated_tag_counts_match_the_gate_registration() {
    // @trace REQ-BAOJS-036 @trace REQ-BAOJS-039 AC2/AC3: the gate's registered
    // rationale cites per-tag counts; this test recomputes them from the corpus
    // so a corpus refresh that moves the goalposts is not silently absorbed.
    let root = std::path::PathBuf::from(
        std::env::var_os("TEST262_ROOT")
            .expect("TEST262_ROOT must point at the pinned test262 checkout"),
    );
    let mut counts: std::collections::BTreeMap<&str, usize> = EXPECTED_OUT_OF_SCOPE_FEATURES
        .iter()
        .map(|tag| (*tag, 0usize))
        .collect();
    let mut gated_files: BTreeSet<String> = BTreeSet::new();
    for case in es2020_manifest().cases {
        let path = root.join(&case.path);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        for feature in frontmatter_features(&source) {
            if let Some(count) = counts.get_mut(feature.as_str()) {
                *count += 1;
                gated_files.insert(case.path.clone());
            }
        }
    }
    // Measured 2026-12-21 against revision
    // 169bb1606b2fa39589677883e833eb5ebf210cd9.
    assert_eq!(counts["Temporal"], 65);
    assert_eq!(counts["canonical-tz"], 4);
    assert_eq!(counts["Intl.Era-monthcode"], 8);
    assert_eq!(counts["Intl.DateTimeFormat-dayPeriod"], 12);
    // Two files carry both Temporal and Intl.Era-monthcode, so the tag total
    // (89) exceeds the distinct gated-file count (87).
    assert_eq!(gated_files.len(), 87);
}

#[test]
fn es2020_manifest_feature_blocks_parse_the_gated_tags() {
    // @trace REQ-BAOJS-036: pin the frontmatter parser used by the accounting
    // script against the two literal shapes test262 emits.
    let flow = "/*---\ndescription: x\nfeatures: [canonical-tz, Intl.Era-monthcode]\n---*/\n";
    assert_eq!(
        frontmatter_features(flow),
        vec!["canonical-tz".to_owned(), "Intl.Era-monthcode".to_owned()]
    );
    let block = "/*---\ndescription: x\nfeatures:\n  - Intl.DateTimeFormat-dayPeriod\n  - Temporal\n---*/\n";
    assert_eq!(
        frontmatter_features(block),
        vec![
            "Intl.DateTimeFormat-dayPeriod".to_owned(),
            "Temporal".to_owned()
        ]
    );
    assert!(frontmatter_features("/*---\ndescription: x\n---*/\n").is_empty());
}
