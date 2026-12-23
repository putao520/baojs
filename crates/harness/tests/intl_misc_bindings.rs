//! REQ-BAOJS-039 binding-seam acceptance tests (AC2).
//!
//! Every case executes a real script through `execute_with_host` and asserts
//! the JS-observable contract of the Intl bindings:
//! - RelativeTimeFormat `formatToParts` numeric parts carry the canonical
//!   singular `unit` and literals carry none;
//! - Segmenter `containing` uses UTF-16 code-unit offsets and word granularity
//!   `isWordLike`; nested iteration cursors are independent; brand checks reject
//!   cross-receiver calls;
//! - ListFormat uses `StringListFromIterable`: iterable protocol, `undefined`
//!   empty list, non-string element TypeError, and iterator close via
//!   `return()` on that TypeError path.
//!
//! @trace REQ-BAOJS-039 @trace PRD-REQ-BAOJS-010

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
    Ok(lines.borrow().clone())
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
// Intl.RelativeTimeFormat.prototype.formatToParts: {type, value, unit?}.
// ---------------------------------------------------------------------------

#[test]
fn relative_time_format_to_parts_unit_on_numeric_parts_only() {
    // ECMA-402 FormatRelativeTimeToParts: numeric entries (integer/group/
    // decimal/fraction) carry the canonical singular unit; literal entries do
    // not have a `unit` own property. Oracle: Node v26.13.1 en-US.
    expect(
        r#"
        var rtf = new Intl.RelativeTimeFormat("en-US");
        var parts = rtf.formatToParts(123456.78, "seconds");
        console.log(parts.length);
        for (var i = 0; i < parts.length; i++) {
            console.log(parts[i].type + "|" + parts[i].value + "|" +
                (Object.prototype.hasOwnProperty.call(parts[i], "unit") ? parts[i].unit : "<none>"));
        }
        var thousand = rtf.formatToParts(1000, "day");
        for (var j = 0; j < thousand.length; j++) {
            console.log(thousand[j].type + "|" + thousand[j].value + "|" +
                (Object.prototype.hasOwnProperty.call(thousand[j], "unit") ? thousand[j].unit : "<none>"));
        }
        "#,
        &[
            "7",
            "literal|in |<none>",
            "integer|123|second",
            "group|,|second",
            "integer|456|second",
            "decimal|.|second",
            "fraction|78|second",
            "literal| seconds|<none>",
            "literal|in |<none>",
            "integer|1|day",
            "group|,|day",
            "integer|000|day",
            "literal| days|<none>",
        ],
    );
}

#[test]
fn relative_time_format_to_parts_numeric_auto_exception_is_literal_only() {
    // With numeric: "auto" the exception phrase is a single literal with no
    // unit, while non-exception quantities keep numeric parts with unit.
    expect(
        r#"
        var auto = new Intl.RelativeTimeFormat("en-US", {numeric: "auto"});
        var parts = auto.formatToParts(0, "day");
        console.log(parts.length);
        console.log(parts[0].type + "|" + parts[0].value + "|" +
            Object.prototype.hasOwnProperty.call(parts[0], "unit"));
        var ago = auto.formatToParts(-1, "second");
        console.log(ago[0].type + "|" + ago[0].value + "|" + ago[0].unit);
        console.log(ago[1].type + "|" + ago[1].value + "|" +
            Object.prototype.hasOwnProperty.call(ago[1], "unit"));
        "#,
        &[
            "1",
            "literal|today|false",
            "integer|1|second",
            "literal| second ago|false",
        ],
    );
}

#[test]
fn relative_time_format_to_parts_negative_zero_and_symbol_unit() {
    // -0 with numeric: "always" is a past quantity whose integer part is "0"
    // with unit; a Symbol unit throws TypeError (ToString(Symbol)).
    expect(
        r#"
        var always = new Intl.RelativeTimeFormat("en-US");
        var parts = always.formatToParts(-0, "second");
        console.log(parts[0].type + "|" + parts[0].value + "|" + parts[0].unit);
        console.log(parts[1].type + "|" + parts[1].value + "|" +
            Object.prototype.hasOwnProperty.call(parts[1], "unit"));
        var threw = false;
        try { always.formatToParts(1, Symbol()); }
        catch (e) { threw = e instanceof TypeError; }
        console.log(threw);
        "#,
        &["integer|0|second", "literal| seconds ago|false", "true"],
    );
}

