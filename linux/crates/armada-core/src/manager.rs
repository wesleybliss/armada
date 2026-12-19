use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use serde::{Deserialize, Serialize};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, Mutex, Notify, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, trace, warn};
use uuid::Uuid;

use crate::battery::{BatteryProvider, StaticBatteryProvider};
use crate::discovery::avahi::{start_avahi_discovery, AvahiConfig, AvahiDiscoveryHandle};
use crate::discovery::udp::{start_udp_discovery, UdpDiscoveryConfig, UdpDiscoveryHandle};
use crate::discovery::{DiscoveryEvent, DiscoverySource};
use crate::error::{ArmadaError, Result};
use crate::identity::{compute_sas, DeviceIdentity};
use crate::messages::{
    validate_message_text, MarkdownMessageStore, MessageDirection, MessageHistory, MessageRecord,
    MessageStorageMode, MessageStore, SqliteMessageStore, EPHEMERAL_MAX_MESSAGES,
    PERSISTENT_MAX_MESSAGES,
};
use crate::network::{start_network_monitor, NetworkMonitorHandle};
use crate::protocol::{
    default_capabilities_for_device_type, detect_linux_form_factor, normalize_capabilities,
    normalize_share_title, now_ms, read_control_message, supports_sms, validate_share_url,
    write_control_message, BatteryState, BatteryStatusPayload, CapabilitiesUpdatedPayload,
    ConnectionState, ControlMessage, DeviceType, ErrorPayload, FileAcceptPayload,
    FileCancelPayload, FileCompletePayload, FileOfferItem, FileOfferPayload, FileProgressPayload,
    FormFactor, HelloPayload, PairRequestPayload, PairResponsePayload, PingPayload, PongPayload,
    ShareUrlPayload, TextMessagePayload, UnpairPayload, DEFAULT_TCP_PORT, DEFAULT_UDP_PORT,
    PROTOCOL_VERSION, STREAM_CONTROL, STREAM_DATA,
};
use crate::sms::{
    validate_sms_reply_text, SmsConversationsRequestPayload, SmsConversationsResponsePayload,
    SmsMessagesRequestPayload, SmsMessagesResponsePayload, SmsNotificationDismissedPayload,
    SmsNotificationPayload, SmsReplyPayload, SmsReplyResultPayload,
};
use crate::store::{FilePairedDeviceStore, PairedDeviceRecord, PairedDeviceStore};
use crate::tailscale::{
    is_tailscale_ip, resolve_connect_target, sort_candidate_addresses, ConnectionTransport,
    SystemTailscaleProvider, TailscaleProvider, TailscaleSnapshot, TailscaleStatus,
};
use crate::tls::{peer_cert_fingerprint, ArmadaTlsContext};
use crate::transfer::{
    sanitize_filename, stream_receive_file, stream_send_file, ReceiveStreamError, TransferRegistry,
    TransferSnapshot, TransferStatus,
};

fn configure_tcp_socket(tcp: &TcpStream, send_buf_limit: Option<usize>) {
    let _ = tcp.set_nodelay(true);
    let sock_ref = SockRef::from(tcp);
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(3))
        .with_retries(3);
    let _ = sock_ref.set_tcp_keepalive(&keepalive);
    if let Some(sz) = send_buf_limit {
        let _ = sock_ref.set_send_buffer_size(sz);
    }
}

#[derive(Debug, Clone)]
pub struct ArmadaConfig {
    pub device_name: String,
    pub device_type: DeviceType,
    pub capabilities: Vec<String>,
    pub form_factor: Option<FormFactor>,
    pub data_dir: PathBuf,
    pub download_dir: PathBuf,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub enable_udp: bool,
    pub udp_broadcast_interval: Duration,
    pub udp_unicast_targets: Vec<SocketAddr>,
    pub enable_mdns: bool,
    pub enable_netlink: bool,
    pub heartbeat_interval: Duration,
    pub base_backoff: Duration,
    pub max_backoff: Duration,
    pub transfer_idle_timeout: Duration,
    pub discovery_stale_timeout: Duration,
    pub mdns_lost_grace: Duration,
    pub enable_tailscale: bool,
    pub tailscale_probe_interval: Duration,
    pub tailscale_poll_interval: Duration,
    pub lan_upgrade_cooldown: Duration,
    pub message_storage: MessageStorageMode,
    pub markdown_dir: PathBuf,
}

