//! baojs test262 carrier and benchmark runner.
//!
//! Test262 execution follows the official protocol: `harness/assert.js` and
//! `harness/sta.js` are evaluated in a shared realm before the test, and
//! `includes` are evaluated in order. The interpreter deliberately provides no
//! native `assert` replacement; when a P1 surface cannot load the official
//! harness, the case is reported as `unsupported` instead of being marked
//! passing. Parse-phase negative cases are reported separately as parser-only
//! evidence and never contribute to the positive pass count.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;

const PINNED_REVISION: &str = "169bb1606b2fa39589677883e833eb5ebf210cd9";
const OFFICIAL_HARNESS: [&str; 2] = ["assert.js", "sta.js"];
/// Host-only features are skipped when the host cannot provide them, per
/// INTERPRETING.md's feature-gated test semantics. IsHTMLDDA is optional and is
/// not part of the required host face.
const HOST_ONLY_FEATURES: [&str; 1] = ["IsHTMLDDA"];
/// Features whose test262 cases fall outside the accepted ES2020 Intl scope.
///
/// @trace REQ-BAOJS-036 (manifest attribution) @trace REQ-BAOJS-039 AC2
///
/// A case carrying any tag from this set is reported as
/// `unsupported(configuration)` with a non-empty `reason`; it is never counted
/// as a pass. The case stays listed in the manifest, so it remains attributable
/// per case in the JSONL output. `HOST_ONLY_FEATURES` and this set share one
/// gate (`gate_for_feature` / `find_gated_feature`): a single lookup and a
/// single branch, never two copies of the gate.
///
/// Tag counts below are measured by reading the frontmatter `features:` block
/// of every case in `crates/harness/data/test262-intl402-es2020.json`
/// (1,245 cases at pinned revision
/// `169bb1606b2fa39589677883e833eb5ebf210cd9`, checkout
/// `/home/putao/code/test262-pinned`). The four tags cover 87 files because two
/// files carry both `Temporal` and `Intl.Era-monthcode`
/// (`DateTimeFormat/prototype/formatToParts/{compare-to-temporal,compare-to-temporal-lunisolar}.js`).
///
/// - `Temporal` (65 files): Temporal is not required by ES2020, and
///   REQ-BAOJS-039 AC2 keeps it registered as out of scope rather than
///   implemented. Its sibling proposal needs no entry: `Intl.DurationFormat`
///   is tagged on 111 files of the full 3,413-case manifest but on 0 files of
///   the ES2020 subset (which excludes every `/DurationFormat/` path), so a
///   `DurationFormat` gate here would be unreachable.
/// - `canonical-tz` (4 files): post-ES2020 proposal tests that require
///   `resolvedOptions().timeZone` to preserve identifier aliases
///   (`DateTimeFormat/canonicalize-timezone.js` asserts `Asia/Calcutta` stays
///   `Asia/Calcutta`; `canonicalize-utc-timezone.js` asserts `Etc/GMT`,
///   `Etc/UTC`, `GMT` stay themselves). ES2020 ECMA-402 §6.4.2
///   CanonicalizeTimeZoneName instead requires Link -> Zone
///   (`Australia/Canberra` -> `Australia/Sydney`) and
///   `Etc/UTC`/`Etc/GMT`/`GMT` -> `UTC` — the behavior bao implements and
///   asserts in `crates/harness/tests/intl_numeric_datetime_residual.rs`
///   (file header). The two positions cannot both pass, so the ES2020
///   assertion is kept and the cases are neither rewritten nor deleted.
/// - `Intl.Era-monthcode` (8 files): the Intl Era Monthcode stage-3 proposal
///   (`features.txt` lists it under "Proposed language features") is not part
///   of ES2020 (PRD-REQ-BAOJS-010 AC02: full ES2020 scope, no sub-tiers).
/// - `Intl.DateTimeFormat-dayPeriod` (12 files): the `dayPeriod` component
///   option (ECMA-402 PR #346) postdates ES2020; the ES2020 component table
///   has no `dayPeriod` entry, and `features.txt` records the PR link on the
///   tag itself.
///
/// `test/intl402` frontmatter declares no `flags` and no `negative` phases at
/// the pinned revision, and none of the 87 gated files carries a flag, so the
/// feature gate is the only status these cases receive.
///
/// Do not add features the ES2020 scope actually exercises
/// (`Intl.DateTimeFormat-fractionalSecondDigits`, `-formatRange`,
/// `-datetimestyle`, `-extend-timezonename`, `Intl.Locale`, `Intl.Locale-info`,
/// `Intl-enumeration`, `Array.prototype.includes`, `BigInt`): gating them
/// would hide real regressions behind `unsupported`.
const OUT_OF_SCOPE_FEATURES: [&str; 4] = [
    "Temporal",
    "canonical-tz",
    "Intl.Era-monthcode",
    "Intl.DateTimeFormat-dayPeriod",
];
/// Subset of `OUT_OF_SCOPE_FEATURES` whose proposal ES2020 does not require at
/// all (REQ-BAOJS-039 AC2 registration), as opposed to the post-ES2020
/// extension tags. `OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES` and the
/// remainder of `OUT_OF_SCOPE_FEATURES` partition the full set exactly; the
/// manifest integrity test asserts that partition so the two cannot drift.
const OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES: [&str; 1] = ["Temporal"];

/// Why a feature tag is gated rather than evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateBasis {
    /// The host does not provide the feature (test262 INTERPRETING.md
    /// feature-gated test semantics, optional host face).
    HostOnly,
    /// The proposal is not required by ES2020 and stays registered as out of
    /// scope, not implemented (REQ-BAOJS-039 AC2).
    OutsideScopeUnrequiredProposal,
    /// The tag is a post-ES2020 proposal extension; ES2020 scope is full and
    /// undivided (PRD-REQ-BAOJS-010 AC02), and the manifest contract requires
    /// unsupported features to be reported as unsupported, never passing.
    OutsideScopePostEs2020,
}

/// The one feature-gate predicate: maps a feature tag to its gate basis, or
/// `None` when the tag is evaluated normally. Both gated sets are consulted
/// here, so `run_case` has exactly one gate branch.
fn gate_for_feature(feature: &str) -> Option<GateBasis> {
    if HOST_ONLY_FEATURES.contains(&feature) {
        return Some(GateBasis::HostOnly);
    }
    if !OUT_OF_SCOPE_FEATURES.contains(&feature) {
        return None;
    }
    Some(
        if OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES.contains(&feature) {
            GateBasis::OutsideScopeUnrequiredProposal
        } else {
            GateBasis::OutsideScopePostEs2020
        },
    )
}

/// First gated tag in declaration order, paired with its basis. A file may
/// carry several tags (e.g. both `Temporal` and `Intl.Era-monthcode`); the
/// first match decides, and the reason text names that exact feature.
fn find_gated_feature(features: &[String]) -> Option<(&str, GateBasis)> {
    features.iter().find_map(|feature| {
        gate_for_feature(feature.as_str()).map(|basis| (feature.as_str(), basis))
    })
}

#[derive(Deserialize, Default)]
struct FrontMatter {
    #[serde(default, deserialize_with = "string_or_list")]
    flags: Vec<String>,
    #[serde(default, deserialize_with = "string_or_list")]
    includes: Vec<String>,
    #[serde(default, deserialize_with = "string_or_list")]
    features: Vec<String>,
    #[serde(default)]
    negative: Option<Negative>,
}

#[derive(Deserialize)]
struct Negative {
    phase: String,
    #[serde(rename = "type")]
    error_type: String,
}

#[derive(Deserialize)]
struct Manifest {
    revision: String,
    harness_mode: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    path: String,
    area: String,
}

#[derive(Serialize)]
struct CaseResult {
    path: String,
    area: String,
    category: &'static str,
    scope: &'static str,
    status: &'static str,
    variants: Vec<VariantResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Serialize)]
struct VariantResult {
    mode: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(crate) struct Options {
    test262_root: Option<PathBuf>,
    list: PathBuf,
    output: Option<PathBuf>,
    filter: Option<String>,
    require_pass: usize,
    bench: bool,
    bench_phases: bool,
    /// @trace REQ-BAOJS-018 in-process wrapped benchmark mode.
    pub(crate) bench_wrapped: bool,
    /// @trace REQ-BAOJS-018/REQ-BAOJS-011 optional Tier-1 JIT promotion
    /// threshold for `--bench-wrapped` VMs (`None` = interpreter only).
    pub(crate) jit_threshold: Option<u32>,
    cases: PathBuf,
    /// @trace REQ-PURE-015 leak-soak mode (slice 4a carrier).
    soak: Option<SoakOptions>,
    /// @trace REQ-BAOJS-018 process-external oracle comparison mode.
    bench_oracle: bool,
    boa: Option<PathBuf>,
    sm153: Option<PathBuf>,
    oracle_iterations: Option<usize>,
    oracle_warmup: Option<usize>,
    oracle_timeout_secs: u64,
    baojs_bench: Option<PathBuf>,
    /// @trace REQ-BAOJS-018 startup floor: K throwaway N=0 spawns.
    pub(crate) oracle_startup_warmup: usize,
    /// @trace REQ-BAOJS-018 startup floor: R N=0 samples; minimum is used.
    pub(crate) oracle_startup_reps: usize,
    /// @trace REQ-BAOJS-018 startup-noise floor in milliseconds.
    pub(crate) oracle_noise_floor_ms: f64,
}

fn default_manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data/test262-smoke.json")
}

fn default_bench_cases() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/cases.json")
}

fn parse_args() -> Result<Options, String> {
    parse_args_from(env::args().skip(1))
}

