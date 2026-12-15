//! Lightweight text snippets ("Messages") exchanged between paired devices.
//!
//! This is intentionally not a chat system: history is a small in-memory ring
//! and there are no receipts, threads, or attachments.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::error::{ArmadaError, Result};
use crate::protocol::MAX_TEXT_MESSAGE_BYTES;

/// Maximum number of message records retained in memory (oldest evicted first).
pub const MAX_MESSAGE_HISTORY: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDirection {
    Incoming,
    Outgoing,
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

#[derive(Debug, Default)]
pub struct MessageHistory {
    records: VecDeque<MessageRecord>,
}

impl MessageHistory {
    pub fn push(&mut self, record: MessageRecord) {
        self.records.push_back(record);
        while self.records.len() > MAX_MESSAGE_HISTORY {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(i: usize, dev: &str) -> MessageRecord {
        MessageRecord {
            id: format!("m{i}"),
            device_id: dev.into(),
            direction: MessageDirection::Incoming,
            text: format!("t{i}"),
            timestamp_ms: i as i64,
        }
    }

    #[test]
    fn history_is_bounded_and_filterable() {
        let mut h = MessageHistory::default();
        for i in 0..(MAX_MESSAGE_HISTORY + 10) {
            h.push(rec(i, if i % 2 == 0 { "a" } else { "b" }));
        }
        let all = h.list(None);
        assert_eq!(all.len(), MAX_MESSAGE_HISTORY);
        assert_eq!(all[0].id, "m10");
        assert!(h.list(Some("a")).iter().all(|r| r.device_id == "a"));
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
}
