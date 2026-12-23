//! @trace REQ-BAOJS-008 unit tests for the Source Text Module Record digest
//! (ECMA-262 2022 §16.2.1.6.1 ParseModule and §16.2.1.6.3 ResolveExport).

use super::record::{
    ExportEntry, ImportEntry, ModuleRequest, ModuleStatus, ResolvedBinding, SourceTextModuleRecord,
    digest_module, resolve_export_local,
};
use crate::parser::parse_module;

fn record_of(source: &str) -> SourceTextModuleRecord {
    let module = parse_module(source).expect("test module must parse");
    SourceTextModuleRecord::new(module)
}

fn requests(record: &SourceTextModuleRecord) -> Vec<&str> {
    record
        .requested_modules
        .iter()
        .map(ModuleRequest::as_str)
        .collect()
}

#[test]
fn default_and_named_imports_digest_into_import_entries() {
    let record = record_of("import v, { x, y as z } from \"mod\";");
    assert_eq!(requests(&record), vec!["mod"]);
    assert_eq!(
        record.import_entries,
        vec![
            ImportEntry {
                module_request: ModuleRequest("mod".to_owned()),
                import_name: "default".to_owned(),
                local_name: "v".to_owned(),
            },
            ImportEntry {
                module_request: ModuleRequest("mod".to_owned()),
                import_name: "x".to_owned(),
                local_name: "x".to_owned(),
            },
            ImportEntry {
                module_request: ModuleRequest("mod".to_owned()),
                import_name: "y".to_owned(),
                local_name: "z".to_owned(),
            },
        ]
    );
}

#[test]
fn namespace_import_uses_star_import_name() {
    let record = record_of("import * as ns from \"mod\";");
    assert_eq!(record.import_entries.len(), 1);
    let entry = &record.import_entries[0];
    assert_eq!(entry.import_name, ImportEntry::NAMESPACE_IMPORT_NAME);
    assert_eq!(entry.local_name, "ns");
    assert!(entry.is_namespace());
}

#[test]
fn side_effect_import_creates_no_import_entry() {
    let record = record_of("import \"mod\";");
    assert_eq!(requests(&record), vec!["mod"]);
    assert!(record.import_entries.is_empty());
}

#[test]
fn string_import_name_is_recorded() {
    let record = record_of("import { \"a b\" as ab } from \"mod\";");
    assert_eq!(
        record.import_entries[0].import_name,
        "a b".to_owned(),
        "string module export names carry their string value"
    );
    assert_eq!(record.import_entries[0].local_name, "ab".to_owned());
}