impl ArmadaConfig {
    pub fn with_dirs(device_name: impl Into<String>, data_dir: PathBuf, download_dir: PathBuf) -> Self {
        let markdown_dir = data_dir.join("messages");
        Self {
            device_name: device_name.into(),
            device_type: DeviceType::Linux,
            capabilities: default_capabilities_for_device_type(DeviceType::Linux),
            form_factor: Some(detect_linux_form_factor()),
            data_dir,
            download_dir,
            tcp_port: DEFAULT_TCP_PORT,
            udp_port: DEFAULT_UDP_PORT,
            enable_udp: true,
            udp_broadcast_interval: Duration::from_secs(20),
            udp_unicast_targets: Vec::new(),
            enable_mdns: true,
            enable_netlink: true,
            heartbeat_interval: Duration::from_secs(10),
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            transfer_idle_timeout: Duration::from_secs(20),
            discovery_stale_timeout: Duration::from_secs(75),
            mdns_lost_grace: Duration::from_secs(5),
            enable_tailscale: true,
            tailscale_probe_interval: Duration::from_secs(30),
            tailscale_poll_interval: Duration::from_secs(30),
            lan_upgrade_cooldown: Duration::from_secs(15),
            message_storage: MessageStorageMode::Ephemeral,
            markdown_dir,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalInfo {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_factor: Option<FormFactor>,
    pub tcp_port: u16,
    pub udp_port: Option<u16>,
    pub cert_fingerprint: String,
    pub spki_fingerprint: String,
    pub download_dir: PathBuf,
    #[serde(default)]
    pub tailscale: TailscaleStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPairInfo {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_factor: Option<FormFactor>,
    pub verification_code: String,
    pub cert_fingerprint: String,
    pub incoming: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSnapshot {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_factor: Option<FormFactor>,
    pub paired: bool,
    pub state: ConnectionState,
    pub known_addresses: Vec<SocketAddr>,
    pub discovered_addrs: Vec<SocketAddr>,
    #[serde(default)]
    pub tailscale_address: Option<SocketAddr>,
    #[serde(default)]
    pub active_address: Option<SocketAddr>,
    #[serde(default)]
    pub active_transport: Option<ConnectionTransport>,
    pub cert_fingerprint: Option<String>,
    pub battery: Option<BatteryState>,
    pub pending_pairing: Option<PendingPairInfo>,
}

impl PeerSnapshot {
    pub fn supports_sms(&self) -> bool {
        supports_sms(self.device_type, self.capabilities.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedUrlRecord {
    pub share_id: String,
    pub device_id: String,
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ArmadaEvent {
    DiscoveryFound {
        device_id: String,
        device_name: String,
        device_type: DeviceType,
        addr: SocketAddr,
        source: DiscoverySource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_factor: Option<FormFactor>,
    },
    DiscoveryLost {
        device_id: String,
        source: DiscoverySource,
    },
    PeerStateChanged {
        device_id: String,
        state: ConnectionState,
    },
    PairingRequested {
        device_id: String,
        device_name: String,
        device_type: DeviceType,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_factor: Option<FormFactor>,
        verification_code: String,
        cert_fingerprint: String,
    },
    Paired {
        device_id: String,
        device_name: String,
        device_type: DeviceType,
        cert_fingerprint: String,
    },
    PairingRejected {
        device_id: String,
        reason: Option<String>,
    },
    Unpaired {
        device_id: String,
        reason: Option<String>,
    },
    BatteryUpdated {
        device_id: String,
        battery: BatteryState,
    },
    TransferOffered {
        transfer: TransferSnapshot,
    },
    TransferProgress {
        transfer: TransferSnapshot,
    },
    TransferCompleted {
        transfer: TransferSnapshot,
    },
    TransferCancelled {
        transfer: TransferSnapshot,
    },
    TransferFailed {
        transfer: TransferSnapshot,
    },
    MessageReceived {
        message: MessageRecord,
    },
    MessageSent {
        message: MessageRecord,
    },
    MessagesChanged,
    UrlShared {
        share: SharedUrlRecord,
    },
    UrlSent {
        share: SharedUrlRecord,
    },
    SmsNotificationReceived {
        device_id: String,
        notification: SmsNotificationPayload,
    },
    SmsNotificationDismissed {
        device_id: String,
        dismissed: SmsNotificationDismissedPayload,
    },
    SmsReplyRequested {
        device_id: String,
        request: SmsReplyPayload,
    },
    SmsReplyResult {
        device_id: String,
        result: SmsReplyResultPayload,
    },
    SmsConversationsRequested {
        device_id: String,
        request: SmsConversationsRequestPayload,
    },
    SmsConversationsReceived {
        device_id: String,
        response: SmsConversationsResponsePayload,
    },
    SmsMessagesRequested {
        device_id: String,
        request: SmsMessagesRequestPayload,
    },
    SmsMessagesReceived {
        device_id: String,
        response: SmsMessagesResponsePayload,
    },
    SecurityError {
        device_id: Option<String>,
        addr: Option<SocketAddr>,
        code: String,
        message: String,
    },
    TailscaleStatusChanged {
        status: TailscaleStatus,
    },
    CapabilitiesUpdated {
        device_id: String,
        capabilities: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_factor: Option<FormFactor>,
    },
}

struct ActiveConnHandle {
    conn_id: u64,
    is_outbound: bool,
    remote_listen_addr: SocketAddr,
    transport: ConnectionTransport,
    tls_peer_fp: String,
    supports_capabilities_update: bool,
    outbound_tx: mpsc::Sender<ControlMessage>,
    cancel: CancellationToken,
    probe_deadline_ms: Arc<AtomicI64>,
    probe_notify: Arc<Notify>,
}

struct PeerRuntime {
    device_id: String,
    device_name: String,
    device_type: DeviceType,
    capabilities: Option<Vec<String>>,
    form_factor: Option<FormFactor>,
    state: ConnectionState,
    discovered_addrs: Vec<SocketAddr>,
    tailscale_address: Option<SocketAddr>,
    cert_fingerprint: Option<String>,
    battery: Option<BatteryState>,
    pending_pairing: Option<PendingPairInfo>,
    key_mismatch_blocked: bool,
    active_conn: Option<ActiveConnHandle>,
    reconnect_notify: Arc<Notify>,
    mdns_active: bool,
    last_mdns_seen_ms: i64,
    last_mdns_lost_ms: i64,
    last_udp_seen_ms: i64,
    last_tailscale_seen_ms: i64,
    last_discovery_seen_ms: i64,
    last_lan_upgrade_ms: i64,
}

impl PeerRuntime {
    fn new(device_id: String, device_name: String, device_type: DeviceType) -> Self {
        Self {
            device_id,
            device_name,
            device_type,
            capabilities: None,
            form_factor: None,
            state: ConnectionState::Disconnected,
            discovered_addrs: Vec::new(),
            tailscale_address: None,
            cert_fingerprint: None,
            battery: None,
            pending_pairing: None,
            key_mismatch_blocked: false,
            active_conn: None,
            reconnect_notify: Arc::new(Notify::new()),
            mdns_active: false,
            last_mdns_seen_ms: 0,
            last_mdns_lost_ms: 0,
            last_udp_seen_ms: 0,
            last_tailscale_seen_ms: 0,
            last_discovery_seen_ms: 0,
            last_lan_upgrade_ms: 0,
        }
    }

    fn push_discovered_addr(&mut self, addr: SocketAddr) {
        self.discovered_addrs.retain(|a| *a != addr);
        let mut lan: Vec<SocketAddr> = self
            .discovered_addrs
            .iter()
            .copied()
            .filter(|a| !is_tailscale_ip(a.ip()))
            .collect();
        let mut ts: Vec<SocketAddr> = self
            .discovered_addrs
            .iter()
            .copied()
            .filter(|a| is_tailscale_ip(a.ip()))
            .collect();
        if is_tailscale_ip(addr.ip()) {
            self.tailscale_address = Some(addr);
            ts.insert(0, addr);
        } else {
            lan.insert(0, addr);
        }
        if !ts.is_empty() && lan.len() > 4 {
            lan.truncate(4);
        }
        lan.extend(ts);
        lan.truncate(5);
        self.discovered_addrs = lan;
    }

    fn record_discovery(&mut self, source: DiscoverySource, now: i64) {
        self.last_discovery_seen_ms = now;
        match source {
            DiscoverySource::Mdns => {
                self.mdns_active = true;
                self.last_mdns_seen_ms = now;
                self.last_mdns_lost_ms = 0;
            }
            DiscoverySource::Udp => {
                self.last_udp_seen_ms = now;
            }
            DiscoverySource::Tailscale => {
                self.last_tailscale_seen_ms = now;
            }
        }
    }

    fn record_mdns_lost(&mut self, now: i64) {
        self.mdns_active = false;
        self.last_mdns_lost_ms = now;
    }

    fn is_discovery_fresh(&self, now: i64, stale_timeout_ms: i64, mdns_lost_grace_ms: i64) -> bool {
        let effective_grace_ms = mdns_lost_grace_ms.min(stale_timeout_ms);
        if self.mdns_active {
            return true;
        }
        if self.last_udp_seen_ms > 0 && now.saturating_sub(self.last_udp_seen_ms) < stale_timeout_ms {
            return true;
        }
        if self.last_tailscale_seen_ms > 0
            && now.saturating_sub(self.last_tailscale_seen_ms) < stale_timeout_ms
        {
            return true;
        }
        if self.last_mdns_lost_ms > 0
            && effective_grace_ms > 0
            && now.saturating_sub(self.last_mdns_lost_ms) < effective_grace_ms
        {
            return true;
        }
        false
    }

    fn primary_discovery_source(&self) -> DiscoverySource {
        if self.mdns_active
            || (self.last_mdns_seen_ms > 0
                && self.last_mdns_seen_ms >= self.last_udp_seen_ms
                && self.last_mdns_seen_ms >= self.last_tailscale_seen_ms)
        {
            DiscoverySource::Mdns
        } else if self.last_tailscale_seen_ms > self.last_udp_seen_ms {
            DiscoverySource::Tailscale
        } else {
            DiscoverySource::Udp
        }
    }
}

pub struct ArmadaNode {
    inner: Arc<NodeInner>,
    udp_handle: Option<Arc<UdpDiscoveryHandle>>,
    avahi_handle: Option<AvahiDiscoveryHandle>,
    net_handle: Option<NetworkMonitorHandle>,
}

struct NodeInner {
    config: RwLock<ArmadaConfig>,
    tcp_port: u16,
    udp_port: Option<u16>,
    identity: DeviceIdentity,
    tls_ctx: ArmadaTlsContext,
    store: Arc<dyn PairedDeviceStore>,
    battery_provider: Arc<dyn BatteryProvider>,
    tailscale_provider: Arc<dyn TailscaleProvider>,
    tailscale_snapshot: RwLock<TailscaleSnapshot>,
    tailscale_refresh_notify: Arc<Notify>,
    udp_handle: Option<Arc<UdpDiscoveryHandle>>,
    transfers: Arc<TransferRegistry>,
    messages: Mutex<Box<dyn MessageStore>>,
    peers: RwLock<HashMap<String, PeerRuntime>>,
    reconnect_active: Mutex<HashSet<String>>,
    next_conn_id: AtomicU64,
    events_tx: broadcast::Sender<ArmadaEvent>,
    cancel: CancellationToken,
}

fn compute_tailscale_udp_targets(
    snap: &TailscaleSnapshot,
    paired: &[PairedDeviceRecord],
    configured_udp_port: u16,
    enable_tailscale: bool,
) -> Vec<SocketAddr> {
    if !enable_tailscale {
        return Vec::new();
    }
    let mut targets = snap.effective_probe_targets(DEFAULT_UDP_PORT);
    if snap.available && configured_udp_port != 0 {
        for rec in paired {
            if let Some(ts_addr) = rec.tailscale_address {
                if is_tailscale_ip(ts_addr.ip()) {
                    let probe = SocketAddr::new(ts_addr.ip(), DEFAULT_UDP_PORT);
                    if !targets.contains(&probe) {
                        targets.push(probe);
                    }
                }
            }
        }
    }
    targets
}

impl ArmadaNode {
    pub async fn start(
        config: ArmadaConfig,
        battery_provider: Option<Arc<dyn BatteryProvider>>,
    ) -> Result<Self> {
        Self::start_with_providers(config, battery_provider, None).await
    }

    pub async fn start_with_providers(
        mut config: ArmadaConfig,
        battery_provider: Option<Arc<dyn BatteryProvider>>,
        tailscale_provider: Option<Arc<dyn TailscaleProvider>>,
    ) -> Result<Self> {
        config.capabilities = normalize_capabilities(&config.capabilities);
        config.form_factor = config.form_factor.and_then(FormFactor::normalize);
        let identity = DeviceIdentity::load_or_create(&config.data_dir)?;
        let tls_ctx = ArmadaTlsContext::new(&identity)?;
        let store: Arc<dyn PairedDeviceStore> = Arc::new(FilePairedDeviceStore::open(&config.data_dir)?);
        std::fs::create_dir_all(&config.download_dir)?;
        let swept = crate::transfer::sweep_stale_part_files(&config.download_dir);
        if swept > 0 {
            info!("removed {swept} stale .armada.part file(s) from {}", config.download_dir.display());
        }

        let listener = TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            config.tcp_port,
        )))
        .await?;
        let tcp_port = listener.local_addr()?.port();

        let battery_provider = battery_provider
            .unwrap_or_else(|| Arc::new(StaticBatteryProvider::new(BatteryState::default())));
        let tailscale_provider =
            tailscale_provider.unwrap_or_else(|| Arc::new(SystemTailscaleProvider));
        let (events_tx, _) = broadcast::channel(512);
        let cancel = CancellationToken::new();

        // Populate initial runtime entries from paired device store
        let mut initial_peers = HashMap::new();
        let paired_list = store.list();
        for rec in &paired_list {
            let mut rt = PeerRuntime::new(
                rec.device_id.clone(),
                rec.device_name.clone(),
                rec.device_type,
            );
            rt.capabilities = rec.capabilities.clone().map(normalize_capabilities);
            rt.form_factor = rec.form_factor.and_then(FormFactor::normalize);
            rt.cert_fingerprint = Some(rec.cert_fingerprint.clone());
            rt.tailscale_address = rec.tailscale_address;
            rt.state = ConnectionState::Reconnecting;
            initial_peers.insert(rec.device_id.clone(), rt);
        }

        let initial_ts_snap = if config.enable_tailscale {
            tailscale_provider.query().await
        } else {
            TailscaleSnapshot::default()
        };
        let initial_ts_targets = compute_tailscale_udp_targets(
            &initial_ts_snap,
            &paired_list,
            config.udp_port,
            config.enable_tailscale,
        );

        let (disc_tx, mut disc_rx) = mpsc::channel::<DiscoveryEvent>(128);

        let udp_handle = if config.enable_udp {
            let udp_cfg = UdpDiscoveryConfig {
                device_id: identity.device_id.clone(),
                device_name: config.device_name.clone(),
                device_type: config.device_type,
                tcp_port,
                udp_port: config.udp_port,
                fp_prefix: identity.fp_prefix(),
                capabilities: config.capabilities.clone(),
                form_factor: config.form_factor,
                broadcast_interval: config.udp_broadcast_interval,
                unicast_targets: config.udp_unicast_targets.clone(),
                tailscale_probe_interval: config.tailscale_poll_interval.min(config.tailscale_probe_interval),
            };
            let handle = Arc::new(start_udp_discovery(udp_cfg, disc_tx.clone())?);
            if !initial_ts_targets.is_empty() {
                handle.set_tailscale_targets(initial_ts_targets);
                handle.trigger_tailscale_probe();
            }
            Some(handle)
        } else {
            None
        };

        let actual_udp_port = udp_handle.as_ref().map(|h| h.local_port());

        let avahi_handle = if config.enable_mdns {
            let avahi_cfg = AvahiConfig {
                device_id: identity.device_id.clone(),
                device_name: config.device_name.clone(),
                device_type: config.device_type,
                tcp_port,
                fp_prefix: identity.fp_prefix(),
                capabilities: config.capabilities.clone(),
                form_factor: config.form_factor,
            };
            Some(start_avahi_discovery(avahi_cfg, disc_tx))
        } else {
            None
        };

        let initial_messages =
            open_message_store(config.message_storage, &config.data_dir, &config.markdown_dir, Vec::new())?;
        let tailscale_refresh_notify = Arc::new(Notify::new());

        let inner = Arc::new(NodeInner {
            config: RwLock::new(config.clone()),
            tcp_port,
            udp_port: actual_udp_port,
            identity,
            tls_ctx,
            store,
            battery_provider: battery_provider.clone(),
            tailscale_provider,
            tailscale_snapshot: RwLock::new(initial_ts_snap),
            tailscale_refresh_notify,
            udp_handle: udp_handle.clone(),
            transfers: Arc::new(TransferRegistry::new()),
            messages: Mutex::new(initial_messages),
            peers: RwLock::new(initial_peers),
            reconnect_active: Mutex::new(HashSet::new()),
            next_conn_id: AtomicU64::new(1),
            events_tx,
            cancel: cancel.clone(),
        });

        // TCP Accept loop
        {
            let inner = inner.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = inner.cancel.cancelled() => break,
                        res = listener.accept() => {
                            match res {
                                Ok((tcp, addr)) => {
                                    let inner_conn = inner.clone();
                                    tokio::spawn(async move {
                                        if let Err(e) = inner_conn.handle_inbound_tcp(tcp, addr).await {
                                            debug!("inbound connection from {addr} ended: {e}");
                                        }
                                    });
                                }
                                Err(e) => {
                                    warn!("tcp accept error: {e}");
                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                }
                            }
                        }
                    }
                }
            });
        }

        // Discovery events loop
        {
            let inner = inner.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = inner.cancel.cancelled() => break,
                        Some(evt) = disc_rx.recv() => {
                            inner.handle_discovery_event(evt).await;
                        }
                    }
                }
            });
        }

        // Periodic stale unpaired discovery sweeper
        {
            let inner = inner.clone();
            let positive_window = [config.discovery_stale_timeout, config.mdns_lost_grace]
                .into_iter()
                .filter(|d| !d.is_zero())
                .min()
                .unwrap_or_else(|| Duration::from_secs(5));
            let sweep_interval = (positive_window / 2)
                .clamp(Duration::from_millis(50), Duration::from_secs(5));
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(sweep_interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = inner.cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            inner.sweep_stale_unpaired_peers().await;
                        }
                    }
                }
            });
        }

        // Battery change broadcaster
        {
            let inner = inner.clone();
            let mut bat_rx = battery_provider.subscribe();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = inner.cancel.cancelled() => break,
                        res = bat_rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                            let state = bat_rx.borrow().clone();
                            inner.broadcast_battery_state(state).await;
                        }
                    }
                }
            });
        }

        // Netlink network change watcher
        let net_handle = if config.enable_netlink {
            let (net_tx, mut net_rx) = mpsc::channel::<()>(16);
            let inner_net = inner.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = inner_net.cancel.cancelled() => break,
                        Some(()) = net_rx.recv() => {
                            inner_net.on_network_changed().await;
                        }
                    }
                }
            });
            Some(start_network_monitor(net_tx))
        } else {
            None
        };

        // Tailscale status & peer target monitor
        {
            let inner_ts = inner.clone();
            let poll_interval = config.tailscale_poll_interval.max(Duration::from_millis(200));
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(poll_interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = inner_ts.cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            inner_ts.refresh_tailscale_state().await;
                        }
                        _ = inner_ts.tailscale_refresh_notify.notified() => {
                            inner_ts.refresh_tailscale_state().await;
                        }
                    }
                }
            });
        }

        // Start reconnect loops for all previously paired devices
        for rec in paired_list {
            inner.spawn_reconnect_loop(rec.device_id);
        }

        info!(
            "armada node '{}' ({}) listening on TCP {}",
            config.device_name, inner.identity.device_id, tcp_port
        );

        Ok(Self {
            inner,
            udp_handle,
            avahi_handle,
            net_handle,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ArmadaEvent> {
        self.inner.events_tx.subscribe()
    }

    pub async fn local_info(&self) -> LocalInfo {
        let cfg = self.inner.config.read().await;
        let ts = self.inner.tailscale_snapshot.read().await;
        LocalInfo {
            device_id: self.inner.identity.device_id.clone(),
            device_name: cfg.device_name.clone(),
            device_type: cfg.device_type,
            capabilities: cfg.capabilities.clone(),
            form_factor: cfg.form_factor,
            tcp_port: self.inner.tcp_port,
            udp_port: self.inner.udp_port,
            cert_fingerprint: self.inner.identity.cert_fingerprint.clone(),
            spki_fingerprint: self.inner.identity.spki_fingerprint.clone(),
            download_dir: cfg.download_dir.clone(),
            tailscale: ts.to_status(cfg.enable_tailscale),
        }
    }

    pub async fn tailscale_status(&self) -> TailscaleStatus {
        let enabled = self.inner.config.read().await.enable_tailscale;
        self.inner.tailscale_snapshot.read().await.to_status(enabled)
    }

    pub async fn set_tailscale_enabled(&self, enabled: bool) {
        self.inner.set_tailscale_enabled(enabled).await;
    }

    pub async fn resolve_address(&self, raw: &str) -> Result<SocketAddr> {
        let suffix = self
            .inner
            .tailscale_snapshot
            .read()
            .await
            .magic_dns_suffix
            .clone();
        resolve_connect_target(raw, DEFAULT_TCP_PORT, suffix.as_deref()).await
    }

    pub async fn connect_by_address_str(&self, raw: &str) -> Result<String> {
        let addr = self.resolve_address(raw).await?;
        self.connect_by_address(addr).await
    }

    pub async fn request_pair_by_address_str(&self, raw: &str) -> Result<(String, String)> {
        let addr = self.resolve_address(raw).await?;
        self.request_pair_by_address(addr).await
    }

    pub async fn set_download_dir(&self, dir: PathBuf) -> Result<()> {
        std::fs::create_dir_all(&dir)?;
        self.inner.config.write().await.download_dir = dir;
        Ok(())
    }

    pub async fn set_device_name(&self, name: String) -> Result<()> {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return Err(ArmadaError::InvalidState(
                "device name cannot be empty".into(),
            ));
        }
        self.inner.config.write().await.device_name = trimmed;
        Ok(())
    }

    pub async fn set_capabilities(&self, capabilities: Vec<String>) {
        let normalized = normalize_capabilities(capabilities);
        let form_factor = {
            let mut cfg = self.inner.config.write().await;
            cfg.capabilities = normalized.clone();
            cfg.form_factor.and_then(FormFactor::normalize)
        };
        if let Some(udp) = &self.udp_handle {
            udp.set_capabilities(normalized.clone());
        }
        if let Some(avahi) = &self.avahi_handle {
            avahi.set_capabilities(normalized.clone());
        }
        let targets: Vec<mpsc::Sender<ControlMessage>> = {
            let peers = self.inner.peers.read().await;
            peers
                .values()
                .filter(|p| p.state == ConnectionState::ConnectedAuthenticated)
                .filter_map(|p| {
                    p.active_conn
                        .as_ref()
                        .filter(|c| !c.cancel.is_cancelled() && c.supports_capabilities_update)
                        .map(|c| c.outbound_tx.clone())
                })
                .collect()
        };
        if !targets.is_empty() {
            let msg = ControlMessage::CapabilitiesUpdated(CapabilitiesUpdatedPayload {
                capabilities: normalized,
                form_factor,
            });
            for tx in targets {
                let _ = tx.send(msg.clone()).await;
            }
        }
    }

    pub async fn set_message_storage(
        &self,
        mode: MessageStorageMode,
        markdown_dir: Option<PathBuf>,
    ) -> Result<()> {
        let (data_dir, resolved_md_dir) = {
            let mut cfg = self.inner.config.write().await;
            cfg.message_storage = mode;
            if let Some(dir) = markdown_dir {
                cfg.markdown_dir = dir;
            }
            (cfg.data_dir.clone(), cfg.markdown_dir.clone())
        };
        {
            let mut guard = self.inner.messages.lock().await;
            let carry = if mode == MessageStorageMode::Ephemeral {
                guard.list(None)
            } else {
                Vec::new()
            };
            *guard = open_message_store(mode, &data_dir, &resolved_md_dir, carry)?;
        }
        self.inner.emit(ArmadaEvent::MessagesChanged);
        Ok(())
    }

    pub async fn clear_messages(&self) -> Result<()> {
        self.inner.messages.lock().await.clear()?;
        self.inner.emit(ArmadaEvent::MessagesChanged);
        Ok(())
    }

    pub async fn list_peers(&self) -> Vec<PeerSnapshot> {
        self.inner.list_peers().await
    }

    pub async fn list_transfers(&self) -> Vec<TransferSnapshot> {
        self.inner.transfers.list_snapshots().await
    }

    pub async fn list_pending_pair_requests(&self) -> Vec<PendingPairInfo> {
        self.inner
            .peers
            .read()
            .await
            .values()
            .filter_map(|p| p.pending_pairing.clone())
            .filter(|req| req.incoming)
            .collect()
    }

    pub fn trigger_discovery(&self) {
        self.inner.tailscale_refresh_notify.notify_one();
        if let Some(udp) = &self.udp_handle {
            udp.trigger_probe();
        }
        if let Some(avahi) = &self.avahi_handle {
            let inner = self.inner.clone();
            let refresh_notify = avahi.refresh_notifier();
            tokio::spawn(async move {
                inner.mark_mdns_peers_pending_refresh().await;
                refresh_notify.notify_one();
            });
        }
    }

    pub async fn on_network_changed(&self) {
        self.trigger_discovery();
        self.inner.on_network_changed().await;
    }

    pub async fn connect_by_address(&self, addr: SocketAddr) -> Result<String> {
        self.inner.connect_outbound_and_hello(addr).await
    }

    pub async fn connect_peer(&self, device_id: &str) -> Result<()> {
        self.inner.connect_peer(device_id).await
    }

    pub async fn request_pair(&self, device_id: &str) -> Result<String> {
        self.inner.request_pair(device_id).await
    }

    pub async fn request_pair_by_address(&self, addr: SocketAddr) -> Result<(String, String)> {
        let device_id = self.inner.connect_outbound_and_hello(addr).await?;
        let sas = self.inner.request_pair(&device_id).await?;
        Ok((device_id, sas))
    }

    pub async fn approve_pair(&self, device_id: &str) -> Result<()> {
        self.inner.respond_pair(device_id, true, None).await
    }

    pub async fn reject_pair(&self, device_id: &str, reason: Option<String>) -> Result<()> {
        self.inner.respond_pair(device_id, false, reason).await
    }

    pub async fn unpair_device(&self, device_id: &str) -> Result<()> {
        self.inner.unpair_device(device_id).await
    }

    pub async fn update_local_battery(&self, state: BatteryState) {
        self.inner.broadcast_battery_state(state).await;
    }

    pub async fn send_files(&self, device_id: &str, paths: Vec<PathBuf>) -> Result<TransferSnapshot> {
        self.inner.send_files(device_id, paths).await
    }

    pub async fn cancel_transfer(&self, transfer_id: &str) -> Result<()> {
        self.inner.cancel_transfer(transfer_id, "cancelled_by_user").await
    }

    /// Send a short text snippet to a paired, connected device.
    pub async fn send_message(&self, device_id: &str, text: &str) -> Result<MessageRecord> {
        self.inner.send_message(device_id, text).await
    }

    /// Share an HTTP(S) URL with a paired, connected device.
    pub async fn share_url(
        &self,
        device_id: &str,
        url: &str,
        title: Option<&str>,
    ) -> Result<SharedUrlRecord> {
        self.inner.share_url(device_id, url, title).await
    }

    /// Recent messages (oldest first), optionally filtered to one device.
    pub async fn list_messages(&self, device_id: Option<&str>) -> Vec<MessageRecord> {
        self.inner.messages.lock().await.list(device_id)
    }

    pub async fn send_sms_notification(
        &self,
        device_id: &str,
        payload: SmsNotificationPayload,
    ) -> Result<()> {
        self.inner
            .send_authenticated_control(device_id, ControlMessage::SmsNotification(payload))
            .await
    }

    pub async fn send_sms_notification_dismissed(
        &self,
        device_id: &str,
        payload: SmsNotificationDismissedPayload,
    ) -> Result<()> {
        self.inner
            .send_authenticated_control(device_id, ControlMessage::SmsNotificationDismissed(payload))
            .await
    }

    pub async fn send_sms_reply(&self, device_id: &str, payload: SmsReplyPayload) -> Result<()> {
        validate_sms_reply_text(&payload.body)?;
        self.inner
            .send_authenticated_control(device_id, ControlMessage::SmsReply(payload))
            .await
    }

    pub async fn send_sms_reply_result(
        &self,
        device_id: &str,
        payload: SmsReplyResultPayload,
    ) -> Result<()> {
        self.inner
            .send_authenticated_control(device_id, ControlMessage::SmsReplyResult(payload))
            .await
    }

    pub async fn request_sms_conversations(
        &self,
        device_id: &str,
        limit: u32,
    ) -> Result<String> {
        let request_id = Uuid::new_v4().to_string();
        self.inner
            .send_authenticated_control(
                device_id,
                ControlMessage::SmsConversationsRequest(SmsConversationsRequestPayload {
                    request_id: request_id.clone(),
                    limit,
                }),
            )
            .await?;
        Ok(request_id)
    }

    pub async fn send_sms_conversations_response(
        &self,
        device_id: &str,
        payload: SmsConversationsResponsePayload,
    ) -> Result<()> {
        self.inner
            .send_authenticated_control(device_id, ControlMessage::SmsConversationsResponse(payload))
            .await
    }

    pub async fn request_sms_messages(
        &self,
        device_id: &str,
        thread_key: &str,
        limit: u32,
        before_ts_ms: Option<i64>,
    ) -> Result<String> {
        let request_id = Uuid::new_v4().to_string();
        self.inner
            .send_authenticated_control(
                device_id,
                ControlMessage::SmsMessagesRequest(SmsMessagesRequestPayload {
                    request_id: request_id.clone(),
                    thread_key: thread_key.to_string(),
                    limit,
                    before_ts_ms,
                }),
            )
            .await?;
        Ok(request_id)
    }

    pub async fn send_sms_messages_response(
        &self,
        device_id: &str,
        payload: SmsMessagesResponsePayload,
    ) -> Result<()> {
        self.inner
            .send_authenticated_control(device_id, ControlMessage::SmsMessagesResponse(payload))
            .await
    }

    pub async fn shutdown(&self) {
        self.inner.cancel.cancel();
        if let Some(udp) = &self.udp_handle {
            udp.stop();
        }
        if let Some(avahi) = &self.avahi_handle {
            avahi.stop();
        }
        if let Some(net) = &self.net_handle {
            net.stop();
        }
        let peers = self.inner.peers.read().await;
        for p in peers.values() {
            if let Some(conn) = &p.active_conn {
                conn.cancel.cancel();
            }
        }
    }
}

