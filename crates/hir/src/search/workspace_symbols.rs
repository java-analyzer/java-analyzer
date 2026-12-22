use std::sync::Arc;

use rustc_hash::FxHashMap;
use smol_str::SmolStr;

use crate::{
    DefDatabase, FileId, ResolvedSymbolKind,
    completion::{MatchScore, match_identifier},
    item_tree::{AstIdMap, FileItemTree},
};

use super::WorkspaceSymbolMatch;

/// Searches workspace types and members matching `query`, sorted by `(score DESC, name ASC,
/// container_name ASC)` and truncated to `limit`.
#[must_use]
pub fn workspace_symbols(
    db: &dyn DefDatabase,
    query: &str,
    limit: usize,
) -> Vec<WorkspaceSymbolMatch> {
    if limit == 0 {
        return Vec::new();
    }

    let query = query.trim();
    let index = db.workspace_index();
    let mut cache: FxHashMap<FileId, (Arc<FileItemTree>, Arc<AstIdMap>)> = FxHashMap::default();
    let mut results = Vec::new();

    for &(file_id, type_id) in index.types_by_fqn.values() {
        db.unwind_if_revision_cancelled();
        let (tree, ast_map) = cache
            .entry(file_id)
            .or_insert_with(|| (db.file_item_tree(file_id), db.ast_id_map(file_id)));

        let ty = &tree.types[type_id];
        let container_name = ty
            .enclosing_type
            .clone()
            .unwrap_or_else(|| tree.package.clone().unwrap_or_default());

        if query.is_empty() {
            let range = ast_map.range(ty.ast_id);
            results.push(WorkspaceSymbolMatch {
                name: ty.name.clone(),
                container_name,
                kind: ty.kind.into(),
                file_id,
                full_range: range.full_range,
                focus_range: range.selection_range,
                score: 0,
            });
            continue;
        }

        if let Some(score) =
            score_symbol(query, ty.name.as_str(), &container_name, &ty.qualified_name)
        {
            let range = ast_map.range(ty.ast_id);
            results.push(WorkspaceSymbolMatch {
                name: ty.name.clone(),
                container_name,
                kind: ty.kind.into(),
                file_id,
                full_range: range.full_range,
                focus_range: range.selection_range,
                score,
            });
        }

        for &member_id in &ty.members {
            let m = &tree.members[member_id];
            let m_container = m
                .owner_type
                .clone()
                .unwrap_or_else(|| ty.qualified_name.clone());
            let m_qname = if m_container.is_empty() {
                m.name.to_string()
            } else {
                format!("{m_container}.{}", m.name)
            };
            if let Some(score) = score_symbol(query, m.name.as_str(), &m_container, &m_qname) {
                let range = ast_map.range(m.ast_id);
                results.push(WorkspaceSymbolMatch {
                    name: m.name.clone(),
                    container_name: m_container,
                    kind: m.kind.into(),
                    file_id,
                    full_range: range.full_range,
                    focus_range: range.selection_range,
                    score,
                });
            }
        }
    }

    if !query.is_empty() {
        for &file_id in db.workspace_files().iter() {
            db.unwind_if_revision_cancelled();
            let (tree, ast_map) = cache
                .entry(file_id)
                .or_insert_with(|| (db.file_item_tree(file_id), db.ast_id_map(file_id)));
            if tree.top_level_members.is_empty() {
                continue;
            }
            let pkg = tree.package.clone().unwrap_or_default();
            for &member_id in &tree.top_level_members {
                let m = &tree.members[member_id];
                let m_qname = if pkg.is_empty() {
                    m.name.to_string()
                } else {
                    format!("{pkg}.{}", m.name)
                };
                if let Some(score) = score_symbol(query, m.name.as_str(), &pkg, &m_qname) {
                    let range = ast_map.range(m.ast_id);
                    results.push(WorkspaceSymbolMatch {
                        name: m.name.clone(),
                        container_name: pkg.clone(),
                        kind: ResolvedSymbolKind::from(m.kind),
                        file_id,
                        full_range: range.full_range,
                        focus_range: range.selection_range,
                        score,
                    });
                }
            }
        }
    }

    results.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.container_name.cmp(&b.container_name))
            .then_with(|| a.file_id.cmp(&b.file_id))
            .then_with(|| a.focus_range.start().cmp(&b.focus_range.start()))
    });
    results.truncate(limit);
    results
}

fn score_symbol(
    query: &str,
    name: &str,
    container_name: &str,
    qualified_name: &str,
) -> Option<i32> {
    if let Some(tier) = match_identifier(query, name) {
        return Some(match tier {
            MatchScore::ExactPrefix if name == query => 400,
            MatchScore::ExactPrefix => 300,
            MatchScore::CaseInsensitivePrefix if name.eq_ignore_ascii_case(query) => 350,
            MatchScore::CaseInsensitivePrefix => 200,
            MatchScore::CamelCaseHump => 100,
        });
    }

    if let Some((q_container, q_member)) = query.rsplit_once('.') {
        if qualified_name.starts_with(query) {
            return Some(250);
        }
        if qualified_name
            .to_ascii_lowercase()
            .starts_with(&query.to_ascii_lowercase())
        {
            return Some(180);
        }
        if container_matches(q_container, container_name) {
            if q_member.is_empty() {
                return Some(120);
            }
            if let Some(tier) = match_identifier(q_member, name) {
                return Some(match tier {
                    MatchScore::ExactPrefix if name == q_member => 170,
                    MatchScore::ExactPrefix => 160,
                    MatchScore::CaseInsensitivePrefix => 140,
                    MatchScore::CamelCaseHump => 110,
                });
            }
        }
    }

    None
}

fn container_matches(q_container: &str, container_name: &str) -> bool {
    if q_container.is_empty() {
        return true;
    }
    if container_name.eq_ignore_ascii_case(q_container) {
        return true;
    }
    let suffix = format!(".{q_container}");
    container_name.len() > suffix.len()
        && container_name
            .get(container_name.len() - suffix.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(&suffix))
}

#[allow(dead_code)]
fn _assert_smol_str(_: SmolStr) {}
