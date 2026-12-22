#!/usr/bin/env python3
"""Extract CLDR 49.0.0 decimal/group separator rows for NumberFormat.

Generated carrier: crates/interpreter/src/intl/number_separator_data.rs.

Sources (pinned archives, read in place with zipfile, nothing extracted or
executed):
- `cldr-common-49.zip` (https://github.com/unicode-org/cldr/releases/download/release-49/cldr-common-49.zip,
  37,372,589 B, sha256 78403d8d6fb1fed6e208bf9001bf5be00bb5abfd9f8110dae062bf49309d6a89):
  `common/main/<locale>.xml` `<symbols numberSystem="...">` blocks, including
  `common/main/root.xml` (the three explicit root blocks `latn`, `arab`,
  `arabext`; the other root blocks are aliases of the locale's `latn`).
- `cldr-49.0.0-json-full.zip` (https://github.com/unicode-org/cldr-json/releases/tag/49.0.0,
  sha256 3b1f5d684d29c541d3acf91fe834b3fe36ae0f34775e3ee50e93558bf14ca174):
  the 657 locale directories of `cldr-numbers-full/main/<locale>/numbers.json`
  (the canonical locale set; the XML tree additionally carries 272 alias
  files such as `en_US.xml` that are not JSON locales and are skipped).

The JSON archive drops draft (`contributed`/`unconfirmed`) entries, so the
XML tree is the authoritative source for the symbol blocks: the XML release
contains the partial non-latn blocks (for example `sv` `arab` group NBSP,
`ur` `arab` decimal `،`, `no` `arab` group NBSP) that CLDR JSON omits and
that ICU/Node resolve for those locales.

Resolution rule (per (locale, numbering system)): the locale's own
`<symbols numberSystem=ns>` block, walking CLDR parent-locale inheritance
(truncating `-` subtags: `sv-FI` -> `sv`, `zh-Hant-TW` -> `zh-Hant` -> `zh`;
the project's ICU4X locale model does not carry CLDR `parentLocales`
overrides), then the root block for `ns` (explicit for `arab`/`arabext`, alias
of the locale's `latn` for every other `ns`). A field missing in a block
(`↑↑↑` inherit marker or absent element) continues the search; a block for a
non-latn numbering system never contributes to `latn`. Rows are emitted only
when the resolved (decimal, group) differs from the locale's `latn` pair
(which the language itself resolves through its own XML chain).

Determinism: identical input archives + arguments -> byte-identical output.
Rows are sorted by (locale, numbering_system) in ASCII byte order; the
generation date comes from the common archive timestamp.

Stdlib only (argparse, json, re, zipfile, unicodedata).

Usage:
    python3 -I tools/cldr-extract/extract_separators.py \\
        --common-zip /tmp/baojs-cldr-dl-mine/cldr-common-49.zip \\
        --json-zip /tmp/baojs-cldr-dl-mine/cldr-49.0.0-json-full.zip \\
        --out crates/interpreter/src/intl
"""
import argparse
import json
import os
import re
import sys
import unicodedata
import zipfile

CLDR_VERSION = "49.0.0"
SOURCE_URL = "https://github.com/unicode-org/cldr/releases/tag/release-49"
SCRIPT_PATH = "tools/cldr-extract/extract_separators.py"
LICENSE_NAME = "Unicode License V3"
LICENSE_TERMS = (
    "Copyright (c) 2015-2024 Unicode, Inc. Permission is granted, free of "
    "charge, to use, copy, modify, merge, publish, distribute, and/or sell "
    "copies of the Data Files, provided that this copyright and permission "
    "notice appears with all copies of the Data Files or in associated "
    "documentation. The Data Files are provided \"AS IS\", without warranty "
    "of any kind."
)
INHERIT = "↑↑↑"

SYMBOLS_RE = re.compile(r"<symbols\s+([^>]*?)(?:/>|>(.*?)</symbols>)", re.S)
ATTR_RE = re.compile(r'numberSystem="([^"]+)"')


def fail(msg):
    sys.stderr.write("extract_separators: %s\n" % msg)
    raise SystemExit(1)