impl Drop for ArmadaNode {
    fn drop(&mut self) {
        self.inner.cancel.cancel();
        if let Some(udp) = &self.udp_handle {
            udp.stop();
        }
        if let Some(avahi) = &self.avahi_handle {
            avahi.stop();
        }
        if let Some(net) = &self.net_handle {
            net.stop();
        }
    }
}

impl NodeInner {
    fn emit(&self, evt: ArmadaEvent) {
        let _ = self.events_tx.send(evt);
    }

    async fn list_peers(&self) -> Vec<PeerSnapshot> {
        let peers = self.peers.read().await;
        let mut out: Vec<PeerSnapshot> = peers
            .values()
            .map(|p| {
                let rec = self.store.get(&p.device_id);
                let tailscale_address = p
                    .tailscale_address
                    .or_else(|| rec.as_ref().and_then(|r| r.tailscale_address));
                let active_conn = p
                    .active_conn
                    .as_ref()
                    .filter(|c| !c.cancel.is_cancelled());
                PeerSnapshot {
                    device_id: p.device_id.clone(),
                    device_name: p.device_name.clone(),
                    device_type: p.device_type,
                    capabilities: p
                        .capabilities
                        .clone()
                        .or_else(|| rec.as_ref().and_then(|r| r.capabilities.clone())),
                    form_factor: p.form_factor.or_else(|| {
                        rec.as_ref()
                            .and_then(|r| r.form_factor.and_then(FormFactor::normalize))
                    }),
                    paired: rec.is_some(),
                    state: p.state,
                    known_addresses: rec.map(|r| r.known_addresses).unwrap_or_default(),
                    discovered_addrs: p.discovered_addrs.clone(),
                    tailscale_address,
                    active_address: active_conn.map(|c| c.remote_listen_addr),
                    active_transport: active_conn.map(|c| c.transport),
                    cert_fingerprint: p.cert_fingerprint.clone(),
                    battery: p.battery.clone(),
                    pending_pairing: p.pending_pairing.clone(),
                }
            })
            .collect();
        out.sort_by(|a, b| a.device_name.cmp(&b.device_name).then(a.device_id.cmp(&b.device_id)));
        out
    }

    async fn refresh_tailscale_state(self: &Arc<Self>) {
        let (enable_ts, udp_port) = {
            let cfg = self.config.read().await;
            (cfg.enable_tailscale, cfg.udp_port)
        };
        if !enable_ts {
            let prev_status = self.tailscale_snapshot.read().await.to_status(false);
            let prev_available = self.tailscale_snapshot.read().await.available;
            if prev_available {
                *self.tailscale_snapshot.write().await = TailscaleSnapshot::default();
            }
            if let Some(udp) = &self.udp_handle {
                udp.set_tailscale_targets(Vec::new());
            }
            let next_status = TailscaleStatus {
                enabled: false,
                ..Default::default()
            };
            if prev_status != next_status {
                self.emit(ArmadaEvent::TailscaleStatusChanged {
                    status: next_status,
                });
            }
            return;
        }

        let new_snap = self.tailscale_provider.query().await;
        let (prev_snap, prev_status) = {
            let guard = self.tailscale_snapshot.read().await;
            (guard.clone(), guard.to_status(true))
        };
        let new_status = new_snap.to_status(true);

        let paired = self.store.list();
        let targets = compute_tailscale_udp_targets(&new_snap, &paired, udp_port, true);
        let prev_targets = compute_tailscale_udp_targets(&prev_snap, &paired, udp_port, true);

        *self.tailscale_snapshot.write().await = new_snap.clone();
        if let Some(udp) = &self.udp_handle {
            udp.set_tailscale_targets(targets.clone());
        }

        if new_status != prev_status {
            self.emit(ArmadaEvent::TailscaleStatusChanged {
                status: new_status,
            });
        }

        let newly_available = new_snap.available && !prev_snap.available;
        let ip_changed = new_snap.self_ip != prev_snap.self_ip && new_snap.available;
        let targets_changed = targets != prev_targets && !targets.is_empty();
        if newly_available || ip_changed || targets_changed {
            if let Some(udp) = &self.udp_handle {
                udp.trigger_tailscale_probe();
            }
            let mut to_wake = Vec::new();
            {
                let peers = self.peers.read().await;
                for peer in peers.values() {
                    if self.store.is_paired(&peer.device_id)
                        && !peer.key_mismatch_blocked
                        && peer.state != ConnectionState::ConnectedAuthenticated
                    {
                        peer.reconnect_notify.notify_one();
                        to_wake.push(peer.device_id.clone());
                    }
                }
            }
            for id in to_wake {
                self.spawn_reconnect_loop(id);
            }
        }
    }

    async fn set_tailscale_enabled(self: &Arc<Self>, enabled: bool) {
        {
            let mut cfg = self.config.write().await;
            if cfg.enable_tailscale == enabled {
                return;
            }
            cfg.enable_tailscale = enabled;
        }
        if !enabled {
            if let Some(udp) = &self.udp_handle {
                udp.set_tailscale_targets(Vec::new());
            }
            *self.tailscale_snapshot.write().await = TailscaleSnapshot::default();
            {
                let peers = self.peers.read().await;
                for peer in peers.values() {
                    if let Some(conn) = &peer.active_conn {
                        if conn.transport == ConnectionTransport::Tailscale {
                            conn.cancel.cancel();
                        }
                    }
                }
            }
            self.emit(ArmadaEvent::TailscaleStatusChanged {
                status: TailscaleStatus {
                    enabled: false,
                    ..Default::default()
                },
            });
        } else {
            let status = self.tailscale_snapshot.read().await.to_status(true);
            self.emit(ArmadaEvent::TailscaleStatusChanged { status });
            self.refresh_tailscale_state().await;
            self.tailscale_refresh_notify.notify_one();
        }
    }

    fn supersede_endpoint_locked(
        &self,
        peers: &mut HashMap<String, PeerRuntime>,
        owner_id: &str,
        addr: SocketAddr,
    ) -> Vec<(String, DiscoverySource)> {
        let mut candidates = Vec::new();
        for (other_id, other) in peers.iter_mut() {
            if other_id == owner_id {
                continue;
            }
            let before = other.discovered_addrs.len();
            other.discovered_addrs.retain(|a| *a != addr);
            if other.discovered_addrs.len() == before {
                continue;
            }
            let conn_alive = other
                .active_conn
                .as_ref()
                .is_some_and(|c| !c.cancel.is_cancelled());
            if !self.store.is_paired(other_id)
                && !conn_alive
                && other.pending_pairing.is_none()
                && other.discovered_addrs.is_empty()
            {
                candidates.push((other_id.clone(), other.primary_discovery_source()));
            }
        }
        let mut evicted = Vec::with_capacity(candidates.len());
        for (id, src) in candidates {
            peers.remove(&id);
            evicted.push((id, src));
        }
        evicted
    }

    async fn sweep_stale_unpaired_peers(&self) {
        let now = now_ms();
        let (stale_timeout_ms, grace_ms) = {
            let cfg = self.config.read().await;
            (
                cfg.discovery_stale_timeout.as_millis() as i64,
                cfg.mdns_lost_grace.as_millis() as i64,
            )
        };
        let evicted = {
            let mut peers = self.peers.write().await;
            let mut to_remove = Vec::new();
            for (id, p) in peers.iter() {
                let conn_alive = p
                    .active_conn
                    .as_ref()
                    .is_some_and(|c| !c.cancel.is_cancelled());
                if !self.store.is_paired(id)
                    && !conn_alive
                    && p.pending_pairing.is_none()
                    && !p.is_discovery_fresh(now, stale_timeout_ms, grace_ms)
                {
                    to_remove.push((id.clone(), p.primary_discovery_source()));
                }
            }
            for (id, _) in &to_remove {
                peers.remove(id);
            }
            to_remove
        };
        for (device_id, source) in evicted {
            self.emit(ArmadaEvent::DiscoveryLost { device_id, source });
        }
    }

