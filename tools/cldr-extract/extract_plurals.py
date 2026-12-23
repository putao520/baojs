#!/usr/bin/env python3
"""Extract CLDR 49.0.0 cardinal/ordinal plural rules for Intl.PluralRules.

Generated carrier: crates/interpreter/src/intl/number_plural_data.rs.

ICU4X 2.4's compiled plural payload omits several CLDR 49 locales (for
example `gv` has unique cardinal rules in CLDR 49 but is absent from
`icu_plurals_data-2.4.0/data/plurals_cardinal_v1.rs.data`, so ICU4X's baked
provider falls back to `und` and reports only `other`). This generator
extracts the complete CLDR 49 `plurals.json` / `ordinals.json` rule sets and
deduplicates identical rule sets; `crate::intl::plurals` reconstructs ICU4X
`PluralRulesData` from this real CLDR data.

Stdlib only (argparse, json, zipfile). The CLDR JSON archive is read in place
with zipfile; it is never extracted and no file from it is executed.

Determinism: identical input archive + arguments -> byte-identical output.
Locales and rule sets are sorted in ASCII byte order; the generation date is
derived from the archive timestamp, not the wall clock.

Usage:
    python3 -I tools/cldr-extract/extract_plurals.py \
        --zip /tmp/baojs-cldr-dl-mine/cldr-49.0.0-json-full.zip \
        --out crates/interpreter/src/intl
"""
import argparse
import json
import os
import sys
import zipfile

CLDR_VERSION = "49.0.0"
SOURCE_URL = "https://github.com/unicode-org/cldr-json/releases/tag/49.0.0"
SCRIPT_PATH = "tools/cldr-extract/extract_plurals.py"
LICENSE_NAME = "Unicode License V3"
LICENSE_TERMS = (
    "Copyright (c) 2015-2024 Unicode, Inc. Permission is granted, free of "
    "charge, to use, copy, modify, merge, publish, distribute, and/or sell "
    "copies of the Data Files, provided that this copyright and permission "
    "notice appears with all copies of the Data Files or in associated "
    "documentation. The Data Files are provided \"AS IS\", without warranty "
    "of any kind."
)
CATEGORIES = ("zero", "one", "two", "few", "many")


def fail(msg):
    sys.stderr.write("extract_plurals: %s\n" % msg)
    raise SystemExit(1)


def load_json(zf, path):
    try:
        return json.loads(zf.read(path).decode("utf-8"))
    except Exception as exc:
        raise ValueError("bad json %s: %s" % (path, exc))


def parse_condition(text, locale, category):
    """Parse a CLDR plural condition into relation tuples.

    Every CLDR 49 relation is `operand [% modulus] (=|!=) range_list`, joined
    by ` and ` / ` or ` with no parentheses. A relation becomes
    `(connector, operand, modulus, negated, [(lo, hi), ...])`.
    """
    text = text.strip()
    if not text:
        return []
    relations = []
    pos = 0
    connector = "and"
    n = len(text)
    while pos < n:
        while pos < n and text[pos].isspace():
            pos += 1
        if pos >= n:
            break
        operand = text[pos]
        if operand not in "nivwftce":
            raise ValueError("bad operand in %s/%s: %r" % (locale, category, text[pos:]))
        pos += 1
        # Skip whitespace before optional modulus.
        while pos < n and text[pos].isspace():
            pos += 1
        modulus = 0
        if pos < n and text[pos] == "%":
            pos += 1
            while pos < n and text[pos].isspace():
                pos += 1
            start = pos
            while pos < n and text[pos].isdigit():
                pos += 1
            if start == pos:
                raise ValueError("missing modulus in %s/%s: %r" % (locale, category, text))
            modulus = int(text[start:pos])
            if modulus <= 0:
                raise ValueError("non-positive modulus in %s/%s" % (locale, category))
            while pos < n and text[pos].isspace():
                pos += 1
        if text.startswith("!=", pos):
            negated = True
            pos += 2
        elif pos < n and text[pos] == "=":
            negated = False
            pos += 1
        else:
            raise ValueError("bad operator in %s/%s: %r" % (locale, category, text[pos:]))
        while pos < n and text[pos].isspace():
            pos += 1
        start = pos
        if start >= n or not text[start].isdigit():
            raise ValueError("missing value in %s/%s: %r" % (locale, category, text))
        ranges = []
        pos = start
        while True:
            num_start = pos
            while pos < n and text[pos].isdigit():
                pos += 1
            if num_start == pos:
                raise ValueError("bad range number in %s/%s" % (locale, category))
            lo = int(text[num_start:pos])
            hi = lo
            if text.startswith("..", pos):
                pos += 2
                num_start = pos
                while pos < n and text[pos].isdigit():
                    pos += 1
                if num_start == pos:
                    raise ValueError("bad range end in %s/%s" % (locale, category))
                hi = int(text[num_start:pos])
                if hi < lo:
                    raise ValueError("descending range in %s/%s" % (locale, category))
            ranges.append((lo, hi))
            if pos < n and text[pos] == ",":
                pos += 1
                continue
            break
        relations.append((connector, operand, modulus, negated, ranges))
        while pos < n and text[pos].isspace():
            pos += 1
        if pos >= n:
            break
        if text.startswith("and", pos):
            connector = "and"
            pos += 3
        elif text.startswith("or", pos):
            connector = "or"
            pos += 2
        else:
            raise ValueError("bad connector in %s/%s: %r" % (locale, category, text[pos:]))
        # Connector must be followed by whitespace.
        if pos >= n or not text[pos].isspace():
            raise ValueError("connector without space in %s/%s" % (locale, category))
    return relations


