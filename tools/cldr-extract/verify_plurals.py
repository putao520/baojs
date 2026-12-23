# CLDR plural-rule data verification (Python-side).
#
# Independent re-derivation of the CLDR cardinal/ordinal plural rules from the
# source zip, compared against the Rust source files emitted by
# extract_plurals.py. Also checks determinism (two runs, byte-identical),
# locale coverage, relation syntax, known rule sets, and the `gv` cardinal
# rule that ICU4X 2.4's baked payload omits.
#
# Run:
#   python3 -I tools/cldr-extract/verify_plurals.py --zip <zip> --data crates/interpreter/src/intl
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
SCRIPT_PATH = "tools/cldr-extract/extract_plurals.py"
CATEGORIES = ("zero", "one", "two", "few", "many", "other")


def load_json(zf, path):
    return json.loads(zf.read(path).decode("utf-8"))


def parse_condition(text, locale, category):
    text = text.strip()
    if not text:
        return []
    relations = []
    pos = 0
    conn = "and"
    while pos < len(text):
        while pos < len(text) and text[pos].isspace():
            pos += 1
        if pos >= len(text):
            break
        operand = text[pos]
        assert operand in "nivwftce", (locale, category, operand, text)
        pos += 1
        while pos < len(text) and text[pos].isspace():
            pos += 1
        modulus = 0
        if pos < len(text) and text[pos] == "%":
            pos += 1
            while pos < len(text) and text[pos].isspace():
                pos += 1
            start = pos
            while pos < len(text) and text[pos].isdigit():
                pos += 1
            assert start < pos, (locale, category, text)
            modulus = int(text[start:pos])
            assert modulus > 0, (locale, category, text)
            while pos < len(text) and text[pos].isspace():
                pos += 1
        if text.startswith("!=", pos):
            negated = True
            pos += 2
        else:
            assert text[pos] == "=", (locale, category, text)
            negated = False
            pos += 1
        while pos < len(text) and text[pos].isspace():
            pos += 1
        ranges = []
        while True:
            start = pos
            while pos < len(text) and text[pos].isdigit():
                pos += 1
            assert start < pos, (locale, category, text)
            lo = int(text[start:pos])
            hi = lo
            if text.startswith("..", pos):
                pos += 2
                start = pos
                while pos < len(text) and text[pos].isdigit():
                    pos += 1
                assert start < pos, (locale, category, text)
                hi = int(text[start:pos])
                assert hi >= lo, (locale, category, text)
            ranges.append((lo, hi))
            if pos < len(text) and text[pos] == ",":
                pos += 1
                continue
            break
        relations.append((conn, operand, modulus, negated, tuple(ranges)))
        while pos < len(text) and text[pos].isspace():
            pos += 1
        if pos >= len(text):
            break
        if text.startswith("and", pos):
            conn = "and"
            pos += 3
        elif text.startswith("or", pos):
            conn = "or"
            pos += 2
        else:
            raise AssertionError((locale, category, text[pos:]))
        assert pos < len(text) and text[pos].isspace(), (locale, category, text)
    return relations


def expected_data(zf):
    plurals = load_json(zf, "cldr-core/supplemental/plurals.json")["supplemental"]["plurals-type-cardinal"]
    ordinals = load_json(zf, "cldr-core/supplemental/ordinals.json")["supplemental"]["plurals-type-ordinal"]
    result = {}
    for kind, data in (("cardinal", plurals), ("ordinal", ordinals)):
        parsed = {}
        for locale, rules in data.items():
            entries = {}
            for key, raw in rules.items():
                assert key.startswith("pluralRule-count-"), (kind, locale, key)
                cat = key[len("pluralRule-count-"):]
                assert cat in CATEGORIES, (kind, locale, cat)
                cond = raw.split("@", 1)[0].strip()
                rels = parse_condition(cond, locale, cat)
                if cat == "other":
                    assert not rels, (kind, locale, raw)
                else:
                    assert rels, (kind, locale, cat, raw)
                entries[cat] = rels
            assert "other" in entries, (kind, locale)
            parsed[locale] = entries
        result[kind] = parsed
    return result


def parse_relations_block(text):
    # Parse `CldrPluralRelation { connector: "...", operand: b'x', modulus: N, negated: bool, ranges: &[...] }`
    pat = re.compile(
        r'CldrPluralRelation\s*\{\s*connector:\s*"([^"]+)"\s*,\s*'
        r"operand:\s*b'([^']+)'\s*,\s*modulus:\s*(\d+)\s*,\s*"
        r"negated:\s*(true|false)\s*,\s*ranges:\s*&\[(.*?)\]\s*,?\s*\}",
        re.S,
    )
    rels = []
    for m in pat.finditer(text):
        conn = m.group(1)
        operand = m.group(2)
        modulus = int(m.group(3))
        neg = m.group(4) == "true"
        ranges = tuple((int(a), int(b)) for a, b in re.findall(r"\((\d+),\s*(\d+)\)", m.group(5)))
        rels.append((conn, operand, modulus, neg, ranges))
    return rels