    async fn mark_mdns_peers_pending_refresh(&self) {
        let now = now_ms();
        let mut peers = self.peers.write().await;
        for p in peers.values_mut() {
            if p.mdns_active {
                p.record_mdns_lost(now);
            }
        }
    }

    async fn handle_discovery_event(self: &Arc<Self>, evt: DiscoveryEvent) {
        match evt {
            DiscoveryEvent::Found(dev) => {
                if dev.device_id == self.identity.device_id {
                    return;
                }
                let is_ts_discovery =
                    dev.source == DiscoverySource::Tailscale || is_tailscale_ip(dev.addr.ip());
                let (hb_ms, enable_ts, upgrade_cooldown_ms) = {
                    let cfg = self.config.read().await;
                    (
                        cfg.heartbeat_interval.as_millis() as i64,
                        cfg.enable_tailscale,
                        cfg.lan_upgrade_cooldown.as_millis() as i64,
                    )
                };
                if is_ts_discovery && !enable_ts {
                    return;
                }
                let is_paired = self.store.is_paired(&dev.device_id);
                let has_active_xfer = if is_paired && !is_ts_discovery {
                    self.transfers.has_active_for_peer(&dev.device_id).await
                } else {
                    false
                };
                let now = now_ms();
                let mut should_wake_reconnect = false;
                let mut lan_upgrade_addr: Option<SocketAddr> = None;
                let blocked;
                let evicted;
                {
                    let mut peers = self.peers.write().await;
                    let conflict_conn = peers
                        .iter()
                        .filter(|(other_id, _)| *other_id != &dev.device_id)
                        .find_map(|(_, other)| {
                            other.active_conn.as_ref().filter(|c| {
                                !c.cancel.is_cancelled() && c.remote_listen_addr == dev.addr
                            })
                        });
                    if let Some(conn) = conflict_conn {
                        let probe_window = (hb_ms * 2).min(2500).max(400);
                        let _ = conn.probe_deadline_ms.compare_exchange(
                            0,
                            now + probe_window,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        );
                        conn.probe_notify.notify_one();
                        if !is_paired {
                            return;
                        }
                    }

                    let entry = peers.entry(dev.device_id.clone()).or_insert_with(|| {
                        PeerRuntime::new(
                            dev.device_id.clone(),
                            dev.device_name.clone(),
                            dev.device_type,
                        )
                    });
                    entry.device_name = dev.device_name.clone();
                    entry.device_type = dev.device_type;
                    if entry.state != ConnectionState::ConnectedAuthenticated {
                        if let Some(caps) = dev.capabilities.clone() {
                            entry.capabilities = Some(normalize_capabilities(caps));
                        }
                        if let Some(ff) = dev.form_factor.and_then(FormFactor::normalize) {
                            entry.form_factor = Some(ff);
                        }
                    }
                    entry.push_discovered_addr(dev.addr);
                    entry.record_discovery(dev.source, now);
                    blocked = entry.key_mismatch_blocked;
                    if is_paired && !blocked {
                        if entry.state != ConnectionState::ConnectedAuthenticated {
                            should_wake_reconnect = true;
                            entry.reconnect_notify.notify_one();
                        } else if !is_ts_discovery
                            && !has_active_xfer
                            && entry.active_conn.as_ref().is_some_and(|c| {
                                !c.cancel.is_cancelled()
                                    && c.transport == ConnectionTransport::Tailscale
                            })
                            && now.saturating_sub(entry.last_lan_upgrade_ms) >= upgrade_cooldown_ms
                        {
                            entry.last_lan_upgrade_ms = now;
                            lan_upgrade_addr = Some(dev.addr);
                        }
                    }
                    evicted = self.supersede_endpoint_locked(&mut peers, &dev.device_id, dev.addr);
                }
                if is_paired {
                    let _ = self.store.record_address(&dev.device_id, dev.addr);
                }
                self.emit(ArmadaEvent::DiscoveryFound {
                    device_id: dev.device_id.clone(),
                    device_name: dev.device_name,
                    device_type: dev.device_type,
                    addr: dev.addr,
                    source: dev.source,
                    capabilities: dev.capabilities,
                    form_factor: dev.form_factor,
                });
                for (device_id, source) in evicted {
                    self.emit(ArmadaEvent::DiscoveryLost { device_id, source });
                }
                if should_wake_reconnect && !blocked {
                    self.spawn_reconnect_loop(dev.device_id.clone());
                }
                if let Some(upgrade_addr) = lan_upgrade_addr {
                    let this = self.clone();
                    let peer_id = dev.device_id;
                    tokio::spawn(async move {
                        debug!("attempting Tailscale -> LAN upgrade for {peer_id} at {upgrade_addr}");
                        if let Err(e) = this.connect_outbound_and_hello(upgrade_addr).await {
                            debug!("LAN upgrade attempt for {peer_id} at {upgrade_addr} failed: {e}");
                        }
                    });
                }
            }
            DiscoveryEvent::Lost { device_id, source } => {
                if source == DiscoverySource::Mdns {
                    let now = now_ms();
                    let (stale_timeout_ms, grace_ms) = {
                        let cfg = self.config.read().await;
                        (
                            cfg.discovery_stale_timeout.as_millis() as i64,
                            cfg.mdns_lost_grace.as_millis() as i64,
                        )
                    };
                    let is_paired = self.store.is_paired(&device_id);
                    let mut peers = self.peers.write().await;
                    let mut remove = false;
                    if let Some(entry) = peers.get_mut(&device_id) {
                        entry.record_mdns_lost(now);
                        let conn_alive = entry
                            .active_conn
                            .as_ref()
                            .is_some_and(|c| !c.cancel.is_cancelled());
                        if !is_paired
                            && !conn_alive
                            && entry.pending_pairing.is_none()
                            && !entry.is_discovery_fresh(now, stale_timeout_ms, grace_ms)
                        {
                            remove = true;
                        }
                    }
                    if remove {
                        peers.remove(&device_id);
                    }
                }
                self.emit(ArmadaEvent::DiscoveryLost { device_id, source });
            }
        }
    }

    async fn on_network_changed(self: &Arc<Self>) {
        info!("handling network change: probing active connections and waking reconnect loops");
        let hb_ms = self.config.read().await.heartbeat_interval.as_millis() as i64;
        let probe_window = (hb_ms * 2).min(2500).max(400);
        let now = now_ms();

        let mut paired_to_wake = Vec::new();
        {
            let peers = self.peers.read().await;
            for peer in peers.values() {
                if let Some(conn) = &peer.active_conn {
                    let cur = conn.probe_deadline_ms.load(Ordering::Relaxed);
                    if cur == 0 {
                        conn.probe_deadline_ms.store(now + probe_window, Ordering::Relaxed);
                    }
                    conn.probe_notify.notify_one();
                } else if self.store.is_paired(&peer.device_id) && !peer.key_mismatch_blocked {
                    peer.reconnect_notify.notify_one();
                    paired_to_wake.push(peer.device_id.clone());
                }
            }
        }
        for id in paired_to_wake {
            self.spawn_reconnect_loop(id);
        }
    }

