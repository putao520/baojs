//! `$262.evalScript()` completion-value acceptance tests (REQ-BAOJS-036 / REQ-BAOJS-039).
//!
//! `Realm::new_test262()` installs the test262 host face including `$262.evalScript`;
//! `Realm::run` returns the script's completion value, so each case asserts directly
//! on the returned `Value` rather than on `console.log` lines.
//!
//! @trace REQ-BAOJS-036 @trace REQ-BAOJS-039 @trace PRD-REQ-BAOJS-010

use baojs_interpreter::{Error, Realm, Value};

fn eval_script(realm: &mut Realm, source: &str) -> Result<Value, Error> {
    realm.run(source)
}

fn assert_completion(realm: &mut Realm, source: &str, expected: &str) {
    match eval_script(realm, source) {
        Ok(value) => {
            assert_eq!(
                value.debug_string(),
                expected,
                "completion value mismatch for source:\n{source}"
            );
        }
        Err(error) => panic!("evalScript should succeed, got {error}\nscript:\n{source}"),
    }
}

fn assert_undefined(realm: &mut Realm, source: &str) {
    assert_completion(realm, source, "undefined");
}

// ---------------------------------------------------------------------------
// Basic completion values
// ---------------------------------------------------------------------------

#[test]
fn evalscript_returns_last_expression_value() {
    let mut realm = Realm::new_test262();
    assert_completion(&mut realm, r#"$262.evalScript("1 + 1")"#, "2");
    assert_completion(&mut realm, r#"$262.evalScript("1; 2; 3")"#, "3");
    assert_completion(&mut realm, r#"$262.evalScript("var x = 1; x + 1")"#, "2");
    assert_completion(&mut realm, r#"$262.evalScript("var v = 7; v")"#, "7");
}

#[test]
fn evalscript_declarations_only_is_undefined() {
    let mut realm = Realm::new_test262();
    assert_undefined(
        &mut realm,
        r#"$262.evalScript("var x = 1; let y = 2; function f(){}")"#,
    );
}

#[test]
fn evalscript_empty_script_is_undefined() {
    let mut realm = Realm::new_test262();
    assert_undefined(&mut realm, r#"$262.evalScript("")"#);
}

// ---------------------------------------------------------------------------
// ECMA-262 §16 UpdateEmpty semantics: empty completions keep the prior value
// ---------------------------------------------------------------------------

#[test]
fn evalscript_update_empty_keeps_prior_value() {
    let mut realm = Realm::new_test262();
    // Branch not taken -> its empty completion does not override the prior `1`.
    assert_completion(
        &mut realm,
        r#"$262.evalScript("1; if (false) { 2; }")"#,
        "1",
    );
    // Branch taken -> the branch's expression becomes the completion.
    assert_completion(&mut realm, r#"$262.evalScript("if (true) { 42; }")"#, "42");
    // No matching branch -> empty completion, prior value undefined.
    assert_undefined(&mut realm, r#"$262.evalScript("if (false) { 42; }")"#);
}

// ---------------------------------------------------------------------------
// try/catch/finally completion propagation
// ---------------------------------------------------------------------------

#[test]
fn evalscript_try_finally_completion() {
    let mut realm = Realm::new_test262();
    // `finally`'s expression statement overrides the `try` completion.
    assert_completion(
        &mut realm,
        r#"$262.evalScript("try { 1 } finally { 2 }")"#,
        "2",
    );
}

#[test]
fn evalscript_try_catch_completion() {
    let mut realm = Realm::new_test262();
    // `catch`'s expression statement becomes the completion.
    assert_completion(
        &mut realm,
        r#"$262.evalScript("try { throw 1 } catch (e) { 3 }")"#,
        "3",
    );
}

// ---------------------------------------------------------------------------
// Per-realm usage (matches test/intl402/FallbackSymbol/per-realm.js)
// ---------------------------------------------------------------------------

#[test]
fn evalscript_per_realm() {
    let mut realm = Realm::new_test262();
    // `$262.createRealm()` returns the new realm's `$262` host object;
    // its `evalScript` returns that realm's script completion value.
    assert_completion(&mut realm, r#"$262.createRealm().evalScript("1 + 1")"#, "2");
}