def rust_escape(text):
    out = []
    for ch in text:
        code = ord(ch)
        category = unicodedata.category(ch)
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
        elif code < 0x20 or code == 0x7F or category in ("Cc", "Cf", "Zs", "Zl", "Zp"):
            out.append("\\u{%x}" % code)
        else:
            out.append(ch)
    return "".join(out)


def field_value(body, name):
    m = re.search(r"<%s[^>]*>([^<]*)</%s>" % (name, name), body)
    if not m:
        return None
    value = m.group(1)
    if value.strip() == INHERIT:
        return None
    return value


def parse_symbols(text):
    """Return {numberSystem: {'alias': bool, 'decimal': str|None, 'group': str|None}}."""
    out = {}
    for m in SYMBOLS_RE.finditer(text):
        attrs, body = m.group(1), m.group(2) or ""
        nm = ATTR_RE.search(attrs)
        if not nm:
            fail("symbols element without numberSystem: %r" % attrs[:80])
        ns = nm.group(1)
        if "<alias" in body:
            out[ns] = {"alias": True, "decimal": None, "group": None}
            continue
        out[ns] = {
            "alias": False,
            "decimal": field_value(body, "decimal"),
            "group": field_value(body, "group"),
        }
    return out


def locale_chains(locale):
    """Parent chain from `locale` up to the language (inclusive)."""
    chain = []
    current = locale
    while current:
        chain.append(current)
        if "-" not in current:
            break
        current = current.rsplit("-", 1)[0]
    return chain


def resolve_field_in_chain(blocks, locale, ns, field):
    """Walk ancestors then the locale itself; a block that lacks the field
    marker (`↑↑↑` or absent) inherits from the parent chain, exactly as
    CLDR XML inheritance works. An alias block ends the chain for `ns`."""
    for loc in reversed(locale_chains(locale)):
        rec = blocks.get(loc, {}).get(ns)
        if rec is None:
            continue
        if rec["alias"]:
            return None
        value = rec.get(field)
        if value is not None:
            return value
    return None


def resolve_latn_field_with_json(json_blocks, blocks, root, locale, field):
    """`latn` field for a JSON locale: XML chain first, then the JSON latn
    block for locales absent from the XML tree (be-tarask, ca-ES-valencia,
    el-polyton, und)."""
    value = resolve_field_in_chain(blocks, locale, "latn", field)
    if value is not None:
        return value
    sym = json_blocks.get(locale, {}).get("symbols-numberSystem-latn")
    if isinstance(sym, dict) and sym.get(field) is not None:
        return sym[field]
    return None


def resolve_symbol(blocks, root, locale, ns, field):
    """Resolve `field` ('decimal'/'group') for (locale, ns).

    CLDR XML inheritance model: the locale's own `<symbols numberSystem="ns">`
    block first (walking up the locale chain for that `ns`); when the locale
    has no block for `ns`, the value falls back to the locale's `latn` block
    when root aliases `ns` to `latn`, otherwise to the root block for `ns`
    (explicit only for `arab`/`arabext`). A partial locale block (for example
    `sv` `<symbols numberSystem="arab">` with only `<group>` or only
    `approximatelySign`) overrides only the fields it spells out; a field the
    block does not mention inherits from the root block for `ns` — that is
    how CLDR resolves `sv`+`arab` (decimal from root arab `٫`) and
    `ur`+`arabe'`ext` (decimal/group from root arabext). When `ns` is aliased to
    `latn` at root, a missing field comes from the locale's latn block.
    """
    for loc in reversed(locale_chains(locale)):
        rec = blocks.get(loc, {}).get(ns)
        if rec is None or rec["alias"]:
            continue
        value = rec.get(field)
        if value is not None:
            return value
    root_rec = root.get(ns)
    if root_rec is not None and not root_rec["alias"]:
        value = root_rec.get(field)
        if value is not None:
            return value
    if ns != "latn":
        value = resolve_field_in_chain(blocks, locale, "latn", field)
        if value is not None:
            return value
        root_latn = root.get("latn")
        if root_latn is not None and not root_latn["alias"]:
            return root_latn.get(field)
    return None


