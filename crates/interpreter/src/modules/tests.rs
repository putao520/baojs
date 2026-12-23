//! @trace REQ-BAOJS-008 Module runtime wiring unit tests.

#[cfg(test)]
mod module_tests {
    use crate::modules::evaluator::evaluate_module;
    use crate::modules::host::{MemoryModuleLoader, ModuleLoader};
    use crate::modules::linker::ModuleGraph;

    #[test]
    fn memory_loader_resolves_specifier() {
        let mut loader = MemoryModuleLoader::new();
        loader.insert("a".to_string(), "export let x = 1;".to_string());
        let source = loader.load(None, "a").expect("should resolve");
        assert_eq!(source.key, "a");
        assert!(source.source.contains("export"));
    }

    #[test]
    fn link_and_evaluate_single_module() {
        let mut loader = MemoryModuleLoader::new();
        loader.insert("main".to_string(), "let x = 1;".to_string());
        let mut graph = ModuleGraph::new(Box::new(loader));
        let id = graph
            .resolve_imported_module(None, "main")
            .expect("resolve");
        graph.link(id).expect("link");
        let result = evaluate_module(&mut graph, id).expect("evaluate");
        assert!(!result.has_tla);
    }

    #[test]
    fn cyclic_modules_link_without_error() {
        let mut loader = MemoryModuleLoader::new();
        loader.insert(
            "a".to_string(),
            "import { b } from 'b'; export let a = 1;".to_string(),
        );
        loader.insert(
            "b".to_string(),
            "import { a } from 'a'; export let b = 2;".to_string(),
        );
        let mut graph = ModuleGraph::new(Box::new(loader));
        let a_id = graph.resolve_imported_module(None, "a").expect("resolve a");
        graph.link(a_id).expect("link cycle");
        let _ = evaluate_module(&mut graph, a_id);
    }
}
