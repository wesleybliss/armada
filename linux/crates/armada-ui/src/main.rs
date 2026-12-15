mod dbus_client;
mod models;
mod ui;

use std::cell::RefCell;

use adw::glib;
use adw::prelude::*;
use libadwaita as adw;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

use crate::dbus_client::{spawn_dbus_worker, DaemonCommand, UiEvent};

const APP_ID: &str = "com.gammagamma.armada.Desktop";

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<DaemonCommand>();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiEvent>();

    spawn_dbus_worker(cmd_rx, ui_tx);

    let app = adw::Application::builder().application_id(APP_ID).build();

    let ui_rx_cell = RefCell::new(Some(ui_rx));
    app.connect_activate(move |app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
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
        if let Some(ui_rx) = ui_rx_cell.borrow_mut().take() {
            ui::build_ui(app, cmd_tx.clone(), ui_rx);
        }
    });

    app.run()
}
