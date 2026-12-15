use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use armada_core::{ArmadaEvent, ArmadaNode, BatteryProvider, TransferDirection};

use crate::notify::{message_preview, Notifier};
use serde_json::json;
use tracing::{debug, warn};
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface, Connection};

pub const DBUS_BUS_NAME: &str = "com.gammagamma.armada.Daemon";
pub const DBUS_OBJECT_PATH: &str = "/com/gammagamma/armada/Daemon";

pub struct DaemonDbus {
    node: Arc<ArmadaNode>,
    battery: Arc<dyn BatteryProvider>,
}

impl DaemonDbus {
    pub fn new(node: Arc<ArmadaNode>, battery: Arc<dyn BatteryProvider>) -> Self {
        Self { node, battery }
    }
}

fn to_fdo_err(err: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(err.to_string())
}

#[interface(name = "com.gammagamma.armada.Daemon")]
impl DaemonDbus {
    async fn get_local_info(&self) -> fdo::Result<String> {
        let info = self.node.local_info().await;
        let local_battery = self.battery.current();
        let val = json!({
            "device_id": info.device_id,
            "device_name": info.device_name,
            "device_type": info.device_type,
            "tcp_port": info.tcp_port,
            "udp_port": info.udp_port,
            "cert_fingerprint": info.cert_fingerprint,
            "spki_fingerprint": info.spki_fingerprint,
            "download_dir": info.download_dir,
            "local_battery": local_battery,
        });
        serde_json::to_string(&val).map_err(to_fdo_err)
    }

    async fn list_devices(&self) -> fdo::Result<String> {
        let peers = self.node.list_peers().await;
        serde_json::to_string(&peers).map_err(to_fdo_err)
    }

    async fn list_transfers(&self) -> fdo::Result<String> {
        let transfers = self.node.list_transfers().await;
        serde_json::to_string(&transfers).map_err(to_fdo_err)
    }

    async fn list_pending_pair_requests(&self) -> fdo::Result<String> {
        let pending = self.node.list_pending_pair_requests().await;
        serde_json::to_string(&pending).map_err(to_fdo_err)
    }

    async fn trigger_discovery(&self) -> fdo::Result<()> {
        self.node.trigger_discovery();
        Ok(())
    }

    async fn request_pair(&self, device_id: String) -> fdo::Result<String> {
        self.node.request_pair(&device_id).await.map_err(to_fdo_err)
    }

    async fn request_pair_by_address(&self, address: String) -> fdo::Result<String> {
        let addr: SocketAddr = address.parse().map_err(to_fdo_err)?;
        let (device_id, verification_code) = self
            .node
            .request_pair_by_address(addr)
            .await
            .map_err(to_fdo_err)?;
        serde_json::to_string(&json!({
            "device_id": device_id,
            "verification_code": verification_code,
        }))
        .map_err(to_fdo_err)
    }

    async fn approve_pair(&self, device_id: String) -> fdo::Result<()> {
        self.node.approve_pair(&device_id).await.map_err(to_fdo_err)
    }

    async fn reject_pair(&self, device_id: String) -> fdo::Result<()> {
        self.node
            .reject_pair(&device_id, Some("rejected_by_user".into()))
            .await
            .map_err(to_fdo_err)
    }

    async fn unpair_device(&self, device_id: String) -> fdo::Result<()> {
        self.node
            .unpair_device(&device_id)
            .await
            .map_err(to_fdo_err)
    }

    async fn send_files(&self, device_id: String, file_paths: Vec<String>) -> fdo::Result<String> {
        let paths: Vec<PathBuf> = file_paths.into_iter().map(PathBuf::from).collect();
        let snap = self
            .node
            .send_files(&device_id, paths)
            .await
            .map_err(to_fdo_err)?;
        Ok(snap.transfer_id)
    }

    async fn cancel_transfer(&self, transfer_id: String) -> fdo::Result<()> {
        self.node
            .cancel_transfer(&transfer_id)
            .await
            .map_err(to_fdo_err)
    }

    async fn set_download_dir(&self, path: String) -> fdo::Result<()> {
        self.node
            .set_download_dir(PathBuf::from(path))
            .await
            .map_err(to_fdo_err)
    }

    async fn get_download_dir(&self) -> fdo::Result<String> {
        let info = self.node.local_info().await;
        Ok(info.download_dir.display().to_string())
    }

    async fn list_messages(&self, device_id: String) -> fdo::Result<String> {
        let filter = if device_id.is_empty() {
            None
        } else {
            Some(device_id.as_str())
        };
        let msgs = self.node.list_messages(filter).await;
        serde_json::to_string(&msgs).map_err(to_fdo_err)
    }

    async fn send_message(&self, device_id: String, text: String) -> fdo::Result<String> {
        let rec = self
            .node
            .send_message(&device_id, &text)
            .await
            .map_err(to_fdo_err)?;
        serde_json::to_string(&rec).map_err(to_fdo_err)
    }