// ---------------------------------------------------------------------------
// Intl.Segmenter: UTF-16 offsets, word isWordLike, nested independent cursors,
// and brand checks between Segments / SegmentIterator / plain objects.
// ---------------------------------------------------------------------------

#[test]
fn segmenter_containing_utf16_code_unit_offsets_and_word_is_word_like() {
    // A surrogate pair occupies two UTF-16 code units: index 0 and 1 both map
    // to the emoji grapheme, index 2 to the lone "a" segment, index 3 is out
    // of bounds. Word granularity produces the isWordLike property.
    expect(
        r#"
        var grapheme = new Intl.Segmenter("en", {granularity: "grapheme"}).segment("😀a");
        var g0 = grapheme.containing(0);
        var g1 = grapheme.containing(1);
        var g2 = grapheme.containing(2);
        console.log(g0.index + "|" + g0.segment.length + "|" + g0.segment);
        console.log(g1.index + "|" + g1.segment);
        console.log(g2.index + "|" + g2.segment);
        console.log(grapheme.containing(3) === undefined);
        console.log(Object.getOwnPropertyNames(g2).join(","));

        var word = new Intl.Segmenter("en", {granularity: "word"}).segment("Hello world!");
        var w0 = word.containing(0);
        var w5 = word.containing(5);
        var w6 = word.containing(6);
        console.log(w0.segment + "|" + w0.index + "|" + w0.isWordLike);
        console.log(w5.segment + "|" + w5.index + "|" + w5.isWordLike);
        console.log(w6.segment + "|" + w6.index + "|" + w6.isWordLike);
        console.log(Object.getOwnPropertyNames(w0).join(","));
        console.log(word.containing(-1) === undefined);
        console.log(word.containing(99) === undefined);
        "#,
        &[
            "0|2|😀",
            "0|😀",
            "2|a",
            "true",
            "segment,index,input",
            "Hello|0|true",
            " |5|false",
            "world|6|true",
            "segment,index,input,isWordLike",
            "true",
            "true",
        ],
    );
}

#[test]
fn segmenter_nested_iteration_has_independent_cursors() {
    // Each [Symbol.iterator]() creates a fresh SegmentIterator with its own
    // cursor; nested loops over the same Segments object do not drag each
    // other's position. Oracle: test262 nested-next.js / next-inside-next.js
    // (Node v26.13.1).
    expect(
        r#"
        var seg = new Intl.Segmenter("en", {granularity: "grapheme"});
        var s = seg.segment("ABCD");
        var out = "";
        for (var v1 of s) {
            for (var v2 of s) {
                out += v1.segment + v2.segment;
            }
            out += ":";
        }
        console.log(out);
        console.log(s[Symbol.iterator]() !== s[Symbol.iterator]());
        var it1 = s[Symbol.iterator]();
        console.log(it1[Symbol.iterator]() === it1);
        console.log(typeof s.next);
        "#,
        &[
            "AAABACAD:BABBBCBD:CACBCCCD:DADBDCDD:",
            "true",
            "true",
            "undefined",
        ],
    );
}

#[test]
fn segmenter_iterator_and_containing_brand_checks() {
    // Segments and SegmentIterator carry distinct internal slot brands:
    // next() rejects a Segments receiver, containing() rejects a SegmentIterator
    // or plain object receiver, and containing does not perturb an active
    // iteration.
    expect(
        r#"
        var seg = new Intl.Segmenter("en", {granularity: "grapheme"});
        var s = seg.segment("ABC");
        var it = s[Symbol.iterator]();
        function typeError(fn) {
            try { fn(); return false; }
            catch (e) { return e instanceof TypeError; }
        }
        console.log(typeError(function () { it.next.call(s); }));
        console.log(typeError(function () { s.containing.call(it, 0); }));
        console.log(typeError(function () { s.containing.call({}, 0); }));
        console.log(typeError(function () { it.next.call(undefined); }));
        var nextOut = "";
        for (var v of s) {
            nextOut += v.segment + ":";
            var c = s.containing(0);
            nextOut += c.segment + "/" + c.index + "/";
        }
        console.log(nextOut);
        console.log(typeof s.containing, s.containing.length, s.containing.name);
        console.log(it.next.length, it.next.name);
        "#,
        &[
            "true",
            "true",
            "true",
            "true",
            // Node v26.13.1 oracle verified: "A:A/0/B:A/0/C:A/0/" (the JS
            // concatenation has no space after the colon, and containing(0)
            // always resolves to the segment at index 0).
            "A:A/0/B:A/0/C:A/0/",
            "function 1 containing",
            "0 next",
        ],
    );
}

