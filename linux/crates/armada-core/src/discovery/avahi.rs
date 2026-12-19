use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, Mutex, Notify};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, Proxy};

use crate::discovery::{DiscoveredDevice, DiscoveryEvent, DiscoverySource};
use crate::protocol::{
    encode_mdns_caps, normalize_capabilities, parse_mdns_caps, DeviceType, FormFactor,
    MDNS_SERVICE_TYPE,
};

#[derive(Debug, Clone)]
pub struct AvahiConfig {
    pub device_id: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub tcp_port: u16,
    pub fp_prefix: String,
    pub capabilities: Vec<String>,
    pub form_factor: Option<FormFactor>,
}

pub struct AvahiDiscoveryHandle {
    refresh_notify: Arc<Notify>,
    txt_update_notify: Arc<Notify>,
    capabilities: Arc<RwLock<Vec<String>>>,
    cancel: CancellationToken,
}

impl AvahiDiscoveryHandle {
    pub fn trigger_refresh(&self) {
        self.refresh_notify.notify_one();
    }

    pub fn refresh_notifier(&self) -> Arc<Notify> {
        self.refresh_notify.clone()
    }

    pub fn set_capabilities(&self, caps: Vec<String>) {
        *self
            .capabilities
            .write()
            .expect("avahi capabilities lock poisoned") = normalize_capabilities(caps);
        self.txt_update_notify.notify_one();
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

pub fn start_avahi_discovery(
    config: AvahiConfig,
    events_tx: mpsc::Sender<DiscoveryEvent>,
) -> AvahiDiscoveryHandle {
    let refresh_notify = Arc::new(Notify::new());
    let txt_update_notify = Arc::new(Notify::new());
    let capabilities = Arc::new(RwLock::new(normalize_capabilities(&config.capabilities)));
    let cancel = CancellationToken::new();

    let task_cancel = cancel.clone();
    let task_refresh = refresh_notify.clone();
    let task_txt_update = txt_update_notify.clone();
    let task_caps = capabilities.clone();

    tokio::spawn(async move {
        loop {
            if task_cancel.is_cancelled() {
                break;
            }
            if let Err(e) = run_avahi_session(
                &config,
                &events_tx,
                &task_refresh,
                &task_txt_update,
                &task_caps,
                &task_cancel,
            )
            .await
            {
                warn!("avahi mDNS session unavailable/stopped: {e}");
            }
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    });

    AvahiDiscoveryHandle {
        refresh_notify,
        txt_update_notify,
        capabilities,
        cancel,
    }
}

fn build_txt_records(config: &AvahiConfig, capabilities: &[String]) -> Vec<Vec<u8>> {
    let mut txt_records: Vec<Vec<u8>> = vec![
        b"v=1".to_vec(),
        format!("id={}", config.device_id).into_bytes(),
        format!("name={}", config.device_name).into_bytes(),
        format!(
            "type={}",
            match config.device_type {
                DeviceType::Linux => "linux",
                DeviceType::Android => "android",
            }
        )
        .into_bytes(),
        format!("fp={}", config.fp_prefix).into_bytes(),
        format!("caps={}", encode_mdns_caps(capabilities)).into_bytes(),
    ];
    if let Some(form_str) = config.form_factor.and_then(FormFactor::as_wire_str) {
        txt_records.push(format!("form={form_str}").into_bytes());
    }
    txt_records
}

async fn run_avahi_session(
    config: &AvahiConfig,
    events_tx: &mpsc::Sender<DiscoveryEvent>,
    refresh_notify: &Arc<Notify>,
    txt_update_notify: &Arc<Notify>,
    capabilities: &Arc<RwLock<Vec<String>>>,
    cancel: &CancellationToken,
) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let conn = Connection::system().await?;
    let server2 = Proxy::new(&conn, "org.freedesktop.Avahi", "/", "org.freedesktop.Avahi.Server2").await?;

    let entry_group_path: OwnedObjectPath = server2.call("EntryGroupNew", &()).await?;
    let entry_group = Proxy::new(
        &conn,
        "org.freedesktop.Avahi",
        entry_group_path.clone(),
        "org.freedesktop.Avahi.EntryGroup",
    )
    .await?;

    let short_id: String = config.device_id.chars().take(8).collect();
    let service_name = format!("armada-{short_id}");
    let cur_caps = capabilities
        .read()
        .expect("avahi capabilities lock poisoned")
        .clone();
    let txt_records = build_txt_records(config, &cur_caps);

    entry_group
        .call::<_, _, ()>(
            "AddService",
            &(
                -1i32,
                -1i32,
                0u32,
                service_name.as_str(),
                MDNS_SERVICE_TYPE,
                "",
                "",
                config.tcp_port,
                txt_records,
            ),
        )
        .await?;
    entry_group.call::<_, _, ()>("Commit", &()).await?;
    info!(
        "avahi published service {service_name}.{MDNS_SERVICE_TYPE} on port {}",
        config.tcp_port
    );

    let known_names = Arc::new(Mutex::new(HashMap::<String, String>::new()));

    let mut browser = spawn_browser(&conn, &server2, config, events_tx, &known_names).await?;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = browser.call::<_, _, ()>("Free", &()).await;
                let _ = entry_group.call::<_, _, ()>("Free", &()).await;
                break;
            }
            _ = refresh_notify.notified() => {
                debug!("refreshing avahi service browser");
                let _ = browser.call::<_, _, ()>("Free", &()).await;
                browser = spawn_browser(&conn, &server2, config, events_tx, &known_names).await?;
            }
            _ = txt_update_notify.notified() => {
                let next_caps = capabilities
                    .read()
                    .expect("avahi capabilities lock poisoned")
                    .clone();
                let next_txt = build_txt_records(config, &next_caps);
                if let Err(e) = entry_group
                    .call::<_, _, ()>(
                        "UpdateServiceTxt",
                        &(
                            -1i32,
                            -1i32,
                            0u32,
                            service_name.as_str(),
                            MDNS_SERVICE_TYPE,
                            "",
                            next_txt,
                        ),
                    )
                    .await
                {
                    debug!("avahi UpdateServiceTxt failed: {e}");
                }
            }
        }
    }

    Ok(())
}

