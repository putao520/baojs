# CLDR display-name extractor (REQ-BAOJS-007)

Generates `crates/interpreter/src/intl/displaynames_data*.rs` from the CLDR 49.0.0
JSON release zip (currency, calendar, dateTimeField). ICU4X 2.4 only ships
language/region/script/variant; these three types are sourced from CLDR JSON.

## Data source

- Zip: `cldr-49.0.0-json-full.zip` from
  https://github.com/unicode-org/cldr-json/releases/tag/49.0.0
- License: Unicode License V3 (see the `LICENSE` entry inside the zip).
- The zip is read in place; nothing is extracted and no archive member is executed.

## Usage

```sh
python3 -I tools/cldr-extract/extract.py \
    --zip /tmp/baojs-cldr-dl/cldr-49.0.0-json-full.zip \
    --out crates/interpreter/src/intl
```

Optional: `--date YYYY-MM-DD` overrides the generation date (default: the
archive's own timestamp, for deterministic output).

Re-run is byte-identical for the same input archive and arguments. Verify with:

```sh
python3 -I tools/cldr-extract/verify.py --zip <zip> --data crates/interpreter/src/intl
rustfmt --edition 2024 --check crates/interpreter/src/intl/displaynames_data*.rs
```

## Extraction rules

- currency: `cldr-numbers-full/main/<locale>/currencies.json`,
  path `main.<locale>.numbers.currencies.<CODE>.displayName`. Only entries
  with a (non-empty) `displayName` are kept; ISO-4217 3-letter codes.
- calendar: `cldr-localenames-full/main/<locale>/localeDisplayNames.json`,
  path `...types.calendar.<id>` (only string values; the `_core` object
  is excluded). CLDR keys `gregorian` -> `gregory` and
  `ethiopic-amete-alem` -> `ethioaa` (plus its alias), per the CLDR
  bcp47/calendar.json alias table. `iso8601-alt-variant` is excluded.
- dateTimeField: `cldr-dates-full/main/<locale>/dateFields.json`,
  path `...dates.fields.<field>.displayName`, mapped to the ECMA-402 Table 19
  code set (era, year, quarter, month, weekOfYear, weekday, day, dayPeriod,
  hour, minute, second, timeZoneName). CLDR `week`/`dayperiod`/`zone` map to
  `weekOfYear`/`dayPeriod`/`timeZoneName`. The remaining CLDR base fields
  (dayOfYear, weekOfMonth, weekdayOfMonth, fri..wed) carry no ECMA-402 code
  and are not emitted.

## Output

- `crates/interpreter/src/intl/displaynames_data.rs` plus
  `displaynames_data_currency_00.rs` ... chunk files. The main file builds a
  single `pub static TABLES: &[DisplayNameRow]` via a const fn over the chunk
  constants, so the chunk files are not separate modules.
- `locale` is the CLDR locale directory name (already in ICU4X-canonical
  BCP-47 casing: language lower, script Title, region upper). Locale
  fallback resolution is owned by [`crate::intl::displaynames`] (`of()` tries
  the requested locale, then the language tag, then `en`).
- Data license: Unicode License V3. The copyright and permission notice
  accompanies every generated file header.

## Range infix data (`extract_ranges.py` / `verify_ranges.py`)

Generates `crates/interpreter/src/intl/number_range_data.rs` from all 657
CLDR 49 `cldr-numbers-full/main/<locale>/numbers.json` `miscPatterns` range
entries. Every CLDR 49 range pattern is `{0}<infix>{1}` (no prefix/suffix)
and every non-latn `miscPatterns-numberSystem-*` range equals the locale's
latn value; the generator fails closed if those invariants change.

```sh
python3 -I tools/cldr-extract/extract_ranges.py --zip <zip> --out crates/interpreter/src/intl
python3 -I tools/cldr-extract/verify_ranges.py --zip <zip> --data crates/interpreter/src/intl
```

## Special-number symbol data (`extract_symbols.py` / `verify_symbols.py`)

Generates `crates/interpreter/src/intl/number_symbol_data.rs` from every
CLDR 49 `symbols-numberSystem-<ns>` block (657 locales, 778 blocks) with the
real `nan` / `infinity` strings. `crate::intl::number` resolves locales
through the ICU4X fallback chain (`zh-TW` -> `zh-Hant` -> `非數值`) and falls
back to each locale's `latn` block when a requested numbering system has no
explicit symbols block.

```sh
python3 -I tools/cldr-extract/extract_symbols.py --zip <zip> --out crates/interpreter/src/intl
python3 -I tools/cldr-extract/verify_symbols.py --zip <zip> --data crates/interpreter/src/intl
```

## Plural rule data (`extract_plurals.py` / `verify_plurals.py`)

Generates `crates/interpreter/src/intl/number_plural_data*.rs` from CLDR 49
`cldr-core/supplemental/plurals.json` and `ordinals.json`: 225 cardinal
locales / 39 unique rule sets and 109 ordinal locales / 28 unique rule sets.
It supplies the complete CLDR locale coverage (including `gv`, which ICU4X
2.4's baked `plurals_cardinal_v1` payload omits and falls back to `und`).

```sh
python3 -I tools/cldr-extract/extract_plurals.py --zip <zip> --out crates/interpreter/src/intl
python3 -I tools/cldr-extract/verify_plurals.py --zip <zip> --data crates/interpreter/src/intl
```

## Number separator data (`extract_separators.py` / `verify_separators.py`)

Generates `crates/interpreter/src/intl/number_separator_data.rs` from the
CLDR 49 `numbers.json` `symbols-numberSystem-<ns>` decimal/group symbols for
all 657 locale directories (1,353 rows: only rows whose decimal/group pair
differs from the locale's `latn` pair are stored; `arab`/`arabext` carry the
root `٫`/`٬` pair, plus the locale-specific rows listed in the verifier).
`crate::intl::number::number_separators_for_data_locale` walks the ICU4X
fallback chain over this table and restores the CLDR 49 pair on
`Intl.NumberFormat` parts (`apply_numbering_system_separators`) and
`Intl.DateTimeFormat` fractional-second literals
(`datetime.rs::retype_fractional_second_decimal`).

```sh
python3 -I tools/cldr-extract/extract_separators.py --zip <zip> --out crates/interpreter/src/intl
python3 -I tools/cldr-extract/verify_separators.py --zip <zip> --data crates/interpreter/src/intl
```

## Short-date year-width data (`extract_short_year.py` / `verify_short_year.py`)

Generates `crates/interpreter/src/intl/short_year_data.rs` from every CLDR 49
`cldr-dates-full/main/<locale>/ca-gregorian.json`
`dates.calendars.gregorian.dateFormats.short` year token width: 215 locales
use `yy` (two-digit year; e.g. `en`, `de`, `pt-PT`), 442 use `y` (four-digit;
e.g. `fr`, `zh`, `en-GB`). Both classes are stored as explicit sorted tables
(`SHORT_YEAR_TWO_DIGIT`, `SHORT_YEAR_FOUR_DIGIT`) so the ICU4X fallback chain
stops at the first explicit row (`en-GB` must not inherit `en`'s `yy`).
`crate::intl::datetime::retype_short_year_parts` rewrites the ICU4X
`YearStyle::NoEra` year part for `dateStyle: "short"` Gregorian formats to the
two-digit width.

```sh
python3 -I tools/cldr-extract/extract_short_year.py --zip <zip> --out crates/interpreter/src/intl
python3 -I tools/cldr-extract/verify_short_year.py --zip <zip> --data crates/interpreter/src/intl
```

All generators derive the generation date from the archive timestamp and
produce byte-identical output for the same zip/arguments. The CLDR 49 archive
used for generation is
`cldr-49.0.0-json-full.zip` (sha256
`3b1f5d684d29c541d3acf91fe834b3fe36ae0f34775e3ee50e93558bf14ca174`,
76,248,823 bytes).