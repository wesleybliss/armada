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
pub enum FormFactor {
    Phone,
    Tablet,
    Desktop,
    Laptop,
    #[serde(other)]
    Unknown,
}

impl FormFactor {
    pub fn normalize(self) -> Option<Self> {
        match self {
            Self::Unknown => None,
            other => Some(other),
        }
    }
}

pub fn device_icon_name(device_type: DeviceType, form_factor: Option<FormFactor>) -> &'static str {
    match form_factor.and_then(FormFactor::normalize) {
        Some(FormFactor::Tablet) => "tablet-symbolic",
        Some(FormFactor::Phone) => "phone-symbolic",
        Some(FormFactor::Desktop | FormFactor::Laptop) => "computer-symbolic",
        None | Some(FormFactor::Unknown) => device_type.icon_name(),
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
    #[serde(default)]
    pub form_factor: Option<FormFactor>,
    pub verification_code: String,
    pub cert_fingerprint: String,
    pub incoming: bool,
}

impl PendingPairInfo {
    pub fn icon_name(&self) -> &'static str {
        device_icon_name(self.device_type, self.form_factor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionTransport {
    Lan,
    Tailscale,
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMethodKind {
    Lan,
    Tailscale,
    Custom,
    Relay,
}

impl AccessMethodKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lan => "Local network",
            Self::Tailscale => "Tailscale",
            Self::Custom => "Custom address",
            Self::Relay => "Relay",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessMethod {
    pub id: String,
    pub kind: AccessMethodKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_device_id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAccessConfig {
    #[serde(default)]
    pub access_methods: Vec<AccessMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_access_method_id: Option<String>,
    #[serde(default = "default_true")]
    pub allow_auto_lan: bool,
    #[serde(default = "default_true")]
    pub allow_auto_tailscale: bool,
    #[serde(default = "default_true")]
    pub allow_auto_relay: bool,
}

impl Default for PeerAccessConfig {
    fn default() -> Self {
        Self {
            access_methods: Vec::new(),
            preferred_access_method_id: None,
            allow_auto_lan: true,
            allow_auto_tailscale: true,
            allow_auto_relay: true,
        }
    }
}

pub const AUTO_LAN_ROUTE_ID: &str = "auto:lan";
pub const AUTO_TAILSCALE_ROUTE_ID: &str = "auto:tailscale";
pub const RELAY_ROUTE_PREFIX: &str = "relay:";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TailscaleStatus {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub self_ip: Option<String>,
    #[serde(default)]
    pub dns_name: Option<String>,
    #[serde(default)]
    pub magic_dns_suffix: Option<String>,
    #[serde(default)]
    pub online_peer_count: usize,
}

impl Default for TailscaleStatus {
    fn default() -> Self {
        Self {
            enabled: true,
            available: false,
            self_ip: None,
            dns_name: None,
            magic_dns_suffix: None,
            online_peer_count: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PeerSnapshot {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    #[serde(default)]
    pub capabilities: Option<Vec<String>>,
    #[serde(default)]
    pub form_factor: Option<FormFactor>,
    pub paired: bool,
    pub state: ConnectionState,
    #[serde(default)]
    pub known_addresses: Vec<String>,
    #[serde(default)]
    pub discovered_addrs: Vec<String>,
    #[serde(default)]
    pub tailscale_address: Option<String>,
    #[serde(default)]
    pub active_address: Option<String>,
    #[serde(default)]
    pub active_transport: Option<ConnectionTransport>,
    #[serde(default)]
    pub active_relay_device_id: Option<String>,
    #[serde(default)]
    pub active_access_method_id: Option<String>,
    #[serde(default)]
    pub relay_enabled: bool,
    #[serde(default)]
    pub available_relay_peers: Vec<String>,
    #[serde(default)]
    pub access_methods: Vec<AccessMethod>,
    #[serde(default)]
    pub preferred_access_method_id: Option<String>,
    #[serde(default = "default_true")]
    pub allow_auto_lan: bool,
    #[serde(default = "default_true")]
    pub allow_auto_tailscale: bool,
    #[serde(default = "default_true")]
    pub allow_auto_relay: bool,
    pub cert_fingerprint: Option<String>,
    pub battery: Option<BatteryState>,
    pub pending_pairing: Option<PendingPairInfo>,
}

impl PeerSnapshot {
    pub fn access_config(&self) -> PeerAccessConfig {
        PeerAccessConfig {
            access_methods: self.access_methods.clone(),
            preferred_access_method_id: self.preferred_access_method_id.clone(),
            allow_auto_lan: self.allow_auto_lan,
            allow_auto_tailscale: self.allow_auto_tailscale,
            allow_auto_relay: self.allow_auto_relay,
        }
    }
    pub fn supports_sms(&self) -> bool {
        match &self.capabilities {
            Some(caps) => caps.iter().any(|c| c == "sms"),
            None => self.device_type == DeviceType::Android,
        }
    }

    pub fn icon_name(&self) -> &'static str {
        device_icon_name(self.device_type, self.form_factor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LocalInfo {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub form_factor: Option<FormFactor>,
    pub tcp_port: u16,
    pub udp_port: Option<u16>,
    pub cert_fingerprint: String,
    pub spki_fingerprint: String,
    pub download_dir: String,
    #[serde(default)]
    pub local_battery: BatteryState,
    #[serde(default)]
    pub tailscale: TailscaleStatus,
    #[serde(default = "default_true")]
    pub allow_peer_relay: bool,
    #[serde(default)]
    pub active_relay_count: usize,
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
    #[serde(default = "default_true")]
    pub notify_sms_received: bool,
    #[serde(default = "default_true")]
    pub auto_open_shared_links: bool,
    #[serde(default = "default_true")]
    pub notify_link_received: bool,
    pub enter_to_send: bool,
    #[serde(default = "default_true")]
    pub enable_tailscale: bool,
    #[serde(default = "default_true")]
    pub allow_peer_relay: bool,
}

const fn default_true() -> bool {
    true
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmsTransport {
    Sms,
    Mms,
    Rcs,
    #[default]
    Notification,
}

impl SmsTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sms => "SMS",
            Self::Mms => "MMS",
            Self::Rcs => "RCS",
            Self::Notification => "Chat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmsStyleKind {
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Monospace,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsStyleSpan {
    pub start: usize,
    pub end: usize,
    pub style: SmsStyleKind,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsAttachmentInfo {
    #[serde(default)]
    pub part_id: Option<String>,
    pub mime_type: String,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub thumbnail_base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessage {
    pub id: String,
    pub thread_key: String,
    pub sender_name: String,
    #[serde(default)]
    pub sender_address: Option<String>,
    pub is_outgoing: bool,
    pub body: String,
    #[serde(default)]
    pub spans: Vec<SmsStyleSpan>,
    #[serde(default)]
    pub attachments: Vec<SmsAttachmentInfo>,
    pub timestamp_ms: i64,
    #[serde(default)]
    pub transport: SmsTransport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsConversation {
    pub thread_key: String,
    pub title: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub is_group: bool,
    pub last_message_preview: String,
    pub last_timestamp_ms: i64,
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default)]
    pub transport: SmsTransport,
    #[serde(default)]
    pub avatar_hash: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
    #[serde(default)]
    pub can_reply: bool,
    #[serde(default)]
    pub reply_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SmsDeviceCapabilities {
    pub has_sms_history_permission: bool,
    pub has_send_sms_permission: bool,
    pub has_notification_access: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SmsReplyResult {
    pub request_id: String,
    pub thread_key: String,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub transport: Option<SmsTransport>,
    #[serde(default)]
    pub message: Option<SmsMessage>,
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
