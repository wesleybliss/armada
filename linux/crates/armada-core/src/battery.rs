use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use zbus::fdo::PropertiesProxy;
use zbus::{Connection, Proxy};

use crate::protocol::BatteryState;

pub trait BatteryProvider: Send + Sync {
    fn current(&self) -> BatteryState;
    fn subscribe(&self) -> watch::Receiver<BatteryState>;
}

pub struct StaticBatteryProvider {
    tx: watch::Sender<BatteryState>,
}

impl StaticBatteryProvider {
    pub fn new(initial: BatteryState) -> Self {
        let (tx, _) = watch::channel(initial);
        Self { tx }
    }

    pub fn set(&self, state: BatteryState) {
        let _ = self.tx.send(state);
    }
}

impl BatteryProvider for StaticBatteryProvider {
    fn current(&self) -> BatteryState {
        self.tx.borrow().clone()
    }

    fn subscribe(&self) -> watch::Receiver<BatteryState> {
        self.tx.subscribe()
    }
}

pub struct UPowerBatteryProvider {
    tx: watch::Sender<BatteryState>,
    cancel: CancellationToken,
}

impl UPowerBatteryProvider {
    pub fn start() -> Self {
        let (tx, _) = watch::channel(BatteryState::default());
        let cancel = CancellationToken::new();
        let tx_task = tx.clone();
        let cancel_task = cancel.clone();

        tokio::spawn(async move {
            loop {
                if cancel_task.is_cancelled() {
                    break;
                }
                if let Err(e) = monitor_upower(&tx_task, &cancel_task).await {
                    warn!("upower battery monitoring unavailable: {e}");
                }
                tokio::select! {
                    _ = cancel_task.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
            }
        });

        Self { tx, cancel }
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl BatteryProvider for UPowerBatteryProvider {
    fn current(&self) -> BatteryState {
        self.tx.borrow().clone()
    }

    fn subscribe(&self) -> watch::Receiver<BatteryState> {
        self.tx.subscribe()
    }
}

async fn monitor_upower(
    tx: &watch::Sender<BatteryState>,
    cancel: &CancellationToken,
) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let conn = Connection::system().await?;
    let device_proxy = Proxy::new(
        &conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    )
    .await?;

    let props_proxy = PropertiesProxy::builder(&conn)
        .destination("org.freedesktop.UPower")?
        .path("/org/freedesktop/UPower/devices/DisplayDevice")?
        .build()
        .await?;

    let read_state = || async { read_upower_state(&device_proxy).await };
    if let Ok(state) = read_state().await {
        let _ = tx.send_if_modified(|cur| {
            if *cur != state {
                *cur = state;
                true
            } else {
                false
            }
        });
    }

    let mut changed = props_proxy.receive_properties_changed().await?;
    let mut poll = tokio::time::interval(Duration::from_secs(300));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            Some(_) = changed.next() => {
                if let Ok(state) = read_state().await {
                    let _ = tx.send_if_modified(|cur| {
                        if *cur != state {
                            *cur = state;
                            true
                        } else {
                            false
                        }
                    });
                }
            }
            _ = poll.tick() => {
                if let Ok(state) = read_state().await {
                    let _ = tx.send_if_modified(|cur| {
                        if *cur != state {
                            *cur = state;
                            true
                        } else {
                            false
                        }
                    });
                }
            }
        }
    }

    Ok(())
}

async fn read_upower_state(proxy: &Proxy<'_>) -> zbus::Result<BatteryState> {
    let is_present: bool = proxy.get_property("IsPresent").await.unwrap_or(false);
    if !is_present {
        return Ok(BatteryState {
            level: None,
            is_charging: false,
            is_present: false,
        });
    }
    let percentage: f64 = proxy.get_property("Percentage").await.unwrap_or(0.0);
    let state: u32 = proxy.get_property("State").await.unwrap_or(0);
    // UPower Device State: 1 = Charging, 4 = Fully charged, 5 = Pending charge
    let is_charging = matches!(state, 1 | 4 | 5);
    let level = Some(percentage.round().clamp(0.0, 100.0) as u8);
    debug!("upower read: present={is_present}, level={level:?}, charging={is_charging}, raw_state={state}");
    Ok(BatteryState {
        level,
        is_charging,
        is_present,
    })
}
