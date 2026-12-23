use std::collections::HashSet;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::RwLock;
use tracing::{debug, trace};

use crate::error::{ArmadaError, Result};

/// Tailscale MagicDNS IPv4 resolver address (excluded from peer checks).
pub const TAILSCALE_DNS_V4: Ipv4Addr = Ipv4Addr::new(100, 100, 100, 100);
/// Tailscale MagicDNS IPv6 resolver address (excluded from peer checks).
pub const TAILSCALE_DNS_V6: Ipv6Addr = Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x0053);
/// Cap the number of Tailscale peers probed per discovery cycle.
pub const MAX_TAILSCALE_PROBE_PEERS: usize = 256;

const DEFAULT_LOCALAPI_SOCKETS: &[&str] = &[
    "/run/tailscale/tailscaled.sock",
    "/var/run/tailscale/tailscaled.sock",
];
const MAX_LOCALAPI_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Returns true if `ip` is in Tailscale's CGNAT range (`100.64.0.0/10`), excluding `100.100.100.100`.
pub fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (b & 0xC0) == 64 && ip != TAILSCALE_DNS_V4
}

/// Returns true if `ip` is in Tailscale's ULA range (`fd7a:115c:a1e0::/48`), excluding `fd7a:115c:a1e0::53`.
pub fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0 && ip != TAILSCALE_DNS_V6
}

/// Returns true if `ip` is a Tailscale overlay address.
pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_tailscale_ipv4(v4),
        IpAddr::V6(v6) => is_tailscale_ipv6(v6),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionTransport {
    Lan,
    Tailscale,
    Relay,
}

impl ConnectionTransport {
    pub fn from_ip(ip: IpAddr) -> Self {
        if is_tailscale_ip(ip) {
            Self::Tailscale
        } else {
            Self::Lan
        }
    }

    pub fn priority_rank(self) -> u8 {
        match self {
            Self::Lan => 0,
            Self::Tailscale => 1,
            Self::Relay => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscalePeer {
    pub ip: IpAddr,
    pub host_name: String,
    #[serde(default)]
    pub dns_name: Option<String>,
    #[serde(default)]
    pub os: Option<String>,
    pub online: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleStatus {
    pub enabled: bool,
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TailscaleSnapshot {
    pub available: bool,
    pub self_ip: Option<IpAddr>,
    pub dns_name: Option<String>,
    pub magic_dns_suffix: Option<String>,
    pub peers: Vec<TailscalePeer>,
    /// Explicit UDP probe targets override (primarily for tests and CLI `--tailscale-peer`).
    pub probe_targets: Vec<SocketAddr>,
}

impl TailscaleSnapshot {
    pub fn to_status(&self, enabled: bool) -> TailscaleStatus {
        if !enabled {
            return TailscaleStatus {
                enabled: false,
                available: false,
                self_ip: None,
                dns_name: None,
                magic_dns_suffix: None,
                online_peer_count: 0,
            };
        }
        TailscaleStatus {
            enabled: true,
            available: self.available,
            self_ip: self.self_ip.map(|ip| ip.to_string()),
            dns_name: self.dns_name.clone(),
            magic_dns_suffix: self.magic_dns_suffix.clone(),
            online_peer_count: self.peers.len(),
        }
    }

    pub fn effective_probe_targets(&self, default_udp_port: u16) -> Vec<SocketAddr> {
        let mut out = Vec::new();
        if !self.probe_targets.is_empty() {
            for t in &self.probe_targets {
                if !out.contains(t) {
                    out.push(*t);
                }
            }
            return out;
        }
        if default_udp_port == 0 {
            return out;
        }
        for peer in &self.peers {
            if !peer.online {
                continue;
            }
            let addr = SocketAddr::new(peer.ip, default_udp_port);
            if !out.contains(&addr) {
                out.push(addr);
            }
        }
        out
    }
}

pub trait TailscaleProvider: Send + Sync {
    fn query(&self) -> Pin<Box<dyn Future<Output = TailscaleSnapshot> + Send + '_>>;
}

#[derive(Debug, Default)]
pub struct NoopTailscaleProvider;

impl TailscaleProvider for NoopTailscaleProvider {
    fn query(&self) -> Pin<Box<dyn Future<Output = TailscaleSnapshot> + Send + '_>> {
        Box::pin(async { TailscaleSnapshot::default() })
    }
}

#[derive(Debug, Clone)]
pub struct StaticTailscaleProvider {
    state: Arc<RwLock<TailscaleSnapshot>>,
}

impl StaticTailscaleProvider {
    pub fn new(snapshot: TailscaleSnapshot) -> Self {
        Self {
            state: Arc::new(RwLock::new(snapshot)),
        }
    }

    pub async fn set(&self, snapshot: TailscaleSnapshot) {
        *self.state.write().await = snapshot;
    }
}

impl TailscaleProvider for StaticTailscaleProvider {
    fn query(&self) -> Pin<Box<dyn Future<Output = TailscaleSnapshot> + Send + '_>> {
        Box::pin(async move { self.state.read().await.clone() })
    }
}

#[derive(Debug, Default)]
pub struct SystemTailscaleProvider;

impl TailscaleProvider for SystemTailscaleProvider {
    fn query(&self) -> Pin<Box<dyn Future<Output = TailscaleSnapshot> + Send + '_>> {
        Box::pin(async move { query_system_tailscale().await })
    }
}

async fn query_system_tailscale() -> TailscaleSnapshot {
    for sock_path in DEFAULT_LOCALAPI_SOCKETS {
        let p = Path::new(sock_path);
        if !p.exists() {
            continue;
        }
        match query_localapi_socket(p).await {
            Ok(snap) => return snap,
            Err(e) => {
                debug!("tailscale localapi query ({sock_path}) failed: {e}");
            }
        }
    }

    match query_tailscale_cli().await {
        Ok(snap) => return snap,
        Err(e) => {
            trace!("tailscale CLI status unavailable: {e}");
        }
    }

    detect_tailscale_interface_fallback()
}

pub(crate) async fn query_localapi_socket(path: &Path) -> Result<TailscaleSnapshot> {
    let mut stream = tokio::time::timeout(Duration::from_millis(1500), UnixStream::connect(path))
        .await
        .map_err(|_| ArmadaError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "localapi connect timeout")))??;

