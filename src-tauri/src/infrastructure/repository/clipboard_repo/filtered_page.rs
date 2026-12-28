use super::{contains_lower, SqliteClipboardRepository};
use crate::domain::models::ClipboardEntry;
use rusqlite::{params, Row};
use std::collections::{HashMap, HashSet};

pub(super) enum Filter {
    Tags,
    Files,
}

pub(super) fn text<'r>(row: &'r Row<'_>, column: usize) -> Result<&'r str, String> {
    row.get_ref(column)
        .map_err(|e| e.to_string())?
        .as_str()
        .map_err(|e| e.to_string())
}

// Repeated tag combinations are common. Only remember small arrays for this
// query; no cache invalidation or memory retention across edits is needed.
pub(super) fn tag_matcher(term: &str) -> impl FnMut(&str) -> Result<bool, String> + '_ {
    let mut seen = HashMap::new();
    move |json| {
        if json == "[]" {
            return Ok(false);
        }
        if let Some(hit) = seen.get(json) {
            return Ok(*hit);
        }
        // Escaped tag names need decoding; otherwise borrow the SQLite value.
        let hit = if json.contains('\\') {
            let tags: Vec<String> = serde_json::from_str(json).map_err(|e| e.to_string())?;
            tags.iter().any(|s| contains_lower(s, term))
        } else {
            let tags: Vec<&str> = serde_json::from_str(json).map_err(|e| e.to_string())?;
            tags.iter().any(|s| contains_lower(s, term))
        };
        if seen.len() < 128 && json.len() <= 256 {
            seen.insert(json.to_owned(), hit);
        }
        Ok(hit)
    }
}

// Descending field order is the list's stable ordering. Session indices only
// break ties for distinct transient records without an id.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Candidate {
    pinned: bool,
    order: i64,
    timestamp: i64,
    id: i64,
    session_index: Option<usize>,
}

impl SqliteClipboardRepository {
    pub(super) fn filtered_page(
        &self,
        filter: Filter,
        content_type: Option<&str>,
        limit: usize,
        offset: usize,
        session: &[ClipboardEntry],
        matches_session: impl Fn(&ClipboardEntry) -> bool,
        mut matches_row: impl FnMut(&Row<'_>) -> Result<bool, String>,
    ) -> Result<Vec<ClipboardEntry>, String> {
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        for (index, item) in session.iter().enumerate() {
            if content_type.is_some_and(|kind| kind != item.content_type)
                || !matches_session(item)
                || (item.id != 0 && !seen.insert(item.id))
            {
                continue;
            }
            pending.push(Candidate {
                pinned: item.is_pinned,
                order: if item.is_pinned { item.pinned_order } else { 0 },
                timestamp: item.timestamp,
                id: item.id,
                session_index: Some(index),
            });
        }
        // Session-only ids are negative or zero. An occasional positive id must
        // yield to the matching stored row, even when it is beyond this page.
        seen.retain(|id| *id > 0);
        let end = offset.saturating_add(limit);
        let mut candidates = Vec::new();
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let (fields, condition) = match filter {
            Filter::Tags => ("tags", "(?1 IS NULL OR content_type = ?1)"),
            // Keep the time index for ordered reads. The type/hash index would
            // force SQLite to materialize and sort every matching file first.
            Filter::Files => (
                "tags, content_type, content, source_app, note",
                "+content_type IN ('file', 'image', 'video')",
            ),
        };
        // Ignore stale pinned_order on unpinned rows. Both scans can walk
        // existing indexes in reverse, stopping as soon as the page is full.
        'scan: for (pinned, predicate, sort) in [
            (true, "is_pinned = 1", "pinned_order DESC, "),
            (false, "is_pinned <> 1", ""),
        ] {
            let sql = format!(
                "SELECT id, timestamp, pinned_order, {fields} FROM clipboard_history
                 WHERE {predicate} AND {condition} ORDER BY {sort}timestamp DESC, id DESC"
            );
            let mut stmt = tx.prepare_cached(&sql).map_err(|e| e.to_string())?;
            let mut rows = match filter {
                Filter::Tags => stmt.query(params![content_type]),
                Filter::Files => stmt.query([]),
            }
            .map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let id = row.get::<_, i64>(0).map_err(|e| e.to_string())?;
                if candidates.len() == end && !seen.contains(&id) {
                    continue;
                }
                if matches_row(row)? {
                    if seen.remove(&id) {
                        pending.retain(|item| item.id != id);
                    }
                    if candidates.len() < end {
                        candidates.push(Candidate {
                            pinned,
                            order: if pinned {
                                row.get(2).map_err(|e| e.to_string())?
                            } else {
                                0
                            },
                            timestamp: row.get(1).map_err(|e| e.to_string())?,
                            id,
                            session_index: None,
                        });
                    }
                }
                if candidates.len() == end && seen.is_empty() {
                    break 'scan;
                }
            }
        }
        if !pending.is_empty() {
            candidates.extend(pending);
            candidates.sort_unstable_by(|a, b| b.cmp(a));
        }
        let mut result = Vec::new();
        for candidate in candidates.into_iter().skip(offset).take(limit) {
            result.push(if let Some(index) = candidate.session_index {
                session[index].clone()
            } else {
                self.get_entry_by_id_with_conn(&tx, candidate.id)?
                    .ok_or_else(|| "Entry disappeared within read snapshot".to_string())?
            });
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(result)
    }
}
