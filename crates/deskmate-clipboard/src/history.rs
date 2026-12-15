//! Clipboard history in the encrypted database: recording, search, pinning and
//! retention.

use deskmate_core::storage::{Database, search_as_you_type_query};
use rusqlite::{OptionalExtension, params};

use crate::capture::{Kind, NewItem};

/// How many characters of text the popup gets per item.
const PREVIEW_CHARS: i64 = 400;

/// One row of the popup's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSummary {
    pub id: i64,
    pub kind: Kind,
    /// The start of the text (up to 400 characters).
    pub preview: String,
    pub source_name: Option<String>,
    pub created_at: i64,
    pub last_used_at: i64,
    pub pinned: bool,
    /// Thumbnail PNG for images.
    pub thumbnail: Option<Vec<u8>>,
    /// Not saved: a likely secret, kept in memory only.
    pub secret: bool,
}

/// Everything needed to paste an item back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullItem {
    pub id: i64,
    pub kind: Kind,
    pub text: String,
    pub formats: Vec<(String, Vec<u8>)>,
}

impl FullItem {
    pub fn format(&self, name: &str) -> Option<&[u8]> {
        self.formats
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.as_slice())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub items: u64,
    pub pinned: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub max_items: u32,
    pub max_age_days: Option<u32>,
}

#[derive(Debug)]
pub struct History {
    db: Database,
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

impl History {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Records an item, or moves an identical earlier one to the top (keeping
    /// its pin) and refreshes its formats. Returns the item's id.
    pub fn record(&mut self, item: &NewItem, now_ms: i64) -> rusqlite::Result<i64> {
        let tx = self.db.connection_mut().transaction()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM clip_items WHERE content_hash = ?1",
                [&item.hash],
                |r| r.get(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => {
                tx.execute(
                    "UPDATE clip_items SET last_used_at = ?2, kind = ?3, source_app = ?4,
                         source_name = ?5, preview = ?6, size_bytes = ?7
                     WHERE id = ?1",
                    params![
                        id,
                        now_ms,
                        item.kind.as_str(),
                        item.source_path,
                        item.source_name,
                        item.preview,
                        item.size_bytes as i64
                    ],
                )?;
                tx.execute("DELETE FROM clip_formats WHERE item_id = ?1", [id])?;
                id
            }
            None => {
                tx.execute(
                    "INSERT INTO clip_items (created_at, last_used_at, kind, source_app, source_name,
                         text, preview, size_bytes, content_hash)
                     VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        now_ms,
                        item.kind.as_str(),
                        item.source_path,
                        item.source_name,
                        item.text,
                        item.preview,
                        item.size_bytes as i64,
                        item.hash
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };
        for (format, data) in &item.formats {
            tx.execute(
                "INSERT INTO clip_formats (item_id, format, data) VALUES (?1, ?2, ?3)",
                params![id, format, data],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Items for the popup, newest first. With a query, only items containing
    /// every word (as a word prefix) are returned.
    pub fn list(
        &self,
        query: &str,
        pinned_only: bool,
        limit: usize,
    ) -> rusqlite::Result<Vec<ItemSummary>> {
        let conn = self.db.connection();
        let columns = format!(
            "i.id, i.kind, substr(i.text, 1, {PREVIEW_CHARS}), i.source_name, i.created_at,
             i.last_used_at, i.pinned, i.preview"
        );
        let pinned = if pinned_only { "AND i.pinned = 1" } else { "" };
        let map = |r: &rusqlite::Row<'_>| {
            Ok(ItemSummary {
                id: r.get(0)?,
                kind: Kind::parse(&r.get::<_, String>(1)?),
                preview: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                source_name: r.get(3)?,
                created_at: r.get(4)?,
                last_used_at: r.get(5)?,
                pinned: r.get(6)?,
                thumbnail: r.get(7)?,
                secret: false,
            })
        };
        match search_as_you_type_query(query) {
            Some(fts) => {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {columns} FROM clip_search s JOIN clip_items i ON i.id = s.rowid
                     WHERE clip_search MATCH ?1 {pinned}
                     ORDER BY i.last_used_at DESC, i.id DESC LIMIT ?2"
                ))?;
                stmt.query_map(params![fts, limit as i64], map)?.collect()
            }
            None => {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {columns} FROM clip_items i WHERE 1 {pinned}
                     ORDER BY i.last_used_at DESC, i.id DESC LIMIT ?1"
                ))?;
                stmt.query_map(params![limit as i64], map)?.collect()
            }
        }
    }

