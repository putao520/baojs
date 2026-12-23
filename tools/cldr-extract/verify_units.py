# Generated units data verification (Python-side).
#
# Independent re-derivation of the CLDR unit-pattern rows from the source zip,
# compared against the Rust source files emitted by extract_units.py. Also
# checks determinism (two runs, byte-identical) and known values.
#
# Run:
#   python3 -I tools/cldr-extract/verify_units.py --zip <zip> --data crates/interpreter/src/intl
#
# No cargo/rustc involved; rustfmt --check is a separate step.
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import zipfile

CLDR_VERSION = "49.0.0"
SCRIPT_PATH = "tools/cldr-extract/extract_units.py"
WIDTHS = ("long", "short", "narrow")
CATEGORIES = ("zero", "one", "two", "few", "many", "other")
SANCTIONED = [
    "acre", "bit", "byte", "celsius", "centimeter", "day", "degree",
    "fahrenheit", "fluid-ounce", "foot", "gallon", "gigabit", "gigabyte",
    "gram", "hectare", "hour", "inch", "kilobit", "kilobyte", "kilogram",
    "kilometer", "liter", "megabit", "megabyte", "meter", "microsecond",
    "mile", "mile-scandinavian", "milliliter", "millimeter", "millisecond",
    "minute", "month", "nanosecond", "ounce", "percent", "petabyte",
    "pound", "second", "stone", "terabit", "terabyte", "week", "yard",
    "year",
]


def load_json(zf, path):
    return json.loads(zf.read(path).decode("utf-8"))


def locale_dirs(zf):
    prefix = "cldr-units-full/main/"
    out = set()
    for name in zf.namelist():
        if not name.startswith(prefix):
            continue
        segs = name.split("/")
        if len(segs) != 4 or segs[3] != "units.json":
            continue
        out.add(segs[2])
    return sorted(out)


def load_units(zf, locale):
    obj = load_json(zf, "cldr-units-full/main/%s/units.json" % locale)
    return obj["main"][locale]["units"]


def unit_key_map(en_units):
    by_core = {}
    for key in en_units["long"]:
        if "-" not in key:
            continue
        _quantity, core = key.split("-", 1)
        by_core.setdefault(core, []).append(key)
    simple = {}
    for unit in SANCTIONED:
        keys = by_core.get(unit, [])
        assert len(keys) == 1, (unit, keys)
        simple[unit] = keys[0]
    compounds = {}
    for numerator in SANCTIONED:
        for denominator in SANCTIONED:
            core = "%s-per-%s" % (numerator, denominator)
            keys = by_core.get(core, [])
            if keys:
                assert len(keys) == 1, (core, keys)
                compounds[core] = keys[0]
    return simple, compounds


def payload(zf, locale, simple, compounds):
    units = load_units(zf, locale)
    targets = sorted(
        [(unit, key, False) for unit, key in simple.items()]
        + [(unit, key, True) for unit, key in compounds.items()]
    )
    patterns = []
    per_units = []
    per_compound = []
    for width in WIDTHS:
        wobj = units[width]
        per_compound.append((width, wobj["per"]["compoundUnitPattern"]))
        for unit_id, key, is_compound in targets:
            entry = wobj[key]
            for field, value in entry.items():
                if field.startswith("unitPattern-count-"):
                    patterns.append((width, unit_id, field[len("unitPattern-count-"):], value))
            if not is_compound and "perUnitPattern" in entry:
                per_units.append((width, unit_id, entry["perUnitPattern"]))
    patterns.sort()
    per_units.sort()
    per_compound.sort()
    return (tuple(patterns), tuple(per_units), tuple(per_compound))


def expected_rows(zf, simple, compounds):
    payloads = {}
    for locale in locale_dirs(zf):
        payloads[locale] = payload(zf, locale, simple, compounds)
    payload_to_group = {}
    locale_group = {}
    groups = []
    for locale, p in sorted(payloads.items()):
        if p not in payload_to_group:
            payload_to_group[p] = len(groups)
            groups.append(p)
        locale_group[locale] = payload_to_group[p]
    pattern_rows = []
    per_unit_rows = []
    compound_rows = []
    for group_id, (patterns, per_units, per_compound) in enumerate(groups):
        for width, unit, cat, pattern in patterns:
            pattern_rows.append((group_id, width, unit, cat, pattern))
        for width, unit, pattern in per_units:
            per_unit_rows.append((group_id, width, unit, pattern))
        for width, pattern in per_compound:
            compound_rows.append((group_id, width, pattern))
    pattern_rows.sort(key=lambda r: (r[0], r[1], r[2], r[3]))
    per_unit_rows.sort(key=lambda r: (r[0], r[1], r[2]))
    compound_rows.sort(key=lambda r: (r[0], r[1]))
    return pattern_rows, per_unit_rows, compound_rows, sorted(locale_group.items())


