//! Desktop notifications via GNOME Shell extension (`com.gammagamma.armada.GnomeNotifier`)
//! with automatic fallback to standard `org.freedesktop.Notifications` (GNOME Shell,
//! KDE, SwayNC, dunst, ...), including SMS/RCS avatars, rich markup, OTP copy, and reply actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn activation_token(&self, id: u32, activation_token: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_replied(&self, id: u32, text: String) -> zbus::Result<()>;
}

#[proxy(
    interface = "com.gammagamma.armada.GnomeNotifier",
    default_service = "com.gammagamma.armada.GnomeNotifier",
    default_path = "/com/gammagamma/armada/GnomeNotifier"
)]
trait GnomeNotifier {
    fn show_sms_notification(&self, payload_json: &str) -> zbus::Result<bool>;
    fn close_sms_notification(&self, notification_key: &str) -> zbus::Result<()>;
}

const ACTION_OPEN_FILE: &str = "open-file";
const ACTION_OPEN_DIR: &str = "open-dir";
const ACTION_REPLY: &str = "reply";
const ACTION_INLINE_REPLY: &str = "inline-reply";
const ACTION_COPY_CODE: &str = "copy-code";
const ACTION_DEFAULT: &str = "default";

const CLOSED_REASON_DISMISSED: u32 = 2;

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

#[derive(Default)]
struct NotifierState {
    file_targets: HashMap<u32, FileTarget>,
    sms_targets: HashMap<u32, SmsTarget>,
    sms_by_notif_key: HashMap<String, u32>,
    sms_by_thread: HashMap<(String, String), u32>,
    gnome_handled_keys: HashSet<String>,
    gnome_thread_keys: HashMap<(String, String), String>,
    activation_tokens: HashMap<u32, String>,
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
        let mut actions = proxy.receive_action_invoked().await?;
        let mut closed = proxy.receive_notification_closed().await?;
        let mut tokens = proxy.receive_activation_token().await.ok();
        let mut replied = proxy.receive_notification_replied().await.ok();

        let notifier = Self {
            conn: conn.clone(),
            state: state.clone(),
        };
        let notifier_for_loop = notifier.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(sig) = actions.next() => {
                        let Ok(args) = sig.args() else { continue };
                        let (file_target, sms_target, token) = {
                            let mut st = state.lock().await;
                            let tok = st.activation_tokens.remove(&args.id);
                            (
                                st.file_targets.get(&args.id).cloned(),
                                st.sms_targets.get(&args.id).cloned(),
                                tok,
                            )
                        };
                        if let Some(target) = file_target {
                            match args.action_key.as_str() {
                                ACTION_OPEN_FILE | ACTION_DEFAULT => match target.file.as_ref() {
                                    Some(f) => open_path(f),
                                    None => open_path(&target.dir),
                                },
                                ACTION_OPEN_DIR => open_path(&target.dir),
                                other => debug!("unknown file notification action {other}"),
                            }
                            continue;
                        }
                        if let Some(sms) = sms_target {
                            match args.action_key.as_str() {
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
                                        copy_to_clipboard(&code);
                                    }
                                }
                                other => debug!("unknown sms notification action {other}"),
                            }
                        }
                    }
                    Some(sig) = next_activation_token(&mut tokens) => {
                        if let Ok(args) = sig.args() {
                            state.lock().await.activation_tokens.insert(args.id, args.activation_token);
                        }
                    }
                    Some(sig) = next_notification_replied(&mut replied) => {
                        let Ok(args) = sig.args() else { continue };
                        let sms_target = state.lock().await.sms_targets.get(&args.id).cloned();
                        if let Some(sms) = sms_target {
                            let n_clone = notifier_for_loop.clone();
                            let c_clone = conn.clone();
                            let node_clone = node.clone();
                            let sms_state_clone = sms_state.clone();
                            let body = args.text;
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
                                    body,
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
                    Some(sig) = closed.next() => {
                        if let Ok(args) = sig.args() {
                            let sms_removed = {
                                let mut st = state.lock().await;
                                st.file_targets.remove(&args.id);
                                st.activation_tokens.remove(&args.id);
                                if let Some(sms) = st.sms_targets.remove(&args.id) {
                                    if st.sms_by_notif_key.get(&sms.notification_key) == Some(&args.id) {
                                        st.sms_by_notif_key.remove(&sms.notification_key);
                                    }
                                    let tk = (sms.device_id.clone(), sms.thread_key.clone());
                                    if st.sms_by_thread.get(&tk) == Some(&args.id) {
                                        st.sms_by_thread.remove(&tk);
                                    }
                                    Some(sms)
                                } else {
                                    None
                                }
                            };
                            if args.reason == CLOSED_REASON_DISMISSED {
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
                    else => break,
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
                self.state
                    .lock()
                    .await
                    .file_targets
                    .insert(id, FileTarget { file, dir });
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
                let mut st = self.state.lock().await;
                st.sms_targets.insert(id, target);
                st.sms_by_notif_key.insert(notif.notification_key.clone(), id);
                st.sms_by_thread
                    .insert((device_id.to_string(), notif.thread_key.clone()), id);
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

async fn next_activation_token(
    stream: &mut Option<ActivationTokenStream>,
) -> Option<ActivationToken> {
    match stream.as_mut() {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
}

async fn next_notification_replied(
    stream: &mut Option<NotificationRepliedStream>,
) -> Option<NotificationReplied> {
    match stream.as_mut() {
        Some(s) => s.next().await,
        None => std::future::pending().await,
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

fn copy_to_clipboard(text: &str) {
    let payload = text.to_string();
    std::thread::spawn(move || {
        if let Ok(mut child) = std::process::Command::new("wl-copy")
            .arg(&payload)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Ok(status) = child.wait() {
                if status.success() {
                    return;
                }
            }
        }
        if let Ok(mut child) = std::process::Command::new("xclip")
            .args(["-selection", "clipboard"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(payload.as_bytes());
            }
            let _ = child.wait();
        }
    });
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
