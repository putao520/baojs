//! REQ-BAOJS-029 / REQ-BAOJS-039 (PRD-REQ-BAOJS-010) Intl Unicode extension
//! `tz` keyword canonicalization (UTS #35 §3.6.4 / §3.7.1, CLDR 49 BCP-47
//! `timezone.json` aliases).
//!
//! Covers the test262 case `Intl/getCanonicalLocales/unicode-ext-canonicalize-timezone.js`
//! (aliases `cnckg` → `cnsha`, `eire` → `iedub`, `est` → `papty`, `gmt0` →
//! `gmt`, `uct` → `utc`, `zulu` → `utc`), the canonical-passthrough case, and
//! uppercase alias input (the `uvalue` production is case-insensitive; the
//! `Subtag` parser lowercases it).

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

#[test]
fn tz_extension_aliases_canonicalize() {
    expect(
        r#"
        var aliases = {
            "cnckg": "cnsha",
            "eire": "iedub",
            "est": "papty",
            "gmt0": "gmt",
            "uct": "utc",
            "zulu": "utc",
        };
        for (var alias in aliases) {
            var result = Intl.getCanonicalLocales("und-u-tz-" + alias);
            console.log(result.length === 1);
            console.log(result[0] === "und-u-tz-" + aliases[alias]);
        }
        "#,
        &[
            "true", "true", "true", "true", "true", "true", "true", "true", "true", "true", "true",
            "true",
        ],
    );
}

#[test]
fn tz_extension_non_alias_and_canonical_values_unchanged() {
    expect(
        r#"
        console.log(Intl.getCanonicalLocales("und-u-tz-adlv")[0]);
        console.log(Intl.getCanonicalLocales("und-u-tz-cnsha")[0]);
        console.log(Intl.getCanonicalLocales("und-u-tz-gmt")[0]);
        console.log(Intl.getCanonicalLocales("und-u-tz-utc")[0]);
        "#,
        &[
            "und-u-tz-adlv",
            "und-u-tz-cnsha",
            "und-u-tz-gmt",
            "und-u-tz-utc",
        ],
    );
}

#[test]
fn tz_extension_alias_is_case_insensitive() {
    expect(
        r#"
        console.log(Intl.getCanonicalLocales("und-u-tz-EIRE")[0]);
        console.log(Intl.getCanonicalLocales("und-u-tz-GMT0")[0]);
        console.log(Intl.getCanonicalLocales("und-u-tz-EST")[0]);
        console.log(Intl.getCanonicalLocales("und-u-tz-ZULU")[0]);
        "#,
        &[
            "und-u-tz-iedub",
            "und-u-tz-gmt",
            "und-u-tz-papty",
            "und-u-tz-utc",
        ],
    );
}

#[test]
fn tz_extension_alias_coexists_with_other_keywords() {
    expect(
        r#"
        console.log(Intl.getCanonicalLocales("und-u-ca-gregory-tz-eire")[0]);
        console.log(Intl.getCanonicalLocales("en-u-tz-cnckg-nu-latn")[0]);
        "#,
        &["und-u-ca-gregory-tz-iedub", "en-u-nu-latn-tz-cnsha"],
    );
}
