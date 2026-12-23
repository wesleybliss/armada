use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use armada_core::{ArmadaError, MessageStorageMode, Result};
use serde::{Deserialize, Serialize};

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonSettings {
    pub device_name: String,
    pub download_dir: PathBuf,
    #[serde(default)]
    pub message_storage: MessageStorageMode,
    pub markdown_dir: PathBuf,
    #[serde(default = "default_true")]
    pub notify_file_received: bool,
    #[serde(default = "default_true")]
    pub notify_message_received: bool,
    #[serde(default = "default_true")]
    pub notify_sms_received: bool,
    #[serde(default = "default_true")]
    pub auto_open_shared_links: bool,
    #[serde(default = "default_true")]
    pub notify_link_received: bool,
    #[serde(default = "default_true")]
    pub enter_to_send: bool,
    #[serde(default = "default_true")]
    pub enable_tailscale: bool,
    #[serde(default = "default_true")]
    pub allow_peer_relay: bool,
}

#[derive(Debug, Deserialize, Default)]
struct PartialDaemonSettings {
    device_name: Option<String>,
    download_dir: Option<PathBuf>,
    message_storage: Option<MessageStorageMode>,
    markdown_dir: Option<PathBuf>,
    notify_file_received: Option<bool>,
    notify_message_received: Option<bool>,
    notify_sms_received: Option<bool>,
    auto_open_shared_links: Option<bool>,
    notify_link_received: Option<bool>,
    enter_to_send: Option<bool>,
    enable_tailscale: Option<bool>,
    allow_peer_relay: Option<bool>,
}

pub fn default_markdown_dir(data_dir: &Path) -> PathBuf {
    dirs::document_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Documents")))
        .map(|d| d.join("Armada").join("Messages"))
        .unwrap_or_else(|| data_dir.join("messages"))
}

pub struct SettingsStore {
    path: PathBuf,
    current: RwLock<DaemonSettings>,
}

impl SettingsStore {
    pub fn load_or_default(
        data_dir: &Path,
        default_device_name: String,
        default_download_dir: PathBuf,
    ) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join("settings.json");
        let defaults = DaemonSettings {
            device_name: default_device_name,
            download_dir: default_download_dir,
            message_storage: MessageStorageMode::Ephemeral,
            markdown_dir: default_markdown_dir(data_dir),
            notify_file_received: true,
            notify_message_received: true,
            notify_sms_received: true,
            auto_open_shared_links: true,
            notify_link_received: true,
            enter_to_send: true,
            enable_tailscale: true,
            allow_peer_relay: true,
        };

        let resolved = if path.exists() {
            let bytes = fs::read(&path)?;
            let partial: PartialDaemonSettings = serde_json::from_slice(&bytes)?;
            DaemonSettings {
                device_name: partial
                    .device_name
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(defaults.device_name),
                download_dir: partial
                    .download_dir
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(defaults.download_dir),
                message_storage: partial.message_storage.unwrap_or(defaults.message_storage),
                markdown_dir: partial
                    .markdown_dir
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(defaults.markdown_dir),
                notify_file_received: partial
                    .notify_file_received
                    .unwrap_or(defaults.notify_file_received),
                notify_message_received: partial
                    .notify_message_received
                    .unwrap_or(defaults.notify_message_received),
                notify_sms_received: partial
                    .notify_sms_received
                    .unwrap_or(defaults.notify_sms_received),
                auto_open_shared_links: partial
                    .auto_open_shared_links
                    .unwrap_or(defaults.auto_open_shared_links),
                notify_link_received: partial
                    .notify_link_received
                    .unwrap_or(defaults.notify_link_received),
                enter_to_send: partial.enter_to_send.unwrap_or(defaults.enter_to_send),
                enable_tailscale: partial
                    .enable_tailscale
                    .unwrap_or(defaults.enable_tailscale),
                allow_peer_relay: partial
                    .allow_peer_relay
                    .unwrap_or(defaults.allow_peer_relay),
            }
        } else {
            defaults
        };

        Ok(Self {
            path,
            current: RwLock::new(resolved),
        })
    }

    pub fn get(&self) -> DaemonSettings {
        self.current.read().expect("settings lock poisoned").clone()
    }

    pub fn save(&self, settings: DaemonSettings) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(&settings)?;
        let tmp = self.path.with_extension("json.tmp");
        {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&json)?;
            file.sync_all()?;
        }
        fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            ArmadaError::Io(e)
        })?;
        *self.current.write().expect("settings lock poisoned") = settings;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn loads_defaults_partial_json_and_persists() {
        let dir = TempDir::new().unwrap();
        let dl = dir.path().join("Downloads");

        // Missing file -> defaults
        let store = SettingsStore::load_or_default(dir.path(), "my-pc".into(), dl.clone()).unwrap();
        let initial = store.get();
        assert_eq!(initial.device_name, "my-pc");
        assert_eq!(initial.download_dir, dl);
        assert_eq!(initial.message_storage, MessageStorageMode::Ephemeral);
        assert!(initial.notify_file_received);
        assert!(initial.notify_message_received);
        assert!(initial.notify_sms_received);
        assert!(initial.auto_open_shared_links);
        assert!(initial.notify_link_received);
        assert!(initial.enter_to_send);
        assert!(initial.enable_tailscale);
        assert!(initial.allow_peer_relay);

        // Save updated settings -> persists across reload
        let mut updated = initial.clone();
        updated.device_name = "workstation".into();
        updated.message_storage = MessageStorageMode::Markdown;
        updated.markdown_dir = dir.path().join("md");
        updated.auto_open_shared_links = false;
        updated.notify_link_received = false;
        updated.enter_to_send = false;
        updated.enable_tailscale = false;
        updated.allow_peer_relay = false;
        store.save(updated.clone()).unwrap();

        let reloaded = SettingsStore::load_or_default(dir.path(), "ignored".into(), dl.clone()).unwrap();
        assert_eq!(reloaded.get(), updated);

        // Partial JSON fills missing fields with defaults
        fs::write(
            dir.path().join("settings.json"),
            r#"{"message_storage": "database", "notify_message_received": false}"#,
        )
        .unwrap();
        let partial = SettingsStore::load_or_default(dir.path(), "fallback".into(), dl.clone()).unwrap();
        let p = partial.get();
        assert_eq!(p.device_name, "fallback");
        assert_eq!(p.download_dir, dl);
        assert_eq!(p.message_storage, MessageStorageMode::Database);
        assert!(!p.notify_message_received);
        assert!(p.notify_sms_received);
        assert!(p.notify_file_received);
        assert!(p.auto_open_shared_links);
        assert!(p.notify_link_received);
        assert!(p.enter_to_send);
        assert!(p.enable_tailscale);
        assert!(p.allow_peer_relay);
    }
}
