#!/usr/bin/env python3
"""Extract CLDR 49.0.0 display-name rows for `Intl.DisplayNames`.

Generated carrier: crates/interpreter/src/intl/displaynames_data.rs
  (plus sibling chunk files displaynames_data_currency_*.rs etc.).

Stdlib only (argparse, json, zipfile). The CLDR JSON archive is read in
place with zipfile; it is never extracted and no file from it is executed.
The archive is treated as untrusted input: entries are addressed by fixed
path templates and their payload is parsed as JSON; nothing is eval/exec'd.

Determinism: identical input archive + arguments -> byte-identical output.
Locale, code and row ordering are fully sorted (ASCII byte order). The
generation date is derived from the archive's own timestamp so it does not
depend on the wall clock.

Usage:
    python3 -I tools/cldr-extract/extract.py \\
        --zip /tmp/baojs-cldr-dl/cldr-49.0.0-json-full.zip \\
        --out crates/interpreter/src/intl
"""
import argparse
import json
import os
import sys
import zipfile

CLDR_VERSION = "49.0.0"
SOURCE_URL = "https://github.com/unicode-org/cldr-json/releases/tag/49.0.0"
SCRIPT_PATH = "tools/cldr-extract/extract.py"
LICENSE_NAME = "Unicode License V3"
LICENSE_TERMS = (
    "Copyright (c) 2015-2024 Unicode, Inc. Permission is granted, free of "
    "charge, to use, copy, modify, merge, publish, distribute, and/or sell "
    "copies of the Data Files, provided that this copyright and permission "
    "notice appears with all copies of the Data Files or in associated "
    "documentation. The Data Files are provided \"AS IS\", without warranty "
    "of any kind."
)
MAX_CHUNK_ROWS = 24000
BASE_DTF_FIELDS = [
    "day", "dayperiod", "era", "fri", "hour", "minute", "mon", "month",
    "quarter", "sat", "second", "sun", "thu", "tue", "wed", "weekday",
    "year", "zone", "dayOfYear", "week", "weekOfMonth", "weekdayOfMonth",
]
# CLDR base field -> ECMA-402 Intl.DisplayNames dateTimeField code (Table 19).
DTF_CODE = {
    "era": "era",
    "year": "year",
    "quarter": "quarter",
    "month": "month",
    "week": "weekOfYear",
    "weekday": "weekday",
    "day": "day",
    "dayperiod": "dayPeriod",
    "hour": "hour",
    "minute": "minute",
    "second": "second",
    "zone": "timeZoneName",
}
# CLDR localenames calendar key -> BCP-47 calendar ids (canonical aliases).
CALENDAR_BCP47 = {
    "gregorian": ("gregory",),
    "ethiopic-amete-alem": ("ethioaa", "ethiopic-amete-alem"),
}
# Keys that are CLDR alt/legacy forms, not BCP-47 calendar identifiers.
CALENDAR_SKIP = {"iso8601-alt-variant"}


def fail(msg):
    sys.stderr.write("extract: %s\n" % msg)
    raise SystemExit(1)


def canon_locale(tag):
    """Canonicalize a CLDR directory name to ICU4X BCP-47 form."""
    parts = tag.split("-")
    if not parts or not parts[0].isascii() or not parts[0].isalpha():
        return None
    out = [parts[0].lower()]
    i = 1
    if i < len(parts) and len(parts[i]) == 4 and parts[i].isalpha():
        out.append(parts[i][0].upper() + parts[i][1:].lower())
        i += 1
    if i < len(parts) and (
        (len(parts[i]) == 2 and parts[i].isalpha())
        or (len(parts[i]) == 3 and parts[i].isdigit())
    ):
        out.append(parts[i].upper())
        i += 1
    for p in parts[i:]:
        if len(p) == 1:
            break  # extensions/private use
        if not p.isalnum():
            return None
        out.append(p.lower())
    return "-".join(out)


def locale_dirs(zipf, package, filename):
    prefix = package + "/main/"
    out = set()
    for name in zipf.namelist():
        if not name.startswith(prefix):
            continue
        segs = name.split("/")
        if len(segs) != 4 or segs[3] != filename:
            continue
        locale = segs[2]
        if not locale or not all(c.isalnum() or c in "-_" for c in locale):
            continue
        if canon_locale(locale) != locale:
            raise ValueError("non-canonical locale dir: %r" % locale)
        out.add(locale)
    return sorted(out)


def load_json(zipf, path):
    try:
        return json.loads(zipf.read(path).decode("utf-8"))
    except Exception as e:
        raise ValueError("bad json %s: %s" % (path, e))


