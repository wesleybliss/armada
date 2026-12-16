//! Desktop notifications via GNOME Shell extension (`com.gammagamma.armada.GnomeNotifier`)
//! with automatic fallback to standard `org.freedesktop.Notifications` (GNOME Shell,
//! KDE, SwayNC, dunst, ...), including SMS/RCS avatars, rich markup, OTP copy, and reply actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use armada_core::{
    extract_otp_code, format_sms_pango_markup, xml_escape, ArmadaNode, SmsNotificationDismissedPayload,
    SmsNotificationPayload,
};
use futures_util::StreamExt;
use serde_json::json;
use tokio::sync::Mutex;
use tracing::{debug, warn};
use zbus::zvariant::Value;
use zbus::{proxy, Connection};

use crate::sms_store::SmsDaemonState;

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;
}

#[proxy(
    interface = "com.gammagamma.armada.GnomeNotifier",
    default_service = "com.gammagamma.armada.GnomeNotifier",
    default_path = "/com/gammagamma/armada/GnomeNotifier"
)]
trait GnomeNotifier {
    fn show_sms_notification(&self, payload_json: &str) -> zbus::Result<bool>;
    fn close_sms_notification(&self, notification_key: &str) -> zbus::Result<()>;
    fn copy_to_clipboard(&self, text: &str) -> zbus::Result<bool>;
}

#[proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait SystemdManager {
    #[zbus(property)]
    fn environment(&self) -> zbus::Result<Vec<String>>;
}

const ACTION_OPEN_FILE: &str = "open-file";
const ACTION_OPEN_DIR: &str = "open-dir";
const ACTION_REPLY: &str = "reply";
const ACTION_INLINE_REPLY: &str = "inline-reply";
const ACTION_COPY_CODE: &str = "copy-code";
const ACTION_UPDATE: &str = "update";
const ACTION_DEFAULT: &str = "default";

const CLOSED_REASON_DISMISSED: u32 = 2;
const RECENTLY_CLOSED_TTL: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct FileTarget {
    /// Present only when exactly one file was received.
    file: Option<PathBuf>,
    dir: PathBuf,
}

#[derive(Clone)]
struct SmsTarget {
    device_id: String,
    thread_key: String,
    notification_key: String,
    reply_key: Option<String>,
    addresses: Vec<String>,
    otp_code: Option<String>,
}

struct RecentlyClosed {
    closed_at: Instant,
    file_target: Option<FileTarget>,
    sms_target: Option<SmsTarget>,
    is_update: bool,
    activation_token: Option<String>,
}

#[derive(Default)]
struct NotifierState {
    file_targets: HashMap<u32, FileTarget>,
    sms_targets: HashMap<u32, SmsTarget>,
    update_notifs: HashSet<u32>,
    sms_by_notif_key: HashMap<String, u32>,
    sms_by_thread: HashMap<(String, String), u32>,
    gnome_handled_keys: HashSet<String>,
    gnome_thread_keys: HashMap<(String, String), String>,
    activation_tokens: HashMap<u32, String>,
    recently_closed: HashMap<u32, RecentlyClosed>,
}

impl NotifierState {
    fn prune_recently_closed(&mut self, now: Instant) {
        self.recently_closed
            .retain(|_, entry| now.saturating_duration_since(entry.closed_at) <= RECENTLY_CLOSED_TTL);
    }

    fn insert_sms_target(&mut self, id: u32, target: SmsTarget) {
        self.recently_closed.remove(&id);
        let thread_key = (target.device_id.clone(), target.thread_key.clone());
        let notif_key = target.notification_key.clone();
        if let Some(prev) = self.sms_targets.insert(id, target) {
            if prev.notification_key != notif_key
                && self.sms_by_notif_key.get(&prev.notification_key) == Some(&id)
            {
                self.sms_by_notif_key.remove(&prev.notification_key);
            }
            let prev_tk = (prev.device_id, prev.thread_key);
            if prev_tk != thread_key && self.sms_by_thread.get(&prev_tk) == Some(&id) {
                self.sms_by_thread.remove(&prev_tk);
            }
        }
        self.sms_by_notif_key.insert(notif_key, id);
        self.sms_by_thread.insert(thread_key, id);
    }

    fn record_activation_token(&mut self, id: u32, token: String) {
        if let Some(entry) = self.recently_closed.get_mut(&id) {
            entry.activation_token = Some(token);
        } else {
            self.activation_tokens.insert(id, token);
        }
    }

