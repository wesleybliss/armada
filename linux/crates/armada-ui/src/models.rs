use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceType {
    Linux,
    Android,
}

impl DeviceType {
    pub fn icon_name(self) -> &'static str {
        match self {
            DeviceType::Linux => "computer-symbolic",
            DeviceType::Android => "phone-symbolic",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DeviceType::Linux => "Linux",
            DeviceType::Android => "Android",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    ConnectedUnpaired,
    ConnectedAuthenticated,
    Reconnecting,
}

impl ConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionState::Disconnected => "Offline",
            ConnectionState::Connecting => "Connecting",
            ConnectionState::ConnectedUnpaired => "Connected (Unpaired)",
            ConnectionState::ConnectedAuthenticated => "Online",
            ConnectionState::Reconnecting => "Reconnecting",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct BatteryState {
    pub level: Option<u8>,
    pub is_charging: bool,
    pub is_present: bool,
}

impl BatteryState {
    pub fn icon_name(&self) -> &'static str {
        if !self.is_present {
            return "battery-missing-symbolic";
        }
        match (self.level, self.is_charging) {
            (Some(l), true) if l >= 90 => "battery-full-charging-symbolic",
            (Some(l), true) if l >= 50 => "battery-good-charging-symbolic",
            (Some(l), true) if l >= 20 => "battery-low-charging-symbolic",
            (Some(_), true) => "battery-caution-charging-symbolic",
            (None, true) => "battery-good-charging-symbolic",
            (Some(l), false) if l >= 90 => "battery-full-symbolic",
            (Some(l), false) if l >= 50 => "battery-good-symbolic",
            (Some(l), false) if l >= 20 => "battery-low-symbolic",
            (Some(_), false) => "battery-caution-symbolic",
            (None, false) => "battery-good-symbolic",
        }
    }

    pub fn summary(&self) -> Option<String> {
        if !self.is_present {
            return None;
        }
        match (self.level, self.is_charging) {
            (Some(l), true) => Some(format!("{l}% (Charging)")),
            (Some(l), false) => Some(format!("{l}%")),
            (None, true) => Some("Charging".to_string()),
            (None, false) => Some("Present".to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PendingPairInfo {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub verification_code: String,
    pub cert_fingerprint: String,
    pub incoming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PeerSnapshot {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub paired: bool,
    pub state: ConnectionState,
    #[serde(default)]
    pub known_addresses: Vec<String>,
    #[serde(default)]
    pub discovered_addrs: Vec<String>,
    pub cert_fingerprint: Option<String>,
    pub battery: Option<BatteryState>,
    pub pending_pairing: Option<PendingPairInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LocalInfo {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub tcp_port: u16,
    pub udp_port: Option<u16>,
    pub cert_fingerprint: String,
    pub spki_fingerprint: String,
    pub download_dir: String,
    pub local_battery: BatteryState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Outgoing,
    Incoming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Offered,
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

impl TransferStatus {
    pub fn label(self) -> &'static str {
        match self {
            TransferStatus::Offered => "Offered",
            TransferStatus::InProgress => "In Progress",
            TransferStatus::Completed => "Completed",
            TransferStatus::Cancelled => "Cancelled",
            TransferStatus::Failed => "Failed",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, TransferStatus::Offered | TransferStatus::InProgress)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TransferItemInfo {
    pub file_id: String,
    pub name: String,
    pub size: u64,
    pub local_path: Option<String>,
    pub bytes_transferred: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TransferSnapshot {
    pub transfer_id: String,
    pub peer_id: String,
    pub direction: TransferDirection,
    pub status: TransferStatus,
    pub items: Vec<TransferItemInfo>,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MessageStorageMode {
    #[default]
    Ephemeral,
    Database,
    Markdown,
}

impl MessageStorageMode {
    pub fn max_messages(self) -> usize {
        match self {
            Self::Ephemeral => 200,
            Self::Database | Self::Markdown => 1000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonSettings {
    pub device_name: String,
    pub download_dir: String,
    pub message_storage: MessageStorageMode,
    pub markdown_dir: String,
    pub notify_file_received: bool,
    pub notify_message_received: bool,
    pub enter_to_send: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PairByAddressResult {
    pub device_id: String,
    pub verification_code: String,
}

pub const MAX_TEXT_MESSAGE_BYTES: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MessageRecord {
    pub id: String,
    pub device_id: String,
    pub direction: MessageDirection,
    pub text: String,
    pub timestamp_ms: i64,
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
