use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use armada_core::protocol::DEFAULT_UDP_PORT;
use armada_core::{
    normalize_capabilities, AccessMethod, AccessMethodKind, ArmadaConfig, ArmadaEvent, ArmadaNode,
    BatteryState, DiscoverySource, FormFactor, NoopTailscaleProvider, SmsReplyPayload,
    StaticBatteryProvider, StaticTailscaleProvider, TailscaleProvider, TailscaleSnapshot,
    TransferDirection, TransferSnapshot,
};
use clap::Parser;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Mutex;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "armada-cli", about = "Armada Linux CLI test harness")]
struct Args {
    /// Persistent identity / paired-device data directory
    #[arg(long, default_value = "./armada-data")]
    data_dir: PathBuf,

    /// Incoming file download directory (default: <data-dir>/downloads)
    #[arg(long)]
    download_dir: Option<PathBuf>,

    /// Local device display name
    #[arg(long, default_value = "armada-linux")]
    name: String,

    /// TCP listen port (0 = ephemeral)
    #[arg(long, default_value_t = 51716)]
    port: u16,

    /// UDP discovery port (0 = ephemeral)
    #[arg(long, default_value_t = 51717)]
    udp_port: u16,

    /// Disable UDP discovery
    #[arg(long, default_value_t = false)]
    no_udp: bool,

    /// Extra UDP unicast discovery targets (repeatable)
    #[arg(long = "udp-target", action = clap::ArgAction::Append)]
    udp_targets: Vec<SocketAddr>,

    /// Disable mDNS (Avahi) discovery
    #[arg(long, default_value_t = false)]
    no_mdns: bool,

    /// Disable Tailscale support
    #[arg(long, default_value_t = false)]
    no_tailscale: bool,

    /// Disable peer relay forwarding
    #[arg(long, default_value_t = false)]
    no_relay: bool,

    /// Explicit Tailscale discovery peer target (<ip> or <ip:port>, repeatable)
    #[arg(long = "tailscale-peer", action = clap::ArgAction::Append)]
    tailscale_peers: Vec<String>,

    /// Explicit local Tailscale IP advertised in Hello (useful for testing)
    #[arg(long)]
    tailscale_self_ip: Option<IpAddr>,

    /// Heartbeat interval in milliseconds
    #[arg(long, default_value_t = 10_000)]
    heartbeat_ms: u64,

    /// Base reconnect backoff in milliseconds
    #[arg(long, default_value_t = 1_000)]
    backoff_ms: u64,

    /// Emit single-line JSON events on stdout (tracing goes to stderr)
    #[arg(long, default_value_t = false)]
    json: bool,

    /// Comma-separated advertised capabilities (or "none" for empty)
    #[arg(long)]
    capabilities: Option<String>,

    /// Advertised device form factor (phone|tablet|desktop|laptop)
    #[arg(long)]
    form_factor: Option<String>,
}

struct StdoutWriter {
    json: bool,
    out: Mutex<io::Stdout>,
}

impl StdoutWriter {
    fn new(json: bool) -> Self {
        Self {
            json,
            out: Mutex::new(io::stdout()),
        }
    }

    async fn write_line(&self, line: &str) {
        let mut out = self.out.lock().await;
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    async fn emit_json(&self, value: Value) {
        self.write_line(&value.to_string()).await;
    }

    async fn emit_human(&self, line: &str) {
        self.write_line(line).await;
    }

    async fn emit_event(&self, value: Value) {
        if self.json {
            self.emit_json(value).await;
        } else if let Some(event) = value.get("event").and_then(|v| v.as_str()) {
            self.emit_human(&format!("[{event}] {value}")).await;
        } else {
            self.emit_human(&value.to_string()).await;
        }
    }

    async fn command_result(&self, cmd: &str, ok: bool, data: Value, error: Option<String>) {
        if self.json {
            self.emit_json(json!({
                "event": "command_result",
                "cmd": cmd,
                "ok": ok,
                "data": data,
                "error": error,
            }))
            .await;
        } else if ok {
            if data.is_null() {
                self.emit_human(&format!("ok {cmd}")).await;
            } else {
                self.emit_human(&format!("ok {cmd}: {data}")).await;
            }
        } else {
            let err = error.unwrap_or_else(|| "unknown error".to_string());
            self.emit_human(&format!("error {cmd}: {err}")).await;
        }
    }
}

fn split_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
            }
            '\\' if in_quotes => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn source_str(source: DiscoverySource) -> &'static str {
    match source {
        DiscoverySource::Udp => "udp",
        DiscoverySource::Mdns => "mdns",
        DiscoverySource::Tailscale => "tailscale",
    }
}

