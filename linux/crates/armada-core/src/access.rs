use std::collections::HashSet;
use std::net::SocketAddr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ArmadaError, Result};
use crate::protocol::DEFAULT_TCP_PORT;
use crate::tailscale::{is_tailscale_ip, validate_connect_target_syntax, ConnectionTransport};

pub const MAX_ACCESS_METHODS: usize = 16;
pub const MAX_ACCESS_LABEL_CHARS: usize = 64;
pub const AUTO_LAN_ROUTE_ID: &str = "auto:lan";
pub const AUTO_TAILSCALE_ROUTE_ID: &str = "auto:tailscale";
pub const RELAY_ROUTE_PREFIX: &str = "relay:";

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMethodKind {
    Lan,
    Tailscale,
    Custom,
    Relay,
}

impl AccessMethodKind {
    pub fn transport(self) -> ConnectionTransport {
        match self {
            Self::Lan => ConnectionTransport::Lan,
            Self::Tailscale => ConnectionTransport::Tailscale,
            Self::Custom => ConnectionTransport::Lan,
            Self::Relay => ConnectionTransport::Relay,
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

impl PeerAccessConfig {
    pub fn normalize_and_validate(
        mut self,
        local_device_id: &str,
        target_device_id: &str,
        paired_ids: &HashSet<String>,
    ) -> Result<Self> {
        if self.access_methods.len() > MAX_ACCESS_METHODS {
            return Err(ArmadaError::InvalidState(format!(
                "at most {MAX_ACCESS_METHODS} access methods are allowed per device"
            )));
        }

        let mut seen_ids = HashSet::new();
        let mut normalized = Vec::with_capacity(self.access_methods.len());

        for mut method in self.access_methods.drain(..) {
            let trimmed_id = method.id.trim();
            method.id = if trimmed_id.is_empty() {
                Uuid::new_v4().to_string()
            } else {
                trimmed_id.to_string()
            };
            if method.id == AUTO_LAN_ROUTE_ID
                || method.id == AUTO_TAILSCALE_ROUTE_ID
                || method.id.starts_with(RELAY_ROUTE_PREFIX)
            {
                return Err(ArmadaError::InvalidState(format!(
                    "reserved access method id '{}'",
                    method.id
                )));
            }
            if !seen_ids.insert(method.id.clone()) {
                return Err(ArmadaError::InvalidState(format!(
                    "duplicate access method id '{}'",
                    method.id
                )));
            }

            method.label = method.label.and_then(|raw| {
                let cleaned: String = raw
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                let trimmed = cleaned.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.chars().take(MAX_ACCESS_LABEL_CHARS).collect())
                }
            });

            match method.kind {
                AccessMethodKind::Lan | AccessMethodKind::Tailscale | AccessMethodKind::Custom => {
                    let addr = method
                        .address
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ArmadaError::InvalidState(
                                "direct access method requires an address".into(),
                            )
                        })?;
                    validate_connect_target_syntax(addr, DEFAULT_TCP_PORT)?;
                    method.address = Some(addr.to_string());
                    method.relay_device_id = None;
                }
                AccessMethodKind::Relay => {
                    let relay_id = method
                        .relay_device_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ArmadaError::InvalidState(
                                "relay access method requires a relay_device_id".into(),
                            )
                        })?;
                    if relay_id == local_device_id {
                        return Err(ArmadaError::InvalidState(
                            "cannot relay a device through this machine itself".into(),
                        ));
                    }
                    if relay_id == target_device_id {
                        return Err(ArmadaError::InvalidState(
                            "cannot relay a device through itself".into(),
                        ));
                    }
                    if !paired_ids.contains(relay_id) {
                        return Err(ArmadaError::InvalidState(format!(
                            "relay device '{relay_id}' is not paired"
                        )));
                    }
                    method.relay_device_id = Some(relay_id.to_string());
                    method.address = None;
                }
            }

            normalized.push(method);
        }

        self.access_methods = normalized;

        self.preferred_access_method_id = self.preferred_access_method_id.and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed == "auto" {
                return None;
            }
            if trimmed == AUTO_LAN_ROUTE_ID || trimmed == AUTO_TAILSCALE_ROUTE_ID {
                return Some(trimmed.to_string());
            }
            if let Some(relay_id) = trimmed.strip_prefix(RELAY_ROUTE_PREFIX) {
                if !relay_id.is_empty()
                    && relay_id != local_device_id
                    && relay_id != target_device_id
                    && paired_ids.contains(relay_id)
                {
                    return Some(trimmed.to_string());
                }
                return None;
            }
            if self
                .access_methods
                .iter()
                .any(|m| m.id == trimmed && m.enabled)
            {
                Some(trimmed.to_string())
            } else {
                None
            }
        });

        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedRoute {
    Direct {
        addr_str: String,
        resolved: Option<SocketAddr>,
        method_id: String,
        kind: AccessMethodKind,
        transport_hint: ConnectionTransport,
    },
    Relay {
        relay_device_id: String,
        method_id: String,
    },
}