    async fn connect_peer(self: &Arc<Self>, device_id: &str) -> Result<()> {
        let enable_ts = self.config.read().await.enable_tailscale;
        let rec = self.store.get(device_id);
        let known = rec
            .as_ref()
            .map(|r| r.known_addresses.clone())
            .unwrap_or_default();
        let stored_ts = rec.as_ref().and_then(|r| r.tailscale_address);
        let (discovered, runtime_ts) = {
            let peers = self.peers.read().await;
            peers
                .get(device_id)
                .map(|p| (p.discovered_addrs.clone(), p.tailscale_address))
                .unwrap_or_default()
        };
        let candidates = sort_candidate_addresses(
            &discovered,
            &known,
            runtime_ts.or(stored_ts),
            enable_ts,
        );
        if candidates.is_empty() {
            return Err(ArmadaError::DeviceNotFound(format!(
                "no known or discovered addresses for {device_id}"
            )));
        }
        let mut last_err = None;
        for addr in candidates {
            match self.connect_outbound_and_hello(addr).await {
                Ok(_) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or_else(|| ArmadaError::NotConnected(device_id.into())))
    }

    async fn handle_inbound_tcp(self: Arc<Self>, tcp: TcpStream, peer_addr: SocketAddr) -> Result<()> {
        configure_tcp_socket(&tcp, None);
        let mut tls_stream = tokio::time::timeout(
            Duration::from_secs(5),
            self.tls_ctx.acceptor.accept(tcp),
        )
        .await
        .map_err(|_| ArmadaError::Tls("TLS accept timed out".into()))?
        .map_err(|e| ArmadaError::Tls(format!("TLS accept failed: {e}")))?;

        let (_, server_conn) = tls_stream.get_ref();
        let tls_peer_fp = peer_cert_fingerprint(server_conn.peer_certificates())?;

        let mut kind_byte = [0u8; 1];
        tokio::time::timeout(Duration::from_secs(5), tls_stream.read_exact(&mut kind_byte))
            .await
            .map_err(|_| ArmadaError::Protocol("stream preamble timed out".into()))??;

        match kind_byte[0] {
            STREAM_CONTROL => {
                let (reader, writer) = tokio::io::split(tls_stream);
                self.run_control_connection(reader, writer, peer_addr, tls_peer_fp, false, None)
                    .await
            }
            STREAM_DATA => self.handle_inbound_data_stream(tls_stream, tls_peer_fp).await,
            other => Err(ArmadaError::Protocol(format!(
                "unknown stream preamble byte: 0x{other:02x}"
            ))),
        }
    }

    async fn connect_outbound_and_hello(self: &Arc<Self>, addr: SocketAddr) -> Result<String> {
        let tcp = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr))
            .await
            .map_err(|_| ArmadaError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timeout")))??;
        configure_tcp_socket(&tcp, None);

        let mut tls_stream = tokio::time::timeout(
            Duration::from_secs(4),
            self.tls_ctx
                .connector
                .connect(ArmadaTlsContext::dummy_server_name(), tcp),
        )
        .await
        .map_err(|_| ArmadaError::Tls("TLS connect timed out".into()))?
        .map_err(|e| ArmadaError::Tls(format!("TLS connect failed: {e}")))?;

        let (_, client_conn) = tls_stream.get_ref();
        let tls_peer_fp = peer_cert_fingerprint(client_conn.peer_certificates())?;

        tls_stream.write_all(&[STREAM_CONTROL]).await?;
        tls_stream.flush().await?;

        let (tx_ready, rx_ready) = tokio::sync::oneshot::channel::<Result<String>>();
        let (reader, writer) = tokio::io::split(tls_stream);
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(e) = this
                .run_control_connection(reader, writer, addr, tls_peer_fp, true, Some(tx_ready))
                .await
            {
                debug!("outbound control connection to {addr} ended: {e}");
            }
        });

        rx_ready
            .await
            .map_err(|_| ArmadaError::NotConnected(format!("control handshake dropped for {addr}")))?
    }

    async fn run_control_connection<R, W>(
        self: Arc<Self>,
        mut reader: R,
        mut writer: W,
        peer_socket_addr: SocketAddr,
        tls_peer_fp: String,
        is_outbound: bool,
        mut ready_tx: Option<tokio::sync::oneshot::Sender<Result<String>>>,
    ) -> Result<()>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (local_cfg, ts_snap) = {
            let cfg = self.config.read().await.clone();
            let ts = self.tailscale_snapshot.read().await.clone();
            (cfg, ts)
        };
        let local_ts_ip = if local_cfg.enable_tailscale {
            ts_snap.self_ip.map(|ip| ip.to_string())
        } else {
            None
        };
        let hello = ControlMessage::Hello(HelloPayload {
            device_id: self.identity.device_id.clone(),
            device_name: local_cfg.device_name.clone(),
            device_type: local_cfg.device_type,
            protocol_version: PROTOCOL_VERSION,
            tcp_port: self.tcp_port,
            cert_fingerprint: self.identity.cert_fingerprint.clone(),
            tailscale_ip: local_ts_ip,
            capabilities: Some(normalize_capabilities(&local_cfg.capabilities)),
            form_factor: local_cfg.form_factor.and_then(FormFactor::normalize),
        });
        write_control_message(&mut writer, &hello).await?;

        let first = tokio::time::timeout(Duration::from_secs(5), read_control_message(&mut reader))
            .await
            .map_err(|_| ArmadaError::Protocol("hello timeout".into()))??;

        let remote_hello = match first {
            ControlMessage::Hello(h) => h,
            other => {
                let err = ArmadaError::Protocol(format!(
                    "expected hello as first frame, got {}",
                    other.msg_type()
                ));
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(ArmadaError::Protocol(err.to_string())));
                }
                return Err(err);
            }
        };

        if remote_hello.protocol_version != PROTOCOL_VERSION {
            let err = ArmadaError::Protocol(format!(
                "protocol version mismatch: {}",
                remote_hello.protocol_version
            ));
            let _ = write_control_message(
                &mut writer,
                &ControlMessage::Error(ErrorPayload {
                    code: "PROTOCOL_ERROR".into(),
                    message: err.to_string(),
                }),
            )
            .await;
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err(ArmadaError::Protocol(err.to_string())));
            }
            return Err(err);
        }

        if remote_hello.device_id == self.identity.device_id {
            let err = ArmadaError::Protocol("cannot connect to self".into());
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err(ArmadaError::Protocol(err.to_string())));
            }
            return Err(err);
        }

        if !remote_hello
            .cert_fingerprint
            .eq_ignore_ascii_case(&tls_peer_fp)
        {
            let msg = "hello cert_fingerprint does not match TLS leaf certificate";
            let _ = write_control_message(
                &mut writer,
                &ControlMessage::Error(ErrorPayload {
                    code: "KEY_MISMATCH".into(),
                    message: msg.into(),
                }),
            )
            .await;
            self.emit(ArmadaEvent::SecurityError {
                device_id: Some(remote_hello.device_id.clone()),
                addr: Some(peer_socket_addr),
                code: "KEY_MISMATCH".into(),
                message: msg.into(),
            });
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err(ArmadaError::Security {
                    code: "KEY_MISMATCH".into(),
                    message: msg.into(),
                }));
            }
            return Err(ArmadaError::Security {
                code: "KEY_MISMATCH".into(),
                message: msg.into(),
            });
        }

        let peer_id = remote_hello.device_id.clone();
        let remote_caps = remote_hello
            .capabilities
            .clone()
            .map(normalize_capabilities);
        let remote_form = remote_hello.form_factor.and_then(FormFactor::normalize);
        let supports_capabilities_update = remote_caps.is_some();
        let remote_listen_addr = SocketAddr::new(peer_socket_addr.ip(), remote_hello.tcp_port);
        let conn_transport = ConnectionTransport::from_ip(peer_socket_addr.ip());
        let hello_ts_addr = remote_hello
            .tailscale_ip
            .as_deref()
            .and_then(|s| s.trim().parse::<std::net::IpAddr>().ok())
            .filter(|ip| is_tailscale_ip(*ip))
            .map(|ip| SocketAddr::new(ip, remote_hello.tcp_port));
        let inferred_ts_addr = if is_tailscale_ip(remote_listen_addr.ip()) {
            Some(remote_listen_addr)
        } else {
            hello_ts_addr
        };

        // Key-mismatch check against persistent paired device store
        let paired_rec = self.store.get(&peer_id);
        let is_paired = if let Some(rec) = &paired_rec {
            if !rec.cert_fingerprint.eq_ignore_ascii_case(&tls_peer_fp) {
                let msg = format!(
                    "certificate fingerprint mismatch for paired device {peer_id}: expected {}, got {tls_peer_fp}",
                    rec.cert_fingerprint
                );
                let _ = write_control_message(
                    &mut writer,
                    &ControlMessage::Error(ErrorPayload {
                        code: "KEY_MISMATCH".into(),
                        message: msg.clone(),
                    }),
                )
                .await;
                {
                    let mut peers = self.peers.write().await;
                    let entry = peers.entry(peer_id.clone()).or_insert_with(|| {
                        PeerRuntime::new(
                            peer_id.clone(),
                            remote_hello.device_name.clone(),
                            remote_hello.device_type,
                        )
                    });
                    entry.key_mismatch_blocked = true;
                    entry.state = ConnectionState::Disconnected;
                }
                self.emit(ArmadaEvent::SecurityError {
                    device_id: Some(peer_id.clone()),
                    addr: Some(peer_socket_addr),
                    code: "KEY_MISMATCH".into(),
                    message: msg.clone(),
                });
                self.emit(ArmadaEvent::PeerStateChanged {
                    device_id: peer_id,
                    state: ConnectionState::Disconnected,
                });
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(ArmadaError::Security {
                        code: "KEY_MISMATCH".into(),
                        message: msg.clone(),
                    }));
                }
                return Err(ArmadaError::Security {
                    code: "KEY_MISMATCH".into(),
                    message: msg,
                });
            }
            true
        } else {
            false
        };

        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<ControlMessage>(128);
        let conn_cancel = CancellationToken::new();
        let last_activity_ms = Arc::new(AtomicI64::new(now_ms()));
        let probe_deadline_ms = Arc::new(AtomicI64::new(0));
        let probe_notify = Arc::new(Notify::new());

        // Tie-breaker and peer runtime registration
        let mut keep_this_conn = true;
        let new_state = if is_paired {
            ConnectionState::ConnectedAuthenticated
        } else {
            ConnectionState::ConnectedUnpaired
        };

        let evicted = {
            let mut peers = self.peers.write().await;
            let superseded = {
                let entry = peers.entry(peer_id.clone()).or_insert_with(|| {
                    PeerRuntime::new(
                        peer_id.clone(),
                        remote_hello.device_name.clone(),
                        remote_hello.device_type,
                    )
                });
                entry.device_name = remote_hello.device_name.clone();
                entry.device_type = remote_hello.device_type;
                if let Some(caps) = &remote_caps {
                    entry.capabilities = Some(caps.clone());
                }
                if let Some(ff) = remote_form {
                    entry.form_factor = Some(ff);
                }
                entry.cert_fingerprint = Some(tls_peer_fp.clone());
                entry.key_mismatch_blocked = false;
                entry.push_discovered_addr(remote_listen_addr);
                if let Some(ts_addr) = inferred_ts_addr {
                    entry.tailscale_address = Some(ts_addr);
                    if ts_addr != remote_listen_addr {
                        entry.push_discovered_addr(ts_addr);
                    }
                }

                if let Some(existing) = &entry.active_conn {
                    if !existing.cancel.is_cancelled() {
                        match (existing.transport, conn_transport) {
                            (ConnectionTransport::Tailscale, ConnectionTransport::Lan) => {
                                // LAN always supersedes an active Tailscale connection.
                                existing.cancel.cancel();
                            }
                            (ConnectionTransport::Lan, ConnectionTransport::Tailscale) => {
                                if existing.probe_deadline_ms.load(Ordering::Relaxed) > 0 {
                                    // Existing LAN socket is already suspected stale.
                                    existing.cancel.cancel();
                                } else {
                                    keep_this_conn = false;
                                    let probe_window = (local_cfg.heartbeat_interval.as_millis() as i64 * 2)
                                        .min(2500)
                                        .max(400);
                                    let _ = existing.probe_deadline_ms.compare_exchange(
                                        0,
                                        now_ms() + probe_window,
                                        Ordering::Relaxed,
                                        Ordering::Relaxed,
                                    );
                                    existing.probe_notify.notify_one();
                                }
                            }
                            _ => {
                                if existing.is_outbound != is_outbound {
                                    // Smaller device_id keeps outbound; larger device_id keeps inbound.
                                    let prefer_outbound = self.identity.device_id < peer_id;
                                    if is_outbound != prefer_outbound {
                                        keep_this_conn = false;
                                    } else {
                                        existing.cancel.cancel();
                                    }
                                } else {
                                    // Same direction (reconnect race): replace older with newer.
                                    existing.cancel.cancel();
                                }
                            }
                        }
                    }
                }

                if keep_this_conn {
                    entry.state = new_state;
                    entry.active_conn = Some(ActiveConnHandle {
                        conn_id,
                        is_outbound,
                        remote_listen_addr,
                        transport: conn_transport,
                        tls_peer_fp: tls_peer_fp.clone(),
                        supports_capabilities_update,
                        outbound_tx: outbound_tx.clone(),
                        cancel: conn_cancel.clone(),
                        probe_deadline_ms: probe_deadline_ms.clone(),
                        probe_notify: probe_notify.clone(),
                    });
                }
                self.supersede_endpoint_locked(&mut peers, &peer_id, remote_listen_addr)
            };
            superseded
        };

        for (ev_id, ev_src) in evicted {
            self.emit(ArmadaEvent::DiscoveryLost {
                device_id: ev_id,
                source: ev_src,
            });
        }

        if is_paired {
            if let Some(ts_addr) = inferred_ts_addr {
                if ts_addr != remote_listen_addr || !keep_this_conn {
                    let _ = self.store.record_tailscale_address(&peer_id, ts_addr);
                }
            }
        }

        if !keep_this_conn {
            debug!("connection tie-breaker yielded connection {conn_id} ({conn_transport:?}) for {peer_id}");
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Ok(peer_id));
            }
            return Ok(());
        }

        if is_paired {
            let _ = self.store.record_address(&peer_id, remote_listen_addr);
            let _ = self.store.record_metadata(
                &peer_id,
                Some(&remote_hello.device_name),
                remote_caps,
                remote_form,
            );
        }

        self.emit(ArmadaEvent::PeerStateChanged {
            device_id: peer_id.clone(),
            state: new_state,
        });

        if is_paired {
            let bat = self.battery_provider.current();
            let _ = outbound_tx
                .send(ControlMessage::BatteryStatus(BatteryStatusPayload {
                    level: bat.level,
                    is_charging: bat.is_charging,
                    is_present: bat.is_present,
                }))
                .await;
        }

        if let Some(tx) = ready_tx.take() {
            let _ = tx.send(Ok(peer_id.clone()));
        }

        // Writer + heartbeat loop
        let hb_interval = local_cfg.heartbeat_interval;
        let writer_cancel = conn_cancel.clone();
        let node_cancel = self.cancel.clone();
        let writer_activity = last_activity_ms.clone();
        let writer_probe_deadline = probe_deadline_ms.clone();
        let writer_probe_notify = probe_notify.clone();
        let peer_id_w = peer_id.clone();

        tokio::spawn(async move {
            let mut seq: u64 = 1;
            let mut ticker = tokio::time::interval(hb_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;

            // Tick check interval for probe deadline (short when probing, else matches hb)
            let mut probe_check = tokio::time::interval(Duration::from_millis(200));
            probe_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    _ = node_cancel.cancelled() => break,
                    _ = writer_cancel.cancelled() => break,
                    Some(msg) = outbound_rx.recv() => {
                        if let Err(e) = write_control_message(&mut writer, &msg).await {
                            debug!("control write error to {peer_id_w}: {e}");
                            writer_cancel.cancel();
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        let now = now_ms();
                        let last = writer_activity.load(Ordering::Relaxed);
                        let stale_limit = (hb_interval.as_millis() as i64).saturating_mul(3).max(600);
                        if now - last > stale_limit {
                            warn!("closing stale connection to {peer_id_w} after {}ms inactivity", now - last);
                            writer_cancel.cancel();
                            break;
                        }
                        let ping = ControlMessage::Ping(PingPayload { seq, sent_at_ms: now });
                        seq += 1;
                        if let Err(e) = write_control_message(&mut writer, &ping).await {
                            debug!("ping write error to {peer_id_w}: {e}");
                            writer_cancel.cancel();
                            break;
                        }
                    }
                    _ = writer_probe_notify.notified() => {
                        let ping = ControlMessage::Ping(PingPayload { seq, sent_at_ms: now_ms() });
                        seq += 1;
                        if let Err(e) = write_control_message(&mut writer, &ping).await {
                            debug!("probe ping write error to {peer_id_w}: {e}");
                            writer_cancel.cancel();
                            break;
                        }
                    }
                    _ = probe_check.tick() => {
                        let deadline = writer_probe_deadline.load(Ordering::Relaxed);
                        if deadline > 0 && now_ms() > deadline {
                            warn!("probe deadline exceeded for {peer_id_w}; closing stale socket");
                            writer_cancel.cancel();
                            break;
                        }
                    }
                }
            }
        });

        // Reader loop
        loop {
            let msg = tokio::select! {
                _ = self.cancel.cancelled() => break,
                _ = conn_cancel.cancelled() => break,
                res = read_control_message(&mut reader) => {
                    match res {
                        Ok(m) => m,
                        Err(e) => {
                            debug!("control read ended for {peer_id}: {e}");
                            break;
                        }
                    }
                }
            };

            last_activity_ms.store(now_ms(), Ordering::Relaxed);
            probe_deadline_ms.store(0, Ordering::Relaxed);

            let currently_paired = self.store.is_paired(&peer_id);
            if msg.requires_authentication() && !currently_paired {
                warn!("rejected unauthenticated {} from {peer_id}", msg.msg_type());
                let _ = outbound_tx
                    .send(ControlMessage::Error(ErrorPayload {
                        code: "UNAUTHENTICATED".into(),
                        message: format!("message '{}' requires pairing", msg.msg_type()),
                    }))
                    .await;
                continue;
            }

            if !self
                .handle_control_message(&peer_id, &tls_peer_fp, remote_listen_addr, msg, &outbound_tx)
                .await
            {
                break;
            }
        }

        conn_cancel.cancel();

        // Cleanup runtime slot if still ours
        let mut start_reconnect = false;
        let now = now_ms();
        let (stale_timeout_ms, grace_ms) = {
            let cfg = self.config.read().await;
            (
                cfg.discovery_stale_timeout.as_millis() as i64,
                cfg.mdns_lost_grace.as_millis() as i64,
            )
        };
        let still_paired = self.store.is_paired(&peer_id);
        {
            let mut peers = self.peers.write().await;
            let mut remove = false;
            if let Some(entry) = peers.get_mut(&peer_id) {
                if entry.active_conn.as_ref().map(|c| c.conn_id) == Some(conn_id) {
                    entry.active_conn = None;
                    if still_paired && !entry.key_mismatch_blocked && !self.cancel.is_cancelled() {
                        entry.state = ConnectionState::Reconnecting;
                        start_reconnect = true;
                        self.emit(ArmadaEvent::PeerStateChanged {
                            device_id: peer_id.clone(),
                            state: ConnectionState::Reconnecting,
                        });
                    } else {
                        entry.state = ConnectionState::Disconnected;
                        entry.pending_pairing = None;
                        if !still_paired && !entry.is_discovery_fresh(now, stale_timeout_ms, grace_ms) {
                            remove = true;
                        }
                        self.emit(ArmadaEvent::PeerStateChanged {
                            device_id: peer_id.clone(),
                            state: ConnectionState::Disconnected,
                        });
                    }
                }
            }
            if remove {
                peers.remove(&peer_id);
            }
        }

        if start_reconnect {
            self.spawn_reconnect_loop(peer_id);
        }

        Ok(())
    }

    async fn handle_control_message(
        self: &Arc<Self>,
        peer_id: &str,
        tls_peer_fp: &str,
        remote_listen_addr: SocketAddr,
        msg: ControlMessage,
        outbound_tx: &mpsc::Sender<ControlMessage>,
    ) -> bool {
        match msg {
            ControlMessage::Hello(_) => {
                trace!("ignoring duplicate hello from {peer_id}");
            }
            ControlMessage::Ping(p) => {
                let _ = outbound_tx
                    .send(ControlMessage::Pong(PongPayload {
                        seq: p.seq,
                        echo_sent_at_ms: p.sent_at_ms,
                    }))
                    .await;
            }
            ControlMessage::Pong(_) => {}
            ControlMessage::PairRequest(req) => {
                if req.device_id != peer_id || !req.cert_fingerprint.eq_ignore_ascii_case(tls_peer_fp) {
                    let _ = outbound_tx
                        .send(ControlMessage::Error(ErrorPayload {
                            code: "KEY_MISMATCH".into(),
                            message: "pair_request identity mismatch".into(),
                        }))
                        .await;
                    return false;
                }
                let expected_sas = compute_sas(&self.identity.cert_fingerprint, tls_peer_fp);
                if req.verification_code != expected_sas {
                    let _ = outbound_tx
                        .send(ControlMessage::Error(ErrorPayload {
                            code: "PROTOCOL_ERROR".into(),
                            message: "verification_code mismatch".into(),
                        }))
                        .await;
                    return true;
                }
                if self.store.is_paired(peer_id) {
                    let _ = outbound_tx
                        .send(ControlMessage::PairResponse(PairResponsePayload {
                            accepted: true,
                            reason: None,
                        }))
                        .await;
                    return true;
                }
                let p_form = {
                    let mut peers = self.peers.write().await;
                    peers.get_mut(peer_id).and_then(|entry| {
                        let ff = entry.form_factor;
                        entry.pending_pairing = Some(PendingPairInfo {
                            device_id: peer_id.to_string(),
                            device_name: req.device_name.clone(),
                            device_type: req.device_type,
                            form_factor: ff,
                            verification_code: expected_sas.clone(),
                            cert_fingerprint: tls_peer_fp.to_string(),
                            incoming: true,
                        });
                        ff
                    })
                };
                self.emit(ArmadaEvent::PairingRequested {
                    device_id: peer_id.to_string(),
                    device_name: req.device_name,
                    device_type: req.device_type,
                    form_factor: p_form,
                    verification_code: expected_sas,
                    cert_fingerprint: tls_peer_fp.to_string(),
                });
            }
            ControlMessage::PairResponse(resp) => {
                if resp.accepted {
                    let (dev_name, dev_type, ts_addr, dev_caps, dev_form) = {
                        let mut peers = self.peers.write().await;
                        let Some(entry) = peers.get_mut(peer_id) else {
                            return true;
                        };
                        entry.pending_pairing = None;
                        entry.state = ConnectionState::ConnectedAuthenticated;
                        (
                            entry.device_name.clone(),
                            entry.device_type,
                            entry.tailscale_address,
                            entry.capabilities.clone(),
                            entry.form_factor,
                        )
                    };
                    let mut rec = PairedDeviceRecord {
                        device_id: peer_id.to_string(),
                        device_name: dev_name.clone(),
                        device_type: dev_type,
                        cert_fingerprint: tls_peer_fp.to_string(),
                        cert_pem: None,
                        known_addresses: vec![remote_listen_addr],
                        tailscale_address: ts_addr,
                        paired_at_ms: now_ms(),
                        last_seen_ms: Some(now_ms()),
                        capabilities: dev_caps,
                        form_factor: dev_form,
                    };
                    rec.record_address(remote_listen_addr);
                    if let Err(e) = self.store.upsert(rec) {
                        warn!("failed to persist paired device {peer_id}: {e}");
                    }
                    self.emit(ArmadaEvent::Paired {
                        device_id: peer_id.to_string(),
                        device_name: dev_name,
                        device_type: dev_type,
                        cert_fingerprint: tls_peer_fp.to_string(),
                    });
                    self.emit(ArmadaEvent::PeerStateChanged {
                        device_id: peer_id.to_string(),
                        state: ConnectionState::ConnectedAuthenticated,
                    });
                    let bat = self.battery_provider.current();
                    let _ = outbound_tx
                        .send(ControlMessage::BatteryStatus(BatteryStatusPayload {
                            level: bat.level,
                            is_charging: bat.is_charging,
                            is_present: bat.is_present,
                        }))
                        .await;
                } else {
                    if let Some(entry) = self.peers.write().await.get_mut(peer_id) {
                        entry.pending_pairing = None;
                    }
                    self.emit(ArmadaEvent::PairingRejected {
                        device_id: peer_id.to_string(),
                        reason: resp.reason,
                    });
                }
            }
            ControlMessage::Unpair(u) => {
                let _ = self.store.remove(peer_id);
                let now = now_ms();
                let (stale_timeout_ms, grace_ms) = {
                    let cfg = self.config.read().await;
                    (
                        cfg.discovery_stale_timeout.as_millis() as i64,
                        cfg.mdns_lost_grace.as_millis() as i64,
                    )
                };
                let mut removed_from_peers = false;
                {
                    let mut peers = self.peers.write().await;
                    if let Some(entry) = peers.get_mut(peer_id) {
                        entry.battery = None;
                        entry.pending_pairing = None;
                        entry.state = ConnectionState::Disconnected;
                    }
                    if peers
                        .get(peer_id)
                        .is_some_and(|e| !e.is_discovery_fresh(now, stale_timeout_ms, grace_ms))
                    {
                        if let Some(mut entry) = peers.remove(peer_id) {
                            entry.active_conn = None;
                        }
                        removed_from_peers = true;
                    }
                }
                self.emit(ArmadaEvent::Unpaired {
                    device_id: peer_id.to_string(),
                    reason: u.reason,
                });
                if removed_from_peers {
                    self.emit(ArmadaEvent::PeerStateChanged {
                        device_id: peer_id.to_string(),
                        state: ConnectionState::Disconnected,
                    });
                }
                return false;
            }
            ControlMessage::BatteryStatus(b) => {
                let state = BatteryState {
                    level: b.level,
                    is_charging: b.is_charging,
                    is_present: b.is_present,
                };
                if let Some(entry) = self.peers.write().await.get_mut(peer_id) {
                    entry.battery = Some(state.clone());
                }
                self.emit(ArmadaEvent::BatteryUpdated {
                    device_id: peer_id.to_string(),
                    battery: state,
                });
            }
            ControlMessage::TextMessage(m) => {
                if let Err(e) = validate_message_text(&m.text) {
                    warn!("dropping invalid text_message from {peer_id}: {e}");
                    return true;
                }
                let peer_name = self
                    .peers
                    .read()
                    .await
                    .get(peer_id)
                    .map(|p| p.device_name.clone());
                let record = MessageRecord {
                    id: m.message_id,
                    device_id: peer_id.to_string(),
                    direction: MessageDirection::Incoming,
                    text: m.text,
                    timestamp_ms: now_ms(),
                };
                if let Err(e) = self
                    .messages
                    .lock()
                    .await
                    .append(record.clone(), peer_name.as_deref())
                {
                    warn!("failed to persist incoming message: {e}");
                }
                self.emit(ArmadaEvent::MessageReceived { message: record });
            }
            ControlMessage::ShareUrl(s) => {
                let normalized_url = match validate_share_url(&s.url) {
                    Ok(u) => u,
                    Err(e) => {
                        warn!("dropping invalid share_url from {peer_id}: {e}");
                        return true;
                    }
                };
                let record = SharedUrlRecord {
                    share_id: s.share_id,
                    device_id: peer_id.to_string(),
                    url: normalized_url,
                    title: normalize_share_title(s.title.as_deref()),
                    timestamp_ms: now_ms(),
                };
                self.emit(ArmadaEvent::UrlShared { share: record });
            }
            ControlMessage::CapabilitiesUpdated(payload) => {
                let norm_caps = normalize_capabilities(payload.capabilities);
                let norm_form = payload.form_factor.and_then(FormFactor::normalize);
                {
                    let mut peers = self.peers.write().await;
                    if let Some(entry) = peers.get_mut(peer_id) {
                        entry.capabilities = Some(norm_caps.clone());
                        if let Some(ff) = norm_form {
                            entry.form_factor = Some(ff);
                        }
                    }
                }
                if self.store.is_paired(peer_id) {
                    if let Err(e) = self.store.record_metadata(
                        peer_id,
                        None,
                        Some(norm_caps.clone()),
                        norm_form,
                    ) {
                        warn!("failed to persist metadata for {peer_id}: {e}");
                    }
                }
                self.emit(ArmadaEvent::CapabilitiesUpdated {
                    device_id: peer_id.to_string(),
                    capabilities: norm_caps,
                    form_factor: norm_form,
                });
            }
            ControlMessage::SmsNotification(notification) => {
                self.emit(ArmadaEvent::SmsNotificationReceived {
                    device_id: peer_id.to_string(),
                    notification,
                });
            }
            ControlMessage::SmsNotificationDismissed(dismissed) => {
                self.emit(ArmadaEvent::SmsNotificationDismissed {
                    device_id: peer_id.to_string(),
                    dismissed,
                });
            }
            ControlMessage::SmsReply(request) => {
                if let Err(e) = validate_sms_reply_text(&request.body) {
                    warn!("dropping invalid sms_reply from {peer_id}: {e}");
                    let _ = outbound_tx
                        .send(ControlMessage::SmsReplyResult(SmsReplyResultPayload {
                            request_id: request.request_id,
                            thread_key: request.thread_key,
                            ok: false,
                            error: Some(e.to_string()),
                            transport: None,
                            message: None,
                        }))
                        .await;
                    return true;
                }
                self.emit(ArmadaEvent::SmsReplyRequested {
                    device_id: peer_id.to_string(),
                    request,
                });
            }
            ControlMessage::SmsReplyResult(result) => {
                self.emit(ArmadaEvent::SmsReplyResult {
                    device_id: peer_id.to_string(),
                    result,
                });
            }
            ControlMessage::SmsConversationsRequest(request) => {
                self.emit(ArmadaEvent::SmsConversationsRequested {
                    device_id: peer_id.to_string(),
                    request,
                });
            }
            ControlMessage::SmsConversationsResponse(response) => {
                self.emit(ArmadaEvent::SmsConversationsReceived {
                    device_id: peer_id.to_string(),
                    response,
                });
            }
            ControlMessage::SmsMessagesRequest(request) => {
                self.emit(ArmadaEvent::SmsMessagesRequested {
                    device_id: peer_id.to_string(),
                    request,
                });
            }
            ControlMessage::SmsMessagesResponse(response) => {
                self.emit(ArmadaEvent::SmsMessagesReceived {
                    device_id: peer_id.to_string(),
                    response,
                });
            }
            ControlMessage::FileOffer(offer) => {
                let total_bytes: u64 = offer.items.iter().map(|i| i.size).sum();
                info!(
                    "accepting incoming transfer {} ({} file(s), {} bytes) from {}",
                    offer.transfer_id,
                    offer.items.len(),
                    total_bytes,
                    peer_id
                );
                let (snapshot, auth_token) = self
                    .transfers
                    .register_incoming(
                        offer.transfer_id.clone(),
                        peer_id.to_string(),
                        tls_peer_fp.to_string(),
                        offer.items,
                    )
                    .await;
                self.emit(ArmadaEvent::TransferOffered {
                    transfer: snapshot,
                });
                let tid = offer.transfer_id.clone();
                let _ = outbound_tx
                    .send(ControlMessage::FileAccept(FileAcceptPayload {
                        transfer_id: offer.transfer_id,
                        accepted: true,
                        auth_token: Some(auth_token),
                        reason: None,
                    }))
                    .await;
                let this = self.clone();
                tokio::spawn(async move {
                    let idle_timeout = this.config.read().await.transfer_idle_timeout;
                    let timeout_ms = (idle_timeout.as_millis() as i64).max(1);
                    let check_interval = (idle_timeout / 2)
                        .clamp(Duration::from_millis(50), Duration::from_secs(1));
                    let mut ticker = tokio::time::interval(check_interval);
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    ticker.tick().await;
                    loop {
                        tokio::select! {
                            _ = this.cancel.cancelled() => break,
                            _ = ticker.tick() => {}
                        }
                        match this
                            .transfers
                            .incoming_idle_check(&tid, now_ms(), timeout_ms)
                            .await
                        {
                            None => break,
                            Some(true) => {
                                warn!("incoming transfer {tid} timed out waiting for data stream");
                                if let Some(snap) = this
                                    .transfers
                                    .fail_incoming(&tid, "timed out waiting for data stream".into())
                                    .await
                                {
                                    this.emit(ArmadaEvent::TransferFailed { transfer: snap });
                                }
                                break;
                            }
                            Some(false) => {}
                        }
                    }
                });
            }
            ControlMessage::FileAccept(acc) => {
                if !acc.accepted {
                    if let Some(snap) = self
                        .transfers
                        .finish_outgoing(
                            &acc.transfer_id,
                            TransferStatus::Failed,
                            Some(acc.reason.unwrap_or_else(|| "rejected by peer".into())),
                        )
                        .await
                    {
                        self.emit(ArmadaEvent::TransferFailed { transfer: snap });
                    }
                    return true;
                }
                let Some(auth_token) = acc.auth_token else {
                    return true;
                };
                let Some((cancel, items)) = self
                    .transfers
                    .take_outgoing_cancel_and_items(&acc.transfer_id)
                    .await
                else {
                    return true;
                };

                let this = self.clone();
                let transfer_id = acc.transfer_id;
                let peer_id_s = peer_id.to_string();
                let tx_ctrl = outbound_tx.clone();
                tokio::spawn(async move {
                    this.execute_outgoing_transfer(
                        transfer_id,
                        peer_id_s,
                        remote_listen_addr,
                        auth_token,
                        items,
                        cancel,
                        tx_ctrl,
                    )
                    .await;
                });
            }
            ControlMessage::FileProgress(_) => {}
            ControlMessage::FileCancel(c) => {
                if let Some((_, snap)) = self
                    .transfers
                    .cancel_transfer(
                        &c.transfer_id,
                        c.reason.as_deref().unwrap_or("cancelled_by_peer"),
                    )
                    .await
                {
                    self.emit(ArmadaEvent::TransferCancelled { transfer: snap });
                }
            }
            ControlMessage::FileComplete(c) => {
                if !c.success {
                    if let Some(snap) = self
                        .transfers
                        .fail_incoming(
                            &c.transfer_id,
                            c.error.unwrap_or_else(|| "sender reported failure".into()),
                        )
                        .await
                    {
                        self.emit(ArmadaEvent::TransferFailed { transfer: snap });
                    }
                }
            }
            ControlMessage::Error(e) => {
                warn!("peer {peer_id} sent error {}: {}", e.code, e.message);
                if e.code == "KEY_MISMATCH" {
                    self.emit(ArmadaEvent::SecurityError {
                        device_id: Some(peer_id.to_string()),
                        addr: Some(remote_listen_addr),
                        code: e.code,
                        message: e.message,
                    });
                    return false;
                }
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_outgoing_transfer(
        self: &Arc<Self>,
        transfer_id: String,
        peer_id: String,
        remote_addr: SocketAddr,
        auth_token: String,
        items: Vec<(crate::transfer::TransferItemInfo, PathBuf)>,
        cancel: CancellationToken,
        tx_ctrl: mpsc::Sender<ControlMessage>,
    ) {
        let idle_timeout = self.config.read().await.transfer_idle_timeout;
        info!(
            "starting outgoing transfer {} ({} file(s)) to {}",
            transfer_id,
            items.len(),
            peer_id
        );
        let mut err_msg: Option<String> = None;

        for (item, path) in items {
            if cancel.is_cancelled() {
                err_msg = Some("cancelled".into());
                break;
            }
            let stream_res = self.open_data_stream(remote_addr).await;
            let mut tls_stream = match stream_res {
                Ok(s) => s,
                Err(e) => {
                    err_msg = Some(e.to_string());
                    break;
                }
            };

            let tid = transfer_id.clone();
            let fid = item.file_id.clone();
            let res = stream_send_file(
                &mut tls_stream,
                &transfer_id,
                &item.file_id,
                &auth_token,
                &path,
                &self.transfers,
                &cancel,
                idle_timeout,
                |snap, sent, total| {
                    self.emit(ArmadaEvent::TransferProgress { transfer: snap });
                    let _ = tx_ctrl.try_send(ControlMessage::FileProgress(FileProgressPayload {
                        transfer_id: tid.clone(),
                        file_id: fid.clone(),
                        bytes_transferred: sent,
                        total_bytes: total,
                    }));
                },
            )
            .await;

            match res {
                Ok(_) => {
                    if let Some(snap) = self
                        .transfers
                        .update_outgoing_progress(&transfer_id, &item.file_id, item.size, true)
                        .await
                    {
                        self.emit(ArmadaEvent::TransferProgress { transfer: snap });
                    }
                }
                Err(ArmadaError::Cancelled) => {
                    err_msg = Some("cancelled".into());
                    break;
                }
                Err(e) => {
                    err_msg = Some(e.to_string());
                    break;
                }
            }
        }

        if cancel.is_cancelled() {
            let _ = tx_ctrl
                .send(ControlMessage::FileCancel(FileCancelPayload {
                    transfer_id: transfer_id.clone(),
                    reason: Some("cancelled_by_sender".into()),
                }))
                .await;
            if let Some(snap) = self.transfers.get_snapshot(&transfer_id).await {
                if snap.status == TransferStatus::Cancelled {
                    return;
                }
            }
            if let Some((_, snap)) = self
                .transfers
                .cancel_transfer(&transfer_id, "cancelled_by_sender")
                .await
            {
                self.emit(ArmadaEvent::TransferCancelled { transfer: snap });
            }
            return;
        }

        match err_msg {
            None => {
                if let Some(snap) = self
                    .transfers
                    .finish_outgoing(&transfer_id, TransferStatus::Completed, None)
                    .await
                {
                    info!("outgoing transfer {transfer_id} to {peer_id} completed");
                    let _ = tx_ctrl
                        .send(ControlMessage::FileComplete(FileCompletePayload {
                            transfer_id,
                            success: true,
                            error: None,
                        }))
                        .await;
                    self.emit(ArmadaEvent::TransferCompleted { transfer: snap });
                }
            }
            Some(err) => {
                warn!("outgoing transfer {transfer_id} to {peer_id} failed: {err}");
                let _ = tx_ctrl
                    .send(ControlMessage::FileComplete(FileCompletePayload {
                        transfer_id: transfer_id.clone(),
                        success: false,
                        error: Some(err.clone()),
                    }))
                    .await;
                if let Some(snap) = self
                    .transfers
                    .finish_outgoing(&transfer_id, TransferStatus::Failed, Some(err))
                    .await
                {
                    self.emit(ArmadaEvent::TransferFailed { transfer: snap });
                }
            }
        }
    }

    async fn open_data_stream(
        &self,
        addr: SocketAddr,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
        let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
            .await
            .map_err(|_| ArmadaError::Transfer("data stream connect timeout".into()))??;
        configure_tcp_socket(&tcp, Some(262_144));
        let tls = tokio::time::timeout(
            Duration::from_secs(5),
            self.tls_ctx
                .connector
                .connect(ArmadaTlsContext::dummy_server_name(), tcp),
        )
        .await
        .map_err(|_| ArmadaError::Tls("data stream TLS timeout".into()))?
        .map_err(|e| ArmadaError::Tls(format!("data stream TLS failed: {e}")))?;
        Ok(tls)
    }

    async fn handle_inbound_data_stream(
        self: Arc<Self>,
        mut tls_stream: tokio_rustls::server::TlsStream<TcpStream>,
        tls_peer_fp: String,
    ) -> Result<()> {
        let (download_dir, idle_timeout) = {
            let cfg = self.config.read().await;
            (cfg.download_dir.clone(), cfg.transfer_idle_timeout)
        };
        let res = stream_receive_file(
            &mut tls_stream,
            &download_dir,
            &self.transfers,
            &tls_peer_fp,
            idle_timeout,
            |snap| {
                self.emit(ArmadaEvent::TransferProgress { transfer: snap });
            },
        )
        .await;

        match res {
            Ok((transfer_id, file_id, received_bytes, final_path)) => {
                info!(
                    "received file {file_id} for transfer {transfer_id} ({received_bytes} bytes) -> {}",
                    final_path.display()
                );
                if let Some(snap) = self
                    .transfers
                    .update_incoming_progress(
                        &transfer_id,
                        &file_id,
                        received_bytes,
                        true,
                        Some(final_path),
                    )
                    .await
                {
                    if snap.status == TransferStatus::Completed {
                        info!("incoming transfer {transfer_id} completed");
                        self.emit(ArmadaEvent::TransferCompleted { transfer: snap });
                    } else {
                        self.emit(ArmadaEvent::TransferProgress { transfer: snap });
                    }
                }
                Ok(())
            }
            Err(ReceiveStreamError {
                transfer_id: Some(tid),
                error,
            }) => {
                warn!("incoming transfer {tid} failed: {error}");
                if let Some(snap) = self.transfers.fail_incoming(&tid, error.to_string()).await {
                    self.emit(ArmadaEvent::TransferFailed { transfer: snap });
                }
                Err(error)
            }
            Err(ReceiveStreamError {
                transfer_id: None,
                error: ArmadaError::Cancelled,
            }) => Ok(()),
            Err(ReceiveStreamError {
                transfer_id: None,
                error,
            }) => {
                warn!("inbound data stream rejected/failed before transfer validation: {error}");
                Err(error)
            }
        }
    }

    async fn request_pair(self: &Arc<Self>, device_id: &str) -> Result<String> {
        if self.store.is_paired(device_id) {
            return Err(ArmadaError::InvalidState(format!(
                "device {device_id} is already paired"
            )));
        }

        // Connect if not yet connected
        let has_active = self
            .peers
            .read()
            .await
            .get(device_id)
            .and_then(|p| p.active_conn.as_ref())
            .is_some();
        if !has_active {
            self.connect_peer(device_id).await?;
        }

        let local_name = self.config.read().await.device_name.clone();
        let local_type = self.config.read().await.device_type;

        let (outbound_tx, sas, remote_name, remote_type, remote_form, remote_fp) = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| ArmadaError::DeviceNotFound(device_id.into()))?;
            let conn = p
                .active_conn
                .as_ref()
                .ok_or_else(|| ArmadaError::NotConnected(device_id.into()))?;
            let sas = compute_sas(&self.identity.cert_fingerprint, &conn.tls_peer_fp);
            (
                conn.outbound_tx.clone(),
                sas,
                p.device_name.clone(),
                p.device_type,
                p.form_factor,
                conn.tls_peer_fp.clone(),
            )
        };

        if let Some(p) = self.peers.write().await.get_mut(device_id) {
            p.pending_pairing = Some(PendingPairInfo {
                device_id: device_id.to_string(),
                device_name: remote_name,
                device_type: remote_type,
                form_factor: remote_form,
                verification_code: sas.clone(),
                cert_fingerprint: remote_fp,
                incoming: false,
            });
        }

        outbound_tx
            .send(ControlMessage::PairRequest(PairRequestPayload {
                device_id: self.identity.device_id.clone(),
                device_name: local_name,
                device_type: local_type,
                cert_fingerprint: self.identity.cert_fingerprint.clone(),
                verification_code: sas.clone(),
            }))
            .await
            .map_err(|_| ArmadaError::NotConnected(device_id.into()))?;

        Ok(sas)
    }

    async fn respond_pair(
        &self,
        device_id: &str,
        accepted: bool,
        reason: Option<String>,
    ) -> Result<()> {
        let (outbound_tx, remote_listen_addr, remote_fp, dev_name, dev_type, ts_addr, dev_caps, dev_form) = {
            let mut peers = self.peers.write().await;
            let p = peers
                .get_mut(device_id)
                .ok_or_else(|| ArmadaError::DeviceNotFound(device_id.into()))?;
            let pending = p
                .pending_pairing
                .take()
                .ok_or_else(|| ArmadaError::InvalidState("no pending pair request".into()))?;
            let conn = p
                .active_conn
                .as_ref()
                .ok_or_else(|| ArmadaError::NotConnected(device_id.into()))?;
            if accepted {
                p.state = ConnectionState::ConnectedAuthenticated;
            }
            (
                conn.outbound_tx.clone(),
                conn.remote_listen_addr,
                pending.cert_fingerprint,
                p.device_name.clone(),
                p.device_type,
                p.tailscale_address,
                p.capabilities.clone(),
                p.form_factor,
            )
        };

        if accepted {
            let mut rec = PairedDeviceRecord {
                device_id: device_id.to_string(),
                device_name: dev_name.clone(),
                device_type: dev_type,
                cert_fingerprint: remote_fp.clone(),
                cert_pem: None,
                known_addresses: vec![remote_listen_addr],
                tailscale_address: ts_addr,
                paired_at_ms: now_ms(),
                last_seen_ms: Some(now_ms()),
                capabilities: dev_caps,
                form_factor: dev_form,
            };
            rec.record_address(remote_listen_addr);
            self.store.upsert(rec)?;
        }

        outbound_tx
            .send(ControlMessage::PairResponse(PairResponsePayload {
                accepted,
                reason: reason.clone(),
            }))
            .await
            .map_err(|_| ArmadaError::NotConnected(device_id.into()))?;

        if accepted {
            self.emit(ArmadaEvent::Paired {
                device_id: device_id.to_string(),
                device_name: dev_name,
                device_type: dev_type,
                cert_fingerprint: remote_fp,
            });
            self.emit(ArmadaEvent::PeerStateChanged {
                device_id: device_id.to_string(),
                state: ConnectionState::ConnectedAuthenticated,
            });
            let bat = self.battery_provider.current();
            let _ = outbound_tx
                .send(ControlMessage::BatteryStatus(BatteryStatusPayload {
                    level: bat.level,
                    is_charging: bat.is_charging,
                    is_present: bat.is_present,
                }))
                .await;
        } else {
            self.emit(ArmadaEvent::PairingRejected {
                device_id: device_id.to_string(),
                reason,
            });
        }

        Ok(())
    }

    async fn unpair_device(&self, device_id: &str) -> Result<()> {
        let removed = self.store.remove(device_id)?;
        let now = now_ms();
        let (stale_timeout_ms, grace_ms) = {
            let cfg = self.config.read().await;
            (
                cfg.discovery_stale_timeout.as_millis() as i64,
                cfg.mdns_lost_grace.as_millis() as i64,
            )
        };
        let mut removed_from_peers = false;
        let tx_and_cancel = {
            let mut peers = self.peers.write().await;
            let tx_cancel = if let Some(p) = peers.get_mut(device_id) {
                p.battery = None;
                p.pending_pairing = None;
                p.key_mismatch_blocked = false;
                p.state = ConnectionState::Disconnected;
                p.active_conn
                    .take()
                    .map(|c| (c.outbound_tx, c.cancel))
            } else {
                None
            };
            if peers
                .get(device_id)
                .is_some_and(|p| !p.is_discovery_fresh(now, stale_timeout_ms, grace_ms))
            {
                peers.remove(device_id);
                removed_from_peers = true;
            }
            tx_cancel
        };

        if let Some((tx, cancel)) = tx_and_cancel {
            let _ = tx
                .send(ControlMessage::Unpair(UnpairPayload {
                    reason: Some("user_removed".into()),
                }))
                .await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancel.cancel();
        }

        if removed.is_some() {
            self.emit(ArmadaEvent::Unpaired {
                device_id: device_id.to_string(),
                reason: Some("user_removed".into()),
            });
            self.emit(ArmadaEvent::PeerStateChanged {
                device_id: device_id.to_string(),
                state: ConnectionState::Disconnected,
            });
        } else if removed_from_peers {
            self.emit(ArmadaEvent::PeerStateChanged {
                device_id: device_id.to_string(),
                state: ConnectionState::Disconnected,
            });
        }
        Ok(())
    }

    async fn broadcast_battery_state(&self, state: BatteryState) {
        let msg = ControlMessage::BatteryStatus(BatteryStatusPayload {
            level: state.level,
            is_charging: state.is_charging,
            is_present: state.is_present,
        });
        let targets: Vec<mpsc::Sender<ControlMessage>> = {
            let peers = self.peers.read().await;
            peers
                .values()
                .filter(|peer| peer.state == ConnectionState::ConnectedAuthenticated)
                .filter_map(|peer| peer.active_conn.as_ref().map(|c| c.outbound_tx.clone()))
                .collect()
        };
        for tx in targets {
            let _ = tx.try_send(msg.clone());
        }
    }

    async fn send_files(&self, device_id: &str, paths: Vec<PathBuf>) -> Result<TransferSnapshot> {
        if paths.is_empty() {
            return Err(ArmadaError::Transfer("no files provided".into()));
        }
        if !self.store.is_paired(device_id) {
            return Err(ArmadaError::NotPaired(device_id.into()));
        }
        let outbound_tx = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| ArmadaError::DeviceNotFound(device_id.into()))?;
            if p.state != ConnectionState::ConnectedAuthenticated {
                return Err(ArmadaError::NotConnected(device_id.into()));
            }
            p.active_conn
                .as_ref()
                .ok_or_else(|| ArmadaError::NotConnected(device_id.into()))?
                .outbound_tx
                .clone()
        };

        let mut offer_items = Vec::with_capacity(paths.len());
        let mut pairs = Vec::with_capacity(paths.len());
        for (idx, path) in paths.into_iter().enumerate() {
            let meta = tokio::fs::metadata(&path).await?;
            if !meta.is_file() {
                return Err(ArmadaError::Transfer(format!(
                    "not a regular file: {}",
                    path.display()
                )));
            }
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .map(sanitize_filename)
                .unwrap_or_else(|| format!("file-{idx}"));
            let item = FileOfferItem {
                file_id: format!("f-{idx}-{}", Uuid::new_v4().simple()),
                name,
                size: meta.len(),
                mime_type: None,
            };
            offer_items.push(item.clone());
            pairs.push((item, path));
        }

        let transfer_id = Uuid::new_v4().to_string();
        let snapshot = self
            .transfers
            .register_outgoing(transfer_id.clone(), device_id.to_string(), pairs)
            .await;

        outbound_tx
            .send(ControlMessage::FileOffer(FileOfferPayload {
                transfer_id,
                items: offer_items,
            }))
            .await
            .map_err(|_| ArmadaError::NotConnected(device_id.into()))?;

        self.emit(ArmadaEvent::TransferOffered {
            transfer: snapshot.clone(),
        });

        Ok(snapshot)
    }

    async fn send_message(&self, device_id: &str, text: &str) -> Result<MessageRecord> {
        validate_message_text(text)?;
        if !self.store.is_paired(device_id) {
            return Err(ArmadaError::NotPaired(device_id.into()));
        }
        let (outbound_tx, peer_name) = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| ArmadaError::DeviceNotFound(device_id.into()))?;
            if p.state != ConnectionState::ConnectedAuthenticated {
                return Err(ArmadaError::NotConnected(device_id.into()));
            }
            let tx = p
                .active_conn
                .as_ref()
                .ok_or_else(|| ArmadaError::NotConnected(device_id.into()))?
                .outbound_tx
                .clone();
            (tx, p.device_name.clone())
        };
        let record = MessageRecord {
            id: Uuid::new_v4().to_string(),
            device_id: device_id.to_string(),
            direction: MessageDirection::Outgoing,
            text: text.to_string(),
            timestamp_ms: now_ms(),
        };
        outbound_tx
            .send(ControlMessage::TextMessage(TextMessagePayload {
                message_id: record.id.clone(),
                text: record.text.clone(),
            }))
            .await
            .map_err(|_| ArmadaError::NotConnected(device_id.into()))?;
        if let Err(e) = self
            .messages
            .lock()
            .await
            .append(record.clone(), Some(peer_name.as_str()))
        {
            warn!("failed to persist outgoing message: {e}");
        }
        self.emit(ArmadaEvent::MessageSent {
            message: record.clone(),
        });
        Ok(record)
    }

    async fn share_url(
        &self,
        device_id: &str,
        url: &str,
        title: Option<&str>,
    ) -> Result<SharedUrlRecord> {
        let normalized_url = validate_share_url(url)?;
        let normalized_title = normalize_share_title(title);
        if !self.store.is_paired(device_id) {
            return Err(ArmadaError::NotPaired(device_id.into()));
        }
        let outbound_tx = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| ArmadaError::DeviceNotFound(device_id.into()))?;
            if p.state != ConnectionState::ConnectedAuthenticated {
                return Err(ArmadaError::NotConnected(device_id.into()));
            }
            p.active_conn
                .as_ref()
                .ok_or_else(|| ArmadaError::NotConnected(device_id.into()))?
                .outbound_tx
                .clone()
        };
        let record = SharedUrlRecord {
            share_id: Uuid::new_v4().to_string(),
            device_id: device_id.to_string(),
            url: normalized_url.clone(),
            title: normalized_title.clone(),
            timestamp_ms: now_ms(),
        };
        outbound_tx
            .send(ControlMessage::ShareUrl(ShareUrlPayload {
                share_id: record.share_id.clone(),
                url: normalized_url,
                title: normalized_title,
            }))
            .await
            .map_err(|_| ArmadaError::NotConnected(device_id.into()))?;
        self.emit(ArmadaEvent::UrlSent {
            share: record.clone(),
        });
        Ok(record)
    }

    async fn send_authenticated_control(
        &self,
        device_id: &str,
        msg: ControlMessage,
    ) -> Result<()> {
        if !self.store.is_paired(device_id) {
            return Err(ArmadaError::NotPaired(device_id.into()));
        }
        let outbound_tx = {
            let peers = self.peers.read().await;
            let p = peers
                .get(device_id)
                .ok_or_else(|| ArmadaError::DeviceNotFound(device_id.into()))?;
            if p.state != ConnectionState::ConnectedAuthenticated {
                return Err(ArmadaError::NotConnected(device_id.into()));
            }
            p.active_conn
                .as_ref()
                .ok_or_else(|| ArmadaError::NotConnected(device_id.into()))?
                .outbound_tx
                .clone()
        };
        outbound_tx
            .send(msg)
            .await
            .map_err(|_| ArmadaError::NotConnected(device_id.into()))?;
        Ok(())
    }

    async fn cancel_transfer(&self, transfer_id: &str, reason: &str) -> Result<()> {
        let Some((peer_id, snap)) = self.transfers.cancel_transfer(transfer_id, reason).await else {
            return Err(ArmadaError::Transfer(format!(
                "transfer not active or unknown: {transfer_id}"
            )));
        };
        if let Some(p) = self.peers.read().await.get(&peer_id) {
            if let Some(conn) = &p.active_conn {
                let _ = conn
                    .outbound_tx
                    .send(ControlMessage::FileCancel(FileCancelPayload {
                        transfer_id: transfer_id.to_string(),
                        reason: Some(reason.to_string()),
                    }))
                    .await;
            }
        }
        self.emit(ArmadaEvent::TransferCancelled { transfer: snap });
        Ok(())
    }

    fn spawn_reconnect_loop(self: &Arc<Self>, device_id: String) {
        let this = self.clone();
        tokio::spawn(async move {
            {
                let mut active = this.reconnect_active.lock().await;
                if !active.insert(device_id.clone()) {
                    return;
                }
            }

            let mut attempt: u32 = 0;
            loop {
                if this.cancel.is_cancelled() || !this.store.is_paired(&device_id) {
                    break;
                }

                let allow_tailscale = {
                    let cfg = this.config.read().await;
                    let ts = this.tailscale_snapshot.read().await;
                    cfg.enable_tailscale && (ts.available || !ts.probe_targets.is_empty())
                };

                let (already_connected, blocked, notify, mut candidates) = {
                    let peers = this.peers.read().await;
                    let Some(p) = peers.get(&device_id) else {
                        break;
                    };
                    let rec = this.store.get(&device_id);
                    let known = rec
                        .as_ref()
                        .map(|r| r.known_addresses.clone())
                        .unwrap_or_default();
                    let stored_ts = rec.as_ref().and_then(|r| r.tailscale_address);
                    let cands = sort_candidate_addresses(
                        &p.discovered_addrs,
                        &known,
                        p.tailscale_address.or(stored_ts),
                        allow_tailscale,
                    );
                    (
                        p.state == ConnectionState::ConnectedAuthenticated,
                        p.key_mismatch_blocked,
                        p.reconnect_notify.clone(),
                        cands,
                    )
                };

                if already_connected || blocked {
                    break;
                }

                let mut connected = false;
                for addr in candidates.drain(..) {
                    if this.cancel.is_cancelled() || !this.store.is_paired(&device_id) {
                        break;
                    }
                    match this.connect_outbound_and_hello(addr).await {
                        Ok(_) => {
                            connected = true;
                            break;
                        }
                        Err(e) => {
                            debug!("reconnect attempt to {device_id} at {addr} failed: {e}");
                        }
                    }
                }

                if connected {
                    break;
                }

                let (base, max) = {
                    let cfg = this.config.read().await;
                    (cfg.base_backoff, cfg.max_backoff)
                };
                let mult = 1u64.checked_shl(attempt.min(10)).unwrap_or(1024);
                let raw = base.saturating_mul(mult as u32).min(max);
                let jitter_ms = if raw.as_millis() > 20 {
                    rand::rng().random_range(0..=(raw.as_millis() as u64 / 5))
                } else {
                    0
                };
                let sleep_dur = raw + Duration::from_millis(jitter_ms);
                attempt = attempt.saturating_add(1);

                tokio::select! {
                    _ = this.cancel.cancelled() => break,
                    _ = notify.notified() => {
                        attempt = 0;
                    }
                    _ = tokio::time::sleep(sleep_dur) => {}
                }
            }

            this.reconnect_active.lock().await.remove(&device_id);
        });
    }
}

