use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::error::{ArmadaError, Result};
use crate::sms::{
    SmsConversationsRequestPayload, SmsConversationsResponsePayload, SmsMessagesRequestPayload,
    SmsMessagesResponsePayload, SmsNotificationDismissedPayload, SmsNotificationPayload,
    SmsReplyPayload, SmsReplyResultPayload,
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_TCP_PORT: u16 = 51716;
pub const DEFAULT_UDP_PORT: u16 = 51717;
pub const MDNS_SERVICE_TYPE: &str = "_armada._tcp";
pub const STREAM_CONTROL: u8 = 0x01;
pub const STREAM_DATA: u8 = 0x02;
pub const MAX_FRAME_LEN: usize = 1_048_576;
pub const DATA_CHUNK_SIZE: usize = 65_536;
pub const UDP_MAGIC: &str = "ARMADA_DISC";
/// Maximum size (UTF-8 bytes) of a single text message snippet.
pub const MAX_TEXT_MESSAGE_BYTES: usize = 16_384;
/// Maximum size (UTF-8 bytes) of a shared URL.
pub const MAX_SHARE_URL_BYTES: usize = 8_192;
/// Maximum number of characters in an optional shared link title.
pub const MAX_SHARE_TITLE_CHARS: usize = 256;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceType {
    Linux,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    ConnectedUnpaired,
    ConnectedAuthenticated,
    Reconnecting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BatteryState {
    pub level: Option<u8>,
    pub is_charging: bool,
    pub is_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u32,
    pub id: String,
    pub ts: i64,
    #[serde(rename = "type")]
    pub msg_type: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloPayload {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub protocol_version: u32,
    pub tcp_port: u16,
    pub cert_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_ip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequestPayload {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub cert_fingerprint: String,
    pub verification_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResponsePayload {
    pub accepted: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnpairPayload {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingPayload {
    pub seq: u64,
    pub sent_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PongPayload {
    pub seq: u64,
    pub echo_sent_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryStatusPayload {
    pub level: Option<u8>,
    pub is_charging: bool,
    pub is_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOfferItem {
    pub file_id: String,
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOfferPayload {
    pub transfer_id: String,
    pub items: Vec<FileOfferItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAcceptPayload {
    pub transfer_id: String,
    pub accepted: bool,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProgressPayload {
    pub transfer_id: String,
    pub file_id: String,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCancelPayload {
    pub transfer_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCompletePayload {
    pub transfer_id: String,
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMessagePayload {
    pub message_id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareUrlPayload {
    pub share_id: String,
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
}

fn validate_share_port(port_str: &str) -> Result<()> {
    if port_str.is_empty()
        || port_str.len() > 5
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ArmadaError::InvalidState(
            "share URL has invalid port".into(),
        ));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| ArmadaError::InvalidState("share URL has invalid port".into()))?;
    if port == 0 {
        return Err(ArmadaError::InvalidState(
            "share URL port must be >= 1".into(),
        ));
    }
    Ok(())
}

/// Validate an HTTP(S) share URL and normalize its scheme to lowercase `http://` or `https://`.
pub fn validate_share_url(url: &str) -> Result<String> {
    if url.is_empty() {
        return Err(ArmadaError::InvalidState("share URL is empty".into()));
    }
    if url.len() > MAX_SHARE_URL_BYTES {
        return Err(ArmadaError::InvalidState(format!(
            "share URL too long ({} > {MAX_SHARE_URL_BYTES} bytes)",
            url.len()
        )));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ArmadaError::InvalidState(
            "share URL must not contain whitespace or control characters".into(),
        ));
    }
    let bytes = url.as_bytes();
    let (scheme, after_scheme) = if bytes
        .get(..8)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
    {
        ("https://", &url[8..])
    } else if bytes
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
    {
        ("http://", &url[7..])
    } else {
        return Err(ArmadaError::InvalidState(
            "share URL must start with http:// or https://".into(),
        ));
    };

    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    if authority.is_empty() {
        return Err(ArmadaError::InvalidState(
            "share URL is missing a host".into(),
        ));
    }
    let hostport = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    if hostport.is_empty() {
        return Err(ArmadaError::InvalidState(
            "share URL is missing a host".into(),
        ));
    }

    if hostport.starts_with('[') {
        let close = hostport.find(']').ok_or_else(|| {
            ArmadaError::InvalidState("share URL has unclosed IPv6 host".into())
        })?;
        if close <= 1 {
            return Err(ArmadaError::InvalidState(
                "share URL has empty IPv6 host".into(),
            ));
        }
        let ipv6_inner = &hostport[1..close];
        if !ipv6_inner
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(ArmadaError::InvalidState(
                "share URL has invalid IPv6 host".into(),
            ));
        }
        let rest = &hostport[close + 1..];
        if !rest.is_empty() {
            let port_str = rest.strip_prefix(':').ok_or_else(|| {
                ArmadaError::InvalidState("share URL has invalid host suffix".into())
            })?;
            validate_share_port(port_str)?;
        }
    } else {
        let (host, port_opt) = match hostport.split_once(':') {
            Some((h, p)) => {
                if p.contains(':') {
                    return Err(ArmadaError::InvalidState(
                        "share URL has invalid host/port".into(),
                    ));
                }
                (h, Some(p))
            }
            None => (hostport, None),
        };
        if host.is_empty()
            || host.contains(['[', ']', '\\'])
            || !host.chars().any(|c| c.is_alphanumeric())
        {
            return Err(ArmadaError::InvalidState(
                "share URL has invalid host".into(),
            ));
        }
        if let Some(port_str) = port_opt {
            validate_share_port(port_str)?;
        }
    }

    Ok(format!("{scheme}{after_scheme}"))
}

/// Normalize an optional shared link title (strip control chars, collapse whitespace, cap length).
pub fn normalize_share_title(title: Option<&str>) -> Option<String> {
    let raw = title?;
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_SHARE_TITLE_CHARS).collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlMessage {
    Hello(HelloPayload),
    PairRequest(PairRequestPayload),
    PairResponse(PairResponsePayload),
    Unpair(UnpairPayload),
    Ping(PingPayload),
    Pong(PongPayload),
    BatteryStatus(BatteryStatusPayload),
    FileOffer(FileOfferPayload),
    FileAccept(FileAcceptPayload),
    FileProgress(FileProgressPayload),
    FileCancel(FileCancelPayload),
    FileComplete(FileCompletePayload),
    TextMessage(TextMessagePayload),
    ShareUrl(ShareUrlPayload),
    SmsNotification(SmsNotificationPayload),
    SmsNotificationDismissed(SmsNotificationDismissedPayload),
    SmsReply(SmsReplyPayload),
    SmsReplyResult(SmsReplyResultPayload),
    SmsConversationsRequest(SmsConversationsRequestPayload),
    SmsConversationsResponse(SmsConversationsResponsePayload),
    SmsMessagesRequest(SmsMessagesRequestPayload),
    SmsMessagesResponse(SmsMessagesResponsePayload),
    Error(ErrorPayload),
}

impl ControlMessage {
    pub fn msg_type(&self) -> &'static str {
        match self {
            Self::Hello(_) => "hello",
            Self::PairRequest(_) => "pair_request",
            Self::PairResponse(_) => "pair_response",
            Self::Unpair(_) => "unpair",
            Self::Ping(_) => "ping",
            Self::Pong(_) => "pong",
            Self::BatteryStatus(_) => "battery_status",
            Self::FileOffer(_) => "file_offer",
            Self::FileAccept(_) => "file_accept",
            Self::FileProgress(_) => "file_progress",
            Self::FileCancel(_) => "file_cancel",
            Self::FileComplete(_) => "file_complete",
            Self::TextMessage(_) => "text_message",
            Self::ShareUrl(_) => "share_url",
            Self::SmsNotification(_) => "sms_notification",
            Self::SmsNotificationDismissed(_) => "sms_notification_dismissed",
            Self::SmsReply(_) => "sms_reply",
            Self::SmsReplyResult(_) => "sms_reply_result",
            Self::SmsConversationsRequest(_) => "sms_conversations_request",
            Self::SmsConversationsResponse(_) => "sms_conversations_response",
            Self::SmsMessagesRequest(_) => "sms_messages_request",
            Self::SmsMessagesResponse(_) => "sms_messages_response",
            Self::Error(_) => "error",
        }
    }

    pub fn requires_authentication(&self) -> bool {
        !matches!(
            self,
            Self::Hello(_)
                | Self::PairRequest(_)
                | Self::PairResponse(_)
                | Self::Ping(_)
                | Self::Pong(_)
                | Self::Error(_)
        )
    }

    pub fn to_envelope(&self) -> Result<Envelope> {
        let payload = match self {
            Self::Hello(p) => serde_json::to_value(p)?,
            Self::PairRequest(p) => serde_json::to_value(p)?,
            Self::PairResponse(p) => serde_json::to_value(p)?,
            Self::Unpair(p) => serde_json::to_value(p)?,
            Self::Ping(p) => serde_json::to_value(p)?,
            Self::Pong(p) => serde_json::to_value(p)?,
            Self::BatteryStatus(p) => serde_json::to_value(p)?,
            Self::FileOffer(p) => serde_json::to_value(p)?,
            Self::FileAccept(p) => serde_json::to_value(p)?,
            Self::FileProgress(p) => serde_json::to_value(p)?,
            Self::FileCancel(p) => serde_json::to_value(p)?,
            Self::FileComplete(p) => serde_json::to_value(p)?,
            Self::TextMessage(p) => serde_json::to_value(p)?,
            Self::ShareUrl(p) => serde_json::to_value(p)?,
            Self::SmsNotification(p) => serde_json::to_value(p)?,
            Self::SmsNotificationDismissed(p) => serde_json::to_value(p)?,
            Self::SmsReply(p) => serde_json::to_value(p)?,
            Self::SmsReplyResult(p) => serde_json::to_value(p)?,
            Self::SmsConversationsRequest(p) => serde_json::to_value(p)?,
            Self::SmsConversationsResponse(p) => serde_json::to_value(p)?,
            Self::SmsMessagesRequest(p) => serde_json::to_value(p)?,
            Self::SmsMessagesResponse(p) => serde_json::to_value(p)?,
            Self::Error(p) => serde_json::to_value(p)?,
        };
        Ok(Envelope {
            v: PROTOCOL_VERSION,
            id: Uuid::new_v4().to_string(),
            ts: now_ms(),
            msg_type: self.msg_type().to_string(),
            payload,
        })
    }

    pub fn from_envelope(env: Envelope) -> Result<Self> {
        if env.v != PROTOCOL_VERSION {
            return Err(ArmadaError::Protocol(format!(
                "unsupported protocol version: {}",
                env.v
            )));
        }
        let p = env.payload;
        match env.msg_type.as_str() {
            "hello" => Ok(Self::Hello(serde_json::from_value(p)?)),
            "pair_request" => Ok(Self::PairRequest(serde_json::from_value(p)?)),
            "pair_response" => Ok(Self::PairResponse(serde_json::from_value(p)?)),
            "unpair" => Ok(Self::Unpair(serde_json::from_value(p)?)),
            "ping" => Ok(Self::Ping(serde_json::from_value(p)?)),
            "pong" => Ok(Self::Pong(serde_json::from_value(p)?)),
            "battery_status" => Ok(Self::BatteryStatus(serde_json::from_value(p)?)),
            "file_offer" => Ok(Self::FileOffer(serde_json::from_value(p)?)),
            "file_accept" => Ok(Self::FileAccept(serde_json::from_value(p)?)),
            "file_progress" => Ok(Self::FileProgress(serde_json::from_value(p)?)),
            "file_cancel" => Ok(Self::FileCancel(serde_json::from_value(p)?)),
            "file_complete" => Ok(Self::FileComplete(serde_json::from_value(p)?)),
            "text_message" => Ok(Self::TextMessage(serde_json::from_value(p)?)),
            "share_url" => Ok(Self::ShareUrl(serde_json::from_value(p)?)),
            "sms_notification" => Ok(Self::SmsNotification(serde_json::from_value(p)?)),
            "sms_notification_dismissed" => {
                Ok(Self::SmsNotificationDismissed(serde_json::from_value(p)?))
            }
            "sms_reply" => Ok(Self::SmsReply(serde_json::from_value(p)?)),
            "sms_reply_result" => Ok(Self::SmsReplyResult(serde_json::from_value(p)?)),
            "sms_conversations_request" => {
                Ok(Self::SmsConversationsRequest(serde_json::from_value(p)?))
            }
            "sms_conversations_response" => {
                Ok(Self::SmsConversationsResponse(serde_json::from_value(p)?))
            }
            "sms_messages_request" => Ok(Self::SmsMessagesRequest(serde_json::from_value(p)?)),
            "sms_messages_response" => Ok(Self::SmsMessagesResponse(serde_json::from_value(p)?)),
            "error" => Ok(Self::Error(serde_json::from_value(p)?)),
            other => Err(ArmadaError::Protocol(format!(
                "unknown control message type: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataStreamHeader {
    pub version: u32,
    pub transfer_id: String,
    pub file_id: String,
    pub auth_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataStreamFooter {
    pub sha256: String,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataStreamAck {
    pub ok: bool,
    #[serde(default)]
    pub saved_path: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UdpPacketKind {
    Announce,
    Probe,
    Response,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpDiscoveryPacket {
    pub magic: String,
    pub v: u32,
    pub kind: UdpPacketKind,
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub tcp_port: u16,
    pub reply_port: u16,
    pub fp_prefix: String,
}

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, payload: &[u8]) -> Result<()> {
    if payload.is_empty() || payload.len() > MAX_FRAME_LEN {
        return Err(ArmadaError::Protocol(format!(
            "invalid outgoing frame length: {}",
            payload.len()
        )));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(ArmadaError::Protocol(format!(
            "invalid incoming frame length: {len}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

pub async fn write_json_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    write_frame(writer, &bytes).await
}

pub async fn read_json_frame<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> Result<T> {
    let bytes = read_frame(reader).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn write_control_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &ControlMessage,
) -> Result<()> {
    let env = msg.to_envelope()?;
    write_json_frame(writer, &env).await
}

pub async fn read_control_message<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<ControlMessage> {
    let env: Envelope = read_json_frame(reader).await?;
    ControlMessage::from_envelope(env)
}
