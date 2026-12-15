//! The encrypted SQLite database (SQLCipher), holding clipboard history and usage
//! stats. The whole file is encrypted, so full-text search (FTS5) works on the
//! data without ever writing plaintext to disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;

use crate::crypto::DbKey;

/// Schema migrations, applied in order. `PRAGMA user_version` records how many ran.
/// Never edit a migration that has shipped; add a new one.
const MIGRATIONS: &[&str] = &[
    // 1: clipboard history with full-text search, and daily app usage.
    r#"
    CREATE TABLE clip_items (
        id            INTEGER PRIMARY KEY,
        created_at    INTEGER NOT NULL,          -- unix ms
        last_used_at  INTEGER NOT NULL,          -- unix ms
        kind          TEXT    NOT NULL CHECK (kind IN ('text', 'rich', 'image', 'files')),
        source_app    TEXT,                      -- process path or AppUserModelID
        pinned        INTEGER NOT NULL DEFAULT 0,
        text          TEXT,                      -- plain text / plain copy / OCR text / file names
        payload       BLOB,                      -- rich formats (HTML, RTF), small images
        payload_file  TEXT,                      -- large image: encrypted file in images/
        content_hash  BLOB    NOT NULL UNIQUE    -- for de-duplicating repeated copies
    );
    CREATE INDEX clip_items_order ON clip_items (pinned DESC, last_used_at DESC);

    CREATE VIRTUAL TABLE clip_search USING fts5 (
        text,
        content = 'clip_items',
        content_rowid = 'id',
        tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER clip_items_ai AFTER INSERT ON clip_items BEGIN
        INSERT INTO clip_search (rowid, text) VALUES (new.id, new.text);
    END;
    CREATE TRIGGER clip_items_ad AFTER DELETE ON clip_items BEGIN
        INSERT INTO clip_search (clip_search, rowid, text) VALUES ('delete', old.id, old.text);
    END;
    CREATE TRIGGER clip_items_au AFTER UPDATE OF text ON clip_items BEGIN
        INSERT INTO clip_search (clip_search, rowid, text) VALUES ('delete', old.id, old.text);
        INSERT INTO clip_search (rowid, text) VALUES (new.id, new.text);
    END;

    CREATE TABLE app_usage (
        day      INTEGER NOT NULL,               -- days since 1970-01-01, local time
        app      TEXT    NOT NULL,               -- process path or AppUserModelID
        seconds  INTEGER NOT NULL DEFAULT 0,     -- time in the foreground
        PRIMARY KEY (day, app)
    ) WITHOUT ROWID;
    "#,
    // 2: clipboard formats kept for pasting back, thumbnails and sizes.
    // (v1's `payload` and `payload_file` columns are unused: every format lives in
    // `clip_formats`, inside the encrypted database.)
    r#"
    ALTER TABLE clip_items ADD COLUMN preview BLOB;                       -- thumbnail PNG (images)
    ALTER TABLE clip_items ADD COLUMN size_bytes INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE clip_items ADD COLUMN source_name TEXT;                   -- e.g. "Microsoft Edge"
    CREATE INDEX clip_items_created ON clip_items (created_at);

    CREATE TABLE clip_formats (
        item_id  INTEGER NOT NULL REFERENCES clip_items (id) ON DELETE CASCADE,
        format   TEXT    NOT NULL,                -- 'html', 'rtf', 'png'
        data     BLOB    NOT NULL,
        PRIMARY KEY (item_id, format)
    ) WITHOUT ROWID;
    "#,
    // 3: text read from pictures (OCR) is appended to an image's `text`, so
    // search finds it; `ocr_done` records that it has been tried.
    r#"
    ALTER TABLE clip_items ADD COLUMN ocr_done INTEGER NOT NULL DEFAULT 0;
    "#,
];

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("the database key is wrong, or the file is not a Deskmate database")]
    WrongKeyOrNotADatabase,
    #[error("this build of SQLite has no encryption support (SQLCipher is missing)")]
    NoEncryption,
    #[error(
        "the database was created by a newer version of Deskmate (schema {found}, this version knows {known})"
    )]
    TooNew { found: usize, known: usize },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// An open, unlocked, migrated database.