def parse_generated(kind, data_dir):
    path = os.path.join(data_dir, "number_plural_data_%s.rs" % kind)
    text = open(path, encoding="utf-8").read()
    sets = []
    current_set = None
    current_rule = None
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line == "CldrPluralRuleSet {":
            current_set = []
            continue
        if line == "rules: &[":
            continue
        if line.startswith('CldrPluralRule { category: "'):
            m = re.match(
                r'CldrPluralRule \{ category: "([^"]+)", relations: &\[$', line
            )
            assert m, line
            current_rule = (m.group(1), [])
            continue
        if line.startswith("CldrPluralRelation {"):
            assert current_rule is not None, line
            rels = parse_relations_block(line)
            assert len(rels) == 1, line
            current_rule[1].append(rels[0])
            continue
        if line == "] },":
            assert current_rule is not None and current_set is not None, line
            current_set.append(current_rule)
            current_rule = None
            continue
        if line == "],":
            assert current_rule is None and current_set is not None, line
            sets.append(current_set)
            current_set = None
            continue
        if line == "},":
            assert current_set is None, line
            continue
    # Verify count matches marker comment line.
    m = re.search(r"(\d+) locales, (\d+) unique rule sets", text)
    assert m, "missing coverage marker"
    expected_locales = int(m.group(1))
    expected_sets = int(m.group(2))
    assert "CldrPluralRuleSet {" in text and "CldrPluralLocaleRow {" in text
    assert len(sets) == expected_sets, (kind, len(sets), expected_sets)
    locale_pat = re.compile(
        r'CldrPluralLocaleRow\s*\{\s*locale:\s*"([^"]+)"\s*,\s*rule_set:\s*(\d+)\s*,?\s*\}'
    )
    locales = [(a, int(b)) for a, b in locale_pat.findall(text)]
    assert len(locales) == expected_locales, (kind, len(locales), expected_locales)
    return [rules for rules in sets], locales


def canonical_rule_entries(entries):
    out = []
    for cat in ("zero", "one", "two", "few", "many"):
        if cat in entries:
            out.append((cat, entries[cat]))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--data", required=True, help="directory containing number_plural_data*.rs")
    args = ap.parse_args()
    data_dir = os.path.abspath(args.data)
    zip_path = os.path.abspath(args.zip)
    with zipfile.ZipFile(zip_path) as zf:
        packages = load_json(zf, "cldr-core/cldr-packages.json")
        assert packages.get("version") == CLDR_VERSION, packages.get("version")
        expected = expected_data(zf)

    main_text = open(os.path.join(data_dir, "number_plural_data.rs"), encoding="utf-8").read()
    assert SCRIPT_PATH in main_text
    assert "pub struct CldrPluralRelation" in main_text
    assert "pub struct CldrPluralRuleSet" in main_text
    for kind in ("cardinal", "ordinal"):
        gen_sets, locales = parse_generated(kind, data_dir)
        exp = expected[kind]
        print("%s: expected locales=%d generated locales=%d sets=%d"
              % (kind, len(exp), len(locales), len(gen_sets)))
        assert len(locales) == len(exp), (kind, len(locales), len(exp))
        assert [loc for loc, _ in locales] == sorted(exp), (kind, "locale order/coverage")
        assert len({loc for loc, _ in locales}) == len(locales)
        for locale, index in locales:
            assert index < len(gen_sets), (kind, locale, index)
            gen_rules = canonical_rule_entries(dict(gen_sets[index]))
            exp_rules = canonical_rule_entries(exp[locale])
            assert gen_rules == exp_rules, (kind, locale, gen_rules, exp_rules)
    # Spot checks, including the gv gap that motivated this table.
    card_sets, card_locales = parse_generated("cardinal", data_dir)
    card_map = dict(card_locales)
    gv_rules = canonical_rule_entries(dict(card_sets[card_map["gv"]]))
    assert [cat for cat, _ in gv_rules] == ["one", "two", "few", "many"], gv_rules
    assert gv_rules[0][1] == [
        ("and", "v", 0, False, ((0, 0),)),
        ("and", "i", 10, False, ((1, 1),)),
    ], gv_rules[0]
    assert gv_rules[3][1] == [("and", "v", 0, True, ((0, 0),))], gv_rules[3]
    en_rules = canonical_rule_entries(dict(card_sets[card_map["en"]]))
    assert [cat for cat, _ in en_rules] == ["one"], en_rules
    zh_rules = canonical_rule_entries(dict(card_sets[card_map["zh"]]))
    assert zh_rules == [], zh_rules
    assert card_map["gv"] != card_map["zh"]
    # Cross-check the dedicated gv rule set is unique (not shared with any
    # other locale).
    gv_index = card_map["gv"]
    sharers = [loc for loc, idx in card_locales if idx == gv_index]
    assert sharers == ["gv"], sharers

    # Determinism: two fresh runs produce byte-identical files equal to checkout.
    files = ["number_plural_data.rs", "number_plural_data_cardinal.rs", "number_plural_data_ordinal.rs"]
    with tempfile.TemporaryDirectory() as tmp_a, tempfile.TemporaryDirectory() as tmp_b:
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "extract_plurals.py")
        for tmp in (tmp_a, tmp_b):
            proc = subprocess.run(
                [sys.executable, "-I", script, "--zip", zip_path, "--out", tmp],
                capture_output=True,
                text=True,
            )
            assert proc.returncode == 0, proc.stderr
        for name in files:
            a = open(os.path.join(tmp_a, name), "rb").read()
            b = open(os.path.join(tmp_b, name), "rb").read()
            assert a == b, "non-deterministic output: %s" % name
            ours = open(os.path.join(data_dir, name), "rb").read()
            assert ours == a, "checked-in file differs from fresh extraction: %s" % name
    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
