//! REQ-BAOJS-014 engine-surface small-cluster sweep: in-operator (8 cases)
//! and array-hole (2 cases) semantic regression tests.
//!
//! Grounding (ECMA-262):
//!  - 13.10.1 RelationalExpression : RelationalExpression in ShiftExpression
//!    → HasProperty(V, lval) after ToObject(rval); TypeError if rval is not
//!    an Object.
//!  - 7.3.11 HasProperty(O, P): own + prototype chain walk; never observes
//!    holes because holes are absent indices, not undefined-valued properties.
//!  - 10.4.4.6 ArrayCreate / 10.4.5.1 ArraySetLength: length tracks the
//!    highest numeric index + 1 regardless of whether intermediate slots are
//!    assigned; holes do not shrink length.
//!  - 23.1.3.12 Array.prototype.forEach / 23.1.3.16 map / 23.1.3.10 filter:
//!    step 7.b.i performs HasProperty(k, O) before visiting the callback, so
//!    holes are skipped entirely (never passed as undefined to the visitor).
//!  - 7.3.1 HasOwnProperty vs HasProperty distinction: `in` walks the chain,
//!    hasOwnProperty does not.
//!  - 20.4.2 Symbol property lookup participates in HasProperty like any
//!    other property key.
//!
//! De-duplication: existing suites cover for-in enumeration order and basic
//! object property access but do not pin the `in` operator's prototype walk,
//! its TypeError on non-object RHS, or the hole-skipping contract of the
//! Array iteration builtins. This file adds those faces.
//!
//! Execution: authored during task 7.1b without cargo; every test runs at V
//! time (farm, wave-end verification).

use std::cell::RefCell;
use std::rc::Rc;

use baojs_interpreter::{Error, ErrorKind, HostHooks, execute_with_host};

/// Records `console.log` output in call order so assertions compare the full
/// observable trace instead of a single line.
struct Recording(Rc<RefCell<Vec<String>>>);

impl HostHooks for Recording {
    fn console_log(&mut self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
}

fn run(source: &str) -> Result<Vec<String>, Error> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    execute_with_host(source, Box::new(Recording(lines.clone())))?;
    Ok(lines.borrow().clone())
}

/// Asserts the script completes normally with exactly `expected` output.
fn expect(source: &str, expected: &[&str]) {
    match run(source) {
        Ok(lines) => {
            let expected: Vec<String> = expected.iter().map(|l| (*l).to_owned()).collect();
            assert_eq!(lines, expected, "unexpected output for:\n{source}");
        }
        Err(error) => panic!("expected success, got {error}\nscript:\n{source}"),
    }
}

