//! In-memory SMS/RCS conversation/message cache and disk-backed avatar cache for `armada-daemon`.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use armada_core::{
    SmsConversationSummary, SmsConversationsResponsePayload, SmsMessage,
    SmsMessagesResponsePayload, SmsNotificationPayload, SmsReplyResultPayload, SmsTransport,
};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, Mutex};
use tracing::warn;

const MAX_AVATAR_BYTES: usize = 128 * 1024;
const MAX_MESSAGES_PER_THREAD: usize = 250;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SmsDeviceCapabilities {
    pub has_sms_history_permission: bool,
    pub has_send_sms_permission: bool,
    pub has_notification_access: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonSmsConversation {
    pub thread_key: String,
    pub title: String,
    pub addresses: Vec<String>,
    pub is_group: bool,
    pub last_message_preview: String,
    pub last_timestamp_ms: i64,
    pub unread_count: u32,
    pub transport: SmsTransport,
    pub avatar_hash: Option<String>,
    pub avatar_path: Option<String>,
    pub can_reply: bool,
    pub reply_key: Option<String>,
}

struct InnerState {
    conversations: HashMap<String, Vec<DaemonSmsConversation>>,
    messages: HashMap<(String, String), Vec<SmsMessage>>,
    capabilities: HashMap<String, SmsDeviceCapabilities>,
    pending_replies: HashMap<String, oneshot::Sender<SmsReplyResultPayload>>,
}

pub struct SmsDaemonState {
    avatar_dir: PathBuf,
    inner: Mutex<InnerState>,
}

impl SmsDaemonState {
    pub fn new(avatar_dir: PathBuf) -> Self {
        if let Err(e) = ensure_secure_dir(&avatar_dir) {
            warn!("failed to initialize avatar cache dir {}: {e}", avatar_dir.display());
        }
        Self {
            avatar_dir,
            inner: Mutex::new(InnerState {
                conversations: HashMap::new(),
                messages: HashMap::new(),
                capabilities: HashMap::new(),
                pending_replies: HashMap::new(),
            }),
        }
    }

    pub fn default_avatar_dir(fallback_data_dir: &Path) -> PathBuf {
        dirs::cache_dir()
            .map(|c| c.join("armada").join("sms-avatars"))
            .unwrap_or_else(|| fallback_data_dir.join("sms-avatars"))
    }

    pub fn cache_avatar(&self, hash: &str, b64: &str) -> Option<PathBuf> {
        if !is_valid_avatar_hash(hash) {
            return None;
        }
        if let Some(existing) = self.find_cached_avatar(hash) {
            return Some(existing);
        }
        let decoded = BASE64_STD.decode(b64.trim()).ok()?;
        if decoded.len() < 8 || decoded.len() > MAX_AVATAR_BYTES {
            return None;
        }
        let ext = if decoded.starts_with(b"\x89PNG\r\n\x1a\n") {
            "png"
        } else if decoded.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "jpg"
        } else {
            return None;
        };

        if ensure_secure_dir(&self.avatar_dir).is_err() {
            return None;
        }
        let final_path = self.avatar_dir.join(format!("{hash}.{ext}"));
        let tmp_path = self.avatar_dir.join(format!("{hash}.{ext}.tmp"));
        if let Err(e) = write_avatar_atomic(&tmp_path, &final_path, &decoded) {
            warn!("failed to write cached SMS avatar {}: {e}", final_path.display());
            let _ = fs::remove_file(&tmp_path);
            return None;
        }
        Some(final_path)
    }

    fn find_cached_avatar(&self, hash: &str) -> Option<PathBuf> {
        if !is_valid_avatar_hash(hash) {
            return None;
        }
        for ext in ["png", "jpg"] {
            let p = self.avatar_dir.join(format!("{hash}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    pub async fn record_notification(
        &self,
        device_id: &str,
        notif: SmsNotificationPayload,
    ) -> (DaemonSmsConversation, Option<PathBuf>, bool) {
        let cached_avatar = match (&notif.avatar_hash, &notif.avatar_png_base64) {
            (Some(hash), Some(b64)) => self.cache_avatar(hash, b64),
            (Some(hash), None) => self.find_cached_avatar(hash),
            _ => None,
        };

        let mut st = self.inner.lock().await;
        let convs = st.conversations.entry(device_id.to_string()).or_default();
        let existing_idx = convs.iter().position(|c| c.thread_key == notif.thread_key);
        let existing = existing_idx.map(|i| convs[i].clone());

        let avatar_path_str = cached_avatar
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| existing.as_ref().and_then(|e| e.avatar_path.clone()));
        let avatar_hash = notif
            .avatar_hash
            .clone()
            .or_else(|| existing.as_ref().and_then(|e| e.avatar_hash.clone()));

        let addresses = if !notif.addresses.is_empty() {
            notif.addresses.clone()
        } else {
            existing
                .as_ref()
                .map(|e| e.addresses.clone())
                .unwrap_or_default()
        };

        let unread = if notif.silent {
            existing.as_ref().map_or(0, |e| e.unread_count)
        } else {
            existing.as_ref().map_or(1, |e| e.unread_count.saturating_add(1))
        };

        let title = if !notif.conversation_title.trim().is_empty() {
            notif.conversation_title.clone()
        } else if !notif.sender_name.trim().is_empty() {
            notif.sender_name.clone()
        } else {
            existing
                .as_ref()
                .map(|e| e.title.clone())
                .unwrap_or_else(|| notif.thread_key.clone())
        };

        let conv = DaemonSmsConversation {
            thread_key: notif.thread_key.clone(),
            title,
            addresses,
            is_group: notif.is_group || existing.as_ref().is_some_and(|e| e.is_group),
            last_message_preview: single_line_preview(&notif.body),
            last_timestamp_ms: notif.timestamp_ms,
            unread_count: unread,
            transport: notif.transport,
            avatar_hash,
            avatar_path: avatar_path_str.clone(),
            can_reply: notif.can_reply || existing.as_ref().is_some_and(|e| e.can_reply),
            reply_key: notif
                .reply_key
                .clone()
                .or_else(|| existing.as_ref().and_then(|e| e.reply_key.clone())),
        };

        if let Some(idx) = existing_idx {
            convs[idx] = conv.clone();
        } else {
            convs.push(conv.clone());
        }
        convs.sort_by(|a, b| b.last_timestamp_ms.cmp(&a.last_timestamp_ms));

        let msg_list = st
            .messages
            .entry((device_id.to_string(), notif.thread_key.clone()))
            .or_default();
        for rm in notif.recent_messages {
            upsert_message(msg_list, rm);
        }
        upsert_message(
            msg_list,
            SmsMessage {
                id: format!("notif-{}-{}", notif.notification_key, notif.timestamp_ms),
                thread_key: notif.thread_key.clone(),
                sender_name: notif.sender_name,
                sender_address: notif.sender_address,
                is_outgoing: notif.is_outgoing,
                body: notif.body,
                spans: notif.spans,
                attachments: notif.attachments,
                timestamp_ms: notif.timestamp_ms,
                transport: notif.transport,
            },
        );
        trim_messages(msg_list);

        let resolved_avatar_path = avatar_path_str.map(PathBuf::from);
        (conv, resolved_avatar_path, !notif.silent)
    }

    pub async fn apply_conversations_response(
        &self,
        device_id: &str,
        resp: SmsConversationsResponsePayload,
    ) -> (Vec<DaemonSmsConversation>, SmsDeviceCapabilities) {
        let mut resolved_avatars = HashMap::<String, PathBuf>::new();
        for c in &resp.conversations {
            if let Some(hash) = &c.avatar_hash {
                if let Some(b64) = &c.avatar_png_base64 {
                    if let Some(p) = self.cache_avatar(hash, b64) {
                        resolved_avatars.insert(c.thread_key.clone(), p);
                    }
                } else if let Some(p) = self.find_cached_avatar(hash) {
                    resolved_avatars.insert(c.thread_key.clone(), p);
                }
            }
        }

        let caps = SmsDeviceCapabilities {
            has_sms_history_permission: resp.has_sms_history_permission,
            has_send_sms_permission: resp.has_send_sms_permission,
            has_notification_access: resp.has_notification_access,
        };

        let mut st = self.inner.lock().await;
        st.capabilities.insert(device_id.to_string(), caps.clone());

        let prev_map: HashMap<String, DaemonSmsConversation> = st
            .conversations
            .remove(device_id)
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.thread_key.clone(), c))
            .collect();

        let mut merged_map = HashMap::<String, DaemonSmsConversation>::new();
        for c in resp.conversations {
            let prev = prev_map.get(&c.thread_key);
            let avatar_path = resolved_avatars
                .get(&c.thread_key)
                .map(|p| p.display().to_string())
                .or_else(|| prev.and_then(|p| p.avatar_path.clone()));
            let item = merge_summary_with_prev(c, prev, avatar_path);
            merged_map.insert(item.thread_key.clone(), item);
        }

        for (tk, prev) in prev_map {
            merged_map.entry(tk).or_insert(prev);
        }

        let mut list: Vec<DaemonSmsConversation> = merged_map.into_values().collect();
        list.sort_by(|a, b| b.last_timestamp_ms.cmp(&a.last_timestamp_ms));
        st.conversations.insert(device_id.to_string(), list.clone());
        (list, caps)
    }

    pub async fn apply_messages_response(
        &self,
        device_id: &str,
        resp: SmsMessagesResponsePayload,
    ) -> Vec<SmsMessage> {
        let mut st = self.inner.lock().await;
        let list = st
            .messages
            .entry((device_id.to_string(), resp.thread_key))
            .or_default();
        for msg in resp.messages {
            upsert_message(list, msg);
        }
        trim_messages(list);
        list.clone()
    }

    pub async fn mark_thread_read(&self, device_id: &str, thread_key: &str) -> bool {
        let mut st = self.inner.lock().await;
        let Some(convs) = st.conversations.get_mut(device_id) else {
            return false;
        };
        if let Some(c) = convs.iter_mut().find(|c| c.thread_key == thread_key) {
            if c.unread_count > 0 {
                c.unread_count = 0;
                return true;
            }
        }
        false
    }

    pub async fn list_conversations(&self, device_id: &str) -> Vec<DaemonSmsConversation> {
        self.inner
            .lock()
            .await
            .conversations
            .get(device_id)
            .cloned()
            .unwrap_or_default()
    }

    pub async fn list_messages(&self, device_id: &str, thread_key: &str) -> Vec<SmsMessage> {
        self.inner
            .lock()
            .await
            .messages
            .get(&(device_id.to_string(), thread_key.to_string()))
            .cloned()
            .unwrap_or_default()
    }

    pub async fn get_capabilities(&self, device_id: &str) -> SmsDeviceCapabilities {
        self.inner
            .lock()
            .await
            .capabilities
            .get(device_id)
            .cloned()
            .unwrap_or_default()
    }

    pub async fn get_conversation(
        &self,
        device_id: &str,
        thread_key: &str,
    ) -> Option<DaemonSmsConversation> {
        self.inner
            .lock()
            .await
            .conversations
            .get(device_id)?
            .iter()
            .find(|c| c.thread_key == thread_key)
            .cloned()
    }

    pub async fn register_pending_reply(
        &self,
        request_id: &str,
    ) -> oneshot::Receiver<SmsReplyResultPayload> {
        let (tx, rx) = oneshot::channel();
        self.inner
            .lock()
            .await
            .pending_replies
            .insert(request_id.to_string(), tx);
        rx
    }

    pub async fn drop_pending_reply(&self, request_id: &str) {
        self.inner.lock().await.pending_replies.remove(request_id);
    }

    pub async fn complete_pending_reply(
        &self,
        device_id: &str,
        result: SmsReplyResultPayload,
    ) -> (bool /* messages_updated */, bool /* conversations_updated */) {
        let mut msgs_updated = false;
        let mut convs_updated = false;
        let waiter = {
            let mut st = self.inner.lock().await;
            if result.ok {
                if let Some(ref msg) = result.message {
                    let list = st
                        .messages
                        .entry((device_id.to_string(), result.thread_key.clone()))
                        .or_default();
                    upsert_message(list, msg.clone());
                    trim_messages(list);
                    msgs_updated = true;

                    if let Some(convs) = st.conversations.get_mut(device_id) {
                        if let Some(c) = convs.iter_mut().find(|c| c.thread_key == result.thread_key) {
                            c.last_message_preview = format!("You: {}", single_line_preview(&msg.body));
                            c.last_timestamp_ms = c.last_timestamp_ms.max(msg.timestamp_ms);
                            c.unread_count = 0;
                            c.transport = msg.transport;
                            convs.sort_by(|a, b| b.last_timestamp_ms.cmp(&a.last_timestamp_ms));
                            convs_updated = true;
                        }
                    }
                }
            }
            st.pending_replies.remove(&result.request_id)
        };
        if let Some(tx) = waiter {
            let _ = tx.send(result);
        }
        (msgs_updated, convs_updated)
    }
}