/// @trace REQ-BAOJS-018: CLI parser shared by `main` and the unit tests.
pub(crate) fn parse_args_from<I>(arguments: I) -> Result<Options, String>
where
    I: IntoIterator<Item = String>,
{
    let mut options = Options {
        test262_root: None,
        list: default_manifest(),
        output: None,
        filter: None,
        require_pass: 500,
        bench: false,
        bench_phases: false,
        bench_wrapped: false,
        jit_threshold: None,
        cases: default_bench_cases(),
        soak: None,
        bench_oracle: false,
        boa: None,
        sm153: None,
        oracle_iterations: None,
        oracle_warmup: None,
        oracle_timeout_secs: ORACLE_DEFAULT_TIMEOUT_SECS,
        baojs_bench: None,
        oracle_startup_warmup: ORACLE_DEFAULT_STARTUP_WARMUP,
        oracle_startup_reps: ORACLE_DEFAULT_STARTUP_REPS,
        oracle_noise_floor_ms: ORACLE_DEFAULT_NOISE_FLOOR_MS,
    };
    let mut startup_warmup_set = false;
    let mut startup_reps_set = false;
    let mut noise_floor_set = false;
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--test262-root" => {
                options.test262_root = Some(PathBuf::from(
                    arguments.next().ok_or("--test262-root needs a value")?,
                ));
            }
            "--list" => {
                options.list = PathBuf::from(arguments.next().ok_or("--list needs a value")?);
            }
            "--output" => {
                options.output = Some(PathBuf::from(
                    arguments.next().ok_or("--output needs a value")?,
                ));
            }
            "--filter" => {
                options.filter = Some(arguments.next().ok_or("--filter needs a value")?);
            }
            "--require-pass" => {
                options.require_pass = arguments
                    .next()
                    .ok_or("--require-pass needs a value")?
                    .parse()
                    .map_err(|error| format!("invalid --require-pass: {error}"))?;
            }
            "--bench" => options.bench = true,
            "--bench-phases" => options.bench_phases = true,
            "--bench-wrapped" => options.bench_wrapped = true,
            "--jit-threshold" => {
                options.jit_threshold = Some(
                    arguments
                        .next()
                        .ok_or("--jit-threshold needs a value")?
                        .parse()
                        .map_err(|error| format!("invalid --jit-threshold: {error}"))?,
                );
            }
            "--soak" => {
                options.soak = Some(SoakOptions {
                    script: PathBuf::from(arguments.next().ok_or("--soak needs a value")?),
                    rounds: SOAK_DEFAULT_ROUNDS,
                    alloc_budget: SOAK_DEFAULT_ALLOC_BUDGET,
                });
            }
            "--rounds" => {
                let value = arguments.next().ok_or("--rounds needs a value")?;
                let soak = options.soak.as_mut().ok_or("--rounds requires --soak")?;
                soak.rounds = value
                    .parse()
                    .map_err(|error| format!("invalid --rounds: {error}"))?;
            }
            "--alloc-budget" => {
                let value = arguments.next().ok_or("--alloc-budget needs a value")?;
                let soak = options
                    .soak
                    .as_mut()
                    .ok_or("--alloc-budget requires --soak")?;
                soak.alloc_budget = value
                    .parse()
                    .map_err(|error| format!("invalid --alloc-budget: {error}"))?;
            }
            "--cases" => {
                options.cases = PathBuf::from(arguments.next().ok_or("--cases needs a value")?);
            }
            "--bench-oracle" => options.bench_oracle = true,
            "--boa" => {
                options.boa = Some(PathBuf::from(
                    arguments.next().ok_or("--boa needs a value")?,
                ));
            }
            "--sm153" => {
                options.sm153 = Some(PathBuf::from(
                    arguments.next().ok_or("--sm153 needs a value")?,
                ));
            }
            "--oracle-iterations" => {
                options.oracle_iterations = Some(
                    arguments
                        .next()
                        .ok_or("--oracle-iterations needs a value")?
                        .parse()
                        .map_err(|error| format!("invalid --oracle-iterations: {error}"))?,
                );
            }
            "--oracle-warmup" => {
                options.oracle_warmup = Some(
                    arguments
                        .next()
                        .ok_or("--oracle-warmup needs a value")?
                        .parse()
                        .map_err(|error| format!("invalid --oracle-warmup: {error}"))?,
                );
            }
            "--oracle-timeout" => {
                options.oracle_timeout_secs = arguments
                    .next()
                    .ok_or("--oracle-timeout needs a value")?
                    .parse()
                    .map_err(|error| format!("invalid --oracle-timeout: {error}"))?;
            }
            "--baojs-bench" => {
                options.baojs_bench = Some(PathBuf::from(
                    arguments.next().ok_or("--baojs-bench needs a value")?,
                ));
            }
            "--oracle-startup-warmup" => {
                options.oracle_startup_warmup = arguments
                    .next()
                    .ok_or("--oracle-startup-warmup needs a value")?
                    .parse()
                    .map_err(|error| format!("invalid --oracle-startup-warmup: {error}"))?;
                startup_warmup_set = true;
            }
            "--oracle-startup-reps" => {
                options.oracle_startup_reps = arguments
                    .next()
                    .ok_or("--oracle-startup-reps needs a value")?
                    .parse()
                    .map_err(|error| format!("invalid --oracle-startup-reps: {error}"))?;
                startup_reps_set = true;
            }
            "--oracle-noise-floor-ms" => {
                options.oracle_noise_floor_ms = arguments
                    .next()
                    .ok_or("--oracle-noise-floor-ms needs a value")?
                    .parse()
                    .map_err(|error| format!("invalid --oracle-noise-floor-ms: {error}"))?;
                noise_floor_set = true;
            }
            "--help" | "-h" => {
                println!(
                    "usage: baojs-harness --test262-root <dir> [--list <json>] [--output <jsonl>] [--filter <text>] [--require-pass N]"
                );
                println!("       baojs-harness --bench [--cases <json>]");
                println!(
                    "       baojs-harness --bench-wrapped [--cases <json>] [--jit-threshold N] [--oracle-startup-warmup K] [--oracle-startup-reps R] [--oracle-noise-floor-ms M]"
                );
                println!("       baojs-harness --bench-phases [--cases <json>]");
                println!("       baojs-harness --soak <script> [--rounds N] [--alloc-budget B]");
                println!(
                    "       baojs-harness --bench-oracle --cases <json> --baojs-bench <jsonl> (--boa <bin> | --sm153 <bin>) [--oracle-iterations N] [--oracle-warmup N] [--oracle-timeout secs] [--oracle-startup-warmup K] [--oracle-startup-reps R] [--oracle-noise-floor-ms M] [--output <jsonl>]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if options.bench && options.bench_phases {
        return Err("--bench and --bench-phases are mutually exclusive".to_owned());
    }
    if options.bench && options.soak.is_some() {
        return Err("--soak and --bench are mutually exclusive".to_owned());
    }
    if options.bench_phases && options.soak.is_some() {
        return Err("--soak and --bench-phases are mutually exclusive".to_owned());
    }
    if options.soak.is_some() && options.test262_root.is_some() {
        return Err("--soak and --test262-root are mutually exclusive".to_owned());
    }
    if options.bench_phases && options.test262_root.is_some() {
        return Err("--bench-phases and --test262-root are mutually exclusive".to_owned());
    }
    if options.jit_threshold.is_some() && !options.bench_wrapped {
        return Err("--jit-threshold: require --bench-wrapped".to_owned());
    }
    if options.bench_wrapped {
        if options.bench {
            return Err("--bench-wrapped and --bench are mutually exclusive".to_owned());
        }
        if options.bench_phases {
            return Err("--bench-wrapped and --bench-phases are mutually exclusive".to_owned());
        }
        if options.soak.is_some() {
            return Err("--bench-wrapped and --soak are mutually exclusive".to_owned());
        }
        if options.test262_root.is_some() {
            return Err("--bench-wrapped and --test262-root are mutually exclusive".to_owned());
        }
        if options.bench_oracle {
            return Err("--bench-wrapped and --bench-oracle are mutually exclusive".to_owned());
        }
    }
    if options.bench_oracle {
        if options.bench {
            return Err("--bench-oracle and --bench are mutually exclusive".to_owned());
        }
        if options.bench_phases {
            return Err("--bench-oracle and --bench-phases are mutually exclusive".to_owned());
        }
        if options.soak.is_some() {
            return Err("--bench-oracle and --soak are mutually exclusive".to_owned());
        }
        if options.test262_root.is_some() {
            return Err("--bench-oracle and --test262-root are mutually exclusive".to_owned());
        }
        if options.boa.is_none() && options.sm153.is_none() {
            return Err("--bench-oracle requires at least one of --boa or --sm153".to_owned());
        }
        if options.baojs_bench.is_none() {
            return Err("--bench-oracle requires --baojs-bench <jsonl>".to_owned());
        }
        if options.oracle_iterations == Some(0) {
            return Err("--oracle-iterations must be at least 1".to_owned());
        }
        if options.oracle_timeout_secs == 0 {
            return Err("--oracle-timeout must be at least 1 second".to_owned());
        }
        if options.oracle_startup_reps == 0 {
            return Err("--oracle-startup-reps must be at least 1".to_owned());
        }
        if !options.oracle_noise_floor_ms.is_finite() || options.oracle_noise_floor_ms < 0.0 {
            return Err("--oracle-noise-floor-ms must be a finite non-negative number".to_owned());
        }
    } else if options.bench_wrapped {
        if options.boa.is_some()
            || options.sm153.is_some()
            || options.oracle_iterations.is_some()
            || options.oracle_warmup.is_some()
            || options.baojs_bench.is_some()
        {
            return Err(
                "--boa, --sm153, --oracle-iterations, --oracle-warmup and --baojs-bench require --bench-oracle"
                    .to_owned(),
            );
        }
        if options.oracle_startup_reps == 0 {
            return Err("--oracle-startup-reps must be at least 1".to_owned());
        }
        if !options.oracle_noise_floor_ms.is_finite() || options.oracle_noise_floor_ms < 0.0 {
            return Err("--oracle-noise-floor-ms must be a finite non-negative number".to_owned());
        }
    } else if options.boa.is_some()
        || options.sm153.is_some()
        || options.oracle_iterations.is_some()
        || options.oracle_warmup.is_some()
        || options.baojs_bench.is_some()
        || startup_warmup_set
        || startup_reps_set
        || noise_floor_set
    {
        return Err(
            "--boa, --sm153, --oracle-iterations, --oracle-warmup and --baojs-bench require --bench-oracle; --oracle-startup-warmup, --oracle-startup-reps and --oracle-noise-floor-ms require --bench-oracle or --bench-wrapped"
                .to_owned(),
        );
    }
    Ok(options)
}

fn string_or_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(value) => vec![value],
        OneOrMany::Many(values) => values,
    })
}

fn front_matter(source: &str) -> Result<FrontMatter, String> {
    let start = source
        .find("/*---")
        .ok_or_else(|| "missing test262 frontmatter".to_owned())?
        + 5;
    let end = source[start..]
        .find("---*/")
        .ok_or_else(|| "unterminated test262 frontmatter".to_owned())?
        + start;
    serde_yaml::from_str(&source[start..end]).map_err(|error| format!("frontmatter: {error}"))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Sloppy,
    Strict,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Sloppy => "sloppy",
            Self::Strict => "strict",
        }
    }
}

fn modes(flags: &[String]) -> Vec<Mode> {
    if flags.iter().any(|flag| flag == "onlyStrict") {
        vec![Mode::Strict]
    } else if flags.iter().any(|flag| flag == "noStrict") {
        vec![Mode::Sloppy]
    } else {
        vec![Mode::Sloppy, Mode::Strict]
    }
}

fn variant_source(source: &str, mode: Mode) -> String {
    match mode {
        Mode::Sloppy => source.to_owned(),
        Mode::Strict => format!("\"use strict\";\n{source}"),
    }
}

