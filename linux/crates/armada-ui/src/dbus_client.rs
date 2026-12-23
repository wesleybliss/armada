use std::path::PathBuf;
use std::time::Duration;

use armada_updater::{AppUpdateState, InstallKind, UpdateCheckResult};
use futures_util::StreamExt;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::fdo::DBusProxy;
use zbus::Connection;

use crate::models::{
    DaemonSettings, LocalInfo, MessageRecord, PairByAddressResult, PeerAccessConfig, PeerSnapshot,
    PendingPairInfo, SmsConversation, SmsDeviceCapabilities, SmsMessage, SmsReplyResult,
    TransferSnapshot,
};

pub const DBUS_BUS_NAME: &str = "com.gammagamma.armada.Daemon";
pub const DBUS_OBJECT_PATH: &str = "/com/gammagamma/armada/Daemon";

#[zbus::proxy(
    interface = "com.gammagamma.armada.Daemon",
    default_service = "com.gammagamma.armada.Daemon",
    default_path = "/com/gammagamma/armada/Daemon"
)]
pub trait ArmadaDaemon {
    fn get_local_info(&self) -> zbus::Result<String>;
    fn list_devices(&self) -> zbus::Result<String>;
    fn list_transfers(&self) -> zbus::Result<String>;
    fn list_pending_pair_requests(&self) -> zbus::Result<String>;
    fn trigger_discovery(&self) -> zbus::Result<()>;
    fn request_pair(&self, device_id: &str) -> zbus::Result<String>;
    fn request_pair_by_address(&self, address: &str) -> zbus::Result<String>;
    fn approve_pair(&self, device_id: &str) -> zbus::Result<()>;
    fn reject_pair(&self, device_id: &str) -> zbus::Result<()>;
    fn unpair_device(&self, device_id: &str) -> zbus::Result<()>;
    fn get_peer_access_config(&self, device_id: &str) -> zbus::Result<String>;
    fn update_peer_access_config(&self, device_id: &str, config_json: &str) -> zbus::Result<String>;
    fn connect_peer_via_route(&self, device_id: &str, route_id: &str) -> zbus::Result<()>;
    fn send_files(&self, device_id: &str, file_paths: Vec<String>) -> zbus::Result<String>;
    fn cancel_transfer(&self, transfer_id: &str) -> zbus::Result<()>;
    fn set_download_dir(&self, path: &str) -> zbus::Result<()>;
    fn get_download_dir(&self) -> zbus::Result<String>;
    fn list_messages(&self, device_id: &str) -> zbus::Result<String>;
    fn send_message(&self, device_id: &str, text: &str) -> zbus::Result<String>;
    fn list_sms_conversations(&self, device_id: &str) -> zbus::Result<String>;
    fn list_sms_messages(&self, device_id: &str, thread_key: &str) -> zbus::Result<String>;
    fn get_sms_capabilities(&self, device_id: &str) -> zbus::Result<String>;
    fn refresh_sms_conversations(&self, device_id: &str) -> zbus::Result<()>;
    fn refresh_sms_messages(
        &self,
        device_id: &str,
        thread_key: &str,
        before_ts_ms: i64,
    ) -> zbus::Result<()>;
    fn mark_sms_read(&self, device_id: &str, thread_key: &str) -> zbus::Result<()>;
    fn reply_sms(
        &self,
        device_id: &str,
        thread_key: &str,
        reply_key: &str,
        addresses: Vec<String>,
        body: &str,
    ) -> zbus::Result<String>;
    fn get_settings(&self) -> zbus::Result<String>;
    fn update_settings(&self, settings_json: &str) -> zbus::Result<String>;
    fn clear_messages(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn devices_changed(&self, devices_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn pairing_requested(&self, request_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn transfers_changed(&self, transfers_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn messages_changed(&self, messages_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn sms_conversations_changed(
        &self,
        device_id: &str,
        conversations_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn sms_messages_changed(
        &self,
        device_id: &str,
        thread_key: &str,
        messages_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn sms_capabilities_changed(
        &self,
        device_id: &str,
        capabilities_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn settings_changed(&self, settings_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn local_info_changed(&self, local_info_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification(&self, title: &str, body: &str) -> zbus::Result<()>;
}

#[derive(Debug, Clone)]
pub enum DaemonCommand {
    Reconnect,
    TriggerDiscovery,
    RequestPair {
        device_id: String,
        device_name: String,
    },
    RequestPairByAddress {
        address: String,
    },
    ApprovePair {
        device_id: String,
        device_name: String,
    },
    RejectPair {
        device_id: String,
        device_name: String,
    },
    UnpairDevice {
        device_id: String,
        device_name: String,
    },
    UpdatePeerAccessConfig {
        device_id: String,
        config: PeerAccessConfig,
    },
    ConnectPeerViaRoute {
        device_id: String,
        route_id: Option<String>,
    },
    SendFiles {
        device_id: String,
        device_name: String,
        file_paths: Vec<String>,
    },
    CancelTransfer {
        transfer_id: String,
    },
    SetDownloadDir {
        path: String,
    },
    SendMessage {
        device_id: String,
        device_name: String,
        text: String,
    },
    UpdateSettings(DaemonSettings),
    ClearMessages,
    LoadSmsConversations {
        device_id: String,
        refresh: bool,
    },
    LoadSmsMessages {
        device_id: String,
        thread_key: String,
        refresh: bool,
        before_ts_ms: Option<i64>,
    },
    MarkSmsRead {
        device_id: String,
        thread_key: String,
    },
    ReplySms {
        device_id: String,
        thread_key: String,
        reply_key: String,
        addresses: Vec<String>,
        body: String,
    },
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    DaemonOnline {
        local_info: LocalInfo,
        devices: Vec<PeerSnapshot>,
        transfers: Vec<TransferSnapshot>,
        pending_pairs: Vec<PendingPairInfo>,
        messages: Vec<MessageRecord>,
        settings: DaemonSettings,
    },
    DaemonOffline {
        reason: String,
    },
    LocalInfoUpdated(LocalInfo),
    DevicesUpdated(Vec<PeerSnapshot>),
    TransfersUpdated(Vec<TransferSnapshot>),
    MessagesUpdated(Vec<MessageRecord>),
    SettingsUpdated(DaemonSettings),
    PairingRequested(PendingPairInfo),
    Notification {
        title: String,
        body: String,
    },
    SmsConversationsUpdated {
        device_id: String,
        conversations: Vec<SmsConversation>,
    },
    SmsMessagesUpdated {
        device_id: String,
        thread_key: String,
        messages: Vec<SmsMessage>,
    },
    SmsCapabilitiesUpdated {
        device_id: String,
        capabilities: SmsDeviceCapabilities,
    },
    SmsReplyFinished {
        device_id: String,
        thread_key: String,
        ok: bool,
        error: Option<String>,
    },
    Toast(String),
    UpdateInstallKindDetected(Option<InstallKind>),
    UpdateStateChanged(Option<AppUpdateState>),
    UpdateClearedIfAvailable,
    UpdateCheckFinished {
        result: UpdateCheckResult,
        version: Option<String>,
    },
    UpdateReadyToRestart {
        relaunch_path: PathBuf,
        kind: InstallKind,
    },
}

pub fn spawn_dbus_worker(
    mut cmd_rx: mpsc::UnboundedReceiver<DaemonCommand>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) {
    std::thread::Builder::new()
        .name("armada-dbus".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime for D-Bus worker");

            rt.block_on(async move {
                run_worker_loop(&mut cmd_rx, &ui_tx).await;
            });
        })
        .expect("failed to spawn D-Bus worker thread");
}

async fn run_worker_loop(
    cmd_rx: &mut mpsc::UnboundedReceiver<DaemonCommand>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    let mut was_offline = false;
    loop {
        let conn = match Connection::session().await {
            Ok(c) => c,
            Err(e) => {
                if !was_offline {
                    warn!("Session D-Bus unavailable: {e}");
                }
                was_offline = true;
                let _ = ui_tx.send(UiEvent::DaemonOffline {
                    reason: format!("Session D-Bus unavailable: {e}"),
                });
                if !wait_for_retry_or_exit(cmd_rx, ui_tx).await {
                    return;
                }
                continue;
            }
        };

        let proxy = match ArmadaDaemonProxy::new(&conn).await {
            Ok(p) => p,
            Err(e) => {
                if !was_offline {
                    warn!("Failed to create D-Bus proxy: {e}");
                }
                was_offline = true;
                let _ = ui_tx.send(UiEvent::DaemonOffline {
                    reason: format!("Failed to create D-Bus proxy: {e}"),
                });
                if !wait_for_retry_or_exit(cmd_rx, ui_tx).await {
                    return;
                }
                continue;
            }
        };

        if let Err(e) = proxy.get_local_info().await {
            if !was_offline {
                warn!("Daemon not ready yet: {e}");
            } else {
                debug!("Daemon not ready yet: {e}");
            }
            was_offline = true;
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: e.to_string(),
            });
            if !wait_for_retry_or_exit(cmd_rx, ui_tx).await {
                return;
            }
            continue;
        }

        was_offline = false;
        // Daemon is online: subscribe to signals before fetching the snapshot so no
        // early discovery/state updates are missed.
        let keep_running = run_online_session(&conn, &proxy, cmd_rx, ui_tx).await;
        if !keep_running {
            return;
        }
    }
}

async fn wait_for_retry_or_exit(
    cmd_rx: &mut mpsc::UnboundedReceiver<DaemonCommand>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) -> bool {
    let sleep = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(sleep);

    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    None => return false,
                    Some(DaemonCommand::Reconnect) => return true,
                    Some(_) => {
                        let _ = ui_tx.send(UiEvent::Toast(
                            "Daemon is offline. Start armada-daemon and retry.".into(),
                        ));
                    }
                }
            }
        }
    }
}

async fn run_online_session(
    conn: &Connection,
    proxy: &ArmadaDaemonProxy<'static>,
    cmd_rx: &mut mpsc::UnboundedReceiver<DaemonCommand>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) -> bool {
    let mut devices_stream = match proxy.receive_devices_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to DevicesChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut transfers_stream = match proxy.receive_transfers_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to TransfersChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut messages_stream = match proxy.receive_messages_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to MessagesChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut settings_stream = match proxy.receive_settings_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to SettingsChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut local_info_stream = match proxy.receive_local_info_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to LocalInfoChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut pairing_stream = match proxy.receive_pairing_requested().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to PairingRequested: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut notif_stream = match proxy.receive_notification().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to Notification: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut sms_convs_stream = match proxy.receive_sms_conversations_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to SmsConversationsChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut sms_msgs_stream = match proxy.receive_sms_messages_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to SmsMessagesChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };
    let mut sms_caps_stream = match proxy.receive_sms_capabilities_changed().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Failed to subscribe to SmsCapabilitiesChanged: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline {
                reason: "Lost D-Bus signal subscription".into(),
            });
            return true;
        }
    };

    let mut owner_stream = match DBusProxy::new(conn).await {
        Ok(dbus_proxy) => dbus_proxy.receive_name_owner_changed().await.ok(),
        Err(_) => None,
    };

    match fetch_full_snapshot(proxy).await {
        Ok((local_info, devices, transfers, pending_pairs, messages, settings)) => {
            info!("Connected to {DBUS_BUS_NAME} at {DBUS_OBJECT_PATH}");
            let _ = ui_tx.send(UiEvent::DaemonOnline {
                local_info,
                devices,
                transfers,
                pending_pairs,
                messages,
                settings,
            });
            let proxy_disc = proxy.clone();
            tokio::spawn(async move {
                let _ = proxy_disc.trigger_discovery().await;
            });
        }
        Err(e) => {
            warn!("Failed to fetch initial daemon snapshot: {e}");
            let _ = ui_tx.send(UiEvent::DaemonOffline { reason: e });
            return true;
        }
    }

    let (lost_tx, mut lost_rx) = mpsc::unbounded_channel::<String>();

    loop {
        tokio::select! {
            maybe_msg = devices_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<Vec<PeerSnapshot>>(args.devices_json) {
                                Ok(devices) => {
                                    let _ = ui_tx.send(UiEvent::DevicesUpdated(devices));
                                }
                                Err(e) => warn!("Failed to parse DevicesChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = transfers_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<Vec<TransferSnapshot>>(args.transfers_json) {
                                Ok(transfers) => {
                                    let _ = ui_tx.send(UiEvent::TransfersUpdated(transfers));
                                }
                                Err(e) => warn!("Failed to parse TransfersChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = messages_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<Vec<MessageRecord>>(args.messages_json) {
                                Ok(messages) => {
                                    let _ = ui_tx.send(UiEvent::MessagesUpdated(messages));
                                }
                                Err(e) => warn!("Failed to parse MessagesChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = settings_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<DaemonSettings>(args.settings_json) {
                                Ok(settings) => {
                                    let _ = ui_tx.send(UiEvent::SettingsUpdated(settings));
                                }
                                Err(e) => warn!("Failed to parse SettingsChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = local_info_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<LocalInfo>(args.local_info_json) {
                                Ok(info) => {
                                    let _ = ui_tx.send(UiEvent::LocalInfoUpdated(info));
                                }
                                Err(e) => warn!("Failed to parse LocalInfoChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = pairing_stream.next() => {
                if let Some(msg) = maybe_msg {
                    if let Ok(args) = msg.args() {
                        match serde_json::from_str::<PendingPairInfo>(args.request_json) {
                            Ok(req) => {
                                let _ = ui_tx.send(UiEvent::PairingRequested(req));
                            }
                            Err(e) => warn!("Failed to parse PairingRequested JSON: {e}"),
                        }
                    }
                }
            }
            maybe_msg = notif_stream.next() => {
                if let Some(msg) = maybe_msg {
                    if let Ok(args) = msg.args() {
                        let _ = ui_tx.send(UiEvent::Notification {
                            title: args.title.to_string(),
                            body: args.body.to_string(),
                        });
                    }
                }
            }
            maybe_msg = sms_convs_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<Vec<SmsConversation>>(args.conversations_json) {
                                Ok(conversations) => {
                                    let _ = ui_tx.send(UiEvent::SmsConversationsUpdated {
                                        device_id: args.device_id.to_string(),
                                        conversations,
                                    });
                                }
                                Err(e) => warn!("Failed to parse SmsConversationsChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = sms_msgs_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            match serde_json::from_str::<Vec<SmsMessage>>(args.messages_json) {
                                Ok(messages) => {
                                    let _ = ui_tx.send(UiEvent::SmsMessagesUpdated {
                                        device_id: args.device_id.to_string(),
                                        thread_key: args.thread_key.to_string(),
                                        messages,
                                    });
                                }
                                Err(e) => warn!("Failed to parse SmsMessagesChanged JSON: {e}"),
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_msg = sms_caps_stream.next() => {
                match maybe_msg {
                    Some(msg) => {
                        if let Ok(args) = msg.args() {
                            if let Ok(capabilities) = serde_json::from_str::<SmsDeviceCapabilities>(args.capabilities_json) {
                                let _ = ui_tx.send(UiEvent::SmsCapabilitiesUpdated {
                                    device_id: args.device_id.to_string(),
                                    capabilities,
                                });
                            }
                        }
                    }
                    None => {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "D-Bus stream closed".into(),
                        });
                        return true;
                    }
                }
            }
            maybe_owner = next_owner_change(&mut owner_stream) => {
                if let Some(msg) = maybe_owner {
                    if let Ok(args) = msg.args() {
                        if args.name.as_str() == DBUS_BUS_NAME && args.new_owner.is_none() {
                            info!("Daemon owner vanished from D-Bus");
                            let _ = ui_tx.send(UiEvent::DaemonOffline {
                                reason: "Daemon stopped".into(),
                            });
                            return true;
                        }
                    }
                }
            }
            maybe_reason = lost_rx.recv() => {
                if let Some(reason) = maybe_reason {
                    let _ = ui_tx.send(UiEvent::DaemonOffline { reason });
                    return true;
                }
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    return false;
                };
                if matches!(cmd, DaemonCommand::Reconnect) {
                    if let Ok((local_info, devices, transfers, pending_pairs, messages, settings)) = fetch_full_snapshot(proxy).await {
                        let _ = ui_tx.send(UiEvent::DaemonOnline {
                            local_info,
                            devices,
                            transfers,
                            pending_pairs,
                            messages,
                            settings,
                        });
                        continue;
                    } else {
                        let _ = ui_tx.send(UiEvent::DaemonOffline {
                            reason: "Daemon unavailable".into(),
                        });
                        return true;
                    }
                }

                let proxy_clone = proxy.clone();
                let ui_tx_clone = ui_tx.clone();
                let lost_tx_clone = lost_tx.clone();
                tokio::spawn(async move {
                    handle_command(cmd, &proxy_clone, &ui_tx_clone, &lost_tx_clone).await;
                });
            }
        }
    }
}

async fn next_owner_change(
    stream: &mut Option<zbus::fdo::NameOwnerChangedStream>,
) -> Option<zbus::fdo::NameOwnerChanged> {
    match stream.as_mut() {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
}

async fn fetch_full_snapshot(
    proxy: &ArmadaDaemonProxy<'_>,
) -> Result<
    (
        LocalInfo,
        Vec<PeerSnapshot>,
        Vec<TransferSnapshot>,
        Vec<PendingPairInfo>,
        Vec<MessageRecord>,
        DaemonSettings,
    ),
    String,
> {
    let local_json = proxy.get_local_info().await.map_err(|e| e.to_string())?;
    let devices_json = proxy.list_devices().await.map_err(|e| e.to_string())?;
    let transfers_json = proxy.list_transfers().await.map_err(|e| e.to_string())?;
    let pending_json = proxy
        .list_pending_pair_requests()
        .await
        .map_err(|e| e.to_string())?;
    let messages_json = proxy.list_messages("").await.map_err(|e| e.to_string())?;
    let settings_json = proxy.get_settings().await.map_err(|e| e.to_string())?;

    let local_info: LocalInfo = serde_json::from_str(&local_json).map_err(|e| e.to_string())?;
    let devices: Vec<PeerSnapshot> =
        serde_json::from_str(&devices_json).map_err(|e| e.to_string())?;
    let transfers: Vec<TransferSnapshot> =
        serde_json::from_str(&transfers_json).map_err(|e| e.to_string())?;
    let pending_pairs: Vec<PendingPairInfo> =
        serde_json::from_str(&pending_json).map_err(|e| e.to_string())?;
    let messages: Vec<MessageRecord> =
        serde_json::from_str(&messages_json).map_err(|e| e.to_string())?;
    let settings: DaemonSettings =
        serde_json::from_str(&settings_json).map_err(|e| e.to_string())?;

    Ok((
        local_info,
        devices,
        transfers,
        pending_pairs,
        messages,
        settings,
    ))
}

fn is_service_gone(err: &zbus::Error) -> bool {
    let msg = err.to_string();
    msg.contains("ServiceUnknown")
        || msg.contains("NameHasNoOwner")
        || msg.contains("Input/output error")
        || msg.contains("Connection reset")
}

async fn handle_command(
    cmd: DaemonCommand,
    proxy: &ArmadaDaemonProxy<'_>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    lost_tx: &mpsc::UnboundedSender<String>,
) {
    match cmd {
        DaemonCommand::Reconnect => {}
        DaemonCommand::TriggerDiscovery => {
            if let Err(e) = proxy.trigger_discovery().await {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Discovery failed: {e}")));
                }
            } else {
                let _ = ui_tx.send(UiEvent::Toast("Scanning for nearby devices…".into()));
                refresh_devices(proxy, ui_tx).await;
            }
        }
        DaemonCommand::RequestPair {
            device_id,
            device_name,
        } => match proxy.request_pair(&device_id).await {
            Ok(code) => {
                let _ = ui_tx.send(UiEvent::Toast(format!(
                    "Pairing {device_name} — verification code: {code}"
                )));
                refresh_devices(proxy, ui_tx).await;
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Pair request failed: {e}")));
                }
            }
        },
        DaemonCommand::RequestPairByAddress { address } => {
            match proxy.request_pair_by_address(&address).await {
                Ok(json_str) => match serde_json::from_str::<PairByAddressResult>(&json_str) {
                    Ok(res) => {
                        let _ = ui_tx.send(UiEvent::Toast(format!(
                            "Pairing {} — verification code: {}",
                            res.device_id, res.verification_code
                        )));
                        refresh_devices(proxy, ui_tx).await;
                    }
                    Err(e) => {
                        let _ = ui_tx.send(UiEvent::Toast(format!(
                            "Unexpected response from daemon: {e}"
                        )));
                    }
                },
                Err(e) => {
                    if is_service_gone(&e) {
                        let _ = lost_tx.send(e.to_string());
                    } else {
                        let _ = ui_tx.send(UiEvent::Toast(format!("Connect by IP failed: {e}")));
                    }
                }
            }
        }
        DaemonCommand::ApprovePair {
            device_id,
            device_name,
        } => match proxy.approve_pair(&device_id).await {
            Ok(()) => {
                let _ = ui_tx.send(UiEvent::Toast(format!("Paired with {device_name}")));
                refresh_devices(proxy, ui_tx).await;
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Approve pairing failed: {e}")));
                }
            }
        },
        DaemonCommand::RejectPair {
            device_id,
            device_name,
        } => match proxy.reject_pair(&device_id).await {
            Ok(()) => {
                let _ = ui_tx.send(UiEvent::Toast(format!(
                    "Rejected pairing request from {device_name}"
                )));
                refresh_devices(proxy, ui_tx).await;
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Reject pairing failed: {e}")));
                }
            }
        },
        DaemonCommand::UnpairDevice {
            device_id,
            device_name,
        } => match proxy.unpair_device(&device_id).await {
            Ok(()) => {
                let _ = ui_tx.send(UiEvent::Toast(format!("Unpaired {device_name}")));
                refresh_devices(proxy, ui_tx).await;
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Unpair failed: {e}")));
                }
            }
        },
        DaemonCommand::UpdatePeerAccessConfig { device_id, config } => {
            match serde_json::to_string(&config) {
                Ok(json_str) => match proxy.update_peer_access_config(&device_id, &json_str).await {
                    Ok(_) => {
                        refresh_devices(proxy, ui_tx).await;
                    }
                    Err(e) => {
                        if is_service_gone(&e) {
                            let _ = lost_tx.send(e.to_string());
                        } else {
                            let _ = ui_tx.send(UiEvent::Toast(format!(
                                "Failed to update access settings: {e}"
                            )));
                        }
                    }
                },
                Err(e) => {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Invalid access settings: {e}")));
                }
            }
        }
        DaemonCommand::ConnectPeerViaRoute {
            device_id,
            route_id,
        } => {
            let route_arg = route_id.as_deref().unwrap_or("");
            match proxy.connect_peer_via_route(&device_id, route_arg).await {
                Ok(()) => {
                    let _ = ui_tx.send(UiEvent::Toast("Connected".into()));
                    refresh_devices(proxy, ui_tx).await;
                }
                Err(e) => {
                    if is_service_gone(&e) {
                        let _ = lost_tx.send(e.to_string());
                    } else {
                        let _ = ui_tx.send(UiEvent::Toast(format!("Connection failed: {e}")));
                    }
                }
            }
        }
        DaemonCommand::SendFiles {
            device_id,
            device_name,
            file_paths,
        } => {
            let count = file_paths.len();
            match proxy.send_files(&device_id, file_paths).await {
                Ok(_transfer_id) => {
                    let _ = ui_tx.send(UiEvent::Toast(format!(
                        "Sending {count} file(s) to {device_name}"
                    )));
                    refresh_transfers(proxy, ui_tx).await;
                }
                Err(e) => {
                    if is_service_gone(&e) {
                        let _ = lost_tx.send(e.to_string());
                    } else {
                        let _ = ui_tx.send(UiEvent::Toast(format!("Send files failed: {e}")));
                    }
                }
            }
        }
        DaemonCommand::CancelTransfer { transfer_id } => {
            match proxy.cancel_transfer(&transfer_id).await {
                Ok(()) => {
                    let _ = ui_tx.send(UiEvent::Toast("Transfer cancelled".into()));
                    refresh_transfers(proxy, ui_tx).await;
                }
                Err(e) => {
                    if is_service_gone(&e) {
                        let _ = lost_tx.send(e.to_string());
                    } else {
                        let _ = ui_tx.send(UiEvent::Toast(format!("Cancel failed: {e}")));
                    }
                }
            }
        }
        DaemonCommand::SetDownloadDir { path } => match proxy.set_download_dir(&path).await {
            Ok(()) => {
                let _ = ui_tx.send(UiEvent::Toast(format!("Download directory set to {path}")));
                if let Ok(local_json) = proxy.get_local_info().await {
                    if let Ok(info) = serde_json::from_str::<LocalInfo>(&local_json) {
                        let _ = ui_tx.send(UiEvent::LocalInfoUpdated(info));
                    }
                }
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!(
                        "Failed to set download directory: {e}"
                    )));
                }
            }
        },
        DaemonCommand::SendMessage {
            device_id,
            device_name,
            text,
        } => match proxy.send_message(&device_id, &text).await {
            Ok(_) => {
                refresh_messages(proxy, ui_tx).await;
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!(
                        "Failed to send message to {device_name}: {e}"
                    )));
                }
            }
        },
        DaemonCommand::UpdateSettings(settings) => {
            match serde_json::to_string(&settings) {
                Ok(json_str) => match proxy.update_settings(&json_str).await {
                    Ok(updated_json) => {
                        if let Ok(updated) = serde_json::from_str::<DaemonSettings>(&updated_json) {
                            let _ = ui_tx.send(UiEvent::SettingsUpdated(updated));
                        }
                        if let Ok(local_json) = proxy.get_local_info().await {
                            if let Ok(info) = serde_json::from_str::<LocalInfo>(&local_json) {
                                let _ = ui_tx.send(UiEvent::LocalInfoUpdated(info));
                            }
                        }
                        refresh_messages(proxy, ui_tx).await;
                    }
                    Err(e) => {
                        if is_service_gone(&e) {
                            let _ = lost_tx.send(e.to_string());
                        } else {
                            let _ = ui_tx.send(UiEvent::Toast(format!(
                                "Failed to update settings: {e}"
                            )));
                        }
                    }
                },
                Err(e) => {
                    let _ = ui_tx.send(UiEvent::Toast(format!("Invalid settings: {e}")));
                }
            }
        }
        DaemonCommand::ClearMessages => match proxy.clear_messages().await {
            Ok(()) => {
                refresh_messages(proxy, ui_tx).await;
                let _ = ui_tx.send(UiEvent::Toast("Message history cleared".into()));
            }
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::Toast(format!(
                        "Failed to clear messages: {e}"
                    )));
                }
            }
        },
        DaemonCommand::LoadSmsConversations { device_id, refresh } => {
            if let Ok(json_str) = proxy.list_sms_conversations(&device_id).await {
                if let Ok(conversations) = serde_json::from_str::<Vec<SmsConversation>>(&json_str) {
                    let _ = ui_tx.send(UiEvent::SmsConversationsUpdated {
                        device_id: device_id.clone(),
                        conversations,
                    });
                }
            }
            if let Ok(caps_json) = proxy.get_sms_capabilities(&device_id).await {
                if let Ok(capabilities) = serde_json::from_str::<SmsDeviceCapabilities>(&caps_json) {
                    let _ = ui_tx.send(UiEvent::SmsCapabilitiesUpdated {
                        device_id: device_id.clone(),
                        capabilities,
                    });
                }
            }
            if refresh {
                if let Err(e) = proxy.refresh_sms_conversations(&device_id).await {
                    if is_service_gone(&e) {
                        let _ = lost_tx.send(e.to_string());
                    } else {
                        debug!("refresh_sms_conversations({device_id}) skipped/failed: {e}");
                    }
                }
            }
        }
        DaemonCommand::LoadSmsMessages {
            device_id,
            thread_key,
            refresh,
            before_ts_ms,
        } => {
            if let Ok(json_str) = proxy.list_sms_messages(&device_id, &thread_key).await {
                if let Ok(messages) = serde_json::from_str::<Vec<SmsMessage>>(&json_str) {
                    let _ = ui_tx.send(UiEvent::SmsMessagesUpdated {
                        device_id: device_id.clone(),
                        thread_key: thread_key.clone(),
                        messages,
                    });
                }
            }
            if refresh {
                if let Err(e) = proxy
                    .refresh_sms_messages(&device_id, &thread_key, before_ts_ms.unwrap_or(0))
                    .await
                {
                    if is_service_gone(&e) {
                        let _ = lost_tx.send(e.to_string());
                    } else {
                        debug!("refresh_sms_messages({device_id}, {thread_key}) skipped/failed: {e}");
                    }
                }
            }
        }
        DaemonCommand::MarkSmsRead {
            device_id,
            thread_key,
        } => {
            let _ = proxy.mark_sms_read(&device_id, &thread_key).await;
        }
        DaemonCommand::ReplySms {
            device_id,
            thread_key,
            reply_key,
            addresses,
            body,
        } => match proxy
            .reply_sms(&device_id, &thread_key, &reply_key, addresses, &body)
            .await
        {
            Ok(json_str) => match serde_json::from_str::<SmsReplyResult>(&json_str) {
                Ok(res) => {
                    let _ = ui_tx.send(UiEvent::SmsReplyFinished {
                        device_id: device_id.clone(),
                        thread_key: thread_key.clone(),
                        ok: res.ok,
                        error: res.error,
                    });
                }
                Err(e) => {
                    let _ = ui_tx.send(UiEvent::SmsReplyFinished {
                        device_id,
                        thread_key,
                        ok: false,
                        error: Some(format!("Invalid daemon response: {e}")),
                    });
                }
            },
            Err(e) => {
                if is_service_gone(&e) {
                    let _ = lost_tx.send(e.to_string());
                } else {
                    let _ = ui_tx.send(UiEvent::SmsReplyFinished {
                        device_id,
                        thread_key,
                        ok: false,
                        error: Some(e.to_string()),
                    });
                }
            }
        },
    }
}

async fn refresh_messages(
    proxy: &ArmadaDaemonProxy<'_>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if let Ok(json_str) = proxy.list_messages("").await {
        if let Ok(messages) = serde_json::from_str::<Vec<MessageRecord>>(&json_str) {
            let _ = ui_tx.send(UiEvent::MessagesUpdated(messages));
        }
    }
}

async fn refresh_devices(
    proxy: &ArmadaDaemonProxy<'_>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if let Ok(json_str) = proxy.list_devices().await {
        if let Ok(devices) = serde_json::from_str::<Vec<PeerSnapshot>>(&json_str) {
            let _ = ui_tx.send(UiEvent::DevicesUpdated(devices));
        }
    }
}

async fn refresh_transfers(
    proxy: &ArmadaDaemonProxy<'_>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if let Ok(json_str) = proxy.list_transfers().await {
        if let Ok(transfers) = serde_json::from_str::<Vec<TransferSnapshot>>(&json_str) {
            let _ = ui_tx.send(UiEvent::TransfersUpdated(transfers));
        }
    }
}
