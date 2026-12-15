//! Lightweight text snippets ("Messages") exchanged between paired devices.
//!
//! Supports three storage backends:
//! - `Ephemeral`: in-memory ring bounded at [`EPHEMERAL_MAX_MESSAGES`] (200)
//! - `Database`: SQLite database bounded at [`PERSISTENT_MAX_MESSAGES`] (1000)
//! - `Markdown`: individual `.md` files bounded at [`PERSISTENT_MAX_MESSAGES`] (1000)

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{ArmadaError, Result};
use crate::identity::atomic_write;
use crate::protocol::MAX_TEXT_MESSAGE_BYTES;

/// Maximum number of message records retained in ephemeral in-memory history.
pub const EPHEMERAL_MAX_MESSAGES: usize = 200;

/// Legacy alias for [`EPHEMERAL_MAX_MESSAGES`].
pub const MAX_MESSAGE_HISTORY: usize = EPHEMERAL_MAX_MESSAGES;

/// Maximum number of message records retained by persistent backends (SQLite / Markdown).
pub const PERSISTENT_MAX_MESSAGES: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MessageStorageMode {
    #[default]
    Ephemeral,
    Database,
    Markdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDirection {
    Incoming,
    Outgoing,
}

impl MessageDirection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Incoming => "incoming",
            Self::Outgoing => "outgoing",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "incoming" => Some(Self::Incoming),
            "outgoing" => Some(Self::Outgoing),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: String,
    pub device_id: String,
    pub direction: MessageDirection,
    pub text: String,
    pub timestamp_ms: i64,
}

/// Validate snippet text: non-empty (`1..=MAX_TEXT_MESSAGE_BYTES` UTF-8 bytes).
pub fn validate_message_text(text: &str) -> Result<()> {
    if text.is_empty() {
        return Err(ArmadaError::InvalidState("message text is empty".into()));
    }
    if text.len() > MAX_TEXT_MESSAGE_BYTES {
        return Err(ArmadaError::InvalidState(format!(
            "message text too long ({} > {MAX_TEXT_MESSAGE_BYTES} bytes)",
            text.len()
        )));
    }
    Ok(())
}

pub trait MessageStore: Send + Sync {
    fn append(&mut self, record: MessageRecord, peer_name: Option<&str>) -> Result<()>;
    fn list(&self, device_id: Option<&str>) -> Vec<MessageRecord>;
    fn clear(&mut self) -> Result<()>;
    fn max_messages(&self) -> usize;
}

/// In-memory bounded ring buffer (used for `Ephemeral` mode).
#[derive(Debug)]
pub struct MessageHistory {
    records: VecDeque<MessageRecord>,
    max_messages: usize,
}

impl Default for MessageHistory {
    fn default() -> Self {
        Self::new(EPHEMERAL_MAX_MESSAGES)
    }
}

impl MessageHistory {
    pub fn new(max_messages: usize) -> Self {
        Self {
            records: VecDeque::new(),
            max_messages: max_messages.max(1),
        }
    }

    pub fn with_initial(max_messages: usize, initial: Vec<MessageRecord>) -> Self {
        let mut store = Self::new(max_messages);
        for rec in initial {
            store.push(rec);
        }
        store
    }

    pub fn push(&mut self, record: MessageRecord) {
        self.records.push_back(record);
        while self.records.len() > self.max_messages {
            self.records.pop_front();
        }
    }

    /// Oldest first. When `device_id` is `Some`, only that peer's messages.
    pub fn list(&self, device_id: Option<&str>) -> Vec<MessageRecord> {
        self.records
            .iter()
            .filter(|r| device_id.map_or(true, |d| r.device_id == d))
            .cloned()
            .collect()
    }

    pub fn clear(&mut self) {
        self.records.clear();
    }
}

impl MessageStore for MessageHistory {
    fn append(&mut self, record: MessageRecord, _peer_name: Option<&str>) -> Result<()> {
        self.push(record);
        Ok(())
    }

    fn list(&self, device_id: Option<&str>) -> Vec<MessageRecord> {
        MessageHistory::list(self, device_id)
    }

    fn clear(&mut self) -> Result<()> {
        MessageHistory::clear(self);
        Ok(())
    }

    fn max_messages(&self) -> usize {
        self.max_messages
    }
}

fn sqlite_err(e: rusqlite::Error) -> ArmadaError {
    ArmadaError::Storage(e.to_string())
}

/// SQLite-backed message store retaining up to `max_messages` newest records.
pub struct SqliteMessageStore {
    conn: Mutex<Connection>,
    max_messages: usize,
}