fn merge_summary_with_prev(
    c: SmsConversationSummary,
    prev: Option<&DaemonSmsConversation>,
    avatar_path: Option<String>,
) -> DaemonSmsConversation {
    let reply_key = c
        .reply_key
        .or_else(|| prev.and_then(|p| p.reply_key.clone()));
    let addresses = if !c.addresses.is_empty() {
        c.addresses
    } else {
        prev.map(|p| p.addresses.clone()).unwrap_or_default()
    };
    let avatar_hash = c
        .avatar_hash
        .or_else(|| prev.and_then(|p| p.avatar_hash.clone()));

    DaemonSmsConversation {
        thread_key: c.thread_key,
        title: c.title,
        addresses,
        is_group: c.is_group,
        last_message_preview: single_line_preview(&c.last_message_preview),
        last_timestamp_ms: c.last_timestamp_ms,
        unread_count: c.unread_count.max(prev.map_or(0, |p| p.unread_count)),
        transport: c.transport,
        avatar_hash,
        avatar_path,
        can_reply: c.can_reply || prev.is_some_and(|p| p.can_reply),
        reply_key,
    }
}

fn upsert_message(list: &mut Vec<SmsMessage>, msg: SmsMessage) {
    if let Some(pos) = list.iter().position(|existing| {
        existing.id == msg.id
            || (existing.is_outgoing == msg.is_outgoing
                && existing.body == msg.body
                && (existing.timestamp_ms - msg.timestamp_ms).abs() <= 15_000)
    }) {
        let existing = &mut list[pos];
        if msg.spans.len() >= existing.spans.len()
            && msg.attachments.len() >= existing.attachments.len()
        {
            *existing = msg;
        }
    } else {
        list.push(msg);
        list.sort_by_key(|m| m.timestamp_ms);
    }
}