def parse_rules(data, locale, rules, label):
    parsed = []
    for cat_key in sorted(rules):
        if not cat_key.startswith("pluralRule-count-"):
            raise ValueError("bad rule key in %s/%s: %r" % (label, locale, cat_key))
        cat = cat_key[len("pluralRule-count-"):]
        if cat not in ("zero", "one", "two", "few", "many", "other"):
            raise ValueError("bad category in %s/%s: %r" % (label, locale, cat))
        raw = rules[cat_key]
        if not isinstance(raw, str):
            raise ValueError("non-string rule in %s/%s" % (label, locale))
        cond = raw.split("@", 1)[0].strip()
        relations = parse_condition(cond, locale, cat)
        if cat == "other":
            if relations:
                raise ValueError("other rule has condition in %s/%s" % (label, locale))
        elif not relations:
            raise ValueError("empty non-other rule in %s/%s/%s" % (label, locale, cat))
        parsed.append((cat, relations))
    cats = {cat for cat, _ in parsed}
    if "other" not in cats:
        raise ValueError("missing other rule in %s/%s" % (label, locale))
    return tuple(parsed)


def rule_set_key(parsed):
    """Hashable canonical form (list of (cat, relations))."""
    return tuple(
        (cat, tuple((conn, opnd, mod, neg, tuple(ranges)) for conn, opnd, mod, neg, ranges in rels))
        for cat, rels in parsed
    )


def rust_escape(text):
    out = []
    for ch in text:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        out.append(ch)
    return "".join(out)


def write_file(path, content):
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(content)


def render(kind, locale_rows, rule_sets, gen_date):
    lines = []
    lines.append("// Generated by %s from CLDR %s." % (SCRIPT_PATH, CLDR_VERSION))
    lines.append("// Source: %s" % SOURCE_URL)
    lines.append("// Data license: %s. %s" % (LICENSE_NAME, LICENSE_TERMS))
    lines.append("// Generated on %s (CLDR archive timestamp; --date overrides)." % gen_date)
    lines.append("")
    const_prefix = "CLDR_PLURAL_" + kind.upper()
    lines.append("// CLDR %s %s plural rules: %d locales, %d unique rule sets." % (
        CLDR_VERSION, kind, len(locale_rows), len(rule_sets)))
    lines.append("#[rustfmt::skip]")
    lines.append("pub static %s_RULE_SETS: &[CldrPluralRuleSet] = &[" % const_prefix)
    for index, rules in enumerate(rule_sets):
        lines.append("    CldrPluralRuleSet {")
        lines.append("        rules: &[")
        for cat, rels in rules:
            if cat == "other":
                continue
            lines.append('            CldrPluralRule { category: "%s", relations: &[' % rust_escape(cat))
            for conn, opnd, mod, neg, ranges in rels:
                ranges_str = ", ".join("(%d, %d)" % (lo, hi) for lo, hi in ranges)
                lines.append(
                    '                CldrPluralRelation { connector: "%s", operand: b\'%s\', modulus: %d, negated: %s, ranges: &[%s] },'
                    % (conn, opnd, mod, "true" if neg else "false", ranges_str)
                )
            lines.append("            ] },")
        lines.append("        ],")
        lines.append("    },")
    lines.append("];")
    lines.append("")
    lines.append("#[rustfmt::skip]")
    lines.append("pub static %s_LOCALES: &[CldrPluralLocaleRow] = &[" % const_prefix)
    for locale, rule_index in locale_rows:
        lines.append(
            '    CldrPluralLocaleRow { locale: "%s", rule_set: %d },'
            % (rust_escape(locale), rule_index)
        )
    lines.append("];")
    return "\n".join(lines) + "\n"