fn direction_str(direction: TransferDirection) -> &'static str {
    match direction {
        TransferDirection::Outgoing => "outgoing",
        TransferDirection::Incoming => "incoming",
    }
}

fn transfer_files(snap: &TransferSnapshot) -> Vec<String> {
    snap.items.iter().map(|i| i.name.clone()).collect()
}

fn transfer_saved_paths(snap: &TransferSnapshot) -> Vec<String> {
    snap.items
        .iter()
        .filter_map(|i| i.local_path.as_ref().map(|p| p.display().to_string()))
        .collect()
}

fn event_to_json(event: &ArmadaEvent) -> Value {
    match event {
        ArmadaEvent::DiscoveryFound {
            device_id,
            device_name,
            device_type,
            addr,
            source,
            capabilities,
            form_factor,
        } => json!({
            "event": "discovered",
            "device_id": device_id,
            "device_name": device_name,
            "device_type": device_type,
            "addr": addr.to_string(),
            "source": source_str(*source),
            "capabilities": capabilities,
            "form_factor": form_factor,
        }),
        ArmadaEvent::DiscoveryLost { device_id, source } => json!({
            "event": "discovery_lost",
            "device_id": device_id,
            "source": source_str(*source),
        }),
        ArmadaEvent::PeerStateChanged { device_id, state } => json!({
            "event": "state_changed",
            "device_id": device_id,
            "state": state,
        }),
        ArmadaEvent::PairingRequested {
            device_id,
            device_name,
            device_type,
            form_factor,
            verification_code,
            cert_fingerprint,
        } => json!({
            "event": "pairing_requested",
            "device_id": device_id,
            "device_name": device_name,
            "device_type": device_type,
            "form_factor": form_factor,
            "verification_code": verification_code,
            "cert_fingerprint": cert_fingerprint,
        }),
        ArmadaEvent::Paired {
            device_id,
            device_name,
            device_type,
            cert_fingerprint,
        } => json!({
            "event": "paired",
            "device_id": device_id,
            "device_name": device_name,
            "device_type": device_type,
            "cert_fingerprint": cert_fingerprint,
        }),
        ArmadaEvent::PairingRejected { device_id, reason } => json!({
            "event": "pairing_rejected",
            "device_id": device_id,
            "reason": reason,
        }),
        ArmadaEvent::Unpaired { device_id, reason } => json!({
            "event": "unpaired",
            "device_id": device_id,
            "reason": reason.clone().unwrap_or_default(),
        }),
        ArmadaEvent::SecurityError {
            device_id,
            code,
            message,
            ..
        } => json!({
            "event": "security_error",
            "device_id": device_id.clone().unwrap_or_default(),
            "code": code,
            "message": message,
        }),
        ArmadaEvent::TailscaleStatusChanged { status } => json!({
            "event": "tailscale_status_changed",
            "status": status,
        }),
        ArmadaEvent::CapabilitiesUpdated {
            device_id,
            capabilities,
            form_factor,
        } => json!({
            "event": "capabilities_updated",
            "device_id": device_id,
            "capabilities": capabilities,
            "form_factor": form_factor,
        }),
        ArmadaEvent::PeerAccessUpdated { device_id } => json!({
            "event": "peer_access_updated",
            "device_id": device_id,
        }),
        ArmadaEvent::RelayStatusChanged {
            allow_peer_relay,
            active_tunnels,
        } => json!({
            "event": "relay_status_changed",
            "allow_peer_relay": allow_peer_relay,
            "active_tunnels": active_tunnels,
        }),
        ArmadaEvent::BatteryUpdated { device_id, battery } => json!({
            "event": "battery_updated",
            "device_id": device_id,
            "level": battery.level,
            "is_charging": battery.is_charging,
            "is_present": battery.is_present,
        }),
        ArmadaEvent::TransferOffered { transfer } => json!({
            "event": "transfer_started",
            "transfer_id": transfer.transfer_id,
            "device_id": transfer.peer_id,
            "direction": direction_str(transfer.direction),
            "total_bytes": transfer.total_bytes,
            "files": transfer_files(transfer),
        }),
        ArmadaEvent::TransferProgress { transfer } => json!({
            "event": "transfer_progress",
            "transfer_id": transfer.transfer_id,
            "bytes_transferred": transfer.bytes_transferred,
            "total_bytes": transfer.total_bytes,
        }),
        ArmadaEvent::TransferCompleted { transfer } => json!({
            "event": "transfer_completed",
            "transfer_id": transfer.transfer_id,
            "saved_paths": transfer_saved_paths(transfer),
        }),
        ArmadaEvent::TransferCancelled { transfer } => json!({
            "event": "transfer_cancelled",
            "transfer_id": transfer.transfer_id,
            "reason": transfer.error.clone().unwrap_or_default(),
        }),
        ArmadaEvent::TransferFailed { transfer } => json!({
            "event": "transfer_failed",
            "transfer_id": transfer.transfer_id,
            "error": transfer.error.clone().unwrap_or_default(),
        }),
        ArmadaEvent::MessageReceived { message } => json!({
            "event": "message_received",
            "message": message,
        }),
        ArmadaEvent::MessageSent { message } => json!({
            "event": "message_sent",
            "message": message,
        }),
        ArmadaEvent::MessagesChanged => json!({
            "event": "messages_changed",
        }),
        ArmadaEvent::UrlShared { share } => json!({
            "event": "url_shared",
            "share": share,
        }),
        ArmadaEvent::UrlSent { share } => json!({
            "event": "url_sent",
            "share": share,
        }),
        ArmadaEvent::SmsNotificationReceived {
            device_id,
            notification,
        } => json!({
            "event": "sms_notification_received",
            "device_id": device_id,
            "notification": notification,
        }),
        ArmadaEvent::SmsNotificationDismissed {
            device_id,
            dismissed,
        } => json!({
            "event": "sms_notification_dismissed",
            "device_id": device_id,
            "dismissed": dismissed,
        }),
        ArmadaEvent::SmsReplyRequested { device_id, request } => json!({
            "event": "sms_reply_requested",
            "device_id": device_id,
            "request": request,
        }),
        ArmadaEvent::SmsReplyResult { device_id, result } => json!({
            "event": "sms_reply_result",
            "device_id": device_id,
            "result": result,
        }),
        ArmadaEvent::SmsConversationsRequested { device_id, request } => json!({
            "event": "sms_conversations_requested",
            "device_id": device_id,
            "request": request,
        }),
        ArmadaEvent::SmsConversationsReceived {
            device_id,
            response,
        } => json!({
            "event": "sms_conversations_received",
            "device_id": device_id,
            "response": response,
        }),
        ArmadaEvent::SmsMessagesRequested { device_id, request } => json!({
            "event": "sms_messages_requested",
            "device_id": device_id,
            "request": request,
        }),
        ArmadaEvent::SmsMessagesReceived {
            device_id,
            response,
        } => json!({
            "event": "sms_messages_received",
            "device_id": device_id,
            "response": response,
        }),
    }
}