    pub fn get(&self, id: i64) -> rusqlite::Result<Option<FullItem>> {
        let conn = self.db.connection();
        let Some((kind, text)) = conn
            .query_row(
                "SELECT kind, text FROM clip_items WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        Kind::parse(&r.get::<_, String>(0)?),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut stmt =
            conn.prepare_cached("SELECT format, data FROM clip_formats WHERE item_id = ?1")?;
        let formats = stmt
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(FullItem {
            id,
            kind,
            text,
            formats,
        }))
    }

    /// Pictures whose text hasn't been read yet, most recently used first.
    pub fn needing_ocr(&self, limit: usize) -> rusqlite::Result<Vec<i64>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM clip_items WHERE kind = 'image' AND ocr_done = 0
             ORDER BY last_used_at DESC, id DESC LIMIT ?1",
        )?;
        stmt.query_map([limit as i64], |r| r.get(0))?.collect()
    }

    /// The PNG of a picture item.
    pub fn png(&self, id: i64) -> rusqlite::Result<Option<Vec<u8>>> {
        self.db
            .connection()
            .query_row(
                "SELECT data FROM clip_formats WHERE item_id = ?1 AND format = ?2",
                params![id, crate::capture::format::PNG],
                |r| r.get(0),
            )
            .optional()
    }

    /// Saves the text read from a picture (empty if there was none) after
    /// its first line ("Image 400 × 100"), where search finds it.
    pub fn set_ocr_text(&self, id: i64, text: &str) -> rusqlite::Result<bool> {
        let text = text.trim();
        Ok(self.db.connection().execute(
            "UPDATE clip_items
             SET text = CASE WHEN ?2 = '' THEN text ELSE text || char(10) || ?2 END,
                 ocr_done = 1
             WHERE id = ?1 AND kind = 'image' AND ocr_done = 0",
            params![id, text],
        )? > 0)
    }

    /// Marks an item as just used (it moves to the top).
    pub fn touch(&self, id: i64, now_ms: i64) -> rusqlite::Result<()> {
        self.db.connection().execute(
            "UPDATE clip_items SET last_used_at = ?2 WHERE id = ?1",
            params![id, now_ms],
        )?;
        Ok(())
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> rusqlite::Result<()> {
        self.db.connection().execute(
            "UPDATE clip_items SET pinned = ?2 WHERE id = ?1",
            params![id, pinned],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self
            .db
            .connection()
            .execute("DELETE FROM clip_items WHERE id = ?1", [id])?
            > 0)
    }

    /// Deletes every unpinned item, and the pinned ones too if asked. Returns
    /// how many were deleted.
    pub fn clear(&mut self, include_pinned: bool) -> rusqlite::Result<usize> {
        let sql = if include_pinned {
            "DELETE FROM clip_items"
        } else {
            "DELETE FROM clip_items WHERE pinned = 0"
        };
        // `secure_delete` is on, so the deleted content is overwritten on disk.
        self.db.connection().execute(sql, [])
    }

    /// The most recently recorded item, if it was recorded at or after
    /// `since_ms` from `source_path`: used when an app clears the clipboard.
    pub fn latest_from(&self, source_path: &str, since_ms: i64) -> rusqlite::Result<Option<i64>> {
        self.db
            .connection()
            .query_row(
                "SELECT id, source_app, created_at, pinned FROM clip_items
                 ORDER BY last_used_at DESC, id DESC LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()
            .map(|row| {
                row.and_then(|(id, source, created, pinned)| {
                    (source
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(source_path))
                        && created >= since_ms
                        && !pinned)
                        .then_some(id)
                })
            })
    }

    /// Deletes unpinned items beyond the newest `max_items`, and unpinned items
    /// older than `max_age_days`. Returns how many were deleted.
    pub fn enforce(&self, retention: Retention, now_ms: i64) -> rusqlite::Result<usize> {
        let conn = self.db.connection();
        let mut n = conn.execute(
            "DELETE FROM clip_items WHERE pinned = 0 AND id NOT IN (
                 SELECT id FROM clip_items WHERE pinned = 0
                 ORDER BY last_used_at DESC, id DESC LIMIT ?1)",
            [i64::from(retention.max_items)],
        )?;
        if let Some(days) = retention.max_age_days {
            n += conn.execute(
                "DELETE FROM clip_items WHERE pinned = 0 AND last_used_at < ?1",
                [now_ms - i64::from(days) * DAY_MS],
            )?;
        }
        Ok(n)
    }

    pub fn stats(&self) -> rusqlite::Result<Stats> {
        self.db.connection().query_row(
            "SELECT count(*), coalesce(sum(pinned), 0), coalesce(sum(size_bytes), 0) FROM clip_items",
            [],
            |r| {
                Ok(Stats {
                    items: r.get::<_, i64>(0)? as u64,
                    pinned: r.get::<_, i64>(1)? as u64,
                    bytes: r.get::<_, i64>(2)? as u64,
                })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{self, Decision, Rules, Snapshot, SourceApp};
    use deskmate_core::crypto::DbKey;

    fn history() -> History {
        History::new(Database::open_in_memory(&DbKey::from_bytes([7; 32])).unwrap())
    }

    fn item(text: &str) -> NewItem {
        let snap = Snapshot {
            text: Some(text.into()),
            source: SourceApp {
                path: Some(r"C:\Windows\notepad.exe".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        match capture::decide(snap, &Rules::default()) {
            Decision::Store(i) => i,
            other => panic!("{other:?}"),
        }
    }

    fn texts(items: &[ItemSummary]) -> Vec<&str> {
        items.iter().map(|i| i.preview.as_str()).collect()
    }

    #[test]
    fn record_dedupe_and_list() {
        let mut h = history();
        let a = h.record(&item("alpha one"), 1).unwrap();
        h.record(&item("beta two"), 2).unwrap();
        let again = h.record(&item("alpha one"), 3).unwrap();
        assert_eq!(a, again, "same content, same item");
        let all = h.list("", false, 10).unwrap();
        assert_eq!(texts(&all), ["alpha one", "beta two"]);
        assert_eq!(all[0].source_name.as_deref(), Some("notepad"));
        assert_eq!(texts(&h.list("bet", false, 10).unwrap()), ["beta two"]);
        assert_eq!(h.stats().unwrap().items, 2);
    }

    #[test]
    fn rich_formats_are_kept_and_replaced() {
        let mut h = history();
        let mut rich = item("hello");
        rich.kind = Kind::Rich;
        rich.formats = vec![("html".into(), b"<b>hello</b>".to_vec())];
        let id = h.record(&rich, 1).unwrap();
        let full = h.get(id).unwrap().unwrap();
        assert_eq!(full.kind, Kind::Rich);
        assert_eq!(full.format("html"), Some(&b"<b>hello</b>"[..]));
        // Copying the same words as plain text: still one item, now plain.
        h.record(&item("hello"), 2).unwrap();
        let full = h.get(id).unwrap().unwrap();
        assert_eq!(full.kind, Kind::Text);
        assert!(full.formats.is_empty());
        assert_eq!(h.get(999).unwrap(), None);
    }

    #[test]
    fn pins_survive_clear_and_retention() {
        let mut h = history();
        let pinned = h.record(&item("keep me"), 1).unwrap();
        h.set_pinned(pinned, true).unwrap();
        for i in 0..10 {
            h.record(&item(&format!("item {i}")), 10 + i).unwrap();
        }
        let removed = h
            .enforce(
                Retention {
                    max_items: 3,
                    max_age_days: None,
                },
                100,
            )
            .unwrap();
        assert_eq!(removed, 7);
        let left = h.list("", false, 50).unwrap();
        assert_eq!(texts(&left), ["item 9", "item 8", "item 7", "keep me"]);
        assert_eq!(texts(&h.list("", true, 50).unwrap()), ["keep me"]);

        let now = 40 * DAY_MS;
        h.touch(pinned, 0).unwrap();
        h.record(&item("recent"), now - DAY_MS).unwrap();
        h.enforce(
            Retention {
                max_items: 100,
                max_age_days: Some(7),
            },
            now,
        )
        .unwrap();
        assert_eq!(
            texts(&h.list("", false, 50).unwrap()),
            ["recent", "keep me"]
        );

        assert_eq!(h.clear(false).unwrap(), 1);
        assert_eq!(texts(&h.list("", false, 50).unwrap()), ["keep me"]);
        assert_eq!(h.clear(true).unwrap(), 1);
        assert_eq!(h.stats().unwrap(), Stats::default());
    }

    #[test]
    fn latest_from_only_matches_the_newest_unpinned_item() {
        let mut h = history();
        let mut from_chrome = item("from the browser");
        from_chrome.source_path = Some(r"C:\Chrome\chrome.exe".into());
        let id = h.record(&from_chrome, 100).unwrap();
        assert_eq!(
            h.latest_from(r"c:\chrome\CHROME.exe", 50).unwrap(),
            Some(id)
        );
        assert_eq!(
            h.latest_from(r"c:\chrome\chrome.exe", 150).unwrap(),
            None,
            "too old"
        );
        assert_eq!(h.latest_from("notepad.exe", 50).unwrap(), None, "other app");
        h.record(&item("something newer"), 200).unwrap();
        assert_eq!(h.latest_from(r"C:\Chrome\chrome.exe", 50).unwrap(), None);
        assert!(h.delete(id).unwrap());
        assert!(!h.delete(id).unwrap());
    }

    #[test]
    fn text_read_from_pictures_is_searchable() {
        let mut h = history();
        let mut pic = item("Image 10 × 10");
        pic.kind = Kind::Image;
        pic.formats = vec![(crate::capture::format::PNG.into(), vec![1, 2, 3])];
        pic.hash = b"pic".to_vec();
        let id = h.record(&pic, 1).unwrap();
        h.record(&item("plain words"), 2).unwrap();
        assert_eq!(h.needing_ocr(10).unwrap(), [id]);
        assert_eq!(h.png(id).unwrap(), Some(vec![1, 2, 3]));
        assert!(h.set_ocr_text(id, " Invoice 4471\nTotal due ").unwrap());
        assert!(!h.set_ocr_text(id, "again").unwrap(), "only once");
        assert!(h.needing_ocr(10).unwrap().is_empty());
        let found = h.list("invoice", false, 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, id);
        assert_eq!(
            h.get(id).unwrap().unwrap().text,
            "Image 10 × 10\nInvoice 4471\nTotal due"
        );
    }

    #[test]
    fn deleting_removes_formats_and_search_entries() {
        let mut h = history();
        let mut rich = item("searchable words");
        rich.formats = vec![("html".into(), b"x".to_vec())];
        let id = h.record(&rich, 1).unwrap();
        h.delete(id).unwrap();
        assert!(h.list("searchable", false, 10).unwrap().is_empty());
        let formats: i64 =
            h.db.connection()
                .query_row("SELECT count(*) FROM clip_formats", [], |r| r.get(0))
                .unwrap();
        assert_eq!(formats, 0, "ON DELETE CASCADE");
    }
}
