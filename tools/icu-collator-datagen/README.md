# ICU collator datagen (REQ-BAOJS-026 / PRD-REQ-BAOJS-017)

Exports the ICU4X 2.4 search collation tailoring data into a single postcard
blob consumed by baojs `Intl.Collator` (`usage: "search"`). ICU4X compiled
data (`icu_collator_data`) does not include search collations
(`icu_collator-2.4.1/src/options.rs` "ECMA-402 Usage": "ICU4X data does not
include search collations by default"); this tool runs the official ICU4X
datagen chain to produce them from the official source data and the runtime
loads the blob through `icu_provider_blob` + `icu_provider_adapters` locale
fallback.

The tool is a standalone crate (its `Cargo.toml` carries an empty `[workspace]`
table), so its large build-time dependency tree never enters the main baojs
`Cargo.lock`.

## Input data (official tags)

| Source | Tag | URL | Notes |
|---|---|---|---|
| CLDR JSON full | `49.0.0` | https://github.com/unicode-org/cldr-json/releases/download/49.0.0/cldr-49.0.0-json-full.zip | `SourceDataProvider::TESTED_CLDR_TAG = "49.0.0"` |
| ICU4X icuexportdata | `release-79.1rc` | https://github.com/unicode-org/icu/releases/download/release-79.1rc/icu4x-icuexportdata-79.1rc.zip | `SourceDataProvider::TESTED_ICUEXPORT_TAG = "release-79.1rc"`; 4,865,183 B, sha256 `ba95a2b748772a4984bcead9bc556f834448ef46e375c4163f27929d8c2d98c9` |

Both sources are licensed under the Unicode License V3 (see the `LICENSE`
entries inside the archives). The icuexport archive carries `collation/`
(`implicithan/` + `unihan/`), `norm/` and `segmenter/` TOML/JSON data; the
search tailorings are the `*_search_*` / `ko_searchjl_*` files (21 locales plus
`root`). CLDR JSON itself does not contain collation tailorings.

`--cldr` and `--icuexport` accept either an unpacked directory or the release
zip file; nothing is extracted by the tool.

## Tool dependency pins (ICU4X 2.4.0 line)

- `icu = "=2.4.0"` with `datagen` feature (for the `DataMarker::INFO`
  constants passed to `ExportDriver::with_markers`)
- `icu_provider_export = "=2.4.0"` with `blob_exporter` feature (default
  features off: no rayon, no fs/baked exporters)
- `icu_provider_source = "=2.4.0"` with default features off (no `networking`
  / `ureq`; inputs are always local paths)
- `filetime = "=0.2.29"` — transitive dependency of `tar` (used by
  `icu_provider_source` to read the local source archives). `filetime` 0.2.30
  uses the unstable `fs_set_times` library feature (`E0658` at
  `filetime-0.2.30/src/lib.rs:278/323`), which the workspace toolchain
  nightly-2026-07-20 does not support; 0.2.29 is the version already used and
  compiled in the main bao `Cargo.lock`.

## Exact command

Run from the baojs repository root:

```sh
mkdir -p crates/interpreter/data
cargo run --manifest-path tools/icu-collator-datagen/Cargo.toml -- \
    --cldr /tmp/baojs-cldr-dl/cldr-49.0.0-json-full.zip \
    --icuexport /tmp/baojs-cldr-dl/icu4x-icuexportdata-79.1rc.zip \
    --output crates/interpreter/data/collator_search.blob
```

Missing/unknown arguments exit non-zero (code 2) and print the usage line; a
source/export failure exits non-zero (code 1).

The tool creates the output's parent directory if needed. First run generates
`tools/icu-collator-datagen/Cargo.lock` (the main workspace `Cargo.lock` is not
touched).

## Exported markers (11)

Collator data (7, `icu::collator::provider`):

- `CollationRootV1`
- `CollationTailoringV1`
- `CollationDiacriticsV1`
- `CollationJamoV1`
- `CollationReorderingV1`
- `CollationMetadataV1`
- `CollationSpecialPrimariesV1`

NFD normalizer data required by `Collator::try_new_unstable` (2,
`icu::normalizer::provider`):

- `NormalizerNfdDataV1`
- `NormalizerNfdTablesV1`

Locale fallback markers required by
`LocaleFallbacker::try_new_with_buffer_provider` (2,
`icu::locale::fallback::provider`):

- `LocaleLikelySubtagsLanguageV1`
- `LocaleParentsV1`

## Export configuration

- Locales: `DataLocaleFamily::FULL` (every locale the source provider supports
  for the selected markers)
- Deduplication: `DeduplicationStrategy::None` (every locale entry is kept in
  the blob; no fallback-data coupling in the payload lookup table)
- `with_additional_collations(["search*"])`: re-enables the search collation
  tables that ICU4X datagen excludes by default (`search`, `searchjl`, ...)
- Exporter: `BlobExporter` (ICU4X v3 postcard blob, `postcard` 1.x; runtime
  `BlobDataProvider::try_new_from_static_blob`)

## Output

- `crates/interpreter/data/collator_search.blob`
- Consumed at compile time by
  `crates/interpreter/src/intl/collator.rs`:
  `include_bytes!("../../data/collator_search.blob")`, loaded once per thread
  into `BlobDataProvider` + `LocaleFallbackProvider`, and used by
  `Collator::try_new_with_buffer_provider` with
  `CollatorPreferences.collation_type = Some(CollationType::Search)`.

## Replay steps

1. Download the two archives above (tag/path may differ; pass them via
   `--cldr` / `--icuexport`). Verify the icuexport sha256 against the table.
2. Run the exact command above.
3. Confirm the blob is non-empty and commit `crates/interpreter/data/collator_search.blob`.
4. Run the INTL-SEMANTIC tests that pin search behavior
   (`intl_semantic_collator_search_usage_de` in
   `crates/interpreter/src/intl/tests.rs` and
   `collator_search_usage_uses_search_collation` in
   `crates/harness/tests/intl_semantics.rs`): German `de` sort orders
   `["Ä", "AE"]` while search orders `["AE", "Ä"]`.

Re-running with the same inputs regenerates an equivalent blob; byte identity
across runs is not guaranteed by the exporter (locale table ordering), and is
not required by the runtime loader.
