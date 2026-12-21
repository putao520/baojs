//! Intl misc residual regressions round 2 (REQ-BAOJS-039 / REQ-BAOJS-029 /
//! REQ-BAOJS-034 / REQ-BAOJS-032, PRD-REQ-BAOJS-010): canonical locale keyword
//! value handling for the `ks` (collation) and `ms` (measurement system)
//! Unicode extension keys, `Intl.Locale.prototype.getHourCycles` region
//! resolution, collation availability for Lingala (`ln` phonetic), and
//! `GetOptionsObject` non-object option TypeError coverage.
//!
//! Every JS case runs a real script through `execute_with_host`; service cases
//! call the public `baojs_interpreter::intl` service surface directly.
//!
//! Pinned test262 evidence paths (test/intl402):
//! - `ListFormat/constructor/constructor/options-getoptionsobject.js`
//! - `Intl/supportedValuesOf/collations-accepted-by-Collator.js`
//! - `Locale/prototype/getHourCycles/likely-subtags-region.js`
//! - `Intl/getCanonicalLocales/transformed-ext-canonical.js`
//! - `Intl/getCanonicalLocales/unicode-ext-canonicalize-col-strength.js`
//! - `Intl/getCanonicalLocales/unicode-ext-canonicalize-measurement-system.js`
//! - `Intl/getCanonicalLocales/unicode-ext-canonicalize-calendar.js` (ca alias
//!   coverage, exercised alongside ks/ms)
//!
//! Design note: `FallbackSymbol/per-realm.js` ($262.evalScript completion value)
//! is reported to the Commander instead of being implemented here — it requires
//! edits to vm.rs/builtins.rs which are owned by the g9b-regression-fix agent.
//! This task's write domain is `crates/interpreter/src/intl/` only.
//!
//! @trace REQ-BAOJS-039 @trace REQ-BAOJS-029 @trace REQ-BAOJS-034 @trace
//! REQ-BAOJS-032 @trace PRD-REQ-BAOJS-010

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{Error, HostHooks, execute_with_host};

struct Recording(Rc<RefCell<Vec<String>>>);

impl HostHooks for Recording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn run(source: &str) -> Result<Vec<String>, Error> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    execute_with_host(source, Box::new(Recording(lines.clone())))?;
    let captured = lines.borrow().clone();
    Ok(captured)
}

fn expect(source: &str, expected: &[&str]) {
    match run(source) {
        Ok(lines) => {
            let expected: Vec<String> = expected.iter().map(|line| (*line).to_owned()).collect();
            assert_eq!(lines, expected, "unexpected output for:\n{source}");
        }
        Err(error) => panic!("expected success, got {error}\nscript:\n{source}"),
    }
}

// ---------------------------------------------------------------------------
// ListFormat / Intl constructors: GetOptionsObject non-object options throw TypeError
// ---------------------------------------------------------------------------

#[test]
fn list_format_constructor_non_object_options_throw_type_error() {
    // Mirrors test262 ListFormat/constructor/constructor/options-getoptionsobject.js:
    // null, booleans, strings, numbers, Symbols, and BigInts are not objects and
    // must yield a TypeError from InitializeListFormat's GetOptionsObject step.
    let source = r#"
var optionsArguments = [null, true, false, "test", 7, Symbol(), 123456789n];
for (var options of optionsArguments) {
  var threw = false;
  try {
    new Intl.ListFormat([], options);
  } catch (e) {
    threw = e instanceof TypeError;
  }
  console.log(threw);
}
"#;
    expect(
        source,
        &["true", "true", "true", "true", "true", "true", "true"],
    );
}

// ---------------------------------------------------------------------------
// Intl.supportedValuesOf("collation"): Lingala phonetic is supported by Collator
// ---------------------------------------------------------------------------

#[test]
fn collation_phonetic_supported_for_lingala() {
    // Mirrors test262 Intl/supportedValuesOf/collations-accepted-by-Collator.js:
    // every value returned by supportedValuesOf("collation") must be usable with
    // new Intl.Collator(locale, {collation}). CLDR 49 declares "phonetic" a
    // tailoring for Lingala ("ln"); ICU4X 2.4's baked CollationMetadataV1
    // carries no LN entry, so the host injects "phonetic" for ln here so
    // `new Intl.Collator("ln", {collation:"phonetic"})` resolves to "phonetic".
    expect(
        r#"
console.log(new Intl.Collator("ln", {collation:"phonetic"}).resolvedOptions().collation === "phonetic");
console.log(Intl.supportedValuesOf("collation").includes("phonetic"));
"#,
        &["true", "true"],
    );
}

