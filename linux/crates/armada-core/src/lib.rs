pub mod battery;
pub mod discovery;
pub mod error;
pub mod identity;
pub mod manager;
pub mod messages;
pub mod network;
pub mod protocol;
pub mod store;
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
pub use manager::{ArmadaConfig, ArmadaEvent, ArmadaNode, LocalInfo, PeerSnapshot, PendingPairInfo};
pub use protocol::{BatteryState, ConnectionState, DeviceType};
pub use store::{FilePairedDeviceStore, PairedDeviceRecord, PairedDeviceStore};
pub use transfer::{TransferDirection, TransferItemInfo, TransferSnapshot, TransferStatus};
