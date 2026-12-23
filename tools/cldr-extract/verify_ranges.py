# CLDR range infix data verification (Python-side).
#
# Independent re-derivation of the CLDR range infix rows from the source zip,
# compared against the Rust source file emitted by extract_ranges.py. Also
# checks determinism (two runs, byte-identical), pattern shape, full locale
# coverage, and known values.
#
# Run:
#   python3 -I tools/cldr-extract/verify_ranges.py --zip <zip> --data crates/interpreter/src/intl
#
# No cargo/rustc involved; rustfmt --check is a separate step.
import argparse
import json
import os
import subprocess
import sys
import tempfile
import zipfile

CLDR_VERSION = "49.0.0"
SCRIPT_PATH = "tools/cldr-extract/extract_ranges.py"
DATA_FILE = "number_range_data.rs"


def unsupported_escape():
    raise ValueError("unsupported escape")


def unescape_rust(text):
    out = []
    i = 0
    while i < len(text):
        ch = text[i]
        if ch == "\\":
            if i + 1 >= len(text):
                raise ValueError("trailing backslash")
            nxt = text[i + 1]
            if nxt == "n":
                out.append("\n")
                i += 2
                continue
            if nxt == "r":
                out.append("\r")
                i += 2
                continue
            if nxt == "t":
                out.append("\t")
                i += 2
                continue
            if nxt == "\\":
                out.append("\\")
                i += 2
                continue
            if nxt == '"':
                out.append('"')
                i += 2
                continue
            if nxt == "u" and i + 2 < len(text) and text[i + 2] == "{":
                end = text.find("}", i + 3)
                if end < 0:
                    raise ValueError("unterminated unicode escape")
                out.append(chr(int(text[i + 3:end], 16)))
                i = end + 1
                continue
            unsupported_escape()
        out.append(ch)
        i += 1
    return "".join(out)


def parse_quoted(text, start):
    if start >= len(text) or text[start] != '"':
        raise ValueError("expected quote at %d" % start)
    out = []
    i = start + 1
    while i < len(text):
        ch = text[i]
        if ch == "\\":
            out.append(ch)
            i += 1
            if i >= len(text):
                raise ValueError("trailing escape")
            out.append(text[i])
            i += 1
            continue
        if ch == '"':
            return unescape_rust("".join(out)), i + 1
        out.append(ch)
        i += 1
    raise ValueError("unterminated string")


def parse_rows(text):
    rows = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line.startswith("CldrRangeInfixRow {"):
            continue
        # Parse the fixed field layout emitted by extract_ranges.py.
        pos = line.find("locale:")
        if pos < 0:
            raise ValueError("row lacks locale: %s" % line)
        pos += len("locale:")
        while pos < len(line) and line[pos] == " ":
            pos += 1
        locale, pos = parse_quoted(line, pos)
        pos += 1  # comma
        while pos < len(line) and line[pos] == " ":
            pos += 1
        if not line.startswith("infix:", pos):
            raise ValueError("row lacks infix: %s" % line)
        pos += len("infix:")
        while pos < len(line) and line[pos] == " ":
            pos += 1
        infix, pos = parse_quoted(line, pos)
        rows.append((locale, infix))
    return rows


def expected_rows(zf):
    rows = []
    prefix = "cldr-numbers-full/main/"
    locales = sorted(
        name.split("/")[2]
        for name in zf.namelist()
        if name.startswith(prefix) and name.endswith("/numbers.json")
        and len(name.split("/")) == 4
    )
    for locale in locales:
        obj = json.loads(zf.read("cldr-numbers-full/main/%s/numbers.json" % locale).decode("utf-8"))
        numbers = obj["main"][locale]["numbers"]
        pattern = numbers["miscPatterns-numberSystem-latn"]["range"]
        assert pattern.startswith("{0}") and pattern.endswith("{1}"), (locale, pattern)
        infix = pattern[3:-3]
        assert infix and "{" not in infix and "}" not in infix, (locale, pattern)
        for key, block in numbers.items():
            if not key.startswith("miscPatterns-numberSystem-"):
                continue
            assert isinstance(block, dict), (locale, key)
            assert block.get("range") == pattern, (locale, key, block.get("range"), pattern)
        rows.append((locale, infix))
    rows.sort(key=lambda row: row[0])
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--data", required=True, help="directory containing number_range_data.rs")
    args = ap.parse_args()

    data_dir = os.path.abspath(args.data)
    zip_path = os.path.abspath(args.zip)
    data_path = os.path.join(data_dir, DATA_FILE)

    with zipfile.ZipFile(zip_path) as zf:
        packages = json.loads(zf.read("cldr-core/cldr-packages.json").decode("utf-8"))
        assert packages.get("version") == CLDR_VERSION, packages.get("version")
        expected = expected_rows(zf)
    print("expected range rows: %d" % len(expected))

    main_text = open(data_path, encoding="utf-8").read()
    generated = parse_rows(main_text)
    print("generated range rows: %d" % len(generated))
    assert generated == expected, "range rows mismatch"

    # Header / source markers.
    assert "CLDR 49.0.0" in main_text
    assert "Unicode License V3" in main_text
    assert SCRIPT_PATH in main_text
    assert len(generated) == 657, len(generated)
    seen = set()
    for locale, _infix in generated:
        assert locale not in seen, "duplicate locale %r" % locale
        seen.add(locale)

    lookup = dict(generated)
    assert lookup["en"] == "–"
    assert lookup["de"] == "–"
    assert lookup["zh"] == "-"
    assert lookup["zh-Hant"] == "-"
    assert lookup["ja"] == "～"
    assert lookup["ko"] == "~"
    assert lookup["pt"] == "–"
    assert lookup["pt-PT"] == " - "
    assert lookup["bs"] == " – "
    assert lookup["bs-Cyrl"] == "–"
    assert lookup["oc-ES"] == "-"
    assert lookup["mk"] == " – "
    assert lookup["et"] == "‒"
    assert lookup["to"] == "—"
    assert lookup["my"] == " - "
    assert lookup["bg"] == " – "
    assert lookup["nb"] == "–"

    # Determinism: two fresh extraction runs must match each other and the checked-in file.
    with tempfile.TemporaryDirectory() as tmp_a, tempfile.TemporaryDirectory() as tmp_b:
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "extract_ranges.py")
        for tmp in (tmp_a, tmp_b):
            proc = subprocess.run(
                [sys.executable, "-I", script, "--zip", zip_path, "--out", tmp],
                capture_output=True,
                text=True,
            )
            assert proc.returncode == 0, proc.stderr
        a = open(os.path.join(tmp_a, DATA_FILE), "rb").read()
        b = open(os.path.join(tmp_b, DATA_FILE), "rb").read()
        assert a == b, "non-deterministic output"
        ours = open(data_path, "rb").read()
        assert ours == a, "checked-in file differs from fresh extraction"

    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
