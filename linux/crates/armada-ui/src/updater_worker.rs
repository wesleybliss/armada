use armada_updater::{
    build_http_client, check_latest_release, detect_install, download_and_install,
    updates_disabled_by_env, AppUpdateState, FoundPackage, HttpClient, InstallKind,
    UpdateCheckResult, UpdatePhase, CHECK_INTERVAL, CURRENT_VERSION,
};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::dbus_client::UiEvent;

#[derive(Debug, Clone, Copy)]
pub enum UpdateCommand {
    CheckNow,
    Apply,
}

pub fn spawn_updater_worker(
    mut cmd_rx: mpsc::UnboundedReceiver<UpdateCommand>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) {
    std::thread::Builder::new()
        .name("armada-updater".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime for updater worker");

            rt.block_on(async move {
                run_updater_loop(&mut cmd_rx, &ui_tx).await;
            });
        })
        .expect("failed to spawn updater worker thread");
}

async fn run_updater_loop(
    cmd_rx: &mut mpsc::UnboundedReceiver<UpdateCommand>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if updates_disabled_by_env() {
        debug!("ARMADA_NO_UPDATE set: self-updates are disabled");
        run_unsupported_loop(cmd_rx, ui_tx).await;
        return;
    }

    let Some(how) = detect_install().await else {
        debug!("armada-ui is not installed from a self-updatable package");
        run_unsupported_loop(cmd_rx, ui_tx).await;
        return;
    };

    info!("detected self-update install: {} ({})", how.kind.label(), how.path.display());
    let _ = ui_tx.send(UiEvent::UpdateInstallKindDetected(Some(how.kind)));

    let client = match build_http_client(CURRENT_VERSION) {
        Ok(c) => c,
        Err(e) => {
            warn!("failed to initialize updater HTTP client: {e}");
            while let Some(cmd) = cmd_rx.recv().await {
                if matches!(cmd, UpdateCommand::CheckNow) {
                    let _ = ui_tx.send(UiEvent::UpdateCheckFinished {
                        result: UpdateCheckResult::Failed,
                        version: None,
                    });
                }
            }
            return;
        }
    };

    let mut found: Option<FoundPackage> = None;

    // Initial startup check (unless a manual check was already queued).
    let mut initial_manual = false;
    while let Ok(cmd) = cmd_rx.try_recv() {
        if matches!(cmd, UpdateCommand::CheckNow) {
            initial_manual = true;
        }
    }
    perform_check(&client, how.kind, initial_manual, &mut found, ui_tx).await;

    loop {
        let sleep = tokio::time::sleep(CHECK_INTERVAL);
        tokio::pin!(sleep);

        tokio::select! {
            _ = &mut sleep => {
                perform_check(&client, how.kind, false, &mut found, ui_tx).await;
            }
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    None => return,
                    Some(UpdateCommand::CheckNow) => {
                        perform_check(&client, how.kind, true, &mut found, ui_tx).await;
                    }
                    Some(UpdateCommand::Apply) => {
                        let Some(pkg) = found.clone() else {
                            continue;
                        };
                        let _ = ui_tx.send(UiEvent::UpdateStateChanged(Some(AppUpdateState {
                            phase: UpdatePhase::Downloading,
                            version: pkg.version.clone(),
                            message: String::new(),
                        })));
                        let ui_tx_cb = ui_tx.clone();
                        let version_cb = pkg.version.clone();
                        let res = download_and_install(&client, &how, &pkg, move || {
                            let _ = ui_tx_cb.send(UiEvent::UpdateStateChanged(Some(AppUpdateState {
                                phase: UpdatePhase::Installing,
                                version: version_cb,
                                message: String::new(),
                            })));
                        })
                        .await;

                        match res {
                            Ok(()) => {
                                let _ = ui_tx.send(UiEvent::UpdateStateChanged(Some(AppUpdateState {
                                    phase: UpdatePhase::Restart,
                                    version: pkg.version.clone(),
                                    message: String::new(),
                                })));
                                let _ = ui_tx.send(UiEvent::UpdateReadyToRestart {
                                    relaunch_path: how.path.clone(),
                                    kind: how.kind,
                                });
                                return;
                            }
                            Err(e) => {
                                warn!("update install failed: {e}");
                                let _ = ui_tx.send(UiEvent::UpdateStateChanged(Some(AppUpdateState {
                                    phase: UpdatePhase::Failed,
                                    version: pkg.version,
                                    message: e.user_message().to_string(),
                                })));
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn run_unsupported_loop(
    cmd_rx: &mut mpsc::UnboundedReceiver<UpdateCommand>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    let _ = ui_tx.send(UiEvent::UpdateInstallKindDetected(None));
    while let Some(cmd) = cmd_rx.recv().await {
        if matches!(cmd, UpdateCommand::CheckNow) {
            let _ = ui_tx.send(UiEvent::UpdateCheckFinished {
                result: UpdateCheckResult::Unsupported,
                version: None,
            });
        }
    }
}

async fn perform_check(
    client: &HttpClient,
    kind: InstallKind,
    manual: bool,
    found: &mut Option<FoundPackage>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    match check_latest_release(client, kind, CURRENT_VERSION).await {
        Ok(Some(pkg)) => {
            let version = pkg.version.clone();
            *found = Some(pkg);
            let _ = ui_tx.send(UiEvent::UpdateStateChanged(Some(AppUpdateState {
                phase: UpdatePhase::Available,
                version: version.clone(),
                message: String::new(),
            })));
            if manual {
                let _ = ui_tx.send(UiEvent::UpdateCheckFinished {
                    result: UpdateCheckResult::Found,
                    version: Some(version),
                });
            }
        }
        Ok(None) => {
            *found = None;
            let _ = ui_tx.send(UiEvent::UpdateClearedIfAvailable);
            if manual {
                let _ = ui_tx.send(UiEvent::UpdateCheckFinished {
                    result: UpdateCheckResult::Current,
                    version: None,
                });
            }
        }
        Err(e) => {
            debug!("update check failed: {e}");
            if manual {
                let _ = ui_tx.send(UiEvent::UpdateCheckFinished {
                    result: UpdateCheckResult::Failed,
                    version: None,
                });
            }
        }
    }
}