impl SqliteMessageStore {
    pub fn open(db_path: &Path, max_messages: usize) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(db_path).map_err(sqlite_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS messages (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 id TEXT NOT NULL UNIQUE,
                 device_id TEXT NOT NULL,
                 direction TEXT NOT NULL,
                 text TEXT NOT NULL,
                 timestamp_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_messages_ts ON messages(timestamp_ms, seq);
             CREATE INDEX IF NOT EXISTS idx_messages_device ON messages(device_id, timestamp_ms, seq);",
        )
        .map_err(sqlite_err)?;

        let store = Self {
            conn: Mutex::new(conn),
            max_messages: max_messages.max(1),
        };
        store.prune_excess()?;
        Ok(store)
    }

    fn prune_excess(&self) -> Result<()> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "DELETE FROM messages WHERE seq NOT IN (
                 SELECT seq FROM messages ORDER BY timestamp_ms DESC, seq DESC LIMIT ?1
             )",
            params![self.max_messages as i64],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }
}

impl MessageStore for SqliteMessageStore {
    fn append(&mut self, record: MessageRecord, _peer_name: Option<&str>) -> Result<()> {
        let mut conn = self.conn.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction().map_err(sqlite_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO messages (id, device_id, direction, text, timestamp_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                record.id,
                record.device_id,
                record.direction.as_str(),
                record.text,
                record.timestamp_ms,
            ],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            "DELETE FROM messages WHERE seq NOT IN (
                 SELECT seq FROM messages ORDER BY timestamp_ms DESC, seq DESC LIMIT ?1
             )",
            params![self.max_messages as i64],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    fn list(&self, device_id: Option<&str>) -> Vec<MessageRecord> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<MessageRecord> {
            let dir_raw: String = row.get(2)?;
            let direction =
                MessageDirection::from_str(&dir_raw).unwrap_or(MessageDirection::Incoming);
            Ok(MessageRecord {
                id: row.get(0)?,
                device_id: row.get(1)?,
                direction,
                text: row.get(3)?,
                timestamp_ms: row.get(4)?,
            })
        };

        let mut out = Vec::new();
        if let Some(dev) = device_id {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, device_id, direction, text, timestamp_ms
                 FROM messages WHERE device_id = ?1 ORDER BY timestamp_ms ASC, seq ASC",
            ) {
                if let Ok(rows) = stmt.query_map(params![dev], map_row) {
                    for r in rows.flatten() {
                        out.push(r);
                    }
                }
            }
        } else if let Ok(mut stmt) = conn.prepare(
            "SELECT id, device_id, direction, text, timestamp_ms
             FROM messages ORDER BY timestamp_ms ASC, seq ASC",
        ) {
            if let Ok(rows) = stmt.query_map([], map_row) {
                for r in rows.flatten() {
                    out.push(r);
                }
            }
        }
        out
    }

    fn clear(&mut self) -> Result<()> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute("DELETE FROM messages", [])
            .map_err(sqlite_err)?;
        let _: Option<i64> = conn
            .query_row("SELECT 1", [], |r| r.get(0))
            .optional()
            .map_err(sqlite_err)?;
        Ok(())
    }

    fn max_messages(&self) -> usize {
        self.max_messages
    }
}

/// Directory-backed Markdown store saving one `.md` file per message and rotating past `max_messages`.
pub struct MarkdownMessageStore {
    dir: PathBuf,
    max_messages: usize,
    entries: Vec<(PathBuf, MessageRecord)>,
}

impl MarkdownMessageStore {
    pub fn open(dir: &Path, max_messages: usize) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let max_messages = max_messages.max(1);
        let mut entries = Vec::new();

        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path) {
                if let Some(rec) = parse_markdown_message(&content) {
                    entries.push((path, rec));
                }
            }
        }

        entries.sort_by(|(pa, a), (pb, b)| {
            a.timestamp_ms
                .cmp(&b.timestamp_ms)
                .then_with(|| pa.cmp(pb))
        });

        let mut store = Self {
            dir: dir.to_path_buf(),
            max_messages,
            entries,
        };
        store.rotate_excess();
        Ok(store)
    }

    fn rotate_excess(&mut self) {
        while self.entries.len() > self.max_messages {
            let (old_path, _) = self.entries.remove(0);
            let _ = fs::remove_file(&old_path);
        }
    }

    fn target_path_for(&self, record: &MessageRecord) -> PathBuf {
        if let Some((existing_path, _)) = self.entries.iter().find(|(_, r)| r.id == record.id) {
            return existing_path.clone();
        }
        let dt = DateTime::<Utc>::from_timestamp_millis(record.timestamp_ms).unwrap_or_else(Utc::now);
        let ts_str = dt.format("%Y%m%d-%H%M%S-%3f");
        let short_id: String = record
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        let short_id = if short_id.is_empty() {
            "msg".to_string()
        } else {
            short_id
        };
        let stem = format!("{ts_str}_{}_{short_id}", record.direction.as_str());
        let first = self.dir.join(format!("{stem}.md"));
        if !first.exists() {
            return first;
        }
        for n in 2u32.. {
            let candidate = self.dir.join(format!("{stem}-{n}.md"));
            if !candidate.exists() {
                return candidate;
            }
        }
        first
    }
}