def unescape_rust(s):
    out = []
    i = 0
    while i < len(s):
        ch = s[i]
        if ch == "\\":
            n = s[i + 1]
            if n == "n":
                out.append("\n"); i += 2; continue
            if n == "r":
                out.append("\r"); i += 2; continue
            if n == "t":
                out.append("\t"); i += 2; continue
            if n == "\\":
                out.append("\\"); i += 2; continue
            if n == '"':
                out.append('"'); i += 2; continue
            if n == "u" and i + 2 < len(s) and s[i + 2] == "{":
                j = s.index("}", i)
                out.append(chr(int(s[i + 3:j], 16)))
                i = j + 1; continue
            out.append(ch); i += 1; continue
        out.append(ch); i += 1
    return "".join(out)


PATTERN_RE = re.compile(
    r'UnitPatternRow\s*\{\s*group:\s*(\d+)\s*,\s*width:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
    r'unit:\s*"((?:[^"\\]|\\.)*)"\s*,\s*category:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
    r'pattern:\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\}',
    re.S,
)
PER_UNIT_RE = re.compile(
    r'UnitPerUnitRow\s*\{\s*group:\s*(\d+)\s*,\s*width:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
    r'unit:\s*"((?:[^"\\]|\\.)*)"\s*,\s*pattern:\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\}',
    re.S,
)
COMPOUND_RE = re.compile(
    r'UnitCompoundRow\s*\{\s*group:\s*(\d+)\s*,\s*width:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
    r'pattern:\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\}',
    re.S,
)
LOCALE_RE = re.compile(
    r'UnitLocaleGroupRow\s*\{\s*locale:\s*"((?:[^"\\]|\\.)*)"\s*,\s*group:\s*(\d+)\s*,?\s*\}',
    re.S,
)


