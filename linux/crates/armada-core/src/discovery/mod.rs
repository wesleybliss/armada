pub mod avahi;
pub mod udp;

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use crate::protocol::DeviceType;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    Mdns,
    Udp,
    Tailscale,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub addr: SocketAddr,
    pub fp_prefix: String,
    pub source: DiscoverySource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryEvent {
    Found(DiscoveredDevice),
    Lost {
        device_id: String,
        source: DiscoverySource,
    },
}
