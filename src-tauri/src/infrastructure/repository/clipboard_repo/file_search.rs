use super::filtered_page::{tag_matcher, text, Filter};
use super::{contains_lower, SqliteClipboardRepository, ENCRYPT_PREFIX};
use crate::domain::models::ClipboardEntry;

fn matches_extensions(kind: &str, content: &str, extensions: &[String]) -> bool {
    if !matches!(kind, "file" | "image" | "video") {
        return false;
    }
    content.lines().any(|path| {
        let name = path
            .trim()
            .trim_matches('"')
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_lowercase();
        extensions.iter().any(|ext| {
            name.strip_suffix(ext.as_str())
                .is_some_and(|stem| stem.ends_with('.'))
        })
    })
}

impl SqliteClipboardRepository {
    /// File bodies may be encrypted, so match decoded paths before taking a page.
    pub fn search_file_page(
        &self,
        query: &str,
        tag_only: bool,
        extensions: &[String],
        limit: usize,
        offset: usize,
        session: &[ClipboardEntry],
    ) -> Result<Vec<ClipboardEntry>, String> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let extensions: Vec<String> = extensions
            .iter()
            .map(|ext| {
                ext.trim()
                    .trim_start_matches("*.")
                    .trim_start_matches('.')
                    .to_lowercase()
            })
            .filter(|ext| !ext.is_empty())
            .collect();
        let term = query.trim().to_lowercase();
        if extensions.is_empty() {
            return Ok(Vec::new());
        }
        let matches_fields = |content: &str, source: &str, note: &str| {
            term.is_empty()
                || (!tag_only
                    && (contains_lower(content, &term)
                        || contains_lower(source, &term)
                        || contains_lower(note, &term)))
        };
        let mut matches_tags = tag_matcher(&term);
        self.filtered_page(
            Filter::Files,
            None,
            limit,
            offset,
            session,
            |item| {
                matches_extensions(&item.content_type, &item.content, &extensions)
                    && (matches_fields(&item.content, &item.source_app, &item.note)
                        || item.tags.iter().any(|tag| contains_lower(tag, &term)))
            },
            |row| {
                let raw = text(row, 5)?;
                let decoded;
                let content = if raw.starts_with(ENCRYPT_PREFIX) {
                    decoded = self.maybe_decrypt_text(raw);
                    decoded.as_str()
                } else {
                    raw
                };
                if !matches_extensions(text(row, 4)?, content, &extensions) {
                    return Ok(false);
                }
                if term.is_empty() || matches_fields(content, text(row, 6)?, text(row, 7)?) {
                    return Ok(true);
                }
                matches_tags(text(row, 3)?)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::repository::{
        clipboard_repo::ClipboardRepository, migrations::run_migrations,
    };
    use rusqlite::Connection;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    fn entry(n: usize, kind: &str, content: String) -> ClipboardEntry {
        ClipboardEntry {
            id: 0,
            content_type: kind.into(),
            content,
            html_content: None,
            source_app: "Explorer".into(),
            source_app_path: None,
            timestamp: n as i64,
            preview: "file".into(),
            is_pinned: false,
            tags: vec!["Work".into()],
            use_count: 0,
            is_external: false,
            pinned_order: 0,
            file_preview_exists: true,
            note: String::new(),
        }
    }

    #[test]
    fn file_format_paths_are_literal_case_insensitive_and_support_batches() {
        let pdf = vec!["pdf".into()];
        assert!(matches_extensions(
            "file",
            "C:\\A.TXT\r\n\"C:\\报告.PDF\"",
            &pdf
        ));
        assert!(!matches_extensions("text", "C:\\a.pdf", &pdf));
        assert!(!matches_extensions("file", "C:\\a.pdf\\b.txt", &pdf));
        assert!(!matches_extensions("file", "C:\\a.pdf.bak", &pdf));
        assert!(matches_extensions(
            "file",
            "/tmp/a.tar.gz",
            &["tar.gz".into()]
        ));
    }

    #[test]
    fn file_format_filters_before_pagination_and_merges_session() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let repo = SqliteClipboardRepository::new(Arc::new(Mutex::new(conn)));
        for n in 0..261 {
            repo.save(&entry(n, "file", format!("C:\\report-{n}.PDF")), None)
                .unwrap();
            repo.save(
                &entry(n + 1000, "text", format!("not a file {n}.pdf")),
                None,
            )
            .unwrap();
        }
        let mut session = vec![
            entry(5000, "file", "C:\\transient.pdf".into()),
            entry(5001, "file", "C:\\transient2.pdf".into()),
        ];
        let mut ids = Vec::new();
        session[0].note = "Release review".into();
        let annotated = repo
            .save(&entry(0, "file", "annotated.pdf".into()), None)
            .unwrap();
        repo.update_entry_note(annotated, "Release review").unwrap();
        let hits = repo
            .search_file_page("release", false, &["pdf".into()], 10, 0, &session)
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(repo
            .search_file_page("release", true, &["pdf".into()], 10, 0, &session)
            .unwrap()
            .is_empty());
        repo.delete(annotated, None).unwrap();
        for offset in (0..300).step_by(37) {
            let page = repo
                .search_file_page(" work ", true, &["PDF".into()], 37, offset, &session)
                .unwrap();
            ids.extend(page.into_iter().map(|item| item.id));
        }
        assert_eq!(ids.len(), 263);
        assert_eq!(ids.iter().filter(|id| **id == 0).count(), 2);
        assert_eq!(
            ids.iter()
                .filter(|id| **id != 0)
                .collect::<HashSet<_>>()
                .len(),
            261
        );
        assert_eq!(
            repo.search_file_page("report-260", false, &["pdf".into()], 10, 0, &session)
                .unwrap()
                .len(),
            1
        );
        assert!(repo
            .search_file_page("absent", true, &["pdf".into()], 10, 0, &session)
            .unwrap()
            .is_empty());
    }
}