def render_main(gen_date):
    lines = []
    lines.append("// Generated by %s from CLDR %s." % (SCRIPT_PATH, CLDR_VERSION))
    lines.append("// Source: %s" % SOURCE_URL)
    lines.append("// Data license: %s. %s" % (LICENSE_NAME, LICENSE_TERMS))
    lines.append("// Generated on %s (CLDR archive timestamp; --date overrides)." % gen_date)
    lines.append("")
    lines.append("// CLDR plural rule tables for Intl.PluralRules (cardinal and ordinal).")
    lines.append("// Includes complete CLDR 49 locale coverage, including `gv` which")
    lines.append("// ICU4X 2.4's baked plural payload omits (it falls back to `und`).")
    lines.append("")
    lines.append("/// One parsed CLDR plural relation: operand/modulus/operator/range set.")
    lines.append("///")
    lines.append('/// `connector` is `"and"`/`"or"`; `operand` is one of `n i v w f t c e`;')
    lines.append('/// `modulus` is 0 when absent; `negated` is `!=` when true.')
    lines.append("#[derive(Debug, Clone, Copy, PartialEq, Eq)]")
    lines.append("pub struct CldrPluralRelation {")
    lines.append("    pub connector: &'static str,")
    lines.append("    pub operand: u8,")
    lines.append("    pub modulus: u32,")
    lines.append("    pub negated: bool,")
    lines.append("    pub ranges: &'static [(u32, u32)],")
    lines.append("}")
    lines.append("")
    lines.append("/// One CLDR plural rule (category + ordered AND/OR relations).")
    lines.append("#[derive(Debug, Clone, Copy, PartialEq, Eq)]")
    lines.append("pub struct CldrPluralRule {")
    lines.append("    pub category: &'static str,")
    lines.append("    pub relations: &'static [CldrPluralRelation],")
    lines.append("}")
    lines.append("")
    lines.append("/// One deduplicated CLDR plural rule set. `other` has no relation")
    lines.append("/// entry (it is the implicit catch-all in CLDR and ICU4X).")
    lines.append("#[derive(Debug, Clone, Copy, PartialEq, Eq)]")
    lines.append("pub struct CldrPluralRuleSet {")
    lines.append("    pub rules: &'static [CldrPluralRule],")
    lines.append("}")
    lines.append("")
    lines.append("/// One CLDR locale -> rule-set index row.")
    lines.append("#[derive(Debug, Clone, Copy, PartialEq, Eq)]")
    lines.append("pub struct CldrPluralLocaleRow {")
    lines.append("    pub locale: &'static str,")
    lines.append("    pub rule_set: u16,")
    lines.append("}")
    return "\n".join(lines) + "\n"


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

    plurals = load_json(zf, "cldr-core/supplemental/plurals.json")["supplemental"]["plurals-type-cardinal"]
    ordinals = load_json(zf, "cldr-core/supplemental/ordinals.json")["supplemental"]["plurals-type-ordinal"]
    outputs = []
    for kind, data in (("cardinal", plurals), ("ordinal", ordinals)):
        sets = {}
        set_list = []
        locale_rows = []
        for locale in sorted(data):
            parsed = parse_rules(data, locale, data[locale], kind)
            key = rule_set_key(parsed)
            if key not in sets:
                sets[key] = len(set_list)
                set_list.append(parsed)
            locale_rows.append((locale, sets[key]))
        if not locale_rows:
            fail("no %s plural locales" % kind)
        if "und" not in {loc for loc, _ in locale_rows}:
            fail("missing und %s plural rules" % kind)
        sys.stderr.write(
            "extract_plurals: %s locales=%d rule_sets=%d\n"
            % (kind, len(locale_rows), len(set_list))
        )
        outputs.append((kind, locale_rows, set_list))

    sys.stderr.write("extract_plurals: generation date %s\n" % gen_date)
    os.makedirs(out_dir, exist_ok=True)
    write_file(os.path.join(out_dir, "number_plural_data.rs"), render_main(gen_date))
    for kind, locale_rows, set_list in outputs:
        write_file(
            os.path.join(out_dir, "number_plural_data_%s.rs" % kind),
            render(kind, locale_rows, set_list, gen_date),
        )


if __name__ == "__main__":
    main()
