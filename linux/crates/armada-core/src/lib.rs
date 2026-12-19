pub mod battery;
pub mod discovery;
pub mod error;
pub mod identity;
pub mod manager;
pub mod messages;
pub mod network;
pub mod protocol;
pub mod sms;
pub mod store;
pub mod tailscale;
pub mod tls;
pub mod transfer;

pub use battery::{BatteryProvider, StaticBatteryProvider, UPowerBatteryProvider};
pub use discovery::{DiscoveredDevice, DiscoveryEvent, DiscoverySource};
pub use error::{ArmadaError, Result};
pub use identity::{compute_sas, DeviceIdentity};
pub use messages::{
    MarkdownMessageStore, MessageDirection, MessageHistory, MessageRecord, MessageStorageMode,
    MessageStore, SqliteMessageStore, EPHEMERAL_MAX_MESSAGES, PERSISTENT_MAX_MESSAGES,
};
pub use manager::{
    ArmadaConfig, ArmadaEvent, ArmadaNode, LocalInfo, PeerSnapshot, PendingPairInfo,
    SharedUrlRecord,
};
pub use protocol::{
    default_capabilities_for_device_type, detect_linux_form_factor, normalize_capabilities,
    normalize_share_title, supports_sms, validate_share_url, BatteryState,
    CapabilitiesUpdatedPayload, ConnectionState, DeviceType, FormFactor, ShareUrlPayload,
    CAP_FILES, CAP_MESSAGES, CAP_SHARE_URL, CAP_SMS, MAX_SHARE_TITLE_CHARS, MAX_SHARE_URL_BYTES,
};
pub use sms::{
    extract_otp_code, format_sms_pango_markup, validate_sms_reply_text, xml_escape,
    SmsAttachmentInfo, SmsConversationSummary, SmsConversationsRequestPayload,
    SmsConversationsResponsePayload, SmsMessage, SmsMessagesRequestPayload,
    SmsMessagesResponsePayload, SmsNotificationDismissedPayload, SmsNotificationPayload,
    SmsReplyPayload, SmsReplyResultPayload, SmsStyleKind, SmsStyleSpan, SmsTransport,
};
pub use store::{FilePairedDeviceStore, PairedDeviceRecord, PairedDeviceStore};
pub use tailscale::{
    is_tailscale_ip, is_tailscale_ipv4, is_tailscale_ipv6, resolve_connect_target,
    sort_candidate_addresses, ConnectionTransport, NoopTailscaleProvider, StaticTailscaleProvider,
    SystemTailscaleProvider, TailscalePeer, TailscaleProvider, TailscaleSnapshot, TailscaleStatus,
};
pub use transfer::{TransferDirection, TransferItemInfo, TransferSnapshot, TransferStatus};