def extract_currency(zipf, locale):
    obj = load_json(zipf, "cldr-numbers-full/main/%s/currencies.json" % locale)
    cur = obj["main"][locale]["numbers"]["currencies"]
    rows = []
    for code, v in cur.items():
        if not isinstance(v, dict):
            continue
        dn = v.get("displayName")
        if not isinstance(dn, str) or not dn:
            continue
        if not (len(code) == 3 and code.isalpha() and code.isascii()):
            raise ValueError("bad currency code %r" % code)
        rows.append((code, dn))
    return rows


def extract_calendar(zipf, locale):
    obj = load_json(zipf, "cldr-localenames-full/main/%s/localeDisplayNames.json" % locale)
    cal = obj["main"][locale].get("localeDisplayNames", {}).get("types", {}).get("calendar", {})
    rows = []
    for key, val in cal.items():
        if key == "_core":
            if not isinstance(val, dict):
                raise ValueError("_core not an object in %s" % locale)
            continue
        if not isinstance(val, str):
            raise ValueError("non-string calendar value %r in %s" % (key, locale))
        if not val:
            continue
        if key in CALENDAR_SKIP:
            continue
        codes = CALENDAR_BCP47.get(key, (key,))
        for code in codes:
            rows.append((code, val))
    return rows


def extract_datetime(zipf, locale):
    obj = load_json(zipf, "cldr-dates-full/main/%s/dateFields.json" % locale)
    fields = obj["main"][locale]["dates"]["fields"]
    rows = []
    for key, val in fields.items():
        if key not in BASE_DTF_FIELDS:
            continue
        if not isinstance(val, dict):
            continue
        dn = val.get("displayName")
        if not isinstance(dn, str) or not dn:
            continue
        ecma = DTF_CODE.get(key)
        if ecma is None:
            continue
        rows.append((ecma, dn))
    return rows


def chunk_rows(rows, max_rows):
    out = []
    buf = []
    for r in rows:
        buf.append(r)
        if len(buf) >= max_rows:
            out.append(buf)
            buf = []
    if buf:
        out.append(buf)
    if not out:
        out = [[]]
    return out


def rust_escape(s):
    out = []
    for ch in s:
        o = ord(ch)
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        elif o < 0x20 or o == 0x7F:
            out.append("\\u{%x}" % o)
        else:
            out.append(ch)
    return "".join(out)


def write_file(path, content):
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(content)


def write_chunk(out_dir, filename, const_name, kind, rows, gen_date):
    lines = []
    lines.append("// Generated by %s from CLDR %s." % (SCRIPT_PATH, CLDR_VERSION))
    lines.append("// Source: %s" % SOURCE_URL)
    lines.append("// Data license: %s. %s" % (LICENSE_NAME, LICENSE_TERMS))
    lines.append("// Generated on %s (CLDR archive timestamp; --date overrides)." % gen_date)
    lines.append("")
    lines.append("#[rustfmt::skip]")
    lines.append("const %s: &[DisplayNameRow] = &[" % const_name)
    for loc, code, name in rows:
        lines.append('    DisplayNameRow { locale: "%s", kind: "%s", code: "%s", name: "%s" },' % (
            rust_escape(loc), kind, rust_escape(code), rust_escape(name)))
    lines.append("];")
    write_file(os.path.join(out_dir, filename), "\n".join(lines) + "\n")