    let req = b"GET /localapi/v0/status HTTP/1.0\r\nHost: local-tailscaled.sock\r\n\r\n";
    tokio::time::timeout(Duration::from_millis(1500), stream.write_all(req))
        .await
        .map_err(|_| ArmadaError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "localapi write timeout")))??;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    tokio::time::timeout(Duration::from_millis(2000), async {
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if raw.len() + n > MAX_LOCALAPI_RESPONSE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "localapi response exceeded limit",
                ));
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| ArmadaError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "localapi read timeout")))??;

    let body = extract_http_body(&raw)?;
    let body_str = std::str::from_utf8(body)
        .map_err(|e| ArmadaError::Protocol(format!("invalid UTF-8 in tailscale status: {e}")))?;
    parse_tailscale_status_json(body_str)
}

fn extract_http_body(raw: &[u8]) -> Result<&[u8]> {
    let (header_bytes, body) = if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        (&raw[..pos], &raw[pos + 4..])
    } else if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        (&raw[..pos], &raw[pos + 2..])
    } else {
        return Err(ArmadaError::Protocol(
            "malformed HTTP response from tailscaled localapi".into(),
        ));
    };

    let header_str = std::str::from_utf8(header_bytes).unwrap_or("");
    let status_line = header_str.lines().next().unwrap_or("");
    if !status_line.starts_with("HTTP/") || !status_line.contains(" 200 ") {
        return Err(ArmadaError::Protocol(format!(
            "tailscaled localapi returned non-200 status: {status_line}"
        )));
    }
    Ok(body)
}

async fn query_tailscale_cli() -> Result<TailscaleSnapshot> {
    let out = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new("tailscale")
            .args(["status", "--json"])
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| ArmadaError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "tailscale CLI timeout")))??;

    if !out.status.success() {
        return Err(ArmadaError::InvalidState(format!(
            "tailscale status exited with {}",
            out.status
        )));
    }
    let stdout = std::str::from_utf8(&out.stdout)
        .map_err(|e| ArmadaError::Protocol(format!("invalid UTF-8 from tailscale status: {e}")))?;
    parse_tailscale_status_json(stdout)
}

fn detect_tailscale_interface_fallback() -> TailscaleSnapshot {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return TailscaleSnapshot::default();
    };
    let mut fallback_ip: Option<IpAddr> = None;
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = iface.addr {
            if is_tailscale_ipv4(v4.ip) {
                if iface.name.starts_with("tailscale") || iface.name.starts_with("utun") {
                    return TailscaleSnapshot {
                        available: true,
                        self_ip: Some(IpAddr::V4(v4.ip)),
                        ..Default::default()
                    };
                }
                if fallback_ip.is_none() {
                    fallback_ip = Some(IpAddr::V4(v4.ip));
                }
            }
        }
    }
    if let Some(ip) = fallback_ip {
        return TailscaleSnapshot {
            available: true,
            self_ip: Some(ip),
            ..Default::default()
        };
    }
    TailscaleSnapshot::default()
}