impl MessageStore for MarkdownMessageStore {
    fn append(&mut self, record: MessageRecord, peer_name: Option<&str>) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.target_path_for(&record);
        let markdown = format_markdown_message(&record, peer_name);
        atomic_write(&path, markdown.as_bytes(), false)?;

        if let Some(pos) = self.entries.iter().position(|(_, r)| r.id == record.id) {
            let (old_path, _) = self.entries.remove(pos);
            if old_path != path {
                let _ = fs::remove_file(&old_path);
            }
        }
        self.entries.push((path, record));
        self.entries.sort_by(|(pa, a), (pb, b)| {
            a.timestamp_ms
                .cmp(&b.timestamp_ms)
                .then_with(|| pa.cmp(pb))
        });
        self.rotate_excess();
        Ok(())
    }

    fn list(&self, device_id: Option<&str>) -> Vec<MessageRecord> {
        self.entries
            .iter()
            .filter(|(_, r)| device_id.map_or(true, |d| r.device_id == d))
            .map(|(_, r)| r.clone())
            .collect()
    }

    fn clear(&mut self) -> Result<()> {
        for (path, _) in self.entries.drain(..) {
            let _ = fs::remove_file(&path);
        }
        Ok(())
    }

    fn max_messages(&self) -> usize {
        self.max_messages
    }
}

fn format_markdown_message(record: &MessageRecord, peer_name: Option<&str>) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(record.timestamp_ms).unwrap_or_else(Utc::now);
    let rfc3339 = dt.to_rfc3339();
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str("armada_message: 1\n");
    out.push_str(&format!("id: {}\n", sanitize_frontmatter_scalar(&record.id)));
    out.push_str(&format!(
        "device_id: {}\n",
        sanitize_frontmatter_scalar(&record.device_id)
    ));
    if let Some(name) = peer_name {
        if let Ok(quoted) = serde_json::to_string(name) {
            out.push_str(&format!("peer_name: {quoted}\n"));
        }
    }
    out.push_str(&format!("direction: {}\n", record.direction.as_str()));
    out.push_str(&format!("timestamp_ms: {}\n", record.timestamp_ms));
    out.push_str(&format!("timestamp: \"{rfc3339}\"\n"));
    out.push_str("---\n\n");
    out.push_str(&record.text);
    out
}

fn sanitize_frontmatter_scalar(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\n' | '\r'))
        .collect()
}

