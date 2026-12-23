#!/usr/bin/env python3
"""Extract CLDR 49.0.0 unit-pattern rows for `Intl.NumberFormat` style "unit".

Generated carrier: crates/interpreter/src/intl/units_data.rs
  (plus sibling chunk files units_data_pattern_*.rs etc.).

Stdlib only (argparse, json, zipfile). The CLDR JSON archive is read in
place with zipfile; it is never extracted and no file from it is executed.
The archive is treated as untrusted input: entries are addressed by fixed
path templates and their payload is parsed as JSON; nothing is eval/exec'd.

Determinism: identical input archive + arguments -> byte-identical output.
Locale, group, unit and category ordering are fully sorted (ASCII byte
order). The generation date is derived from the archive's own timestamp so
it does not depend on the wall clock.

Scope (ECMA-402 6.2 Measurement Unit Identifiers):
  * The 45 sanctioned single unit identifiers (Table "Single units
    sanctioned for use in ECMAScript") are extracted for every locale and
    all three widths (long/short/narrow): `unitPattern-count-<category>`
    and `perUnitPattern` where CLDR provides it.
  * Compound `A-per-B` unit identifiers where CLDR ships a precomposed
    entry (found by matching the core identifier against the CLDR unit
    keys in `en`; CLDR 49 has five). Every other sanctioned compound is
    composed at format time from the two single-unit patterns and the
    `per` `compoundUnitPattern` (LDML PerUnit / compound composition), so
    no precomposed rows are needed for them.
  * `per` -> `compoundUnitPattern` per (locale, width).
  * Non-sanctioned CLDR unit ids — power (`square-`/`cubic-`), `times`
    compounds, and any id outside the sanctioned table (e.g. `g-force`,
    `liter-per-100kilometers`) — are NOT emitted: ECMA-402 rejects those
    identifiers with a RangeError (see test262
    intl402/NumberFormat/prototype/format/units-invalid.js), and
    `IsWellFormedUnitIdentifier` only accepts sanctioned single units
    (which include sanctioned SI-prefixed ids such as `kilometer` and
    `megabyte`) and `single-per-single` compounds.

Locale dedup: CLDR's full locale tree repeats identical pattern payloads
across many regional locales (657 locales -> 187 distinct payloads in
CLDR 49). The generated table stores each distinct payload once as a
group and maps every locale directory to its group; locale fallback
resolution is owned by `crate::intl::units` via ICU4X `LocaleFallbacker`.

Usage:
    python3 -I tools/cldr-extract/extract_units.py \\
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
SCRIPT_PATH = "tools/cldr-extract/extract_units.py"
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
WIDTHS = ("long", "short", "narrow")
CATEGORIES = ("zero", "one", "two", "few", "many", "other")

# ECMA-402 Table "Single units sanctioned for use in ECMAScript"
# (IsSanctionedSingleUnitIdentifier).
SANCTIONED_SINGLE_UNITS = (
    "acre", "bit", "byte", "celsius", "centimeter", "day", "degree",
    "fahrenheit", "fluid-ounce", "foot", "gallon", "gigabit", "gigabyte",
    "gram", "hectare", "hour", "inch", "kilobit", "kilobyte", "kilogram",
    "kilometer", "liter", "megabit", "megabyte", "meter", "microsecond",
    "mile", "mile-scandinavian", "milliliter", "millimeter", "millisecond",
    "minute", "month", "nanosecond", "ounce", "percent", "petabyte",
    "pound", "second", "stone", "terabit", "terabyte", "week", "yard",
    "year",
)


def fail(msg):
    sys.stderr.write("extract_units: %s\n" % msg)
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


def load_units(zipf, locale):
    obj = load_json(zipf, "cldr-units-full/main/%s/units.json" % locale)
    return obj["main"][locale]["units"]


def build_unit_key_map(en_units):
    """Map ECMA-402 unit identifiers to CLDR unit keys.

    CLDR keys are `<quantity>-<core>`; split at the first hyphen and build
    core -> key. A sanctioned identifier's core must match exactly one key
    (fail closed on ambiguity or absence).
    """
    by_core = {}
    for key in en_units["long"]:
        if "-" not in key:
            continue
        _quantity, core = key.split("-", 1)
        by_core.setdefault(core, []).append(key)

    simple = {}
    for unit in SANCTIONED_SINGLE_UNITS:
        keys = by_core.get(unit, [])
        if len(keys) != 1:
            fail("simple unit %r maps to %d CLDR keys: %r" % (unit, len(keys), keys))
        simple[unit] = keys[0]

    compounds = {}
    for numerator in SANCTIONED_SINGLE_UNITS:
        for denominator in SANCTIONED_SINGLE_UNITS:
            core = "%s-per-%s" % (numerator, denominator)
            keys = by_core.get(core, [])
            if len(keys) > 1:
                fail("compound unit %r maps to %d CLDR keys: %r" % (core, len(keys), keys))
            if len(keys) == 1:
                compounds[core] = keys[0]
    return simple, compounds


def check_pattern(where, pattern, required):
    if not isinstance(pattern, str) or not pattern:
        fail("%s: pattern is not a non-empty string" % where)
    if pattern.count("{0}") > 1:
        fail("%s: multiple {0} placeholders in %r" % (where, pattern))
    if required and pattern.count("{0}") != 1:
        fail("%s: missing {0} placeholder in %r" % (where, pattern))
    if pattern.replace("{0}", "").replace("{1}", "").count("{") or pattern.replace(
        "{0}", ""
    ).replace("{1}", "").count("}"):
        fail("%s: unexpected placeholder in %r" % (where, pattern))


def extract_locale(zipf, locale, simple_keys, compound_keys):
    units = load_units(zipf, locale)
    targets = sorted(
        [(unit, key, False) for unit, key in simple_keys.items()]
        + [(unit, key, True) for unit, key in compound_keys.items()]
    )
    patterns = []
    per_units = []
    compounds = []
    for width in WIDTHS:
        wobj = units[width]
        per = wobj.get("per", {})
        per_pattern = per.get("compoundUnitPattern")
        check_pattern("%s %s per" % (locale, width), per_pattern, True)
        if per_pattern.count("{1}") != 1:
            fail("%s %s per: missing {1} placeholder in %r" % (locale, width, per_pattern))
        compounds.append((width, per_pattern))
        for unit_id, key, is_compound in targets:
            entry = wobj.get(key)
            if not isinstance(entry, dict):
                fail("%s %s: missing unit entry %s (%s)" % (locale, width, unit_id, key))
            cats = []
            for field, value in entry.items():
                if not field.startswith("unitPattern-count-"):
                    continue
                cat = field[len("unitPattern-count-"):]
                if cat not in CATEGORIES:
                    fail("%s %s %s: unknown plural category %r" % (locale, width, unit_id, cat))
                check_pattern("%s %s %s %s" % (locale, width, unit_id, cat), value, False)
                cats.append(cat)
                patterns.append((width, unit_id, cat, value))
            if "other" not in cats:
                fail("%s %s %s: no other category pattern" % (locale, width, unit_id))
            if not is_compound and "perUnitPattern" in entry:
                value = entry["perUnitPattern"]
                check_pattern("%s %s %s perUnit" % (locale, width, unit_id), value, True)
                per_units.append((width, unit_id, value))
    patterns.sort()
    per_units.sort()
    compounds.sort()
    return (tuple(patterns), tuple(per_units), tuple(compounds))


def chunk_rows(rows, max_rows):
    out = []
    buf = []
    for row in rows:
        buf.append(row)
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


HEADER_TEMPLATE = """// Generated by %s from CLDR %s.
// Source: %s
// Data license: %s. %s
// Generated on %s (CLDR archive timestamp; --date overrides).""" % (SCRIPT_PATH, CLDR_VERSION, SOURCE_URL, LICENSE_NAME, LICENSE_TERMS, "%s")


