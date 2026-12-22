use hir::{DefDatabase, FileId, ResolvedSymbolKind, SmolStr};
use syntax::TextRange;

use crate::SymbolKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbol {
    pub name: SmolStr,
    pub container_name: String,
    pub kind: SymbolKind,
    pub file_id: FileId,
    pub full_range: TextRange,
    pub focus_range: TextRange,
}

#[must_use]
pub fn workspace_symbols(
    db: &dyn DefDatabase,
    query: &str,
    limit: usize,
) -> Vec<WorkspaceSymbol> {
    hir::workspace_symbols(db, query, limit)
        .into_iter()
        .map(|m| WorkspaceSymbol {
            name: m.name,
            container_name: m.container_name,
            kind: map_symbol_kind(m.kind),
            file_id: m.file_id,
            full_range: m.full_range,
            focus_range: m.focus_range,
        })
        .collect()
}

fn map_symbol_kind(kind: ResolvedSymbolKind) -> SymbolKind {
    match kind {
        ResolvedSymbolKind::Class => SymbolKind::Class,
        ResolvedSymbolKind::Interface => SymbolKind::Interface,
        ResolvedSymbolKind::Enum => SymbolKind::Enum,
        ResolvedSymbolKind::Record => SymbolKind::Record,
        ResolvedSymbolKind::Annotation => SymbolKind::Annotation,
        ResolvedSymbolKind::Method => SymbolKind::Method,
        ResolvedSymbolKind::Constructor => SymbolKind::Constructor,
        ResolvedSymbolKind::EnumConstant => SymbolKind::EnumConstant,
        ResolvedSymbolKind::Field
        | ResolvedSymbolKind::RecordComponent
        | ResolvedSymbolKind::LocalVar
        | ResolvedSymbolKind::Param
        | ResolvedSymbolKind::LambdaParam
        | ResolvedSymbolKind::ForEachVar
        | ResolvedSymbolKind::CatchParam
        | ResolvedSymbolKind::ResourceVar
        | ResolvedSymbolKind::PatternVar
        | ResolvedSymbolKind::TypeParam
        | ResolvedSymbolKind::Package => SymbolKind::Field,
    }
}

#[cfg(test)]
mod tests {
    use hir::test_fixture::db_with_files;

    use super::*;

    #[test]
    fn workspace_symbols_maps_kinds_and_respects_query_and_limit() {
        let f1 = "\
package com.example;
public class HashMap {
    int size;
    public HashMap() {}
    public void putAll() {}
}
enum Color { RED }
record Point(int x) {}
interface Service {}
@interface Marker {}
";
        let db = db_with_files(&[(1, f1)]);

        let camel = workspace_symbols(&db, "HM", 50);
        assert_eq!(camel.len(), 2);
        assert_eq!(camel[0].name, "HashMap");
        assert_eq!(camel[0].container_name, "com.example");
        assert_eq!(camel[0].kind, SymbolKind::Class);
        assert_eq!(camel[1].name, "HashMap");
        assert_eq!(camel[1].container_name, "com.example.HashMap");
        assert_eq!(camel[1].kind, SymbolKind::Constructor);

        let method = workspace_symbols(&db, "HashMap.putAll", 50);
        assert_eq!(method.len(), 1);
        assert_eq!(method[0].kind, SymbolKind::Method);
        assert_eq!(method[0].container_name, "com.example.HashMap");

        let enum_const = workspace_symbols(&db, "RED", 50);
        assert_eq!(enum_const.len(), 1);
        assert_eq!(enum_const[0].kind, SymbolKind::EnumConstant);

        let rec_comp = workspace_symbols(&db, "x", 50);
        assert_eq!(rec_comp.len(), 1);
        assert_eq!(rec_comp[0].kind, SymbolKind::Field);

        let iface = workspace_symbols(&db, "Service", 50);
        assert_eq!(iface[0].kind, SymbolKind::Interface);

        let anno = workspace_symbols(&db, "Marker", 50);
        assert_eq!(anno[0].kind, SymbolKind::Annotation);

        let empty_capped = workspace_symbols(&db, "", 2);
        assert_eq!(empty_capped.len(), 2);
    }
}