def render(rows, gen_date, locale_count, common_sha, json_sha):
    lines = []
    lines.append("// Generated by %s from CLDR %s." % (SCRIPT_PATH, CLDR_VERSION))
    lines.append("// Source: %s" % SOURCE_URL)
    lines.append("// Inputs: cldr-common-49.zip sha256 %s;" % common_sha)
    lines.append("//         cldr-49.0.0-json-full.zip sha256 %s." % json_sha)
    lines.append("// Data license: %s. %s" % (LICENSE_NAME, LICENSE_TERMS))
    lines.append("// Generated on %s (CLDR common archive timestamp; --date overrides)." % gen_date)
    lines.append("")
    lines.append("/// One CLDR decimal/group separator row: `(locale, numbering_system)`")
    lines.append("/// -> `(decimal, group)` separators. Only rows whose separators differ")
    lines.append("/// from the locale's `latn` separators are stored; `latn` never needs a")
    lines.append("/// row (ICU4X's `DecimalSymbolsV1` already carries the locale's latn")
    lines.append("/// symbols).")
    lines.append("#[derive(Debug, Clone, Copy, PartialEq, Eq)]")
    lines.append("pub struct CldrSeparatorRow {")
    lines.append("    pub locale: &'static str,")
    lines.append("    pub numbering_system: &'static str,")
    lines.append("    pub decimal: &'static str,")
    lines.append("    pub group: &'static str,")
    lines.append("}")
    lines.append("")
    lines.append("/// CLDR %s separator rows: %d locale directories, %d rows. Sorted by" % (
        CLDR_VERSION, locale_count, len(rows)))
    lines.append("/// locale then numbering system.")
    lines.append("#[rustfmt::skip]")
    lines.append("pub static CLDR_SEPARATORS: &[CldrSeparatorRow] = &[")
    for locale, ns, decimal, group in rows:
        lines.append(
            '    CldrSeparatorRow { locale: "%s", numbering_system: "%s", decimal: "%s", group: "%s" },'
            % (rust_escape(locale), rust_escape(ns), rust_escape(decimal), rust_escape(group))
        )
    lines.append("];")
    return "\n".join(lines) + "\n"