def write_pattern_chunk(out_dir, filename, const_name, rows, gen_date):
    lines = [HEADER_TEMPLATE % gen_date, "", "#[rustfmt::skip]",
             "const %s: &[UnitPatternRow] = &[" % const_name]
    for group, width, unit, cat, pattern in rows:
        lines.append(
            '    UnitPatternRow { group: %d, width: "%s", unit: "%s", category: "%s", pattern: "%s" },'
            % (group, width, unit, cat, rust_escape(pattern))
        )
    lines.append("];")
    write_file(os.path.join(out_dir, filename), "\n".join(lines) + "\n")


def write_per_unit_chunk(out_dir, filename, const_name, rows, gen_date):
    lines = [HEADER_TEMPLATE % gen_date, "", "#[rustfmt::skip]",
             "const %s: &[UnitPerUnitRow] = &[" % const_name]
    for group, width, unit, pattern in rows:
        lines.append(
            '    UnitPerUnitRow { group: %d, width: "%s", unit: "%s", pattern: "%s" },'
            % (group, width, unit, rust_escape(pattern))
        )
    lines.append("];")
    write_file(os.path.join(out_dir, filename), "\n".join(lines) + "\n")


def write_compound_chunk(out_dir, filename, const_name, rows, gen_date):
    lines = [HEADER_TEMPLATE % gen_date, "", "#[rustfmt::skip]",
             "const %s: &[UnitCompoundRow] = &[" % const_name]
    for group, width, pattern in rows:
        lines.append(
            '    UnitCompoundRow { group: %d, width: "%s", pattern: "%s" },'
            % (group, width, rust_escape(pattern))
        )
    lines.append("];")
    write_file(os.path.join(out_dir, filename), "\n".join(lines) + "\n")