#[derive(Debug, Deserialize)]
struct RawTailscaleStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Option<Vec<String>>,
    #[serde(rename = "Self", default)]
    self_node: Option<RawTailscaleSelf>,
    #[serde(rename = "MagicDNSSuffix", default)]
    magic_dns_suffix: Option<String>,
    #[serde(rename = "CurrentTailnet", default)]
    current_tailnet: Option<RawTailnetInfo>,
    #[serde(rename = "Peer", default)]
    peer: Option<std::collections::HashMap<String, RawTailscalePeer>>,
}

#[derive(Debug, Deserialize)]
struct RawTailscaleSelf {
    #[serde(rename = "DNSName", default)]
    dns_name: Option<String>,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct RawTailnetInfo {
    #[serde(rename = "MagicDNSSuffix", default)]
    magic_dns_suffix: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawTailscalePeer {
    #[serde(rename = "HostName", default)]
    host_name: Option<String>,
    #[serde(rename = "DNSName", default)]
    dns_name: Option<String>,
    #[serde(rename = "OS", default)]
    os: Option<String>,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Option<Vec<String>>,
    #[serde(rename = "Online", default)]
    online: Option<bool>,
    #[serde(rename = "Active", default)]
    active: Option<bool>,
}

fn trim_dns_name(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty())
}

fn first_tailscale_ipv4(ips: Option<&[String]>) -> Option<IpAddr> {
    let list = ips?;
    for raw in list {
        if let Ok(ip) = raw.trim().parse::<Ipv4Addr>() {
            if is_tailscale_ipv4(ip) {
                return Some(IpAddr::V4(ip));
            }
        }
    }
    None
}

/// Parse JSON output from `tailscale status --json` or `/localapi/v0/status`.
pub fn parse_tailscale_status_json(json_str: &str) -> Result<TailscaleSnapshot> {
    let parsed: RawTailscaleStatus = serde_json::from_str(json_str)?;
    if parsed.backend_state != "Running" {
        return Ok(TailscaleSnapshot::default());
    }

    let self_ip = first_tailscale_ipv4(parsed.tailscale_ips.as_deref()).or_else(|| {
        parsed
            .self_node
            .as_ref()
            .and_then(|s| first_tailscale_ipv4(s.tailscale_ips.as_deref()))
    });

    let dns_name = trim_dns_name(parsed.self_node.and_then(|s| s.dns_name));
    let magic_dns_suffix = trim_dns_name(
        parsed
            .magic_dns_suffix
            .or_else(|| parsed.current_tailnet.and_then(|t| t.magic_dns_suffix)),
    );

    let mut peers = Vec::new();
    if let Some(peer_map) = parsed.peer {
        for raw_peer in peer_map.into_values() {
            if raw_peer.online != Some(true) {
                continue;
            }
            let Some(ip) = first_tailscale_ipv4(raw_peer.tailscale_ips.as_deref()) else {
                continue;
            };
            if Some(ip) == self_ip {
                continue;
            }
            let dns = trim_dns_name(raw_peer.dns_name);
            let host_name = raw_peer
                .host_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| dns.clone())
                .unwrap_or_else(|| ip.to_string());
            let os = raw_peer
                .os
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            peers.push(TailscalePeer {
                ip,
                host_name,
                dns_name: dns,
                os,
                online: true,
                active: raw_peer.active.unwrap_or(false),
            });
        }
    }

    peers.sort_by(|a, b| {
        let os_rank = |os: Option<&str>| match os {
            Some("linux" | "android") => 0u8,
            _ => 1u8,
        };
        b.active
            .cmp(&a.active)
            .then_with(|| os_rank(a.os.as_deref()).cmp(&os_rank(b.os.as_deref())))
            .then_with(|| {
                a.host_name
                    .to_ascii_lowercase()
                    .cmp(&b.host_name.to_ascii_lowercase())
            })
            .then_with(|| a.ip.cmp(&b.ip))
    });
    peers.truncate(MAX_TAILSCALE_PROBE_PEERS);