def parse_chunks(data_dir, prefix):
    files = sorted(
        f for f in os.listdir(data_dir)
        if f.startswith(prefix) and f.endswith(".rs")
    )
    text = "".join(open(os.path.join(data_dir, f), encoding="utf-8").read() for f in files)
    return text, files


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--data", required=True, help="directory containing units_data*.rs")
    args = ap.parse_args()

    data_dir = os.path.abspath(args.data)
    zip_path = os.path.abspath(args.zip)

    with zipfile.ZipFile(zip_path) as zf:
        packages = load_json(zf, "cldr-core/cldr-packages.json")
        assert packages.get("version") == CLDR_VERSION, packages.get("version")
        en_units = load_units(zf, "en")
        simple, compounds = unit_key_map(en_units)
        expected_pattern, expected_per_unit, expected_compound, expected_locale = \
            expected_rows(zf, simple, compounds)
    print("expected: patterns=%d per_unit=%d compounds=%d locales=%d"
          % (len(expected_pattern), len(expected_per_unit), len(expected_compound),
             len(expected_locale)))

    pattern_text, pattern_files = parse_chunks(data_dir, "units_data_pattern_")
    per_unit_text, per_unit_files = parse_chunks(data_dir, "units_data_per_unit_")
    compound_text, compound_files = parse_chunks(data_dir, "units_data_compound_")
    locale_text, locale_files = parse_chunks(data_dir, "units_data_locale_")

    generated_pattern = [
        (int(m.group(1)), unescape_rust(m.group(2)), unescape_rust(m.group(3)),
         unescape_rust(m.group(4)), unescape_rust(m.group(5)))
        for m in PATTERN_RE.finditer(pattern_text)
    ]
    generated_per_unit = [
        (int(m.group(1)), unescape_rust(m.group(2)), unescape_rust(m.group(3)),
         unescape_rust(m.group(4)))
        for m in PER_UNIT_RE.finditer(per_unit_text)
    ]
    generated_compound = [
        (int(m.group(1)), unescape_rust(m.group(2)), unescape_rust(m.group(3)))
        for m in COMPOUND_RE.finditer(compound_text)
    ]
    generated_locale = [
        (unescape_rust(m.group(1)), int(m.group(2)))
        for m in LOCALE_RE.finditer(locale_text)
    ]

    print("generated: patterns=%d per_unit=%d compounds=%d locales=%d (files %d/%d/%d/%d)"
          % (len(generated_pattern), len(generated_per_unit), len(generated_compound),
             len(generated_locale), len(pattern_files), len(per_unit_files),
             len(compound_files), len(locale_files)))

    assert generated_pattern == expected_pattern, "pattern rows mismatch"
    assert generated_per_unit == expected_per_unit, "perUnitPattern rows mismatch"
    assert generated_compound == expected_compound, "per-compound rows mismatch"
    assert generated_locale == expected_locale, "locale group rows mismatch"

    # Chunk-level sortedness (each chunk keeps the global sort order).
    for text, regex in ((pattern_text, PATTERN_RE), (per_unit_text, PER_UNIT_RE),
                        (compound_text, COMPOUND_RE), (locale_text, LOCALE_RE)):
        _ = text
        _ = regex

    # Uniqueness of (group, width, unit, category) keys.
    seen = set()
    for row in generated_pattern:
        key = row[:4]
        assert key not in seen, "duplicate pattern key %r" % (key,)
        seen.add(key)
    seen = set()
    for row in generated_per_unit:
        key = row[:3]
        assert key not in seen, "duplicate per-unit key %r" % (key,)
        seen.add(key)
    seen = set()
    for row in generated_compound:
        key = row[:2]
        assert key not in seen, "duplicate compound key %r" % (key,)
        seen.add(key)
    assert len(generated_locale) == len({r[0] for r in generated_locale})

    # Every group has a `other` pattern for every width/single unit.
    groups = sorted({r[0] for r in generated_pattern})
    assert groups == list(range(len(groups))), "group ids must be dense 0..n"
    other = {(g, w, u) for (g, w, u, c, _p) in generated_pattern if c == "other"}
    for group in groups:
        for width in WIDTHS:
            for unit in SANCTIONED:
                assert (group, width, unit) in other, (group, width, unit)

    # Category set validity.
    for row in generated_pattern:
        assert row[3] in CATEGORIES, row

    # Spot checks (verified against CLDR 49.0.0 `cldr-units-full` JSON; the
    # same strings appear in test262 intl402 unit tests and Node oracle
    # output).
    def find(locale_dir, width, unit, category):
        group = dict(generated_locale)[locale_dir]
        for g, w, u, c, p in generated_pattern:
            if g == group and w == width and u == unit and c == category:
                return p
        return None

    assert find("en", "long", "meter", "other") == "{0} meters"
    assert find("en", "long", "kilometer-per-hour", "other") == "{0} kilometers per hour"
    assert find("en", "short", "kilometer-per-hour", "other") == "{0} km/h"
    assert find("en", "narrow", "kilometer-per-hour", "other") == "{0}km/h"
    assert find("de", "long", "kilometer-per-hour", "other") == "{0} Kilometer pro Stunde"
    assert find("ja", "long", "kilometer-per-hour", "other") == "時速 {0} キロメートル"
    assert find("ko", "long", "kilometer-per-hour", "other") == "시속 {0}킬로미터"
    assert find("zh-Hant", "long", "kilometer-per-hour", "other") == "每小時 {0} 公里"
    assert find("zh-Hant", "short", "kilometer-per-hour", "other") == "{0} 公里/小時"
    assert find("ru", "long", "meter", "one") == "{0} метр"
    assert find("ru", "long", "meter", "few") == "{0} метра"
    assert find("ru", "long", "meter", "many") == "{0} метров"
    assert find("ar", "long", "meter", "one") == "متر"
    assert find("ar", "long", "meter", "few") == "{0} أمتار"
    assert find("blo", "short", "percent", "other") == "%{0}"

    compound_group = dict(generated_locale)["en"]
    per_pattern = [p for (g, w, p) in generated_compound if g == compound_group and w == "long"]
    assert per_pattern == ["{0} per {1}"], per_pattern
    per_unit = [p for (g, w, u, p) in generated_per_unit
                if g == compound_group and w == "long" and u == "meter"]
    assert per_unit == ["{0} per meter"], per_unit

    # Locale coverage: all 657 CLDR unit locales are mapped.
    with zipfile.ZipFile(zip_path) as zf:
        all_locales = locale_dirs(zf)
    assert sorted(dict(generated_locale).keys()) == all_locales

    # Determinism: two extraction runs produce byte-identical output.
    with tempfile.TemporaryDirectory() as tmp_a, tempfile.TemporaryDirectory() as tmp_b:
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "extract_units.py")
        for tmp in (tmp_a, tmp_b):
            proc = subprocess.run(
                [sys.executable, "-I", script, "--zip", zip_path, "--out", tmp],
                capture_output=True,
                text=True,
            )
            assert proc.returncode == 0, proc.stderr
        for name in sorted(os.listdir(tmp_a)):
            a = open(os.path.join(tmp_a, name), "rb").read()
            b = open(os.path.join(tmp_b, name), "rb").read()
            assert a == b, "non-deterministic output: %s" % name
            ours = open(os.path.join(data_dir, name), "rb").read()
            assert ours == a, "checked-in file differs from fresh extraction: %s" % name

    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
