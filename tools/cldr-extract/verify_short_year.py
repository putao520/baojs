#!/usr/bin/env python3
"""Verify CLDR 49.0.0 short-year rows (short_year_data.rs).

Determinism (two fresh runs byte-identical to the checked-in file), sorted +
unique, exact 215/442 split, and an oracle subset matching Node v26.13.1
`dateStyle:"short"` (`en-US`, `de`, `ko`, `hi`, `es`, `it` two-digit; `en-GB`,
`fr`, `ja`, `zh`, `ar`, `ru`, `pt-BR` four-digit). The two-digit file holds
locale directories of CLDR JSON `ca-gregorian`, so region-qualified variants
(`en-GB`, `fr-CA`, `pt-BR`, ...) are stored as their own rows.

Run:
    python3 -I tools/cldr-extract/verify_short_year.py \\
        --zip /tmp/baojs-cldr-dl-mine/cldr-49.0.0-json-full.zip \\
        --data crates/interpreter/src/intl
"""
import argparse
import os
import re
import subprocess
import sys
import tempfile

DATA_FILE = "short_year_data.rs"
SCRIPT_PATH = "tools/cldr-extract/extract_short_year.py"
EXPECTED_ZIP_SHA = "3b1f5d684d29c541d3acf91fe834b3fe36ae0f34775e3ee50e93558bf14ca174"


def parse_table(text, name):
    start = text.find("pub static %s" % name)
    end = text.find("];", start)
    body = text[start:end]
    return re.findall(r'"([^"]+)"', body)


def parse_locs(path):
    text = open(path, encoding="utf-8").read()
    return parse_table(text, "SHORT_YEAR_TWO_DIGIT"), parse_table(text, "SHORT_YEAR_FOUR_DIGIT"), text


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--zip", required=True)
    ap.add_argument("--data", required=True)
    args = ap.parse_args()
    data_file = os.path.join(os.path.abspath(args.data), DATA_FILE)
    if not os.path.isfile(data_file):
        print("FAIL: missing %s" % data_file)
        return 1
    locs, four_locs, text = parse_locs(data_file)
    problems = []
    if locs != sorted(locs):
        problems.append("locales not sorted")
    if len(set(locs)) != len(locs):
        problems.append("duplicate locales")
    if len(locs) != 215:
        problems.append("expected 215 two-digit locales, got %d" % len(locs))
    if four_locs != sorted(four_locs):
        problems.append("four-digit locales not sorted")
    if len(set(four_locs)) != len(four_locs):
        problems.append("duplicate four-digit locales")
    if len(four_locs) != 442:
        problems.append("expected 442 four-digit locales, got %d" % len(four_locs))
    if set(locs) & set(four_locs):
        problems.append("two-digit and four-digit tables overlap")
    if len(set(locs) | set(four_locs)) != 657:
        problems.append("tables do not partition the 657 CLDR date locales")
    if EXPECTED_ZIP_SHA not in text:
        problems.append("zip sha header missing")
    table = set(locs)
    four_table = set(four_locs)
    # `en-US` is not a CLDR JSON directory (the `en` row covers it via
    # locale fallback); canonical CLDR locales are the two-digit language rows.
    for loc in ("en", "de", "ko", "hi", "es", "it", "de-AT", "pt-PT"):
        if loc not in table:
            problems.append("expected two-digit locale %s missing" % loc)
    for loc in ("fr", "ja", "zh", "zh-Hant", "ar", "ru", "en-GB", "fr-CA", "ar-EG", "pt"):
        if loc not in four_table:
            problems.append("expected four-digit locale %s missing" % loc)
        if loc in table:
            problems.append("four-digit locale %s unexpectedly present in two-digit table" % loc)
    with tempfile.TemporaryDirectory() as a, tempfile.TemporaryDirectory() as b:
        for d in (a, b):
            r = subprocess.run(
                [sys.executable, "-I", SCRIPT_PATH, "--zip", args.zip, "--out", d],
                capture_output=True, text=True,
            )
            if r.returncode != 0:
                problems.append("extract failed: %s" % r.stderr[-400:])
                break
        else:
            ra = open(os.path.join(a, DATA_FILE), "rb").read()
            rb = open(os.path.join(b, DATA_FILE), "rb").read()
            if ra != rb:
                problems.append("non-deterministic output")
            if ra != open(data_file, "rb").read():
                problems.append("data file differs from fresh regeneration")
    if problems:
        for p in problems:
            print("FAIL:", p)
        return 1
    print("OK: %d two-digit locales verified" % len(locs))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