    Ok(TailscaleSnapshot {
        available: true,
        self_ip,
        dns_name,
        magic_dns_suffix,
        peers,
        probe_targets: Vec::new(),
    })
}

/// Deduplicate and order connection addresses:
/// discovered LAN -> remembered LAN -> discovered Tailscale -> remembered Tailscale -> stored Tailscale address.
pub fn sort_candidate_addresses(
    discovered: &[SocketAddr],
    known: &[SocketAddr],
    tailscale_addr: Option<SocketAddr>,
    allow_tailscale: bool,
) -> Vec<SocketAddr> {
    let mut lan = Vec::new();
    let mut ts = Vec::new();
    let mut seen = HashSet::new();

    for &addr in discovered.iter().chain(known.iter()) {
        if !seen.insert(addr) {
            continue;
        }
        if is_tailscale_ip(addr.ip()) {
            if allow_tailscale {
                ts.push(addr);
            }
        } else {
            lan.push(addr);
        }
    }

    if allow_tailscale {
        if let Some(addr) = tailscale_addr {
            if seen.insert(addr) {
                if is_tailscale_ip(addr.ip()) {
                    ts.push(addr);
                } else {
                    lan.push(addr);
                }
            }
        }
    }

    lan.extend(ts);
    lan
}

/// Validate the syntax of an address target (`ip`, `ip:port`, `[ipv6]`, `[ipv6]:port`,
/// `hostname`, or `hostname:port`) without performing DNS resolution.
pub fn validate_connect_target_syntax(raw: &str, default_port: u16) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ArmadaError::InvalidState("address cannot be empty".into()));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ArmadaError::InvalidState(
            "address must not contain whitespace or control characters".into(),
        ));
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        if addr.port() == 0 {
            return Err(ArmadaError::InvalidState("port must be 1..=65535".into()));
        }
        return Ok(());
    }
    if trimmed.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if inner.parse::<Ipv6Addr>().is_ok() {
            return Ok(());
        }
    }
    let (host, port) = split_host_and_port(trimmed, default_port)?;
    if port == 0 {
        return Err(ArmadaError::InvalidState("port must be 1..=65535".into()));
    }
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
    {
        return Err(ArmadaError::InvalidState(format!(
            "invalid host '{host}' in address '{trimmed}'"
        )));
    }
    Ok(())
}

/// Resolve an address string supporting `ip:port`, `[ipv6]:port`, bare `ip`, `hostname:port`, or bare `hostname`
/// (with optional MagicDNS suffix fallback for single-label hostnames).
pub async fn resolve_connect_target(
    raw: &str,
    default_port: u16,
    magic_dns_suffix: Option<&str>,
) -> Result<SocketAddr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ArmadaError::InvalidState("address cannot be empty".into()));
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        if addr.port() == 0 {
            return Err(ArmadaError::InvalidState("port must be 1..=65535".into()));
        }
        return Ok(addr);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if let Ok(v6) = inner.parse::<Ipv6Addr>() {
            return Ok(SocketAddr::new(IpAddr::V6(v6), default_port));
        }
    }

    let (host, port) = split_host_and_port(trimmed, default_port)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }

    if let Some(addr) = lookup_host_prefer_v4(host, port).await {
        return Ok(addr);
    }

    if !host.contains('.') {
        if let Some(suffix) = magic_dns_suffix
            .map(|s| s.trim().trim_matches('.'))
            .filter(|s| !s.is_empty())
        {
            let fqdn = format!("{host}.{suffix}");
            if let Some(addr) = lookup_host_prefer_v4(&fqdn, port).await {
                return Ok(addr);
            }
        }
    }

    Err(ArmadaError::InvalidState(format!(
        "could not resolve address '{trimmed}'"
    )))
}

fn split_host_and_port(trimmed: &str, default_port: u16) -> Result<(&str, u16)> {
    if trimmed.starts_with('[') {
        let close = trimmed
            .find(']')
            .ok_or_else(|| ArmadaError::InvalidState(format!("invalid address '{trimmed}'")))?;
        let host = &trimmed[1..close];
        if host.is_empty() {
            return Err(ArmadaError::InvalidState(format!("invalid address '{trimmed}'")));
        }
        let rest = &trimmed[close + 1..];
        if rest.is_empty() {
            return Ok((host, default_port));
        }
        let port_str = rest
            .strip_prefix(':')
            .ok_or_else(|| ArmadaError::InvalidState(format!("invalid address '{trimmed}'")))?;
        let port = parse_nonzero_port(port_str)?;
        return Ok((host, port));
    }

    let (host, port) = match trimmed.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h, parse_nonzero_port(p)?),
        Some(_) => {
            return Err(ArmadaError::InvalidState(format!(
                "invalid IPv6/host address '{trimmed}'"
            )));
        }
        None => (trimmed, default_port),
    };

    let clean_host = host.trim().trim_end_matches('.');
    if clean_host.is_empty() {
        return Err(ArmadaError::InvalidState(format!("invalid address '{trimmed}'")));
    }
    Ok((clean_host, port))
}

