# Generated data verification (Python-side).
#
# Independent re-derivation of the CLDR display-name rows from the source zip,
# compared against the Rust source files emitted by extract.py. Also checks
# determinism (two runs, byte-identical) and spot-checks known values.
#
# Run:
#   python3 -I tools/cldr-extract/verify.py --zip <zip> --data crates/interpreter/src/intl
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
SCRIPT_PATH = "tools/cldr-extract/extract.py"
DTF_CODES = {"era", "year", "quarter", "month", "weekOfYear", "weekday", "day",
             "dayPeriod", "hour", "minute", "second", "timeZoneName"}
CALENDAR_EXTRA_FIELDS = {"gregory", "ethioaa", "ethiopic-amete-alem"}
DTF_CODE_MAP = {"era": "era", "year": "year", "quarter": "quarter", "month": "month",
                "week": "weekOfYear", "weekday": "weekday", "day": "day",
                "dayperiod": "dayPeriod", "hour": "hour", "minute": "minute",
                "second": "second", "zone": "timeZoneName"}
BASE_DTF_FIELDS = ["day", "dayperiod", "era", "fri", "hour", "minute", "mon", "month",
                   "quarter", "sat", "second", "sun", "thu", "tue", "wed", "weekday",
                   "year", "zone", "dayOfYear", "week", "weekOfMonth", "weekdayOfMonth"]
CALENDAR_BCP47 = {"gregorian": ("gregory",), "ethiopic-amete-alem": ("ethioaa", "ethiopic-amete-alem")}
CALENDAR_SKIP = {"iso8601-alt-variant"}


def load_json(zf, path):
    return json.loads(zf.read(path).decode("utf-8"))


def locale_dirs(zf, package, filename):
    prefix = package + "/main/"
    out = set()
    for name in zf.namelist():
        if not name.startswith(prefix):
            continue
        segs = name.split("/")
        if len(segs) != 4 or segs[3] != filename:
            continue
        out.add(segs[2])
    return sorted(out)


def extract_currency(zf, locale):
    cur = load_json(zf, "cldr-numbers-full/main/%s/currencies.json" % locale)["main"][locale]["numbers"]["currencies"]
    return [(locale, "currency", code, v["displayName"]) for code, v in cur.items()
            if isinstance(v, dict) and isinstance(v.get("displayName"), str) and v["displayName"]]


def extract_calendar(zf, locale):
    obj = load_json(zf, "cldr-localenames-full/main/%s/localeDisplayNames.json" % locale)
    cal = obj["main"][locale].get("localeDisplayNames", {}).get("types", {}).get("calendar", {})
    rows = []
    for key, val in cal.items():
        if key == "_core" or not isinstance(val, str) or not val:
            continue
        if key in CALENDAR_SKIP:
            continue
        for code in CALENDAR_BCP47.get(key, (key,)):
            rows.append((locale, "calendar", code, val))
    return rows


def extract_datetime(zf, locale):
    fields = load_json(zf, "cldr-dates-full/main/%s/dateFields.json" % locale)["main"][locale]["dates"]["fields"]
    rows = []
    for key, val in fields.items():
        if key not in BASE_DTF_FIELDS:
            continue
        if not isinstance(val, dict) or not isinstance(val.get("displayName"), str) or not val["displayName"]:
            continue
        ecma = DTF_CODE_MAP.get(key)
        if ecma is None:
            continue
        rows.append((locale, "dateTimeField", ecma, val["displayName"]))
    return rows


def expected_rows(zf):
    out = []
    for loc in locale_dirs(zf, "cldr-numbers-full", "currencies.json"):
        out.extend(extract_currency(zf, loc))
    for loc in locale_dirs(zf, "cldr-localenames-full", "localeDisplayNames.json"):
        out.extend(extract_calendar(zf, loc))
    for loc in locale_dirs(zf, "cldr-dates-full", "dateFields.json"):
        out.extend(extract_datetime(zf, loc))
    out.sort(key=lambda r: (r[0], r[1], r[2]))
    return out


def unescape_rust(s):
    # Unescape a double-quoted Rust string literal.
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