/// Asserts the script fails with `kind` (no trace inspection).
fn fails(source: &str, kind: ErrorKind) {
    match run(source) {
        Ok(lines) => panic!("expected {kind:?}, got success with {lines:?}\nscript:\n{source}"),
        Err(error) => assert_eq!(error.kind, kind, "{error}\nscript:\n{source}"),
    }
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-014 — in-operator cluster (8 cases).
// ---------------------------------------------------------------------------

/// 13.10.1 + 7.3.11: `in` returns true for an own data property.
#[test]
fn in_operator_returns_true_for_own_property() {
    expect(
        r#"
        var o = { x: 1 };
        console.log("x" in o);
        "#,
        &["true"],
    );
}

/// 7.3.11: `in` walks the prototype chain; an inherited property is visible
/// even though hasOwnProperty returns false (§7.3.1 vs §7.3.11 distinction).
#[test]
fn in_operator_finds_inherited_property_via_prototype_chain() {
    expect(
        r#"
        var parent = { inherited: 1 };
        var child = Object.create(parent);
        console.log("inherited" in child);
        console.log(child.hasOwnProperty("inherited"));
        "#,
        &["true", "false"],
    );
}

/// 7.3.11 step 2: after walking the chain without finding the key, `in`
/// returns false (distinct from "property exists with value undefined").
#[test]
fn in_operator_returns_false_for_missing_property() {
    expect(
        r#"
        var o = { a: undefined };
        console.log("a" in o);
        console.log("b" in o);
        "#,
        &["true", "false"],
    );
}

/// 13.10.1 step 5: when the RHS is not an Object, the relational expression
/// throws TypeError before any property lookup occurs.
#[test]
fn in_operator_throws_type_error_on_non_object_rhs() {
    fails(r#"var r = "x" in 5;"#, ErrorKind::Type);
}

/// 13.10.1 + 7.3.11: `delete` removes the own property, and `in` afterwards
/// reflects the updated state (returns false unless the prototype supplies
/// the name).
#[test]
fn in_operator_reflects_deleted_own_property() {
    expect(
        r#"
        var o = { x: 1 };
        console.log("x" in o);
        delete o.x;
        console.log("x" in o);
        "#,
        &["true", "false"],
    );
}

/// 20.4.2 + 7.3.11: Symbol-keyed properties participate in HasProperty just
/// like string keys; `in` observes them through the same algorithm.
#[test]
fn in_operator_observes_symbol_keyed_property() {
    expect(
        r#"
        var sym = Symbol("k");
        var o = {};
        o[sym] = 1;
        console.log(sym in o);
        console.log(Symbol("other") in o);
        "#,
        &["true", "false"],
    );
}

/// 7.3.11 applied to arrays: numeric indices are ordinary property names, so
/// `in` reports assigned slots as present.
#[test]
fn in_operator_reports_assigned_array_index_as_present() {
    expect(
        r#"
        var a = [10, 20, 30];
        console.log(0 in a);
        console.log(2 in a);
        console.log(3 in a);
        "#,
        &["true", "true", "false"],
    );
}

/// 7.3.11 + 10.4.4.6: `length` is an own property of every array exotic
/// object, so `"length" in []` is true even on an empty array.
#[test]
fn in_operator_sees_length_on_empty_array() {
    expect(
        r#"
        console.log("length" in []);
        console.log(0 in []);
        "#,
        &["true", "false"],
    );
}

// ---------------------------------------------------------------------------
// REQ-BAOJS-014 — array-hole cluster (2 cases).
// ---------------------------------------------------------------------------

/// 10.4.4.6 + 7.3.11: creating a hole via `delete` or elision leaves the
/// slot absent — `in` returns false for that index while `length` remains
/// unchanged (§10.4.5.1: length tracks highest index + 1, not occupancy).
#[test]
fn array_hole_is_not_an_own_property_and_does_not_shrink_length() {
    expect(
        r#"
        var a = [1, , 3];
        console.log(a.length);
        console.log(1 in a);
        console.log(0 in a);
        console.log(2 in a);
        delete a[0];
        console.log(0 in a);
        console.log(a.length);
        "#,
        // length stays 3 throughout; index 1 was never assigned (elision),
        // index 0 becomes absent after delete.
        &["3", "false", "true", "true", "false", "3"],
    );
}

/// 23.1.3.12 / 23.1.3.16 / 23.1.3.10 step 7.b.i: forEach, map, and filter
/// all perform HasProperty before invoking the callback, so holes are never
/// visited. The counter records only the occupied indices; map produces a
/// result array whose holes mirror the source (map preserves holes per spec).
#[test]
fn array_iteration_builtins_skip_holes() {
    expect(
        r#"
        var sparse = [1, , 3, , 5];
        var forEachKeys = "";
        sparse.forEach(function (v, k) { forEachKeys = forEachKeys + k + ","; });
        console.log(forEachKeys);

        var mapCount = 0;
        var mapped = sparse.map(function (v) { mapCount = mapCount + 1; return v * 10; });
        console.log(mapCount);
        console.log(1 in mapped);
        console.log(mapped.length);

        var filtered = sparse.filter(function (v) { return true; });
        console.log(filtered.length);
        console.log(1 in filtered);
        "#,
        // forEach visits 0,2,4 only; map invokes callback 3 times and keeps
        // holes at 1 and 3; filter drops holes entirely, so its result is the
        // dense array [1,3,5]: length 3 WITH index 1 present (the
        // HasProperty-skip contract, not hole preservation).
        &["0,2,4,", "3", "false", "5", "3", "true"],
    );
}
