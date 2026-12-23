# CLDR special-symbol data verification (Python-side).
#
# Independent re-derivation of the CLDR number-system nan/infinity rows from
# the source zip, compared against the Rust source file emitted by
# extract_symbols.py. Also checks determinism (two runs, byte-identical),
# uniqueness, full locale/block coverage, and known values.
#
# Run:
#   python3 -I tools/cldr-extract/verify_symbols.py --zip <zip> --data crates/interpreter/src/intl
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
SCRIPT_PATH = "tools/cldr-extract/extract_symbols.py"
DATA_FILE = "number_symbol_data.rs"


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
            raise ValueError("unsupported escape")
        out.append(ch)
        i += 1
    return "".join(out)


def parse_quoted(text, start):
    if start >= len(text) or text[start] != '"':
        raise ValueError("expected quote at %d" % start)
    i = start + 1
    while i < len(text):
        ch = text[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            return unescape_rust(text[start + 1:i]), i + 1
        i += 1
    raise ValueError("unterminated string")


def parse_rows(text):
    rows = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line.startswith("CldrSpecialSymbolRow {"):
            continue
        fields = {}
        pos = len("CldrSpecialSymbolRow {")
        for _ in range(4):
            colon = line.find(":", pos)
            if colon < 0:
                raise ValueError("bad row: %s" % line)
            name = line[pos:colon].strip()
            pos = colon + 1
            while pos < len(line) and line[pos] == " ":
                pos += 1
            value, pos = parse_quoted(line, pos)
            fields[name] = value
            while pos < len(line) and line[pos] in ", ":
                pos += 1
        if set(fields) != {"locale", "numbering_system", "nan", "infinity"}:
            raise ValueError("bad row fields: %s" % line)
        rows.append((fields["locale"], fields["numbering_system"], fields["nan"], fields["infinity"]))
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
        locales_seen = False
        for key, block in numbers.items():
            if not key.startswith("symbols-numberSystem-"):
                continue
            ns = key[len("symbols-numberSystem-"):]
            assert isinstance(block, dict), (locale, key)
            nan = block.get("nan")
            inf = block.get("infinity")
            assert isinstance(nan, str) and nan, (locale, ns, nan)
            assert isinstance(inf, str) and inf, (locale, ns, inf)
            if ns == "latn":
                locales_seen = True
            rows.append((locale, ns, nan, inf))
        assert locales_seen, locale
    rows.sort(key=lambda row: (row[0], row[1]))
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--data", required=True, help="directory containing number_symbol_data.rs")
    args = ap.parse_args()

    data_dir = os.path.abspath(args.data)
    zip_path = os.path.abspath(args.zip)
    data_path = os.path.join(data_dir, DATA_FILE)

    with zipfile.ZipFile(zip_path) as zf:
        packages = json.loads(zf.read("cldr-core/cldr-packages.json").decode("utf-8"))
        assert packages.get("version") == CLDR_VERSION, packages.get("version")
        expected = expected_rows(zf)
    print("expected symbol rows: %d" % len(expected))

    main_text = open(data_path, encoding="utf-8").read()
    generated = parse_rows(main_text)
    print("generated symbol rows: %d" % len(generated))
    assert generated == expected, "symbol rows mismatch"
    assert "CLDR 49.0.0" in main_text
    assert "Unicode License V3" in main_text
    assert SCRIPT_PATH in main_text
    assert len(generated) == 778, len(generated)
    assert len({row[0] for row in generated}) == 657
    seen = set()
    for locale, ns, _nan, _inf in generated:
        assert (locale, ns) not in seen, "duplicate key %r" % ((locale, ns),)
        seen.add((locale, ns))

    lookup = {(locale, ns): (nan, inf) for locale, ns, nan, inf in generated}
    assert lookup[("zh-Hant", "latn")] == ("非數值", "∞")
    assert lookup[("zh-Hant", "hanidec")] == ("非數值", "∞")
    assert lookup[("zh", "latn")] == ("NaN", "∞")
    assert lookup[("en", "latn")] == ("NaN", "∞")
    assert lookup[("ar", "arab")] == ("ليس رقمًا", "∞")
    assert lookup[("fa", "arabext")] == ("ناعدد", "∞")
    assert lookup[("dz", "tibt")] == ("ཨང་མད", "གྲངས་མེད")
    assert lookup[("bo", "tibt")] == ("ཨང་མེན་", "∞")
    assert lookup[("kok", "deva")] == ("0/0", "∞")

    with tempfile.TemporaryDirectory() as tmp_a, tempfile.TemporaryDirectory() as tmp_b:
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "extract_symbols.py")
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