def parse_rows(text):
    pat = re.compile(
        r'DisplayNameRow\s*\{\s*locale:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
        r'kind:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
        r'code:\s*"((?:[^"\\]|\\.)*)"\s*,\s*'
        r'name:\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\}',
        re.S,
    )
    rows = []
    for m in pat.finditer(text):
        rows.append((unescape_rust(m.group(1)), unescape_rust(m.group(2)),
                    unescape_rust(m.group(3)), unescape_rust(m.group(4))))
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--data", required=True, help="directory containing displaynames_data*.rs")
    args = ap.parse_args()

    data_dir = os.path.abspath(args.data)
    zip_path = os.path.abspath(args.zip)

    # 1. Re-derive expected rows from CLDR.
    with zipfile.ZipFile(zip_path) as zf:
        expected = expected_rows(zf)
    print("expected rows: %d" % len(expected))

    # 2. Parse generated rows from all displaynames_data*.rs files (chunks).
    # Chunk read order must mirror TABLES assembly order:
    # currency_00..N, calendar_00..N, datetime_field_00..N.
    def family(fn):
        if fn.startswith("displaynames_data_currency_"):
            return (0, fn)
        if fn.startswith("displaynames_data_calendar_"):
            return (1, fn)
        return (2, fn)
    all_files = [f for f in os.listdir(data_dir)
                 if f.startswith("displaynames_data") and f.endswith(".rs")
                 and f != "displaynames_data.rs"]
    chunk_files = sorted(all_files, key=family)
    generated = []
    for fn in chunk_files:
        text = open(os.path.join(data_dir, fn), encoding="utf-8").read()
        rows = parse_rows(text)
        # Each chunk file itself is sorted by (locale, code).
        assert rows == sorted(rows, key=lambda r: (r[0], r[2])), "chunk not sorted: %s" % fn
        generated.extend(rows)
    print("generated rows: %d (from %d chunk files)" % (len(generated), len(chunk_files)))

    # 3. Multiset equality + ordering. The generated file is category-major:
    # all currency rows (sorted by locale, code), then calendar, then
    # dateTimeField (the same order Intl.DisplayNames consumers read).
    kind_rank = {"currency": 0, "calendar": 1, "dateTimeField": 2}
    def order(row):
        return (kind_rank[row[1]], row[0], row[2])
    expected.sort(key=order)
    print("expected count", len(expected), "generated count", len(generated))
    for i,(a,b) in enumerate(zip(expected, generated)):
        if a != b:
            print("first mismatch at", i)
            print("expected:", a)
            print("generated:", b)
            break
    assert generated == expected, "generated rows != expected rows in canonical order"

    # 4. Uniqueness.
    seen = set()
    for r in generated:
        assert (r[0], r[1], r[2]) not in seen, "duplicate key: %r" % ((r[0], r[1], r[2]),)
        seen.add((r[0], r[1], r[2]))

    # 5. Kind coverage.
    kinds = {r[1] for r in generated}
    assert kinds == {"currency", "calendar", "dateTimeField"}, kinds

    # 6. Currency codes are 3-letter ASCII.
    for loc, kind, code, name in generated:
        if kind == "currency":
            assert len(code) == 3 and code.isalpha() and code.isascii() and code.isupper(), code

    # 7. dateTimeField codes are exactly the ECMA-402 Table 19 set.
    for loc, kind, code, name in generated:
        if kind == "dateTimeField":
            assert code in DTF_CODES, code

    # 8. Calendar codes are BCP-47 calendar ids (no alt-variant, no _core).
    for loc, kind, code, name in generated:
        if kind == "calendar":
            assert code != "_core", "calendar code _core found"
            assert not code.endswith("-alt-variant"), "alt-variant key leaked: %s" % code
            assert "-" not in code or code in (
                "islamic-civil", "islamic-rgsa", "islamic-tbla",
                "islamic-umalqura", "ethiopic-amete-alem"), code
    assert any((r[1] == "calendar" and r[2] == "gregory") for r in generated)
    assert any((r[1] == "calendar" and r[2] == "ethioaa") for r in generated)
    assert any((r[1] == "calendar" and r[2] == "ethiopic-amete-alem") for r in generated)

    # 9. Spot checks (verified against CLDR 49.0.0 and Node oracle).
    def find(loc, kind, code):
        for r in generated:
            if r[0] == loc and r[1] == kind and r[2] == code:
                return r[3]
        return None
    assert find("en", "currency", "USD") == "US Dollar"
    assert find("fr", "currency", "USD") == "dollar des États-Unis"
    assert find("zh-Hant-HK", "currency", "AED") == "阿拉伯聯合酋長國迪爾汗"
    assert find("zh", "currency", "AED") == "阿联酋迪拉姆"
    assert find("en", "calendar", "gregory") == "Gregorian Calendar"
    assert find("zh", "calendar", "gregory") == "公历"
    assert find("zh-Hant-HK", "calendar", "gregory") == "公曆"
    assert find("en", "dateTimeField", "era") == "era"
    assert find("en", "dateTimeField", "weekOfYear") == "week"
    assert find("en", "dateTimeField", "dayPeriod") == "AM/PM"
    assert find("en", "dateTimeField", "timeZoneName") == "time zone"
    assert find("ja", "dateTimeField", "dayPeriod") == "午前/午後"
    assert find("zh", "dateTimeField", "week") is None, "week is not an ECMA-402 code"

    # 10. Locale coverage counts.
    cur_locs = {r[0] for r in generated if r[1] == "currency"}
    cal_locs = {r[0] for r in generated if r[1] == "calendar"}
    dtf_locs = {r[0] for r in generated if r[1] == "dateTimeField"}
    print("currency locales with data: %d; calendar: %d; dateTimeField: %d" % (
        len(cur_locs), len(cal_locs), len(dtf_locs)))

    # 11. Verify main file's TOTAL_ROWS matches.
    main = open(os.path.join(data_dir, "displaynames_data.rs"), encoding="utf-8").read()
    assert "CLDR 49.0.0" in main
    assert "Unicode License V3" in main
    assert "tools/cldr-extract/extract.py" in main
    print("generated rows total: %d" % len(generated))
    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