    fn take_action_targets(
        &mut self,
        id: u32,
        now: Instant,
    ) -> (Option<FileTarget>, Option<SmsTarget>, bool, Option<String>) {
        self.prune_recently_closed(now);
        let tok = self.activation_tokens.remove(&id);
        let file_target = self.file_targets.get(&id).cloned();
        let sms_target = self.sms_targets.get(&id).cloned();
        let is_update = self.update_notifs.contains(&id);
        if file_target.is_some() || sms_target.is_some() || is_update {
            return (file_target, sms_target, is_update, tok);
        }
        if let Some(entry) = self.recently_closed.get_mut(&id) {
            let entry_tok = entry.activation_token.take().or(tok);
            return (
                entry.file_target.clone(),
                entry.sms_target.clone(),
                entry.is_update,
                entry_tok,
            );
        }
        (None, None, false, tok)
    }

    fn lookup_sms_target(&mut self, id: u32, now: Instant) -> Option<SmsTarget> {
        self.prune_recently_closed(now);
        if let Some(sms) = self.sms_targets.get(&id) {
            return Some(sms.clone());
        }
        self.recently_closed
            .get(&id)
            .and_then(|entry| entry.sms_target.clone())
    }

    fn handle_closed(&mut self, id: u32, now: Instant) -> Option<SmsTarget> {
        self.prune_recently_closed(now);
        let file_target = self.file_targets.remove(&id);
        let is_update = self.update_notifs.remove(&id);
        let activation_token = self.activation_tokens.remove(&id);
        let sms_target = if let Some(sms) = self.sms_targets.remove(&id) {
            if self.sms_by_notif_key.get(&sms.notification_key) == Some(&id) {
                self.sms_by_notif_key.remove(&sms.notification_key);
            }
            let tk = (sms.device_id.clone(), sms.thread_key.clone());
            if self.sms_by_thread.get(&tk) == Some(&id) {
                self.sms_by_thread.remove(&tk);
            }
            Some(sms)
        } else {
            None
        };
        if file_target.is_some() || sms_target.is_some() || is_update {
            self.recently_closed.insert(
                id,
                RecentlyClosed {
                    closed_at: now,
                    file_target,
                    sms_target: sms_target.clone(),
                    is_update,
                    activation_token,
                },
            );
        }
        sms_target
    }
}

#[derive(Clone)]
pub struct Notifier {
    conn: Connection,
    state: Arc<Mutex<NotifierState>>,
}