fn open_message_store(
    mode: MessageStorageMode,
    data_dir: &std::path::Path,
    markdown_dir: &std::path::Path,
    ephemeral_carry: Vec<MessageRecord>,
) -> Result<Box<dyn MessageStore>> {
    match mode {
        MessageStorageMode::Ephemeral => Ok(Box::new(MessageHistory::with_initial(
            EPHEMERAL_MAX_MESSAGES,
            ephemeral_carry,
        ))),
        MessageStorageMode::Database => Ok(Box::new(SqliteMessageStore::open(
            &data_dir.join("messages.db"),
            PERSISTENT_MAX_MESSAGES,
        )?)),
        MessageStorageMode::Markdown => Ok(Box::new(MarkdownMessageStore::open(
            markdown_dir,
            PERSISTENT_MAX_MESSAGES,
        )?)),
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use super::*;
    use crate::discovery::DiscoveredDevice;
    use tempfile::TempDir;

    fn unit_test_config(name: &str, dir: &std::path::Path) -> ArmadaConfig {
        let mut cfg = ArmadaConfig::with_dirs(name, dir.join("data"), dir.join("downloads"));
        cfg.tcp_port = 0;
        cfg.udp_port = 0;
        cfg.enable_udp = false;
        cfg.enable_mdns = false;
        cfg.enable_netlink = false;
        cfg.enable_tailscale = false;
        cfg.heartbeat_interval = Duration::from_millis(250);
        cfg.discovery_stale_timeout = Duration::from_secs(2);
        cfg.mdns_lost_grace = Duration::from_millis(160);
        cfg
    }

    #[tokio::test]
    async fn mdns_lost_grace_prevents_flicker_and_refresh_sweeps_dead_peer() {
        let dir = TempDir::new().unwrap();
        let node = ArmadaNode::start(unit_test_config("node-a", dir.path()), None)
            .await
            .unwrap();
        let mut rx = node.subscribe();
        let peer1_addr: SocketAddr = "10.0.0.10:51716".parse().unwrap();

        node.inner
            .handle_discovery_event(DiscoveryEvent::Found(DiscoveredDevice {
                device_id: "peer-1".into(),
                device_name: "laptop".into(),
                device_type: DeviceType::Linux,
                addr: peer1_addr,
                fp_prefix: "00000000".into(),
                source: DiscoverySource::Mdns,
                capabilities: None,
                form_factor: None,
            }))
            .await;
        assert_eq!(node.list_peers().await.len(), 1);

        // Transient Lost -> Found within grace must NOT evict peer-1
        node.inner
            .handle_discovery_event(DiscoveryEvent::Lost {
                device_id: "peer-1".into(),
                source: DiscoverySource::Mdns,
            })
            .await;
        tokio::time::sleep(Duration::from_millis(35)).await;
        node.inner
            .handle_discovery_event(DiscoveryEvent::Found(DiscoveredDevice {
                device_id: "peer-1".into(),
                device_name: "laptop".into(),
                device_type: DeviceType::Linux,
                addr: peer1_addr,
                fp_prefix: "00000000".into(),
                source: DiscoverySource::Mdns,
                capabilities: None,
                form_factor: None,
            }))
            .await;
        tokio::time::sleep(Duration::from_millis(220)).await;
        assert!(node.list_peers().await.iter().any(|p| p.device_id == "peer-1"));

        // Permanent Lost is swept after grace expires
        node.inner
            .handle_discovery_event(DiscoveryEvent::Lost {
                device_id: "peer-1".into(),
                source: DiscoverySource::Mdns,
            })
            .await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if node.list_peers().await.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("peer-1 was not evicted after Lost grace expired");

        // mark_mdns_peers_pending_refresh sweeps un-renewed mDNS peers after grace
        node.inner
            .handle_discovery_event(DiscoveryEvent::Found(DiscoveredDevice {
                device_id: "peer-2".into(),
                device_name: "old-laptop".into(),
                device_type: DeviceType::Linux,
                addr: "10.0.0.11:51716".parse().unwrap(),
                fp_prefix: "00000000".into(),
                source: DiscoverySource::Mdns,
                capabilities: None,
                form_factor: None,
            }))
            .await;
        assert_eq!(node.list_peers().await.len(), 1);
        node.inner.mark_mdns_peers_pending_refresh().await;

        let lost_evt = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(evt) = rx.recv().await {
                    if matches!(&evt, ArmadaEvent::DiscoveryLost { device_id, .. } if device_id == "peer-2") {
                        return evt;
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for sweeper DiscoveryLost for peer-2");
        assert!(matches!(
            lost_evt,
            ArmadaEvent::DiscoveryLost {
                source: DiscoverySource::Mdns,
                ..
            }
        ));
        assert!(node.list_peers().await.is_empty());

        node.shutdown().await;
    }

    #[tokio::test]
    async fn stale_unpaired_discovery_ignored_when_active_conn_owns_endpoint() {
        let dir_a = TempDir::new().unwrap();
        let dir_b = TempDir::new().unwrap();
        let node_a = ArmadaNode::start(unit_test_config("node-a", dir_a.path()), None)
            .await
            .unwrap();
        let node_b = ArmadaNode::start(unit_test_config("node-b", dir_b.path()), None)
            .await
            .unwrap();
        let info_b = node_b.local_info().await;
        let b_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), info_b.tcp_port);

        let connected_id = node_a.connect_by_address(b_addr).await.unwrap();
        assert_eq!(connected_id, info_b.device_id);

        node_a
            .inner
            .handle_discovery_event(DiscoveryEvent::Found(DiscoveredDevice {
                device_id: "ghost-id".into(),
                device_name: "ghost".into(),
                device_type: DeviceType::Linux,
                addr: b_addr,
                fp_prefix: "00000000".into(),
                source: DiscoverySource::Mdns,
                capabilities: None,
                form_factor: None,
            }))
            .await;

        let peers = node_a.list_peers().await;
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].device_id, info_b.device_id);
        assert_eq!(peers[0].state, ConnectionState::ConnectedUnpaired);

        node_a.shutdown().await;
        node_b.shutdown().await;
    }
}
