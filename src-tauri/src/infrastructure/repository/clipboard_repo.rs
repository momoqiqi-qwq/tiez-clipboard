use crate::database::{
    calc_image_hash, calc_text_hash, has_sensitive_tag, is_text_type, save_image_to_file,
    ENCRYPT_PREFIX,
};
use crate::domain::models::ClipboardEntry;
use crate::infrastructure::encryption;
use crate::infrastructure::repository::settings_repo::SqliteSettingsRepository;
use rusqlite::params;
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use urlencoding::decode;

mod tag_search;
mod file_search;
mod filtered_page;

const RICH_IMAGE_FALLBACK_PREFIX: &str = "<!--TIEZ_RICH_IMAGE:";
const RICH_IMAGE_FALLBACK_SUFFIX: &str = "-->";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn is_syncable_content_type(content_type: &str) -> bool {
    matches!(
        content_type,
        "text" | "code" | "url" | "rich_text" | "image" | "file" | "video" | "emoji_sync"
    )
}

/// Minimum term length the FTS5 trigram tokenizer can match. A shorter term
/// cannot form a trigram, so those queries fall back to a LIKE scan.
#[cfg(not(feature = "portable"))]
const FTS_MIN_TERM_CHARS: usize = 3;

/// True when the FTS5 search index created by migration 12 exists.
///
/// Checked at query time so search degrades to LIKE whenever the index is
/// missing - on a database that has not run the migration yet, or when FTS5 was
/// unavailable and the index was never built.
#[cfg(not(feature = "portable"))]
fn fts_index_available(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'clipboard_fts'",
        [],
        |_| Ok(()),
    )
    .is_ok()
}