// ---------------------------------------------------------------------------
// Locale.prototype.getHourCycles: bare language resolves via Add Likely Subtags
// ---------------------------------------------------------------------------

#[test]
fn hour_cycles_bare_language_matches_likely_region_locale() {
    // Mirrors test262 Locale/prototype/getHourCycles/likely-subtags-region.js:
    // when the locale has no region subtag, Add Likely Subtags derives the
    // region whose hour cycle preference is returned; the bare language locale
    // must equal the likely-region locale.
    expect(
        r#"
var candidates = ["am-ET","bn-BD","el-GR","fil-PH","hi-IN","ko-KR","ms-MY","ur-PK"];
var found = false;
for (var i = 0; i < candidates.length; i++) {
  var candidate = candidates[i];
  var locale = new Intl.Locale(candidate);
  var hourCyclesWithLikelyRegion = locale.getHourCycles();
  var bareLanguage = locale.language;
  var fallbackLocale = new Intl.Locale(bareLanguage + "-001");
  var equal = true;
  var a = fallbackLocale.getHourCycles();
  var b = hourCyclesWithLikelyRegion;
  if (a.length !== b.length) {
    equal = false;
  } else {
    for (var k = 0; k < a.length; k++) {
      if (a[k] !== b[k]) { equal = false; break; }
    }
  }
  if (!equal) {
    console.log(bareLanguage);
    console.log(hourCyclesWithLikelyRegion.join(","));
    found = true;
    break;
  }
}
if (!found) {
  console.log("NO_SUITABLE_DATA");
}
"#,
        &["am", "h12"],
    );
}

// ---------------------------------------------------------------------------
// Intl.getCanonicalLocales: transformed-extension canonicalization (t m0 names -> prprname)
// ---------------------------------------------------------------------------

#[test]
fn transformed_extension_canonicalize_names_to_prprname() {
    expect(
        r#"
console.log(Intl.getCanonicalLocales("und-Latn-t-und-hani-m0-names")[0]);
console.log(Intl.getCanonicalLocales("en-t-m0-true")[0]);
"#,
        &["und-Latn-t-und-hani-m0-prprname", "en-t-m0-true"],
    );
}

// ---------------------------------------------------------------------------
// Intl.getCanonicalLocales: Unicode extension collation strength aliases (ks)
// ---------------------------------------------------------------------------

#[test]
fn col_strength_aliases_canonicalize() {
    expect(
        r#"
console.log(Intl.getCanonicalLocales("und-u-ks-primary")[0]);
console.log(Intl.getCanonicalLocales("und-u-ks-tertiary")[0]);
"#,
        &["und-u-ks-level1", "und-u-ks-level3"],
    );
}

#[test]
fn col_strength_non_alias_unchanged() {
    expect(
        r#"
console.log(Intl.getCanonicalLocales("und-u-ks-level1")[0]);
console.log(Intl.getCanonicalLocales("und-u-ks-level3")[0]);
"#,
        &["und-u-ks-level1", "und-u-ks-level3"],
    );
}

// ---------------------------------------------------------------------------
// Intl.getCanonicalLocales: Unicode extension measurement system aliases (ms)
// ---------------------------------------------------------------------------

#[test]
fn measurement_system_aliases_canonicalize() {
    expect(
        r#"
console.log(Intl.getCanonicalLocales("und-u-ms-imperial")[0]);
"#,
        &["und-u-ms-uksystem"],
    );
}

// ---------------------------------------------------------------------------
// Intl.getCanonicalLocales: calendar aliases (ca) alongside ks/ms, unchanged values
// ---------------------------------------------------------------------------

#[test]
fn calendar_aliases_canonicalize_without_affecting_ks_ms() {
    expect(
        r#"
console.log(Intl.getCanonicalLocales("und-u-ca-islamicc")[0]);
console.log(Intl.getCanonicalLocales("und-u-ks-primary-ms-imperial")[0]);
console.log(Intl.getCanonicalLocales("und-u-ms-imperial-ks-tertiary")[0]);
"#,
        &[
            "und-u-ca-islamic-civil",
            "und-u-ks-level1-ms-uksystem",
            "und-u-ks-level3-ms-uksystem",
        ],
    );
}
