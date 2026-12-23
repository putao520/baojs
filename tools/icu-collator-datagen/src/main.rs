//! Export the ICU4X 2.4 search collation tailoring blob consumed by baojs
//! `Intl.Collator` (`usage: "search"`).
//!
//! Inputs are explicit local paths to the official ICU4X source data:
//! - CLDR 49.0.0 JSON full release (directory or zip)
//! - icuexportdata release-79.1rc (directory or zip)
//!
//! Output is a postcard blob (`BlobExporter`) loadable at runtime through
//! `icu_provider_blob::BlobDataProvider`. ICU4X datagen excludes `search*`
//! collations by default; `with_additional_collations(["search*"])` re-enables
//! them explicitly.
//!
//! @trace REQ-BAOJS-026 @trace PRD-REQ-BAOJS-017
use icu_provider_export::blob_exporter::BlobExporter;
use icu_provider_export::prelude::*;
use icu_provider_source::SourceDataProvider;
use std::fs::File;
use std::path::PathBuf;

const USAGE: &str = "usage: icu-collator-datagen --cldr <cldr-json-dir-or-zip> \
                     --icuexport <icuexportdata-dir-or-zip> --output <blob-path>";

struct Config {
    cldr: PathBuf,
    icuexport: PathBuf,
    output: PathBuf,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Config, String> {
    let mut cldr: Option<PathBuf> = None;
    let mut icuexport: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let slot = match arg.as_str() {
            "--cldr" => &mut cldr,
            "--icuexport" => &mut icuexport,
            "--output" => &mut output,
            other => return Err(format!("unknown argument `{other}`")),
        };
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value for `{arg}`"))?;
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(format!("duplicate argument `{arg}`"));
        }
    }
    Ok(Config {
        cldr: cldr.ok_or_else(|| "missing `--cldr`".to_owned())?,
        icuexport: icuexport.ok_or_else(|| "missing `--icuexport`".to_owned())?,
        output: output.ok_or_else(|| "missing `--output`".to_owned())?,
    })
}

fn main() {
    let config = match parse_args(std::env::args().skip(1)) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("error: {message}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(message) = run(&config) {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

fn run(config: &Config) -> Result<(), String> {
    let provider = SourceDataProvider::new_custom()
        .with_cldr(&config.cldr)
        .map_err(|e| {
            format!(
                "failed to open CLDR source `{}`: {e}",
                config.cldr.display()
            )
        })?
        .with_icuexport(&config.icuexport)
        .map_err(|e| {
            format!(
                "failed to open icuexport source `{}`: {e}",
                config.icuexport.display()
            )
        })?;
    let fallbacker = LocaleFallbacker::try_new_unstable(&provider)
        .map_err(|e| format!("failed to build source locale fallbacker: {e}"))?;
    if let Some(parent) = config.output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    let sink = File::create(&config.output)
        .map_err(|e| format!("failed to create `{}`: {e}", config.output.display()))?;

    ExportDriver::new(
        [DataLocaleFamily::FULL],
        DeduplicationStrategy::None.into(),
        fallbacker,
    )
    .with_markers([
        icu::collator::provider::CollationRootV1::INFO,
        icu::collator::provider::CollationTailoringV1::INFO,
        icu::collator::provider::CollationDiacriticsV1::INFO,
        icu::collator::provider::CollationJamoV1::INFO,
        icu::collator::provider::CollationReorderingV1::INFO,
        icu::collator::provider::CollationMetadataV1::INFO,
        icu::collator::provider::CollationSpecialPrimariesV1::INFO,
        icu::normalizer::provider::NormalizerNfdDataV1::INFO,
        icu::normalizer::provider::NormalizerNfdTablesV1::INFO,
        icu::locale::fallback::provider::LocaleLikelySubtagsLanguageV1::INFO,
        icu::locale::fallback::provider::LocaleParentsV1::INFO,
    ])
    // ICU4X datagen excludes collations whose attribute starts with "search"
    // by default (CollationType::Search / Searchjl). Export them explicitly.
    .with_additional_collations(["search*".to_owned()])
    .export(&provider, BlobExporter::new_with_sink(Box::new(sink)))
    .map_err(|e| format!("export failed: {e}"))?;
    Ok(())
}