fn parse_markdown_message(content: &str) -> Option<MessageRecord> {
    let rest = content.strip_prefix("---\n")?;
    let end = rest.find("\n---\n")?;
    let frontmatter = &rest[..end];
    let after = &rest[end + 5..];
    let body = after.strip_prefix('\n').unwrap_or(after);

    let mut is_armada = false;
    let mut id: Option<String> = None;
    let mut device_id: Option<String> = None;
    let mut direction: Option<MessageDirection> = None;
    let mut timestamp_ms: Option<i64> = None;

    for line in frontmatter.lines() {
        let Some((key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = raw_val.trim();
        match key {
            "armada_message" => is_armada = val == "1",
            "id" if !val.is_empty() => id = Some(val.to_string()),
            "device_id" if !val.is_empty() => device_id = Some(val.to_string()),
            "direction" => direction = MessageDirection::from_str(val),
            "timestamp_ms" => timestamp_ms = val.parse::<i64>().ok(),
            _ => {}
        }
    }

    if !is_armada {
        return None;
    }
    Some(MessageRecord {
        id: id?,
        device_id: device_id?,
        direction: direction?,
        text: body.to_string(),
        timestamp_ms: timestamp_ms?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn rec(i: usize, dev: &str) -> MessageRecord {
        MessageRecord {
            id: format!("m-{i:04}"),
            device_id: dev.into(),
            direction: if i % 2 == 0 {
                MessageDirection::Incoming
            } else {
                MessageDirection::Outgoing
            },
            text: format!("t{i}"),
            timestamp_ms: 1_700_000_000_000 + i as i64,
        }
    }

    #[test]
    fn history_is_bounded_and_filterable() {
        let mut h = MessageHistory::default();
        for i in 0..(EPHEMERAL_MAX_MESSAGES + 10) {
            h.push(rec(i, if i % 2 == 0 { "a" } else { "b" }));
        }
        let all = h.list(None);
        assert_eq!(all.len(), EPHEMERAL_MAX_MESSAGES);
        assert_eq!(all[0].id, "m-0010");
        assert!(h.list(Some("a")).iter().all(|r| r.device_id == "a"));
        h.clear();
        assert!(h.list(None).is_empty());
    }

    #[test]
    fn validation() {
        assert!(validate_message_text("hi").is_ok());
        assert!(validate_message_text("").is_err());
        assert!(validate_message_text(" ").is_ok());
        assert!(validate_message_text(&"x".repeat(MAX_TEXT_MESSAGE_BYTES)).is_ok());
        assert!(validate_message_text(&"x".repeat(MAX_TEXT_MESSAGE_BYTES + 1)).is_err());
        // 3-byte UTF-8 chars: 5461 * 3 = 16383 bytes <= limit; 5462 * 3 = 16386 bytes > limit
        assert!(validate_message_text(&"\u{2603}".repeat(5461)).is_ok());
        assert!(validate_message_text(&"\u{2603}".repeat(5462)).is_err());
    }

    #[test]
    fn sqlite_store_persists_filters_rotates_at_1000_and_clears() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("messages.db");

        {
            let mut store = SqliteMessageStore::open(&db_path, PERSISTENT_MAX_MESSAGES).unwrap();
            for i in 0..1005 {
                store
                    .append(rec(i, if i % 2 == 0 { "dev-a" } else { "dev-b" }), None)
                    .unwrap();
            }
            let all = store.list(None);
            assert_eq!(all.len(), PERSISTENT_MAX_MESSAGES);
            assert_eq!(all.first().unwrap().id, "m-0005");
            assert_eq!(all.last().unwrap().id, "m-1004");
            assert_eq!(store.list(Some("dev-a")).len(), 500);
        }

        // Reopen and verify persistence
        let mut reopened = SqliteMessageStore::open(&db_path, PERSISTENT_MAX_MESSAGES).unwrap();
        let persisted = reopened.list(None);
        assert_eq!(persisted.len(), PERSISTENT_MAX_MESSAGES);
        assert_eq!(persisted.first().unwrap().id, "m-0005");

        reopened.clear().unwrap();
        assert!(reopened.list(None).is_empty());
    }

    #[test]
    fn markdown_store_round_trip_ignores_unrelated_rotates_and_clears() {
        let dir = TempDir::new().unwrap();
        let unrelated = dir.path().join("notes.md");
        fs::write(&unrelated, "# My unrelated markdown\n\n---\nkeep me\n").unwrap();

        let special_cases = vec![
            MessageRecord {
                id: "sp-1".into(),
                device_id: "peer-1".into(),
                direction: MessageDirection::Incoming,
                text: "\nleading newline\n---\nmiddle divider\ntrailing newline\n".into(),
                timestamp_ms: 1_700_000_000_001,
            },
            MessageRecord {
                id: "sp-2".into(),
                device_id: "peer-1".into(),
                direction: MessageDirection::Outgoing,
                text: "Unicode \u{2603} & \"quotes\" & colons: test".into(),
                timestamp_ms: 1_700_000_000_002,
            },
        ];

        {
            let mut store = MarkdownMessageStore::open(dir.path(), PERSISTENT_MAX_MESSAGES).unwrap();
            for item in &special_cases {
                store
                    .append(item.clone(), Some("Phone \"Pixel\"\n1"))
                    .unwrap();
            }
            for i in 3..1006 {
                store.append(rec(i, "peer-2"), Some("Laptop")).unwrap();
            }
            let all = store.list(None);
            assert_eq!(all.len(), PERSISTENT_MAX_MESSAGES);
            assert_eq!(all.first().unwrap().id, "m-0006");
            assert_eq!(all.last().unwrap().id, "m-1005");
            // 1000 managed .md files + 1 unrelated notes.md
            let md_count = fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("md"))
                .count();
            assert_eq!(md_count, PERSISTENT_MAX_MESSAGES + 1);
        }

        // Verify special case lossless round-trip in a separate store
        let dir2 = TempDir::new().unwrap();
        {
            let mut s2 = MarkdownMessageStore::open(dir2.path(), PERSISTENT_MAX_MESSAGES).unwrap();
            for item in &special_cases {
                s2.append(item.clone(), Some("Pixel \"9\"")).unwrap();
            }
        }
        let s2_reopen = MarkdownMessageStore::open(dir2.path(), PERSISTENT_MAX_MESSAGES).unwrap();
        assert_eq!(s2_reopen.list(None), special_cases);

        // Verify original dir survives reopen and clear() leaves unrelated notes.md untouched
        let mut reopened = MarkdownMessageStore::open(dir.path(), PERSISTENT_MAX_MESSAGES).unwrap();
        assert_eq!(reopened.list(None).len(), PERSISTENT_MAX_MESSAGES);
        reopened.clear().unwrap();
        assert!(reopened.list(None).is_empty());
        assert!(unrelated.exists());
        assert_eq!(
            fs::read_to_string(&unrelated).unwrap(),
            "# My unrelated markdown\n\n---\nkeep me\n"
        );
    }
}