/// Quote a user term as a single FTS5 phrase.
///
/// Quoting makes the trigram tokenizer treat the whole term as one literal
/// substring, and doubling embedded quotes stops characters such as `"`, `*`,
/// `%` or `(` from being parsed as FTS5 operators.
#[cfg(not(feature = "portable"))]
fn fts_phrase(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

pub trait ClipboardRepository {
    fn save(
        &self,
        entry: &ClipboardEntry,
        data_dir: Option<&std::path::Path>,
    ) -> Result<i64, String>;
    fn get_history(
        &self,
        limit: i32,
        offset: i32,
        content_type: Option<&str>,
    ) -> Result<Vec<ClipboardEntry>, String>;
    fn search(
        &self, query: &str, limit: i32, tag_only: bool, content_type: Option<&str>,
    ) -> Result<Vec<ClipboardEntry>, String>;
    fn delete(&self, id: i64, data_dir: Option<&std::path::Path>) -> Result<(), String>;
    fn clear(&self, data_dir: Option<&std::path::Path>) -> Result<(), String>;
    fn get_count(&self) -> Result<i64, String>;
    fn increment_use_count(&self, id: i64) -> Result<(), String>;
    fn touch_entry(&self, id: i64, timestamp: i64) -> Result<(), String>;
    fn toggle_pin(&self, id: i64, is_pinned: bool) -> Result<(), String>;
    fn update_pinned_order(&self, orders: Vec<(i64, i64)>) -> Result<(), String>;
    fn get_entry_by_id(&self, id: i64) -> Result<Option<ClipboardEntry>, String>;
    fn get_entry_by_content(
        &self,
        content: &str,
        content_type: Option<&str>,
    ) -> Result<Option<i64>, String>;
    fn update_entry_content(&self, id: i64, content: &str, preview: &str) -> Result<(), String>;
    fn update_entry_note(&self, id: i64, note: &str) -> Result<(), String>;
    fn get_entry_content(&self, id: i64) -> Result<Option<String>, String>;
    fn get_entry_content_full(&self, id: i64) -> Result<Option<(String, String)>, String>;
    fn get_entry_content_with_html(
        &self,
        id: i64,
    ) -> Result<Option<(String, String, Option<String>)>, String>;
}

pub struct SqliteClipboardRepository {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteClipboardRepository {
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    pub fn encrypt_entry_with_conn(&self, conn: &Connection, id: i64) -> Result<(), String> {
        let (content_raw, preview_raw, html_raw, content_type, content_hash): (String, String, Option<String>, String, i64) =
            conn.query_row(
                "SELECT content, preview, html_content, content_type, content_hash FROM clipboard_history WHERE id = ?",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2).ok(), row.get(3)?, row.get(4)?)),
            ).map_err(|e| e.to_string())?;

        let already_encrypted = content_raw.starts_with(ENCRYPT_PREFIX)
            && preview_raw.starts_with(ENCRYPT_PREFIX)
            && html_raw
                .as_ref()
                .map(|h| h.starts_with(ENCRYPT_PREFIX))
                .unwrap_or(true);
        if already_encrypted {
            return Ok(());
        }

        let content_plain = self.maybe_decrypt_text(&content_raw);
        let preview_plain = self.maybe_decrypt_text(&preview_raw);
        let html_plain = html_raw.map(|h| self.maybe_decrypt_text(&h));

        let content_enc = self.maybe_encrypt_text(&content_plain);
        let preview_enc = self.maybe_encrypt_text(&preview_plain);
        let html_enc = html_plain.as_ref().map(|h| self.maybe_encrypt_text(h));
        let new_hash = if is_text_type(&content_type) {
            calc_text_hash(&content_plain) as i64
        } else {
            content_hash
        };

        conn.execute(
            "UPDATE clipboard_history SET content = ?, preview = ?, html_content = ?, content_hash = ? WHERE id = ?",
            params![content_enc, preview_enc, html_enc, new_hash, id],
        ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn decrypt_entry_with_conn(&self, conn: &Connection, id: i64) -> Result<(), String> {
        let (content_raw, preview_raw, html_raw, content_type, content_hash): (String, String, Option<String>, String, i64) =
            conn.query_row(
                "SELECT content, preview, html_content, content_type, content_hash FROM clipboard_history WHERE id = ?",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2).ok(), row.get(3)?, row.get(4)?)),
            ).map_err(|e| e.to_string())?;

        let any_encrypted = content_raw.starts_with(ENCRYPT_PREFIX)
            || preview_raw.starts_with(ENCRYPT_PREFIX)
            || html_raw
                .as_ref()
                .map(|h| h.starts_with(ENCRYPT_PREFIX))
                .unwrap_or(false);
        if !any_encrypted {
            return Ok(());
        }

        let content_plain = self.maybe_decrypt_text(&content_raw);
        let preview_plain = self.maybe_decrypt_text(&preview_raw);
        let html_plain = html_raw.map(|h| self.maybe_decrypt_text(&h));
        let new_hash = if is_text_type(&content_type) {
            calc_text_hash(&content_plain) as i64
        } else {
            content_hash
        };

        conn.execute(
            "UPDATE clipboard_history SET content = ?, preview = ?, html_content = ?, content_hash = ? WHERE id = ?",
            params![content_plain, preview_plain, html_plain, new_hash, id],
        ).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn sync_entry_tags_with_conn(
        &self,
        conn: &Connection,
        entry_id: i64,
        tags: &[String],
    ) -> Result<(), String> {
        conn.execute(
            "DELETE FROM entry_tags WHERE entry_id = ?",
            params![entry_id],
        )
        .map_err(|e| e.to_string())?;
        for tag in tags {
            let clean = tag.trim();
            if clean.is_empty() {
                continue;
            }
            conn.execute(
                "INSERT OR IGNORE INTO entry_tags (entry_id, tag) VALUES (?1, ?2)",
                params![entry_id, clean],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn upsert_tombstone_with_conn(
        &self,
        conn: &Connection,
        content_type: &str,
        content_hash: i64,
        deleted_at: i64,
    ) -> Result<(), String> {
        if !is_syncable_content_type(content_type) || content_hash == 0 {
            return Ok(());
        }

        conn.execute(
            "INSERT INTO cloud_sync_tombstones (content_type, content_hash, deleted_at, sync_key)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(content_type, content_hash)
             DO UPDATE SET deleted_at = MAX(cloud_sync_tombstones.deleted_at, excluded.deleted_at),
                           digest = NULL,
                           indexed_digest = NULL",
            params![
                content_type,
                content_hash,
                deleted_at,
                format!("{}:{}", content_type, content_hash)
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn clear_tombstone_with_conn(
        &self,
        conn: &Connection,
        content_type: &str,
        content_hash: i64,
    ) -> Result<(), String> {
        if !is_syncable_content_type(content_type) || content_hash == 0 {
            return Ok(());
        }

        conn.execute(
            "DELETE FROM cloud_sync_tombstones WHERE content_type = ?1 AND content_hash = ?2",
            params![content_type, content_hash],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn maybe_encrypt_text(&self, value: &str) -> String {
        #[cfg(not(feature = "portable"))]
        {
            if value.starts_with(ENCRYPT_PREFIX) {
                return value.to_string();
            }
            encryption::encrypt_value(value).unwrap_or_else(|| value.to_string())
        }
        #[cfg(feature = "portable")]
        {
            value.to_string()
        }
    }

    fn maybe_decrypt_text(&self, value: &str) -> String {
        if value.starts_with(ENCRYPT_PREFIX) {
            encryption::decrypt_value(value).unwrap_or_else(|| value.to_string())
        } else {
            value.to_string()
        }
    }

    // SQLite has already allocated the string. Move plaintext into the response
    // rather than copying full clipboard bodies again, especially base64 images.
    fn decode_column(&self, value: String) -> String {
        if value.starts_with(ENCRYPT_PREFIX) {
            encryption::decrypt_value(&value).unwrap_or(value)
        } else {
            value
        }
    }

    fn extract_rich_image_fallback_payload(html: &str) -> Option<String> {
        if let Some(start) = html.rfind(RICH_IMAGE_FALLBACK_PREFIX) {
            let marker_start = start + RICH_IMAGE_FALLBACK_PREFIX.len();
            if let Some(end_rel) = html[marker_start..].find(RICH_IMAGE_FALLBACK_SUFFIX) {
                let marker_end = marker_start + end_rel;
                let payload = html[marker_start..marker_end].trim();
                if !payload.is_empty() {
                    return Some(payload.to_string());
                }
            }
        }
        None
    }

    fn fallback_payload_to_path(payload: &str) -> Option<PathBuf> {
        let value = payload.trim();
        if value.is_empty() || value.starts_with("data:image/") {
            return None;
        }

        let path_raw = if value.starts_with("file://") {
            value.trim_start_matches("file://")
        } else {
            value
        };

        let path_without_drive_prefix =
            if path_raw.starts_with('/') && path_raw.chars().nth(2) == Some(':') {
                &path_raw[1..]
            } else {
                path_raw
            };

        let decoded_path = decode(path_without_drive_prefix)
            .map(|p| p.into_owned())
            .unwrap_or_else(|_| path_without_drive_prefix.to_string());

        if decoded_path.is_empty() {
            None
        } else {
            Some(PathBuf::from(decoded_path))
        }
    }

    fn collect_attachment_paths_for_cleanup(
        &self,
        content_raw: &str,
        html_raw: Option<&str>,
        is_external: bool,
        attachments_dir: &std::path::Path,
    ) -> Vec<PathBuf> {
        let mut paths = HashSet::new();

        if is_external {
            let content_path = PathBuf::from(self.maybe_decrypt_text(content_raw));
            if content_path.starts_with(attachments_dir) {
                paths.insert(content_path);
            }
        }

        if let Some(html_raw_value) = html_raw {
            let html = self.maybe_decrypt_text(html_raw_value);
            if let Some(payload) = Self::extract_rich_image_fallback_payload(&html) {
                if let Some(path) = Self::fallback_payload_to_path(&payload) {
                    if path.starts_with(attachments_dir) {
                        paths.insert(path);
                    }
                }
            }
        }

        paths.into_iter().collect()
    }

    pub fn save_with_conn(
        &self,
        conn: &Connection,
        entry: &ClipboardEntry,
        data_dir: Option<&std::path::Path>,
    ) -> Result<i64, String> {
        // Encrypt only when explicitly marked as sensitive
        let should_encrypt = has_sensitive_tag(&entry.tags);

        let mut final_content = entry.content.clone();
        let mut final_is_external = entry.is_external;

        // Externalize image if possible
        if entry.content_type == "image" && entry.content.starts_with("data:image/") {
            if let Some(dir) = data_dir {
                if let Some(path) = save_image_to_file(&entry.content, dir) {
                    final_content = path;
                    final_is_external = true;
                }
            }
        }

        let calculated_hash = if entry.content_type == "image" {
            if entry.content.starts_with("data:") {
                calc_image_hash(&entry.content).unwrap_or(0)
            } else {
                if let Ok(img) = image::open(&entry.content) {
                    let thumb = img.resize_exact(32, 32, image::imageops::FilterType::Nearest);
                    use std::collections::hash_map::DefaultHasher;
                    use std::hash::{Hash, Hasher};
                    let mut hasher = DefaultHasher::new();
                    thumb.as_bytes().hash(&mut hasher);
                    hasher.finish() as i64
                } else {
                    0
                }
            }
        } else {
            calc_text_hash(&final_content) as i64
        };

        // Re-adding an item should clear an older delete tombstone for the same fingerprint.
        let _ = self.clear_tombstone_with_conn(conn, &entry.content_type, calculated_hash);

        let (content, preview, content_hash, html_content) = if should_encrypt {
            let encrypted_content = self.maybe_encrypt_text(&final_content);
            let encrypted_preview = self.maybe_encrypt_text(&entry.preview);
            let encrypted_html = entry
                .html_content
                .as_ref()
                .map(|html| self.maybe_encrypt_text(html));
            (
                encrypted_content,
                encrypted_preview,
                calculated_hash,
                encrypted_html,
            )
        } else {
            (
                final_content,
                entry.preview.clone(),
                calculated_hash,
                entry.html_content.clone(),
            )
        };

        let mut seen: HashSet<String> = HashSet::new();
        let mut cleaned_tags: Vec<String> = Vec::new();
        for tag in &entry.tags {
            let t = tag.trim();
            if t.is_empty() {
                continue;
            }
            let t_owned = t.to_string();
            if seen.insert(t_owned.clone()) {
                cleaned_tags.push(t_owned);
            }
        }

        if entry.id > 0 {
            // Update existing entry (Move to top logic).
            // Merge with the tags already stored so re-capturing an entry (which
            // only carries freshly computed pipeline tags) never wipes manual tags.
            let mut merged_tags = cleaned_tags.clone();
            let existing_tags: Vec<String> = {
                let mut stmt = conn
                    .prepare("SELECT tag FROM entry_tags WHERE entry_id = ?1")
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![entry.id], |row| row.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                rows.filter_map(|r| r.ok()).collect()
            };
            for tag in existing_tags {
                if !merged_tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    merged_tags.push(tag);
                }
            }

            conn.execute(
                "UPDATE clipboard_history SET
                    content_type = ?1,
                    content = ?2,
                    html_content = ?3,
                    source_app = ?4,
                    timestamp = ?5,
                    preview = ?6,
                    content_hash = ?7,
                    tags = ?8,
                    is_external = ?9,
                    source_app_path = ?10,
                    use_count = use_count + 1
                 WHERE id = ?11",
                params![
                    entry.content_type,
                    content,
                    html_content,
                    entry.source_app,
                    entry.timestamp,
                    preview,
                    content_hash,
                    serde_json::to_string(&merged_tags).unwrap_or_else(|_| "[]".to_string()),
                    if final_is_external { 1 } else { 0 },
                    entry.source_app_path.as_deref(),
                    entry.id
                ],
            )
            .map_err(|e| e.to_string())?;
            self.sync_entry_tags_with_conn(conn, entry.id, &merged_tags)?;
            Ok(entry.id)
        } else {
            // Insert new entry
            conn.execute(
                "INSERT INTO clipboard_history (content_type, content, html_content, source_app, timestamp, preview, is_pinned, content_hash, tags, is_external, pinned_order, source_app_path, note) 
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    entry.content_type,
                    content,
                    html_content,
                    entry.source_app,
                    entry.timestamp,
                    preview,
                    if entry.is_pinned { 1 } else { 0 },
                    content_hash,
                    serde_json::to_string(&cleaned_tags).unwrap_or_else(|_| "[]".to_string()),
                    if final_is_external { 1 } else { 0 },
                    entry.pinned_order,
                    entry.source_app_path.as_deref(),
                    // A note typed on a session entry (id < 0) must survive the moment
                    // that entry is written for the first time.
                    entry.note.trim()
                ],
            ).map_err(|e| e.to_string())?;

            let new_id = conn.last_insert_rowid();
            self.sync_entry_tags_with_conn(conn, new_id, &cleaned_tags)?;
            Ok(new_id)
        }
    }

    pub fn delete_with_conn(
        &self,
        conn: &Connection,
        id: i64,
        data_dir: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let mut tombstone: Option<(String, i64)> = None;
        // Check for external files to delete
        if let Some(dir) = data_dir {
            let attachments_dir = dir.join("attachments");
            let mut stmt = conn
                 .prepare("SELECT content, html_content, is_external, content_type, content_hash FROM clipboard_history WHERE id = ?")
                 .map_err(|e| e.to_string())?;

            if let Ok(entry) = stmt.query_row([id], |row| {
                let content_raw: String = row.get(0)?;
                let html_raw: Option<String> = row.get(1).ok();
                let is_ext: i32 = row.get(2)?;
                let content_type: String = row.get(3)?;
                let content_hash: i64 = row.get(4)?;
                Ok((
                    content_raw,
                    html_raw,
                    is_ext == 1,
                    content_type,
                    content_hash,
                ))
            }) {
                let files_to_remove = self.collect_attachment_paths_for_cleanup(
                    &entry.0,
                    entry.1.as_deref(),
                    entry.2,
                    &attachments_dir,
                );
                for path in files_to_remove {
                    if path.exists() {
                        let _ = std::fs::remove_file(path);
                    }
                }
                tombstone = Some((entry.3, entry.4));
            }
        } else {
            let mut stmt = conn
                .prepare("SELECT content_type, content_hash FROM clipboard_history WHERE id = ?")
                .map_err(|e| e.to_string())?;
            if let Ok(entry) = stmt.query_row([id], |row| {
                let content_type: String = row.get(0)?;
                let content_hash: i64 = row.get(1)?;
                Ok((content_type, content_hash))
            }) {
                tombstone = Some(entry);
            }
        }

        if let Some((content_type, content_hash)) = tombstone {
            let _ = self.upsert_tombstone_with_conn(conn, &content_type, content_hash, now_ms());
        }

        conn.execute("DELETE FROM clipboard_history WHERE id = ?", [id])
            .map_err(|e| e.to_string())?;
        let _ = conn.execute("DELETE FROM entry_tags WHERE entry_id = ?", params![id]);
        Ok(())
    }

    pub fn delete_metadata_with_conn(&self, conn: &Connection, id: i64) -> Result<(), String> {
        conn.execute("DELETE FROM clipboard_history WHERE id = ?", params![id])
            .map_err(|e| e.to_string())?;
        let _ = conn.execute("DELETE FROM entry_tags WHERE entry_id = ?", params![id]);
        Ok(())
    }

    pub fn find_by_content_with_conn(
        &self,
        conn: &Connection,
        content: &str,
        content_type: Option<&str>,
    ) -> Result<Option<i64>, String> {
        if content_type == Some("image") {
            if let Some(hash) = calc_image_hash(content) {
                let mut stmt = conn
                    .prepare(
                        "SELECT id FROM clipboard_history \
                     WHERE (content_type = 'image' AND content_hash = ?) OR content = ?",
                    )
                    .map_err(|e| e.to_string())?;
                let mut rows = stmt
                    .query(params![hash, content])
                    .map_err(|e| e.to_string())?;
                if let Some(row) = rows.next().map_err(|e| e.to_string())? {
                    return Ok(Some(row.get(0).map_err(|e| e.to_string())?));
                }
                return Ok(None);
            }
        }

        let hash = calc_text_hash(content) as i64;

        if let Some(ct) = content_type {
            let mut stmt = conn.prepare(
                "SELECT id FROM clipboard_history \
                 WHERE (content_type = ? AND content_hash = ?) OR (content_type = ? AND content = ?)",
            ).map_err(|e| e.to_string())?;
            let mut rows = stmt
                .query(params![ct, hash, ct, content])
                .map_err(|e| e.to_string())?;
            if let Some(row) = rows.next().map_err(|e| e.to_string())? {
                Ok(Some(row.get(0).map_err(|e| e.to_string())?))
            } else {
                Ok(None)
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id FROM clipboard_history \
                 WHERE ((content_type IN ('text', 'rich_text', 'code', 'url')) AND content_hash = ?) OR content = ?",
            ).map_err(|e| e.to_string())?;
            let mut rows = stmt
                .query(params![hash, content])
                .map_err(|e| e.to_string())?;
            if let Some(row) = rows.next().map_err(|e| e.to_string())? {
                Ok(Some(row.get(0).map_err(|e| e.to_string())?))
            } else {
                Ok(None)
            }
        }
    }

    pub fn enforce_limit_with_conn(
        &self,
        conn: &Connection,
        data_dir: Option<&std::path::Path>,
    ) -> Result<Vec<i64>, String> {
        // Check if storage limit is enabled
        if let Ok(Some(limit_enabled_str)) =
            SqliteSettingsRepository::get_raw(conn, "app.persistent_limit_enabled")
        {
            if limit_enabled_str == "false" {
                return Ok(Vec::new());
            }
        }

        // Get the storage limit
        if let Ok(Some(limit_str)) = SqliteSettingsRepository::get_raw(conn, "app.persistent_limit")
        {
            if let Ok(limit) = limit_str.parse::<i32>() {
                // Rows past the newest `limit` unpinned/untagged ones are the overflow;
                // `LIMIT -1 OFFSET` selects them in one pass instead of COUNT + a second scan.
                let mut deleted_ids: Vec<i64> = {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id FROM clipboard_history
                             WHERE is_pinned = 0 AND (tags = '[]' OR tags IS NULL)
                             ORDER BY timestamp DESC
                             LIMIT -1 OFFSET ?",
                        )
                        .map_err(|e| e.to_string())?;

                    let rows = stmt
                        .query_map([limit], |row| row.get(0))
                        .map_err(|e| e.to_string())?;
                    rows.filter_map(|r| r.ok()).collect()
                };
                // Restore the oldest-first order the previous ASC/LIMIT query returned.
                deleted_ids.reverse();

                if deleted_ids.is_empty() {
                    return Ok(Vec::new());
                }

                // One transaction for the whole batch: each autocommitted DELETE forced its
                // own fsync, and overflow pruning runs on every copy.
                conn.execute_batch("BEGIN IMMEDIATE")
                    .map_err(|e| e.to_string())?;
                for id in &deleted_ids {
                    let _ = self.delete_with_conn(conn, *id, data_dir);
                }
                if let Err(e) = conn.execute_batch("COMMIT") {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e.to_string());
                }
                return Ok(deleted_ids);
            }
        }

        Ok(Vec::new())
    }
    pub fn toggle_pin_with_conn(
        &self,
        conn: &Connection,
        id: i64,
        is_pinned: bool,
    ) -> Result<(), String> {
        if is_pinned {
            // Set pinned_order to max + 1 so it appears at top
            conn.execute(
                "UPDATE clipboard_history 
                 SET is_pinned = 1, 
                     pinned_order = (SELECT COALESCE(MAX(pinned_order), 0) + 1 FROM clipboard_history WHERE is_pinned = 1) 
                 WHERE id = ?",
                params![id],
            ).map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE clipboard_history SET is_pinned = 0, pinned_order = 0 WHERE id = ?",
                params![id],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn update_pinned_order_with_conn(
        &self,
        conn: &Connection,
        orders: Vec<(i64, i64)>,
    ) -> Result<(), String> {
        for (id, order) in orders {
            conn.execute(
                "UPDATE clipboard_history SET pinned_order = ? WHERE id = ?",
                params![order, id],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Store (or clear, with an empty string) the free-form annotation of one entry.
    /// The note is trimmed first so a textarea of blank lines clears it instead of
    /// leaving invisible whitespace that later reads as "has a note".
    pub fn update_entry_note_with_conn(
        &self,
        conn: &Connection,
        id: i64,
        note: &str,
    ) -> Result<(), String> {
        let cleaned = note.trim();
        let changed = conn
            .execute(
                "UPDATE clipboard_history SET note = ?1 WHERE id = ?2",
                params![cleaned, id],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err(format!("Entry {} not found", id));
        }
        Ok(())
    }

    pub fn get_entry_by_id_with_conn(
        &self,
        conn: &Connection,
        id: i64,
    ) -> Result<Option<ClipboardEntry>, String> {
        let mut stmt = conn.prepare_cached(
            "SELECT id, content_type, content, html_content, source_app, timestamp, preview, is_pinned, tags, use_count, is_external, pinned_order, source_app_path, note
             FROM clipboard_history 
             WHERE id = ? 
             LIMIT 1",
        ).map_err(|e| e.to_string())?;
        let mut rows = stmt.query(params![id]).map_err(|e| e.to_string())?;
        if let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let tags_str: String = row.get(8).unwrap_or_else(|_| "[]".to_string());
            let tags: Vec<String> = serde_json::from_str(&tags_str).unwrap_or_default();

            let content_raw: String = row.get(2).map_err(|e| e.to_string())?;
            let html_raw: Option<String> = row.get(3).map_err(|e| e.to_string()).unwrap_or(None);
            let preview_raw: String = row.get(6).map_err(|e| e.to_string())?;
            let content = self.decode_column(content_raw);
            let preview = self.decode_column(preview_raw);
            let html_content = html_raw.map(|v| self.decode_column(v));

            Ok(Some(ClipboardEntry {
                id: row.get(0).map_err(|e| e.to_string())?,
                content_type: row.get(1).map_err(|e| e.to_string())?,
                content,
                html_content,
                source_app: row.get(4).map_err(|e| e.to_string())?,
                timestamp: row.get(5).map_err(|e| e.to_string())?,
                preview,
                is_pinned: row.get::<_, i32>(7).map_err(|e| e.to_string())? == 1,
                tags,
                use_count: row.get(9).unwrap_or(0),
                is_external: row.get::<_, i32>(10).unwrap_or(0) == 1,
                pinned_order: row.get(11).unwrap_or(0),
                source_app_path: row.get(12).unwrap_or(None),
                note: row.get(13).unwrap_or_default(),
                file_preview_exists: true,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn update_entry_content_with_conn(
        &self,
        conn: &Connection,
        id: i64,
        content: &str,
        preview: &str,
    ) -> Result<(), String> {
        let (old_content_raw, content_type, tags_json, has_html) = conn
            .query_row(
                "SELECT content, content_type, tags, (html_content IS NOT NULL) FROM clipboard_history WHERE id = ?",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, bool>(3)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?;

        let old_content = self.maybe_decrypt_text(&old_content_raw);
        // Procceed if content changed, OR if content is same but we need to transition away from rich text/clear HTML
        if old_content == content && content_type != "rich_text" && !has_html {
            return Ok(());
        }

        let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
        let should_encrypt = has_sensitive_tag(&tags);

        if is_text_type(&content_type) {
            let hash = calc_text_hash(content) as i64;
            let new_type = if content_type == "rich_text" {
                "text"
            } else {
                &content_type
            };
            if should_encrypt {
                let encrypted_content = self.maybe_encrypt_text(content);
                let encrypted_preview = self.maybe_encrypt_text(preview);
                conn.execute(
                    "UPDATE clipboard_history SET content = ?, preview = ?, content_hash = ?, html_content = NULL, content_type = ? WHERE id = ?",
                    params![encrypted_content, encrypted_preview, hash, new_type, id],
                ).map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "UPDATE clipboard_history SET content = ?, preview = ?, content_hash = ?, html_content = NULL, content_type = ? WHERE id = ?",
                    params![content, preview, hash, new_type, id],
                ).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        if should_encrypt {
            let encrypted_content = self.maybe_encrypt_text(content);
            let encrypted_preview = self.maybe_encrypt_text(preview);
            conn.execute(
                "UPDATE clipboard_history SET content = ?, preview = ?, html_content = NULL WHERE id = ?",
                params![encrypted_content, encrypted_preview, id],
            ).map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE clipboard_history SET content = ?, preview = ?, html_content = NULL WHERE id = ?",
                params![content, preview, id],
            ).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn get_entry_content_full_with_conn(
        &self,
        conn: &Connection,
        id: i64,
    ) -> Result<Option<(String, String)>, String> {
        let mut stmt = conn
            .prepare("SELECT content, content_type FROM clipboard_history WHERE id = ?")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query(params![id]).map_err(|e| e.to_string())?;
        if let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let content: String = row.get(0).map_err(|e| e.to_string())?;
            let content_type: String = row.get(1).map_err(|e| e.to_string())?;
            Ok(Some((self.maybe_decrypt_text(&content), content_type)))
        } else {
            Ok(None)
        }
    }

    pub fn get_entry_content_with_html_with_conn(
        &self,
        conn: &Connection,
        id: i64,
    ) -> Result<Option<(String, String, Option<String>)>, String> {
        let mut stmt = conn
            .prepare(
                "SELECT content, content_type, html_content FROM clipboard_history WHERE id = ?",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query(params![id]).map_err(|e| e.to_string())?;
        if let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let content: String = row.get(0).map_err(|e| e.to_string())?;
            let content_type: String = row.get(1).map_err(|e| e.to_string())?;
            let html_raw: Option<String> = row.get(2).map_err(|e| e.to_string()).unwrap_or(None);
            let html_content = html_raw.map(|v| self.maybe_decrypt_text(&v));
            Ok(Some((
                self.maybe_decrypt_text(&content),
                content_type,
                html_content,
            )))
        } else {
            Ok(None)
        }
    }
}

/// `needle` is already lowercased. Try the allocation-free match first and only
/// fall back to full case folding when it misses.
fn contains_lower(haystack: &str, needle: &str) -> bool {
    haystack.contains(needle) || haystack.to_lowercase().contains(needle)
}

impl ClipboardRepository for SqliteClipboardRepository {
    fn save(
        &self,
        entry: &ClipboardEntry,
        data_dir: Option<&std::path::Path>,
    ) -> Result<i64, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.save_with_conn(&conn, entry, data_dir)
    }

    fn get_history(
        &self,
        limit: i32,
        offset: i32,
        content_type: Option<&str>,
    ) -> Result<Vec<ClipboardEntry>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let map_row = |row: &rusqlite::Row| {
            let tags_str: String = row.get(8).unwrap_or_else(|_| "[]".to_string());
            let tags: Vec<String> = serde_json::from_str(&tags_str).unwrap_or_default();
            let content_type: String = row.get(1)?;
            let content_raw: String = row.get(2)?;
            let html_raw: Option<String> = row.get(3).ok();
            let preview_raw: String = row.get(6)?;
            #[cfg(not(feature = "portable"))]
            let flags = {
                let html_encrypted = html_raw.as_deref().is_some_and(|h| h.starts_with(ENCRYPT_PREFIX));
                (content_raw.starts_with(ENCRYPT_PREFIX), preview_raw.starts_with(ENCRYPT_PREFIX),
                 html_encrypted, html_raw.is_some() && !html_encrypted)
            };
            let content = self.decode_column(content_raw);
            let preview = self.decode_column(preview_raw);
            let html_content = html_raw.map(|v| self.decode_column(v));

            Ok((
                ClipboardEntry {
                    id: row.get(0)?,
                    content_type,
                    content,
                    html_content,
                    source_app: row.get(4)?,
                    timestamp: row.get(5)?,
                    preview,
                    is_pinned: row.get::<_, i32>(7)? == 1,
                    tags,
                    use_count: row.get(9).unwrap_or(0),
                    is_external: row.get::<_, i32>(10)? == 1,
                    pinned_order: row.get(11).unwrap_or(0),
                    source_app_path: row.get(12).unwrap_or(None),
                    note: row.get(13).unwrap_or_default(),
                    // Avoid synchronous filesystem existence checks in history query.
                    // Missing files are still handled by frontend image/file preview error fallback.
                    file_preview_exists: true,
                },
                #[cfg(not(feature = "portable"))]
                flags,
            ))
        };

        let mut mapped_rows = Vec::new();
        if let Some(ct) = content_type {
            let mut stmt = conn.prepare(
                "SELECT id, content_type, content, html_content, source_app, timestamp, preview, is_pinned, tags, use_count, is_external, pinned_order, source_app_path, note
                 FROM clipboard_history 
                 WHERE content_type = ? 
                 ORDER BY is_pinned DESC, pinned_order DESC, timestamp DESC, id DESC 
                 LIMIT ? OFFSET ?",
            ).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![ct, limit, offset], map_row)
                .map_err(|e| e.to_string())?;
            for row in rows {
                mapped_rows.push(row.map_err(|e| e.to_string())?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, content_type, content, html_content, source_app, timestamp, preview, is_pinned, tags, use_count, is_external, pinned_order, source_app_path, note
                 FROM clipboard_history 
                 ORDER BY is_pinned DESC, pinned_order DESC, timestamp DESC, id DESC 
                 LIMIT ? OFFSET ?",
            ).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([limit, offset], map_row)
                .map_err(|e| e.to_string())?;
            for row in rows {
                mapped_rows.push(row.map_err(|e| e.to_string())?);
            }
        }

        let mut history = Vec::with_capacity(mapped_rows.len());
        for row in mapped_rows {
            let entry = row.0;
            #[cfg(not(feature = "portable"))]
            {
                let (content_encrypted, preview_encrypted, html_encrypted, html_needs_encrypt) = row.1;
                let is_sensitive = has_sensitive_tag(&entry.tags);

                if is_sensitive && (!content_encrypted || !preview_encrypted || html_needs_encrypt)
                {
                    let _ = self.encrypt_entry_with_conn(&conn, entry.id);
                } else if !is_sensitive
                    && (content_encrypted || preview_encrypted || html_encrypted)
                {
                    let _ = self.decrypt_entry_with_conn(&conn, entry.id);
                }
            }

            history.push(entry);
        }
        Ok(history)
    }

    fn search(
        &self, query: &str, limit: i32, tag_only: bool, content_type: Option<&str>,
    ) -> Result<Vec<ClipboardEntry>, String> {
        let term = query.trim().to_lowercase();
        if term.is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }

        // SQL wildcards in a clipboard query are literal characters.
        let like = format!("%{}%", term.replace('!', "!!").replace('%', "!%").replace('_', "!_"));
        let conn = self.conn.lock().map_err(|e| e.to_string())?;

        #[cfg(feature = "portable")]
        {
            // Portable version: Data is NOT encrypted, use conventional SQL LIKE search (fastest)
            let sql = if tag_only {
                "SELECT ch.id, ch.content_type, ch.content, ch.html_content, ch.source_app, ch.timestamp, ch.preview, ch.is_pinned, ch.tags, ch.use_count, ch.is_external, ch.pinned_order, ch.source_app_path, ch.note
                 FROM clipboard_history ch
                 WHERE EXISTS (SELECT 1 FROM entry_tags et WHERE et.entry_id = ch.id AND et.tag LIKE ?1 ESCAPE '!')
                   AND (?3 IS NULL OR ch.content_type = ?3)
                 ORDER BY ch.timestamp DESC, ch.id DESC
                 LIMIT ?2"
            } else {
                "SELECT ch.id, ch.content_type, ch.content, ch.html_content, ch.source_app, ch.timestamp, ch.preview, ch.is_pinned, ch.tags, ch.use_count, ch.is_external, ch.pinned_order, ch.source_app_path, ch.note
                 FROM clipboard_history ch
                 WHERE (ch.content LIKE ?1 ESCAPE '!'
                    OR ch.source_app LIKE ?1 ESCAPE '!'
                    OR EXISTS (SELECT 1 FROM entry_tags et WHERE et.entry_id = ch.id AND et.tag LIKE ?1 ESCAPE '!')
                    OR ch.note LIKE ?1 ESCAPE '!')
                   AND (?3 IS NULL OR ch.content_type = ?3)
                 ORDER BY ch.timestamp DESC, ch.id DESC
                 LIMIT ?2"
            };

            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;

            let rows = stmt
                .query_map(params![like, limit, content_type], |row| {
                    let tags_str: String =
                        row.get::<_, String>(8).unwrap_or_else(|_| "[]".to_string());
                    Ok(ClipboardEntry {
                        id: row.get(0)?,
                        content_type: row.get(1)?,
                        content: row.get(2)?,
                        html_content: row.get(3).ok(),
                        source_app: row.get(4)?,
                        timestamp: row.get(5)?,
                        preview: row.get(6)?,
                        is_pinned: row.get::<_, i32>(7)? == 1,
                        tags: serde_json::from_str(&tags_str).unwrap_or_default(),
                        use_count: row.get(9).unwrap_or(0),
                        is_external: row.get::<_, i32>(10)? == 1,
                        pinned_order: row.get(11).unwrap_or(0),
                        source_app_path: row.get(12).unwrap_or(None),
                        note: row.get(13).unwrap_or_default(),
                        file_preview_exists: true, // Simplified for search
                    })
                })
                .map_err(|e| e.to_string())?;

            let mut results = Vec::new();
            for row in rows {
                results.push(row.map_err(|e| e.to_string())?);
            }
            Ok(results)
        }

        #[cfg(not(feature = "portable"))]
        {
            let mut results: Vec<ClipboardEntry> = Vec::new();
            let mut seen: HashSet<i64> = HashSet::new();

            let sensitive_tags_sql = {
                let tags = crate::database::SENSITIVE_TAGS;
                let parts: Vec<String> = tags
                    .iter()
                    .map(|t| format!("'{}'", t.replace('\'', "''")))
                    .collect();
                format!("({})", parts.join(","))
            };

            // 1) Search non-sensitive (plaintext) entries.
            //
            // The FTS5 trigram index answers substring queries without scanning
            // the table, and unlike `unicode61` it can match Chinese. It needs 3
            // characters to form a trigram, so shorter terms - and tag-only
            // lookups, whose tags are often 1-2 CJK characters - keep using the
            // LIKE scan. When the index is absent this degrades to LIKE too.
            let use_fts = !tag_only
                && term.chars().count() >= FTS_MIN_TERM_CHARS
                && fts_index_available(&conn);

            let sql_non_sensitive = if tag_only {
                format!(
                    "SELECT ch.id, ch.content_type, ch.content, ch.html_content, ch.source_app, ch.timestamp, ch.preview, ch.is_pinned, ch.tags, ch.use_count, ch.is_external, ch.pinned_order, ch.source_app_path, ch.note
                     FROM clipboard_history ch
                     WHERE NOT EXISTS (
                         SELECT 1 FROM entry_tags se
                         WHERE se.entry_id = ch.id
                           AND se.tag COLLATE NOCASE IN {}
                     )
                       AND EXISTS (SELECT 1 FROM entry_tags et WHERE et.entry_id = ch.id AND et.tag LIKE ?1 ESCAPE '!')
                       AND (?3 IS NULL OR ch.content_type = ?3)
                     ORDER BY ch.timestamp DESC, ch.id DESC
                     LIMIT ?2",
                    sensitive_tags_sql
                )
            } else if use_fts {
                format!(
                    "SELECT ch.id, ch.content_type, ch.content, ch.html_content, ch.source_app, ch.timestamp, ch.preview, ch.is_pinned, ch.tags, ch.use_count, ch.is_external, ch.pinned_order, ch.source_app_path, ch.note
                     FROM clipboard_fts
                     JOIN clipboard_history ch ON ch.id = clipboard_fts.rowid
                     WHERE clipboard_fts MATCH ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM entry_tags se
                           WHERE se.entry_id = ch.id
                             AND se.tag COLLATE NOCASE IN {}
                       )
                       AND (?3 IS NULL OR ch.content_type = ?3)
                     ORDER BY ch.timestamp DESC, ch.id DESC
                     LIMIT ?2",
                    sensitive_tags_sql
                )
            } else {
                format!(
                    "SELECT ch.id, ch.content_type, ch.content, ch.html_content, ch.source_app, ch.timestamp, ch.preview, ch.is_pinned, ch.tags, ch.use_count, ch.is_external, ch.pinned_order, ch.source_app_path, ch.note
                     FROM clipboard_history ch
                     WHERE NOT EXISTS (
                         SELECT 1 FROM entry_tags se
                         WHERE se.entry_id = ch.id
                           AND se.tag COLLATE NOCASE IN {}
                     )
                       AND (
                         ch.content LIKE ?1 ESCAPE '!'
                         OR ch.source_app LIKE ?1 ESCAPE '!'
                         OR EXISTS (SELECT 1 FROM entry_tags et WHERE et.entry_id = ch.id AND et.tag LIKE ?1 ESCAPE '!')
                         OR ch.note LIKE ?1 ESCAPE '!'
                       )
                       AND (?3 IS NULL OR ch.content_type = ?3)
                     ORDER BY ch.timestamp DESC, ch.id DESC
                     LIMIT ?2",
                    sensitive_tags_sql
                )
            };

            // LIKE uses an escaped substring; MATCH wants it quoted into one phrase.
            let match_term = if use_fts { fts_phrase(&term) } else { like.clone() };

            let mut stmt = conn
                .prepare(&sql_non_sensitive)
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![match_term, limit, content_type], |row| {
                    let tags_str: String = row.get(8).unwrap_or_else(|_| "[]".to_string());
                    let tags: Vec<String> = serde_json::from_str(&tags_str).unwrap_or_default();
                    let content_raw: String = row.get(2)?;
                    let preview_raw: String = row.get(6)?;
                    let html_raw: Option<String> = row.get(3).ok();
                    let content = self.decode_column(content_raw);
                    let preview = self.decode_column(preview_raw);
                    let html_content = html_raw.map(|v| self.decode_column(v));

                    Ok(ClipboardEntry {
                        id: row.get(0)?,
                        content_type: row.get(1)?,
                        content,
                        html_content,
                        source_app: row.get(4)?,
                        timestamp: row.get(5)?,
                        preview,
                        is_pinned: row.get::<_, i32>(7)? == 1,
                        tags,
                        use_count: row.get(9).unwrap_or(0),
                        is_external: row.get::<_, i32>(10)? == 1,
                        pinned_order: row.get(11).unwrap_or(0),
                        source_app_path: row.get(12).unwrap_or(None),
                        note: row.get(13).unwrap_or_default(),
                        file_preview_exists: true,
                    })
                })
                .map_err(|e| e.to_string())?;

            for row in rows {
                if let Ok(entry) = row {
                    if seen.insert(entry.id) {
                        results.push(entry);
                    }
                }
            }

            // 1b) Notes are free text and live OUTSIDE the FTS index (which
            // only mirrors `content`), so a note-only hit would be invisible
            // to a trigram query. One cheap LIKE pass over `note` closes that
            // gap without rebuilding the index; the LIKE branch above already
            // covers the non-FTS path.
            if use_fts && !tag_only && results.len() < limit as usize {
                let sql_note_ids = format!(
                    "SELECT ch.id FROM clipboard_history ch
                     WHERE ch.note <> ''
                       AND ch.note LIKE ?1 ESCAPE '!'
                       AND NOT EXISTS (
                           SELECT 1 FROM entry_tags se
                           WHERE se.entry_id = ch.id
                             AND se.tag COLLATE NOCASE IN {}
                       )
                       AND (?3 IS NULL OR ch.content_type = ?3)
                     ORDER BY ch.timestamp DESC, ch.id DESC
                     LIMIT ?2",
                    sensitive_tags_sql
                );

                if let Ok(mut stmt) = conn.prepare(&sql_note_ids) {
                    let ids = stmt
                        .query_map(params![like, limit, content_type], |row| row.get::<_, i64>(0))
                        .map(|rows| rows.filter_map(Result::ok).collect::<Vec<i64>>())
                        .unwrap_or_default();

                    for id in ids {
                        if results.len() >= limit as usize {
                            break;
                        }
                        if seen.insert(id) {
                            if let Ok(Some(entry)) = self.get_entry_by_id_with_conn(&conn, id) {
                                results.push(entry);
                            }
                        }
                    }
                }
            }

            // 2) Decrypt-scan sensitive or encrypted entries (only if needed)
            if results.len() < limit as usize {
                let mut cursor_ts = i64::MAX;
                let mut cursor_id = i64::MAX;
                let batch_size = 500;
                let enc_like = format!("{}%", ENCRYPT_PREFIX);
                let sql_sensitive = format!(
                    "SELECT ch.id, ch.content_type, ch.content, ch.html_content, ch.source_app, ch.timestamp, ch.preview, ch.is_pinned, ch.tags, ch.use_count, ch.is_external, ch.pinned_order, ch.source_app_path, ch.note
                     FROM clipboard_history ch
                     WHERE (
                         EXISTS (
                             SELECT 1 FROM entry_tags se 
                             WHERE se.entry_id = ch.id 
                               AND se.tag COLLATE NOCASE IN {}
                         )
                         OR ch.content LIKE ?1 
                         OR ch.preview LIKE ?1 
                         OR ch.html_content LIKE ?1
                     )
                       AND (?5 IS NULL OR ch.content_type = ?5)
                       AND ((ch.timestamp < ?2) OR (ch.timestamp = ?2 AND ch.id < ?3))
                     ORDER BY ch.timestamp DESC, ch.id DESC
                     LIMIT ?4",
                    sensitive_tags_sql
                );

                let mut stmt = conn.prepare(&sql_sensitive).map_err(|e| e.to_string())?;
                loop {
                    let rows = stmt
                        .query_map(params![enc_like, cursor_ts, cursor_id, batch_size, content_type], |row| {
                            let tags_str: String = row.get(8).unwrap_or_else(|_| "[]".to_string());
                            Ok(ClipboardEntry {
                                id: row.get(0)?,
                                content_type: row.get(1)?,
                                content: row.get(2)?, // Encrypted
                                html_content: row.get(3).ok(),
                                source_app: row.get(4)?,
                                timestamp: row.get(5)?,
                                preview: row.get(6)?, // Encrypted
                                is_pinned: row.get::<_, i32>(7)? == 1,
                                tags: serde_json::from_str(&tags_str).unwrap_or_default(),
                                use_count: row.get(9).unwrap_or(0),
                                is_external: row.get::<_, i32>(10)? == 1,
                                pinned_order: row.get(11).unwrap_or(0),
                                source_app_path: row.get(12).unwrap_or(None),
                                note: row.get(13).unwrap_or_default(),
                                file_preview_exists: true,
                            })
                        })
                        .map_err(|e| e.to_string())?;

                    let mut batch: Vec<ClipboardEntry> = Vec::new();
                    for row in rows {
                        if let Ok(mut entry) = row {
                            entry.content = self.maybe_decrypt_text(&entry.content);
                            entry.preview = self.maybe_decrypt_text(&entry.preview);
                            if let Some(html) = entry.html_content.take() {
                                entry.html_content = Some(self.maybe_decrypt_text(&html));
                            }
                            batch.push(entry);
                        }
                    }

                    if batch.is_empty() {
                        break;
                    }

                    let (last_ts, last_id) = match batch.last() {
                        Some(last) => (last.timestamp, last.id),
                        None => break,
                    };

                    for entry in batch {
                        let matches = if tag_only {
                            entry.tags.iter().any(|t| contains_lower(t, &term))
                        } else {
                            contains_lower(&entry.content, &term)
                                || contains_lower(&entry.source_app, &term)
                                || entry.tags.iter().any(|t| contains_lower(t, &term))
                                || contains_lower(&entry.note, &term)
                        };

                        if matches && seen.insert(entry.id) {
                            results.push(entry);
                            if results.len() >= limit as usize {
                                break;
                            }
                        }
                    }

                    if results.len() >= limit as usize {
                        break;
                    }

                    cursor_ts = last_ts;
                    cursor_id = last_id;
                }
            }

            results.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.id.cmp(&a.id)));
            if results.len() > limit as usize {
                results.truncate(limit as usize);
            }
            Ok(results)
        }
    }

    fn delete(&self, id: i64, data_dir: Option<&std::path::Path>) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.delete_with_conn(&conn, id, data_dir)
    }

    fn clear(&self, data_dir: Option<&std::path::Path>) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;

        let ids: Vec<i64> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id FROM clipboard_history
                 WHERE is_pinned = 0
                   AND NOT EXISTS (SELECT 1 FROM entry_tags WHERE entry_id = clipboard_history.id)",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(|e| e.to_string())?;
            rows.filter_map(Result::ok).collect()
        };

        // Delete one-by-one so tombstones are recorded for cloud deletion sync, but in a
        // single transaction: per-row commits made clearing freeze the UI, and a mid-loop
        // failure used to leave the history half-cleared.
        {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for id in &ids {
                self.delete_with_conn(&tx, *id, data_dir)?;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }

        // VACUUM to reclaim space
        let _ = conn.execute_batch("VACUUM;");
        Ok(())
    }

    fn get_count(&self) -> Result<i64, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT COUNT(*) FROM clipboard_history")
            .map_err(|e| e.to_string())?;
        let count: i64 = stmt
            .query_row([], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        Ok(count)
    }

    fn increment_use_count(&self, id: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE clipboard_history SET use_count = use_count + 1 WHERE id = ?",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn touch_entry(&self, id: i64, timestamp: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE clipboard_history SET timestamp = ? WHERE id = ?",
            params![timestamp, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn toggle_pin(&self, id: i64, is_pinned: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.toggle_pin_with_conn(&conn, id, is_pinned)
    }

    fn update_pinned_order(&self, orders: Vec<(i64, i64)>) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        self.update_pinned_order_with_conn(&tx, orders)?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    fn get_entry_by_id(&self, id: i64) -> Result<Option<ClipboardEntry>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.get_entry_by_id_with_conn(&conn, id)
    }

    fn get_entry_by_content(
        &self,
        content: &str,
        content_type: Option<&str>,
    ) -> Result<Option<i64>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.find_by_content_with_conn(&conn, content, content_type)
    }

    fn update_entry_content(&self, id: i64, content: &str, preview: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.update_entry_content_with_conn(&conn, id, content, preview)
    }

    fn update_entry_note(&self, id: i64, note: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.update_entry_note_with_conn(&conn, id, note)
    }

    fn get_entry_content(&self, id: i64) -> Result<Option<String>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT content FROM clipboard_history WHERE id = ?")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query(params![id]).map_err(|e| e.to_string())?;
        if let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let content: String = row.get(0).map_err(|e| e.to_string())?;
            Ok(Some(self.maybe_decrypt_text(&content)))
        } else {
            Ok(None)
        }
    }

    fn get_entry_content_full(&self, id: i64) -> Result<Option<(String, String)>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.get_entry_content_full_with_conn(&conn, id)
    }

    fn get_entry_content_with_html(
        &self,
        id: i64,
    ) -> Result<Option<(String, String, Option<String>)>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        self.get_entry_content_with_html_with_conn(&conn, id)
    }
}

#[cfg(test)]
mod search_index_tests {
    use super::*;
    use crate::infrastructure::repository::migrations::run_migrations;

    fn repo() -> SqliteClipboardRepository {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        SqliteClipboardRepository::new(Arc::new(Mutex::new(conn)))
    }

    fn text_entry(content: &str, app: &str, tags: &[&str]) -> ClipboardEntry {
        ClipboardEntry {
            id: 0,
            content_type: "text".to_string(),
            content: content.to_string(),
            html_content: None,
            source_app: app.to_string(),
            source_app_path: None,
            timestamp: now_ms(),
            preview: content.chars().take(40).collect(),
            is_pinned: false,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            use_count: 0,
            is_external: false,
            pinned_order: 0,
            file_preview_exists: true,
            note: String::new(),
        }
    }

    fn ids(entries: &[ClipboardEntry]) -> Vec<i64> {
        let mut v: Vec<i64> = entries.iter().map(|e| e.id).collect();
        v.sort_unstable();
        v
    }

    #[cfg(not(feature = "portable"))]
    #[test]
    fn search_index_is_created_and_populated() {
        let repo = repo();
        repo.save(&text_entry("索引已建立并回填", "Code.exe", &[]), None)
            .unwrap();

        let conn = repo.conn.lock().unwrap();
        assert!(
            fts_index_available(&conn),
            "migration 12 must create the FTS5 index"
        );
        let indexed: i64 = conn
            .query_row("SELECT COUNT(*) FROM clipboard_fts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(indexed, 1, "new rows must reach the index");
    }

    #[test]
    fn search_matches_chinese_substring() {
        let repo = repo();
        let hit = repo
            .save(&text_entry("测试中文子串检索能力", "Code.exe", &[]), None)
            .unwrap();
        repo.save(&text_entry("unrelated ascii payload", "notepad.exe", &[]), None)
            .unwrap();

        assert_eq!(ids(&repo.search("中文子串", 10, false, None).unwrap()), vec![hit]);
    }

    #[test]
    fn search_matches_two_char_chinese_via_like_fallback() {
        let repo = repo();
        let hit = repo
            .save(&text_entry("中文检索", "Code.exe", &[]), None)
            .unwrap();
        repo.save(&text_entry("另一个条目", "notepad.exe", &[]), None)
            .unwrap();

        assert_eq!(ids(&repo.search("中文", 10, false, None).unwrap()), vec![hit]);
    }

    #[test]
    fn search_is_case_insensitive_for_ascii() {
        let repo = repo();
        let hit = repo
            .save(&text_entry("Hello World Payload", "Code.exe", &[]), None)
            .unwrap();

        assert_eq!(ids(&repo.search("hello world", 10, false, None).unwrap()), vec![hit]);
        assert_eq!(ids(&repo.search("HELLO", 10, false, None).unwrap()), vec![hit]);
    }

    #[test]
    fn search_matches_source_app() {
        let repo = repo();
        let hit = repo
            .save(&text_entry("some content", "msedge.exe", &[]), None)
            .unwrap();
        repo.save(&text_entry("other content", "notepad.exe", &[]), None)
            .unwrap();

        assert_eq!(ids(&repo.search("msedge", 10, false, None).unwrap()), vec![hit]);
    }

    #[test]
    fn search_reflects_deletion() {
        let repo = repo();
        let id = repo
            .save(&text_entry("待删除的中文条目", "Code.exe", &[]), None)
            .unwrap();
        assert_eq!(repo.search("待删除的", 10, false, None).unwrap().len(), 1);

        repo.delete(id, None).unwrap();
        assert!(
            repo.search("待删除的", 10, false, None).unwrap().is_empty(),
            "deleted rows must leave the index"
        );
    }

    #[test]
    fn search_reflects_edited_content() {
        let repo = repo();
        let id = repo
            .save(&text_entry("原始内容片段", "Code.exe", &[]), None)
            .unwrap();

        repo.update_entry_content(id, "替换后的新内容片段", "替换后的新内容片段")
            .unwrap();

        assert!(repo.search("原始内容", 10, false, None).unwrap().is_empty());
        assert_eq!(ids(&repo.search("替换后的", 10, false, None).unwrap()), vec![id]);
    }

    #[test]
    fn tag_only_search_matches_short_chinese_tag() {
        let repo = repo();
        let hit = repo
            .save(&text_entry("带标签的条目内容", "Code.exe", &["网站"]), None)
            .unwrap();
        repo.save(&text_entry("另一个条目内容", "Code.exe", &[]), None)
            .unwrap();

        assert_eq!(ids(&repo.search("网站", 10, true, None).unwrap()), vec![hit]);
    }

    #[test]
    fn search_still_reaches_sensitive_entries() {
        let repo = repo();
        let hit = repo
            .save(
                &text_entry("身份证 110101199003074321", "Code.exe", &["sensitive"]),
                None,
            )
            .unwrap();

        assert_eq!(
            ids(&repo.search("110101199003", 10, false, None).unwrap()),
            vec![hit],
            "encrypted entries must stay reachable through the decrypt-scan"
        );
    }

    #[test]
    fn search_tolerates_fts_operator_characters() {
        let repo = repo();
        repo.save(&text_entry("100% coverage report", "Code.exe", &[]), None)
            .unwrap();

        for query in ["100%", "a_b", "\"quoted\"", "NEAR(", "*", "  ", "%%"] {
            repo.search(query, 10, false, None)
                .unwrap_or_else(|e| panic!("query {query:?} must not error: {e}"));
        }
    }

    #[test]
    fn empty_query_returns_nothing() {
        let repo = repo();
        repo.save(&text_entry("任意内容", "Code.exe", &[]), None)
            .unwrap();

        assert!(repo.search("", 10, false, None).unwrap().is_empty());
        assert!(repo.search("   ", 10, false, None).unwrap().is_empty());
    }

    #[test]
    fn a_hit_beyond_the_unicode_preview_cutoff_keeps_the_full_saved_body() {
        let repo = repo();
        let prefix = "字😀".repeat(1000);
        let full = format!("{prefix}tailword");
        let hit = repo.save(&text_entry(&full, "Editor", &[]), None).unwrap();
        let mut results = repo.search("tailword", 1, false, None).unwrap();
        let row = crate::services::clipboard::truncate_entry_for_ui(results.pop().unwrap());
        assert_eq!(row.id, hit);
        assert_eq!(row.content, format!("{prefix}... [Truncated for speed]"));
        assert_eq!(repo.get_entry_content(hit).unwrap().as_deref(), Some(full.as_str()));
        let exact = text_entry(&prefix, "Editor", &[]);
        assert_eq!(crate::services::clipboard::truncate_entry_for_ui(exact).content, prefix);
    }

    #[test]
    fn type_and_literal_filters_apply_before_the_result_limit() {
        let repo = repo();
        let mut first = text_entry("target %_! ending", "Editor", &["Work", "WorkExtra"]);
        first.timestamp = 1;
        let hit = repo.save(&first, None).unwrap();
        repo.update_entry_note(hit, "Release note").unwrap();
        let mut newer = text_entry("target xx!", "Editor", &[]);
        newer.content_type = "code".into();
        repo.save(&newer, None).unwrap();
        for query in ["%", "_", "%_!", "target", "ta", "release"] {
            assert_eq!(ids(&repo.search(query, 1, false, Some("text")).unwrap()), vec![hit]);
        }
        for query in ["%", "_", "%_!"] {
            assert_eq!(ids(&repo.search(query, 1, false, None).unwrap()), vec![hit]);
        }
        assert_eq!(ids(&repo.search("Work", 5, true, None).unwrap()), vec![hit]);
        assert!(repo.search("release", 1, false, Some("code")).unwrap().is_empty());
    }

    #[test]
    fn search_respects_limit() {
        let repo = repo();
        for i in 0..8 {
            repo.save(&text_entry(&format!("批量条目 {i}"), "Code.exe", &[]), None)
                .unwrap();
        }

        assert_eq!(repo.search("批量条目", 3, false, None).unwrap().len(), 3);
    }
}