fn parse_nonzero_port(raw: &str) -> Result<u16> {
    let port: u16 = raw
        .parse()
        .map_err(|_| ArmadaError::InvalidState(format!("invalid port '{raw}'")))?;
    if port == 0 {
        return Err(ArmadaError::InvalidState("port must be 1..=65535".into()));
    }
    Ok(port)
}

async fn lookup_host_prefer_v4(host: &str, port: u16) -> Option<SocketAddr> {
    let res = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .ok()?
    .ok()?;
    let mut first_v6 = None;
    for addr in res {
        if addr.is_ipv4() {
            return Some(addr);
        }
        if first_v6.is_none() {
            first_v6 = Some(addr);
        }
    }
    first_v6
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tokio::net::UnixListener;

    #[test]
    fn tailscale_ip_classification() {
        assert!(is_tailscale_ip("100.64.0.1".parse().unwrap()));
        assert!(is_tailscale_ip("100.80.34.26".parse().unwrap()));
        assert!(is_tailscale_ip("100.127.255.254".parse().unwrap()));
        assert!(!is_tailscale_ip("100.100.100.100".parse().unwrap()));
        assert!(!is_tailscale_ip("100.63.255.255".parse().unwrap()));
        assert!(!is_tailscale_ip("100.128.0.1".parse().unwrap()));
        assert!(!is_tailscale_ip("192.168.1.52".parse().unwrap()));
        assert!(!is_tailscale_ip("10.0.0.39".parse().unwrap()));
        assert!(!is_tailscale_ip("127.0.0.1".parse().unwrap()));

        assert!(is_tailscale_ip("fd7a:115c:a1e0::b201:221a".parse().unwrap()));
        assert!(!is_tailscale_ip("fd7a:115c:a1e0::53".parse().unwrap()));
        assert!(!is_tailscale_ip("fe80::1".parse().unwrap()));

        assert_eq!(
            ConnectionTransport::from_ip("100.73.237.55".parse().unwrap()),
            ConnectionTransport::Tailscale
        );
        assert_eq!(
            ConnectionTransport::from_ip("192.168.1.10".parse().unwrap()),
            ConnectionTransport::Lan
        );
    }

    #[test]
    fn parse_tailscale_status_handles_running_stopped_and_peer_sorting() {
        let stopped = parse_tailscale_status_json(r#"{"BackendState":"Stopped"}"#).unwrap();
        assert!(!stopped.available);
        assert!(stopped.peers.is_empty());

        let null_peers = parse_tailscale_status_json(
            r#"{
              "BackendState": "Running",
              "TailscaleIPs": ["100.80.34.26", "fd7a:115c:a1e0::b201:221a"],
              "Self": {"DNSName": "geekom-a7.ide-cherimoya.ts.net."},
              "MagicDNSSuffix": "ide-cherimoya.ts.net",
              "Peer": null
            }"#,
        )
        .unwrap();
        assert!(null_peers.available);
        assert_eq!(null_peers.self_ip, Some("100.80.34.26".parse().unwrap()));
        assert_eq!(null_peers.dns_name.as_deref(), Some("geekom-a7.ide-cherimoya.ts.net"));
        assert_eq!(null_peers.magic_dns_suffix.as_deref(), Some("ide-cherimoya.ts.net"));
        assert!(null_peers.peers.is_empty());

        let running = parse_tailscale_status_json(
            r#"{
              "BackendState": "Running",
              "TailscaleIPs": ["100.80.34.26"],
              "Self": {
                "DNSName": "geekom-a7.ide-cherimoya.ts.net.",
                "TailscaleIPs": ["100.80.34.26"]
              },
              "CurrentTailnet": {"MagicDNSSuffix": "ide-cherimoya.ts.net."},
              "Peer": {
                "offline": {
                  "HostName": "offline-box",
                  "OS": "linux",
                  "TailscaleIPs": ["100.90.0.1"],
                  "Online": false,
                  "Active": false
                },
                "win": {
                  "HostName": "win-pc",
                  "OS": "windows",
                  "TailscaleIPs": ["100.90.0.2"],
                  "Online": true,
                  "Active": false
                },
                "phone": {
                  "HostName": "Galaxian24",
                  "DNSName": "galaxian24.ide-cherimoya.ts.net.",
                  "OS": "android",
                  "TailscaleIPs": ["100.73.237.55", "fd7a:115c:a1e0::1501:ed37"],
                  "Online": true,
                  "Active": true
                },
                "self_dup": {
                  "HostName": "geekom-a7",
                  "OS": "linux",
                  "TailscaleIPs": ["100.80.34.26"],
                  "Online": true,
                  "Active": true
                },
                "laptop": {
                  "HostName": "laughingman",
                  "OS": "linux",
                  "TailscaleIPs": ["100.70.189.105"],
                  "Online": true,
                  "Active": false
                }
              }
            }"#,
        )
        .unwrap();
        assert!(running.available);
        assert_eq!(running.peers.len(), 3);
        assert_eq!(running.peers[0].host_name, "Galaxian24");
        assert_eq!(running.peers[1].host_name, "laughingman");
        assert_eq!(running.peers[2].host_name, "win-pc");
        assert_eq!(
            running.effective_probe_targets(51717),
            vec![
                "100.73.237.55:51717".parse().unwrap(),
                "100.70.189.105:51717".parse().unwrap(),
                "100.90.0.2:51717".parse().unwrap(),
            ]
        );
    }

    #[tokio::test]
    async fn query_localapi_socket_parses_http_json() {
        let dir = TempDir::new().unwrap();
        let sock_path = dir.path().join("tailscaled.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let srv = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await.unwrap();
            let body = r#"{"BackendState":"Running","TailscaleIPs":["100.80.34.26"],"Self":{"DNSName":"box.ts.net."},"MagicDNSSuffix":"ts.net","Peer":{"p1":{"HostName":"phone","OS":"android","TailscaleIPs":["100.73.237.55"],"Online":true,"Active":true}}}"#;
            let resp = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
        });

        let snap = query_localapi_socket(&sock_path).await.unwrap();
        srv.await.unwrap();
        assert!(snap.available);
        assert_eq!(snap.self_ip, Some("100.80.34.26".parse().unwrap()));
        assert_eq!(snap.peers.len(), 1);
        assert_eq!(snap.peers[0].ip, "100.73.237.55".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn candidate_address_ordering_prefers_lan_then_tailscale() {
        let disc = vec![
            "100.73.237.55:51716".parse().unwrap(),
            "192.168.1.20:51716".parse().unwrap(),
        ];
        let known = vec![
            "100.73.237.55:51716".parse().unwrap(),
            "192.168.1.19:51716".parse().unwrap(),
        ];
        let ts_addr = Some("100.73.237.99:51716".parse().unwrap());

        let with_ts = sort_candidate_addresses(&disc, &known, ts_addr, true);
        assert_eq!(
            with_ts,
            vec![
                "192.168.1.20:51716".parse().unwrap(),
                "192.168.1.19:51716".parse().unwrap(),
                "100.73.237.55:51716".parse().unwrap(),
                "100.73.237.99:51716".parse().unwrap(),
            ]
        );

        let lan_only = sort_candidate_addresses(&disc, &known, ts_addr, false);
        assert_eq!(
            lan_only,
            vec![
                "192.168.1.20:51716".parse().unwrap(),
                "192.168.1.19:51716".parse().unwrap(),
            ]
        );
    }

    #[tokio::test]
    async fn resolve_connect_target_supports_default_port_and_localhost() {
        assert_eq!(
            resolve_connect_target("100.73.237.55", 51716, None)
                .await
                .unwrap(),
            "100.73.237.55:51716".parse().unwrap()
        );
        assert_eq!(
            resolve_connect_target("100.73.237.55:52000", 51716, None)
                .await
                .unwrap(),
            "100.73.237.55:52000".parse().unwrap()
        );
        assert_eq!(
            resolve_connect_target("[fd7a:115c:a1e0::1501:ed37]", 51716, None)
                .await
                .unwrap(),
            "[fd7a:115c:a1e0::1501:ed37]:51716".parse().unwrap()
        );
        let localhost = resolve_connect_target("localhost", 51716, Some("example.ts.net"))
            .await
            .unwrap();
        assert_eq!(localhost.port(), 51716);
        assert!(resolve_connect_target("invalid host:0", 51716, None).await.is_err());
    }
}
