//! Desktop notifications via `org.freedesktop.Notifications` (GNOME Shell,
//! KDE, dunst, ...), with "Open File" / "Open Downloads" action buttons.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::StreamExt;
use tokio::sync::Mutex;
use tracing::{debug, warn};
use zbus::zvariant::Value;
use zbus::{proxy, Connection};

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

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

const ACTION_OPEN_FILE: &str = "open-file";
const ACTION_OPEN_DIR: &str = "open-dir";
const ACTION_DEFAULT: &str = "default";

#[derive(Clone)]
struct Target {
    /// Present only when exactly one file was received.
    file: Option<PathBuf>,
    dir: PathBuf,
}

#[derive(Clone)]
pub struct Notifier {
    conn: Connection,
    targets: Arc<Mutex<HashMap<u32, Target>>>,
}

impl Notifier {
    /// Connects the action listener and returns a handle for posting notifications.
    pub async fn start(conn: Connection) -> zbus::Result<Self> {
        let targets: Arc<Mutex<HashMap<u32, Target>>> = Arc::new(Mutex::new(HashMap::new()));
        let proxy = NotificationsProxy::new(&conn).await?;
        let mut actions = proxy.receive_action_invoked().await?;
        let mut closed = proxy.receive_notification_closed().await?;

        let t = targets.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(sig) = actions.next() => {
                        let Ok(args) = sig.args() else { continue };
                        let target = t.lock().await.get(&args.id).cloned();
                        let Some(target) = target else { continue };
                        match args.action_key.as_str() {
                            ACTION_OPEN_FILE | ACTION_DEFAULT => match target.file.as_ref() {
                                Some(f) => open_path(f),
                                None => open_path(&target.dir),
                            },
                            ACTION_OPEN_DIR => open_path(&target.dir),
                            other => debug!("unknown notification action {other}"),
                        }
                    }
                    Some(sig) = closed.next() => {
                        if let Ok(args) = sig.args() {
                            t.lock().await.remove(&args.id);
                        }
                    }
                    else => break,
                }
            }
        });

        Ok(Self { conn, targets })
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
        // "default" is triggered by clicking the notification body.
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
                self.targets.lock().await.insert(id, Target { file, dir });
            }
            Err(e) => warn!("failed to show notification: {e}"),
        }
    }

    /// Posts a desktop notification for an incoming text snippet.
    pub async fn message_received(&self, sender_name: &str, text: &str) {
        let preview = message_preview(text);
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

    /// Manual smoke test: needs a session bus and notification server.
    /// Run with `cargo test -p armada-daemon -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn shows_file_received_notification() {
        let conn = Connection::session().await.unwrap();
        let n = Notifier::start(conn).await.unwrap();
        let dir = std::env::temp_dir();
        n.file_received(&[dir.join("armada-smoke.txt")], &dir).await;
        assert_eq!(n.targets.lock().await.len(), 1);
    }
}
