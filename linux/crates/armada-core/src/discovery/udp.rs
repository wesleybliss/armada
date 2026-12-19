use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace, warn};

use crate::discovery::{DiscoveredDevice, DiscoveryEvent, DiscoverySource};
use crate::error::Result;
use crate::protocol::{
    normalize_capabilities, DeviceType, FormFactor, UdpDiscoveryPacket, UdpPacketKind,
    PROTOCOL_VERSION, UDP_MAGIC,
};
use crate::tailscale::{is_tailscale_ip, is_tailscale_ipv4};

#[derive(Debug, Clone)]
pub struct UdpDiscoveryConfig {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub fp_prefix: String,
    pub capabilities: Vec<String>,
    pub form_factor: Option<FormFactor>,
    pub broadcast_interval: Duration,
    pub unicast_targets: Vec<SocketAddr>,
    pub tailscale_probe_interval: Duration,
}

pub struct UdpDiscoveryHandle {
    local_port: u16,
    probe_notify: Arc<Notify>,
    ts_probe_notify: Arc<Notify>,
    tailscale_targets: Arc<RwLock<Vec<SocketAddr>>>,
    capabilities: Arc<RwLock<Vec<String>>>,
    cancel: CancellationToken,
}

impl UdpDiscoveryHandle {
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn trigger_probe(&self) {
        self.probe_notify.notify_one();
    }

    pub fn trigger_tailscale_probe(&self) {
        self.ts_probe_notify.notify_one();
    }

    pub fn set_tailscale_targets(&self, targets: Vec<SocketAddr>) {
        *self
            .tailscale_targets
            .write()
            .expect("tailscale targets lock poisoned") = targets;
    }

    pub fn set_capabilities(&self, caps: Vec<String>) {
        *self
            .capabilities
            .write()
            .expect("capabilities lock poisoned") = normalize_capabilities(caps);
        self.probe_notify.notify_one();
        self.ts_probe_notify.notify_one();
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
    let ts_probe_notify = Arc::new(Notify::new());
    let tailscale_targets = Arc::new(RwLock::new(Vec::<SocketAddr>::new()));
    let capabilities = Arc::new(RwLock::new(normalize_capabilities(&config.capabilities)));
    let form_factor = config.form_factor.and_then(FormFactor::normalize);
    let cancel = CancellationToken::new();

    // Receiver task
    {
        let socket = socket.clone();
        let config = config.clone();
        let events_tx = events_tx.clone();
        let ts_targets_ref = tailscale_targets.clone();
        let caps_ref = capabilities.clone();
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
                                let is_ts_source = is_tailscale_ip(src.ip()) || {
                                    let ts_guard = ts_targets_ref
                                        .read()
                                        .expect("tailscale targets lock poisoned");
                                    ts_guard.contains(&src)
                                        || (pkt.reply_port != 0
                                            && ts_guard.contains(&SocketAddr::new(src.ip(), pkt.reply_port)))
                                };
                                let source = if is_ts_source {
                                    DiscoverySource::Tailscale
                                } else {
                                    DiscoverySource::Udp
                                };
                                let peer_addr = SocketAddr::new(src.ip(), pkt.tcp_port);
                                let pkt_caps = pkt.capabilities.map(normalize_capabilities);
                                let pkt_form = pkt.form_factor.and_then(FormFactor::normalize);
                                let _ = events_tx.send(DiscoveryEvent::Found(DiscoveredDevice {
                                    device_id: pkt.device_id.clone(),
                                    device_name: pkt.device_name.clone(),
                                    device_type: pkt.device_type,
                                    addr: peer_addr,
                                    fp_prefix: pkt.fp_prefix.clone(),
                                    source,
                                    capabilities: pkt_caps,
                                    form_factor: pkt_form,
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
                                        let cur_caps = caps_ref
                                            .read()
                                            .expect("capabilities lock poisoned")
                                            .clone();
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
                                            capabilities: Some(cur_caps),
                                            form_factor,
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
        let ts_probe_notify = ts_probe_notify.clone();
        let ts_targets_ref = tailscale_targets.clone();
        let caps_ref = capabilities.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            send_discovery_burst(
                &socket,
                &config,
                local_port,
                UdpPacketKind::Announce,
                true,
                true,
                &ts_targets_ref,
                &caps_ref,
                form_factor,
            )
            .await;

            let lan_dur = config.broadcast_interval.max(Duration::from_millis(50));
            let mut lan_interval = tokio::time::interval(lan_dur);
            lan_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            lan_interval.tick().await;

            let ts_dur = config.tailscale_probe_interval.max(Duration::from_millis(50));
            let mut ts_interval = tokio::time::interval(ts_dur);
            ts_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ts_interval.tick().await;

            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = lan_interval.tick() => {
                        send_discovery_burst(
                            &socket,
                            &config,
                            local_port,
                            UdpPacketKind::Announce,
                            true,
                            false,
                            &ts_targets_ref,
                            &caps_ref,
                            form_factor,
                        ).await;
                    }
                    _ = ts_interval.tick() => {
                        send_discovery_burst(
                            &socket,
                            &config,
                            local_port,
                            UdpPacketKind::Probe,
                            false,
                            true,
                            &ts_targets_ref,
                            &caps_ref,
                            form_factor,
                        ).await;
                    }
                    _ = probe_notify.notified() => {
                        send_discovery_burst(
                            &socket,
                            &config,
                            local_port,
                            UdpPacketKind::Probe,
                            true,
                            true,
                            &ts_targets_ref,
                            &caps_ref,
                            form_factor,
                        ).await;
                    }
                    _ = ts_probe_notify.notified() => {
                        send_discovery_burst(
                            &socket,
                            &config,
                            local_port,
                            UdpPacketKind::Probe,
                            false,
                            true,
                            &ts_targets_ref,
                            &caps_ref,
                            form_factor,
                        ).await;
                    }
                }
            }
        });
    }

    Ok(UdpDiscoveryHandle {
        local_port,
        probe_notify,
        ts_probe_notify,
        tailscale_targets,
        capabilities,
        cancel,
    })
}

#[allow(clippy::too_many_arguments)]
async fn send_discovery_burst(
    socket: &UdpSocket,
    config: &UdpDiscoveryConfig,
    local_port: u16,
    kind: UdpPacketKind,
    include_lan: bool,
    include_tailscale: bool,
    tailscale_targets: &Arc<RwLock<Vec<SocketAddr>>>,
    capabilities: &Arc<RwLock<Vec<String>>>,
    form_factor: Option<FormFactor>,
) {
    let mut targets: Vec<SocketAddr> = Vec::new();
    let broadcast_port = if config.udp_port != 0 {
        config.udp_port
    } else {
        local_port
    };

    if include_lan {
        // Only emit LAN broadcasts when using a deterministic UDP port.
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
                        if is_tailscale_ipv4(v4.ip) {
                            continue;
                        }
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
    }

    if include_tailscale {
        let ts_list = tailscale_targets
            .read()
            .expect("tailscale targets lock poisoned")
            .clone();
        for t in ts_list {
            if !targets.contains(&t) {
                targets.push(t);
            }
        }
    }

    if targets.is_empty() {
        return;
    }

    let cur_caps = capabilities
        .read()
        .expect("capabilities lock poisoned")
        .clone();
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
        capabilities: Some(cur_caps),
        form_factor,
    };
    let Ok(bytes) = serde_json::to_vec(&pkt) else {
        return;
    };

    for target in targets {
        match socket.send_to(&bytes, target).await {
            Ok(_) => trace!("sent udp {:?} to {target}", kind),
            Err(e) => warn!("failed udp send to {target}: {e}"),
        }
    }
}