fn git_stdout(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args.iter().copied())
        .output()
        .map_err(|error| format!("cannot invoke git for test262 provenance: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {:?} failed in {}: {}",
            args,
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map(|text| text.trim().to_owned())
        .map_err(|error| format!("git {:?} returned non-UTF-8 output: {error}", args))
}

/// The manifest pins a commit, so the supplied checkout must be that commit
/// with an unmodified tracked tree. This prevents silently scoring a different
/// or locally edited test corpus.
fn verify_checkout(root: &Path) -> Result<(), String> {
    let head = git_stdout(root, &["rev-parse", "HEAD"])?;
    if head.as_str() != PINNED_REVISION {
        return Err(format!(
            "test262 checkout HEAD {head} does not match pinned revision {PINNED_REVISION}"
        ));
    }
    let status = git_stdout(root, &["status", "--porcelain", "--untracked-files=no"])?;
    if !status.is_empty() {
        return Err(format!(
            "test262 checkout has tracked modifications at the pinned revision: {status}"
        ));
    }
    Ok(())
}

fn harness_sources(root: &Path, meta: &FrontMatter) -> Result<Vec<(String, String)>, String> {
    let mut names: Vec<String> = OFFICIAL_HARNESS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    for include in &meta.includes {
        if !names.iter().any(|name| name == include) {
            names.push(include.clone());
        }
    }
    let mut sources = Vec::with_capacity(names.len());
    for name in names {
        let path = root.join("harness").join(&name);
        let source = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read harness `{name}`: {error}"))?;
        sources.push((name, source));
    }
    Ok(sources)
}

fn load_harness(
    realm: &mut baojs_interpreter::Realm,
    harness: &[(String, String)],
) -> Result<(), String> {
    for (name, source) in harness {
        realm.run(source).map_err(|error| {
            format!(
                "official harness `{name}` could not execute: {}: {}",
                error.kind.name(),
                error.message
            )
        })?;
    }
    Ok(())
}

fn unsupported_status(error: &baojs_interpreter::Error) -> &'static str {
    match error.unsupported {
        Some(baojs_interpreter::UnsupportedReason::HostApi) => "unsupported(host-api)",
        Some(baojs_interpreter::UnsupportedReason::HostEnvironment) => {
            "unsupported(host-environment)"
        }
        Some(baojs_interpreter::UnsupportedReason::EngineSurface) | None => {
            "unsupported(engine-surface)"
        }
    }
}

fn aggregate_status(variants: &[VariantResult]) -> &'static str {
    if variants.is_empty() {
        return "unsupported(engine-surface)";
    }
    if variants.iter().any(|variant| variant.status == "fail") {
        return "fail";
    }
    // If the official harness/host environment was not loaded, that gate
    // dominates the per-variant engine result.
    if variants
        .iter()
        .any(|variant| variant.status == "unsupported(host-environment)")
    {
        return "unsupported(host-environment)";
    }
    if variants
        .iter()
        .any(|variant| variant.status == "unsupported(host-api)")
    {
        return "unsupported(host-api)";
    }
    if variants
        .iter()
        .any(|variant| variant.status == "unsupported(engine-surface)")
    {
        return "unsupported(engine-surface)";
    }
    "pass"
}

/// Runs every variant selected by the frontmatter mode flags with no early
/// exit: a failing sloppy variant must not hide an unexecuted strict variant.
/// Each variant's outcome is recorded individually so the farm V regression
/// gate can attribute failures per mode (regression-gate fidelity,
/// REQ-BAOJS-021). File-level pass is decided afterwards by
/// `aggregate_status`, which requires every variant to pass.
fn run_all_variants<F>(flags: &[String], run: F) -> Vec<VariantResult>
where
    F: FnMut(Mode) -> VariantResult,
{
    modes(flags).into_iter().map(run).collect()
}

fn runtime_compile_failure(
    mode: Mode,
    expected: &str,
    error: baojs_interpreter::Error,
) -> VariantResult {
    if error.kind == baojs_interpreter::ErrorKind::Unsupported {
        return VariantResult {
            mode: mode.name(),
            status: unsupported_status(&error),
            error: Some(error.to_string()),
        };
    }
    VariantResult {
        mode: mode.name(),
        status: "fail",
        error: Some(format!(
            "expected runtime {expected} but compile/early-error phase failed: {}: {}",
            error.kind.name(),
            error.message
        )),
    }
}

fn run_official_variant(
    root: &Path,
    source: &str,
    mode: Mode,
    meta: &FrontMatter,
) -> VariantResult {
    let harness = match harness_sources(root, meta) {
        Ok(harness) => harness,
        Err(error) => {
            return VariantResult {
                mode: mode.name(),
                status: "unsupported(host-environment)",
                error: Some(error),
            };
        }
    };
    let mut realm = baojs_interpreter::Realm::new_test262();
    // @trace REQ-PURE-015 host members are no longer a single all-or-nothing gate:
    // a missing member surfaces through the case's own real evaluation (an
    // `undefined` read or `undefined is not a function` call TypeError), and
    // only a genuine harness/host-environment failure blocks official execution.
    if let Err(error) = load_harness(&mut realm, &harness) {
        return VariantResult {
            mode: mode.name(),
            status: "unsupported(host-environment)",
            error: Some(error),
        };
    }
    let variant = variant_source(source, mode);
    match meta.negative.as_ref() {
        Some(negative) if negative.phase == "runtime" => {
            let program = match baojs_interpreter::compile(&variant) {
                Ok(program) => program,
                Err(error) => {
                    return runtime_compile_failure(mode, &negative.error_type, error);
                }
            };
            match realm.run_program(program) {
                Ok(_) => VariantResult {
                    mode: mode.name(),
                    status: "fail",
                    error: Some("expected a runtime error but execution succeeded".to_owned()),
                },
                Err(error) if error.kind.name() == negative.error_type.as_str() => VariantResult {
                    mode: mode.name(),
                    status: "pass",
                    error: None,
                },
                Err(error) if error.kind == baojs_interpreter::ErrorKind::Unsupported => {
                    VariantResult {
                        mode: mode.name(),
                        status: unsupported_status(&error),
                        error: Some(error.to_string()),
                    }
                }
                Err(error) => VariantResult {
                    mode: mode.name(),
                    status: "fail",
                    error: Some(format!(
                        "expected {} but got {}: {}",
                        negative.error_type,
                        error.kind.name(),
                        error.message
                    )),
                },
            }
        }
        Some(_) => VariantResult {
            mode: mode.name(),
            status: "unsupported(engine-surface)",
            error: Some("negative phase is not runtime".to_owned()),
        },
        None => match realm.run(&variant) {
            Ok(_) => VariantResult {
                mode: mode.name(),
                status: "pass",
                error: None,
            },
            Err(error) if error.kind == baojs_interpreter::ErrorKind::Unsupported => {
                VariantResult {
                    mode: mode.name(),
                    status: unsupported_status(&error),
                    error: Some(error.to_string()),
                }
            }
            Err(error) => VariantResult {
                mode: mode.name(),
                status: "fail",
                error: Some(format!("{}: {}", error.kind.name(), error.message)),
            },
        },
    }
}

fn run_parse_variant(source: &str, mode: Mode, negative: &Negative) -> VariantResult {
    let variant = variant_source(source, mode);
    match baojs_interpreter::parse(&variant) {
        Ok(()) => VariantResult {
            mode: mode.name(),
            status: "parse_fail",
            error: Some("expected a parse error but parsing succeeded".to_owned()),
        },
        Err(error) if error.kind.name() == negative.error_type => VariantResult {
            mode: mode.name(),
            status: "parse_pass",
            error: None,
        },
        Err(error) => VariantResult {
            mode: mode.name(),
            status: "parse_fail",
            error: Some(format!(
                "expected {} but got {}",
                negative.error_type,
                error.kind.name()
            )),
        },
    }
}

fn run_case(root: &Path, case: &Case) -> CaseResult {
    let path = root.join(&case.path);
    let source = match fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            return CaseResult {
                path: case.path.clone(),
                area: case.area.clone(),
                category: "unknown",
                scope: "test262",
                status: "unsupported(host-environment)",
                variants: Vec::new(),
                reason: Some(format!("cannot read {}: {error}", path.display())),
            };
        }
    };
    let meta = match front_matter(&source) {
        Ok(meta) => meta,
        Err(error) => {
            return CaseResult {
                path: case.path.clone(),
                area: case.area.clone(),
                category: "unknown",
                scope: "test262",
                status: "unsupported(host-environment)",
                variants: Vec::new(),
                reason: Some(error),
            };
        }
    };
    let unsupported_flags = [
        "async",
        "module",
        "raw",
        "CanBlockIsFalse",
        "CanBlockIsTrue",
        "non-deterministic",
    ];
    if let Some(flag) = meta
        .flags
        .iter()
        .find(|flag| unsupported_flags.contains(&flag.as_str()))
    {
        return CaseResult {
            path: case.path.clone(),
            area: case.area.clone(),
            category: "unsupported_configuration",
            scope: "test262",
            status: "unsupported(configuration)",
            variants: Vec::new(),
            reason: Some(format!("flag `{flag}` requires P2/P4 execution")),
        };
    }
    if let Some((feature, basis)) = find_gated_feature(&meta.features) {
        let reason = match basis {
            GateBasis::HostOnly => {
                format!("host does not provide feature `{feature}`; feature-gated test skipped")
            }
            GateBasis::OutsideScopeUnrequiredProposal => format!(
                "feature `{feature}` is outside the ES2020 Intl scope: the proposal is registered as out of scope (REQ-BAOJS-039 AC2) and is not implemented"
            ),
            GateBasis::OutsideScopePostEs2020 => format!(
                "feature `{feature}` is outside the ES2020 Intl scope: post-ES2020 proposal extension; ES2020 scope is full and undivided (PRD-REQ-BAOJS-010 AC02)"
            ),
        };
        return CaseResult {
            path: case.path.clone(),
            area: case.area.clone(),
            category: "unsupported_feature",
            scope: "test262",
            status: "unsupported(configuration)",
            variants: Vec::new(),
            reason: Some(reason),
        };
    }
    if let Some(negative) = meta.negative.as_ref()
        && negative.phase == "parse"
    {
        // Parser-only evidence still honors test262's mode flags: default
        // tests are parsed in both sloppy and strict mode, onlyStrict in
        // strict mode, noStrict in sloppy mode. Every variant runs to
        // completion and is recorded individually; no early exit, so a failed
        // sloppy variant cannot mask an unexecuted strict variant
        // (regression-gate fidelity, REQ-BAOJS-021).
        let variants = run_all_variants(&meta.flags, |mode| {
            run_parse_variant(&source, mode, negative)
        });
        let status = if variants
            .iter()
            .any(|variant| variant.status == "parse_fail")
        {
            "parse_fail"
        } else {
            "parse_pass"
        };
        return CaseResult {
            path: case.path.clone(),
            area: case.area.clone(),
            category: "parse_negative",
            scope: "parser-only",
            status,
            variants,
            reason: Some("parser-only evidence; not an official test262 pass".to_owned()),
        };
    }
    if let Some(negative) = meta.negative.as_ref()
        && negative.phase == "resolution"
    {
        return CaseResult {
            path: case.path.clone(),
            area: case.area.clone(),
            category: "negative_resolution",
            scope: "test262",
            status: "unsupported(engine-surface)",
            variants: Vec::new(),
            reason: Some("module resolution is P2/P4".to_owned()),
        };
    }
    if let Some(negative) = meta.negative.as_ref()
        && negative.phase != "runtime"
    {
        return CaseResult {
            path: case.path.clone(),
            area: case.area.clone(),
            category: "unsupported_negative_phase",
            scope: "test262",
            status: "unsupported(configuration)",
            variants: Vec::new(),
            reason: Some(format!(
                "negative phase `{}` is not parse/resolution/runtime",
                negative.phase
            )),
        };
    }
    let category = if meta.negative.is_some() {
        "negative_runtime"
    } else {
        "positive"
    };
    // Every variant runs to completion and is recorded individually: a failed
    // sloppy variant must not mask an unexecuted strict variant. File-level
    // pass requires all variants to pass (aggregate_status enforces this).
    // Regression-gate fidelity, REQ-BAOJS-021.
    let variants = run_all_variants(&meta.flags, |mode| {
        run_official_variant(root, &source, mode, &meta)
    });
    let status = aggregate_status(&variants);
    let reason = match status {
        "fail" => Some("at least one variant did not match the frontmatter expectation".to_owned()),
        "unsupported(host-api)" => {
            Some("a required test262 host API is unavailable in P1".to_owned())
        }
        "unsupported(host-environment)" => {
            Some("the official test262 harness/host environment is not available".to_owned())
        }
        "unsupported(engine-surface)" => Some("engine surface is P2/P4 Unsupported".to_owned()),
        "unsupported(configuration)" => Some("test262 configuration requires P2/P4".to_owned()),
        _ => None,
    };
    CaseResult {
        path: case.path.clone(),
        area: case.area.clone(),
        category,
        scope: "test262",
        status,
        variants,
        reason,
    }
}