def render_main(gen_date, cur_chunks, cal_chunks, dtf_chunks, cur_n, cal_n, dtf_n):
    parts = []
    # Preserve original header block lines 1-17.
    parts.append("""//! CLDR display-name data tables for `Intl.DisplayNames`.
//!
//! ICU4X 2.4 ships display names only for language/region/script/variant
//! (`icu_experimental-0.7.0/src/displaynames/displaynames.rs` exposes exactly
//! those four `multi::*` formatters). ECMA-402 requires seven `type` values:
//! language, region, script, currency, calendar, dateTimeField, variant. The
//! missing three (currency, calendar, dateTimeField) have no ICU4X formatter,
//! so this module is the pure-data carrier for all seven and is populated from
//! the CLDR JSON source set.
//!
//! The table is generated by the data pipeline into the `TABLES` constant. An
//! empty table is not a placeholder result: [`crate::intl::displaynames`]
//! treats "no rows" as data-not-ready and raises the typed `Unsupported`
//! error, so the runtime never fabricates a display name. Once rows are
//! present every lookup is real CLDR data.
//!
//! @trace REQ-BAOJS-007

""")
    # struct block lines 19-33.
    parts.append("""/// One display-name row: a `(locale, type, code)` key mapping to a name.
///
/// `locale` is the canonicalized BCP-47 tag the name belongs to. Lookup uses
/// exact/fallback matching supplied by [`crate::intl::displaynames`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayNameRow {
    pub locale: &'static str,
    /// One of: `language`, `region`, `script`, `currency`, `calendar`,
    /// `dateTimeField`, `variant`.
    pub kind: &'static str,
    /// The CLDR code (language subtag, region code, script code, ISO 4217
    /// currency code, calendar id, date-field token, or variant subtag).
    pub code: &'static str,
    pub name: &'static str,
}

""")
    # Updated comment for TABLES.
    parts.append("""/// The display-name rows generated from CLDR %s.
///
/// Source: %s
/// Generated by %s on %s (archive timestamp; `--date` overrides).
/// Data license: %s. %s
///
/// Currency rows: %d. Calendar rows: %d. dateTimeField rows: %d.
/// Currency code = ISO 4217. Calendar code = BCP-47 calendar id (CLDR
/// `gregorian` -> `gregory`, `ethiopic-amete-alem` -> `ethioaa`). dateTimeField
/// code = ECMA-402 Table 19 value (weekOfYear/dayPeriod/timeZoneName mapped to
/// CLDR `week`/`dayperiod`/`zone`).
pub static TABLES: &[DisplayNameRow] = &TABLES_ARRAY;

""" % (CLDR_VERSION, SOURCE_URL, SCRIPT_PATH, gen_date, LICENSE_NAME, LICENSE_TERMS,
       cur_n, cal_n, dtf_n))
    # includes
    for i in range(len(cur_chunks)):
        parts.append('include!("%s");\n' % ("displaynames_data_currency_%02d.rs" % i))
    for i in range(len(cal_chunks)):
        parts.append('include!("%s");\n' % ("displaynames_data_calendar_%02d.rs" % i))
    for i in range(len(dtf_chunks)):
        parts.append('include!("%s");\n' % ("displaynames_data_datetime_field_%02d.rs" % i))
    parts.append("\n")
    # chunk const names
    cur_names = ["CURRENCY_ROWS_%02d" % i for i in range(len(cur_chunks))]
    cal_names = ["CALENDAR_ROWS_%02d" % i for i in range(len(cal_chunks))]
    dtf_names = ["DATE_TIME_FIELD_ROWS_%02d" % i for i in range(len(dtf_chunks))]
    parts.append("const CURRENCY_CHUNKS: &[&[DisplayNameRow]] = &[\n")
    for n in cur_names:
        parts.append("    %s,\n" % n)
    parts.append("];\n")
    parts.append("const CALENDAR_CHUNKS: &[&[DisplayNameRow]] = &[%s];\n" % ", ".join(cal_names))
    parts.append("const DATE_TIME_FIELD_CHUNKS: &[&[DisplayNameRow]] = &[%s];\n\n" % ", ".join(dtf_names))
    parts.append("const TOTAL_ROWS: usize = %s;\n\n" % ("\n    + ".join(
        ["%s.len()" % n for n in cur_names + cal_names + dtf_names])))
    parts.append("const EMPTY_ROW: DisplayNameRow = DisplayNameRow {\n    locale: \"\",\n    kind: \"\",\n    code: \"\",\n    name: \"\",\n};\n\n")
    parts.append("""const fn build_tables() -> [DisplayNameRow; TOTAL_ROWS] {
    let mut rows = [EMPTY_ROW; TOTAL_ROWS];
    let mut out = 0usize;
    let mut ci = 0usize;
    while ci < CURRENCY_CHUNKS.len() {
        let chunk = CURRENCY_CHUNKS[ci];
        let mut ri = 0usize;
        while ri < chunk.len() {
            rows[out] = chunk[ri];
            out += 1;
            ri += 1;
        }
        ci += 1;
    }
    ci = 0;
    while ci < CALENDAR_CHUNKS.len() {
        let chunk = CALENDAR_CHUNKS[ci];
        let mut ri = 0usize;
        while ri < chunk.len() {
            rows[out] = chunk[ri];
            out += 1;
            ri += 1;
        }
        ci += 1;
    }
    ci = 0;
    while ci < DATE_TIME_FIELD_CHUNKS.len() {
        let chunk = DATE_TIME_FIELD_CHUNKS[ci];
        let mut ri = 0usize;
        while ri < chunk.len() {
            rows[out] = chunk[ri];
            out += 1;
            ri += 1;
        }
        ci += 1;
    }
    assert!(out == TOTAL_ROWS);
    rows
}

static TABLES_ARRAY: [DisplayNameRow; TOTAL_ROWS] = build_tables();
""")
    return "".join(parts)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--date", default=None, help="generation date (default: zip max mtime)")
    args = ap.parse_args()

    zip_path = os.path.abspath(args.zip)
    out_dir = os.path.abspath(args.out)
    if not os.path.isfile(zip_path):
        fail("zip not found: %s" % zip_path)
    zf = zipfile.ZipFile(zip_path)
    if zf.testzip() is not None:
        fail("zip integrity failure")

    if "LICENSE" not in zf.namelist():
        fail("LICENSE missing")
    _ = zf.read("LICENSE").decode("utf-8", "replace")

    packages = load_json(zf, "cldr-core/cldr-packages.json")
    if packages.get("version") != CLDR_VERSION:
        fail("CLDR version mismatch: %s != %s" % (packages.get("version"), CLDR_VERSION))

    if args.date:
        gen_date = args.date
    else:
        gen_date = "%04d-%02d-%02d" % max(zi.date_time for zi in zf.infolist())[:3]

    cur_locales = locale_dirs(zf, "cldr-numbers-full", "currencies.json")
    cal_locales = locale_dirs(zf, "cldr-localenames-full", "localeDisplayNames.json")
    dtf_locales = locale_dirs(zf, "cldr-dates-full", "dateFields.json")

    # Build row lists.
    cur_rows = []
    for loc in cur_locales:
        for code, name in extract_currency(zf, loc):
            cur_rows.append((loc, code, name))
    cal_rows = []
    for loc in cal_locales:
        for code, name in extract_calendar(zf, loc):
            cal_rows.append((loc, code, name))
    dtf_rows = []
    for loc in dtf_locales:
        for code, name in extract_datetime(zf, loc):
            dtf_rows.append((loc, code, name))

    cur_rows.sort(key=lambda r: (r[0], r[1]))
    cal_rows.sort(key=lambda r: (r[0], r[1]))
    dtf_rows.sort(key=lambda r: (r[0], r[1]))

    # Validate (fail-closed).
    def validate(rows, cat):
        seen = set()
        for loc, code, name in rows:
            if not loc or not code or not name:
                fail("%s: empty field" % cat)
            if (loc, code) in seen:
                fail("%s: duplicate (locale,code): %s %s" % (cat, loc, code))
            seen.add((loc, code))
        if not rows:
            fail("%s: no rows extracted" % cat)
    validate(cur_rows, "currency")
    validate(cal_rows, "calendar")
    validate(dtf_rows, "dateTimeField")

    # Report.
    sys.stderr.write("extract: currency rows=%d locales=%d\n" % (len(cur_rows), len(cur_locales)))
    sys.stderr.write("extract: calendar rows=%d locales=%d\n" % (len(cal_rows), len(cal_locales)))
    sys.stderr.write("extract: dateTimeField rows=%d locales=%d\n" % (len(dtf_rows), len(dtf_locales)))
    sys.stderr.write("extract: generation date %s\n" % gen_date)

    # Chunk rows.
    cur_chunks = chunk_rows(cur_rows, MAX_CHUNK_ROWS)
    cal_chunks = chunk_rows(cal_rows, MAX_CHUNK_ROWS)
    dtf_chunks = chunk_rows(dtf_rows, MAX_CHUNK_ROWS)

    os.makedirs(out_dir, exist_ok=True)
    for i, rows in enumerate(cur_chunks):
        write_chunk(out_dir, "displaynames_data_currency_%02d.rs" % i,
                    "CURRENCY_ROWS_%02d" % i, "currency", rows, gen_date)
    for i, rows in enumerate(cal_chunks):
        write_chunk(out_dir, "displaynames_data_calendar_%02d.rs" % i,
                    "CALENDAR_ROWS_%02d" % i, "calendar", rows, gen_date)
    for i, rows in enumerate(dtf_chunks):
        write_chunk(out_dir, "displaynames_data_datetime_field_%02d.rs" % i,
                    "DATE_TIME_FIELD_ROWS_%02d" % i, "dateTimeField", rows, gen_date)

    # Write main file.
    write_file(os.path.join(out_dir, "displaynames_data.rs"),
               render_main(gen_date, cur_chunks, cal_chunks, dtf_chunks,
                           len(cur_rows), len(cal_rows), len(dtf_rows)))

    sys.stderr.write("extract: wrote %d files to %s\n" % (1 + len(cur_chunks) + len(cal_chunks) + len(dtf_chunks), out_dir))


if __name__ == "__main__":
    main()
