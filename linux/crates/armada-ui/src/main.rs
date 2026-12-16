mod dbus_client;
mod models;
mod sms_ui;
mod ui;
mod updater_worker;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::gio;
use adw::glib;
use adw::prelude::*;
use armada_updater::InstallKind;
use libadwaita as adw;
use tokio::sync::mpsc;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::dbus_client::{spawn_dbus_worker, DaemonCommand, UiEvent};
use crate::ui::UiHandles;
use crate::updater_worker::{spawn_updater_worker, UpdateCommand};

const APP_ID: &str = "com.gammagamma.armada.Desktop";

#[derive(Debug, PartialEq, Eq)]
enum LaunchAction {
    Main,
    Settings,
    Update,
    Messages {
        device_id: String,
    },
    SendFiles {
        device_id: String,
    },
    Sms {
        device_id: Option<String>,
        thread_key: Option<String>,
    },
    QuickReply {
        device_id: String,
        thread_key: String,
    },
}

fn parse_launch_action(args: &[String]) -> LaunchAction {
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--settings" => return LaunchAction::Settings,
            "--update" => return LaunchAction::Update,
            "--messages" => {
                if let Some(did) = args.get(i + 1).filter(|s| !s.starts_with('-')) {
                    return LaunchAction::Messages {
                        device_id: did.clone(),
                    };
                }
            }
            "--send-files" => {
                if let Some(did) = args.get(i + 1).filter(|s| !s.starts_with('-')) {
                    return LaunchAction::SendFiles {
                        device_id: did.clone(),
                    };
                }
            }
            "--open-sms" => {
                if let (Some(did), Some(tk)) = (args.get(i + 1), args.get(i + 2)) {
                    return LaunchAction::Sms {
                        device_id: Some(did.clone()),
                        thread_key: Some(tk.clone()),
                    };
                }
            }
            "--sms" => {
                let did = args.get(i + 1).filter(|s| !s.starts_with('-')).cloned();
                return LaunchAction::Sms {
                    device_id: did,
                    thread_key: None,
                };
            }
            "--quick-reply" => {
                if let (Some(did), Some(tk)) = (args.get(i + 1), args.get(i + 2)) {
                    return LaunchAction::QuickReply {
                        device_id: did.clone(),
                        thread_key: tk.clone(),
                    };
                }
            }
            _ => {}
        }
        i += 1;
    }
    LaunchAction::Main
}

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<DaemonCommand>();
    let (update_cmd_tx, update_cmd_rx) = mpsc::unbounded_channel::<UpdateCommand>();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiEvent>();

    spawn_dbus_worker(cmd_rx, ui_tx.clone());
    spawn_updater_worker(update_cmd_rx, ui_tx);

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let handles_cell: Rc<RefCell<Option<UiHandles>>> = Rc::new(RefCell::new(None));
    let ui_rx_cell = Rc::new(RefCell::new(Some(ui_rx)));
    let relaunch_cell: Rc<RefCell<Option<(PathBuf, InstallKind)>>> = Rc::new(RefCell::new(None));

    let ensure_handles: Rc<dyn Fn(&adw::Application) -> UiHandles> = {
        let handles_cell = handles_cell.clone();
        let ui_rx_cell = ui_rx_cell.clone();
        let cmd_tx = cmd_tx.clone();
        let update_cmd_tx = update_cmd_tx.clone();
        let relaunch_cell = relaunch_cell.clone();
        Rc::new(move |app: &adw::Application| -> UiHandles {
            if let Some(existing) = handles_cell.borrow().clone() {
                return existing;
            }
            adw::gtk::Window::set_default_icon_name(APP_ID);
            if let Some(display) = adw::gtk::gdk::Display::default() {
                let repo_icons = std::path::Path::new(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../packaging/icons"
                ));
                if repo_icons.is_dir() {
                    adw::gtk::IconTheme::for_display(&display).add_search_path(repo_icons);
                }
            }
            let rx = ui_rx_cell
                .borrow_mut()
                .take()
                .expect("ui_rx already consumed");
            let created = ui::init_app(
                app,
                cmd_tx.clone(),
                update_cmd_tx.clone(),
                rx,
                relaunch_cell.clone(),
            );
            *handles_cell.borrow_mut() = Some(created.clone());
            created
        })
    };

    {
        let ensure = ensure_handles.clone();
        app.connect_activate(move |app| {
            let h = ensure(app);
            ui::open_main_window(&h, None);
        });
    }

    app.connect_command_line(move |app, cmd_line| {
        let h = ensure_handles(app);
        let args: Vec<String> = cmd_line
            .arguments()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let startup_id = cmd_line
            .getenv("XDG_ACTIVATION_TOKEN")
            .map(|s| s.to_string());

        match parse_launch_action(&args) {
            LaunchAction::Main => ui::open_main_window(&h, startup_id),
            LaunchAction::Settings => {
                ui::open_main_window_with_action(&h, Some(ui::PendingUiAction::Settings), startup_id)
            }
            LaunchAction::Update => ui::open_main_window_for_update(&h, startup_id),
            LaunchAction::Messages { device_id } => ui::open_main_window_with_action(
                &h,
                Some(ui::PendingUiAction::Messages(device_id)),
                startup_id,
            ),
            LaunchAction::SendFiles { device_id } => ui::open_main_window_with_action(
                &h,
                Some(ui::PendingUiAction::SendFiles(device_id)),
                startup_id,
            ),
            LaunchAction::Sms {
                device_id,
                thread_key,
            } => sms_ui::open_sms_window(&h, device_id, thread_key, startup_id),
            LaunchAction::QuickReply {
                device_id,
                thread_key,
            } => sms_ui::open_quick_reply_window(&h, device_id, thread_key, startup_id),
        }
        glib::ExitCode::SUCCESS
    });

    let exit = app.run();
    *handles_cell.borrow_mut() = None;
    drop(app);
    drop(cmd_tx);
    drop(update_cmd_tx);

    if let Some((path, kind)) = relaunch_cell.borrow_mut().take() {
        info!("relaunching updated armada-ui at {}", path.display());
        let err = armada_updater::relaunch_exec(&path, kind);
        error!("failed to relaunch {}: {err}", path.display());
    }

    exit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_launch_actions() {
        assert_eq!(parse_launch_action(&s(&["armada-ui"])), LaunchAction::Main);
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--settings"])),
            LaunchAction::Settings
        );
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--update"])),
            LaunchAction::Update
        );
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--messages", "dev-1"])),
            LaunchAction::Messages {
                device_id: "dev-1".into()
            }
        );
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--send-files", "dev-2"])),
            LaunchAction::SendFiles {
                device_id: "dev-2".into()
            }
        );
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--sms", "dev-3"])),
            LaunchAction::Sms {
                device_id: Some("dev-3".into()),
                thread_key: None
            }
        );
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--open-sms", "dev-3", "t-9"])),
            LaunchAction::Sms {
                device_id: Some("dev-3".into()),
                thread_key: Some("t-9".into())
            }
        );
        assert_eq!(
            parse_launch_action(&s(&["armada-ui", "--quick-reply", "dev-3", "t-9"])),
            LaunchAction::QuickReply {
                device_id: "dev-3".into(),
                thread_key: "t-9".into()
            }
        );
    }
}