def write_locale_chunk(out_dir, filename, const_name, rows, gen_date):
    lines = [HEADER_TEMPLATE % gen_date, "", "#[rustfmt::skip]",
             "const %s: &[UnitLocaleGroupRow] = &[" % const_name]
    for locale, group in rows:
        lines.append(
            '    UnitLocaleGroupRow { locale: "%s", group: %d },'
            % (rust_escape(locale), group)
        )
    lines.append("];")
    write_file(os.path.join(out_dir, filename), "\n".join(lines) + "\n")


def render_main(gen_date, pattern_chunks, per_unit_chunks, compound_chunks,
                locale_chunks, pattern_n, per_unit_n, compound_n, locale_n,
                group_n, simple_n, compound_unit_n):
    p = []
    p.append("""//! CLDR unit-pattern data tables for `Intl.NumberFormat` style "unit".
//!
//! Generated from the CLDR 49.0.0 JSON release (`cldr-units-full`). The
//! table covers the ECMA-402 sanctioned single unit identifiers (45) and
//! the CLDR-precomposed sanctioned `A-per-B` compounds, across all three
//! `unitDisplay` widths (long/short/narrow), plus the CLDR `per`
//! `compoundUnitPattern` used to compose all remaining sanctioned
//! compounds at format time.
//!
//! Locale payloads that are byte-identical across regional locales are
//! deduplicated into a group: `LOCALE_GROUPS` maps each CLDR locale
//! directory name to its `group` id, and the pattern tables are keyed by
//! `group`. `crate::intl::units` resolves the ICU4X locale-fallback chain
//! and looks up the first available group.
//!
//! Non-sanctioned CLDR unit ids (power `square-`/`cubic-`, `times`
//! compounds, and any id outside the sanctioned table) are intentionally
//! absent: ECMA-402 `IsWellFormedUnitIdentifier` accepts only sanctioned
//! single identifiers (including sanctioned SI-prefixed ids such as
//! `kilometer` and `megabyte`) and `single-per-single` compounds, and
//! rejects everything else with a RangeError.
//!
//! @trace REQ-BAOJS-007

/// One plural unit pattern row: `(group, width, unit, category) -> pattern`.
///
/// `unit` is the ECMA-402 core unit identifier (`meter`,
/// `kilometer-per-hour`, ...). `category` is a CLDR plural category
/// (`zero`, `one`, `two`, `few`, `many`, `other`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitPatternRow {
    pub group: u16,
    pub width: &'static str,
    pub unit: &'static str,
    pub category: &'static str,
    pub pattern: &'static str,
}

/// One `perUnitPattern` row (denominator template for a `per` compound).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitPerUnitRow {
    pub group: u16,
    pub width: &'static str,
    pub unit: &'static str,
    pub pattern: &'static str,
}

/// One CLDR `per` `compoundUnitPattern` row for `(group, width)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitCompoundRow {
    pub group: u16,
    pub width: &'static str,
    pub pattern: &'static str,
}

/// Locale directory name -> deduplicated group id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitLocaleGroupRow {
    pub locale: &'static str,
    pub group: u16,
}

""")
    sanctioned_lines = "".join(
        '    "%s",\n' % unit for unit in sorted(SANCTIONED_SINGLE_UNITS)
    )
    p.append("""/// The unit pattern rows generated from CLDR %s.
///
/// Source: %s
/// Generated by %s on %s (archive timestamp; `--date` overrides).
/// Data license: %s. %s
///
/// Pattern rows: %d. perUnitPattern rows: %d. per-compound rows: %d.
/// Locale rows: %d mapped to %d deduplicated groups.
/// Sanctioned single units: %d. CLDR-precomposed sanctioned compounds: %d.
pub static UNIT_PATTERNS: &[UnitPatternRow] = &PATTERN_ARRAY;
pub static UNIT_PER_UNITS: &[UnitPerUnitRow] = &PER_UNIT_ARRAY;
pub static UNIT_COMPOUNDS: &[UnitCompoundRow] = &COMPOUND_ARRAY;
pub static LOCALE_GROUPS: &[UnitLocaleGroupRow] = &LOCALE_GROUPS_ARRAY;
/// ECMA-402 Table "Single units sanctioned for use in ECMAScript".
pub static SANCTIONED_SINGLE_UNITS: &[&str] = &[
%s];

""" % (CLDR_VERSION, SOURCE_URL, SCRIPT_PATH, gen_date, LICENSE_NAME, LICENSE_TERMS,
        pattern_n, per_unit_n, compound_n, locale_n, group_n, simple_n,
        compound_unit_n, sanctioned_lines))
    for i in range(len(pattern_chunks)):
        p.append('include!("units_data_pattern_%02d.rs");\n' % i)
    for i in range(len(per_unit_chunks)):
        p.append('include!("units_data_per_unit_%02d.rs");\n' % i)
    for i in range(len(compound_chunks)):
        p.append('include!("units_data_compound_%02d.rs");\n' % i)
    for i in range(len(locale_chunks)):
        p.append('include!("units_data_locale_%02d.rs");\n' % i)
    p.append("\n")

    def build_block(prefix, chunk_names, row_type, fields):
        chunk_list = "&[%s]" % ", ".join(chunk_names)
        block = []
        block.append("#[rustfmt::skip]\n")
        block.append("const %s_CHUNKS: &[&[%s]] = %s;\n" % (prefix, row_type, chunk_list))
        block.append("#[rustfmt::skip]\n")
        block.append("const TOTAL_%s_ROWS: usize = %s;\n" % (
            prefix, " + ".join("%s.len()" % n for n in chunk_names)))
        block.append("#[rustfmt::skip]\n")
        block.append("const EMPTY_%s_ROW: %s = %s {\n" % (prefix, row_type, row_type))
        for field, init in fields:
            block.append("    %s: %s,\n" % (field, init))
        block.append("};\n\n")
        block.append("#[rustfmt::skip]\n")
        block.append(
            "const fn build_%s() -> [%s; TOTAL_%s_ROWS] {\n"
            "    let mut rows = [EMPTY_%s_ROW; TOTAL_%s_ROWS];\n"
            "    let mut out = 0usize;\n"
            "    let mut ci = 0usize;\n"
            "    while ci < %s_CHUNKS.len() {\n"
            "        let chunk = %s_CHUNKS[ci];\n"
            "        let mut ri = 0usize;\n"
            "        while ri < chunk.len() {\n"
            "            rows[out] = chunk[ri];\n"
            "            out += 1;\n"
            "            ri += 1;\n"
            "        }\n"
            "        ci += 1;\n"
            "    }\n"
            "    assert!(out == TOTAL_%s_ROWS);\n"
            "    rows\n"
            "}\n\n"
            "static %s_ARRAY: [%s; TOTAL_%s_ROWS] = build_%s();\n\n"
            % (prefix.lower(), row_type, prefix, prefix, prefix, prefix, prefix,
               prefix, prefix, row_type, prefix, prefix.lower())
        )
        return "".join(block)

    names = lambda kind, n: ["%s_ROWS_%02d" % (kind, i) for i in range(n)]
    p.append(build_block(
        "PATTERN", names("PATTERN", len(pattern_chunks)), "UnitPatternRow",
        [("group", "0"), ("width", '""'), ("unit", '""'), ("category", '""'),
         ("pattern", '""')]))
    p.append(build_block(
        "PER_UNIT", names("PER_UNIT", len(per_unit_chunks)), "UnitPerUnitRow",
        [("group", "0"), ("width", '""'), ("unit", '""'), ("pattern", '""')]))
    p.append(build_block(
        "COMPOUND", names("COMPOUND", len(compound_chunks)), "UnitCompoundRow",
        [("group", "0"), ("width", '""'), ("pattern", '""')]))
    p.append(build_block(
        "LOCALE_GROUPS", names("LOCALE_GROUP", len(locale_chunks)), "UnitLocaleGroupRow",
        [("locale", '""'), ("group", "0")]))
    return "".join(p).rstrip("\n") + "\n"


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

    locales = locale_dirs(zf, "cldr-units-full", "units.json")
    if not locales:
        fail("no cldr-units-full locales found")
    en_units = load_units(zf, "en")
    simple_keys, compound_keys = build_unit_key_map(en_units)
    if len(simple_keys) != len(SANCTIONED_SINGLE_UNITS):
        fail("sanctioned simple unit mapping incomplete")

    payloads = {}
    for locale in locales:
        payloads[locale] = extract_locale(zf, locale, simple_keys, compound_keys)

    # Dedup identical locale payloads into groups. Group ids are assigned in
    # sorted-locale order of first occurrence.
    payload_to_group = {}
    locale_group = {}
    groups = []
    for locale in locales:
        payload = payloads[locale]
        if payload not in payload_to_group:
            payload_to_group[payload] = len(groups)
            groups.append(payload)
        locale_group[locale] = payload_to_group[payload]
    if len(groups) >= 65536:
        fail("too many locale groups: %d" % len(groups))

    pattern_rows = []
    per_unit_rows = []
    compound_rows = []
    for group_id, (patterns, per_units, compounds) in enumerate(groups):
        for width, unit, cat, pattern in patterns:
            pattern_rows.append((group_id, width, unit, cat, pattern))
        for width, unit, pattern in per_units:
            per_unit_rows.append((group_id, width, unit, pattern))
        for width, pattern in compounds:
            compound_rows.append((group_id, width, pattern))
    pattern_rows.sort(key=lambda r: (r[0], r[1], r[2], r[3]))
    per_unit_rows.sort(key=lambda r: (r[0], r[1], r[2]))
    compound_rows.sort(key=lambda r: (r[0], r[1]))
    locale_rows = sorted(locale_group.items())

    sys.stderr.write(
        "extract_units: locales=%d groups=%d\n" % (len(locales), len(groups))
    )
    sys.stderr.write(
        "extract_units: sanctioned_single=%d precomposed_compounds=%d (%s)\n"
        % (len(simple_keys), len(compound_keys), ", ".join(sorted(compound_keys)))
    )
    sys.stderr.write(
        "extract_units: patterns=%d per_unit=%d compounds=%d\n"
        % (len(pattern_rows), len(per_unit_rows), len(compound_rows))
    )
    sys.stderr.write("extract_units: generation date %s\n" % gen_date)

    pattern_chunks = chunk_rows(pattern_rows, MAX_CHUNK_ROWS)
    per_unit_chunks = chunk_rows(per_unit_rows, MAX_CHUNK_ROWS)
    compound_chunks = chunk_rows(compound_rows, MAX_CHUNK_ROWS)
    locale_chunks = chunk_rows(locale_rows, MAX_CHUNK_ROWS)

    os.makedirs(out_dir, exist_ok=True)
    for i, rows in enumerate(pattern_chunks):
        write_pattern_chunk(out_dir, "units_data_pattern_%02d.rs" % i,
                            "PATTERN_ROWS_%02d" % i, rows, gen_date)
    for i, rows in enumerate(per_unit_chunks):
        write_per_unit_chunk(out_dir, "units_data_per_unit_%02d.rs" % i,
                             "PER_UNIT_ROWS_%02d" % i, rows, gen_date)
    for i, rows in enumerate(compound_chunks):
        write_compound_chunk(out_dir, "units_data_compound_%02d.rs" % i,
                             "COMPOUND_ROWS_%02d" % i, rows, gen_date)
    for i, rows in enumerate(locale_chunks):
        write_locale_chunk(out_dir, "units_data_locale_%02d.rs" % i,
                           "LOCALE_GROUP_ROWS_%02d" % i, rows, gen_date)
    write_file(
        os.path.join(out_dir, "units_data.rs"),
        render_main(
            gen_date, pattern_chunks, per_unit_chunks, compound_chunks,
            locale_chunks, len(pattern_rows), len(per_unit_rows),
            len(compound_rows), len(locale_rows), len(groups),
            len(simple_keys), len(compound_keys),
        ),
    )

    sys.stderr.write(
        "extract_units: written files: %d chunks + main\n"
        % (len(pattern_chunks) + len(per_unit_chunks) + len(compound_chunks)
           + len(locale_chunks))
    )


if __name__ == "__main__":
    main()