fn run_test262(options: &Options) -> Result<(), String> {
    let root = options
        .test262_root
        .as_ref()
        .ok_or("--test262-root is required in test262 mode")?;
    if !root.is_dir() {
        return Err(format!(
            "test262 root {} is not a directory",
            root.display()
        ));
    }
    verify_checkout(root)?;
    let manifest_text = fs::read_to_string(&options.list)
        .map_err(|error| format!("cannot read {}: {error}", options.list.display()))?;
    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .map_err(|error| format!("invalid manifest: {error}"))?;
    if manifest.revision.as_str() != PINNED_REVISION {
        return Err(format!(
            "manifest revision {} does not match pinned revision {PINNED_REVISION}",
            manifest.revision
        ));
    }
    if manifest.harness_mode.as_str() != "official" {
        return Err(format!(
            "manifest harness_mode must be `official`, got `{}`",
            manifest.harness_mode
        ));
    }
    let filter = options.filter.as_deref();
    let selected: Vec<&Case> = manifest
        .cases
        .iter()
        .filter(|case| {
            filter.is_none_or(|text| case.path.contains(text) || case.area.contains(text))
        })
        .collect();
    let mut lines = String::new();
    let mut positive_pass = 0usize;
    let mut positive_fail = 0usize;
    let mut positive_host_api = 0usize;
    let mut positive_host_environment = 0usize;
    let mut positive_engine_surface = 0usize;
    let mut runtime_pass = 0usize;
    let mut runtime_fail = 0usize;
    let mut runtime_host_api = 0usize;
    let mut runtime_host_environment = 0usize;
    let mut runtime_engine_surface = 0usize;
    let mut parse_pass = 0usize;
    let mut parse_fail = 0usize;
    let mut other_unsupported = 0usize;
    for case in selected {
        let result = run_case(root, case);
        match (result.category, result.status) {
            ("positive", "pass") => positive_pass += 1,
            ("positive", "fail") => positive_fail += 1,
            ("positive", "unsupported(host-api)") => positive_host_api += 1,
            ("positive", "unsupported(host-environment)") => positive_host_environment += 1,
            ("positive", "unsupported(engine-surface)") => positive_engine_surface += 1,
            ("negative_runtime", "pass") => runtime_pass += 1,
            ("negative_runtime", "fail") => runtime_fail += 1,
            ("negative_runtime", "unsupported(host-api)") => runtime_host_api += 1,
            ("negative_runtime", "unsupported(host-environment)") => {
                runtime_host_environment += 1;
            }
            ("negative_runtime", "unsupported(engine-surface)") => {
                runtime_engine_surface += 1;
            }
            ("parse_negative", "parse_pass") => parse_pass += 1,
            ("parse_negative", "parse_fail") => parse_fail += 1,
            (
                "unsupported_configuration"
                | "unsupported_feature"
                | "negative_resolution"
                | "unknown",
                _,
            ) => {
                other_unsupported += 1;
            }
            _ => other_unsupported += 1,
        }
        lines.push_str(&serde_json::to_string(&result).map_err(|error| error.to_string())?);
        lines.push('\n');
    }
    match &options.output {
        Some(path) => fs::write(path, lines)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?,
        None => io::stdout()
            .write_all(lines.as_bytes())
            .map_err(|error| error.to_string())?,
    }
    let host_face = baojs_interpreter::Realm::new_test262().host_face_status();
    let host_face_implemented = host_face.implemented.join(",");
    let host_face_missing = host_face.missing.join(",");
    eprintln!(
        "manifest_harness_mode={} category=positive pass={positive_pass} fail={positive_fail} unsupported_host_api={positive_host_api} unsupported_host_environment={positive_host_environment} unsupported_engine_surface={positive_engine_surface} category=negative_runtime pass={runtime_pass} fail={runtime_fail} unsupported_host_api={runtime_host_api} unsupported_host_environment={runtime_host_environment} unsupported_engine_surface={runtime_engine_surface} category=parse_negative parse_pass={parse_pass} parse_fail={parse_fail} other_unsupported={other_unsupported} host_face_implemented={host_face_implemented} host_face_missing={host_face_missing}",
        manifest.harness_mode
    );
    if positive_fail > 0
        || runtime_fail > 0
        || parse_fail > 0
        || positive_pass < options.require_pass
    {
        std::process::exit(1);
    }
    Ok(())
}

#[derive(Deserialize)]
struct BenchFile {
    #[serde(default)]
    measured: bool,
    cases: Vec<BenchCase>,
}

#[derive(Deserialize)]
struct BenchCase {
    name: String,
    #[serde(default = "default_warmup")]
    warmup: usize,
    #[serde(default = "default_iterations")]
    iterations: usize,
    source: String,
}

fn default_warmup() -> usize {
    10
}

fn default_iterations() -> usize {
    100
}

fn run_bench(options: &Options) -> Result<(), String> {
    let text = fs::read_to_string(&options.cases)
        .map_err(|error| format!("cannot read {}: {error}", options.cases.display()))?;
    let bench: BenchFile =
        serde_json::from_str(&text).map_err(|error| format!("invalid bench file: {error}"))?;
    if bench.measured {
        return Err(
            "bench case file carries measured results; it must contain workloads only".to_owned(),
        );
    }
    for case in bench.cases {
        for _ in 0..case.warmup {
            baojs_interpreter::execute_quiet(&case.source)
                .map_err(|error| format!("bench `{}` failed in warmup: {error}", case.name))?;
        }
        let started = Instant::now();
        for _ in 0..case.iterations {
            baojs_interpreter::execute_quiet(&case.source)
                .map_err(|error| format!("bench `{}` failed: {error}", case.name))?;
        }
        let elapsed = started.elapsed();
        let ns_per_op = elapsed.as_nanos() as f64 / case.iterations.max(1) as f64;
        let line = json!({
            "case": case.name,
            "iterations": case.iterations,
            "warmup": case.warmup,
            "ns_per_op": ns_per_op,
            "metric": "compile+execute end-to-end, same process",
            "status": "ok"
        });
        println!("{line}");
    }
    Ok(())
}

/// @trace REQ-BAOJS-018 profile carrier: single compile-only sample. Measures
/// exactly one `baojs_interpreter::compile` call per iteration and excludes VM
/// creation and execution; the VM is never constructed on this path.
fn compile_phase(source: &str) -> Result<(), String> {
    baojs_interpreter::compile(source)
        .map(|_| ())
        .map_err(|error| format!("compile failed: {error}"))
}

/// @trace REQ-BAOJS-018 profile carrier: single execute-only sample. Compiles
/// the source *outside* the returned timing window so compile cost never
/// leaks into the execute metric, then measures `Vm::with_host` (VM creation)
/// + `Vm::run` only. A fresh program is required every round because
/// `Vm::with_host` consumes `Rc<Program>` and the VM is single-use.
fn execute_phase(source: &str) -> Result<Duration, String> {
    let program = baojs_interpreter::compile(source)
        .map_err(|error| format!("execute round compile failed: {error}"))?;
    let started = Instant::now();
    let mut vm = baojs_interpreter::Vm::with_host(program, Box::new(baojs_interpreter::NullHost));
    let outcome = vm.run();
    let elapsed = started.elapsed();
    outcome.map_err(|error| format!("execute failed: {error}"))?;
    Ok(elapsed)
}

/// @trace REQ-BAOJS-018 profile carrier: single compile+execute sample.
/// Measures a fresh `compile` + `Vm::with_host` + `Vm::run` end-to-end with one
/// explicit `Instant` boundary.
fn compile_execute_phase(source: &str) -> Result<Duration, String> {
    let started = Instant::now();
    let program = baojs_interpreter::compile(source)
        .map_err(|error| format!("compile+execute compile failed: {error}"))?;
    let mut vm = baojs_interpreter::Vm::with_host(program, Box::new(baojs_interpreter::NullHost));
    let outcome = vm.run();
    let elapsed = started.elapsed();
    outcome
        .map(|_value| elapsed)
        .map_err(|error| format!("compile+execute failed: {error}"))
}

fn bench_phase_metric(phase: &str) -> &'static str {
    match phase {
        "compile" => "compile-only: baojs_interpreter::compile; excludes VM creation and execution",
        "execute" => {
            "execute-only: Vm::with_host + Vm::run; per-round compile happens outside the timing window"
        }
        "compile+execute" => {
            "compile+execute: baojs_interpreter::compile + Vm::with_host + Vm::run end-to-end"
        }
        _ => "unknown phase",
    }
}

/// @trace REQ-BAOJS-018: three phases are measured as independent wall-clock
/// runs over the same workloads. The compile+execute metric is NOT asserted to
/// be the strict arithmetic sum of compile-only and execute-only: each phase
/// can be affected by allocation, cache and JIT warmup state differently, and
/// execute-only includes the fixed cost of `Vm::with_host` per round.
fn run_bench_phases(options: &Options) -> Result<(), String> {
    let text = fs::read_to_string(&options.cases)
        .map_err(|error| format!("cannot read {}: {error}", options.cases.display()))?;
    let bench: BenchFile =
        serde_json::from_str(&text).map_err(|error| format!("invalid bench file: {error}"))?;
    if bench.measured {
        return Err(
            "bench case file carries measured results; it must contain workloads only".to_owned(),
        );
    }
    for case in bench.cases {
        if case.iterations == 0 {
            return Err(format!(
                "bench `{}` has iterations=0; refusing to divide by zero",
                case.name
            ));
        }
        // Warmup covers all three real phase paths so neither compile-only nor
        // execute-only enters its measured loop cold; an end-to-end warmup
        // alone would leave the isolated paths unprimed.
        for _ in 0..case.warmup {
            compile_phase(&case.source)
                .map_err(|error| format!("bench `{}` compile warmup failed: {error}", case.name))?;
            let _ = execute_phase(&case.source)
                .map_err(|error| format!("bench `{}` execute warmup failed: {error}", case.name))?;
            let _ = compile_execute_phase(&case.source).map_err(|error| {
                format!(
                    "bench `{}` compile+execute warmup failed: {error}",
                    case.name
                )
            })?;
        }

        let started = Instant::now();
        for _ in 0..case.iterations {
            compile_phase(&case.source)
                .map_err(|error| format!("bench `{}` compile failed: {error}", case.name))?;
        }
        let compile_ns_per_op = started.elapsed().as_nanos() as f64 / case.iterations as f64;
        println!("{}", phase_line(&case, "compile", compile_ns_per_op));

        // Execute-only total is the sum of `execute_phase` windows; each
        // window excludes its own round's compile.
        let mut execute_total = Duration::ZERO;
        for _ in 0..case.iterations {
            execute_total += execute_phase(&case.source)
                .map_err(|error| format!("bench `{}` execute failed: {error}", case.name))?;
        }
        let execute_ns_per_op = execute_total.as_nanos() as f64 / case.iterations as f64;
        println!("{}", phase_line(&case, "execute", execute_ns_per_op));

        let mut compile_execute_total = Duration::ZERO;
        for _ in 0..case.iterations {
            compile_execute_total += compile_execute_phase(&case.source).map_err(|error| {
                format!("bench `{}` compile+execute failed: {error}", case.name)
            })?;
        }
        let compile_execute_ns_per_op =
            compile_execute_total.as_nanos() as f64 / case.iterations as f64;
        println!(
            "{}",
            phase_line(&case, "compile+execute", compile_execute_ns_per_op)
        );
    }
    Ok(())
}