impl Notifier {
    /// Connects the action/reply listener and returns a handle for posting notifications.
    pub async fn start(
        conn: Connection,
        node: Arc<ArmadaNode>,
        sms_state: Arc<SmsDaemonState>,
    ) -> zbus::Result<Self> {
        let state = Arc::new(Mutex::new(NotifierState::default()));
        let proxy = NotificationsProxy::new(&conn).await?;
        let mut signals = proxy.inner().receive_all_signals().await?;

        let notifier = Self {
            conn: conn.clone(),
            state: state.clone(),
        };
        let notifier_for_loop = notifier.clone();

        tokio::spawn(async move {
            while let Some(msg) = signals.next().await {
                let member = msg.header().member().map(|m| m.as_str().to_owned());
                match member.as_deref() {
                    Some("ActivationToken") => {
                        if let Ok((id, activation_token)) = msg.body().deserialize::<(u32, String)>()
                        {
                            state
                                .lock()
                                .await
                                .record_activation_token(id, activation_token);
                        }
                    }
                    Some("ActionInvoked") => {
                        let Ok((id, action_key)) = msg.body().deserialize::<(u32, String)>() else {
                            continue;
                        };
                        let (file_target, sms_target, is_update, token) =
                            state.lock().await.take_action_targets(id, Instant::now());
                        if let Some(target) = file_target {
                            match action_key.as_str() {
                                ACTION_OPEN_FILE | ACTION_DEFAULT => match target.file.as_ref() {
                                    Some(f) => open_path(f),
                                    None => open_path(&target.dir),
                                },
                                ACTION_OPEN_DIR => open_path(&target.dir),
                                other => debug!("unknown file notification action {other}"),
                            }
                            continue;
                        }
                        if is_update {
                            match action_key.as_str() {
                                ACTION_UPDATE | ACTION_DEFAULT => {
                                    spawn_armada_ui(&["--update"], token.as_deref());
                                }
                                other => debug!("unknown update notification action {other}"),
                            }
                            continue;
                        }
                        if let Some(sms) = sms_target {
                            match action_key.as_str() {
                                ACTION_DEFAULT => {
                                    spawn_armada_ui(
                                        &["--open-sms", &sms.device_id, &sms.thread_key],
                                        token.as_deref(),
                                    );
                                }
                                ACTION_REPLY => {
                                    spawn_armada_ui(
                                        &["--quick-reply", &sms.device_id, &sms.thread_key],
                                        token.as_deref(),
                                    );
                                }
                                ACTION_COPY_CODE => {
                                    if let Some(code) = sms.otp_code {
                                        let conn_clone = conn.clone();
                                        tokio::spawn(async move {
                                            copy_to_clipboard(
                                                &conn_clone,
                                                &code,
                                                token.as_deref(),
                                            )
                                            .await;
                                        });
                                    } else {
                                        warn!(
                                            "copy-code action invoked for notification {id} without an OTP code"
                                        );
                                    }
                                }
                                other => debug!("unknown sms notification action {other}"),
                            }
                        } else {
                            debug!("ignoring action {action_key} for unknown notification id {id}");
                        }
                    }
                    Some("NotificationReplied") => {
                        let Ok((id, text)) = msg.body().deserialize::<(u32, String)>() else {
                            continue;
                        };
                        let sms_target = state.lock().await.lookup_sms_target(id, Instant::now());
                        if let Some(sms) = sms_target {
                            let n_clone = notifier_for_loop.clone();
                            let c_clone = conn.clone();
                            let node_clone = node.clone();
                            let sms_state_clone = sms_state.clone();
                            tokio::spawn(async move {
                                match crate::dbus_api::dispatch_sms_reply(
                                    &c_clone,
                                    &node_clone,
                                    &sms_state_clone,
                                    Some(&n_clone),
                                    sms.device_id,
                                    sms.thread_key,
                                    sms.reply_key.unwrap_or_default(),
                                    sms.addresses,
                                    text,
                                )
                                .await
                                {
                                    Ok(res) if !res.ok => {
                                        warn!("inline SMS reply failed: {:?}", res.error);
                                    }
                                    Err(e) => warn!("inline SMS reply dispatch error: {e}"),
                                    _ => {}
                                }
                            });
                        }
                    }
                    Some("NotificationClosed") => {
                        if let Ok((id, reason)) = msg.body().deserialize::<(u32, u32)>() {
                            let sms_removed =
                                state.lock().await.handle_closed(id, Instant::now());
                            if reason == CLOSED_REASON_DISMISSED {
                                if let Some(sms) = sms_removed {
                                    let _ = node
                                        .send_sms_notification_dismissed(
                                            &sms.device_id,
                                            SmsNotificationDismissedPayload {
                                                notification_key: sms.notification_key,
                                                thread_key: Some(sms.thread_key),
                                            },
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        });

        Ok(notifier)
    }

    /// Posts a "File received" notification. `files` are the final saved paths.
    pub async fn file_received(&self, files: &[PathBuf], download_dir: &Path) {
        if files.is_empty() {
            return;
        }
        let dir = if files.len() == 1 {
            files[0]
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| download_dir.to_path_buf())
        } else {
            download_dir.to_path_buf()
        };
        let (summary, body, file) = if files.len() == 1 {
            let name = files[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            ("File received", name, Some(files[0].clone()))
        } else {
            ("Files received", format!("{} files", files.len()), None)
        };

        let mut actions: Vec<&str> = Vec::new();
        if file.is_some() {
            actions.extend([ACTION_OPEN_FILE, "Open File"]);
        }
        actions.extend([ACTION_OPEN_DIR, "Open Downloads"]);
        actions.extend([ACTION_DEFAULT, ""]);

        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("category", Value::from("transfer.complete"));
        hints.insert("desktop-entry", Value::from("com.gammagamma.armada.Desktop"));

        let proxy = match NotificationsProxy::new(&self.conn).await {
            Ok(p) => p,
            Err(e) => {
                warn!("notification proxy unavailable: {e}");
                return;
            }
        };
        match proxy
            .notify(
                "Armada",
                0,
                "folder-download-symbolic",
                summary,
                &body,
                &actions,
                hints,
                -1,
            )
            .await
        {
            Ok(id) => {
                let mut st = self.state.lock().await;
                st.recently_closed.remove(&id);
                st.file_targets.insert(id, FileTarget { file, dir });
            }
            Err(e) => warn!("failed to show notification: {e}"),
        }
    }

    /// Posts a desktop notification for an incoming text snippet.
    pub async fn message_received(&self, sender_name: &str, text: &str) {
        let preview = xml_escape(&message_preview(text));
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("category", Value::from("im.received"));
        hints.insert("desktop-entry", Value::from("com.gammagamma.armada.Desktop"));

        let proxy = match NotificationsProxy::new(&self.conn).await {
            Ok(p) => p,
            Err(e) => {
                warn!("notification proxy unavailable: {e}");
                return;
            }
        };
        if let Err(e) = proxy
            .notify(
                "Armada",
                0,
                "com.gammagamma.armada.Desktop",
                &format!("Message from {sender_name}"),
                &preview,
                &[],
                hints,
                -1,
            )
            .await
        {
            warn!("failed to show message notification: {e}");
        }
    }

    /// Posts a desktop notification when a newer packaged Armada release is available.
    pub async fn update_available(&self, version: &str) {
        let proxy = match NotificationsProxy::new(&self.conn).await {
            Ok(p) => p,
            Err(e) => {
                warn!("notification proxy unavailable: {e}");
                return;
            }
        };
        let actions = [ACTION_UPDATE, "Update…", ACTION_DEFAULT, ""];
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("category", Value::from("software.update"));
        hints.insert("desktop-entry", Value::from("com.gammagamma.armada.Desktop"));

        match proxy
            .notify(
                "Armada",
                0,
                "com.gammagamma.armada.Desktop",
                "Armada Update Available",
                &format!("Armada v{version} is ready to install."),
                &actions,
                hints,
                -1,
            )
            .await
        {
            Ok(id) => {
                let mut st = self.state.lock().await;
                st.recently_closed.remove(&id);
                st.update_notifs.insert(id);
            }
            Err(e) => warn!("failed to show update notification: {e}"),
        }
    }

    /// Posts a desktop notification for an incoming Android SMS/MMS/RCS message.
    pub async fn sms_received(
        &self,
        device_id: &str,
        notif: &SmsNotificationPayload,
        avatar_path: Option<&Path>,
    ) {
        let otp_code = extract_otp_code(&notif.body);
        let summary = if notif.is_group && !notif.conversation_title.trim().is_empty() {
            notif.conversation_title.clone()
        } else {
            notif.sender_name.clone()
        };

        let raw_body = if notif.body.trim().is_empty() {
            if notif.attachments.is_empty() {
                "New message".to_string()
            } else {
                format!("Attachment ({})", notif.attachments[0].mime_type)
            }
        } else {
            message_preview(&notif.body)
        };

        let formatted_body = if notif.body.trim().is_empty() {
            xml_escape(&raw_body)
        } else {
            format_sms_pango_markup(&raw_body, &notif.spans, false)
        };
        let body_markup = if notif.is_group && notif.sender_name != summary {
            format!("<b>{}:</b> {formatted_body}", xml_escape(&notif.sender_name))
        } else {
            formatted_body
        };

        let avatar_str = avatar_path.map(|p| p.display().to_string());

        // Path 1: Try the optional GNOME Shell inline-reply extension first.
        let gnome_payload = json!({
            "device_id": device_id,
            "notification_key": notif.notification_key,
            "thread_key": notif.thread_key,
            "sender_name": notif.sender_name,
            "conversation_title": notif.conversation_title,
            "is_group": notif.is_group,
            "summary": summary,
            "body_markup": body_markup,
            "plain_body": raw_body,
            "avatar_path": avatar_str,
            "transport": notif.transport,
            "can_reply": notif.can_reply,
            "reply_key": notif.reply_key,
            "addresses": notif.addresses,
            "otp_code": otp_code,
        });
        if let Ok(gnome_proxy) = GnomeNotifierProxy::new(&self.conn).await {
            if let Ok(true) = gnome_proxy
                .show_sms_notification(&gnome_payload.to_string())
                .await
            {
                let mut st = self.state.lock().await;
                st.gnome_handled_keys.insert(notif.notification_key.clone());
                st.gnome_thread_keys.insert(
                    (device_id.to_string(), notif.thread_key.clone()),
                    notif.notification_key.clone(),
                );
                return;
            }
        }

        // Path 2: Standard `org.freedesktop.Notifications` fallback.
        let proxy = match NotificationsProxy::new(&self.conn).await {
            Ok(p) => p,
            Err(e) => {
                warn!("notification proxy unavailable: {e}");
                return;
            }
        };
        let caps = proxy.get_capabilities().await.unwrap_or_default();
        let supports_inline_reply = caps.iter().any(|c| c == "inline-reply");
        let supports_markup = caps.iter().any(|c| c == "body-markup");
        let fdo_body = if supports_markup {
            body_markup
        } else if notif.is_group && notif.sender_name != summary {
            format!("{}: {raw_body}", notif.sender_name)
        } else {
            raw_body
        };

        let replaces_id = {
            let st = self.state.lock().await;
            st.sms_by_thread
                .get(&(device_id.to_string(), notif.thread_key.clone()))
                .copied()
                .unwrap_or(0)
        };

        let mut actions: Vec<&str> = Vec::new();
        if notif.can_reply {
            if supports_inline_reply {
                actions.extend([ACTION_INLINE_REPLY, "Reply"]);
            } else {
                actions.extend([ACTION_REPLY, "Reply"]);
            }
        }
        let otp_label = otp_code.as_ref().map(|c| format!("Copy {c}"));
        if let Some(ref lbl) = otp_label {
            actions.extend([ACTION_COPY_CODE, lbl.as_str()]);
        }
        actions.extend([ACTION_DEFAULT, "Open Chat"]);

        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("category", Value::from("im.received"));
        hints.insert("desktop-entry", Value::from("com.gammagamma.armada.Desktop"));
        if let Some(ref ap) = avatar_str {
            hints.insert("image-path", Value::from(ap.as_str()));
        }
        let placeholder = format!("Reply to {}…", summary);
        if notif.can_reply && supports_inline_reply {
            hints.insert("x-kde-reply-placeholder-text", Value::from(placeholder.as_str()));
        }

        let app_icon = "com.gammagamma.armada.Desktop";

        match proxy
            .notify(
                "Armada",
                replaces_id,
                app_icon,
                &summary,
                &fdo_body,
                &actions,
                hints,
                -1,
            )
            .await
        {
            Ok(id) => {
                let target = SmsTarget {
                    device_id: device_id.to_string(),
                    thread_key: notif.thread_key.clone(),
                    notification_key: notif.notification_key.clone(),
                    reply_key: notif.reply_key.clone(),
                    addresses: notif.addresses.clone(),
                    otp_code,
                };
                self.state.lock().await.insert_sms_target(id, target);
            }
            Err(e) => warn!("failed to show SMS notification: {e}"),
        }
    }

    pub async fn close_sms_notification(&self, notification_key: &str) {
        let (gnome_hit, fdo_id) = {
            let mut st = self.state.lock().await;
            let gh = st.gnome_handled_keys.remove(notification_key);
            if gh {
                st.gnome_thread_keys.retain(|_, v| v != notification_key);
            }
            let fid = st.sms_by_notif_key.remove(notification_key);
            if let Some(id) = fid {
                if let Some(sms) = st.sms_targets.remove(&id) {
                    st.sms_by_thread.remove(&(sms.device_id, sms.thread_key));
                }
            }
            (gh, fid)
        };
        if gnome_hit {
            if let Ok(gp) = GnomeNotifierProxy::new(&self.conn).await {
                let _ = gp.close_sms_notification(notification_key).await;
            }
        }
        if let Some(id) = fdo_id {
            if let Ok(p) = NotificationsProxy::new(&self.conn).await {
                let _ = p.close_notification(id).await;
            }
        }
    }

    pub async fn close_sms_thread(&self, device_id: &str, thread_key: &str) {
        let (gnome_key, fdo_id) = {
            let mut st = self.state.lock().await;
            let key = (device_id.to_string(), thread_key.to_string());
            let gk = st.gnome_thread_keys.remove(&key);
            if let Some(ref k) = gk {
                st.gnome_handled_keys.remove(k);
            }
            let fid = st.sms_by_thread.remove(&key);
            if let Some(id) = fid {
                if let Some(sms) = st.sms_targets.remove(&id) {
                    st.sms_by_notif_key.remove(&sms.notification_key);
                }
            }
            (gk, fid)
        };
        if let Some(nk) = gnome_key {
            if let Ok(gp) = GnomeNotifierProxy::new(&self.conn).await {
                let _ = gp.close_sms_notification(&nk).await;
            }
        }
        if let Some(id) = fdo_id {
            if let Ok(p) = NotificationsProxy::new(&self.conn).await {
                let _ = p.close_notification(id).await;
            }
        }
    }
}

/// Truncate snippet text for notifications without splitting UTF-8 characters.
pub fn message_preview(text: &str) -> String {
    const MAX_PREVIEW_CHARS: usize = 240;
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(MAX_PREVIEW_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub fn spawn_armada_ui(args: &[&str], activation_token: Option<&str>) {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("armada-ui")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("armada-ui"));

    let mut cmd = std::process::Command::new(&exe);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    if let Some(tok) = activation_token.filter(|t| !t.trim().is_empty()) {
        cmd.env("XDG_ACTIVATION_TOKEN", tok);
    }

    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => warn!("failed to spawn {}: {e}", exe.display()),
    }
}

#[derive(Debug, Clone, Default)]
struct GraphicalEnv {
    wayland_display: Option<String>,
    display: Option<String>,
    xdg_runtime_dir: Option<String>,
}

#[derive(Debug, Clone)]
struct ClipboardBins {
    wl_copy: PathBuf,
    xclip: PathBuf,
    xsel: PathBuf,
}

impl Default for ClipboardBins {
    fn default() -> Self {
        Self {
            wl_copy: PathBuf::from("wl-copy"),
            xclip: PathBuf::from("xclip"),
            xsel: PathBuf::from("xsel"),
        }
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

async fn resolve_graphical_env(conn: &Connection) -> GraphicalEnv {
    let mut env = GraphicalEnv {
        wayland_display: env_non_empty("WAYLAND_DISPLAY"),
        display: env_non_empty("DISPLAY"),
        xdg_runtime_dir: env_non_empty("XDG_RUNTIME_DIR"),
    };

    if env.wayland_display.is_none() || env.display.is_none() {
        if let Ok(proxy) = SystemdManagerProxy::builder(conn)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
        {
            if let Ok(entries) = proxy.environment().await {
                for entry in entries {
                    if let Some((k, v)) = entry.split_once('=') {
                        if v.trim().is_empty() {
                            continue;
                        }
                        match k {
                            "WAYLAND_DISPLAY" if env.wayland_display.is_none() => {
                                env.wayland_display = Some(v.to_string());
                            }
                            "DISPLAY" if env.display.is_none() => {
                                env.display = Some(v.to_string());
                            }
                            "XDG_RUNTIME_DIR" if env.xdg_runtime_dir.is_none() => {
                                env.xdg_runtime_dir = Some(v.to_string());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    if env.wayland_display.is_none() {
        if let Some(ref rt_dir) = env.xdg_runtime_dir {
            if Path::new(rt_dir).join("wayland-0").exists() {
                env.wayland_display = Some("wayland-0".to_string());
            }
        }
    }

    env
}

fn run_clipboard_cmd(
    cmd: &mut std::process::Command,
    stdin_bytes: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    // Keep stdout and stderr redirected to /dev/null: wl-copy and xclip fork background
    // processes that inherit open pipe descriptors and would block pipe readers indefinitely.
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn failed: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        if let Err(e) = stdin.write_all(stdin_bytes) {
            if e.kind() != std::io::ErrorKind::BrokenPipe {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("stdin write failed: {e}"));
            }
        }
        // Drop stdin immediately so the helper receives EOF.
    }

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("exited with {status}")),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("timed out waiting for compositor focus".to_string());
                }
                let sleep_dur = (deadline - now).min(Duration::from_millis(20));
                std::thread::sleep(sleep_dur);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait failed: {e}"));
            }
        }
    }
}

fn copy_to_clipboard_with_bins(
    bins: &ClipboardBins,
    payload: &str,
    activation_token: Option<&str>,
    gfx_env: &GraphicalEnv,
    timeout: Duration,
) -> bool {
    let token = activation_token.map(str::trim).filter(|t| !t.is_empty());

    if let Some(ref wayland_display) = gfx_env.wayland_display {
        let mut cmd = std::process::Command::new(&bins.wl_copy);
        cmd.args(["--type", "text/plain"]);
        cmd.env("WAYLAND_DISPLAY", wayland_display);
        if let Some(ref rt_dir) = gfx_env.xdg_runtime_dir {
            cmd.env("XDG_RUNTIME_DIR", rt_dir);
        }
        if let Some(tok) = token {
            cmd.env("XDG_ACTIVATION_TOKEN", tok);
            cmd.env("DESKTOP_STARTUP_ID", tok);
        }
        match run_clipboard_cmd(&mut cmd, payload.as_bytes(), timeout) {
            Ok(()) => {
                debug!("copied OTP code to clipboard via wl-copy");
                return true;
            }
            Err(e) => warn!("wl-copy failed: {e}"),
        }
    }

    if let Some(ref display) = gfx_env.display {
        let mut cmd = std::process::Command::new(&bins.xclip);
        cmd.args(["-selection", "clipboard"]);
        cmd.env("DISPLAY", display);
        match run_clipboard_cmd(&mut cmd, payload.as_bytes(), timeout) {
            Ok(()) => {
                debug!("copied OTP code to clipboard via xclip");
                return true;
            }
            Err(e) => warn!("xclip failed: {e}"),
        }

        let mut cmd = std::process::Command::new(&bins.xsel);
        cmd.args(["--clipboard", "--input"]);
        cmd.env("DISPLAY", display);
        match run_clipboard_cmd(&mut cmd, payload.as_bytes(), timeout) {
            Ok(()) => {
                debug!("copied OTP code to clipboard via xsel");
                return true;
            }
            Err(e) => warn!("xsel failed: {e}"),
        }
    }

    warn!(
        "failed to copy OTP code to clipboard; ensure wl-clipboard (Wayland) or xclip/xsel (X11) is installed"
    );
    false
}

async fn copy_to_clipboard(conn: &Connection, text: &str, activation_token: Option<&str>) {
    if let Ok(gp) = GnomeNotifierProxy::new(conn).await {
        match gp.copy_to_clipboard(text).await {
            Ok(true) => {
                debug!("copied OTP code to clipboard via GnomeNotifier");
                return;
            }
            Ok(false) => debug!("GnomeNotifier.CopyToClipboard returned false; falling back"),
            Err(e) => debug!("GnomeNotifier.CopyToClipboard unavailable: {e}"),
        }
    }

    let gfx_env = resolve_graphical_env(conn).await;
    let payload = text.to_string();
    let token = activation_token.map(str::to_string);
    let _ = tokio::task::spawn_blocking(move || {
        copy_to_clipboard_with_bins(
            &ClipboardBins::default(),
            &payload,
            token.as_deref(),
            &gfx_env,
            Duration::from_secs(3),
        );
    })
    .await;
}

fn open_path(path: &Path) {
    match std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            // Reap in the background so we don't leave zombies.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => warn!("xdg-open {} failed: {e}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use armada_core::ArmadaConfig;
    use tempfile::TempDir;

    fn sample_sms_target(notif_key: &str, code: Option<&str>) -> SmsTarget {
        SmsTarget {
            device_id: "phone-1".to_string(),
            thread_key: "thread-1".to_string(),
            notification_key: notif_key.to_string(),
            reply_key: Some("rk-1".to_string()),
            addresses: vec!["+15550100".to_string()],
            otp_code: code.map(str::to_string),
        }
    }

    #[cfg(unix)]
    fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[test]
    fn state_preserves_target_and_token_when_closed_before_action() {
        let mut st = NotifierState::default();
        let t0 = Instant::now();
        st.insert_sms_target(42, sample_sms_target("notif-1", Some("482910")));
        st.record_activation_token(42, "tok-abc".to_string());

        let closed_sms = st.handle_closed(42, t0);
        assert_eq!(
            closed_sms.as_ref().map(|s| s.notification_key.as_str()),
            Some("notif-1")
        );
        assert!(!st.sms_targets.contains_key(&42));
        assert!(!st.activation_tokens.contains_key(&42));

        let (file, sms, is_update, tok) = st.take_action_targets(42, t0 + Duration::from_millis(5));
        assert!(file.is_none());
        assert!(!is_update);
        assert_eq!(
            sms.as_ref().and_then(|s| s.otp_code.as_deref()),
            Some("482910")
        );
        assert_eq!(tok.as_deref(), Some("tok-abc"));
    }

    #[test]
    fn state_normal_order_activation_token_action_then_closed() {
        let mut st = NotifierState::default();
        let t0 = Instant::now();
        st.insert_sms_target(7, sample_sms_target("notif-7", Some("991122")));
        st.record_activation_token(7, "tok-777".to_string());

        let (file, sms, is_update, tok) = st.take_action_targets(7, t0);
        assert!(file.is_none());
        assert!(!is_update);
        assert_eq!(
            sms.as_ref().and_then(|s| s.otp_code.as_deref()),
            Some("991122")
        );
        assert_eq!(tok.as_deref(), Some("tok-777"));
        assert!(!st.activation_tokens.contains_key(&7));
        assert!(st.sms_targets.contains_key(&7));

        let closed = st.handle_closed(7, t0 + Duration::from_millis(1));
        assert!(closed.is_some());
        assert!(!st.sms_targets.contains_key(&7));
        assert!(st.sms_by_notif_key.is_empty());
        assert!(st.sms_by_thread.is_empty());
    }

    #[test]
    fn state_expires_recently_closed_after_ttl() {
        let mut st = NotifierState::default();
        let t0 = Instant::now();
        st.insert_sms_target(9, sample_sms_target("notif-9", Some("112233")));
        st.handle_closed(9, t0);

        let expired_at = t0 + RECENTLY_CLOSED_TTL + Duration::from_millis(1);
        let (file, sms, is_update, tok) = st.take_action_targets(9, expired_at);
        assert!(file.is_none());
        assert!(sms.is_none());
        assert!(!is_update);
        assert!(tok.is_none());
        assert!(!st.recently_closed.contains_key(&9));
    }

    #[test]
    fn state_preserves_update_notification_when_closed_before_action() {
        let mut st = NotifierState::default();
        let t0 = Instant::now();
        st.update_notifs.insert(88);
        st.record_activation_token(88, "tok-upd".to_string());

        assert!(st.handle_closed(88, t0).is_none());
        assert!(!st.update_notifs.contains(&88));

        let (file, sms, is_update, tok) = st.take_action_targets(88, t0 + Duration::from_millis(5));
        assert!(file.is_none());
        assert!(sms.is_none());
        assert!(is_update);
        assert_eq!(tok.as_deref(), Some("tok-upd"));
    }

    #[test]
    fn state_replace_sms_target_clears_stale_notification_key() {
        let mut st = NotifierState::default();
        st.insert_sms_target(12, sample_sms_target("notif-old", Some("111111")));
        st.insert_sms_target(12, sample_sms_target("notif-new", Some("222222")));

        assert!(!st.sms_by_notif_key.contains_key("notif-old"));
        assert_eq!(st.sms_by_notif_key.get("notif-new"), Some(&12));
        assert_eq!(
            st.sms_targets.get(&12).and_then(|s| s.otp_code.as_deref()),
            Some("222222")
        );
    }

    #[cfg(unix)]
    #[test]
    fn copy_to_clipboard_passes_token_and_stdin_to_wl_copy() {
        let dir = TempDir::new().unwrap();
        let record_file = dir.path().join("wl_copy_record.txt");
        let wl_copy = write_mock_script(
            dir.path(),
            "wl-copy",
            &format!(
                "#!/usr/bin/env bash\nset -euo pipefail\nstdin_data=\"$(cat)\"\n{{\n  printf 'ARGS=%s\\n' \"$*\"\n  printf 'WAYLAND_DISPLAY=%s\\n' \"${{WAYLAND_DISPLAY:-}}\"\n  printf 'XDG_ACTIVATION_TOKEN=%s\\n' \"${{XDG_ACTIVATION_TOKEN:-}}\"\n  printf 'DESKTOP_STARTUP_ID=%s\\n' \"${{DESKTOP_STARTUP_ID:-}}\"\n  printf 'STDIN=%s\\n' \"$stdin_data\"\n}} > \"{}\"\n",
                record_file.display()
            ),
        );

        let bins = ClipboardBins {
            wl_copy,
            xclip: dir.path().join("missing-xclip"),
            xsel: dir.path().join("missing-xsel"),
        };
        let gfx_env = GraphicalEnv {
            wayland_display: Some("wayland-0".to_string()),
            display: Some(":0".to_string()),
            xdg_runtime_dir: Some(dir.path().display().to_string()),
        };

        let ok = copy_to_clipboard_with_bins(
            &bins,
            "482910",
            Some("gnome-activation-token-123"),
            &gfx_env,
            Duration::from_secs(2),
        );
        assert!(ok);

        let recorded = std::fs::read_to_string(&record_file).unwrap();
        assert!(recorded.contains("ARGS=--type text/plain\n"));
        assert!(recorded.contains("WAYLAND_DISPLAY=wayland-0\n"));
        assert!(recorded.contains("XDG_ACTIVATION_TOKEN=gnome-activation-token-123\n"));
        assert!(recorded.contains("DESKTOP_STARTUP_ID=gnome-activation-token-123\n"));
        assert!(recorded.contains("STDIN=482910\n"));
    }

    #[cfg(unix)]
    #[test]
    fn copy_to_clipboard_falls_back_on_wl_copy_timeout_and_failure() {
        let dir = TempDir::new().unwrap();

        // Case 1: wl-copy hangs -> timeout kills it and falls back to xclip
        let xclip_record = dir.path().join("xclip_record.txt");
        let hanging_wl_copy = write_mock_script(
            dir.path(),
            "wl-copy-hang",
            "#!/usr/bin/env bash\nsleep 5\n",
        );
        let ok_xclip = write_mock_script(
            dir.path(),
            "xclip-ok",
            &format!(
                "#!/usr/bin/env bash\ncat > \"{}\"\n",
                xclip_record.display()
            ),
        );
        let bins_timeout = ClipboardBins {
            wl_copy: hanging_wl_copy,
            xclip: ok_xclip,
            xsel: dir.path().join("missing-xsel"),
        };
        let gfx_env = GraphicalEnv {
            wayland_display: Some("wayland-0".to_string()),
            display: Some(":0".to_string()),
            xdg_runtime_dir: None,
        };
        assert!(copy_to_clipboard_with_bins(
            &bins_timeout,
            "123456",
            None,
            &gfx_env,
            Duration::from_millis(200),
        ));
        assert_eq!(std::fs::read_to_string(&xclip_record).unwrap(), "123456");

        // Case 2: wl-copy fails and xclip fails -> falls back to xsel
        let xsel_record = dir.path().join("xsel_record.txt");
        let fail_wl_copy = write_mock_script(dir.path(), "wl-copy-fail", "#!/usr/bin/env bash\nexit 1\n");
        let fail_xclip = write_mock_script(dir.path(), "xclip-fail", "#!/usr/bin/env bash\nexit 1\n");
        let ok_xsel = write_mock_script(
            dir.path(),
            "xsel-ok",
            &format!(
                "#!/usr/bin/env bash\ncat > \"{}\"\n",
                xsel_record.display()
            ),
        );
        let bins_xsel = ClipboardBins {
            wl_copy: fail_wl_copy,
            xclip: fail_xclip,
            xsel: ok_xsel,
        };
        assert!(copy_to_clipboard_with_bins(
            &bins_xsel,
            "654321",
            None,
            &gfx_env,
            Duration::from_millis(200),
        ));
        assert_eq!(std::fs::read_to_string(&xsel_record).unwrap(), "654321");
    }

    /// Manual smoke test: needs a session bus and notification server.
    /// Run with `cargo test -p armada-daemon -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn shows_file_received_notification() {
        let dir = TempDir::new().unwrap();
        let cfg = ArmadaConfig::with_dirs("test-pc", dir.path().join("d"), dir.path().join("dl"));
        let node = Arc::new(ArmadaNode::start(cfg, None).await.unwrap());
        let sms_state = Arc::new(SmsDaemonState::new(dir.path().join("avatars")));
        let conn = Connection::session().await.unwrap();
        let n = Notifier::start(conn, node.clone(), sms_state).await.unwrap();
        let tmp_dir = std::env::temp_dir();
        n.file_received(&[tmp_dir.join("armada-smoke.txt")], &tmp_dir)
            .await;
        assert_eq!(n.state.lock().await.file_targets.len(), 1);
        node.shutdown().await;
    }
}