#[derive(Debug)]
pub struct Database {
    conn: Connection,
}

impl Database {
    /// Opens (or creates) the encrypted database at `path` with `key`, then brings
    /// the schema up to date.
    pub fn open(path: &Path, key: &DbKey) -> Result<Self, StorageError> {
        let conn = Connection::open(path)?;
        Self::unlock(conn, key)
    }

    /// An encrypted in-memory database (tests).
    pub fn open_in_memory(key: &DbKey) -> Result<Self, StorageError> {
        Self::unlock(Connection::open_in_memory()?, key)
    }

    fn unlock(conn: Connection, key: &DbKey) -> Result<Self, StorageError> {
        // Fail loudly if this SQLite can't encrypt, rather than writing plaintext.
        let cipher: Option<String> = conn
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })?;
        if cipher.is_none() {
            return Err(StorageError::NoEncryption);
        }
        // SQLCipher otherwise prints decryption errors to stderr; Deskmate reports them itself.
        let _ = conn.execute_batch("PRAGMA cipher_log_level = NONE;");
        // Raw 256-bit key, so SQLCipher skips its password-stretching step.
        let hex = key.to_hex();
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex.as_str()))?;
        // The key is only checked on first read.
        match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        }) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::NotADatabase =>
            {
                return Err(StorageError::WrongKeyOrNotADatabase);
            }
            Err(e) => return Err(e.into()),
        }
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;",
        )?;
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&mut self) -> Result<(), StorageError> {
        let current: usize =
            self.conn
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
        if current > MIGRATIONS.len() {
            return Err(StorageError::TooNew {
                found: current,
                known: MIGRATIONS.len(),
            });
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            tx.commit()?;
            tracing::info!(version = i + 1, "database migrated");
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<usize, StorageError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// The SQLCipher version in use, for the About page and bug reports.
    pub fn cipher_version(&self) -> Result<String, StorageError> {
        Ok(self
            .conn
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))?)
    }

    /// Direct access for the module crates' stores.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// Opens connections to the database. Each module that stores data opens its
/// own connection on its own thread (SQLite in WAL mode handles several).
#[derive(Clone)]
pub struct DatabaseOpener {
    path: PathBuf,
    key: Arc<DbKey>,
}

impl std::fmt::Debug for DatabaseOpener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseOpener")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl DatabaseOpener {
    pub fn new(path: PathBuf, key: DbKey) -> Self {
        Self {
            path,
            key: Arc::new(key),
        }
    }

    pub fn open(&self) -> Result<Database, StorageError> {
        Database::open(&self.path, &self.key)
    }
}