    #[zbus(signal)]
    pub async fn devices_changed(
        emitter: &SignalEmitter<'_>,
        devices_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn pairing_requested(
        emitter: &SignalEmitter<'_>,
        request_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn transfers_changed(
        emitter: &SignalEmitter<'_>,
        transfers_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn messages_changed(
        emitter: &SignalEmitter<'_>,
        messages_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn notification(
        emitter: &SignalEmitter<'_>,
        title: &str,
        body: &str,
    ) -> zbus::Result<()>;
}

pub fn spawn_dbus_event_bridge(
    conn: Connection,
    node: Arc<ArmadaNode>,
    notifier: Option<Notifier>,
) {
    let mut rx = node.subscribe();
    tokio::spawn(async move {
        let iface_ref = match conn
            .object_server()
            .interface::<_, DaemonDbus>(DBUS_OBJECT_PATH)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                warn!("failed to acquire DaemonDbus interface ref for signals: {e}");
                return;
            }
        };

        loop {
            let evt = match rx.recv().await {
                Ok(e) => e,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let emitter = iface_ref.signal_emitter();
                    let peers = node.list_peers().await;
                    if let Ok(json_str) = serde_json::to_string(&peers) {
                        let _ = DaemonDbus::devices_changed(emitter, &json_str).await;
                    }
                    let transfers = node.list_transfers().await;
                    if let Ok(json_str) = serde_json::to_string(&transfers) {
                        let _ = DaemonDbus::transfers_changed(emitter, &json_str).await;
                    }
                    let messages = node.list_messages(None).await;
                    if let Ok(json_str) = serde_json::to_string(&messages) {
                        let _ = DaemonDbus::messages_changed(emitter, &json_str).await;
                    }
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };

            let emitter = iface_ref.signal_emitter();
            match evt {
                ArmadaEvent::DiscoveryFound { .. }
                | ArmadaEvent::DiscoveryLost { .. }
                | ArmadaEvent::PeerStateChanged { .. }
                | ArmadaEvent::Paired { .. }
                | ArmadaEvent::PairingRejected { .. }
                | ArmadaEvent::Unpaired { .. }
                | ArmadaEvent::BatteryUpdated { .. } => {
                    let peers = node.list_peers().await;
                    if let Ok(json_str) = serde_json::to_string(&peers) {
                        if let Err(e) = DaemonDbus::devices_changed(emitter, &json_str).await {
                            debug!("devices_changed signal error: {e}");
                        }
                    }
                }
                ArmadaEvent::PairingRequested {
                    device_id,
                    device_name,
                    device_type,
                    verification_code,
                    cert_fingerprint,
                } => {
                    let req = json!({
                        "device_id": device_id,
                        "device_name": device_name,
                        "device_type": device_type,
                        "verification_code": verification_code,
                        "cert_fingerprint": cert_fingerprint,
                        "incoming": true,
                    });
                    if let Ok(req_str) = serde_json::to_string(&req) {
                        let _ = DaemonDbus::pairing_requested(emitter, &req_str).await;
                    }
                    let _ = DaemonDbus::notification(
                        emitter,
                        "Armada Pairing Request",
                        &format!("{device_name} wants to pair (code {verification_code})"),
                    )
                    .await;
                    let peers = node.list_peers().await;
                    if let Ok(json_str) = serde_json::to_string(&peers) {
                        let _ = DaemonDbus::devices_changed(emitter, &json_str).await;
                    }
                }
                ArmadaEvent::TransferOffered { .. }
                | ArmadaEvent::TransferProgress { .. }
                | ArmadaEvent::TransferCompleted { .. }
                | ArmadaEvent::TransferCancelled { .. }
                | ArmadaEvent::TransferFailed { .. } => {
                    let transfers = node.list_transfers().await;
                    if let Ok(json_str) = serde_json::to_string(&transfers) {
                        let _ = DaemonDbus::transfers_changed(emitter, &json_str).await;
                    }
                    if let ArmadaEvent::TransferCompleted { transfer } = evt {
                        if transfer.direction == TransferDirection::Incoming {
                            if let Some(n) = notifier.as_ref() {
                                let files: Vec<PathBuf> = transfer
                                    .items
                                    .iter()
                                    .filter_map(|i| i.local_path.clone())
                                    .collect();
                                let dl = node.local_info().await.download_dir;
                                n.file_received(&files, &dl).await;
                                continue;
                            }
                        }
                        let _ = DaemonDbus::notification(
                            emitter,
                            "Armada Transfer Complete",
                            &format!(
                                "Finished transferring {} file(s)",
                                transfer.items.len()
                            ),
                        )
                        .await;
                    } else if let ArmadaEvent::TransferFailed { transfer } = evt {
                        let msg = transfer
                            .error
                            .unwrap_or_else(|| "Transfer failed".to_string());
                        let _ = DaemonDbus::notification(emitter, "Armada Transfer Failed", &msg)
                            .await;
                    }
                }
                ArmadaEvent::MessageSent { .. } => {
                    let messages = node.list_messages(None).await;
                    if let Ok(json_str) = serde_json::to_string(&messages) {
                        let _ = DaemonDbus::messages_changed(emitter, &json_str).await;
                    }
                }
                ArmadaEvent::MessageReceived { message } => {
                    let messages = node.list_messages(None).await;
                    if let Ok(json_str) = serde_json::to_string(&messages) {
                        let _ = DaemonDbus::messages_changed(emitter, &json_str).await;
                    }
                    let sender_name = node
                        .list_peers()
                        .await
                        .into_iter()
                        .find(|p| p.device_id == message.device_id)
                        .map(|p| p.device_name)
                        .unwrap_or_else(|| message.device_id.clone());
                    if let Some(n) = notifier.as_ref() {
                        n.message_received(&sender_name, &message.text).await;
                    } else {
                        let preview = message_preview(&message.text);
                        let _ = DaemonDbus::notification(
                            emitter,
                            &format!("Message from {sender_name}"),
                            &preview,
                        )
                        .await;
                    }
                }
                ArmadaEvent::SecurityError { code, message, .. } => {
                    let _ = DaemonDbus::notification(
                        emitter,
                        &format!("Armada Security Alert ({code})"),
                        &message,
                    )
                    .await;
                    let peers = node.list_peers().await;
                    if let Ok(json_str) = serde_json::to_string(&peers) {
                        let _ = DaemonDbus::devices_changed(emitter, &json_str).await;
                    }
                }
            }
        }
    });
}