fn phase_line(case: &BenchCase, phase: &str, ns_per_op: f64) -> serde_json::Value {
    let name = case.name.as_str();
    json!({
        "schema": "baojs-bench-phase-v1",
        "case": name,
        "phase": phase,
        "iterations": case.iterations,
        "warmup": case.warmup,
        "ns_per_op": ns_per_op,
        "metric": bench_phase_metric(phase),
        "status": "ok"
    })
}

/// Leak-soak carrier mode (`--soak`). Target leak criterion (slice 4b, once the
/// real collector lands): after `rounds` rounds of script execution plus
/// `gc_collect()`, the final `active_object_count()` must be <= the first
/// round's count + `SOAK_SLACK` (constant 8). A larger growth is a leak
/// verdict.
///
/// Slice 4a state: `gc_collect` is a no-op and `active_object_count()` returns
/// its placeholder 0, so this mode reports `status: "baseline-not-wired"` and
/// never fabricates a pass. The leak verdict is deferred to the slice 4b farm
/// V run. This mode exits 0 when the script executes successfully in every
/// round.
/// @trace REQ-PURE-015
const SOAK_SLACK: usize = 8;
const SOAK_DEFAULT_ROUNDS: usize = 10;
const SOAK_DEFAULT_ALLOC_BUDGET: usize = 1_048_576;

struct SoakOptions {
    script: PathBuf,
    rounds: usize,
    alloc_budget: usize,
}

fn run_soak(soak: &SoakOptions) -> Result<(), String> {
    if soak.rounds == 0 {
        return Err("--rounds must be at least 1".to_owned());
    }
    if soak.alloc_budget == 0 {
        return Err("--alloc-budget must be at least 1 byte".to_owned());
    }
    let source = fs::read_to_string(&soak.script)
        .map_err(|error| format!("cannot read soak script {}: {error}", soak.script.display()))?;
    // Fail closed before the first round: a soak over a script that does not
    // compile measures nothing.
    baojs_interpreter::compile(&source).map_err(|error| {
        format!(
            "soak script {} does not compile: {error}",
            soak.script.display()
        )
    })?;
    let mut realm = baojs_interpreter::Realm::new();
    let mut first_active: Option<usize> = None;
    let mut last_active = 0usize;
    for round in 1..=soak.rounds {
        realm
            .run(&source)
            .map_err(|error| format!("soak round {round} failed: {error}"))?;
        // @trace REQ-PURE-015 GC v1: the real mark-sweep collector runs here
        // and reclaims unreachable objects (including cycles) every round.
        baojs_interpreter::gc::gc_collect();
        let active = baojs_interpreter::gc::active_object_count();
        first_active.get_or_insert(active);
        last_active = active;
        let line = json!({
            "soak_round": round,
            "rounds": soak.rounds,
            "active_objects": active,
            "alloc_budget": soak.alloc_budget,
            "collector": "generational mark-sweep (slice 4b, REQ-PURE-015)",
        });
        println!("{line}");
    }
    let first_active = first_active.unwrap_or(0);
    let leak = last_active > first_active + SOAK_SLACK;
    let status = if leak { "leak" } else { "pass" };
    let verdict = if leak {
        format!(
            "LEAK: final_active ({last_active}) exceeds first_round_active ({first_active}) by more than {SOAK_SLACK}"
        )
    } else {
        "PASS: final_active within the leak tolerance of first_round_active".to_owned()
    };
    let line = json!({
        "soak": "summary",
        "rounds": soak.rounds,
        "first_round_active": first_active,
        "final_active": last_active,
        "slack": SOAK_SLACK,
        "criterion": format!("final_active <= first_round_active + {SOAK_SLACK}"),
        "alloc_budget": soak.alloc_budget,
        "status": status,
        "verdict": verdict.as_str(),
    });
    println!("{line}");
    if leak {
        return Err(verdict);
    }
    Ok(())
}

/// @trace REQ-BAOJS-018 process-external oracle comparison mode
/// (`docs/oracle-execution-contract.md`): wrapper, startup-floor subtraction,
/// hard timeout, fail-closed statuses and ratio aggregation.
const ORACLE_SCHEMA: &str = "baojs-bench-oracle-v1";
const ORACLE_RATIO_SCHEMA: &str = "baojs-bench-ratio-v1";
/// @trace REQ-BAOJS-018 in-process wrapped benchmark line schema.
const WRAPPED_SCHEMA: &str = "baojs-bench-wrapped-v1";
/// @trace REQ-BAOJS-018 wrapped-mode metric description.
const WRAPPED_METRIC: &str = "wrapped oracle_wrapper_script(warmup+iterations) wall-clock minus wrapper(0) startup, compile excluded, in-process";
const ORACLE_DEFAULT_TIMEOUT_SECS: u64 = 60;
const ORACLE_DEFAULT_STARTUP_WARMUP: usize = 2;
const ORACLE_DEFAULT_STARTUP_REPS: usize = 5;
/// @trace REQ-BAOJS-018: default startup-noise floor in milliseconds.
const ORACLE_DEFAULT_NOISE_FLOOR_MS: f64 = 0.2;
const NANOS_PER_MILLISECOND: f64 = 1_000_000.0;
/// @trace REQ-BAOJS-018: 100µs poll granularity. A 10ms sleep quantized every
/// oracle sample to a 10ms staircase; the v2d farm log showed startup/measured
/// readings at 20.50, 20.62, 30.78 and 40.93ms.
const ORACLE_POLL_INTERVAL: Duration = Duration::from_micros(100);
const ORACLE_STDERR_TAIL_CHARS: usize = 512;
/// (oracle id, gate literal, pass threshold): the oracle id is the binary
/// file name (`docs/oracle-execution-contract.md` "Output schema —
/// `baojs-bench-ratio-v1`").
const ORACLE_GATES: [(&str, &str, f64); 2] = [
    ("boa-0.22.0", "baojs>=10x", 10.0),
    ("sm153-baseline-153.3.0", "baojs>=0.5x", 0.5),
];

/// @trace REQ-BAOJS-018: one configured oracle binary.
struct OracleTarget {
    id: String,
    path: PathBuf,
}

/// @trace REQ-BAOJS-018: oracle id is the binary file name (for example
/// `boa-0.22.0` or `sm153-baseline-153.3.0`).
pub(crate) fn oracle_id(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("oracle path {} has no UTF-8 file name", path.display()))
}

