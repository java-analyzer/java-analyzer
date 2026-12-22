use hir::{DefDatabase, FileId, ReferenceAccess};
use syntax::TextRange;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReferenceLocation {
    pub file_id: FileId,
    pub range: TextRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HighlightKind {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentHighlight {
    pub range: TextRange,
    pub kind: HighlightKind,
}

#[must_use]
pub fn find_references(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
    include_declaration: bool,
) -> Vec<ReferenceLocation> {
    hir::find_references(db, file_id, offset, include_declaration)
        .into_iter()
        .map(|m| ReferenceLocation {
            file_id: m.file_id,
            range: m.range,
        })
        .collect()
}

#[must_use]
pub fn document_highlights(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Vec<DocumentHighlight> {
    hir::document_highlights(db, file_id, offset)
        .into_iter()
        .map(|m| DocumentHighlight {
            range: m.range,
            kind: match m.access {
                ReferenceAccess::Declaration | ReferenceAccess::Write => HighlightKind::Write,
                ReferenceAccess::Read => HighlightKind::Read,
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use hir::test_fixture::{cursor, db_with, db_with_files, slice};

    use super::*;

    #[test]
    fn find_references_across_files_and_include_declaration_toggle() {
        let model = "\
package com.example;
public class Box {
    public int value;
    public int get() { return value; }
}
";
        let app = "\
package com.app;
import com.example.Box;
class App {
    void run(Box b) {
        b.value = 42;
        int x = b.value + b.get();
    }
}
";
        let db = db_with_files(&[(1, model), (2, app)]);

        let with_decl = find_references(&db, FileId(1), cursor(model, "public int "), true);
        assert_eq!(with_decl.len(), 4);
        assert_eq!(with_decl[0].file_id, FileId(1));
        assert_eq!(slice(model, with_decl[0].range), "value");
        assert_eq!(slice(model, with_decl[1].range), "value");
        assert_eq!(with_decl[2].file_id, FileId(2));
        assert_eq!(slice(app, with_decl[2].range), "value");

        let without_decl = find_references(&db, FileId(1), cursor(model, "public int "), false);
        assert_eq!(without_decl.len(), 3);
        assert_eq!(without_decl, with_decl[1..]);
    }

    #[test]
    fn document_highlights_classifies_read_and_write() {
        let src = "\
class Counter {
    private int count;
    void step(int delta) {
        count = 1;
        this.count += delta;
        count++;
        int cur = count;
    }
}
";
        let (db, fid) = db_with(src);
        let highlights = document_highlights(&db, fid, cursor(src, "private int "));
        assert_eq!(highlights.len(), 5);
        assert_eq!(
            highlights
                .iter()
                .map(|h| (slice(src, h.range), h.kind))
                .collect::<Vec<_>>(),
            vec![
                ("count", HighlightKind::Write), // declaration
                ("count", HighlightKind::Write), // count = 1
                ("count", HighlightKind::Write), // this.count += delta
                ("count", HighlightKind::Write), // count++
                ("count", HighlightKind::Read),  // int cur = count
            ]
        );
    }
}