# Datetime formats: CLDR 49.0.0 JSON `cldr-dates-full/main/<locale>/ca-gregorian.json`
# `dates.calendars.gregorian.dateFormats.short` year token width (see
# `extract_short_dates.py`).


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--common-zip", required=True)
    ap.add_argument("--json-zip", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--date", default=None, help="generation date (default: common zip max mtime)")
    args = ap.parse_args()

    import hashlib

    common_path = os.path.abspath(args.common_zip)
    json_path = os.path.abspath(args.json_zip)
    for p in (common_path, json_path):
        if not os.path.isfile(p):
            fail("zip not found: %s" % p)
    common_bytes = open(common_path, "rb").read()
    json_bytes = open(json_path, "rb").read()
    common_sha = hashlib.sha256(common_bytes).hexdigest()
    json_sha = hashlib.sha256(json_bytes).hexdigest()
    cz = zipfile.ZipFile(common_path)
    jz = zipfile.ZipFile(json_path)
    if cz.testzip() is not None or jz.testzip() is not None:
        fail("zip integrity failure")

    packages = json.loads(jz.read("cldr-core/cldr-packages.json").decode("utf-8"))
    if packages.get("version") != CLDR_VERSION:
        fail("CLDR version mismatch: %s != %s" % (packages.get("version"), CLDR_VERSION))

    if args.date:
        gen_date = args.date
    else:
        gen_date = "%04d-%02d-%02d" % max(zi.date_time for zi in cz.infolist())[:3]

    # JSON locale directories: the canonical locale set (657).
    locales = sorted(set(
        n.split("/")[2]
        for n in jz.namelist()
        if n.startswith("cldr-numbers-full/main/") and n.endswith("/numbers.json")
    ))
    if len(locales) != 657:
        fail("expected 657 CLDR JSON locales, got %d" % len(locales))

    # Parse every XML main file (locale dirs + `und` alias directory).
    blocks = {}
    for name in cz.namelist():
        if not (name.startswith("common/main/") and name.endswith(".xml")):
            continue
        loc = name[len("common/main/"):-len(".xml")].replace("_", "-")
        text = cz.read(name).decode("utf-8")
        blocks[loc] = parse_symbols(text)
    root = blocks.get("root")
    if root is None:
        fail("common/main/root.xml missing")
    root_explicit = sorted(ns for ns, rec in root.items() if not rec["alias"])
    if root_explicit != ["arab", "arabext", "latn"]:
        fail("unexpected root explicit numbering systems: %r" % root_explicit)
    for ns in ("arab", "arabext"):
        if root[ns]["decimal"] is None or root[ns]["group"] is None:
            fail("root %s lacks decimal/group" % ns)

    # `und` (identity) has no XML file; its JSON symbols equal the root latn
    # block. Resolve `und` via root only.
    blocks["und"] = {ns: dict(rec) for ns, rec in root.items() if not rec["alias"]}
    # JSON locales lacking an XML file resolve through their JSON latn block.
    json_blocks = {}
    for loc in locales:
        obj = json.loads(jz.read("cldr-numbers-full/main/%s/numbers.json" % loc).decode("utf-8"))
        nums = obj["main"][loc]["numbers"]
        json_blocks[loc] = nums

    def latn_pair(loc):
        d = resolve_field_in_chain(blocks, loc, "latn", "decimal")
        g = resolve_field_in_chain(blocks, loc, "latn", "group")
        if d is None:
            d = resolve_latn_field_with_json(json_blocks, blocks, root, loc, "decimal")
            if d is None:
                d = root["latn"].get("decimal")
        if g is None:
            g = resolve_latn_field_with_json(json_blocks, blocks, root, loc, "group")
            if g is None:
                g = root["latn"].get("group")
        if d is None or g is None:
            fail("locale %s has no latn decimal/group in XML or JSON" % loc)
        return d, g

    latn_pairs = {}
    for loc in locales:
        latn_pairs[loc] = latn_pair(loc)

    json_ns = {}
    for loc in locales:
        json_ns[loc] = sorted(
            k[len("symbols-numberSystem-"):]
            for k in json_blocks[loc]
            if k.startswith("symbols-numberSystem-")
        )

    rows = []
    for loc in locales:
        if loc == "und":
            candidates = set(root_explicit)
        else:
            candidates = set(root_explicit)
            candidates.update(ns for ns in blocks.get(loc, {}) if ns != "latn")
            candidates.update(ns for ns in json_ns[loc] if ns != "latn")
            for parent in locale_chains(loc)[1:]:
                candidates.update(ns for ns in blocks.get(parent, {}) if ns != "latn")
        for ns in sorted(candidates):
            if ns == "latn":
                continue
            d = resolve_symbol(blocks, root, loc, ns, "decimal")
            g = resolve_symbol(blocks, root, loc, ns, "group")
            if (d, g) == latn_pairs[loc]:
                continue
            rows.append((loc, ns, d, g))

    rows.sort(key=lambda r: (r[0], r[1]))
    seen = set()
    for loc, ns, _d, _g in rows:
        if (loc, ns) in seen:
            fail("duplicate row %s %s" % (loc, ns))
        seen.add((loc, ns))

    out_dir = os.path.abspath(args.out)
    os.makedirs(out_dir, exist_ok=True)
    content = render(rows, gen_date, len(locales), common_sha, json_sha)
    out_file = os.path.join(out_dir, "number_separator_data.rs")
    with open(out_file, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(content)
    sys.stderr.write(
        "extract_separators: rows=%d locales=%d common_sha=%s json_sha=%s\n"
        % (len(rows), len(locales), common_sha, json_sha)
    )
    sys.stderr.write("extract_separators: generation date %s\n" % gen_date)


if __name__ == "__main__":
    main()