async fn handle_command(
    node: &ArmadaNode,
    bat_provider: &StaticBatteryProvider,
    writer: &StdoutWriter,
    line: &str,
) -> bool {
    let args = split_args(line.trim());
    if args.is_empty() {
        return false;
    }

    let cmd = args[0].as_str();
    let rest = &args[1..];

    match cmd {
        "info" => {
            let info = node.local_info().await;
            let data = json!({
                "device_id": info.device_id,
                "device_name": info.device_name,
                "device_type": info.device_type,
                "capabilities": info.capabilities,
                "form_factor": info.form_factor,
                "tcp_port": info.tcp_port,
                "udp_port": info.udp_port,
                "cert_fingerprint": info.cert_fingerprint,
                "tailscale": info.tailscale,
                "allow_peer_relay": info.allow_peer_relay,
                "active_relay_count": info.active_relay_count,
            });
            writer.command_result(cmd, true, data, None).await;
        }
        "tailscale" => {
            let status = node.tailscale_status().await;
            match serde_json::to_value(&status) {
                Ok(data) => writer.command_result(cmd, true, data, None).await,
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await
                }
            }
        }
        "peers" => {
            let peers = node.list_peers().await;
            match serde_json::to_value(&peers) {
                Ok(data) => writer.command_result(cmd, true, data, None).await,
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await
                }
            }
        }
        "discover" => {
            node.trigger_discovery();
            writer.command_result(cmd, true, Value::Null, None).await;
        }
        "connect" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: connect <ip[:port]|host[:port]>".into()),
                    )
                    .await;
                return false;
            }
            match node.connect_by_address_str(&rest[0]).await {
                Ok(device_id) => {
                    writer
                        .command_result(cmd, true, json!({ "device_id": device_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "pair" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: pair <ip[:port]|host[:port]|device_id>".into()),
                    )
                    .await;
                return false;
            }
            let target = &rest[0];
            let known_peer_id = node
                .list_peers()
                .await
                .iter()
                .any(|p| p.device_id == *target)
                || uuid::Uuid::parse_str(target).is_ok();
            let result = if known_peer_id {
                node.request_pair(target)
                    .await
                    .map(|verification_code| (target.clone(), verification_code))
            } else {
                node.request_pair_by_address_str(target).await
            };
            match result {
                Ok((device_id, verification_code)) => {
                    writer
                        .command_result(
                            cmd,
                            true,
                            json!({
                                "device_id": device_id,
                                "verification_code": verification_code,
                            }),
                            None,
                        )
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "approve" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: approve <device_id>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            match node.approve_pair(device_id).await {
                Ok(()) => {
                    writer
                        .command_result(cmd, true, json!({ "device_id": device_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "reject" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: reject <device_id>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            match node.reject_pair(device_id, None).await {
                Ok(()) => {
                    writer
                        .command_result(cmd, true, json!({ "device_id": device_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "unpair" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: unpair <device_id>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            match node.unpair_device(device_id).await {
                Ok(()) => {
                    writer
                        .command_result(cmd, true, json!({ "device_id": device_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "battery" => {
            if rest.len() != 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: battery <level|none> <true|false>".into()),
                    )
                    .await;
                return false;
            }
            let level = if rest[0].eq_ignore_ascii_case("none") {
                Ok(None)
            } else {
                rest[0]
                    .parse::<u8>()
                    .map(Some)
                    .map_err(|e| format!("invalid level: {e}"))
            };
            let charging = rest[1]
                .parse::<bool>()
                .map_err(|e| format!("invalid is_charging: {e}"));

            match (level, charging) {
                (Ok(level), Ok(is_charging)) => {
                    let state = BatteryState {
                        level,
                        is_charging,
                        is_present: level.is_some(),
                    };
                    bat_provider.set(state.clone());
                    node.update_local_battery(state.clone()).await;
                    writer
                        .command_result(
                            cmd,
                            true,
                            json!({
                                "level": state.level,
                                "is_charging": state.is_charging,
                            }),
                            None,
                        )
                        .await;
                }
                (Err(e), _) | (_, Err(e)) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e))
                        .await;
                }
            }
        }
        "send" => {
            if rest.len() < 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: send <device_id> <path1> [<path2> ...]".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let paths: Vec<PathBuf> = rest[1..].iter().map(PathBuf::from).collect();
            match node.send_files(device_id, paths).await {
                Ok(snap) => {
                    writer
                        .command_result(
                            cmd,
                            true,
                            json!({
                                "transfer_id": snap.transfer_id,
                                "total_bytes": snap.total_bytes,
                            }),
                            None,
                        )
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "cancel" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: cancel <transfer_id>".into()),
                    )
                    .await;
                return false;
            }
            let transfer_id = &rest[0];
            match node.cancel_transfer(transfer_id).await {
                Ok(()) => {
                    writer
                        .command_result(cmd, true, json!({ "transfer_id": transfer_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "send-message" => {
            if rest.len() < 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: send-message <device_id> <text...>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let text = rest[1..].join(" ");
            match node.send_message(device_id, &text).await {
                Ok(rec) => {
                    let data = serde_json::to_value(&rec).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "share-url" => {
            if rest.len() < 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: share-url <device_id> <url> [title...]".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let url = &rest[1];
            let title = if rest.len() > 2 {
                Some(rest[2..].join(" "))
            } else {
                None
            };
            match node.share_url(device_id, url, title.as_deref()).await {
                Ok(rec) => {
                    let data = serde_json::to_value(&rec).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "messages" => {
            if rest.len() > 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: messages [device_id]".into()),
                    )
                    .await;
                return false;
            }
            let msgs = node.list_messages(rest.first().map(String::as_str)).await;
            match serde_json::to_value(&msgs) {
                Ok(data) => writer.command_result(cmd, true, data, None).await,
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await
                }
            }
        }
        "sms-reply" => {
            if rest.len() < 3 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: sms-reply <device_id> <thread_key> <body...>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let thread_key = rest[1].clone();
            let body = rest[2..].join(" ");
            let request_id = uuid::Uuid::new_v4().to_string();
            let payload = SmsReplyPayload {
                request_id: request_id.clone(),
                thread_key,
                reply_key: None,
                addresses: Vec::new(),
                body,
            };
            match node.send_sms_reply(device_id, payload).await {
                Ok(()) => {
                    writer
                        .command_result(cmd, true, json!({ "request_id": request_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "sms-conversations" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: sms-conversations <device_id>".into()),
                    )
                    .await;
                return false;
            }
            match node.request_sms_conversations(&rest[0], 50).await {
                Ok(request_id) => {
                    writer
                        .command_result(cmd, true, json!({ "request_id": request_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "sms-messages" => {
            if rest.len() != 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: sms-messages <device_id> <thread_key>".into()),
                    )
                    .await;
                return false;
            }
            match node.request_sms_messages(&rest[0], &rest[1], 50, None).await {
                Ok(request_id) => {
                    writer
                        .command_result(cmd, true, json!({ "request_id": request_id }), None)
                        .await;
                }
                Err(e) => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(e.to_string()))
                        .await;
                }
            }
        }
        "set-capabilities" => {
            if rest.len() != 1 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: set-capabilities <csv|none>".into()),
                    )
                    .await;
                return false;
            }
            let raw = rest[0].trim();
            let caps = if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
                Vec::new()
            } else {
                normalize_capabilities(raw.split(','))
            };
            node.set_capabilities(caps.clone()).await;
            writer
                .command_result(cmd, true, json!({ "capabilities": caps }), None)
                .await;
        }
        "set-relay" => {
            if rest.len() != 1 {
                writer
                    .command_result(cmd, false, Value::Null, Some("usage: set-relay <on|off>".into()))
                    .await;
                return false;
            }
            let enabled = match rest[0].to_ascii_lowercase().as_str() {
                "on" | "true" | "1" => true,
                "off" | "false" | "0" => false,
                _ => {
                    writer
                        .command_result(cmd, false, Value::Null, Some("expected on|off".into()))
                        .await;
                    return false;
                }
            };
            node.set_allow_peer_relay(enabled).await;
            writer
                .command_result(cmd, true, json!({ "allow_peer_relay": enabled }), None)
                .await;
        }
        "access-list" => {
            if rest.len() != 1 {
                writer
                    .command_result(cmd, false, Value::Null, Some("usage: access-list <device_id>".into()))
                    .await;
                return false;
            }
            match node.get_peer_access_config(&rest[0]).await {
                Ok(cfg) => {
                    let data = serde_json::to_value(&cfg).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                }
            }
        }
        "access-add" => {
            if rest.len() < 3 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: access-add <device_id> <lan|tailscale|custom|relay> <target> [label...]".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let kind = match rest[1].to_ascii_lowercase().as_str() {
                "lan" => AccessMethodKind::Lan,
                "tailscale" => AccessMethodKind::Tailscale,
                "custom" => AccessMethodKind::Custom,
                "relay" => AccessMethodKind::Relay,
                other => {
                    writer
                        .command_result(cmd, false, Value::Null, Some(format!("unknown access kind: {other}")))
                        .await;
                    return false;
                }
            };
            let target = &rest[2];
            let label = if rest.len() > 3 {
                Some(rest[3..].join(" "))
            } else {
                None
            };
            let mut cfg = match node.get_peer_access_config(device_id).await {
                Ok(c) => c,
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                    return false;
                }
            };
            let method = AccessMethod {
                id: String::new(),
                kind,
                label,
                address: (kind != AccessMethodKind::Relay).then(|| target.clone()),
                relay_device_id: (kind == AccessMethodKind::Relay).then(|| target.clone()),
                enabled: true,
            };
            cfg.access_methods.push(method);
            match node.update_peer_access_config(device_id, cfg).await {
                Ok(updated) => {
                    let data = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                }
            }
        }
        "access-remove" => {
            if rest.len() != 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: access-remove <device_id> <method_id>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let method_id = &rest[1];
            let mut cfg = match node.get_peer_access_config(device_id).await {
                Ok(c) => c,
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                    return false;
                }
            };
            cfg.access_methods.retain(|m| m.id != *method_id);
            if cfg.preferred_access_method_id.as_deref() == Some(method_id.as_str()) {
                cfg.preferred_access_method_id = None;
            }
            match node.update_peer_access_config(device_id, cfg).await {
                Ok(updated) => {
                    let data = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                }
            }
        }
        "access-prefer" => {
            if rest.len() != 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: access-prefer <device_id> <auto|auto:lan|auto:tailscale|relay:<id>|<method_id>>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let pref = &rest[1];
            let mut cfg = match node.get_peer_access_config(device_id).await {
                Ok(c) => c,
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                    return false;
                }
            };
            cfg.preferred_access_method_id = if pref.eq_ignore_ascii_case("auto") {
                None
            } else {
                Some(pref.clone())
            };
            match node.update_peer_access_config(device_id, cfg).await {
                Ok(updated) => {
                    let data = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                }
            }
        }
        "access-toggle" => {
            if rest.len() != 3 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: access-toggle <device_id> <auto_lan|auto_tailscale|auto_relay|<method_id>> <on|off>".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let key = &rest[1];
            let enabled = match rest[2].to_ascii_lowercase().as_str() {
                "on" | "true" | "1" => true,
                "off" | "false" | "0" => false,
                _ => {
                    writer
                        .command_result(cmd, false, Value::Null, Some("expected on|off".into()))
                        .await;
                    return false;
                }
            };
            let mut cfg = match node.get_peer_access_config(device_id).await {
                Ok(c) => c,
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                    return false;
                }
            };
            match key.as_str() {
                "auto_lan" => cfg.allow_auto_lan = enabled,
                "auto_tailscale" => cfg.allow_auto_tailscale = enabled,
                "auto_relay" => cfg.allow_auto_relay = enabled,
                id => {
                    if let Some(m) = cfg.access_methods.iter_mut().find(|m| m.id == id) {
                        m.enabled = enabled;
                    } else {
                        writer
                            .command_result(cmd, false, Value::Null, Some(format!("unknown access method id: {id}")))
                            .await;
                        return false;
                    }
                }
            }
            match node.update_peer_access_config(device_id, cfg).await {
                Ok(updated) => {
                    let data = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    writer.command_result(cmd, true, data, None).await;
                }
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                }
            }
        }
        "connect-route" => {
            if rest.is_empty() || rest.len() > 2 {
                writer
                    .command_result(
                        cmd,
                        false,
                        Value::Null,
                        Some("usage: connect-route <device_id> [route_id]".into()),
                    )
                    .await;
                return false;
            }
            let device_id = &rest[0];
            let route_id = rest.get(1).map(String::as_str);
            match node.connect_peer_via_route(device_id, route_id).await {
                Ok(()) => {
                    writer
                        .command_result(
                            cmd,
                            true,
                            json!({ "device_id": device_id, "route_id": route_id }),
                            None,
                        )
                        .await;
                }
                Err(e) => {
                    writer.command_result(cmd, false, Value::Null, Some(e.to_string())).await;
                }
            }
        }
        "network-changed" => {
            node.on_network_changed().await;
            writer.command_result(cmd, true, Value::Null, None).await;
        }
        "quit" => {
            writer.command_result(cmd, true, Value::Null, None).await;
            node.shutdown().await;
            return true;
        }
        other => {
            writer
                .command_result(
                    other,
                    false,
                    Value::Null,
                    Some(format!("unknown command: {other}")),
                )
                .await;
        }
    }

    false
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(EnvFilter::from_default_env().add_directive("info".parse()?))
        .init();

    let data_dir = args.data_dir;
    let download_dir = args
        .download_dir
        .unwrap_or_else(|| data_dir.join("downloads"));

    let max_backoff_ms = (args.backoff_ms.saturating_mul(16)).min(30_000).max(2_000);

    let mut ts_probe_targets = Vec::new();
    for raw in &args.tailscale_peers {
        if let Ok(addr) = raw.parse::<SocketAddr>() {
            ts_probe_targets.push(addr);
        } else if let Ok(ip) = raw.parse::<IpAddr>() {
            ts_probe_targets.push(SocketAddr::new(ip, DEFAULT_UDP_PORT));
        } else {
            return Err(format!("invalid --tailscale-peer '{raw}': expected <ip> or <ip:port>").into());
        }
    }

    let mut config = ArmadaConfig::with_dirs(args.name, data_dir, download_dir);
    config.device_type = armada_core::DeviceType::Linux;
    if let Some(raw_caps) = args.capabilities {
        let trimmed = raw_caps.trim();
        config.capabilities = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            Vec::new()
        } else {
            normalize_capabilities(trimmed.split(','))
        };
    }
    if let Some(raw_ff) = args.form_factor {
        let ff = FormFactor::from_wire_str(&raw_ff).ok_or_else(|| {
            format!("invalid --form-factor '{raw_ff}': expected phone|tablet|desktop|laptop")
        })?;
        config.form_factor = Some(ff);
    }
    config.tcp_port = args.port;
    config.udp_port = args.udp_port;
    config.enable_udp = !args.no_udp;
    config.udp_unicast_targets = args.udp_targets;
    config.enable_mdns = !args.no_mdns;
    config.enable_netlink = true;
    config.enable_tailscale = !args.no_tailscale;
    config.allow_peer_relay = !args.no_relay;
    config.heartbeat_interval = Duration::from_millis(args.heartbeat_ms);
    config.base_backoff = Duration::from_millis(args.backoff_ms);
    config.max_backoff = Duration::from_millis(max_backoff_ms);

    let ts_provider: Option<Arc<dyn TailscaleProvider>> = if args.no_tailscale {
        Some(Arc::new(NoopTailscaleProvider))
    } else if !ts_probe_targets.is_empty() || args.tailscale_self_ip.is_some() {
        Some(Arc::new(StaticTailscaleProvider::new(TailscaleSnapshot {
            available: true,
            self_ip: args.tailscale_self_ip,
            probe_targets: ts_probe_targets,
            ..Default::default()
        })))
    } else {
        None
    };

    let bat_provider = Arc::new(StaticBatteryProvider::new(BatteryState::default()));
    let node = ArmadaNode::start_with_providers(
        config,
        Some(bat_provider.clone() as Arc<dyn armada_core::BatteryProvider>),
        ts_provider,
    )
    .await?;

    let writer = Arc::new(StdoutWriter::new(args.json));
    let mut events = node.subscribe();

    {
        let writer = writer.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        writer.emit_event(event_to_json(&event)).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    let info = node.local_info().await;
    writer
        .emit_event(json!({
            "event": "started",
            "device_id": info.device_id,
            "device_name": info.device_name,
            "device_type": info.device_type,
            "capabilities": info.capabilities,
            "form_factor": info.form_factor,
            "tcp_port": info.tcp_port,
            "udp_port": info.udp_port,
            "cert_fingerprint": info.cert_fingerprint,
            "tailscale": info.tailscale,
            "allow_peer_relay": info.allow_peer_relay,
            "active_relay_count": info.active_relay_count,
        }))
        .await;

    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        if handle_command(&node, &bat_provider, &writer, &line).await {
            break;
        }
    }

    Ok(())
}
