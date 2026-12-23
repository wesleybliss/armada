use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use armada_core::{
    validate_sms_reply_text, ArmadaEvent, ArmadaNode, BatteryProvider, PeerAccessConfig,
    SmsNotificationDismissedPayload, SmsReplyPayload, SmsReplyResultPayload, TransferDirection,
};
use serde_json::json;
use tokio::sync::OnceCell;
use tracing::{debug, warn};
use uuid::Uuid;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface, Connection};

use crate::notify::{message_preview, spawn_armada_ui, Notifier};
use crate::settings::{DaemonSettings, SettingsStore};
use crate::sms_store::SmsDaemonState;
use crate::updater::DaemonUpdaterState;

pub const DBUS_BUS_NAME: &str = "com.gammagamma.armada.Daemon";
pub const DBUS_OBJECT_PATH: &str = "/com/gammagamma/armada/Daemon";

pub struct DaemonDbus {
    conn: Arc<OnceCell<Connection>>,
    node: Arc<ArmadaNode>,
    battery: Arc<dyn BatteryProvider>,
    settings: Arc<SettingsStore>,
    sms_state: Arc<SmsDaemonState>,
    notifier: Arc<OnceCell<Notifier>>,
    updater: Arc<DaemonUpdaterState>,
}

impl DaemonDbus {
    pub fn new(
        conn: Arc<OnceCell<Connection>>,
        node: Arc<ArmadaNode>,
        battery: Arc<dyn BatteryProvider>,
        settings: Arc<SettingsStore>,
        sms_state: Arc<SmsDaemonState>,
        notifier: Arc<OnceCell<Notifier>>,
        updater: Arc<DaemonUpdaterState>,
    ) -> Self {
        Self {
            conn,
            node,
            battery,
            settings,
            sms_state,
            notifier,
            updater,
        }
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
            "capabilities": info.capabilities,
            "form_factor": info.form_factor,
            "tcp_port": info.tcp_port,
            "udp_port": info.udp_port,
            "cert_fingerprint": info.cert_fingerprint,
            "spki_fingerprint": info.spki_fingerprint,
            "download_dir": info.download_dir,
            "local_battery": local_battery,
            "tailscale": info.tailscale,
            "allow_peer_relay": info.allow_peer_relay,
            "active_relay_count": info.active_relay_count,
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
        let (device_id, verification_code) = self
            .node
            .request_pair_by_address_str(&address)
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

    async fn get_peer_access_config(&self, device_id: String) -> fdo::Result<String> {
        let cfg = self
            .node
            .get_peer_access_config(&device_id)
            .await
            .map_err(to_fdo_err)?;
        serde_json::to_string(&cfg).map_err(to_fdo_err)
    }

    async fn update_peer_access_config(
        &self,
        device_id: String,
        config_json: String,
    ) -> fdo::Result<String> {
        let cfg: PeerAccessConfig = serde_json::from_str(&config_json).map_err(to_fdo_err)?;
        let updated = self
            .node
            .update_peer_access_config(&device_id, cfg)
            .await
            .map_err(to_fdo_err)?;
        serde_json::to_string(&updated).map_err(to_fdo_err)
    }

    async fn connect_peer_via_route(
        &self,
        device_id: String,
        route_id: String,
    ) -> fdo::Result<()> {
        let route_opt = (!route_id.trim().is_empty()).then_some(route_id.as_str());
        self.node
            .connect_peer_via_route(&device_id, route_opt)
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

    async fn set_download_dir(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        path: String,
    ) -> fdo::Result<()> {
        let pb = PathBuf::from(path);
        self.node
            .set_download_dir(pb.clone())
            .await
            .map_err(to_fdo_err)?;
        let mut updated = self.settings.get();
        updated.download_dir = pb;
        self.settings.save(updated.clone()).map_err(to_fdo_err)?;
        if let Ok(json_str) = serde_json::to_string(&updated) {
            let _ = DaemonDbus::settings_changed(&emitter, &json_str).await;
        }
        Ok(())
    }

    async fn get_download_dir(&self) -> fdo::Result<String> {
        let info = self.node.local_info().await;
        Ok(info.download_dir.display().to_string())
    }

    async fn get_settings(&self) -> fdo::Result<String> {
        serde_json::to_string(&self.settings.get()).map_err(to_fdo_err)
    }

    async fn update_settings(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        settings_json: String,
    ) -> fdo::Result<String> {
        let mut next: DaemonSettings = serde_json::from_str(&settings_json).map_err(to_fdo_err)?;
        next.device_name = next.device_name.trim().to_string();
        if next.device_name.is_empty() {
            return Err(fdo::Error::InvalidArgs(
                "device_name cannot be empty".into(),
            ));
        }
        if next.download_dir.as_os_str().is_empty() {
            return Err(fdo::Error::InvalidArgs(
                "download_dir cannot be empty".into(),
            ));
        }
        if next.markdown_dir.as_os_str().is_empty() {
            return Err(fdo::Error::InvalidArgs(
                "markdown_dir cannot be empty".into(),
            ));
        }

        let prev = self.settings.get();
        if next.download_dir != prev.download_dir {
            self.node
                .set_download_dir(next.download_dir.clone())
                .await
                .map_err(to_fdo_err)?;
        }
        if next.device_name != prev.device_name {
            self.node
                .set_device_name(next.device_name.clone())
                .await
                .map_err(to_fdo_err)?;
        }
        if next.message_storage != prev.message_storage || next.markdown_dir != prev.markdown_dir {
            self.node
                .set_message_storage(next.message_storage, Some(next.markdown_dir.clone()))
                .await
                .map_err(to_fdo_err)?;
        }
        if next.enable_tailscale != prev.enable_tailscale {
            self.node
                .set_tailscale_enabled(next.enable_tailscale)
                .await;
        }
        if next.allow_peer_relay != prev.allow_peer_relay {
            self.node
                .set_allow_peer_relay(next.allow_peer_relay)
                .await;
        }

        self.settings.save(next.clone()).map_err(to_fdo_err)?;
        let json_str = serde_json::to_string(&next).map_err(to_fdo_err)?;
        let _ = DaemonDbus::settings_changed(&emitter, &json_str).await;
        Ok(json_str)
    }

    async fn clear_messages(&self) -> fdo::Result<()> {
        self.node.clear_messages().await.map_err(to_fdo_err)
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

    async fn share_url(
        &self,
        device_id: String,
        url: String,
        title: String,
    ) -> fdo::Result<String> {
        let title_opt = (!title.trim().is_empty()).then_some(title.as_str());
        let rec = self
            .node
            .share_url(&device_id, &url, title_opt)
            .await
            .map_err(to_fdo_err)?;
        serde_json::to_string(&rec).map_err(to_fdo_err)
    }

    async fn list_sms_conversations(&self, device_id: String) -> fdo::Result<String> {
        let convs = self.sms_state.list_conversations(&device_id).await;
        serde_json::to_string(&convs).map_err(to_fdo_err)
    }

    async fn list_sms_messages(
        &self,
        device_id: String,
        thread_key: String,
    ) -> fdo::Result<String> {
        let msgs = self.sms_state.list_messages(&device_id, &thread_key).await;
        serde_json::to_string(&msgs).map_err(to_fdo_err)
    }

    async fn get_sms_capabilities(&self, device_id: String) -> fdo::Result<String> {
        let caps = self.sms_state.get_capabilities(&device_id).await;
        serde_json::to_string(&caps).map_err(to_fdo_err)
    }

    async fn refresh_sms_conversations(&self, device_id: String) -> fdo::Result<()> {
        self.node
            .request_sms_conversations(&device_id, 50)
            .await
            .map(|_| ())
            .map_err(to_fdo_err)
    }

    async fn refresh_sms_messages(
        &self,
        device_id: String,
        thread_key: String,
        before_ts_ms: i64,
    ) -> fdo::Result<()> {
        let before = if before_ts_ms > 0 {
            Some(before_ts_ms)
        } else {
            None
        };
        self.node
            .request_sms_messages(&device_id, &thread_key, 50, before)
            .await
            .map(|_| ())
            .map_err(to_fdo_err)
    }

    async fn mark_sms_read(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        device_id: String,
        thread_key: String,
    ) -> fdo::Result<()> {
        if self.sms_state.mark_thread_read(&device_id, &thread_key).await {
            let convs = self.sms_state.list_conversations(&device_id).await;
            if let Ok(json_str) = serde_json::to_string(&convs) {
                let _ = DaemonDbus::sms_conversations_changed(&emitter, &device_id, &json_str).await;
            }
        }
        Ok(())
    }

    async fn reply_sms(
        &self,
        device_id: String,
        thread_key: String,
        reply_key: String,
        addresses: Vec<String>,
        body: String,
    ) -> fdo::Result<String> {
        let conn = self
            .conn
            .get()
            .ok_or_else(|| fdo::Error::Failed("Daemon D-Bus connection not ready".into()))?;
        let res = dispatch_sms_reply(
            conn,
            &self.node,
            &self.sms_state,
            self.notifier.get(),
            device_id,
            thread_key,
            reply_key,
            addresses,
            body,
        )
        .await
        .map_err(fdo::Error::Failed)?;
        serde_json::to_string(&res).map_err(to_fdo_err)
    }

    async fn open_sms_chat(
        &self,
        device_id: String,
        thread_key: String,
        activation_token: String,
    ) -> fdo::Result<()> {
        let tok = if activation_token.trim().is_empty() {
            None
        } else {
            Some(activation_token.as_str())
        };
        if thread_key.trim().is_empty() {
            spawn_armada_ui(&["--sms", &device_id], tok);
        } else {
            spawn_armada_ui(&["--open-sms", &device_id, &thread_key], tok);
        }
        Ok(())
    }

    async fn open_app(&self, page: String, activation_token: String) -> fdo::Result<()> {
        let tok = if activation_token.trim().is_empty() {
            None
        } else {
            Some(activation_token.as_str())
        };
        match page.trim() {
            "settings" => spawn_armada_ui(&["--settings"], tok),
            "update" => spawn_armada_ui(&["--update"], tok),
            _ => spawn_armada_ui(&[], tok),
        }
        Ok(())
    }

    async fn get_available_update(&self) -> fdo::Result<String> {
        Ok(self.updater.get_json())
    }

    async fn open_messages(&self, device_id: String, activation_token: String) -> fdo::Result<()> {
        let tok = if activation_token.trim().is_empty() {
            None
        } else {
            Some(activation_token.as_str())
        };
        if device_id.trim().is_empty() {
            spawn_armada_ui(&[], tok);
        } else {
            spawn_armada_ui(&["--messages", &device_id], tok);
        }
        Ok(())
    }

    async fn open_send_files(&self, device_id: String, activation_token: String) -> fdo::Result<()> {
        let tok = if activation_token.trim().is_empty() {
            None
        } else {
            Some(activation_token.as_str())
        };
        if device_id.trim().is_empty() {
            spawn_armada_ui(&[], tok);
        } else {
            spawn_armada_ui(&["--send-files", &device_id], tok);
        }
        Ok(())
    }

    async fn dismiss_sms_notification(
        &self,
        device_id: String,
        notification_key: String,
        thread_key: String,
    ) -> fdo::Result<()> {
        if let Some(n) = self.notifier.get() {
            n.close_sms_notification(&notification_key).await;
        }
        let tk = if thread_key.trim().is_empty() {
            None
        } else {
            Some(thread_key)
        };
        let _ = self
            .node
            .send_sms_notification_dismissed(
                &device_id,
                SmsNotificationDismissedPayload {
                    notification_key,
                    thread_key: tk,
                },
            )
            .await;
        Ok(())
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
    pub async fn url_shared(
        emitter: &SignalEmitter<'_>,
        share_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn sms_conversations_changed(
        emitter: &SignalEmitter<'_>,
        device_id: &str,
        conversations_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn sms_messages_changed(
        emitter: &SignalEmitter<'_>,
        device_id: &str,
        thread_key: &str,
        messages_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn sms_capabilities_changed(
        emitter: &SignalEmitter<'_>,
        device_id: &str,
        capabilities_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn settings_changed(
        emitter: &SignalEmitter<'_>,
        settings_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn local_info_changed(
        emitter: &SignalEmitter<'_>,
        local_info_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn notification(
        emitter: &SignalEmitter<'_>,
        title: &str,
        body: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn update_available(
        emitter: &SignalEmitter<'_>,
        update_json: &str,
    ) -> zbus::Result<()>;
}

#[allow(clippy::too_many_arguments)]
pub async fn dispatch_sms_reply(
    conn: &Connection,
    node: &Arc<ArmadaNode>,
    sms_state: &Arc<SmsDaemonState>,
    notifier: Option<&Notifier>,
    device_id: String,
    thread_key: String,
    reply_key: String,
    addresses: Vec<String>,
    body: String,
) -> Result<SmsReplyResultPayload, String> {
    validate_sms_reply_text(&body).map_err(|e| e.to_string())?;
    let conv_opt = sms_state.get_conversation(&device_id, &thread_key).await;
    let resolved_reply_key = if !reply_key.trim().is_empty() {
        Some(reply_key)
    } else {
        conv_opt.as_ref().and_then(|c| c.reply_key.clone())
    };
    let resolved_addresses = if !addresses.is_empty() {
        addresses
    } else {
        conv_opt
            .as_ref()
            .map(|c| c.addresses.clone())
            .unwrap_or_default()
    };

    let request_id = Uuid::new_v4().to_string();
    let rx = sms_state.register_pending_reply(&request_id).await;

    let payload = SmsReplyPayload {
        request_id: request_id.clone(),
        thread_key: thread_key.clone(),
        reply_key: resolved_reply_key,
        addresses: resolved_addresses,
        body,
    };

    if let Err(e) = node.send_sms_reply(&device_id, payload).await {
        sms_state.drop_pending_reply(&request_id).await;
        return Err(e.to_string());
    }

    match tokio::time::timeout(Duration::from_secs(10), rx).await {
        Ok(Ok(res)) => {
            if res.ok {
                if let Some(n) = notifier {
                    n.close_sms_thread(&device_id, &thread_key).await;
                }
                emit_sms_thread_and_convs(conn, sms_state, &device_id, &thread_key).await;
            }
            Ok(res)
        }
        Ok(Err(_)) => {
            sms_state.drop_pending_reply(&request_id).await;
            Err("Reply channel closed before phone responded".into())
        }
        Err(_) => {
            sms_state.drop_pending_reply(&request_id).await;
            Err("Timed out waiting for phone to confirm reply".into())
        }
    }
}

async fn emit_sms_thread_and_convs(
    conn: &Connection,
    sms_state: &Arc<SmsDaemonState>,
    device_id: &str,
    thread_key: &str,
) {
    let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, DaemonDbus>(DBUS_OBJECT_PATH)
        .await
    else {
        return;
    };
    let emitter = iface_ref.signal_emitter();
    let msgs = sms_state.list_messages(device_id, thread_key).await;
    if let Ok(json_str) = serde_json::to_string(&msgs) {
        let _ = DaemonDbus::sms_messages_changed(emitter, device_id, thread_key, &json_str).await;
    }
    let convs = sms_state.list_conversations(device_id).await;
    if let Ok(json_str) = serde_json::to_string(&convs) {
        let _ = DaemonDbus::sms_conversations_changed(emitter, device_id, &json_str).await;
    }
}

pub fn spawn_dbus_event_bridge(
    conn: Connection,
    node: Arc<ArmadaNode>,
    battery: Arc<dyn BatteryProvider>,
    mut rx: tokio::sync::broadcast::Receiver<ArmadaEvent>,
    notifier_cell: Arc<OnceCell<Notifier>>,
    settings: Arc<SettingsStore>,
    sms_state: Arc<SmsDaemonState>,
) {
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
                | ArmadaEvent::BatteryUpdated { .. }
                | ArmadaEvent::CapabilitiesUpdated { .. }
                | ArmadaEvent::PeerAccessUpdated { .. } => {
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
                    form_factor,
                    verification_code,
                    cert_fingerprint,
                } => {
                    let req = json!({
                        "device_id": device_id,
                        "device_name": device_name,
                        "device_type": device_type,
                        "form_factor": form_factor,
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
                            if !settings.get().notify_file_received {
                                continue;
                            }
                            if let Some(n) = notifier_cell.get() {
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
                ArmadaEvent::MessageSent { .. } | ArmadaEvent::MessagesChanged => {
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
                    if !settings.get().notify_message_received {
                        continue;
                    }
                    let sender_name = node
                        .list_peers()
                        .await
                        .into_iter()
                        .find(|p| p.device_id == message.device_id)
                        .map(|p| p.device_name)
                        .unwrap_or_else(|| message.device_id.clone());
                    if let Some(n) = notifier_cell.get() {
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
                ArmadaEvent::UrlSent { .. } => {}
                ArmadaEvent::UrlShared { share } => {
                    if let Ok(json_str) = serde_json::to_string(&share) {
                        let _ = DaemonDbus::url_shared(emitter, &json_str).await;
                    }
                    let cur_settings = settings.get();
                    if cur_settings.auto_open_shared_links {
                        let c = conn.clone();
                        let url = share.url.clone();
                        tokio::spawn(async move {
                            crate::notify::open_url(&c, &url, None).await;
                        });
                    }
                    if !cur_settings.notify_link_received {
                        continue;
                    }
                    let sender_name = node
                        .list_peers()
                        .await
                        .into_iter()
                        .find(|p| p.device_id == share.device_id)
                        .map(|p| p.device_name)
                        .unwrap_or_else(|| share.device_id.clone());
                    if let Some(n) = notifier_cell.get() {
                        n.link_received(
                            &sender_name,
                            &share.url,
                            share.title.as_deref(),
                            cur_settings.auto_open_shared_links,
                        )
                        .await;
                    } else {
                        let title = if cur_settings.auto_open_shared_links {
                            format!("Opened link from {sender_name}")
                        } else {
                            format!("Link from {sender_name}")
                        };
                        let preview = match share.title.as_deref() {
                            Some(t) if !t.trim().is_empty() => {
                                format!("{t}\n{}", message_preview(&share.url))
                            }
                            _ => message_preview(&share.url),
                        };
                        let _ = DaemonDbus::notification(emitter, &title, &preview).await;
                    }
                }
                ArmadaEvent::SmsNotificationReceived {
                    device_id,
                    notification,
                } => {
                    let thread_key = notification.thread_key.clone();
                    let (_, avatar_path, should_notify) = sms_state
                        .record_notification(&device_id, notification.clone())
                        .await;

                    let convs = sms_state.list_conversations(&device_id).await;
                    if let Ok(json_str) = serde_json::to_string(&convs) {
                        let _ = DaemonDbus::sms_conversations_changed(emitter, &device_id, &json_str).await;
                    }
                    let msgs = sms_state.list_messages(&device_id, &thread_key).await;
                    if let Ok(json_str) = serde_json::to_string(&msgs) {
                        let _ = DaemonDbus::sms_messages_changed(
                            emitter,
                            &device_id,
                            &thread_key,
                            &json_str,
                        )
                        .await;
                    }

                    if should_notify && settings.get().notify_sms_received {
                        if let Some(n) = notifier_cell.get() {
                            n.sms_received(&device_id, &notification, avatar_path.as_deref())
                                .await;
                        }
                    }
                }
                ArmadaEvent::SmsNotificationDismissed {
                    dismissed, ..
                } => {
                    if let Some(n) = notifier_cell.get() {
                        n.close_sms_notification(&dismissed.notification_key).await;
                    }
                }
                ArmadaEvent::SmsReplyResult { device_id, result } => {
                    let thread_key = result.thread_key.clone();
                    let (msgs_up, convs_up) = sms_state
                        .complete_pending_reply(&device_id, result)
                        .await;
                    if msgs_up {
                        let msgs = sms_state.list_messages(&device_id, &thread_key).await;
                        if let Ok(json_str) = serde_json::to_string(&msgs) {
                            let _ = DaemonDbus::sms_messages_changed(
                                emitter,
                                &device_id,
                                &thread_key,
                                &json_str,
                            )
                            .await;
                        }
                    }
                    if convs_up {
                        let convs = sms_state.list_conversations(&device_id).await;
                        if let Ok(json_str) = serde_json::to_string(&convs) {
                            let _ = DaemonDbus::sms_conversations_changed(
                                emitter,
                                &device_id,
                                &json_str,
                            )
                            .await;
                        }
                    }
                }
                ArmadaEvent::SmsConversationsReceived {
                    device_id,
                    response,
                } => {
                    let (convs, caps) = sms_state
                        .apply_conversations_response(&device_id, response)
                        .await;
                    if let Ok(json_str) = serde_json::to_string(&convs) {
                        let _ = DaemonDbus::sms_conversations_changed(emitter, &device_id, &json_str)
                            .await;
                    }
                    if let Ok(caps_str) = serde_json::to_string(&caps) {
                        let _ = DaemonDbus::sms_capabilities_changed(emitter, &device_id, &caps_str)
                            .await;
                    }
                }
                ArmadaEvent::SmsMessagesReceived {
                    device_id,
                    response,
                } => {
                    let thread_key = response.thread_key.clone();
                    let msgs = sms_state.apply_messages_response(&device_id, response).await;
                    if let Ok(json_str) = serde_json::to_string(&msgs) {
                        let _ = DaemonDbus::sms_messages_changed(
                            emitter,
                            &device_id,
                            &thread_key,
                            &json_str,
                        )
                        .await;
                    }
                }
                ArmadaEvent::SmsReplyRequested { .. }
                | ArmadaEvent::SmsConversationsRequested { .. }
                | ArmadaEvent::SmsMessagesRequested { .. } => {}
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
                ArmadaEvent::TailscaleStatusChanged { .. }
                | ArmadaEvent::RelayStatusChanged { .. } => {
                    let info = node.local_info().await;
                    let local_battery = battery.current();
                    let val = json!({
                        "device_id": info.device_id,
                        "device_name": info.device_name,
                        "device_type": info.device_type,
                        "capabilities": info.capabilities,
                        "form_factor": info.form_factor,
                        "tcp_port": info.tcp_port,
                        "udp_port": info.udp_port,
                        "cert_fingerprint": info.cert_fingerprint,
                        "spki_fingerprint": info.spki_fingerprint,
                        "download_dir": info.download_dir,
                        "local_battery": local_battery,
                        "tailscale": info.tailscale,
                    });
                    if let Ok(json_str) = serde_json::to_string(&val) {
                        let _ = DaemonDbus::local_info_changed(emitter, &json_str).await;
                    }
                }
            }
        }
    });
}