/// @trace REQ-BAOJS-018: map an oracle id to its contract gate literal and
/// pass threshold; an unknown oracle id fails closed.
pub(crate) fn oracle_gate(oracle: &str) -> Result<(&'static str, f64), String> {
    ORACLE_GATES
        .iter()
        .find(|(id, _, _)| *id == oracle)
        .map(|(_, gate, threshold)| (*gate, *threshold))
        .ok_or_else(|| {
            format!(
                "unknown oracle id `{oracle}`: expected one of {}",
                ORACLE_GATES
                    .iter()
                    .map(|(id, _, _)| *id)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

/// @trace REQ-BAOJS-018 workload wrapper from the oracle execution contract:
/// an outer IIFE runs `total_iterations` body executions in an inner loop and
/// ends with the engine-neutral liveness probe. `total_iterations` is
/// `warmup + iterations` for the measured run and `0` for the startup probe.
pub(crate) fn oracle_wrapper_script(source: &str, total_iterations: usize) -> String {
    format!(
        "(function () {{\n  for (var __i = 0; __i < {total_iterations}; __i++) {{\n    {source}\n  }}\n  console.log(JSON.stringify(typeof result !== \"undefined\" ? result : null));\n}})();\n"
    )
}

/// @trace REQ-BAOJS-018 startup-floor subtraction:
/// `ns_per_op = (measured_ns - startup_ns) / iterations`. Returns `None` when
/// the sample is startup-dominated (`measured_ns < startup_ns`) or the divisor
/// is zero, so callers fail closed instead of fabricating a per-op value.
pub(crate) fn oracle_ns_per_op(
    measured_ns: u64,
    startup_ns: u64,
    iterations: usize,
) -> Option<f64> {
    if iterations == 0 || measured_ns < startup_ns {
        return None;
    }
    Some((measured_ns - startup_ns) as f64 / iterations as f64)
}

/// @trace REQ-BAOJS-018 startup floor aggregation: the minimum over the R
/// N=0 samples discards cold page-cache/JIT warm-up noise. An empty sample
/// set fails closed (`None`) rather than inventing a floor.
pub(crate) fn oracle_startup_min(samples: &[u64]) -> Option<u64> {
    samples.iter().copied().min()
}

/// @trace REQ-BAOJS-018: subtraction delta `measured_ns - startup_ns`; fails
/// closed (`None`) when `measured_ns < startup_ns` (startup-dominated).
pub(crate) fn oracle_delta_ns(measured_ns: u64, startup_ns: u64) -> Option<u64> {
    measured_ns.checked_sub(startup_ns)
}

/// @trace REQ-BAOJS-018: a delta below the noise floor has the
/// measured-minus-startup signal inside startup jitter, so `ns_per_op` would
/// be dividing jitter by iterations (a pseudo-ratio). Returns `true` (noise,
/// line status `startup-noise`) when `(measured_ns - startup_ns) <
/// floor_ms * 1e6`; an exact threshold value is a real measurement. The
/// millisecond floor is converted to ns and compared in f64 against the
/// exact u128 delta; non-finite or negative floors fail closed as noise.
/// Callers check startup-dominated (`measured_ns < startup_ns`) first.
pub(crate) fn oracle_noise_floor_check(measured_ns: u64, startup_ns: u64, floor_ms: f64) -> bool {
    if !floor_ms.is_finite() || floor_ms < 0.0 {
        return true;
    }
    let floor_ns = floor_ms * NANOS_PER_MILLISECOND;
    let delta_ns = u128::from(measured_ns).saturating_sub(u128::from(startup_ns));
    (delta_ns as f64) < floor_ns
}

/// @trace REQ-BAOJS-018: wrapped-mode fail-closed decision shared by
/// `--bench-wrapped`. Mirrors `run_oracle_case`: `measured_ns < startup_ns`
/// is `startup-dominated` (no delta, no ns_per_op); a delta inside the noise
/// floor is `startup-noise` (delta echoed, no ns_per_op); otherwise `ok` with
/// `(measured_ns - startup_ns) / iterations`. Reuses `oracle_delta_ns`,
/// `oracle_noise_floor_check` and `oracle_ns_per_op` so the status rules stay
/// single-sourced.
pub(crate) fn wrapped_ns_per_op(
    measured_ns: u64,
    startup_ns: u64,
    iterations: usize,
    noise_floor_ms: f64,
) -> (&'static str, Option<u64>, Option<f64>) {
    let Some(delta_ns) = oracle_delta_ns(measured_ns, startup_ns) else {
        return ("startup-dominated", None, None);
    };
    if oracle_noise_floor_check(measured_ns, startup_ns, noise_floor_ms) {
        return ("startup-noise", Some(delta_ns), None);
    }
    match oracle_ns_per_op(measured_ns, startup_ns, iterations) {
        Some(ns_per_op) => ("ok", Some(delta_ns), Some(ns_per_op)),
        // Zero iterations (callers reject iterations=0 before timing) fails
        // closed with the generic error status instead of fabricating a value.
        None => ("error", None, None),
    }
}

/// @trace REQ-BAOJS-018: bounded stderr tail attached to `error` status lines.
pub(crate) fn oracle_stderr_tail(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= ORACLE_STDERR_TAIL_CHARS {
        return Some(trimmed.to_owned());
    }
    let start = chars.len() - ORACLE_STDERR_TAIL_CHARS;
    Some(chars[start..].iter().copied().collect())
}

/// @trace REQ-BAOJS-018 `baojs-bench-oracle-v1` JSONL line: one per
/// (workload, oracle).
#[derive(Debug, Serialize)]
pub(crate) struct OracleBenchLine {
    pub(crate) schema: &'static str,
    pub(crate) case: String,
    pub(crate) oracle: String,
    pub(crate) iterations: usize,
    pub(crate) warmup: usize,
    pub(crate) measured_ns: Option<u64>,
    pub(crate) startup_ns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) startup_reps: Option<usize>,
    /// @trace REQ-BAOJS-018: `measured_ns - startup_ns`, echoed for audit
    /// when both timestamps exist (ok and startup-noise lines).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) delta_ns: Option<u64>,
    pub(crate) ns_per_op: Option<f64>,
    pub(crate) status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stderr_tail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
}

/// @trace REQ-BAOJS-018 `baojs-bench-ratio-v1` JSONL line: one per
/// (workload, oracle); `not-computed` fails closed when either side is not ok.
#[derive(Debug, Serialize)]
pub(crate) struct OracleRatioLine {
    pub(crate) schema: &'static str,
    pub(crate) case: String,
    pub(crate) oracle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) baojs_ns_per_op: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) oracle_ns_per_op: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ratio: Option<f64>,
    pub(crate) gate: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<&'static str>,
    pub(crate) gate_pass: bool,
}

/// @trace REQ-BAOJS-018 ratio aggregation, fail-closed: both sides must be
/// present as finite non-negative values with a positive baojs denominator.
/// `ratio = oracle_ns_per_op / baojs_ns_per_op`; any missing or non-ok side
/// yields `status: "not-computed"` with `gate_pass: false`.
pub(crate) fn build_oracle_ratio_line(
    case: &str,
    oracle: &str,
    oracle_ns_per_op: Option<f64>,
    baojs_ns_per_op: Option<f64>,
) -> Result<OracleRatioLine, String> {
    let (gate, threshold) = oracle_gate(oracle)?;
    let oracle_value = oracle_ns_per_op.filter(|value| value.is_finite() && *value >= 0.0);
    let baojs_value = baojs_ns_per_op.filter(|value| value.is_finite() && *value > 0.0);
    match (oracle_value, baojs_value) {
        (Some(oracle_value), Some(baojs_value)) => {
            let ratio = oracle_value / baojs_value;
            Ok(OracleRatioLine {
                schema: ORACLE_RATIO_SCHEMA,
                case: case.to_owned(),
                oracle: oracle.to_owned(),
                baojs_ns_per_op: Some(baojs_value),
                oracle_ns_per_op: Some(oracle_value),
                ratio: Some(ratio),
                gate,
                status: None,
                gate_pass: ratio >= threshold,
            })
        }
        _ => Ok(OracleRatioLine {
            schema: ORACLE_RATIO_SCHEMA,
            case: case.to_owned(),
            oracle: oracle.to_owned(),
            baojs_ns_per_op: baojs_value,
            oracle_ns_per_op: oracle_value,
            ratio: None,
            gate,
            status: Some("not-computed"),
            gate_pass: false,
        }),
    }
}

/// @trace REQ-BAOJS-018: one parsed line of `baojs-harness --bench` stdout.
#[derive(Deserialize)]
struct BaojsBenchLine {
    case: String,
    #[serde(default)]
    ns_per_op: Option<f64>,
    #[serde(default)]
    status: Option<String>,
}

/// @trace REQ-BAOJS-018: parse `baojs-harness --bench` stdout JSONL. Only
/// lines with `status == "ok"` and a positive finite `ns_per_op` are eligible
/// for ratio computation; non-ok lines are refused (mapped to `None`).
/// Malformed JSON and duplicate case rows fail closed.
pub(crate) fn parse_baojs_bench(text: &str) -> Result<HashMap<String, Option<f64>>, String> {
    let mut results = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let record: BaojsBenchLine = serde_json::from_str(trimmed)
            .map_err(|error| format!("invalid baojs-bench line {}: {error}", index + 1))?;
        let eligible = record.status.as_deref() == Some("ok")
            && record
                .ns_per_op
                .is_some_and(|value| value.is_finite() && value > 0.0);
        let value = if eligible { record.ns_per_op } else { None };
        if results.insert(record.case.clone(), value).is_some() {
            return Err(format!(
                "duplicate case `{}` in baojs-bench input",
                record.case
            ));
        }
    }
    Ok(results)
}

/// @trace REQ-BAOJS-018: child process outcome classes that feed the
/// fail-closed status set.
enum OracleProcessOutcome {
    Exited { success: bool, code: Option<i32> },
    Timeout,
    Missing,
    SpawnFailed,
}

/// @trace REQ-BAOJS-018: one oracle spawn result.
struct OracleProcessResult {
    outcome: OracleProcessOutcome,
    elapsed_ns: u64,
    stderr_tail: Option<String>,
    detail: Option<String>,
}

/// @trace REQ-BAOJS-018: saturating wall-clock to nanoseconds.
fn duration_nanos(duration: Duration) -> u64 {
    match u64::try_from(duration.as_nanos()) {
        Ok(value) => value,
        Err(_) => u64::MAX,
    }
}

/// @trace REQ-BAOJS-018: unique temp wrapper path under the OS temp directory.
fn oracle_temp_script_path() -> PathBuf {
    static ORACLE_SCRIPT_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = ORACLE_SCRIPT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let timestamp = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos(),
        Err(_) => 0,
    };
    env::temp_dir().join(format!(
        "baojs-oracle-{}-{timestamp}-{sequence}.js",
        std::process::id()
    ))
}

