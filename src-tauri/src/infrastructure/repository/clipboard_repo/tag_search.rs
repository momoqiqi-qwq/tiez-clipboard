use super::filtered_page::{tag_matcher, text, Filter};
use super::{contains_lower, SqliteClipboardRepository};
use crate::domain::models::ClipboardEntry;

impl SqliteClipboardRepository {
    /// Match authoritative tag metadata (including encrypted entries), then
    /// load only the selected page's bodies from the same SQLite snapshot.
    pub fn search_tag_page(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
        content_type: Option<&str>,
        session: &[ClipboardEntry],
    ) -> Result<Vec<ClipboardEntry>, String> {
        let term = query.trim().to_lowercase();
        if term.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut matches = tag_matcher(&term);
        self.filtered_page(
            Filter::Tags,
            content_type,
            limit,
            offset,
            session,
            |item| item.tags.iter().any(|tag| contains_lower(tag, &term)),
            |row| matches(text(row, 3)?),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::repository::clipboard_repo::ClipboardRepository;
    use crate::infrastructure::repository::migrations::run_migrations;
    use rusqlite::{params, Connection};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    fn repo() -> SqliteClipboardRepository {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        SqliteClipboardRepository::new(Arc::new(Mutex::new(conn)))
    }
    fn entry(n: usize, tags: &[&str]) -> ClipboardEntry {
        ClipboardEntry {
            id: 0,
            content_type: "text".into(),
            content: format!("unique payload {n}"),
            html_content: None,
            source_app: "test".into(),
            source_app_path: None,
            timestamp: n as i64,
            preview: format!("preview {n}"),
            is_pinned: false,
            tags: tags.iter().map(|s| s.to_string()).collect(),
            use_count: 0,
            is_external: false,
            pinned_order: 0,
            file_preview_exists: true,
            note: String::new(),
        }
    }
    #[test]
    fn tag_pages_cover_more_than_200_and_sensitive_records() {
        let repo = repo();
        let mut expected = HashSet::new();
        for n in 0..261 {
            let tags = if n % 2 == 0 {
                vec!["工作", "sensitive"]
            } else {
                vec!["工作"]
            };
            expected.insert(repo.save(&entry(n, &tags), None).unwrap());
        }
        let mut actual = Vec::new();
        for offset in (0..300).step_by(37) {
            let page = repo.search_tag_page("工作", 37, offset, None, &[]).unwrap();
            actual.extend(page.into_iter().map(|item| item.id));
        }
        assert_eq!(actual.len(), 261);
        assert_eq!(actual.into_iter().collect::<HashSet<_>>(), expected);
    }
    #[test]
    fn tag_type_filter_precedes_limit_and_session_merge() {
        let repo = repo();
        for n in 0..205 {
            repo.save(&entry(n, &["Work"]), None).unwrap();
        }
        let mut image = entry(999, &["Work"]);
        image.content_type = "code".into();
        let id = repo.save(&image, None).unwrap();
        let mut transient = entry(1000, &["WORK"]);
        transient.content_type = "code".into();
        transient.is_pinned = true;
        let session = vec![transient.clone(), transient];
        let page = repo
            .search_tag_page(" work ", 10, 0, Some("code"), &session)
            .unwrap();
        assert_eq!(page.len(), 3);
        assert_eq!(page[0].id, 0);
        assert_eq!(page[1].id, 0);
        assert_eq!(page[2].id, id);
        let persisted = repo.get_entry_by_id(id).unwrap().unwrap();
        assert_eq!(
            repo.search_tag_page("work", 10, 0, Some("code"), &[persisted])
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn pages_merge_session_items_without_reviving_stale_pins_or_shadowing_saved_rows() {
        let repo = repo();
        let mut saved = Vec::new();
        for n in 1..=6 {
            saved.push(repo.save(&entry(n, &["Work"]), None).unwrap());
        }
        let conn = repo.conn.lock().unwrap();
        conn.execute(
            "UPDATE clipboard_history SET is_pinned=1, pinned_order=5 WHERE id=?1",
            [saved[0]],
        )
        .unwrap();
        conn.execute(
            "UPDATE clipboard_history SET pinned_order=99 WHERE id=?1",
            [saved[1]],
        )
        .unwrap();
        conn.execute(
            "UPDATE clipboard_history SET timestamp=6 WHERE id=?1",
            [saved[4]],
        )
        .unwrap();
        drop(conn);
        let mut stale = entry(100, &["Work"]);
        stale.id = saved[1];
        let mut transient = entry(5, &["Work"]);
        transient.id = -10;
        let mut pinned = entry(0, &["Work"]);
        pinned.is_pinned = true;
        pinned.pinned_order = 7;
        let session = [stale, transient.clone(), transient, pinned];
        let mut ids = Vec::new();
        for offset in (0..10).step_by(2) {
            ids.extend(
                repo.search_tag_page("work", 2, offset, None, &session)
                    .unwrap()
                    .into_iter()
                    .map(|e| e.id),
            );
        }
        assert_eq!(
            ids,
            vec![0, saved[0], saved[5], saved[4], -10, saved[3], saved[2], saved[1]]
        );
    }

    #[test]
    fn escaped_tags_match_the_decoded_name_only() {
        let repo = repo();
        let id = repo.save(&entry(7, &[r#"A"B\C"#]), None).unwrap();
        assert_eq!(
            repo.search_tag_page(r#"a"b\c"#, 1, 0, None, &[]).unwrap()[0].id,
            id
        );
        assert!(repo
            .search_tag_page(r#"a\"b"#, 1, 0, None, &[])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn tag_matching_is_unicode_literal_and_independent_of_tag_index() {
        let repo = repo();
        let id = repo.save(&entry(1, &["ÉQUIPE_100%"]), None).unwrap();
        repo.save(&entry(2, &["EQUIPE_100X"]), None).unwrap();
        // The JSON tags remain authoritative even if the auxiliary join table is stale.
        repo.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM entry_tags WHERE entry_id = ?", params![id])
            .unwrap();
        for term in ["équipe", "100%", "_100%"] {
            let page = repo.search_tag_page(term, 10, 0, None, &[]).unwrap();
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].id, id);
        }
        assert!(repo
            .search_tag_page("absent", 10, 0, None, &[])
            .unwrap()
            .is_empty());
        assert!(repo
            .search_tag_page("équipe", 10, 99, None, &[])
            .unwrap()
            .is_empty());
    }
}
