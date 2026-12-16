use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use armada_updater::{
    build_http_client, check_latest_release, detect_install, updates_disabled_by_env,
    FoundPackage, InstallKind, UpdateError, CHECK_INTERVAL, CURRENT_VERSION,
};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;
use tracing::{debug, warn};
use zbus::Connection;

use crate::dbus_api::{DaemonDbus, DBUS_OBJECT_PATH};
use crate::notify::Notifier;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableUpdateInfo {
    pub version: String,
    pub install_kind: InstallKind,
}

#[derive(Default)]
pub struct DaemonUpdaterState {
    current: RwLock<Option<AvailableUpdateInfo>>,
}

impl DaemonUpdaterState {
    pub fn get(&self) -> Option<AvailableUpdateInfo> {
        self.current.read().expect("updater state lock poisoned").clone()
    }

    pub fn get_json(&self) -> String {
        match self.get() {
            Some(ref info) => serde_json::to_string(info).unwrap_or_default(),
            None => String::new(),
        }
    }

    pub fn set(&self, next: Option<AvailableUpdateInfo>) -> bool {
        let mut guard = self.current.write().expect("updater state lock poisoned");
        if *guard == next {
            return false;
        }
        *guard = next;
        true
    }
}

pub fn notified_version_path(data_dir: &Path) -> PathBuf {
    data_dir.join("notified-update-version")
}

pub fn should_notify_version(data_dir: &Path, version: &str) -> bool {
    let target = version.trim();
    if target.is_empty() {
        return false;
    }
    match fs::read_to_string(notified_version_path(data_dir)) {
        Ok(recorded) => recorded.trim() != target,
        Err(_) => true,
    }
}

pub fn record_notified_version(data_dir: &Path, version: &str) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let path = notified_version_path(data_dir);
    let tmp = path.with_extension("tmp");
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(version.trim().as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e
    })
}

pub fn spawn_daemon_update_checker(
    conn: Connection,
    notifier_cell: Arc<OnceCell<Notifier>>,
    updater_state: Arc<DaemonUpdaterState>,
    data_dir: PathBuf,
) {
    tokio::spawn(async move {
        if updates_disabled_by_env() {
            debug!("ARMADA_NO_UPDATE set: daemon update checker disabled");
            return;
        }

        let Some(how) = detect_install().await else {
            debug!("armada-daemon not installed from a package: daemon update checker disabled");
            return;
        };

        let client = match build_http_client(CURRENT_VERSION) {
            Ok(c) => c,
            Err(e) => {
                warn!("daemon update HTTP client init failed: {e}");
                return;
            }
        };

        // Give session networking a moment to come up after login before checking.
        tokio::time::sleep(Duration::from_secs(10)).await;

        let first = check_latest_release(&client, how.kind, CURRENT_VERSION).await;
        if let Err(ref e) = first {
            debug!("initial daemon update check failed ({e}); retrying in 60s");
            tokio::time::sleep(Duration::from_secs(60)).await;
            let retry = check_latest_release(&client, how.kind, CURRENT_VERSION).await;
            handle_check_result(
                &conn,
                &notifier_cell,
                &updater_state,
                &data_dir,
                how.kind,
                retry,
            )
            .await;
        } else {
            handle_check_result(
                &conn,
                &notifier_cell,
                &updater_state,
                &data_dir,
                how.kind,
                first,
            )
            .await;
        }

        loop {
            tokio::time::sleep(CHECK_INTERVAL).await;
            let res = check_latest_release(&client, how.kind, CURRENT_VERSION).await;
            handle_check_result(
                &conn,
                &notifier_cell,
                &updater_state,
                &data_dir,
                how.kind,
                res,
            )
            .await;
        }
    });
}

async fn handle_check_result(
    conn: &Connection,
    notifier_cell: &Arc<OnceCell<Notifier>>,
    updater_state: &Arc<DaemonUpdaterState>,
    data_dir: &Path,
    install_kind: InstallKind,
    res: Result<Option<FoundPackage>, UpdateError>,
) {
    match res {
        Ok(Some(found)) => {
            let info = AvailableUpdateInfo {
                version: found.version.clone(),
                install_kind,
            };
            if updater_state.set(Some(info.clone())) {
                if let Ok(json_str) = serde_json::to_string(&info) {
                    emit_update_available(conn, &json_str).await;
                }
            }
            if should_notify_version(data_dir, &found.version) {
                if let Err(e) = record_notified_version(data_dir, &found.version) {
                    warn!("failed to record notified update version: {e}");
                }
                if let Some(notifier) = notifier_cell.get() {
                    notifier.update_available(&found.version).await;
                }
            }
        }
        Ok(None) => {
            if updater_state.set(None) {
                emit_update_available(conn, "").await;
            }
        }
        Err(e) => {
            debug!("daemon update check failed: {e}");
        }
    }
}

async fn emit_update_available(conn: &Connection, update_json: &str) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, DaemonDbus>(DBUS_OBJECT_PATH)
        .await
    {
        let emitter = iface_ref.signal_emitter();
        let _ = DaemonDbus::update_available(emitter, update_json).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn daemon_updater_state_tracks_changes_and_json() {
        let state = DaemonUpdaterState::default();
        assert!(state.get().is_none());
        assert_eq!(state.get_json(), "");
        assert!(!state.set(None));

        let v1 = AvailableUpdateInfo {
            version: "0.4.0".into(),
            install_kind: InstallKind::Rpm,
        };
        assert!(state.set(Some(v1.clone())));
        assert!(!state.set(Some(v1.clone())));
        assert_eq!(state.get(), Some(v1));
        assert!(state.get_json().contains("\"0.4.0\""));

        assert!(state.set(None));
        assert_eq!(state.get_json(), "");
    }

    #[test]
    fn notified_version_persists_once_per_version() {
        let dir = TempDir::new().unwrap();
        assert!(should_notify_version(dir.path(), "0.4.0"));
        assert!(!should_notify_version(dir.path(), ""));

        record_notified_version(dir.path(), "0.4.0").unwrap();
        assert!(!should_notify_version(dir.path(), "0.4.0"));
        assert!(should_notify_version(dir.path(), "0.4.1"));

        record_notified_version(dir.path(), "0.4.1").unwrap();
        assert!(!should_notify_version(dir.path(), "0.4.1"));
        assert!(should_notify_version(dir.path(), "0.4.0"));
    }
}