async fn spawn_browser<'a>(
    conn: &'a Connection,
    server2: &Proxy<'a>,
    config: &AvahiConfig,
    events_tx: &mpsc::Sender<DiscoveryEvent>,
    known_names: &Arc<Mutex<HashMap<String, String>>>,
) -> std::result::Result<Proxy<'a>, Box<dyn std::error::Error + Send + Sync>> {
    let browser_path: OwnedObjectPath = server2
        .call(
            "ServiceBrowserPrepare",
            &(-1i32, -1i32, MDNS_SERVICE_TYPE, "", 0u32),
        )
        .await?;
    let browser = Proxy::new(
        conn,
        "org.freedesktop.Avahi",
        browser_path.clone(),
        "org.freedesktop.Avahi.ServiceBrowser",
    )
    .await?;

    let mut item_new = browser.receive_signal("ItemNew").await?;
    let mut item_remove = browser.receive_signal("ItemRemove").await?;
    browser.call::<_, _, ()>("Start", &()).await?;

    let conn_clone = conn.clone();
    let local_id = config.device_id.clone();
    let events_new = events_tx.clone();
    let known_new = known_names.clone();
    tokio::spawn(async move {
        while let Some(msg) = item_new.next().await {
            let Ok((iface, proto, name, svc_type, domain, _flags)) =
                msg.body().deserialize::<(i32, i32, String, String, String, u32)>()
            else {
                continue;
            };
            let conn_r = conn_clone.clone();
            let local_id_r = local_id.clone();
            let events_r = events_new.clone();
            let known_r = known_new.clone();
            tokio::spawn(async move {
                if let Err(e) = resolve_avahi_service(
                    &conn_r,
                    iface,
                    proto,
                    &name,
                    &svc_type,
                    &domain,
                    &local_id_r,
                    &events_r,
                    &known_r,
                )
                .await
                {
                    debug!("avahi service resolution failed for {name}: {e}");
                }
            });
        }
    });

    let events_rem = events_tx.clone();
    let known_rem = known_names.clone();
    tokio::spawn(async move {
        while let Some(msg) = item_remove.next().await {
            let Ok((_iface, _proto, name, _svc_type, _domain, _flags)) =
                msg.body().deserialize::<(i32, i32, String, String, String, u32)>()
            else {
                continue;
            };
            if let Some(device_id) = known_rem.lock().await.remove(&name) {
                let _ = events_rem
                    .send(DiscoveryEvent::Lost {
                        device_id,
                        source: DiscoverySource::Mdns,
                    })
                    .await;
            }
        }
    });

    Ok(browser)
}