/// @trace REQ-BAOJS-018: process wall-clock from spawn to exit. Pipes are
/// drained on helper threads so a chatty oracle cannot block on a full pipe;
/// `try_wait` is polled every 100µs (a 10ms poll quantized `elapsed_ns` to a
/// 10ms staircase: 20.50/20.62/30.78/40.93ms in the v2d farm log) and the
/// child is killed at the hard timeout.
fn run_oracle_process(oracle: &Path, script_path: &Path, timeout: Duration) -> OracleProcessResult {
    let started = Instant::now();
    let mut child = match Command::new(oracle)
        .arg(script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let elapsed_ns = duration_nanos(started.elapsed());
            let detail = format!("cannot spawn oracle {}: {error}", oracle.display());
            let outcome = if error.kind() == io::ErrorKind::NotFound {
                OracleProcessOutcome::Missing
            } else {
                OracleProcessOutcome::SpawnFailed
            };
            return OracleProcessResult {
                outcome,
                elapsed_ns,
                stderr_tail: None,
                detail: Some(detail),
            };
        }
    };
    let stdout_reader = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let mut poll_error: Option<String> = None;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(ORACLE_POLL_INTERVAL);
            }
            Err(error) => {
                poll_error = Some(format!("cannot poll oracle process: {error}"));
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    if timed_out {
        // The hard timeout bounds the spawn itself. Detach the drain threads:
        // a killed oracle's pipes normally close immediately, and a descendant
        // still holding a descriptor must not extend the timeout.
        drop(stdout_reader);
        drop(stderr_reader);
        return OracleProcessResult {
            outcome: OracleProcessOutcome::Timeout,
            elapsed_ns: duration_nanos(started.elapsed()),
            stderr_tail: None,
            detail: Some(format!(
                "oracle exceeded the {}s timeout and was killed",
                timeout.as_secs()
            )),
        };
    }
    let elapsed_ns = duration_nanos(started.elapsed());
    if let Some(reader) = stdout_reader
        && reader.join().is_err()
    {
        poll_error.get_or_insert_with(|| "stdout reader thread panicked".to_owned());
    }
    let stderr_bytes = match stderr_reader {
        Some(reader) => match reader.join() {
            Ok(bytes) => bytes,
            Err(_) => {
                poll_error.get_or_insert_with(|| "stderr reader thread panicked".to_owned());
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    let stderr_tail = oracle_stderr_tail(&stderr_bytes);
    if let Some(error) = poll_error {
        return OracleProcessResult {
            outcome: OracleProcessOutcome::SpawnFailed,
            elapsed_ns,
            stderr_tail,
            detail: Some(error),
        };
    }
    match status {
        Some(status) => OracleProcessResult {
            outcome: OracleProcessOutcome::Exited {
                success: status.success(),
                code: status.code(),
            },
            elapsed_ns,
            stderr_tail,
            detail: None,
        },
        None => OracleProcessResult {
            outcome: OracleProcessOutcome::SpawnFailed,
            elapsed_ns,
            stderr_tail,
            detail: Some("oracle process ended without an exit status".to_owned()),
        },
    }
}

/// @trace REQ-BAOJS-018: write the wrapper to a unique temp file, run one
/// oracle process on it, and remove the temp file afterwards. A missing
/// oracle is detected before any temp file is written.
fn run_oracle_script(oracle: &Path, script: &str, timeout: Duration) -> OracleProcessResult {
    if !oracle.exists() {
        return OracleProcessResult {
            outcome: OracleProcessOutcome::Missing,
            elapsed_ns: 0,
            stderr_tail: None,
            detail: Some(format!("oracle binary {} does not exist", oracle.display())),
        };
    }
    let script_path = oracle_temp_script_path();
    if let Err(error) = fs::write(&script_path, script) {
        return OracleProcessResult {
            outcome: OracleProcessOutcome::SpawnFailed,
            elapsed_ns: 0,
            stderr_tail: None,
            detail: Some(format!(
                "cannot write oracle wrapper script {}: {error}",
                script_path.display()
            )),
        };
    }
    let result = run_oracle_process(oracle, &script_path, timeout);
    match fs::remove_file(&script_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => eprintln!(
            "warning: cannot remove temporary oracle script {}: {error}",
            script_path.display()
        ),
    }
    result
}

/// @trace REQ-BAOJS-018: per-(workload, oracle) run inputs.
struct OracleCaseRun<'a> {
    case: &'a str,
    source: &'a str,
    oracle_id: &'a str,
    oracle_path: &'a Path,
    iterations: usize,
    warmup: usize,
    total_iterations: usize,
    timeout: Duration,
    startup_warmup: usize,
    startup_reps: usize,
    noise_floor_ms: f64,
}

/// @trace REQ-BAOJS-018: describe a non-zero child exit for the line detail.
fn oracle_exit_detail(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("exit code {code}"),
        None => "terminated by signal".to_owned(),
    }
}

/// @trace REQ-BAOJS-018: run one oracle probe. A fail-closed outcome
/// (missing/timeout/non-zero exit/spawn failure) is written onto the line and
/// stops the sequence with `Err(())`; a clean exit 0 returns its wall-clock.
fn run_oracle_probe(
    run: &OracleCaseRun<'_>,
    script: &str,
    phase: &str,
    line: &mut OracleBenchLine,
) -> Result<u64, ()> {
    let probe = run_oracle_script(run.oracle_path, script, run.timeout);
    match probe.outcome {
        OracleProcessOutcome::Missing => {
            line.status = "oracle-missing";
            line.detail = probe.detail;
            Err(())
        }
        OracleProcessOutcome::Timeout => {
            line.status = "timeout";
            line.detail = Some(match probe.detail {
                Some(detail) => format!("{phase}: {detail}"),
                None => format!("{phase}: timed out"),
            });
            Err(())
        }
        OracleProcessOutcome::SpawnFailed => {
            line.status = "error";
            line.stderr_tail = probe.stderr_tail;
            line.detail = Some(match probe.detail {
                Some(detail) => format!("{phase}: {detail}"),
                None => format!("{phase}: spawn failed"),
            });
            Err(())
        }
        OracleProcessOutcome::Exited {
            success: false,
            code,
        } => {
            line.status = "error";
            line.stderr_tail = probe.stderr_tail;
            line.detail = Some(format!("{phase}: {}", oracle_exit_detail(code)));
            Err(())
        }
        OracleProcessOutcome::Exited { success: true, .. } => Ok(probe.elapsed_ns),
    }
}

/// @trace REQ-BAOJS-018: probe sequence fixed by the contract "Startup floor"
/// section: K throwaway N=0 spawns, R N=0 samples (minimum = `startup_ns`),
/// K throwaway N=total_iterations spawns, then one measured
/// N=total_iterations spawn. Any fail-closed outcome terminates the sequence.
fn run_oracle_case(run: &OracleCaseRun<'_>) -> OracleBenchLine {
    let mut line = OracleBenchLine {
        schema: ORACLE_SCHEMA,
        case: run.case.to_owned(),
        oracle: run.oracle_id.to_owned(),
        iterations: run.iterations,
        warmup: run.warmup,
        measured_ns: None,
        startup_ns: None,
        startup_reps: None,
        delta_ns: None,
        ns_per_op: None,
        status: "error",
        stderr_tail: None,
        detail: None,
    };
    let startup_script = oracle_wrapper_script(run.source, 0);
    for _ in 0..run.startup_warmup {
        if run_oracle_probe(run, &startup_script, "startup warmup", &mut line).is_err() {
            return line;
        }
    }
    let mut startup_samples = Vec::with_capacity(run.startup_reps);
    for rep in 1..=run.startup_reps {
        let phase = format!("startup rep {rep}");
        match run_oracle_probe(run, &startup_script, &phase, &mut line) {
            Ok(elapsed_ns) => startup_samples.push(elapsed_ns),
            Err(()) => return line,
        }
    }
    let Some(startup_ns) = oracle_startup_min(&startup_samples) else {
        line.status = "error";
        line.detail = Some("startup floor produced no samples".to_owned());
        return line;
    };
    line.startup_ns = Some(startup_ns);
    line.startup_reps = Some(run.startup_reps);

    let measured_script = oracle_wrapper_script(run.source, run.total_iterations);
    for _ in 0..run.startup_warmup {
        if run_oracle_probe(run, &measured_script, "measured warmup", &mut line).is_err() {
            return line;
        }
    }
    let measured_ns = match run_oracle_probe(run, &measured_script, "measured run", &mut line) {
        Ok(elapsed_ns) => elapsed_ns,
        Err(()) => return line,
    };
    line.measured_ns = Some(measured_ns);
    match (
        oracle_delta_ns(measured_ns, startup_ns),
        oracle_ns_per_op(measured_ns, startup_ns, run.iterations),
    ) {
        (Some(delta_ns), Some(ns_per_op)) => {
            line.delta_ns = Some(delta_ns);
            if oracle_noise_floor_check(measured_ns, startup_ns, run.noise_floor_ms) {
                // The subtractive signal sits inside startup jitter; emitting
                // ns_per_op here would divide noise by iterations, so the
                // ratio aggregator must refuse this workload (fail-closed).
                line.status = "startup-noise";
            } else {
                line.ns_per_op = Some(ns_per_op);
                line.status = "ok";
            }
        }
        _ => {
            line.status = "startup-dominated";
        }
    }
    line
}

/// @trace REQ-BAOJS-018: configured oracle binaries in invocation order
/// (`--boa` then `--sm153`); ids and gates are validated fail-closed.
fn oracle_targets(options: &Options) -> Result<Vec<OracleTarget>, String> {
    let mut targets = Vec::new();
    if let Some(path) = options.boa.as_ref() {
        targets.push(OracleTarget {
            id: oracle_id(path)?,
            path: path.clone(),
        });
    }
    if let Some(path) = options.sm153.as_ref() {
        targets.push(OracleTarget {
            id: oracle_id(path)?,
            path: path.clone(),
        });
    }
    if targets.is_empty() {
        return Err("--bench-oracle requires at least one of --boa or --sm153".to_owned());
    }
    for target in &targets {
        oracle_gate(&target.id)?;
    }
    Ok(targets)
}

/// @trace REQ-BAOJS-018: serialize one JSONL output line.
fn serialize_json_line<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| format!("cannot serialize oracle line: {error}"))
}

/// @trace REQ-BAOJS-018 `--bench-oracle` mode per
/// `docs/oracle-execution-contract.md`: emit `baojs-bench-oracle-v1` lines
/// (one per workload × oracle) followed by `baojs-bench-ratio-v1` lines (one
/// per workload × oracle; `not-computed` fail-closed when either side is not
/// ok), to stdout and `--output` when given.
fn run_bench_oracle(options: &Options) -> Result<(), String> {
    let baojs_bench_path = options
        .baojs_bench
        .as_ref()
        .ok_or("--bench-oracle requires --baojs-bench <jsonl>")?;
    let baojs_text = fs::read_to_string(baojs_bench_path)
        .map_err(|error| format!("cannot read {}: {error}", baojs_bench_path.display()))?;
    let baojs_bench = parse_baojs_bench(&baojs_text)?;
    let targets = oracle_targets(options)?;
    let text = fs::read_to_string(&options.cases)
        .map_err(|error| format!("cannot read {}: {error}", options.cases.display()))?;
    let bench: BenchFile =
        serde_json::from_str(&text).map_err(|error| format!("invalid bench file: {error}"))?;
    if bench.measured {
        return Err(
            "bench case file carries measured results; it must contain workloads only".to_owned(),
        );
    }
    let timeout = Duration::from_secs(options.oracle_timeout_secs);
    let mut oracle_line_texts = Vec::new();
    let mut oracle_results: Vec<(String, String, Option<f64>)> = Vec::new();
    for case in &bench.cases {
        let iterations = options.oracle_iterations.unwrap_or(case.iterations);
        let warmup = options.oracle_warmup.unwrap_or(case.warmup);
        if iterations == 0 {
            return Err(format!(
                "bench `{}` has iterations=0; refusing to divide by zero",
                case.name
            ));
        }
        let total_iterations = warmup
            .checked_add(iterations)
            .ok_or_else(|| format!("bench `{}` warmup + iterations overflows usize", case.name))?;
        for target in &targets {
            let run = OracleCaseRun {
                case: &case.name,
                source: &case.source,
                oracle_id: &target.id,
                oracle_path: &target.path,
                iterations,
                warmup,
                total_iterations,
                timeout,
                startup_warmup: options.oracle_startup_warmup,
                startup_reps: options.oracle_startup_reps,
                noise_floor_ms: options.oracle_noise_floor_ms,
            };
            let line = run_oracle_case(&run);
            let oracle_ns = if line.status == "ok" {
                line.ns_per_op
            } else {
                None
            };
            oracle_results.push((case.name.clone(), target.id.clone(), oracle_ns));
            oracle_line_texts.push(serialize_json_line(&line)?);
        }
    }
    let mut ratio_line_texts = Vec::new();
    for (case_name, oracle_name, oracle_ns) in &oracle_results {
        let baojs_ns = baojs_bench.get(case_name).copied().flatten();
        let line = build_oracle_ratio_line(case_name, oracle_name, *oracle_ns, baojs_ns)?;
        ratio_line_texts.push(serialize_json_line(&line)?);
    }
    let mut lines = oracle_line_texts;
    lines.extend(ratio_line_texts);
    if let Some(path) = options.output.as_ref() {
        let mut content = String::new();
        for line in &lines {
            content.push_str(line);
            content.push('\n');
        }
        fs::write(path, content)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    for line in &lines {
        println!("{line}");
    }
    Ok(())
}

/// @trace REQ-BAOJS-018: wrapped-mode sample collector: `warmup` throwaway
/// runs followed by `reps` timed samples over the already-compiled program.
fn collect_wrapped_samples<F>(
    warmup: usize,
    reps: usize,
    mut run_once: F,
) -> Result<Vec<u64>, String>
where
    F: FnMut() -> Result<Duration, String>,
{
    for _ in 0..warmup {
        run_once()?;
    }
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        samples.push(duration_nanos(run_once()?));
    }
    Ok(samples)
}

