use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::access::{AccessMethod, PeerAccessConfig};
use crate::error::Result;
use crate::identity::atomic_write;
use crate::protocol::{normalize_capabilities, now_ms, DeviceType, FormFactor};
use crate::tailscale::is_tailscale_ip;

pub const MAX_KNOWN_ADDRESSES: usize = 5;

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceRecord {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub cert_fingerprint: String,
    #[serde(default)]
    pub cert_pem: Option<String>,
    #[serde(default)]
    pub known_addresses: Vec<SocketAddr>,
    #[serde(default)]
    pub tailscale_address: Option<SocketAddr>,
    pub paired_at_ms: i64,
    #[serde(default)]
    pub last_seen_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_factor: Option<FormFactor>,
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

impl PairedDeviceRecord {
    pub fn access_config(&self) -> PeerAccessConfig {
        PeerAccessConfig {
            access_methods: self.access_methods.clone(),
            preferred_access_method_id: self.preferred_access_method_id.clone(),
            allow_auto_lan: self.allow_auto_lan,
            allow_auto_tailscale: self.allow_auto_tailscale,
            allow_auto_relay: self.allow_auto_relay,
        }
    }

    pub fn set_access_config(&mut self, cfg: PeerAccessConfig) {
        self.access_methods = cfg.access_methods;
        self.preferred_access_method_id = cfg.preferred_access_method_id;
        self.allow_auto_lan = cfg.allow_auto_lan;
        self.allow_auto_tailscale = cfg.allow_auto_tailscale;
        self.allow_auto_relay = cfg.allow_auto_relay;
    }

    pub fn record_address(&mut self, addr: SocketAddr) {
        if is_tailscale_ip(addr.ip()) {
            self.tailscale_address = Some(addr);
        }
        self.known_addresses.retain(|a| *a != addr);
        self.known_addresses.insert(0, addr);
        self.known_addresses.truncate(MAX_KNOWN_ADDRESSES);
        self.last_seen_ms = Some(now_ms());
    }

    pub fn record_tailscale_address(&mut self, addr: SocketAddr) {
        self.tailscale_address = Some(addr);
        self.last_seen_ms = Some(now_ms());
    }

    pub fn record_metadata(
        &mut self,
        device_name: Option<&str>,
        capabilities: Option<Vec<String>>,
        form_factor: Option<FormFactor>,
    ) -> bool {
        let mut changed = false;
        if let Some(name) = device_name {
            if !name.is_empty() && self.device_name != name {
                self.device_name = name.to_string();
                changed = true;
            }
        }
        if let Some(caps) = capabilities {
            let norm = normalize_capabilities(caps);
            if self.capabilities.as_ref() != Some(&norm) {
                self.capabilities = Some(norm);
                changed = true;
            }
        }
        if let Some(ff) = form_factor.and_then(FormFactor::normalize) {
            if self.form_factor != Some(ff) {
                self.form_factor = Some(ff);
                changed = true;
            }
        }
        changed
    }
}

pub trait PairedDeviceStore: Send + Sync {
    fn get(&self, device_id: &str) -> Option<PairedDeviceRecord>;
    fn get_by_fingerprint(&self, fingerprint: &str) -> Option<PairedDeviceRecord>;
    fn list(&self) -> Vec<PairedDeviceRecord>;
    fn is_paired(&self, device_id: &str) -> bool {
        self.get(device_id).is_some()
    }
    fn upsert(&self, record: PairedDeviceRecord) -> Result<()>;
    fn record_address(&self, device_id: &str, addr: SocketAddr) -> Result<()>;
    fn record_tailscale_address(&self, device_id: &str, addr: SocketAddr) -> Result<()>;
    fn record_metadata(
        &self,
        device_id: &str,
        device_name: Option<&str>,
        capabilities: Option<Vec<String>>,
        form_factor: Option<FormFactor>,
    ) -> Result<()>;
    fn update_access_config(
        &self,
        device_id: &str,
        config: PeerAccessConfig,
    ) -> Result<PairedDeviceRecord>;
    fn remove(&self, device_id: &str) -> Result<Option<PairedDeviceRecord>>;
}

pub struct FilePairedDeviceStore {
    path: PathBuf,
    records: RwLock<HashMap<String, PairedDeviceRecord>>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct StoreFile {
    devices: Vec<PairedDeviceRecord>,
}

impl FilePairedDeviceStore {
    pub fn open(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join("paired_devices.json");
        let mut records = HashMap::new();
        if path.exists() {
            let bytes = fs::read(&path)?;
            let parsed: StoreFile = serde_json::from_slice(&bytes)?;
            for dev in parsed.devices {
                records.insert(dev.device_id.clone(), dev);
            }
        }
        Ok(Self {
            path,
            records: RwLock::new(records),
        })
    }

    fn persist_locked(&self, map: &HashMap<String, PairedDeviceRecord>) -> Result<()> {
        let mut devices: Vec<_> = map.values().cloned().collect();
        devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        let json = serde_json::to_vec_pretty(&StoreFile { devices })?;
        atomic_write(&self.path, &json, false)?;
        Ok(())
    }
}

impl PairedDeviceStore for FilePairedDeviceStore {
    fn get(&self, device_id: &str) -> Option<PairedDeviceRecord> {
        self.records
            .read()
            .expect("store lock poisoned")
            .get(device_id)
            .cloned()
    }

    fn get_by_fingerprint(&self, fingerprint: &str) -> Option<PairedDeviceRecord> {
        self.records
            .read()
            .expect("store lock poisoned")
            .values()
            .find(|r| r.cert_fingerprint.eq_ignore_ascii_case(fingerprint))
            .cloned()
    }

    fn list(&self) -> Vec<PairedDeviceRecord> {
        let mut out: Vec<_> = self
            .records
            .read()
            .expect("store lock poisoned")
            .values()
            .cloned()
            .collect();
        out.sort_by(|a, b| a.device_name.cmp(&b.device_name).then(a.device_id.cmp(&b.device_id)));
        out
    }

    fn upsert(&self, record: PairedDeviceRecord) -> Result<()> {
        let mut map = self.records.write().expect("store lock poisoned");
        map.insert(record.device_id.clone(), record);
        self.persist_locked(&map)
    }

    fn record_address(&self, device_id: &str, addr: SocketAddr) -> Result<()> {
        let mut map = self.records.write().expect("store lock poisoned");
        if let Some(rec) = map.get_mut(device_id) {
            rec.record_address(addr);
            self.persist_locked(&map)?;
        }
        Ok(())
    }

    fn record_tailscale_address(&self, device_id: &str, addr: SocketAddr) -> Result<()> {
        let mut map = self.records.write().expect("store lock poisoned");
        if let Some(rec) = map.get_mut(device_id) {
            rec.record_tailscale_address(addr);
            self.persist_locked(&map)?;
        }
        Ok(())
    }

    fn record_metadata(
        &self,
        device_id: &str,
        device_name: Option<&str>,
        capabilities: Option<Vec<String>>,
        form_factor: Option<FormFactor>,
    ) -> Result<()> {
        let mut map = self.records.write().expect("store lock poisoned");
        if let Some(rec) = map.get_mut(device_id) {
            if rec.record_metadata(device_name, capabilities, form_factor) {
                self.persist_locked(&map)?;
            }
        }
        Ok(())
    }

    fn update_access_config(
        &self,
        device_id: &str,
        config: PeerAccessConfig,
    ) -> Result<PairedDeviceRecord> {
        let mut map = self.records.write().expect("store lock poisoned");
        let rec = map.get_mut(device_id).ok_or_else(|| {
            crate::error::ArmadaError::NotPaired(device_id.to_string())
        })?;
        rec.set_access_config(config);
        let cloned = rec.clone();
        self.persist_locked(&map)?;
        Ok(cloned)
    }

    fn remove(&self, device_id: &str) -> Result<Option<PairedDeviceRecord>> {
        let mut map = self.records.write().expect("store lock poisoned");
        let removed = map.remove(device_id);
        if removed.is_some() {
            self.persist_locked(&map)?;
        }
        Ok(removed)
    }
}