#[allow(clippy::too_many_arguments)]
async fn resolve_avahi_service(
    conn: &Connection,
    iface: i32,
    proto: i32,
    name: &str,
    svc_type: &str,
    domain: &str,
    local_device_id: &str,
    events_tx: &mpsc::Sender<DiscoveryEvent>,
    known_names: &Arc<Mutex<HashMap<String, String>>>,
) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server2 = Proxy::new(conn, "org.freedesktop.Avahi", "/", "org.freedesktop.Avahi.Server2").await?;
    let resolver_path: OwnedObjectPath = server2
        .call(
            "ServiceResolverPrepare",
            &(iface, proto, name, svc_type, domain, -1i32, 0u32),
        )
        .await?;
    let resolver = Proxy::new(
        conn,
        "org.freedesktop.Avahi",
        resolver_path,
        "org.freedesktop.Avahi.ServiceResolver",
    )
    .await?;

    let mut found_stream = resolver.receive_signal("Found").await?;
    let mut failure_stream = resolver.receive_signal("Failure").await?;
    resolver.call::<_, _, ()>("Start", &()).await?;

    let result = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            Some(msg) = found_stream.next() => Some(msg),
            Some(_) = failure_stream.next() => None,
            else => None,
        }
    })
    .await;

    let _ = resolver.call::<_, _, ()>("Free", &()).await;

    if let Ok(Some(msg)) = result {
        if let Ok((_iface, _proto, svc_name, _ty, _dom, _host, _aproto, address, port, txt, _flags)) =
            msg.body().deserialize::<(
                i32,
                i32,
                String,
                String,
                String,
                String,
                i32,
                String,
                u16,
                Vec<Vec<u8>>,
                u32,
            )>()
        {
            let mut meta = HashMap::<String, String>::new();
            for entry in txt {
                if let Ok(s) = std::str::from_utf8(&entry) {
                    if let Some((k, v)) = s.split_once('=') {
                        meta.insert(k.to_string(), v.to_string());
                    }
                }
            }
            let Some(device_id) = meta.get("id").cloned() else {
                return Ok(());
            };
            if device_id == local_device_id {
                return Ok(());
            }
            // Strip zone suffix if any for IpAddr::parse fallback
            let ip_str = address.split('%').next().unwrap_or(&address);
            let Ok(ip) = ip_str.parse::<IpAddr>() else {
                return Ok(());
            };
            // Skip link-local v6 without scope id because direct connect fails without scope id
            if let IpAddr::V6(v6) = ip {
                if v6.is_unicast_link_local() {
                    return Ok(());
                }
            }
            let device_name = meta
                .get("name")
                .cloned()
                .unwrap_or_else(|| svc_name.clone());
            let device_type = match meta.get("type").map(String::as_str) {
                Some("android") => DeviceType::Android,
                _ => DeviceType::Linux,
            };
            let fp_prefix = meta.get("fp").cloned().unwrap_or_default();
            let capabilities = meta.get("caps").map(|raw| parse_mdns_caps(raw));
            let form_factor = meta
                .get("form")
                .and_then(|raw| FormFactor::from_wire_str(raw));
            known_names.lock().await.insert(svc_name, device_id.clone());
            let _ = events_tx
                .send(DiscoveryEvent::Found(DiscoveredDevice {
                    device_id,
                    device_name,
                    device_type,
                    addr: SocketAddr::new(ip, port),
                    fp_prefix,
                    source: DiscoverySource::Mdns,
                    capabilities,
                    form_factor,
                }))
                .await;
        }
    }

    Ok(())
}