/// @trace REQ-BAOJS-018 in-process wrapped benchmark mode (`--bench-wrapped`):
/// uses the same `oracle_wrapper_script(source, warmup + iterations)` inner
/// loop as the process-external oracles, compiles both the `wrapper(0)` probe
/// and the total wrapper once per case outside the timing window, takes the
/// minimum over K warmups + R samples for `startup_ns` and `measured_ns`,
/// subtracts the startup floor, and emits one `baojs-bench-wrapped-v1` line
/// per case that `parse_baojs_bench` can consume directly.
fn run_bench_wrapped(options: &Options) -> Result<(), String> {
    let text = fs::read_to_string(&options.cases)
        .map_err(|error| format!("cannot read {}: {error}", options.cases.display()))?;
    let bench: BenchFile =
        serde_json::from_str(&text).map_err(|error| format!("invalid bench file: {error}"))?;
    if bench.measured {
        return Err(
            "bench case file carries measured results; it must contain workloads only".to_owned(),
        );
    }
    for case in bench.cases {
        if case.iterations == 0 {
            return Err(format!(
                "bench `{}` has iterations=0; refusing to divide by zero",
                case.name
            ));
        }
        let total_iterations = case
            .warmup
            .checked_add(case.iterations)
            .ok_or_else(|| format!("bench `{}` warmup + iterations overflows usize", case.name))?;
        let wrapper_zero = oracle_wrapper_script(&case.source, 0);
        let wrapper_total = oracle_wrapper_script(&case.source, total_iterations);
        let zero_program = baojs_interpreter::compile(&wrapper_zero).map_err(|error| {
            format!(
                "bench `{}` compile startup wrapper failed: {error}",
                case.name
            )
        })?;
        let total_program = baojs_interpreter::compile(&wrapper_total).map_err(|error| {
            format!(
                "bench `{}` compile measured wrapper failed: {error}",
                case.name
            )
        })?;
        let startup_samples = collect_wrapped_samples(
            options.oracle_startup_warmup,
            options.oracle_startup_reps,
            || {
                let started = Instant::now();
                let mut vm = baojs_interpreter::Vm::with_host(
                    Rc::clone(&zero_program),
                    Box::new(baojs_interpreter::NullHost),
                );
                if let Some(threshold) = options.jit_threshold {
                    vm.enable_jit(threshold).map_err(|error| {
                        format!("bench `{}` enable_jit failed: {error}", case.name)
                    })?;
                }
                vm.run().map_err(|error| {
                    format!("bench `{}` startup wrapper failed: {error}", case.name)
                })?;
                Ok(started.elapsed())
            },
        )?;
        let Some(startup_ns) = oracle_startup_min(&startup_samples) else {
            return Err(format!(
                "bench `{}` startup floor produced no samples",
                case.name
            ));
        };
        let measured_samples = collect_wrapped_samples(
            options.oracle_startup_warmup,
            options.oracle_startup_reps,
            || {
                let started = Instant::now();
                let mut vm = baojs_interpreter::Vm::with_host(
                    Rc::clone(&total_program),
                    Box::new(baojs_interpreter::NullHost),
                );
                if let Some(threshold) = options.jit_threshold {
                    vm.enable_jit(threshold).map_err(|error| {
                        format!("bench `{}` enable_jit failed: {error}", case.name)
                    })?;
                }
                vm.run().map_err(|error| {
                    format!("bench `{}` measured wrapper failed: {error}", case.name)
                })?;
                Ok(started.elapsed())
            },
        )?;
        let Some(measured_ns) = oracle_startup_min(&measured_samples) else {
            return Err(format!(
                "bench `{}` measured phase produced no samples",
                case.name
            ));
        };
        let (status, delta_ns, ns_per_op) = wrapped_ns_per_op(
            measured_ns,
            startup_ns,
            case.iterations,
            options.oracle_noise_floor_ms,
        );
        let mut line = json!({
            "schema": WRAPPED_SCHEMA,
            "case": case.name,
            "iterations": case.iterations,
            "warmup": case.warmup,
            "startup_reps": options.oracle_startup_reps,
            "measured_ns": measured_ns,
            "startup_ns": startup_ns,
            "ns_per_op": ns_per_op,
            "metric": WRAPPED_METRIC,
            "status": status,
        });
        if let Some(delta_ns) = delta_ns {
            line["delta_ns"] = json!(delta_ns);
        }
        if let Some(threshold) = options.jit_threshold {
            line["jit_threshold"] = json!(threshold);
        }
        println!("{line}");
    }
    Ok(())
}

fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let result = if options.bench_oracle {
        run_bench_oracle(&options)
    } else if options.bench_wrapped {
        run_bench_wrapped(&options)
    } else if options.bench {
        run_bench(&options)
    } else if options.bench_phases {
        run_bench_phases(&options)
    } else if let Some(soak) = options.soak.as_ref() {
        run_soak(soak)
    } else {
        run_test262(&options)
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GateBasis, HOST_ONLY_FEATURES, Mode, OUT_OF_SCOPE_FEATURES,
        OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES, VariantResult, aggregate_status,
        find_gated_feature, gate_for_feature, run_all_variants, runtime_compile_failure,
    };

    fn variant_result(mode: Mode, status: &'static str) -> VariantResult {
        VariantResult {
            mode: mode.name(),
            status,
            error: None,
        }
    }

    #[test]
    fn runtime_negative_rejects_compile_phase_errors() {
        // A compile/early-error with the same constructor name as the expected
        // runtime error must not count as a runtime-negative pass.
        let error = baojs_interpreter::compile("var ;").expect_err("source must not parse");
        let result = runtime_compile_failure(Mode::Sloppy, "SyntaxError", error);
        assert_eq!(result.status, "fail");
    }

    #[test]
    fn unsupported_variants_record_the_engine_error_text() {
        // @trace REQ-PURE-015 the JSONL `variants[].error` field must carry the
        // engine's Unsupported text so the 195 engine-surface cases stay
        // attributable instead of reporting an empty string.
        let error = baojs_interpreter::compile("class C { [x]() {} }")
            .expect_err("computed class method names are an unsupported engine surface");
        assert_eq!(error.kind, baojs_interpreter::ErrorKind::Unsupported);
        let result = runtime_compile_failure(Mode::Sloppy, "TypeError", error);
        assert_eq!(result.status, "unsupported(engine-surface)");
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|text| text.contains("Unsupported")),
            "unsupported variants must record the engine error text"
        );
    }

    #[test]
    fn all_variants_run_after_a_failing_variant() {
        // @trace REQ-BAOJS-021 regression-gate fidelity: a failing sloppy
        // variant must not prevent the strict variant from executing; every
        // variant is recorded individually.
        let flags: Vec<String> = Vec::new();
        let mut executed: Vec<&'static str> = Vec::new();
        let variants = run_all_variants(&flags, |mode| {
            executed.push(mode.name());
            variant_result(mode, if mode == Mode::Sloppy { "fail" } else { "pass" })
        });
        assert_eq!(executed, vec!["sloppy", "strict"]);
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].mode, "sloppy");
        assert_eq!(variants[0].status, "fail");
        assert_eq!(variants[1].mode, "strict");
        assert_eq!(variants[1].status, "pass");
    }

    #[test]
    fn variant_selection_honors_mode_flags() {
        // onlyStrict / noStrict restrict the variant set; default runs both.
        let only_strict = vec!["onlyStrict".to_owned()];
        let variants = run_all_variants(&only_strict, |mode| variant_result(mode, "pass"));
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].mode, "strict");

        let no_strict = vec!["noStrict".to_owned()];
        let variants = run_all_variants(&no_strict, |mode| variant_result(mode, "pass"));
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].mode, "sloppy");

        let none: Vec<String> = Vec::new();
        let variants = run_all_variants(&none, |mode| variant_result(mode, "pass"));
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].mode, "sloppy");
        assert_eq!(variants[1].mode, "strict");
    }

    #[test]
    fn file_level_status_requires_all_variants_to_pass() {
        // File-level pass is only granted when every variant passes; a single
        // failing variant fails the file.
        let all_pass = vec![
            variant_result(Mode::Sloppy, "pass"),
            variant_result(Mode::Strict, "pass"),
        ];
        assert_eq!(aggregate_status(&all_pass), "pass");

        let one_fail = vec![
            variant_result(Mode::Sloppy, "pass"),
            variant_result(Mode::Strict, "fail"),
        ];
        assert_eq!(aggregate_status(&one_fail), "fail");

        let sloppy_fail_strict_pass = vec![
            variant_result(Mode::Sloppy, "fail"),
            variant_result(Mode::Strict, "pass"),
        ];
        assert_eq!(aggregate_status(&sloppy_fail_strict_pass), "fail");
    }

    #[test]
    fn feature_gate_covers_host_only_and_out_of_scope_with_distinct_bases() {
        // @trace REQ-BAOJS-036 @trace REQ-BAOJS-039 AC2: one gate consults both
        // sets; the two out-of-scope kinds get different basis text and never
        // share the host-only wording.
        assert_eq!(gate_for_feature("IsHTMLDDA"), Some(GateBasis::HostOnly));
        assert_eq!(
            gate_for_feature("Temporal"),
            Some(GateBasis::OutsideScopeUnrequiredProposal)
        );
        for feature in [
            "canonical-tz",
            "Intl.Era-monthcode",
            "Intl.DateTimeFormat-dayPeriod",
        ] {
            assert_eq!(
                gate_for_feature(feature),
                Some(GateBasis::OutsideScopePostEs2020),
                "unexpected basis for {feature}"
            );
        }
    }

    #[test]
    fn feature_gate_does_not_touch_in_scope_features() {
        // @trace REQ-BAOJS-036: features the ES2020 scope exercises must stay
        // evaluated, never reported unsupported.
        for feature in [
            "Intl.DateTimeFormat-fractionalSecondDigits",
            "Intl.DateTimeFormat-formatRange",
            "Intl.DateTimeFormat-datetimestyle",
            "Intl.DateTimeFormat-extend-timezonename",
            "Intl.Locale",
            "Intl.Locale-info",
            "Intl-enumeration",
            "Array.prototype.includes",
            "BigInt",
            "Intl.DateTimeFormat-hourCycle",
        ] {
            assert_eq!(gate_for_feature(feature), None, "in-scope tag {feature}");
        }
    }

    #[test]
    fn feature_gate_reports_first_gated_tag_and_basis() {
        // A file may carry several gated tags (e.g. Temporal + Intl.Era-monthcode);
        // the first tag in frontmatter order decides and its basis is returned.
        let both = vec!["Intl.Era-monthcode".to_owned(), "Temporal".to_owned()];
        assert_eq!(
            find_gated_feature(&both),
            Some(("Intl.Era-monthcode", GateBasis::OutsideScopePostEs2020))
        );
        let temporal_first = vec!["Temporal".to_owned(), "Intl.Era-monthcode".to_owned()];
        assert_eq!(
            find_gated_feature(&temporal_first),
            Some(("Temporal", GateBasis::OutsideScopeUnrequiredProposal))
        );
        assert_eq!(
            find_gated_feature(&["BigInt".to_owned(), "IsHTMLDDA".to_owned()]),
            Some(("IsHTMLDDA", GateBasis::HostOnly))
        );
        assert_eq!(find_gated_feature(&["BigInt".to_owned()]), None);
    }

    #[test]
    fn out_of_scope_constants_partition_exactly() {
        // The unrequired-proposal subset must be a proper subset of the full
        // out-of-scope set, with the remaining post-ES2020 tags disjoint.
        assert_eq!(OUT_OF_SCOPE_FEATURES.len(), 4);
        assert_eq!(OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES, ["Temporal"]);
        assert!(
            OUT_OF_SCOPE_UNREQUIRED_PROPOSAL_FEATURES
                .iter()
                .all(|feature| OUT_OF_SCOPE_FEATURES.contains(feature))
        );
        assert!(
            !HOST_ONLY_FEATURES
                .iter()
                .any(|feature| OUT_OF_SCOPE_FEATURES.contains(feature))
        );
    }
}