impl PlannedRoute {
    pub fn method_id(&self) -> &str {
        match self {
            Self::Direct { method_id, .. } | Self::Relay { method_id, .. } => method_id,
        }
    }

    pub fn transport_hint(&self) -> ConnectionTransport {
        match self {
            Self::Direct { transport_hint, .. } => *transport_hint,
            Self::Relay { .. } => ConnectionTransport::Relay,
        }
    }
}

fn direct_transport_hint(kind: AccessMethodKind, addr_str: &str) -> ConnectionTransport {
    match kind {
        AccessMethodKind::Tailscale => ConnectionTransport::Tailscale,
        AccessMethodKind::Lan => ConnectionTransport::Lan,
        AccessMethodKind::Custom => {
            let host = strip_port_for_ip_check(addr_str);
            if let Ok(ip) = host.parse::<std::net::IpAddr>() {
                ConnectionTransport::from_ip(ip)
            } else {
                ConnectionTransport::Lan
            }
        }
        AccessMethodKind::Relay => ConnectionTransport::Relay,
    }
}

fn strip_port_for_ip_check(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('[') {
        return inner.split(']').next().unwrap_or(trimmed);
    }
    match trimmed.rsplit_once(':') {
        Some((h, _)) if !h.contains(':') => h,
        _ => trimmed,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn plan_connection_routes(
    config: &PeerAccessConfig,
    discovered: &[SocketAddr],
    known: &[SocketAddr],
    tailscale_addr: Option<SocketAddr>,
    available_relay_peers: &[String],
    tailscale_available: bool,
    enable_tailscale_global: bool,
    override_route_id: Option<&str>,
) -> Vec<PlannedRoute> {
    let mut disc_lan = Vec::new();
    let mut disc_ts = Vec::new();
    for &addr in discovered {
        if is_tailscale_ip(addr.ip()) {
            disc_ts.push(addr);
        } else {
            disc_lan.push(addr);
        }
    }

    let mut known_lan = Vec::new();
    let mut known_ts = Vec::new();
    for &addr in known {
        if is_tailscale_ip(addr.ip()) {
            known_ts.push(addr);
        } else {
            known_lan.push(addr);
        }
    }
    if let Some(ts) = tailscale_addr {
        if is_tailscale_ip(ts.ip()) {
            if !known_ts.contains(&ts) {
                known_ts.push(ts);
            }
        } else if !known_lan.contains(&ts) {
            known_lan.push(ts);
        }
    }

    let mut saved_lan = Vec::new();
    let mut saved_custom_lan = Vec::new();
    let mut saved_custom_ts = Vec::new();
    let mut saved_ts = Vec::new();
    let mut saved_relay = Vec::new();

    for m in &config.access_methods {
        if !m.enabled {
            continue;
        }
        match m.kind {
            AccessMethodKind::Lan => {
                if let Some(addr) = &m.address {
                    saved_lan.push(PlannedRoute::Direct {
                        addr_str: addr.clone(),
                        resolved: addr.parse::<SocketAddr>().ok(),
                        method_id: m.id.clone(),
                        kind: AccessMethodKind::Lan,
                        transport_hint: ConnectionTransport::Lan,
                    });
                }
            }
            AccessMethodKind::Tailscale => {
                if enable_tailscale_global {
                    if let Some(addr) = &m.address {
                        saved_ts.push(PlannedRoute::Direct {
                            addr_str: addr.clone(),
                            resolved: addr.parse::<SocketAddr>().ok(),
                            method_id: m.id.clone(),
                            kind: AccessMethodKind::Tailscale,
                            transport_hint: ConnectionTransport::Tailscale,
                        });
                    }
                }
            }
            AccessMethodKind::Custom => {
                if let Some(addr) = &m.address {
                    let hint = direct_transport_hint(AccessMethodKind::Custom, addr);
                    if hint == ConnectionTransport::Tailscale && !enable_tailscale_global {
                        continue;
                    }
                    let route = PlannedRoute::Direct {
                        addr_str: addr.clone(),
                        resolved: addr.parse::<SocketAddr>().ok(),
                        method_id: m.id.clone(),
                        kind: AccessMethodKind::Custom,
                        transport_hint: hint,
                    };
                    if hint == ConnectionTransport::Tailscale {
                        saved_custom_ts.push(route);
                    } else {
                        saved_custom_lan.push(route);
                    }
                }
            }
            AccessMethodKind::Relay => {
                if let Some(rid) = &m.relay_device_id {
                    saved_relay.push(PlannedRoute::Relay {
                        relay_device_id: rid.clone(),
                        method_id: m.id.clone(),
                    });
                }
            }
        }
    }

    let mut auto_lan = Vec::new();
    if config.allow_auto_lan {
        for addr in disc_lan.into_iter().chain(known_lan.into_iter()) {
            auto_lan.push(PlannedRoute::Direct {
                addr_str: addr.to_string(),
                resolved: Some(addr),
                method_id: AUTO_LAN_ROUTE_ID.to_string(),
                kind: AccessMethodKind::Lan,
                transport_hint: ConnectionTransport::Lan,
            });
        }
    }

    let mut auto_ts_primary = Vec::new();
    if config.allow_auto_tailscale && enable_tailscale_global && tailscale_available {
        for addr in disc_ts.into_iter().chain(known_ts.into_iter()) {
            auto_ts_primary.push(PlannedRoute::Direct {
                addr_str: addr.to_string(),
                resolved: Some(addr),
                method_id: AUTO_TAILSCALE_ROUTE_ID.to_string(),
                kind: AccessMethodKind::Tailscale,
                transport_hint: ConnectionTransport::Tailscale,
            });
        }
    }

    let mut auto_relays = Vec::new();
    if config.allow_auto_relay {
        for rid in available_relay_peers {
            auto_relays.push(PlannedRoute::Relay {
                relay_device_id: rid.clone(),
                method_id: format!("{RELAY_ROUTE_PREFIX}{rid}"),
            });
        }
    }

    // Prioritize live advertised saved relays before unverified saved relays
    let (mut live_saved_relays, mut other_saved_relays): (Vec<_>, Vec<_>) = saved_relay
        .into_iter()
        .partition(|r| match r {
            PlannedRoute::Relay { relay_device_id, .. } => {
                available_relay_peers.contains(relay_device_id)
            }
            _ => false,
        });

    let mut out = Vec::new();
    let mut seen_direct = HashSet::new();
    let mut seen_relays = HashSet::new();

    let mut push_unique = |route: PlannedRoute| match &route {
        PlannedRoute::Direct {
            addr_str, resolved, ..
        } => {
            let key = resolved
                .map(|s| s.to_string())
                .unwrap_or_else(|| addr_str.trim().to_ascii_lowercase());
            if seen_direct.insert(key) {
                out.push(route);
            }
        }
        PlannedRoute::Relay {
            relay_device_id, ..
        } => {
            if seen_relays.insert(relay_device_id.clone()) {
                out.push(route);
            }
        }
    };

    let target_pref = override_route_id.or(config.preferred_access_method_id.as_deref());

    if let Some(pref) = target_pref {
        if pref == AUTO_LAN_ROUTE_ID {
            for r in auto_lan.iter().cloned() {
                push_unique(r);
            }
        } else if pref == AUTO_TAILSCALE_ROUTE_ID {
            for r in auto_ts_primary.iter().cloned() {
                push_unique(r);
            }
            for r in saved_ts.iter().cloned() {
                push_unique(r);
            }
            for r in saved_custom_ts.iter().cloned() {
                push_unique(r);
            }
        } else if let Some(relay_id) = pref.strip_prefix(RELAY_ROUTE_PREFIX) {
            push_unique(PlannedRoute::Relay {
                relay_device_id: relay_id.to_string(),
                method_id: pref.to_string(),
            });
        } else if let Some(method) = config.access_methods.iter().find(|m| m.id == pref) {
            match method.kind {
                AccessMethodKind::Lan | AccessMethodKind::Tailscale | AccessMethodKind::Custom => {
                    if let Some(addr) = &method.address {
                        let hint = direct_transport_hint(method.kind, addr);
                        if hint != ConnectionTransport::Tailscale || enable_tailscale_global {
                            push_unique(PlannedRoute::Direct {
                                addr_str: addr.clone(),
                                resolved: addr.parse::<SocketAddr>().ok(),
                                method_id: method.id.clone(),
                                kind: method.kind,
                                transport_hint: hint,
                            });
                        }
                    }
                }
                AccessMethodKind::Relay => {
                    if let Some(rid) = &method.relay_device_id {
                        push_unique(PlannedRoute::Relay {
                            relay_device_id: rid.clone(),
                            method_id: method.id.clone(),
                        });
                    }
                }
            }
        }
        // If explicit one-shot override was given, still append fallback routes after it.
    }

    // Default Auto order: LAN -> Custom LAN -> Tailscale (when available) -> Relays -> Fallback saved Tailscale
    for r in auto_lan {
        if matches!(&r, PlannedRoute::Direct { method_id, .. } if method_id == AUTO_LAN_ROUTE_ID) {
            push_unique(r);
        }
    }
    for r in saved_lan {
        push_unique(r);
    }
    for r in saved_custom_lan {
        push_unique(r);
    }
    if tailscale_available && enable_tailscale_global {
        for r in auto_ts_primary {
            push_unique(r);
        }
        for r in saved_ts.drain(..) {
            push_unique(r);
        }
        for r in saved_custom_ts.drain(..) {
            push_unique(r);
        }
    }
    for r in live_saved_relays.drain(..) {
        push_unique(r);
    }
    for r in auto_relays {
        push_unique(r);
    }
    for r in other_saved_relays.drain(..) {
        push_unique(r);
    }
    if enable_tailscale_global && !tailscale_available {
        for r in saved_ts {
            push_unique(r);
        }
        for r in saved_custom_ts {
            push_unique(r);
        }
    }

    out
}

/// Returns true if auto-upgrading from `current_transport` to `candidate_transport` is permitted.
pub fn should_auto_upgrade(
    config: &PeerAccessConfig,
    current_transport: ConnectionTransport,
    current_method_id: Option<&str>,
    candidate_transport: ConnectionTransport,
) -> bool {
    if candidate_transport.priority_rank() >= current_transport.priority_rank() {
        return false;
    }
    if candidate_transport == ConnectionTransport::Lan && !config.allow_auto_lan {
        return false;
    }
    if candidate_transport == ConnectionTransport::Tailscale && !config.allow_auto_tailscale {
        return false;
    }
    if let Some(pref) = config.preferred_access_method_id.as_deref() {
        if pref != AUTO_LAN_ROUTE_ID {
            // If currently on the pinned preferred route (or any pinned non-auto-lan route), don't bounce off it.
            if current_method_id == Some(pref) {
                return false;
            }
            if pref == AUTO_TAILSCALE_ROUTE_ID && current_transport == ConnectionTransport::Tailscale {
                return false;
            }
            if pref.starts_with(RELAY_ROUTE_PREFIX) && current_transport == ConnectionTransport::Relay {
                return false;
            }
            if let Some(m) = config.access_methods.iter().find(|m| m.id == pref && m.enabled) {
                if m.kind.transport() == current_transport {
                    return false;
                }
            }
        }
    }
    true
}

/// Returns true if an active connection is still permitted by `config` (matching either
/// an enabled saved access method or the corresponding automatic route toggle).
pub fn is_active_connection_allowed(
    config: &PeerAccessConfig,
    transport: ConnectionTransport,
    direct_addr: Option<SocketAddr>,
    relay_device_id: Option<&str>,
) -> bool {
    match transport {
        ConnectionTransport::Lan => {
            if config.allow_auto_lan {
                return true;
            }
            if let Some(addr) = direct_addr {
                let addr_str = addr.to_string();
                let ip_str = addr.ip().to_string();
                return config.access_methods.iter().any(|m| {
                    m.enabled
                        && matches!(m.kind, AccessMethodKind::Lan | AccessMethodKind::Custom)
                        && m.address.as_deref().is_some_and(|a| {
                            a.eq_ignore_ascii_case(&addr_str)
                                || (addr.port() == DEFAULT_TCP_PORT && a.eq_ignore_ascii_case(&ip_str))
                        })
                });
            }
            false
        }
        ConnectionTransport::Tailscale => {
            if config.allow_auto_tailscale {
                return true;
            }
            if let Some(addr) = direct_addr {
                let addr_str = addr.to_string();
                let ip_str = addr.ip().to_string();
                return config.access_methods.iter().any(|m| {
                    m.enabled
                        && matches!(m.kind, AccessMethodKind::Tailscale | AccessMethodKind::Custom)
                        && m.address.as_deref().is_some_and(|a| {
                            a.eq_ignore_ascii_case(&addr_str)
                                || (addr.port() == DEFAULT_TCP_PORT && a.eq_ignore_ascii_case(&ip_str))
                        })
                });
            }
            false
        }
        ConnectionTransport::Relay => {
            if config.allow_auto_relay {
                return true;
            }
            if let Some(rid) = relay_device_id {
                return config.access_methods.iter().any(|m| {
                    m.enabled
                        && m.kind == AccessMethodKind::Relay
                        && m.relay_device_id.as_deref() == Some(rid)
                });
            }
            false
        }
    }
}

pub fn infer_active_method_id(
    config: &PeerAccessConfig,
    transport: ConnectionTransport,
    remote_addr: Option<SocketAddr>,
    relay_device_id: Option<&str>,
) -> String {
    match transport {
        ConnectionTransport::Relay => {
            if let Some(rid) = relay_device_id {
                if let Some(m) = config
                    .access_methods
                    .iter()
                    .find(|m| m.enabled && m.kind == AccessMethodKind::Relay && m.relay_device_id.as_deref() == Some(rid))
                {
                    return m.id.clone();
                }
                return format!("{RELAY_ROUTE_PREFIX}{rid}");
            }
            "relay:unknown".to_string()
        }
        ConnectionTransport::Lan | ConnectionTransport::Tailscale => {
            if let Some(addr) = remote_addr {
                let addr_str = addr.to_string();
                let ip_str = addr.ip().to_string();
                if let Some(m) = config.access_methods.iter().find(|m| {
                    m.enabled
                        && m.kind != AccessMethodKind::Relay
                        && m.address.as_deref().is_some_and(|a| {
                            a.eq_ignore_ascii_case(&addr_str)
                                || (addr.port() == DEFAULT_TCP_PORT && a.eq_ignore_ascii_case(&ip_str))
                        })
                }) {
                    return m.id.clone();
                }
            }
            if transport == ConnectionTransport::Tailscale {
                AUTO_TAILSCALE_ROUTE_ID.to_string()
            } else {
                AUTO_LAN_ROUTE_ID.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_validate_checks_constraints() {
        let paired: HashSet<String> = ["relay-1".into(), "target".into()].into_iter().collect();
        let cfg = PeerAccessConfig {
            access_methods: vec![
                AccessMethod {
                    id: "".into(),
                    kind: AccessMethodKind::Lan,
                    label: Some("  Home Wi-Fi \n ".into()),
                    address: Some("192.168.1.50:51716".into()),
                    relay_device_id: Some("ignored".into()),
                    enabled: true,
                },
                AccessMethod {
                    id: "m-relay".into(),
                    kind: AccessMethodKind::Relay,
                    label: Some("Via Laptop".into()),
                    address: Some("10.0.0.1".into()),
                    relay_device_id: Some("relay-1".into()),
                    enabled: true,
                },
            ],
            preferred_access_method_id: Some("missing-id".into()),
            allow_auto_lan: true,
            allow_auto_tailscale: true,
            allow_auto_relay: true,
        };
        let norm = cfg
            .normalize_and_validate("local", "target", &paired)
            .unwrap();
        assert_eq!(norm.access_methods.len(), 2);
        assert!(!norm.access_methods[0].id.is_empty());
        assert_eq!(norm.access_methods[0].label.as_deref(), Some("Home Wi-Fi"));
        assert_eq!(norm.access_methods[0].relay_device_id, None);
        assert_eq!(norm.access_methods[1].address, None);
        assert_eq!(norm.preferred_access_method_id, None);

        // Self-relay rejected
        let self_relay = PeerAccessConfig {
            access_methods: vec![AccessMethod {
                id: "r".into(),
                kind: AccessMethodKind::Relay,
                label: None,
                address: None,
                relay_device_id: Some("local".into()),
                enabled: true,
            }],
            ..Default::default()
        };
        assert!(self_relay
            .normalize_and_validate("local", "target", &paired)
            .is_err());

        // Target-as-relay rejected
        let target_relay = PeerAccessConfig {
            access_methods: vec![AccessMethod {
                id: "r".into(),
                kind: AccessMethodKind::Relay,
                label: None,
                address: None,
                relay_device_id: Some("target".into()),
                enabled: true,
            }],
            ..Default::default()
        };
        assert!(target_relay
            .normalize_and_validate("local", "target", &paired)
            .is_err());

        // Unpaired relay rejected
        let unpaired_relay = PeerAccessConfig {
            access_methods: vec![AccessMethod {
                id: "r".into(),
                kind: AccessMethodKind::Relay,
                label: None,
                address: None,
                relay_device_id: Some("stranger".into()),
                enabled: true,
            }],
            ..Default::default()
        };
        assert!(unpaired_relay
            .normalize_and_validate("local", "target", &paired)
            .is_err());

        // Reserved ID rejected
        let reserved = PeerAccessConfig {
            access_methods: vec![AccessMethod {
                id: AUTO_LAN_ROUTE_ID.into(),
                kind: AccessMethodKind::Lan,
                label: None,
                address: Some("192.168.1.5".into()),
                relay_device_id: None,
                enabled: true,
            }],
            ..Default::default()
        };
        assert!(reserved
            .normalize_and_validate("local", "target", &paired)
            .is_err());
    }

    #[test]
    fn route_planner_orders_auto_pinned_and_disabled() {
        let lan_disc: SocketAddr = "192.168.1.10:51716".parse().unwrap();
        let ts_disc: SocketAddr = "100.80.34.26:51716".parse().unwrap();
        let cfg = PeerAccessConfig {
            access_methods: vec![
                AccessMethod {
                    id: "m-lan".into(),
                    kind: AccessMethodKind::Lan,
                    label: Some("Home".into()),
                    address: Some("192.168.1.20:51716".into()),
                    relay_device_id: None,
                    enabled: true,
                },
                AccessMethod {
                    id: "m-ts".into(),
                    kind: AccessMethodKind::Tailscale,
                    label: Some("TS".into()),
                    address: Some("100.70.1.2:51716".into()),
                    relay_device_id: None,
                    enabled: true,
                },
                AccessMethod {
                    id: "m-relay".into(),
                    kind: AccessMethodKind::Relay,
                    label: Some("Laptop".into()),
                    address: None,
                    relay_device_id: Some("laptop-id".into()),
                    enabled: true,
                },
            ],
            preferred_access_method_id: None,
            allow_auto_lan: true,
            allow_auto_tailscale: true,
            allow_auto_relay: true,
        };

        let auto = plan_connection_routes(
            &cfg,
            &[lan_disc, ts_disc],
            &[],
            None,
            &["laptop-id".into(), "other-relay".into()],
            true,
            true,
            None,
        );
        let ids: Vec<_> = auto.iter().map(PlannedRoute::method_id).collect();
        assert_eq!(
            ids,
            vec![
                AUTO_LAN_ROUTE_ID,
                "m-lan",
                AUTO_TAILSCALE_ROUTE_ID,
                "m-ts",
                "m-relay",
                "relay:other-relay",
            ]
        );

        // Pinning relay puts it first while keeping fallbacks
        let mut pinned = cfg.clone();
        pinned.preferred_access_method_id = Some("m-relay".into());
        let planned = plan_connection_routes(
            &pinned,
            &[lan_disc, ts_disc],
            &[],
            None,
            &["laptop-id".into()],
            true,
            true,
            None,
        );
        assert_eq!(planned[0].method_id(), "m-relay");
        assert!(!should_auto_upgrade(
            &pinned,
            ConnectionTransport::Relay,
            Some("m-relay"),
            ConnectionTransport::Lan
        ));
        assert!(should_auto_upgrade(
            &cfg,
            ConnectionTransport::Relay,
            Some("m-relay"),
            ConnectionTransport::Lan
        ));
        assert!(should_auto_upgrade(
            &cfg,
            ConnectionTransport::Relay,
            Some("m-relay"),
            ConnectionTransport::Tailscale
        ));
        assert!(!should_auto_upgrade(
            &cfg,
            ConnectionTransport::Lan,
            Some(AUTO_LAN_ROUTE_ID),
            ConnectionTransport::Tailscale
        ));

        // Tailscale unavailable -> relay tried before unverified saved Tailscale
        let no_ts = plan_connection_routes(
            &cfg,
            &[],
            &[ts_disc],
            None,
            &["laptop-id".into()],
            false,
            true,
            None,
        );
        let no_ts_ids: Vec<_> = no_ts.iter().map(PlannedRoute::method_id).collect();
        assert_eq!(no_ts_ids, vec!["m-lan", "m-relay", "m-ts"]);

        // Disable auto LAN -> discovered LAN skipped
        let mut no_auto_lan = cfg.clone();
        no_auto_lan.allow_auto_lan = false;
        let filtered = plan_connection_routes(
            &no_auto_lan,
            &[lan_disc],
            &[],
            None,
            &[],
            false,
            false,
            None,
        );
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].method_id(), "m-lan");
        assert_eq!(filtered[1].method_id(), "m-relay");
    }
}