fn trim_messages(list: &mut Vec<SmsMessage>) {
    if list.len() > MAX_MESSAGES_PER_THREAD {
        let excess = list.len() - MAX_MESSAGES_PER_THREAD;
        list.drain(0..excess);
    }
}

fn single_line_preview(body: &str) -> String {
    let single: String = body
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .take(160)
        .collect();
    single.trim().to_string()
}

fn is_valid_avatar_hash(hash: &str) -> bool {
    (8..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn ensure_secure_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_avatar_atomic(tmp_path: &Path, final_path: &Path, data: &[u8]) -> std::io::Result<()> {
    {
        let mut f = fs::File::create(tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(tmp_path, final_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn avatar_cache_validates_hash_and_magic_header() {
        let dir = TempDir::new().unwrap();
        let state = SmsDaemonState::new(dir.path().join("avatars"));

        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let png_b64 = BASE64_STD.encode(png_bytes);

        // Reject path traversal / invalid hashes
        assert!(state.cache_avatar("../evil", &png_b64).is_none());
        assert!(state.cache_avatar("short", &png_b64).is_none());

        // Reject non-image bytes even with valid hash
        let bad_b64 = BASE64_STD.encode(b"<html>not-an-image</html>");
        assert!(state.cache_avatar("0123456789abcdef", &bad_b64).is_none());

        // Accept valid PNG and deduplicate reads
        let saved = state.cache_avatar("0123456789abcdef", &png_b64).unwrap();
        assert!(saved.is_file());
        assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(fs::read(&saved).unwrap(), png_bytes);
    }

    #[tokio::test]
    async fn notification_and_reply_merge_and_deduplicate() {
        let dir = TempDir::new().unwrap();
        let state = SmsDaemonState::new(dir.path().join("avatars"));

        let png_b64 = BASE64_STD.encode(b"\x89PNG\r\n\x1a\navatar");
        let (conv, avatar_path, should_notify) = state
            .record_notification(
                "dev-1",
                SmsNotificationPayload {
                    notification_key: "nk-1".into(),
                    thread_key: "thread:42".into(),
                    sender_name: "Alice".into(),
                    sender_address: Some("+15550100".into()),
                    conversation_title: "Alice".into(),
                    addresses: vec!["+15550100".into()],
                    is_group: false,
                    body: "Hey there!".into(),
                    spans: vec![],
                    attachments: vec![],
                    timestamp_ms: 1000,
                    transport: SmsTransport::Rcs,
                    avatar_hash: Some("abcdef1234567890".into()),
                    avatar_png_base64: Some(png_b64),
                    can_reply: true,
                    reply_key: Some("rk-1".into()),
                    is_outgoing: false,
                    silent: false,
                    recent_messages: vec![],
                },
            )
            .await;

        assert!(should_notify);
        assert!(avatar_path.is_some());
        assert_eq!(conv.unread_count, 1);
        assert_eq!(conv.reply_key.as_deref(), Some("rk-1"));

        // Mark read and apply a reply result
        assert!(state.mark_thread_read("dev-1", "thread:42").await);
        let reply_msg = SmsMessage {
            id: "out-1".into(),
            thread_key: "thread:42".into(),
            sender_name: "You".into(),
            sender_address: None,
            is_outgoing: true,
            body: "Hi Alice!".into(),
            spans: vec![],
            attachments: vec![],
            timestamp_ms: 2000,
            transport: SmsTransport::Rcs,
        };
        let (msgs_up, convs_up) = state
            .complete_pending_reply(
                "dev-1",
                SmsReplyResultPayload {
                    request_id: "r1".into(),
                    thread_key: "thread:42".into(),
                    ok: true,
                    error: None,
                    transport: Some(SmsTransport::Rcs),
                    message: Some(reply_msg),
                },
            )
            .await;
        assert!(msgs_up && convs_up);

        let msgs = state.list_messages("dev-1", "thread:42").await;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].body, "Hey there!");
        assert_eq!(msgs[1].body, "Hi Alice!");

        // Telephony response within 15s deduplicates existing messages and preserves reply_key
        let (merged_convs, caps) = state
            .apply_conversations_response(
                "dev-1",
                SmsConversationsResponsePayload {
                    request_id: "c1".into(),
                    conversations: vec![SmsConversationSummary {
                        thread_key: "thread:42".into(),
                        title: "Alice".into(),
                        addresses: vec!["+15550100".into()],
                        is_group: false,
                        last_message_preview: "Hi Alice!".into(),
                        last_timestamp_ms: 2000,
                        unread_count: 0,
                        transport: SmsTransport::Sms,
                        avatar_hash: None,
                        avatar_png_base64: None,
                        can_reply: false,
                        reply_key: None,
                    }],
                    has_sms_history_permission: true,
                    has_send_sms_permission: true,
                    has_notification_access: true,
                },
            )
            .await;
        assert!(caps.has_sms_history_permission);
        assert_eq!(merged_convs[0].reply_key.as_deref(), Some("rk-1"));
        assert!(merged_convs[0].avatar_path.is_some());
    }
}