#[test]
fn declaration_exports_become_local_export_entries() {
    let record = record_of("export const a = 1; export function f() {} export class C {}");
    let export_names: Vec<&str> = record
        .local_export_entries
        .iter()
        .map(|entry| entry.export_name.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(export_names, vec!["a", "f", "C"]);
    for entry in &record.local_export_entries {
        assert_eq!(entry.module_request, None);
        assert_eq!(entry.import_name, None);
    }
}

#[test]
fn default_expression_export_uses_synthetic_local_name() {
    let record = record_of("export default 42;");
    assert_eq!(
        record.local_export_entries,
        vec![ExportEntry {
            export_name: Some("default".to_owned()),
            module_request: None,
            import_name: None,
            local_name: Some("*default*".to_owned()),
        }]
    );
}

#[test]
fn default_function_export_keeps_its_name() {
    let record = record_of("export default function f() {}");
    assert_eq!(
        record.local_export_entries[0].local_name.as_deref(),
        Some("f")
    );
    assert_eq!(
        record.local_export_entries[0].export_name.as_deref(),
        Some("default")
    );
}

#[test]
fn re_export_from_module_is_indirect() {
    let record = record_of("export { x, y as z } from \"mod\";");
    assert_eq!(requests(&record), vec!["mod"]);
    assert!(record.local_export_entries.is_empty());
    assert_eq!(
        record.indirect_export_entries,
        vec![
            ExportEntry {
                export_name: Some("x".to_owned()),
                module_request: Some(ModuleRequest("mod".to_owned())),
                import_name: Some("x".to_owned()),
                local_name: None,
            },
            ExportEntry {
                export_name: Some("z".to_owned()),
                module_request: Some(ModuleRequest("mod".to_owned())),
                import_name: Some("y".to_owned()),
                local_name: None,
            },
        ]
    );
}

#[test]
fn star_export_goes_to_star_entries() {
    let record = record_of("export * from \"mod\";");
    assert_eq!(record.star_export_entries.len(), 1);
    let entry = &record.star_export_entries[0];
    assert_eq!(entry.export_name, None);
    assert_eq!(entry.import_name.as_deref(), Some("*"));
    assert!(entry.is_star_export());
    assert!(record.indirect_export_entries.is_empty());
}

#[test]
fn star_as_namespace_export_is_indirect_not_star() {
    let record = record_of("export * as ns from \"mod\";");
    assert!(record.star_export_entries.is_empty());
    assert_eq!(
        record.indirect_export_entries,
        vec![ExportEntry {
            export_name: Some("ns".to_owned()),
            module_request: Some(ModuleRequest("mod".to_owned())),
            import_name: Some("*".to_owned()),
            local_name: None,
        }]
    );
}

#[test]
fn local_named_export_of_imported_binding_becomes_indirect() {
    let record = record_of("import { x } from \"mod\"; export { x as y };");
    assert!(record.local_export_entries.is_empty());
    assert_eq!(
        record.indirect_export_entries,
        vec![ExportEntry {
            export_name: Some("y".to_owned()),
            module_request: Some(ModuleRequest("mod".to_owned())),
            import_name: Some("x".to_owned()),
            local_name: None,
        }]
    );
}

#[test]
fn local_named_export_of_imported_namespace_stays_local() {
    let record = record_of("import * as ns from \"mod\"; export { ns };");
    assert_eq!(record.local_export_entries.len(), 1);
    assert_eq!(
        record.local_export_entries[0].local_name.as_deref(),
        Some("ns")
    );
    assert!(record.indirect_export_entries.is_empty());
}

#[test]
fn requested_modules_are_deduplicated_in_source_order() {
    let record = record_of("import \"a\"; import { x } from \"b\"; export * from \"a\";");
    assert_eq!(requests(&record), vec!["a", "b"]);
}

#[test]
fn top_level_await_sets_has_tla() {
    let record = record_of("await 1;");
    assert!(record.has_tla);
    let plain = record_of("let x = 1;");
    assert!(!plain.has_tla);
}

#[test]
fn resolve_export_local_finds_local_indirect_and_missing() {
    let record = record_of("const a = 1; export { a }; export { b as c } from \"m\";");
    assert_eq!(
        resolve_export_local(&record, "a"),
        ResolvedBinding::Binding("a".to_owned())
    );
    assert_eq!(
        resolve_export_local(&record, "c"),
        ResolvedBinding::Binding("b".to_owned())
    );
    assert_eq!(
        resolve_export_local(&record, "missing"),
        ResolvedBinding::NotFound
    );
}

#[test]
fn exported_names_deduplicate_local_and_indirect() {
    let record = record_of("export const a = 1; export { b as c } from \"m\";");
    assert_eq!(record.local_exported_names(), vec!["a", "c"]);
}

#[test]
fn digest_reports_unlinked_status_and_tla_off_by_default() {
    let record = record_of("");
    assert_eq!(record.status, ModuleStatus::Unlinked);
    assert!(!record.has_tla);
    assert!(record.requested_modules.is_empty());
}

#[test]
fn export_all_specifier_string_names_round_trip() {
    let record = record_of("let a = 1; export { a as \"x y\" };");
    assert_eq!(
        record.local_export_entries[0].export_name.as_deref(),
        Some("x y")
    );
}

#[test]
fn digest_module_returns_raw_export_entries_for_reexport_and_star() {
    let module = parse_module("export * from \"s\"; export { q } from \"t\";")
        .expect("test module must parse");
    let digest = digest_module(&module);
    assert_eq!(digest.star_export_entries.len(), 1);
    assert_eq!(digest.indirect_export_entries.len(), 1);
    assert_eq!(digest.requested_modules.len(), 2);
}