// ---------------------------------------------------------------------------
// Intl.ListFormat: StringListFromIterable protocol + undefined + IteratorClose.
// ---------------------------------------------------------------------------

#[test]
fn list_format_iterable_protocol_and_undefined_list() {
    // A custom iterable is consumed through Symbol.iterator/next; undefined
    // formats as the empty list and formatToParts(undefined) is []. Oracle:
    // Node v26.13.1 / test262 ListFormat iterable*.js.
    expect(
        r#"
        var lf = new Intl.ListFormat("en");
        console.log(JSON.stringify(lf.format(undefined)));
        console.log(JSON.stringify(lf.formatToParts(undefined)));
        var iterable = {
            [Symbol.iterator]: function () { return this; },
            count: 0,
            next: function () {
                this.count++;
                if (this.count === 1) return {done: false, value: "a"};
                if (this.count === 2) return {done: false, value: "b"};
                if (this.count === 3) return {done: false, value: "c"};
                return {done: true};
            }
        };
        console.log(lf.format(iterable));
        console.log(iterable.count);
        var partsIterable = {
            [Symbol.iterator]: function () { return this; },
            count: 0,
            next: function () {
                this.count++;
                if (this.count === 1) return {done: false, value: "1"};
                if (this.count === 2) return {done: false, value: "2"};
                return {done: true};
            }
        };
        var parts = lf.formatToParts(partsIterable);
        console.log(JSON.stringify(parts));
        console.log(partsIterable.count);
        "#,
        &[
            "\"\"",
            "[]",
            "a, b, and c",
            "4",
            "[{\"type\":\"element\",\"value\":\"1\"},{\"type\":\"literal\",\"value\":\" and \"},{\"type\":\"element\",\"value\":\"2\"}]",
            "3",
        ],
    );
}

#[test]
fn list_format_non_string_element_throws_and_closes_iterator() {
    // StringListFromIterable step 5.b.ii: a non-string produced value is a
    // TypeError and IteratorClose calls the iterator's `return` method before
    // the TypeError surfaces. Done is read before value, and iterator.next is
    // fetched once and cached.
    expect(
        r#"
        var lf = new Intl.ListFormat("en");
        var closed = false;
        var count = 0;
        var iterable = {
            [Symbol.iterator]: function () { return this; },
            return: function () { closed = true; },
            next: function () {
                count++;
                if (count === 1) return {done: false, value: "ok"};
                if (count === 2) return {done: false, value: 5};
                return {done: true};
            }
        };
        var threw = false;
        try { lf.format(iterable); }
        catch (e) { threw = e instanceof TypeError; }
        console.log(threw, count, closed);

        var partsClosed = false;
        var partsCount = 0;
        var partsIterable = {
            [Symbol.iterator]: function () { return this; },
            return: function () { partsClosed = true; },
            next: function () {
                partsCount++;
                if (partsCount === 1) return {done: false, value: null};
                return {done: true};
            }
        };
        var partsThrew = false;
        try { lf.formatToParts(partsIterable); }
        catch (e) { partsThrew = e instanceof TypeError; }
        console.log(partsThrew, partsCount, partsClosed);

        var okReturnCalled = false;
        var okIterable = {
            [Symbol.iterator]: function () { return this; },
            return: function () { okReturnCalled = true; },
            next: function () { return {done: true}; }
        };
        console.log(JSON.stringify(lf.format(okIterable)));
        console.log(okReturnCalled);
        "#,
        &["true 2 true", "true 1 true", "\"\"", "false"],
    );
}

#[test]
fn list_format_non_iterable_values_throw_type_error() {
    // GetIterator(iterable) on null/number/boolean/Symbol throws TypeError;
    // a Symbol.iterator method that returns a primitive also throws TypeError.
    expect(
        r#"
        var lf = new Intl.ListFormat("en");
        function typeError(value) {
            try { lf.format(value); return false; }
            catch (e) { return e instanceof TypeError; }
        }
        console.log(typeError(null));
        console.log(typeError(1));
        console.log(typeError(true));
        console.log(typeError(Symbol()));
        console.log(typeError({[Symbol.iterator]: function () { return 42; }}));
        console.log(typeError({[Symbol.iterator]: function () { return this; }, next: 3}));
        var count = 0;
        var badResult = {
            [Symbol.iterator]: function () { return this; },
            next: function () { count++; return 3; }
        };
        console.log(typeError(badResult), count);
        "#,
        &["true", "true", "true", "true", "true", "true", "true 1"],
    );
}
