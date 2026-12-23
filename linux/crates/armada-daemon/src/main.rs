mod dbus_api;
mod notify;
mod settings;
mod sms_store;
mod updater;

use std::path::PathBuf;
use std::sync::Arc;

use armada_core::protocol::{DEFAULT_TCP_PORT, DEFAULT_UDP_PORT};
use armada_core::{ArmadaConfig, ArmadaNode, BatteryProvider, UPowerBatteryProvider};
use clap::Parser;
use tokio::sync::OnceCell;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use zbus::connection::Builder as ConnectionBuilder;

use crate::dbus_api::{spawn_dbus_event_bridge, DaemonDbus, DBUS_BUS_NAME, DBUS_OBJECT_PATH};
use crate::settings::SettingsStore;
use crate::sms_store::SmsDaemonState;
use crate::updater::DaemonUpdaterState;

#[derive(Debug, Parser)]
#[command(name = "armada-daemon", about = "Armada Linux background connectivity daemon")]
struct Args {
    /// Persistent data directory (default: XDG_DATA_HOME/armada)
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Default download directory (default: $HOME/Downloads)
    #[arg(long)]
    download_dir: Option<PathBuf>,

    /// Device name advertised on the network (default: system hostname)
    #[arg(long)]
    name: Option<String>,

    /// TCP listening port for mTLS connections (0 = ephemeral)
    #[arg(long, default_value_t = DEFAULT_TCP_PORT)]
    port: u16,

    /// UDP discovery port (0 = ephemeral)
    #[arg(long, default_value_t = DEFAULT_UDP_PORT)]
    udp_port: u16,

    /// Disable Avahi mDNS discovery
    #[arg(long, default_value_t = false)]
    no_mdns: bool,

    /// Disable UDP discovery fallback
    #[arg(long, default_value_t = false)]
    no_udp: bool,

    /// Disable Tailscale support for this daemon run
    #[arg(long, default_value_t = false)]
    no_tailscale: bool,

    /// Disable peer relay forwarding for this daemon run
    #[arg(long, default_value_t = false)]
    no_relay: bool,
}

fn default_device_name() -> String {
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = h.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(h) = std::env::var("HOSTNAME") {
        let trimmed = h.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "Armada Linux".to_string()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();

    let data_dir = args.data_dir.unwrap_or_else(|| {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("armada")
    });
    let default_dl = dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| data_dir.join("downloads"));
    let settings_store = Arc::new(SettingsStore::load_or_default(
        &data_dir,
        default_device_name(),
        default_dl,
    )?);
    let saved_settings = settings_store.get();

    let download_dir = args.download_dir.unwrap_or(saved_settings.download_dir);
    let device_name = args.name.unwrap_or(saved_settings.device_name);

    let mut config = ArmadaConfig::with_dirs(device_name, data_dir.clone(), download_dir);
    config.tcp_port = args.port;
    config.udp_port = args.udp_port;
    config.enable_mdns = !args.no_mdns;
    config.enable_udp = !args.no_udp;
    config.enable_netlink = true;
    config.enable_tailscale = !args.no_tailscale && saved_settings.enable_tailscale;
    config.allow_peer_relay = !args.no_relay && saved_settings.allow_peer_relay;
    config.message_storage = saved_settings.message_storage;
    config.markdown_dir = saved_settings.markdown_dir;

    let upower = Arc::new(UPowerBatteryProvider::start());
    let battery_provider: Arc<dyn BatteryProvider> = upower.clone();

    let node = Arc::new(ArmadaNode::start(config, Some(battery_provider.clone())).await?);
    let event_rx = node.subscribe();
    let local_info = node.local_info().await;
    info!(
        "armada-daemon started: id={} name={} tcp={} udp={:?}",
        local_info.device_id, local_info.device_name, local_info.tcp_port, local_info.udp_port
    );

    let sms_state = Arc::new(SmsDaemonState::new(SmsDaemonState::default_avatar_dir(&data_dir)));
    let conn_cell = Arc::new(OnceCell::new());
    let notifier_cell = Arc::new(OnceCell::new());
    let updater_state = Arc::new(DaemonUpdaterState::default());

    let dbus_service = DaemonDbus::new(
        conn_cell.clone(),
        node.clone(),
        battery_provider.clone(),
        settings_store.clone(),
        sms_state.clone(),
        notifier_cell.clone(),
        updater_state.clone(),
    );

    let conn = ConnectionBuilder::session()?
        .name(DBUS_BUS_NAME)?
        .serve_at(DBUS_OBJECT_PATH, dbus_service)?
        .build()
        .await?;
    let _ = conn_cell.set(conn.clone());
    info!("registered session D-Bus service {DBUS_BUS_NAME} at {DBUS_OBJECT_PATH}");

    spawn_dbus_event_bridge(
        conn.clone(),
        node.clone(),
        battery_provider,
        event_rx,
        notifier_cell.clone(),
        settings_store,
        sms_state.clone(),
    );

    match crate::notify::Notifier::start(conn.clone(), node.clone(), sms_state).await {
        Ok(n) => {
            let _ = notifier_cell.set(n);
        }
        Err(e) => {
            warn!("desktop notifications unavailable: {e}");
        }
    }

    updater::spawn_daemon_update_checker(conn, notifier_cell, updater_state, data_dir);

    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("received SIGINT, shutting down armada-daemon");
            }
            _ = sigterm.recv() => {
                info!("received SIGTERM, shutting down armada-daemon");
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(e) = tokio::signal::ctrl_c().await {
            warn!("ctrl_c handler error: {e}");
        }
    }

    upower.stop();
    node.shutdown().await;
    Ok(())
}
