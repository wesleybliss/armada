use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace, warn};

use crate::discovery::{DiscoveredDevice, DiscoveryEvent, DiscoverySource};
use crate::error::Result;
use crate::protocol::{DeviceType, UdpDiscoveryPacket, UdpPacketKind, PROTOCOL_VERSION, UDP_MAGIC};

#[derive(Debug, Clone)]
pub struct UdpDiscoveryConfig {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub fp_prefix: String,
    pub broadcast_interval: Duration,
    pub unicast_targets: Vec<SocketAddr>,
}

pub struct UdpDiscoveryHandle {
    local_port: u16,
    probe_notify: Arc<Notify>,
    cancel: CancellationToken,
}

impl UdpDiscoveryHandle {
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn trigger_probe(&self) {
        self.probe_notify.notify_one();
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

pub fn start_udp_discovery(
    config: UdpDiscoveryConfig,
    events_tx: mpsc::Sender<DiscoveryEvent>,
) -> Result<UdpDiscoveryHandle> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, config.udp_port);
    sock.bind(&bind_addr.into())?;

    let std_sock: std::net::UdpSocket = sock.into();
    let socket = Arc::new(UdpSocket::from_std(std_sock)?);
    let local_port = socket.local_addr()?.port();

    let probe_notify = Arc::new(Notify::new());
    let cancel = CancellationToken::new();

    // Receiver task
    {
        let socket = socket.clone();
        let config = config.clone();
        let events_tx = events_tx.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            let mut rate_limit: HashMap<(IpAddr, String), Instant> = HashMap::new();
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = socket.recv_from(&mut buf) => {
                        match res {
                            Ok((n, src)) => {
                                let Ok(pkt) = serde_json::from_slice::<UdpDiscoveryPacket>(&buf[..n]) else {
                                    continue;
                                };
                                if pkt.magic != UDP_MAGIC || pkt.v != PROTOCOL_VERSION {
                                    continue;
                                }
                                if pkt.device_id == config.device_id {
                                    continue;
                                }
                                let peer_addr = SocketAddr::new(src.ip(), pkt.tcp_port);
                                let _ = events_tx.send(DiscoveryEvent::Found(DiscoveredDevice {
                                    device_id: pkt.device_id.clone(),
                                    device_name: pkt.device_name.clone(),
                                    device_type: pkt.device_type,
                                    addr: peer_addr,
                                    fp_prefix: pkt.fp_prefix.clone(),
                                    source: DiscoverySource::Udp,
                                })).await;

                                if matches!(pkt.kind, UdpPacketKind::Announce | UdpPacketKind::Probe) {
                                    let key = (src.ip(), pkt.device_id.clone());
                                    let now = Instant::now();
                                    let allow = rate_limit
                                        .get(&key)
                                        .map(|last| now.duration_since(*last) >= Duration::from_secs(2))
                                        .unwrap_or(true);
                                    if allow && pkt.reply_port != 0 {
                                        rate_limit.insert(key, now);
                                        let resp = UdpDiscoveryPacket {
                                            magic: UDP_MAGIC.to_string(),
                                            v: PROTOCOL_VERSION,
                                            kind: UdpPacketKind::Response,
                                            device_id: config.device_id.clone(),
                                            device_name: config.device_name.clone(),
                                            device_type: config.device_type,
                                            tcp_port: config.tcp_port,
                                            reply_port: local_port,
                                            fp_prefix: config.fp_prefix.clone(),
                                        };
                                        if let Ok(bytes) = serde_json::to_vec(&resp) {
                                            let reply_addr = SocketAddr::new(src.ip(), pkt.reply_port);
                                            let _ = socket.send_to(&bytes, reply_addr).await;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                debug!("udp discovery recv error: {e}");
                                tokio::time::sleep(Duration::from_millis(200)).await;
                            }
                        }
                    }
                }
            }
        });
    }

    // Broadcaster task
    {
        let socket = socket.clone();
        let probe_notify = probe_notify.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            send_discovery_burst(&socket, &config, local_port, UdpPacketKind::Announce).await;
            let mut interval = tokio::time::interval(config.broadcast_interval);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await; // consume immediate first tick
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = interval.tick() => {
                        send_discovery_burst(&socket, &config, local_port, UdpPacketKind::Announce).await;
                    }
                    _ = probe_notify.notified() => {
                        send_discovery_burst(&socket, &config, local_port, UdpPacketKind::Probe).await;
                    }
                }
            }
        });
    }

    Ok(UdpDiscoveryHandle {
        local_port,
        probe_notify,
        cancel,
    })
}

async fn send_discovery_burst(
    socket: &UdpSocket,
    config: &UdpDiscoveryConfig,
    local_port: u16,
    kind: UdpPacketKind,
) {
    let pkt = UdpDiscoveryPacket {
        magic: UDP_MAGIC.to_string(),
        v: PROTOCOL_VERSION,
        kind,
        device_id: config.device_id.clone(),
        device_name: config.device_name.clone(),
        device_type: config.device_type,
        tcp_port: config.tcp_port,
        reply_port: local_port,
        fp_prefix: config.fp_prefix.clone(),
    };
    let Ok(bytes) = serde_json::to_vec(&pkt) else {
        return;
    };

    let mut targets: Vec<SocketAddr> = Vec::new();
    let broadcast_port = if config.udp_port != 0 {
        config.udp_port
    } else {
        local_port
    };

    // Only emit LAN broadcasts when using a deterministic UDP port or when no explicit unicast-only override was requested.
    if config.udp_port != 0 {
        targets.push(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::BROADCAST,
            broadcast_port,
        )));
        if let Ok(ifaces) = if_addrs::get_if_addrs() {
            for iface in ifaces {
                if iface.is_loopback() {
                    continue;
                }
                if let if_addrs::IfAddr::V4(v4) = iface.addr {
                    if let Some(bcast) = v4.broadcast {
                        let addr = SocketAddr::V4(SocketAddrV4::new(bcast, broadcast_port));
                        if !targets.contains(&addr) {
                            targets.push(addr);
                        }
                    }
                }
            }
        }
    }

    for t in &config.unicast_targets {
        if !targets.contains(t) {
            targets.push(*t);
        }
    }

    for target in targets {
        match socket.send_to(&bytes, target).await {
            Ok(_) => trace!("sent udp {:?} to {target}", kind),
            Err(e) => warn!("failed udp send to {target}: {e}"),
        }
    }
}