/// Turns what the user typed into an FTS5 prefix query: every word must match the
/// start of a word in the item ("hel wor" finds "hello world"). Quotes are escaped
/// so no input can break the query.
pub fn search_as_you_type_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn key(b: u8) -> DbKey {
        DbKey::from_bytes([b; 32])
    }

    fn insert_text(db: &Database, i: i64, text: &str) {
        db.connection()
            .execute(
                "INSERT INTO clip_items (created_at, last_used_at, kind, text, content_hash)
                 VALUES (?1, ?1, 'text', ?2, ?3)",
                rusqlite::params![i, text, i.to_le_bytes().to_vec()],
            )
            .unwrap();
    }

    fn search(db: &Database, input: &str) -> Vec<i64> {
        let q = search_as_you_type_query(input).unwrap();
        let mut stmt = db
            .connection()
            .prepare_cached(
                "SELECT rowid FROM clip_search WHERE clip_search MATCH ?1 ORDER BY rank LIMIT 50",
            )
            .unwrap();
        stmt.query_map([q], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn sqlcipher_is_linked() {
        let db = Database::open_in_memory(&key(1)).unwrap();
        assert!(!db.cipher_version().unwrap().is_empty());
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn file_is_encrypted_and_needs_the_right_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deskmate.db");
        {
            let db = Database::open(&path, &key(1)).unwrap();
            insert_text(&db, 1, "a very recognisable secret phrase");
            db.connection()
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            !bytes.windows(15).any(|w| w == b"recognisable se"),
            "plaintext on disk"
        );
        assert!(
            !bytes.starts_with(b"SQLite format 3"),
            "header not encrypted"
        );

        assert!(matches!(
            Database::open(&path, &key(2)),
            Err(StorageError::WrongKeyOrNotADatabase)
        ));
        let db = Database::open(&path, &key(1)).unwrap();
        assert_eq!(search(&db, "recog"), vec![1]);
    }

    #[test]
    fn fts5_prefix_search_and_triggers() {
        let db = Database::open_in_memory(&key(1)).unwrap();
        insert_text(&db, 1, "Hello world");
        insert_text(&db, 2, "Café menu, crème brûlée");
        insert_text(&db, 3, "say \"hi\" to everyone");
        assert_eq!(search(&db, "hel wor"), vec![1]);
        assert_eq!(search(&db, "creme"), vec![2], "diacritics are ignored");
        assert_eq!(
            search(&db, "\"hi"),
            vec![3],
            "quotes in input can't break the query"
        );
        db.connection()
            .execute("UPDATE clip_items SET text = 'goodbye' WHERE id = 1", [])
            .unwrap();
        assert!(search(&db, "hello").is_empty());
        assert_eq!(search(&db, "good"), vec![1]);
        db.connection()
            .execute("DELETE FROM clip_items WHERE id = 1", [])
            .unwrap();
        assert!(search(&db, "good").is_empty());
        assert_eq!(search_as_you_type_query("   "), None);
    }

    #[test]
    fn rejects_databases_from_newer_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deskmate.db");
        {
            let db = Database::open(&path, &key(1)).unwrap();
            db.connection()
                .execute_batch("PRAGMA user_version = 999")
                .unwrap();
        }
        assert!(matches!(
            Database::open(&path, &key(1)),
            Err(StorageError::TooNew { .. })
        ));
    }

    /// Spike: search speed over 10,000 items (plan target: under 30 ms per update).
    #[test]
    fn search_speed_at_10k_items() {
        let mut db = Database::open_in_memory(&key(1)).unwrap();
        let words = [
            "invoice",
            "meeting",
            "password",
            "rust",
            "deskmate",
            "window",
            "layout",
            "startup",
            "clipboard",
            "monitor",
            "github",
            "release",
            "notes",
            "draft",
            "email",
        ];
        let tx = db.connection_mut().transaction().unwrap();
        for i in 0..10_000i64 {
            let text = format!(
                "{} {} {} item number {i} with some longer filler text to make it realistic",
                words[i as usize % words.len()],
                words[(i as usize * 7) % words.len()],
                words[(i as usize * 13) % words.len()],
            );
            tx.execute(
                "INSERT INTO clip_items (created_at, last_used_at, kind, text, content_hash)
                 VALUES (?1, ?1, 'text', ?2, ?3)",
                rusqlite::params![i, text, i.to_le_bytes().to_vec()],
            )
            .unwrap();
        }
        tx.commit().unwrap();

        let mut worst = std::time::Duration::ZERO;
        for input in [
            "d",
            "de",
            "des",
            "desk",
            "deskm",
            "deskmate",
            "deskmate dra",
            "item 99",
        ] {
            let start = Instant::now();
            let hits = search(&db, input);
            worst = worst.max(start.elapsed());
            assert!(!hits.is_empty(), "no hits for {input:?}");
        }
        eprintln!("worst search time over 10k items: {worst:?}");
        // Generous bound so slow CI machines and debug builds don't flake.
        assert!(worst.as_millis() < 500, "search too slow: {worst:?}");
    }
}
