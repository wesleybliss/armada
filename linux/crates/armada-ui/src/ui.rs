use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::gio;
use adw::glib;
use adw::gtk;
use adw::prelude::*;
use armada_updater::{
    update_check_toast, AppUpdateState, InstallKind, UpdateCheckResult, UpdatePhase,
    CURRENT_VERSION,
};
use libadwaita as adw;
use tokio::sync::mpsc;

use crate::dbus_client::{DaemonCommand, UiEvent};
use crate::models::{
    format_bytes, AccessMethod, AccessMethodKind, ConnectionState, ConnectionTransport,
    DaemonSettings, LocalInfo, MessageDirection, MessageRecord, MessageStorageMode, PeerSnapshot,
    PendingPairInfo, TransferDirection, TransferSnapshot, TransferStatus, AUTO_LAN_ROUTE_ID,
    AUTO_TAILSCALE_ROUTE_ID, MAX_TEXT_MESSAGE_BYTES, RELAY_ROUTE_PREFIX,
};
use crate::sms_ui::{self, SmsUiStore};
use crate::updater_worker::UpdateCommand;

#[derive(Clone)]
struct OpenMessagesDialog {
    device_id: String,
    dialog: adw::Dialog,
    title_widget: adw::WindowTitle,
    list_box: gtk::Box,
    scrolled: gtk::ScrolledWindow,
    buffer: gtk::TextBuffer,
    send_btn: gtk::Button,
    last_count: usize,
}

#[derive(Debug, Clone)]
pub enum PendingUiAction {
    Settings,
    Messages(String),
    SendFiles(String),
}

#[derive(Clone)]
struct OpenSettingsDialog {
    dialog: adw::PreferencesDialog,
    dl_row: adw::ActionRow,
    md_dir_row: adw::ActionRow,
    stored_row: adw::ActionRow,
    update_row: adw::ActionRow,
    tailscale_row: adw::SwitchRow,
    relay_row: adw::SwitchRow,
    syncing: Rc<RefCell<bool>>,
    check_updates_btn: gtk::Button,
    install_update_btn: gtk::Button,
}

#[derive(Clone)]
struct OpenDeviceAccessDialog {
    device_id: String,
    dialog: adw::PreferencesDialog,
    page: adw::PreferencesPage,
    summary_group: adw::PreferencesGroup,
    auto_group: adw::PreferencesGroup,
    saved_group: adw::PreferencesGroup,
    summary_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    auto_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    saved_rows: Rc<RefCell<Vec<gtk::Widget>>>,
}

pub struct AppState {
    pub online: bool,
    pub local_info: Option<LocalInfo>,
    pub settings: Option<DaemonSettings>,
    pub devices: Vec<PeerSnapshot>,
    pub transfers: Vec<TransferSnapshot>,
    pub messages: Vec<MessageRecord>,
    pub incoming_pairs: Vec<PendingPairInfo>,
    pub install_kind: Option<InstallKind>,
    pub app_update: Option<AppUpdateState>,
    auto_prompt_update: bool,
    update_confirm_open: bool,
    open_messages: Option<OpenMessagesDialog>,
    open_settings: Option<OpenSettingsDialog>,
    open_device_access: Option<OpenDeviceAccessDialog>,
    pending_action: Option<PendingUiAction>,
    pub sms: SmsUiStore,

    incoming_rows: Vec<gtk::Widget>,
    paired_rows: Vec<gtk::Widget>,
    recent_message_rows: Vec<gtk::Widget>,
    nearby_rows: Vec<gtk::Widget>,
    transfer_rows: Vec<gtk::Widget>,
}

impl AppState {
    fn new() -> Self {
        Self {
            online: false,
            local_info: None,
            settings: None,
            devices: Vec::new(),
            transfers: Vec::new(),
            messages: Vec::new(),
            incoming_pairs: Vec::new(),
            install_kind: None,
            app_update: None,
            auto_prompt_update: false,
            update_confirm_open: false,
            open_messages: None,
            open_settings: None,
            open_device_access: None,
            pending_action: None,
            sms: SmsUiStore::default(),
            incoming_rows: Vec::new(),
            paired_rows: Vec::new(),
            recent_message_rows: Vec::new(),
            nearby_rows: Vec::new(),
            transfer_rows: Vec::new(),
        }
    }

    pub fn peer_name(&self, peer_id: &str) -> String {
        self.devices
            .iter()
            .find(|d| d.device_id == peer_id)
            .map(|d| d.device_name.clone())
            .unwrap_or_else(|| peer_id.to_string())
    }

    pub fn is_peer_authenticated(&self, peer_id: &str) -> bool {
        self.devices
            .iter()
            .any(|d| d.device_id == peer_id && d.state == ConnectionState::ConnectedAuthenticated)
    }
}

#[derive(Clone)]
struct MainWindowHandles {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    window_title: adw::WindowTitle,
    banner: adw::Banner,
    update_banner: adw::Banner,
    discover_btn: gtk::Button,
    connect_ip_btn: gtk::Button,
    info_btn: gtk::Button,
    update_btn: gtk::Button,
    settings_btn: gtk::Button,
    incoming_group: adw::PreferencesGroup,
    paired_group: adw::PreferencesGroup,
    recent_messages_group: adw::PreferencesGroup,
    nearby_group: adw::PreferencesGroup,
    transfers_group: adw::PreferencesGroup,
}

#[derive(Clone)]
pub struct UiHandles {
    pub app: adw::Application,
    main_win: Rc<RefCell<Option<MainWindowHandles>>>,
    pub cmd_tx: mpsc::UnboundedSender<DaemonCommand>,
    pub update_cmd_tx: mpsc::UnboundedSender<UpdateCommand>,
    pub relaunch_target: Rc<RefCell<Option<(PathBuf, InstallKind)>>>,
    pub state: Rc<RefCell<AppState>>,
}

pub fn init_app(
    app: &adw::Application,
    cmd_tx: mpsc::UnboundedSender<DaemonCommand>,
    update_cmd_tx: mpsc::UnboundedSender<UpdateCommand>,
    mut ui_rx: mpsc::UnboundedReceiver<UiEvent>,
    relaunch_target: Rc<RefCell<Option<(PathBuf, InstallKind)>>>,
) -> UiHandles {
    let handles = UiHandles {
        app: app.clone(),
        main_win: Rc::new(RefCell::new(None)),
        cmd_tx,
        update_cmd_tx,
        relaunch_target,
        state: Rc::new(RefCell::new(AppState::new())),
    };

    let handles_loop = handles.clone();
    glib::MainContext::default().spawn_local(async move {
        while let Some(event) = ui_rx.recv().await {
            handle_ui_event(&handles_loop, event);
        }
    });

    handles
}

pub fn open_main_window_for_update(h: &UiHandles, startup_id: Option<String>) {
    open_main_window(h, startup_id);
    let action = {
        let mut st = h.state.borrow_mut();
        match st.app_update.as_ref().map(|u| u.phase) {
            Some(UpdatePhase::Available | UpdatePhase::Failed) => {
                st.auto_prompt_update = false;
                Some(true)
            }
            Some(UpdatePhase::Downloading | UpdatePhase::Installing | UpdatePhase::Restart) => {
                st.auto_prompt_update = false;
                None
            }
            None => {
                st.auto_prompt_update = true;
                Some(false)
            }
        }
    };
    match action {
        Some(true) => show_update_confirm_dialog(h),
        Some(false) => {
            let _ = h.update_cmd_tx.send(UpdateCommand::CheckNow);
        }
        None => {}
    }
}

pub fn open_main_window_with_action(
    h: &UiHandles,
    action: Option<PendingUiAction>,
    startup_id: Option<String>,
) {
    open_main_window(h, startup_id);
    if let Some(act) = action {
        if h.state.borrow().online {
            dispatch_pending_action(h, act);
        } else {
            h.state.borrow_mut().pending_action = Some(act);
        }
    }
}

fn dispatch_pending_action(h: &UiHandles, action: PendingUiAction) {
    match action {
        PendingUiAction::Settings => show_settings_dialog(h),
        PendingUiAction::Messages(device_id) => open_messages_dialog(h, &device_id),
        PendingUiAction::SendFiles(device_id) => {
            let (is_auth, peer_name) = {
                let st = h.state.borrow();
                (
                    st.is_peer_authenticated(&device_id),
                    st.peer_name(&device_id),
                )
            };
            if is_auth {
                open_send_files_dialog(h, &device_id, &peer_name);
            } else {
                show_toast(h, &format!("{peer_name} must be online to send files"));
            }
        }
    }
}

pub fn open_main_window(h: &UiHandles, startup_id: Option<String>) {
    if let Some(existing) = h.main_win.borrow().clone() {
        if let Some(ref tok) = startup_id {
            existing.window.set_startup_id(tok);
        }
        existing.window.present();
        return;
    }

    let window_title = adw::WindowTitle::new("Armada", "Connecting…");

    let discover_btn = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text("Discover nearby devices")
        .sensitive(false)
        .build();

    let connect_ip_btn = gtk::Button::builder()
        .icon_name("network-server-symbolic")
        .tooltip_text("Connect by IP address")
        .sensitive(false)
        .build();

    let info_btn = gtk::Button::builder()
        .icon_name("dialog-information-symbolic")
        .tooltip_text("Local device info")
        .sensitive(false)
        .build();

    let settings_btn = gtk::Button::builder()
        .icon_name("emblem-system-symbolic")
        .tooltip_text("Settings")
        .sensitive(false)
        .build();

    let update_btn = gtk::Button::builder()
        .icon_name("software-update-available-symbolic")
        .tooltip_text("Update available")
        .visible(false)
        .build();

    let header = adw::HeaderBar::builder()
        .title_widget(&window_title)
        .build();
    header.pack_start(&discover_btn);
    header.pack_end(&settings_btn);
    header.pack_end(&update_btn);
    header.pack_end(&info_btn);
    header.pack_end(&connect_ip_btn);

    let banner = adw::Banner::builder()
        .title("Armada background daemon is not running. Start armada-daemon or run systemctl --user start armada-daemon.")
        .button_label("Retry")
        .revealed(true)
        .build();

    let update_banner = adw::Banner::builder()
        .title("An Armada update is available")
        .button_label("Update…")
        .revealed(false)
        .build();

    let incoming_group = adw::PreferencesGroup::builder()
        .title("Incoming Pairing Requests")
        .visible(false)
        .build();

    let paired_group = adw::PreferencesGroup::builder()
        .title("Paired Devices")
        .build();

    let recent_messages_group = adw::PreferencesGroup::builder()
        .title("Recent Messages")
        .visible(false)
        .build();

    let nearby_group = adw::PreferencesGroup::builder()
        .title("Nearby Devices")
        .build();

    let transfers_group = adw::PreferencesGroup::builder()
        .title("File Transfers")
        .build();

    let content_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(20)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    content_box.append(&incoming_group);
    content_box.append(&paired_group);
    content_box.append(&recent_messages_group);
    content_box.append(&nearby_group);
    content_box.append(&transfers_group);

    let clamp = adw::Clamp::builder()
        .maximum_size(640)
        .child(&content_box)
        .build();

    let scrolled = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.add_top_bar(&banner);
    toolbar_view.add_top_bar(&update_banner);
    toolbar_view.set_content(Some(&scrolled));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(&h.app)
        .title("Armada")
        .default_width(680)
        .default_height(620)
        .content(&toast_overlay)
        .build();

    let mw = MainWindowHandles {
        window: window.clone(),
        toast_overlay,
        window_title,
        banner: banner.clone(),
        update_banner: update_banner.clone(),
        discover_btn: discover_btn.clone(),
        connect_ip_btn: connect_ip_btn.clone(),
        info_btn: info_btn.clone(),
        update_btn: update_btn.clone(),
        settings_btn: settings_btn.clone(),
        incoming_group,
        paired_group,
        recent_messages_group,
        nearby_group,
        transfers_group,
    };

    *h.main_win.borrow_mut() = Some(mw.clone());

    {
        let tx = h.cmd_tx.clone();
        banner.connect_button_clicked(move |_| {
            let _ = tx.send(DaemonCommand::Reconnect);
        });
    }
    {
        let h_c = h.clone();
        update_banner.connect_button_clicked(move |_| {
            show_update_confirm_dialog(&h_c);
        });
    }
    {
        let tx = h.cmd_tx.clone();
        discover_btn.connect_clicked(move |_| {
            let _ = tx.send(DaemonCommand::TriggerDiscovery);
        });
    }
    {
        let h_c = h.clone();
        connect_ip_btn.connect_clicked(move |_| {
            show_connect_by_ip_dialog(&h_c);
        });
    }
    {
        let h_c = h.clone();
        info_btn.connect_clicked(move |_| {
            show_local_info_dialog(&h_c);
        });
    }
    {
        let h_c = h.clone();
        update_btn.connect_clicked(move |_| {
            show_update_confirm_dialog(&h_c);
        });
    }
    {
        let h_c = h.clone();
        settings_btn.connect_clicked(move |_| {
            show_settings_dialog(&h_c);
        });
    }
    {
        let h_c = h.clone();
        window.connect_close_request(move |_| {
            let mut st = h_c.state.borrow_mut();
            st.open_messages = None;
            st.open_settings = None;
            st.open_device_access = None;
            st.incoming_rows.clear();
            st.paired_rows.clear();
            st.recent_message_rows.clear();
            st.nearby_rows.clear();
            st.transfer_rows.clear();
            *h_c.main_win.borrow_mut() = None;
            glib::Propagation::Proceed
        });
    }

    sync_main_window_chrome(h);
    sync_update_ui(h);
    render_all(h);

    if let Some(ref tok) = startup_id {
        window.set_startup_id(tok);
    }
    window.present();
}

fn sync_main_window_chrome(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let (online, dev_name) = {
        let st = h.state.borrow();
        (
            st.online,
            st.local_info
                .as_ref()
                .map(|i| i.device_name.clone())
                .unwrap_or_else(|| "Offline".into()),
        )
    };
    mw.banner.set_revealed(!online);
    mw.window_title.set_subtitle(&dev_name);
    mw.discover_btn.set_sensitive(online);
    mw.connect_ip_btn.set_sensitive(online);
    mw.info_btn.set_sensitive(online);
    mw.settings_btn.set_sensitive(online);
}

fn handle_ui_event(h: &UiHandles, event: UiEvent) {
    match event {
        UiEvent::DaemonOnline {
            local_info,
            devices,
            transfers,
            pending_pairs,
            messages,
            settings,
        } => {
            {
                let mut st = h.state.borrow_mut();
                st.online = true;
                st.local_info = Some(local_info.clone());
                st.settings = Some(settings);
                st.devices = devices;
                st.transfers = transfers;
                st.messages = messages;
                st.incoming_pairs = merge_incoming_pairs(&st.devices, Some(pending_pairs));
            }
            sync_main_window_chrome(h);
            render_all(h);
            sync_open_messages_dialog(h);
            sync_open_settings_dialog(h);
            sms_ui::on_daemon_online(h);
            let pending = h.state.borrow_mut().pending_action.take();
            if let Some(act) = pending {
                dispatch_pending_action(h, act);
            }
        }
        UiEvent::DaemonOffline { reason } => {
            tracing::debug!("Daemon offline: {reason}");
            let (open_dialog, open_settings, open_access) = {
                let mut st = h.state.borrow_mut();
                st.online = false;
                st.local_info = None;
                st.settings = None;
                st.devices.clear();
                st.transfers.clear();
                st.messages.clear();
                st.incoming_pairs.clear();
                (
                    st.open_messages.take(),
                    st.open_settings.take(),
                    st.open_device_access.take(),
                )
            };
            if let Some(open) = open_dialog {
                open.dialog.force_close();
            }
            if let Some(open) = open_settings {
                open.dialog.force_close();
            }
            if let Some(open) = open_access {
                open.dialog.force_close();
            }
            sync_main_window_chrome(h);
            render_all(h);
            sms_ui::sync_sms_ui(h, None);
        }
        UiEvent::LocalInfoUpdated(info) => {
            if let Some(mw) = h.main_win.borrow().as_ref() {
                mw.window_title.set_subtitle(&info.device_name);
            }
            h.state.borrow_mut().local_info = Some(info);
            sync_open_settings_dialog(h);
        }
        UiEvent::DevicesUpdated(devices) => {
            {
                let mut st = h.state.borrow_mut();
                st.devices = devices;
                st.incoming_pairs = merge_incoming_pairs(&st.devices, None);
            }
            render_incoming_pairs(h);
            render_paired_devices(h);
            render_recent_messages(h);
            render_nearby_devices(h);
            render_transfers(h);
            sync_open_messages_dialog(h);
            sync_open_device_access_dialog(h);
            sms_ui::sync_sms_ui(h, None);
        }
        UiEvent::TransfersUpdated(transfers) => {
            h.state.borrow_mut().transfers = transfers;
            render_transfers(h);
        }
        UiEvent::MessagesUpdated(messages) => {
            h.state.borrow_mut().messages = messages;
            render_recent_messages(h);
            sync_open_messages_dialog(h);
            sync_open_settings_dialog(h);
        }
        UiEvent::SettingsUpdated(settings) => {
            h.state.borrow_mut().settings = Some(settings);
            sync_open_settings_dialog(h);
        }
        UiEvent::PairingRequested(req) => {
            if req.incoming {
                let mut st = h.state.borrow_mut();
                if let Some(existing) = st
                    .incoming_pairs
                    .iter_mut()
                    .find(|p| p.device_id == req.device_id)
                {
                    *existing = req;
                } else {
                    st.incoming_pairs.push(req);
                }
            }
            render_incoming_pairs(h);
        }
        UiEvent::Notification { title, body } => {
            let notif = gio::Notification::new(&title);
            notif.set_body(Some(&body));
            h.app.send_notification(None, &notif);
            show_toast(h, &format!("{title}: {body}"));
        }
        UiEvent::SmsConversationsUpdated {
            device_id,
            conversations,
        } => {
            h.state
                .borrow_mut()
                .sms
                .conversations_by_device
                .insert(device_id, conversations);
            sms_ui::sync_sms_ui(h, None);
        }
        UiEvent::SmsMessagesUpdated {
            device_id,
            thread_key,
            messages,
        } => {
            h.state
                .borrow_mut()
                .sms
                .messages_by_thread
                .insert((device_id, thread_key), messages);
            sms_ui::sync_sms_ui(h, None);
        }
        UiEvent::SmsCapabilitiesUpdated {
            device_id,
            capabilities,
        } => {
            h.state
                .borrow_mut()
                .sms
                .capabilities_by_device
                .insert(device_id, capabilities);
            sms_ui::sync_sms_ui(h, None);
        }
        UiEvent::SmsReplyFinished {
            device_id,
            thread_key,
            ok,
            error,
        } => {
            sms_ui::sync_sms_ui(h, Some((device_id, thread_key, ok, error)));
        }
        UiEvent::Toast(msg) => {
            show_toast(h, &msg);
        }
        UiEvent::UpdateInstallKindDetected(kind) => {
            h.state.borrow_mut().install_kind = kind;
            sync_open_settings_dialog(h);
        }
        UiEvent::UpdateStateChanged(next) => {
            let should_prompt = {
                let mut st = h.state.borrow_mut();
                st.app_update = next.clone();
                if st.auto_prompt_update
                    && matches!(
                        next.as_ref().map(|u| u.phase),
                        Some(UpdatePhase::Available | UpdatePhase::Failed)
                    )
                {
                    st.auto_prompt_update = false;
                    true
                } else {
                    false
                }
            };
            sync_update_ui(h);
            if should_prompt {
                show_update_confirm_dialog(h);
            }
        }
        UiEvent::UpdateClearedIfAvailable => {
            let changed = {
                let mut st = h.state.borrow_mut();
                if st
                    .app_update
                    .as_ref()
                    .is_some_and(|u| u.phase == UpdatePhase::Available)
                {
                    st.app_update = None;
                    true
                } else {
                    false
                }
            };
            if changed {
                sync_update_ui(h);
            }
        }
        UiEvent::UpdateCheckFinished { result, version } => {
            let (was_auto, confirm_open) = {
                let mut st = h.state.borrow_mut();
                let was_auto = st.auto_prompt_update;
                st.auto_prompt_update = false;
                (was_auto, st.update_confirm_open)
            };
            if was_auto && result == UpdateCheckResult::Found {
                show_update_confirm_dialog(h);
            } else if !(result == UpdateCheckResult::Found && confirm_open) {
                show_toast(h, &update_check_toast(result, version.as_deref()));
            }
        }
        UiEvent::UpdateReadyToRestart {
            relaunch_path,
            kind,
        } => {
            *h.relaunch_target.borrow_mut() = Some((relaunch_path, kind));
            h.app.quit();
        }
    }
}

fn sync_update_ui(h: &UiHandles) {
    if let Some(mw) = h.main_win.borrow().clone() {
        let app_update = h.state.borrow().app_update.clone();
        match app_update {
            None => {
                mw.update_banner.set_revealed(false);
                mw.update_btn.set_visible(false);
            }
            Some(u) => {
                mw.update_banner.set_revealed(true);
                mw.update_btn.set_visible(true);
                let is_working = matches!(
                    u.phase,
                    UpdatePhase::Downloading | UpdatePhase::Installing | UpdatePhase::Restart
                );
                mw.update_btn.set_sensitive(!is_working);
                if is_working {
                    mw.update_btn.remove_css_class("accent");
                    mw.update_btn.remove_css_class("error");
                    let spinner = gtk::Spinner::builder().spinning(true).build();
                    mw.update_btn.set_child(Some(&spinner));
                } else {
                    if u.phase == UpdatePhase::Failed {
                        mw.update_btn.remove_css_class("accent");
                        mw.update_btn.add_css_class("error");
                    } else {
                        mw.update_btn.remove_css_class("error");
                        mw.update_btn.add_css_class("accent");
                    }
                    let icon = gtk::Image::from_icon_name("software-update-available-symbolic");
                    mw.update_btn.set_child(Some(&icon));
                }

                match u.phase {
                    UpdatePhase::Available => {
                        mw.update_banner
                            .set_title(&format!("Armada v{} is available", u.version));
                        mw.update_banner.set_button_label(Some("Update…"));
                        mw.update_btn
                            .set_tooltip_text(Some(&format!("Update to v{}", u.version)));
                    }
                    UpdatePhase::Downloading => {
                        mw.update_banner
                            .set_title(&format!("Downloading Armada v{}…", u.version));
                        mw.update_banner.set_button_label(None);
                        mw.update_btn.set_tooltip_text(Some("Downloading update…"));
                    }
                    UpdatePhase::Installing => {
                        mw.update_banner
                            .set_title(&format!("Installing Armada v{}…", u.version));
                        mw.update_banner.set_button_label(None);
                        mw.update_btn.set_tooltip_text(Some("Installing update…"));
                    }
                    UpdatePhase::Restart => {
                        mw.update_banner.set_title("Restarting Armada…");
                        mw.update_banner.set_button_label(None);
                        mw.update_btn.set_tooltip_text(Some("Restarting…"));
                    }
                    UpdatePhase::Failed => {
                        mw.update_banner.set_title(&format!(
                            "Update to v{} failed: {}",
                            u.version, u.message
                        ));
                        mw.update_banner.set_button_label(Some("Retry…"));
                        mw.update_btn
                            .set_tooltip_text(Some(&format!("{}. Click to try again", u.message)));
                    }
                }
            }
        }
    }
    sync_open_settings_dialog(h);
}

fn show_update_confirm_dialog(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let (version, has_active_transfers, parent_widget) = {
        let mut st = h.state.borrow_mut();
        if st.update_confirm_open {
            return;
        }
        let version = {
            let Some(ref u) = st.app_update else {
                return;
            };
            if !matches!(u.phase, UpdatePhase::Available | UpdatePhase::Failed) {
                return;
            }
            u.version.clone()
        };
        st.update_confirm_open = true;
        let active = st.transfers.iter().any(|t| t.status.is_active());
        let parent: gtk::Widget = st
            .open_settings
            .as_ref()
            .map(|s| s.dialog.clone().upcast())
            .unwrap_or_else(|| mw.window.clone().upcast());
        (version, active, parent)
    };

    let mut body = String::from("Armada will download the update, verify its checksum, install it, and restart.");
    if has_active_transfers {
        body.push_str("\n\nActive file transfers may be interrupted while the background daemon restarts.");
    }

    let dialog = adw::AlertDialog::builder()
        .heading(format!("Install Armada v{version}?"))
        .body(body)
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("install", "Download & Install")]);
    dialog.set_response_appearance("install", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("install"));
    dialog.set_close_response("cancel");

    let h_clone = h.clone();
    dialog.choose(Some(&parent_widget), gio::Cancellable::NONE, move |response| {
        h_clone.state.borrow_mut().update_confirm_open = false;
        if response == "install" {
            let _ = h_clone.update_cmd_tx.send(UpdateCommand::Apply);
        }
    });
}

fn merge_incoming_pairs(
    devices: &[PeerSnapshot],
    extra: Option<Vec<PendingPairInfo>>,
) -> Vec<PendingPairInfo> {
    let mut result: Vec<PendingPairInfo> = devices
        .iter()
        .filter_map(|d| d.pending_pairing.clone())
        .filter(|p| p.incoming)
        .collect();

    if let Some(extras) = extra {
        for req in extras {
            if req.incoming && !result.iter().any(|r| r.device_id == req.device_id) {
                result.push(req);
            }
        }
    }
    result
}

pub fn show_toast(h: &UiHandles, msg: &str) {
    if let Some(mw) = h.main_win.borrow().as_ref() {
        let toast = adw::Toast::new(msg);
        toast.set_timeout(4);
        mw.toast_overlay.add_toast(toast);
    } else if let Some(sms) = h.state.borrow().sms.open_window.as_ref() {
        let toast = adw::Toast::new(msg);
        toast.set_timeout(4);
        sms.toast_overlay.add_toast(toast);
    } else if let Some(qr) = h.state.borrow().sms.open_quick_reply.as_ref() {
        let toast = adw::Toast::new(msg);
        toast.set_timeout(4);
        qr.toast_overlay.add_toast(toast);
    }
}

pub fn copy_text_to_clipboard(text: &str) {
    if let Some(display) = gtk::gdk::Display::default() {
        display.clipboard().set_text(text);
    }
}

fn clear_group(group: &adw::PreferencesGroup, rows: &mut Vec<gtk::Widget>) {
    for widget in rows.drain(..) {
        group.remove(&widget);
    }
}

fn render_all(h: &UiHandles) {
    render_incoming_pairs(h);
    render_paired_devices(h);
    render_recent_messages(h);
    render_nearby_devices(h);
    render_transfers(h);
}

fn render_incoming_pairs(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let incoming = {
        let st = h.state.borrow();
        st.incoming_pairs.clone()
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&mw.incoming_group, &mut st.incoming_rows);
    }

    mw.incoming_group.set_visible(!incoming.is_empty());
    if incoming.is_empty() {
        return;
    }

    let mut added = Vec::with_capacity(incoming.len());
    for req in incoming {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&req.device_name))
            .subtitle(glib::markup_escape_text(&format!(
                "{} • Verify this code matches",
                req.device_type.label()
            )))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(req.icon_name()));

        let code_label = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .margin_end(8)
            .selectable(true)
            .build();
        code_label.set_markup(&format!(
            "<span font_desc='monospace bold' size='large'>{}</span>",
            glib::markup_escape_text(&req.verification_code)
        ));

        let approve_btn = gtk::Button::builder()
            .label("Approve")
            .valign(gtk::Align::Center)
            .build();
        approve_btn.add_css_class("suggested-action");

        let reject_btn = gtk::Button::builder()
            .label("Reject")
            .valign(gtk::Align::Center)
            .build();
        reject_btn.add_css_class("destructive-action");

        {
            let tx = h.cmd_tx.clone();
            let id = req.device_id.clone();
            let name = req.device_name.clone();
            approve_btn.connect_clicked(move |_| {
                let _ = tx.send(DaemonCommand::ApprovePair {
                    device_id: id.clone(),
                    device_name: name.clone(),
                });
            });
        }
        {
            let tx = h.cmd_tx.clone();
            let id = req.device_id.clone();
            let name = req.device_name.clone();
            reject_btn.connect_clicked(move |_| {
                let _ = tx.send(DaemonCommand::RejectPair {
                    device_id: id.clone(),
                    device_name: name.clone(),
                });
            });
        }

        let actions_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        actions_box.append(&code_label);
        actions_box.append(&approve_btn);
        actions_box.append(&reject_btn);
        row.add_suffix(&actions_box);

        let w: gtk::Widget = row.upcast();
        mw.incoming_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().incoming_rows = added;
}

fn render_paired_devices(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let (online, paired) = {
        let st = h.state.borrow();
        let paired: Vec<PeerSnapshot> = st.devices.iter().filter(|d| d.paired).cloned().collect();
        (st.online, paired)
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&mw.paired_group, &mut st.paired_rows);
    }

    let mut added = Vec::new();
    if paired.is_empty() {
        let subtitle = if online {
            "Pair with a nearby device or connect by IP address."
        } else {
            "Waiting for armada-daemon to start."
        };
        let empty_row = adw::ActionRow::builder()
            .title("No paired devices")
            .subtitle(subtitle)
            .activatable(false)
            .build();
        let w: gtk::Widget = empty_row.upcast();
        mw.paired_group.add(&w);
        added.push(w);
        h.state.borrow_mut().paired_rows = added;
        return;
    }

    for peer in paired {
        let mut subtitle = peer.state.label().to_string();
        if peer.state == ConnectionState::ConnectedAuthenticated {
            match peer.active_transport {
                Some(ConnectionTransport::Tailscale) => subtitle.push_str(" • Tailscale"),
                Some(ConnectionTransport::Relay) => {
                    let via_name = peer
                        .active_relay_device_id
                        .as_deref()
                        .map(|rid| h.state.borrow().peer_name(rid))
                        .unwrap_or_else(|| "paired device".to_string());
                    subtitle.push_str(&format!(" • Via {via_name}"));
                }
                _ => {}
            }
        }
        if let Some(bat) = &peer.battery {
            if let Some(bat_str) = bat.summary() {
                subtitle.push_str(&format!(" • {bat_str}"));
            }
        }

        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&peer.device_name))
            .subtitle(glib::markup_escape_text(&subtitle))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(peer.icon_name()));

        let suffix_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();

        if let Some(bat) = &peer.battery {
            if bat.is_present {
                let bat_icon = gtk::Image::builder()
                    .icon_name(bat.icon_name())
                    .margin_end(4)
                    .build();
                if let Some(bat_str) = bat.summary() {
                    bat_icon.set_tooltip_text(Some(&format!("Battery: {bat_str}")));
                }
                suffix_box.append(&bat_icon);
            }
        }

        let is_authenticated = peer.state == ConnectionState::ConnectedAuthenticated;
        let messages_btn = gtk::Button::builder()
            .label("Messages")
            .valign(gtk::Align::Center)
            .tooltip_text("View and send text snippets")
            .build();
        {
            let h_clone = h.clone();
            let id = peer.device_id.clone();
            messages_btn.connect_clicked(move |_| {
                open_messages_dialog(&h_clone, &id);
            });
        }

        let send_btn = gtk::Button::builder()
            .label("Send Files")
            .valign(gtk::Align::Center)
            .sensitive(is_authenticated)
            .tooltip_text(if is_authenticated {
                "Send files to this device"
            } else {
                "Device must be online to send files"
            })
            .build();
        {
            let h_clone = h.clone();
            let id = peer.device_id.clone();
            let name = peer.device_name.clone();
            send_btn.connect_clicked(move |_| {
                open_send_files_dialog(&h_clone, &id, &name);
            });
        }

        let access_btn = gtk::Button::builder()
            .icon_name("network-wired-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text("Access methods")
            .build();
        access_btn.add_css_class("flat");
        {
            let h_clone = h.clone();
            let id = peer.device_id.clone();
            access_btn.connect_clicked(move |_| {
                open_device_access_dialog(&h_clone, &id);
            });
        }

        let unpair_btn = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text("Unpair device")
            .build();
        unpair_btn.add_css_class("flat");
        {
            let h_clone = h.clone();
            let id = peer.device_id.clone();
            let name = peer.device_name.clone();
            unpair_btn.connect_clicked(move |_| {
                show_unpair_confirmation(&h_clone, &id, &name);
            });
        }

        if peer.supports_sms() {
            let sms_btn = gtk::Button::builder()
                .label("SMS")
                .valign(gtk::Align::Center)
                .tooltip_text("Open SMS & RCS chat window")
                .build();
            {
                let h_clone = h.clone();
                let id = peer.device_id.clone();
                sms_btn.connect_clicked(move |_| {
                    sms_ui::open_sms_window(&h_clone, Some(id.clone()), None, None);
                });
            }
            suffix_box.append(&sms_btn);
        }
        suffix_box.append(&messages_btn);
        suffix_box.append(&send_btn);
        suffix_box.append(&access_btn);
        suffix_box.append(&unpair_btn);
        row.add_suffix(&suffix_box);

        let w: gtk::Widget = row.upcast();
        mw.paired_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().paired_rows = added;
}

pub fn format_timestamp_hhmm(ts_ms: i64) -> String {
    glib::DateTime::from_unix_utc(ts_ms / 1000)
        .and_then(|dt| dt.to_local())
        .and_then(|dt| dt.format("%H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn render_recent_messages(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let (recent, peer_names) = {
        let st = h.state.borrow();
        let rec: Vec<MessageRecord> = st.messages.iter().rev().take(5).cloned().collect();
        let names: Vec<(String, String)> = rec
            .iter()
            .map(|m| (m.device_id.clone(), st.peer_name(&m.device_id)))
            .collect();
        (rec, names)
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&mw.recent_messages_group, &mut st.recent_message_rows);
    }

    mw.recent_messages_group.set_visible(!recent.is_empty());
    if recent.is_empty() {
        return;
    }

    let mut added = Vec::with_capacity(recent.len());
    for msg in recent {
        let peer_name = peer_names
            .iter()
            .find(|(id, _)| id == &msg.device_id)
            .map(|(_, n)| n.as_str())
            .unwrap_or(&msg.device_id);
        let prefix = match msg.direction {
            MessageDirection::Incoming => format!("From {peer_name}"),
            MessageDirection::Outgoing => format!("To {peer_name}"),
        };
        let ts = format_timestamp_hhmm(msg.timestamp_ms);
        let subtitle = if ts.is_empty() {
            prefix
        } else {
            format!("{prefix} • {ts}")
        };
        let single_line: String = msg
            .text
            .chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .take(160)
            .collect();

        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&single_line))
            .title_lines(1)
            .subtitle(glib::markup_escape_text(&subtitle))
            .activatable(true)
            .build();
        {
            let h_clone = h.clone();
            let id = msg.device_id.clone();
            row.connect_activated(move |_| {
                open_messages_dialog(&h_clone, &id);
            });
        }

        let copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text("Copy snippet")
            .build();
        copy_btn.add_css_class("flat");
        {
            let h_clone = h.clone();
            let text = msg.text.clone();
            copy_btn.connect_clicked(move |_| {
                copy_text_to_clipboard(&text);
                show_toast(&h_clone, "Copied to clipboard");
            });
        }
        row.add_suffix(&copy_btn);

        let w: gtk::Widget = row.upcast();
        mw.recent_messages_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().recent_message_rows = added;
}

fn can_send_draft(text: &str, is_authenticated: bool) -> bool {
    is_authenticated && !text.trim().is_empty() && text.len() <= MAX_TEXT_MESSAGE_BYTES
}

pub fn buffer_text(buffer: &gtk::TextBuffer) -> String {
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false).to_string()
}

fn open_messages_dialog(h: &UiHandles, device_id: &str) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    if let Some(existing) = h.state.borrow().open_messages.clone() {
        if existing.device_id == device_id {
            existing.dialog.present(Some(&mw.window));
            return;
        }
        existing.dialog.force_close();
    }

    let title_widget = adw::WindowTitle::new("Messages", "");
    let header = adw::HeaderBar::builder()
        .title_widget(&title_widget)
        .build();

    let list_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .vexpand(true)
        .build();

    let scrolled = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&list_box)
        .build();

    let buffer = gtk::TextBuffer::new(None);
    let text_view = gtk::TextView::builder()
        .buffer(&buffer)
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .hexpand(true)
        .build();

    let text_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .min_content_height(40)
        .max_content_height(120)
        .hexpand(true)
        .child(&text_view)
        .build();
    let text_frame = gtk::Frame::builder().child(&text_scroll).hexpand(true).build();

    let paste_btn = gtk::Button::builder()
        .icon_name("edit-paste-symbolic")
        .valign(gtk::Align::End)
        .tooltip_text("Paste from clipboard")
        .build();
    paste_btn.add_css_class("flat");

    let send_btn = gtk::Button::builder()
        .label("Send")
        .valign(gtk::Align::End)
        .sensitive(false)
        .build();
    send_btn.add_css_class("suggested-action");

    let composer = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_top(10)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    composer.append(&paste_btn);
    composer.append(&text_frame);
    composer.append(&send_btn);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    body.append(&scrolled);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&composer);

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&body));

    let dialog = adw::Dialog::builder()
        .title("Messages")
        .content_width(480)
        .content_height(520)
        .child(&toolbar_view)
        .build();

    {
        let h_clone = h.clone();
        let buf = buffer.clone();
        paste_btn.connect_clicked(move |_| {
            let buf_cb = buf.clone();
            let h_cb = h_clone.clone();
            if let Some(display) = gtk::gdk::Display::default() {
                display
                    .clipboard()
                    .read_text_async(gio::Cancellable::NONE, move |res| {
                        if let Ok(Some(text)) = res {
                            buf_cb.insert_at_cursor(&text);
                        } else {
                            show_toast(&h_cb, "Clipboard has no text");
                        }
                    });
            }
        });
    }

    let send_action = {
        let h_clone = h.clone();
        let buf = buffer.clone();
        let dev_id = device_id.to_string();
        move || {
            let text = buffer_text(&buf);
            let (is_auth, dev_name) = {
                let st = h_clone.state.borrow();
                (st.is_peer_authenticated(&dev_id), st.peer_name(&dev_id))
            };
            if !can_send_draft(&text, is_auth) {
                if text.len() > MAX_TEXT_MESSAGE_BYTES {
                    show_toast(&h_clone, "Snippet exceeds 16 KiB limit");
                }
                return;
            }
            let _ = h_clone.cmd_tx.send(DaemonCommand::SendMessage {
                device_id: dev_id.clone(),
                device_name: dev_name,
                text,
            });
            buf.set_text("");
        }
    };

    {
        let send_fn = send_action.clone();
        send_btn.connect_clicked(move |_| send_fn());
    }

    {
        let h_clone = h.clone();
        let send_fn = send_action.clone();
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let enter_to_send = h_clone
                .state
                .borrow()
                .settings
                .as_ref()
                .map_or(true, |s| s.enter_to_send);
            let is_return = matches!(key, gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter);
            let should_send = if enter_to_send {
                is_return && !mods.contains(gtk::gdk::ModifierType::SHIFT_MASK)
            } else {
                is_return && mods.contains(gtk::gdk::ModifierType::CONTROL_MASK)
            };
            if should_send {
                send_fn();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        text_view.add_controller(key_ctrl);
    }

    {
        let h_clone = h.clone();
        let dev_id = device_id.to_string();
        let send_btn_clone = send_btn.clone();
        buffer.connect_changed(move |buf| {
            let text = buffer_text(buf);
            let is_auth = h_clone.state.borrow().is_peer_authenticated(&dev_id);
            send_btn_clone.set_sensitive(can_send_draft(&text, is_auth));
        });
    }

    {
        let h_clone = h.clone();
        let dlg_ref = dialog.clone();
        dialog.connect_closed(move |_| {
            let mut st = h_clone.state.borrow_mut();
            if st
                .open_messages
                .as_ref()
                .is_some_and(|o| o.dialog == dlg_ref)
            {
                st.open_messages = None;
            }
        });
    }

    h.state.borrow_mut().open_messages = Some(OpenMessagesDialog {
        device_id: device_id.to_string(),
        dialog: dialog.clone(),
        title_widget,
        list_box,
        scrolled,
        buffer,
        send_btn,
        last_count: 0,
    });

    sync_open_messages_dialog(h);
    dialog.present(Some(&mw.window));
    text_view.grab_focus();
}

fn sync_open_messages_dialog(h: &UiHandles) {
    let Some(mut open) = h.state.borrow().open_messages.clone() else {
        return;
    };

    let (peer_name, is_auth, msgs) = {
        let st = h.state.borrow();
        let name = st.peer_name(&open.device_id);
        let auth = st.is_peer_authenticated(&open.device_id);
        let filtered: Vec<MessageRecord> = st
            .messages
            .iter()
            .filter(|m| m.device_id == open.device_id)
            .cloned()
            .collect();
        (name, auth, filtered)
    };

    let status_label = if is_auth { "Online" } else { "Offline" };
    open.title_widget
        .set_subtitle(&format!("{peer_name} • {status_label}"));

    let draft = buffer_text(&open.buffer);
    open.send_btn.set_sensitive(can_send_draft(&draft, is_auth));

    while let Some(child) = open.list_box.first_child() {
        open.list_box.remove(&child);
    }

    if msgs.is_empty() {
        let empty = gtk::Label::builder()
            .label("No snippets yet. Send a short text snippet below.")
            .wrap(true)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        empty.add_css_class("dim-label");
        open.list_box.append(&empty);
    } else {
        for msg in &msgs {
            let is_outgoing = msg.direction == MessageDirection::Outgoing;
            let card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .margin_start(if is_outgoing { 40 } else { 0 })
                .margin_end(if is_outgoing { 0 } else { 40 })
                .build();
            card.add_css_class("card");

            let inner = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(12)
                .margin_end(8)
                .build();

            let header = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .build();
            let who = if is_outgoing {
                "Sent".to_string()
            } else {
                format!("From {peer_name}")
            };
            let ts = format_timestamp_hhmm(msg.timestamp_ms);
            let meta_text = if ts.is_empty() {
                who
            } else {
                format!("{who} • {ts}")
            };
            let meta_lbl = gtk::Label::builder()
                .label(&meta_text)
                .xalign(0.0)
                .hexpand(true)
                .build();
            meta_lbl.add_css_class("dim-label");
            meta_lbl.add_css_class("caption");

            let copy_btn = gtk::Button::builder()
                .icon_name("edit-copy-symbolic")
                .tooltip_text("Copy snippet")
                .build();
            copy_btn.add_css_class("flat");
            {
                let h_clone = h.clone();
                let text = msg.text.clone();
                copy_btn.connect_clicked(move |_| {
                    copy_text_to_clipboard(&text);
                    show_toast(&h_clone, "Copied to clipboard");
                });
            }

            header.append(&meta_lbl);
            header.append(&copy_btn);

            let body_lbl = gtk::Label::builder()
                .label(&msg.text)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .build();

            inner.append(&header);
            inner.append(&body_lbl);
            card.append(&inner);
            open.list_box.append(&card);
        }
    }

    let new_count = msgs.len();
    let count_changed = new_count != open.last_count;
    if count_changed {
        open.last_count = new_count;
        if let Some(ref mut stored) = h.state.borrow_mut().open_messages {
            stored.last_count = new_count;
        }
        let scrolled = open.scrolled.clone();
        glib::idle_add_local_once(move || {
            let adj = scrolled.vadjustment();
            adj.set_value((adj.upper() - adj.page_size()).max(0.0));
        });
    }
}

fn render_nearby_devices(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let (online, nearby) = {
        let st = h.state.borrow();
        let nearby: Vec<PeerSnapshot> = st.devices.iter().filter(|d| !d.paired).cloned().collect();
        (st.online, nearby)
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&mw.nearby_group, &mut st.nearby_rows);
    }

    let mut added = Vec::new();
    if nearby.is_empty() {
        let subtitle = if online {
            "Click refresh to scan or connect by IP."
        } else {
            "Daemon is offline."
        };
        let empty_row = adw::ActionRow::builder()
            .title("No nearby devices")
            .subtitle(subtitle)
            .activatable(false)
            .build();
        let w: gtk::Widget = empty_row.upcast();
        mw.nearby_group.add(&w);
        added.push(w);
        h.state.borrow_mut().nearby_rows = added;
        return;
    }

    for peer in nearby {
        let addr_text = peer
            .discovered_addrs
            .first()
            .or_else(|| peer.known_addresses.first())
            .cloned()
            .unwrap_or_else(|| peer.device_type.label().to_string());

        let is_ts_addr = is_tailscale_addr_str(&addr_text);
        let outgoing_pending = peer
            .pending_pairing
            .as_ref()
            .filter(|p| !p.incoming);

        let subtitle = if let Some(pending) = outgoing_pending {
            format!(
                "Pairing pending (code {}) • {}",
                pending.verification_code, addr_text
            )
        } else if is_ts_addr {
            format!("Tailscale • {addr_text}")
        } else {
            addr_text
        };

        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&peer.device_name))
            .subtitle(glib::markup_escape_text(&subtitle))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(peer.icon_name()));

        let pair_btn = gtk::Button::builder()
            .label(if outgoing_pending.is_some() {
                "Pending…"
            } else {
                "Pair"
            })
            .valign(gtk::Align::Center)
            .sensitive(outgoing_pending.is_none())
            .build();
        if outgoing_pending.is_none() {
            pair_btn.add_css_class("suggested-action");
        }

        {
            let tx = h.cmd_tx.clone();
            let id = peer.device_id.clone();
            let name = peer.device_name.clone();
            pair_btn.connect_clicked(move |_| {
                let _ = tx.send(DaemonCommand::RequestPair {
                    device_id: id.clone(),
                    device_name: name.clone(),
                });
            });
        }

        row.add_suffix(&pair_btn);
        let w: gtk::Widget = row.upcast();
        mw.nearby_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().nearby_rows = added;
}

fn render_transfers(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let (transfers, peer_names) = {
        let st = h.state.borrow();
        let names: Vec<(String, String)> = st
            .transfers
            .iter()
            .map(|t| (t.transfer_id.clone(), st.peer_name(&t.peer_id)))
            .collect();
        (st.transfers.clone(), names)
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&mw.transfers_group, &mut st.transfer_rows);
    }

    let mut added = Vec::new();
    if transfers.is_empty() {
        let empty_row = adw::ActionRow::builder()
            .title("No file transfers")
            .subtitle("Active and recent file transfers will appear here.")
            .activatable(false)
            .build();
        let w: gtk::Widget = empty_row.upcast();
        mw.transfers_group.add(&w);
        added.push(w);
        h.state.borrow_mut().transfer_rows = added;
        return;
    }

    // Show active transfers first, then recent ones in reverse order
    let mut ordered: Vec<&TransferSnapshot> = transfers.iter().rev().collect();
    ordered.sort_by_key(|t| !t.status.is_active());

    for transfer in ordered {
        let peer_name = peer_names
            .iter()
            .find(|(id, _)| id == &transfer.transfer_id)
            .map(|(_, name)| name.as_str())
            .unwrap_or(&transfer.peer_id);

        let direction_title = match transfer.direction {
            TransferDirection::Outgoing => format!("Sending to {peer_name}"),
            TransferDirection::Incoming => format!("Receiving from {peer_name}"),
        };

        let files_summary = match transfer.items.as_slice() {
            [] => "0 files".to_string(),
            [single] => single.name.clone(),
            [first, rest @ ..] => format!("{} files ({}, +{} more)", transfer.items.len(), first.name, rest.len()),
        };

        let mut status_line = format!("{files_summary} • {}", transfer.status.label());
        if transfer.status == TransferStatus::Failed {
            if let Some(err) = &transfer.error {
                status_line.push_str(&format!(" ({err})"));
            }
        }

        let row_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(14)
            .margin_end(14)
            .build();

        let top_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();

        let icon_name = match transfer.direction {
            TransferDirection::Outgoing => "mail-send-symbolic",
            TransferDirection::Incoming => "folder-download-symbolic",
        };
        let icon = gtk::Image::from_icon_name(icon_name);

        let text_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();

        let title_lbl = gtk::Label::builder()
            .label(&direction_title)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title_lbl.add_css_class("heading");

        let sub_lbl = gtk::Label::builder()
            .label(&status_line)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        sub_lbl.add_css_class("dim-label");
        sub_lbl.add_css_class("caption");

        text_col.append(&title_lbl);
        text_col.append(&sub_lbl);
        top_line.append(&icon);
        top_line.append(&text_col);

        if transfer.status.is_active() {
            let cancel_btn = gtk::Button::builder()
                .label("Cancel")
                .valign(gtk::Align::Center)
                .build();
            let tx = h.cmd_tx.clone();
            let tid = transfer.transfer_id.clone();
            cancel_btn.connect_clicked(move |_| {
                let _ = tx.send(DaemonCommand::CancelTransfer {
                    transfer_id: tid.clone(),
                });
            });
            top_line.append(&cancel_btn);
        }

        let fraction = if transfer.total_bytes > 0 {
            (transfer.bytes_transferred as f64 / transfer.total_bytes as f64).clamp(0.0, 1.0)
        } else if transfer.status == TransferStatus::Completed {
            1.0
        } else {
            0.0
        };

        let progress_bar = gtk::ProgressBar::builder()
            .fraction(fraction)
            .hexpand(true)
            .build();

        let bytes_lbl = gtk::Label::builder()
            .label(&format!(
                "{} / {}",
                format_bytes(transfer.bytes_transferred),
                format_bytes(transfer.total_bytes)
            ))
            .xalign(1.0)
            .build();
        bytes_lbl.add_css_class("dim-label");
        bytes_lbl.add_css_class("caption");
        bytes_lbl.add_css_class("numeric");

        row_box.append(&top_line);
        row_box.append(&progress_bar);
        row_box.append(&bytes_lbl);

        let pref_row = adw::PreferencesRow::builder()
            .activatable(false)
            .child(&row_box)
            .build();

        let w: gtk::Widget = pref_row.upcast();
        mw.transfers_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().transfer_rows = added;
}

fn open_send_files_dialog(h: &UiHandles, device_id: &str, device_name: &str) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let dialog = gtk::FileDialog::builder()
        .title(format!("Send Files to {device_name}"))
        .modal(true)
        .build();

    let tx = h.cmd_tx.clone();
    let id = device_id.to_string();
    let name = device_name.to_string();
    let h_clone = h.clone();

    dialog.open_multiple(Some(&mw.window), gio::Cancellable::NONE, move |res| {
        let Ok(model) = res else {
            return;
        };
        let mut paths = Vec::new();
        for idx in 0..model.n_items() {
            if let Some(obj) = model.item(idx) {
                if let Ok(file) = obj.downcast::<gio::File>() {
                    if let Some(path) = file.path() {
                        paths.push(path.display().to_string());
                    }
                }
            }
        }
        if paths.is_empty() {
            show_toast(&h_clone, "Selected items do not have local file paths");
            return;
        }
        let _ = tx.send(DaemonCommand::SendFiles {
            device_id: id.clone(),
            device_name: name.clone(),
            file_paths: paths,
        });
    });
}

fn show_unpair_confirmation(h: &UiHandles, device_id: &str, device_name: &str) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Unpair {device_name}?"))
        .body("You will need to verify a new pairing code before sending files to this device again.")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("unpair", "Unpair")]);
    dialog.set_response_appearance("unpair", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let tx = h.cmd_tx.clone();
    let id = device_id.to_string();
    let name = device_name.to_string();

    dialog.choose(Some(&mw.window), gio::Cancellable::NONE, move |response| {
        if response == "unpair" {
            let _ = tx.send(DaemonCommand::UnpairDevice {
                device_id: id.clone(),
                device_name: name.clone(),
            });
        }
    });
}

fn show_connect_by_ip_dialog(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let dialog = adw::AlertDialog::builder()
        .heading("Connect by Address")
        .body("Enter an IP address (with optional port) or Tailscale hostname (e.g. 192.168.1.42:51716, 100.80.34.26, or my-phone).")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("connect", "Connect")]);
    dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("connect"));
    dialog.set_close_response("cancel");

    let entry = gtk::Entry::builder()
        .placeholder_text("192.168.1.42:51716, 100.x.y.z, or hostname")
        .activates_default(true)
        .margin_top(6)
        .build();
    dialog.set_extra_child(Some(&entry));

    let h_clone = h.clone();
    dialog.choose(Some(&mw.window), gio::Cancellable::NONE, move |response| {
        if response == "connect" {
            let addr = entry.text().trim().to_string();
            if addr.is_empty() {
                show_toast(&h_clone, "Please enter an IP address or hostname");
                return;
            }
            let _ = h_clone
                .cmd_tx
                .send(DaemonCommand::RequestPairByAddress { address: addr });
        }
    });
}

fn is_tailscale_addr_str(addr: &str) -> bool {
    let host = if let Some(inner) = addr.strip_prefix('[') {
        inner.split(']').next().unwrap_or(addr)
    } else {
        addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(addr)
    };
    let Ok(ip) = host.parse::<std::net::IpAddr>() else {
        return false;
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            a == 100 && (b & 0xC0) == 64 && v4 != std::net::Ipv4Addr::new(100, 100, 100, 100)
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a
                && s[1] == 0x115c
                && s[2] == 0xa1e0
                && v6 != "fd7a:115c:a1e0::53".parse::<std::net::Ipv6Addr>().unwrap()
        }
    }
}

fn tailscale_status_summary(info: Option<&LocalInfo>, enabled: bool) -> String {
    if !enabled {
        return "Disabled".to_string();
    }
    let Some(ts) = info.map(|i| &i.tailscale) else {
        return "Checking…".to_string();
    };
    if !ts.enabled {
        return "Disabled".to_string();
    }
    if !ts.available {
        return "Not detected".to_string();
    }
    match (&ts.self_ip, &ts.dns_name) {
        (Some(ip), Some(dns)) => format!("Connected ({ip} • {dns})"),
        (Some(ip), None) => format!("Connected ({ip})"),
        (None, Some(dns)) => format!("Connected ({dns})"),
        (None, None) => "Connected".to_string(),
    }
}

fn show_local_info_dialog(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let Some(info) = h.state.borrow().local_info.clone() else {
        show_toast(h, "Local device info is unavailable while offline");
        return;
    };

    let dialog = adw::AlertDialog::builder()
        .heading("Local Device Info")
        .build();
    dialog.add_responses(&[("close", "Close")]);
    dialog.set_default_response(Some("close"));
    dialog.set_close_response("close");

    let list_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list_box.add_css_class("boxed-list");

    let ports = match info.udp_port {
        Some(udp) => format!("TCP {} • UDP {}", info.tcp_port, udp),
        None => format!("TCP {} • UDP disabled", info.tcp_port),
    };
    let battery_text = info
        .local_battery
        .summary()
        .unwrap_or_else(|| "Not present".to_string());

    let ts_enabled = h
        .state
        .borrow()
        .settings
        .as_ref()
        .map_or(info.tailscale.enabled, |s| s.enable_tailscale);
    let ts_text = tailscale_status_summary(Some(&info), ts_enabled);

    list_box.append(&info_row("Version", &format!("v{CURRENT_VERSION}")));
    list_box.append(&info_row("Device Name", &format!("{} ({})", info.device_name, info.device_type.label())));
    list_box.append(&info_row("Device UUID", &info.device_id));
    list_box.append(&info_row("Ports", &ports));
    list_box.append(&info_row("Tailscale", &ts_text));
    let relay_enabled = h
        .state
        .borrow()
        .settings
        .as_ref()
        .map_or(info.allow_peer_relay, |s| s.allow_peer_relay);
    let relay_text = if relay_enabled {
        if info.active_relay_count > 0 {
            format!("Enabled ({} active)", info.active_relay_count)
        } else {
            "Enabled".to_string()
        }
    } else {
        "Disabled".to_string()
    };
    list_box.append(&info_row("Peer Relay", &relay_text));
    list_box.append(&info_row("Cert Fingerprint (SHA-256)", &info.cert_fingerprint));
    list_box.append(&info_row("Battery", &battery_text));

    let dl_row = adw::ActionRow::builder()
        .title("Download Directory")
        .subtitle(glib::markup_escape_text(&info.download_dir))
        .subtitle_selectable(true)
        .build();
    let change_btn = gtk::Button::builder()
        .label("Change…")
        .valign(gtk::Align::Center)
        .build();
    {
        let h_clone = h.clone();
        let dialog_weak = dialog.downgrade();
        change_btn.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.force_close();
            }
            open_download_dir_dialog(&h_clone);
        });
    }
    dl_row.add_suffix(&change_btn);
    list_box.append(&dl_row);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(380)
        .min_content_width(420)
        .child(&list_box)
        .build();

    dialog.set_extra_child(Some(&scroll));
    dialog.choose(Some(&mw.window), gio::Cancellable::NONE, |_| {});
}

fn info_row(title: &str, value: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(glib::markup_escape_text(title))
        .subtitle(glib::markup_escape_text(value))
        .subtitle_selectable(true)
        .activatable(false)
        .build()
}

fn open_download_dir_dialog(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    let dialog = gtk::FileDialog::builder()
        .title("Select Download Directory")
        .modal(true)
        .build();

    let tx = h.cmd_tx.clone();
    dialog.select_folder(Some(&mw.window), gio::Cancellable::NONE, move |res| {
        if let Ok(folder) = res {
            if let Some(path) = folder.path() {
                let _ = tx.send(DaemonCommand::SetDownloadDir {
                    path: path.display().to_string(),
                });
            }
        }
    });
}

fn storage_mode_description(mode: MessageStorageMode) -> &'static str {
    match mode {
        MessageStorageMode::Ephemeral => {
            "In-memory only (up to 200 messages, cleared when daemon stops)"
        }
        MessageStorageMode::Database => {
            "Local database (up to 1,000 messages, older messages rotated out)"
        }
        MessageStorageMode::Markdown => {
            "One .md file per message (up to 1,000 files, older files deleted)"
        }
    }
}

fn storage_mode_index(mode: MessageStorageMode) -> u32 {
    match mode {
        MessageStorageMode::Ephemeral => 0,
        MessageStorageMode::Database => 1,
        MessageStorageMode::Markdown => 2,
    }
}

fn storage_mode_from_index(idx: u32) -> MessageStorageMode {
    match idx {
        1 => MessageStorageMode::Database,
        2 => MessageStorageMode::Markdown,
        _ => MessageStorageMode::Ephemeral,
    }
}

fn update_row_subtitle(
    install_kind: Option<InstallKind>,
    app_update: Option<&AppUpdateState>,
) -> String {
    if let Some(u) = app_update {
        return match u.phase {
            UpdatePhase::Available => format!("Update available: v{}", u.version),
            UpdatePhase::Downloading => format!("Downloading v{}…", u.version),
            UpdatePhase::Installing => format!("Installing v{}…", u.version),
            UpdatePhase::Restart => format!("Restarting to v{}…", u.version),
            UpdatePhase::Failed => format!("Update to v{} failed: {}", u.version, u.message),
        };
    }
    match install_kind {
        Some(kind) => format!("Automatic updates enabled ({})", kind.label()),
        None => "Automatic updates unavailable for this install".to_string(),
    }
}

fn sync_open_settings_dialog(h: &UiHandles) {
    let Some(open) = h.state.borrow().open_settings.clone() else {
        return;
    };
    let (settings_opt, local_info_opt, count, install_kind, app_update) = {
        let st = h.state.borrow();
        (
            st.settings.clone(),
            st.local_info.clone(),
            st.messages.len(),
            st.install_kind,
            st.app_update.clone(),
        )
    };
    *open.syncing.borrow_mut() = true;
    if let Some(s) = settings_opt {
        open.dl_row.set_subtitle(&glib::markup_escape_text(&s.download_dir));
        open.md_dir_row
            .set_subtitle(&glib::markup_escape_text(&s.markdown_dir));
        open.md_dir_row
            .set_visible(s.message_storage == MessageStorageMode::Markdown);
        open.stored_row
            .set_subtitle(&format!("{count} / {}", s.message_storage.max_messages()));
        let ts_sub = tailscale_status_summary(local_info_opt.as_ref(), s.enable_tailscale);
        open.tailscale_row.set_subtitle(&glib::markup_escape_text(&format!(
            "Discover and pair over your tailnet when away from LAN • {ts_sub}"
        )));
        if open.tailscale_row.is_active() != s.enable_tailscale {
            open.tailscale_row.set_active(s.enable_tailscale);
        }
        let relay_sub = if s.allow_peer_relay {
            let active = local_info_opt.as_ref().map_or(0, |i| i.active_relay_count);
            if active > 0 {
                format!("Forward encrypted traffic between paired devices ({active} active)")
            } else {
                "Forward end-to-end encrypted traffic between your paired devices".to_string()
            }
        } else {
            "Disabled — other paired devices cannot relay through this machine".to_string()
        };
        open.relay_row
            .set_subtitle(&glib::markup_escape_text(&relay_sub));
        if open.relay_row.is_active() != s.allow_peer_relay {
            open.relay_row.set_active(s.allow_peer_relay);
        }
    }
    *open.syncing.borrow_mut() = false;
    let subtitle = update_row_subtitle(install_kind, app_update.as_ref());
    open.update_row
        .set_subtitle(&glib::markup_escape_text(&subtitle));
    let is_working = matches!(
        app_update.as_ref().map(|u| u.phase),
        Some(UpdatePhase::Downloading | UpdatePhase::Installing | UpdatePhase::Restart)
    );
    let can_install = matches!(
        app_update.as_ref().map(|u| u.phase),
        Some(UpdatePhase::Available | UpdatePhase::Failed)
    );
    open.check_updates_btn.set_sensitive(!is_working);
    open.install_update_btn.set_visible(can_install);
}

fn show_settings_dialog(h: &UiHandles) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    if let Some(existing) = h.state.borrow().open_settings.clone() {
        existing.dialog.present(Some(&mw.window));
        return;
    }
    let Some(initial) = h.state.borrow().settings.clone() else {
        show_toast(h, "Settings are unavailable while daemon is offline");
        return;
    };

    let dialog = adw::PreferencesDialog::builder()
        .title("Settings")
        .search_enabled(false)
        .build();

    // --- General page ---
    let general_page = adw::PreferencesPage::builder()
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();

    let device_group = adw::PreferencesGroup::builder()
        .title("Device")
        .build();
    let device_name_row = adw::EntryRow::builder()
        .title("Device Name")
        .show_apply_button(true)
        .build();
    device_name_row.set_text(&initial.device_name);
    device_group.add(&device_name_row);
    general_page.add(&device_group);

    let networking_group = adw::PreferencesGroup::builder()
        .title("Networking")
        .build();
    let initial_ts_sub = {
        let st = h.state.borrow();
        tailscale_status_summary(st.local_info.as_ref(), initial.enable_tailscale)
    };
    let tailscale_row = adw::SwitchRow::builder()
        .title("Tailscale Support")
        .subtitle(glib::markup_escape_text(&format!(
            "Discover and pair over your tailnet when away from LAN • {initial_ts_sub}"
        )))
        .build();
    tailscale_row.set_active(initial.enable_tailscale);
    networking_group.add(&tailscale_row);
    let relay_row = adw::SwitchRow::builder()
        .title("Allow Peer Relay")
        .subtitle(if initial.allow_peer_relay {
            "Forward end-to-end encrypted traffic between your paired devices"
        } else {
            "Disabled — other paired devices cannot relay through this machine"
        })
        .build();
    relay_row.set_active(initial.allow_peer_relay);
    networking_group.add(&relay_row);
    general_page.add(&networking_group);

    let paired_for_access: Vec<PeerSnapshot> = h
        .state
        .borrow()
        .devices
        .iter()
        .filter(|d| d.paired)
        .cloned()
        .collect();
    if !paired_for_access.is_empty() {
        let access_group = adw::PreferencesGroup::builder()
            .title("Device Access")
            .description("Configure LAN, Tailscale, custom, and relay routes per paired device")
            .build();
        for peer in paired_for_access {
            let route_desc = match (&peer.state, peer.active_transport) {
                (ConnectionState::ConnectedAuthenticated, Some(ConnectionTransport::Lan)) => {
                    "Connected • Local network".to_string()
                }
                (ConnectionState::ConnectedAuthenticated, Some(ConnectionTransport::Tailscale)) => {
                    "Connected • Tailscale".to_string()
                }
                (ConnectionState::ConnectedAuthenticated, Some(ConnectionTransport::Relay)) => {
                    let via = peer
                        .active_relay_device_id
                        .as_deref()
                        .map(|rid| h.state.borrow().peer_name(rid))
                        .unwrap_or_else(|| "paired device".to_string());
                    format!("Connected • Via {via}")
                }
                _ => peer.state.label().to_string(),
            };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&peer.device_name))
                .subtitle(glib::markup_escape_text(&route_desc))
                .activatable(true)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(peer.icon_name()));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let h_c = h.clone();
            let id = peer.device_id.clone();
            row.connect_activated(move |_| {
                open_device_access_dialog(&h_c, &id);
            });
            access_group.add(&row);
        }
        general_page.add(&access_group);
    }

    let files_group = adw::PreferencesGroup::builder()
        .title("Files & Transfers")
        .build();
    let dl_row = adw::ActionRow::builder()
        .title("Download Directory")
        .subtitle(glib::markup_escape_text(&initial.download_dir))
        .subtitle_selectable(true)
        .build();
    let dl_choose_btn = gtk::Button::builder()
        .label("Choose…")
        .valign(gtk::Align::Center)
        .build();
    dl_row.add_suffix(&dl_choose_btn);
    files_group.add(&dl_row);
    general_page.add(&files_group);

    let links_group = adw::PreferencesGroup::builder()
        .title("Links")
        .build();
    let auto_open_links_row = adw::SwitchRow::builder()
        .title("Auto-Open Shared Links")
        .subtitle("Automatically open links shared from paired devices in your browser")
        .build();
    auto_open_links_row.set_active(initial.auto_open_shared_links);
    links_group.add(&auto_open_links_row);
    general_page.add(&links_group);

    let general_notif_group = adw::PreferencesGroup::builder()
        .title("Notifications")
        .build();
    let file_notif_row = adw::SwitchRow::builder()
        .title("Incoming File Notifications")
        .build();
    file_notif_row.set_active(initial.notify_file_received);
    let link_notif_row = adw::SwitchRow::builder()
        .title("Incoming Link Notifications")
        .build();
    link_notif_row.set_active(initial.notify_link_received);
    general_notif_group.add(&file_notif_row);
    general_notif_group.add(&link_notif_row);
    general_page.add(&general_notif_group);

    let (initial_kind, initial_update) = {
        let st = h.state.borrow();
        (st.install_kind, st.app_update.clone())
    };
    let updates_group = adw::PreferencesGroup::builder()
        .title("Updates")
        .build();
    let initial_update_sub = update_row_subtitle(initial_kind, initial_update.as_ref());
    let update_row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&format!("Armada v{CURRENT_VERSION}")))
        .subtitle(glib::markup_escape_text(&initial_update_sub))
        .build();
    let initial_working = matches!(
        initial_update.as_ref().map(|u| u.phase),
        Some(UpdatePhase::Downloading | UpdatePhase::Installing | UpdatePhase::Restart)
    );
    let initial_can_install = matches!(
        initial_update.as_ref().map(|u| u.phase),
        Some(UpdatePhase::Available | UpdatePhase::Failed)
    );
    let check_updates_btn = gtk::Button::builder()
        .label("Check for Updates")
        .valign(gtk::Align::Center)
        .sensitive(!initial_working)
        .build();
    let install_update_btn = gtk::Button::builder()
        .label("Update…")
        .valign(gtk::Align::Center)
        .visible(initial_can_install)
        .build();
    install_update_btn.add_css_class("suggested-action");
    let update_actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();
    update_actions.append(&check_updates_btn);
    update_actions.append(&install_update_btn);
    update_row.add_suffix(&update_actions);
    updates_group.add(&update_row);
    general_page.add(&updates_group);

    // --- Messages page ---
    let messages_page = adw::PreferencesPage::builder()
        .title("Messages")
        .icon_name("mail-unread-symbolic")
        .build();

    let storage_group = adw::PreferencesGroup::builder()
        .title("Storage")
        .build();

    let storage_model = gtk::StringList::new(&[
        "Ephemeral (In-Memory)",
        "Database",
        "Markdown Files",
    ]);
    let storage_row = adw::ComboRow::builder()
        .title("Storage Mode")
        .subtitle(storage_mode_description(initial.message_storage))
        .model(&storage_model)
        .selected(storage_mode_index(initial.message_storage))
        .build();

    let md_dir_row = adw::ActionRow::builder()
        .title("Markdown Directory")
        .subtitle(glib::markup_escape_text(&initial.markdown_dir))
        .subtitle_selectable(true)
        .visible(initial.message_storage == MessageStorageMode::Markdown)
        .build();
    let md_open_btn = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .valign(gtk::Align::Center)
        .tooltip_text("Open folder")
        .build();
    md_open_btn.add_css_class("flat");
    let md_choose_btn = gtk::Button::builder()
        .label("Choose…")
        .valign(gtk::Align::Center)
        .build();
    md_dir_row.add_suffix(&md_open_btn);
    md_dir_row.add_suffix(&md_choose_btn);

    let initial_count = h.state.borrow().messages.len();
    let stored_row = adw::ActionRow::builder()
        .title("Stored Messages")
        .subtitle(format!(
            "{initial_count} / {}",
            initial.message_storage.max_messages()
        ))
        .build();
    let clear_btn = gtk::Button::builder()
        .label("Clear History")
        .valign(gtk::Align::Center)
        .build();
    clear_btn.add_css_class("destructive-action");
    stored_row.add_suffix(&clear_btn);

    storage_group.add(&storage_row);
    storage_group.add(&md_dir_row);
    storage_group.add(&stored_row);
    messages_page.add(&storage_group);

    let msg_behavior_group = adw::PreferencesGroup::builder()
        .title("Behavior & Notifications")
        .build();
    let msg_notif_row = adw::SwitchRow::builder()
        .title("Incoming Message Notifications")
        .build();
    msg_notif_row.set_active(initial.notify_message_received);

    let sms_notif_row = adw::SwitchRow::builder()
        .title("Incoming SMS Notifications")
        .subtitle("Mirror Android SMS & RCS alerts to Linux")
        .build();
    sms_notif_row.set_active(initial.notify_sms_received);

    let enter_send_row = adw::SwitchRow::builder()
        .title("Press Enter to Send")
        .subtitle("When off, press Ctrl+Enter to send")
        .build();
    enter_send_row.set_active(initial.enter_to_send);

    msg_behavior_group.add(&msg_notif_row);
    msg_behavior_group.add(&sms_notif_row);
    msg_behavior_group.add(&enter_send_row);
    messages_page.add(&msg_behavior_group);

    dialog.add(&general_page);
    dialog.add(&messages_page);

    // Connect signals after initial values are populated
    {
        let h_clone = h.clone();
        device_name_row.connect_apply(move |row| {
            let trimmed = row.text().trim().to_string();
            if trimmed.is_empty() {
                show_toast(&h_clone, "Device name cannot be empty");
                if let Some(cur) = h_clone.state.borrow().settings.as_ref() {
                    row.set_text(&cur.device_name);
                }
                return;
            }
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.device_name = trimmed;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    let syncing = Rc::new(RefCell::new(false));
    {
        let h_clone = h.clone();
        let syncing_c = syncing.clone();
        tailscale_row.connect_active_notify(move |row| {
            if *syncing_c.borrow() {
                return;
            }
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    if s.enable_tailscale == active {
                        None
                    } else {
                        s.enable_tailscale = active;
                        Some(s.clone())
                    }
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        let syncing_c = syncing.clone();
        relay_row.connect_active_notify(move |row| {
            if *syncing_c.borrow() {
                return;
            }
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    if s.allow_peer_relay == active {
                        None
                    } else {
                        s.allow_peer_relay = active;
                        Some(s.clone())
                    }
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        let dl_row_clone = dl_row.clone();
        dl_choose_btn.connect_clicked(move |_| {
            let picker = gtk::FileDialog::builder()
                .title("Select Download Directory")
                .modal(true)
                .build();
            let h_cb = h_clone.clone();
            let row_cb = dl_row_clone.clone();
            let win_parent = h_clone.main_win.borrow().as_ref().map(|m| m.window.clone());
            picker.select_folder(win_parent.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res {
                    if let Some(path) = folder.path() {
                        let path_str = path.display().to_string();
                        row_cb.set_subtitle(&glib::markup_escape_text(&path_str));
                        let maybe_next = {
                            let mut st = h_cb.state.borrow_mut();
                            if let Some(s) = st.settings.as_mut() {
                                s.download_dir = path_str;
                                Some(s.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(next) = maybe_next {
                            let _ = h_cb.cmd_tx.send(DaemonCommand::UpdateSettings(next));
                        }
                    }
                }
            });
        });
    }

    {
        let h_clone = h.clone();
        auto_open_links_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.auto_open_shared_links = active;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        file_notif_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.notify_file_received = active;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        link_notif_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.notify_link_received = active;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        let md_row_clone = md_dir_row.clone();
        let stored_row_clone = stored_row.clone();
        storage_row.connect_selected_notify(move |row| {
            let mode = storage_mode_from_index(row.selected());
            row.set_subtitle(storage_mode_description(mode));
            md_row_clone.set_visible(mode == MessageStorageMode::Markdown);
            let (maybe_next, msg_count) = {
                let mut st = h_clone.state.borrow_mut();
                let count = st.messages.len();
                let next = if let Some(s) = st.settings.as_mut() {
                    s.message_storage = mode;
                    Some(s.clone())
                } else {
                    None
                };
                (next, count)
            };
            stored_row_clone.set_subtitle(&format!("{msg_count} / {}", mode.max_messages()));
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        let md_row_clone = md_dir_row.clone();
        md_choose_btn.connect_clicked(move |_| {
            let picker = gtk::FileDialog::builder()
                .title("Select Markdown Messages Folder")
                .modal(true)
                .build();
            let h_cb = h_clone.clone();
            let row_cb = md_row_clone.clone();
            let win_parent = h_clone.main_win.borrow().as_ref().map(|m| m.window.clone());
            picker.select_folder(win_parent.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res {
                    if let Some(path) = folder.path() {
                        let path_str = path.display().to_string();
                        row_cb.set_subtitle(&glib::markup_escape_text(&path_str));
                        let maybe_next = {
                            let mut st = h_cb.state.borrow_mut();
                            if let Some(s) = st.settings.as_mut() {
                                s.markdown_dir = path_str;
                                Some(s.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(next) = maybe_next {
                            let _ = h_cb.cmd_tx.send(DaemonCommand::UpdateSettings(next));
                        }
                    }
                }
            });
        });
    }

    {
        let h_clone = h.clone();
        md_open_btn.connect_clicked(move |_| {
            let path_opt = h_clone
                .state
                .borrow()
                .settings
                .as_ref()
                .map(|s| s.markdown_dir.clone());
            if let Some(path_str) = path_opt {
                if let Err(e) = std::fs::create_dir_all(&path_str) {
                    show_toast(&h_clone, &format!("Could not create folder: {e}"));
                    return;
                }
                match std::process::Command::new("xdg-open")
                    .arg(&path_str)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    Err(e) => {
                        show_toast(&h_clone, &format!("Could not open folder: {e}"));
                    }
                }
            }
        });
    }

    {
        let h_clone = h.clone();
        clear_btn.connect_clicked(move |_| {
            let confirm = adw::AlertDialog::builder()
                .heading("Clear Message History?")
                .body("This removes stored messages from the currently active storage backend.")
                .build();
            confirm.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
            confirm.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
            confirm.set_default_response(Some("cancel"));
            confirm.set_close_response("cancel");
            let tx = h_clone.cmd_tx.clone();
            let win_parent = h_clone.main_win.borrow().as_ref().map(|m| m.window.clone());
            confirm.choose(win_parent.as_ref(), gio::Cancellable::NONE, move |resp| {
                if resp == "clear" {
                    let _ = tx.send(DaemonCommand::ClearMessages);
                }
            });
        });
    }

    {
        let h_clone = h.clone();
        msg_notif_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.notify_message_received = active;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        sms_notif_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.notify_sms_received = active;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        enter_send_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let maybe_next = {
                let mut st = h_clone.state.borrow_mut();
                if let Some(s) = st.settings.as_mut() {
                    s.enter_to_send = active;
                    Some(s.clone())
                } else {
                    None
                }
            };
            if let Some(next) = maybe_next {
                let _ = h_clone.cmd_tx.send(DaemonCommand::UpdateSettings(next));
            }
        });
    }

    {
        let h_clone = h.clone();
        check_updates_btn.connect_clicked(move |_| {
            show_toast(&h_clone, "Checking for updates…");
            let _ = h_clone.update_cmd_tx.send(UpdateCommand::CheckNow);
        });
    }

    {
        let h_clone = h.clone();
        install_update_btn.connect_clicked(move |_| {
            show_update_confirm_dialog(&h_clone);
        });
    }

    {
        let h_clone = h.clone();
        let dlg_ref = dialog.clone();
        dialog.connect_closed(move |_| {
            let mut st = h_clone.state.borrow_mut();
            if st
                .open_settings
                .as_ref()
                .is_some_and(|o| o.dialog == dlg_ref)
            {
                st.open_settings = None;
            }
        });
    }

    h.state.borrow_mut().open_settings = Some(OpenSettingsDialog {
        dialog: dialog.clone(),
        dl_row,
        md_dir_row,
        stored_row,
        update_row,
        tailscale_row,
        relay_row,
        syncing,
        check_updates_btn,
        install_update_btn,
    });

    dialog.present(Some(&mw.window));
}

fn open_device_access_dialog(h: &UiHandles, device_id: &str) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };
    if let Some(existing) = h.state.borrow().open_device_access.clone() {
        if existing.device_id == device_id {
            existing.dialog.present(Some(&mw.window));
            return;
        }
        existing.dialog.force_close();
    }
    let Some(peer) = h
        .state
        .borrow()
        .devices
        .iter()
        .find(|d| d.device_id == device_id && d.paired)
        .cloned()
    else {
        show_toast(h, "Device must be paired to configure access methods");
        return;
    };

    let dialog = adw::PreferencesDialog::builder()
        .title(format!("Access for {}", peer.device_name))
        .search_enabled(false)
        .build();

    let page = adw::PreferencesPage::builder()
        .title("Sharing & access")
        .icon_name("network-wired-symbolic")
        .build();

    let summary_group = adw::PreferencesGroup::builder()
        .title("Current Connection")
        .build();
    let auto_group = adw::PreferencesGroup::builder()
        .title("Automatic Access")
        .description("In Auto mode, Armada prefers Local network, then Tailscale, then Relay")
        .build();
    let saved_group = adw::PreferencesGroup::builder()
        .title("Saved Access Methods")
        .description("Add static LAN, Tailscale, custom hostname, or relay routes")
        .build();
    let add_btn = gtk::Button::builder()
        .label("Add Method")
        .valign(gtk::Align::Center)
        .build();
    add_btn.add_css_class("suggested-action");
    {
        let h_c = h.clone();
        let id = device_id.to_string();
        add_btn.connect_clicked(move |_| {
            show_add_access_method_dialog(&h_c, &id);
        });
    }
    saved_group.set_header_suffix(Some(&add_btn));

    page.add(&summary_group);
    page.add(&auto_group);
    page.add(&saved_group);
    dialog.add(&page);

    let open = OpenDeviceAccessDialog {
        device_id: device_id.to_string(),
        dialog: dialog.clone(),
        page,
        summary_group,
        auto_group,
        saved_group,
        summary_rows: Rc::new(RefCell::new(Vec::new())),
        auto_rows: Rc::new(RefCell::new(Vec::new())),
        saved_rows: Rc::new(RefCell::new(Vec::new())),
    };

    {
        let h_clone = h.clone();
        let dlg_ref = dialog.clone();
        dialog.connect_closed(move |_| {
            let mut st = h_clone.state.borrow_mut();
            if st
                .open_device_access
                .as_ref()
                .is_some_and(|o| o.dialog == dlg_ref)
            {
                st.open_device_access = None;
            }
        });
    }

    h.state.borrow_mut().open_device_access = Some(open);
    sync_open_device_access_dialog(h);
    dialog.present(Some(&mw.window));
}

fn route_badge_widget(text: &str, active: bool) -> gtk::Label {
    let lbl = gtk::Label::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .margin_end(4)
        .build();
    lbl.add_css_class("caption");
    if active {
        lbl.add_css_class("accent");
    } else {
        lbl.add_css_class("dim-label");
    }
    lbl
}

fn set_default_route_button(
    h: &UiHandles,
    device_id: &str,
    route_id: String,
    is_default: bool,
) -> gtk::Button {
    let btn = gtk::Button::builder()
        .label(if is_default { "Default" } else { "Set as default" })
        .valign(gtk::Align::Center)
        .sensitive(!is_default)
        .build();
    if is_default {
        btn.add_css_class("success");
    }
    if !is_default {
        let h_c = h.clone();
        let dev_id = device_id.to_string();
        btn.connect_clicked(move |_| {
            let maybe_cfg = h_c
                .state
                .borrow()
                .devices
                .iter()
                .find(|d| d.device_id == dev_id)
                .map(|p| {
                    let mut cfg = p.access_config();
                    cfg.preferred_access_method_id = Some(route_id.clone());
                    cfg
                });
            if let Some(cfg) = maybe_cfg {
                let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                    device_id: dev_id.clone(),
                    config: cfg,
                });
                let _ = h_c.cmd_tx.send(DaemonCommand::ConnectPeerViaRoute {
                    device_id: dev_id.clone(),
                    route_id: Some(route_id.clone()),
                });
            }
        });
    }
    btn
}

fn sync_open_device_access_dialog(h: &UiHandles) {
    let Some(open) = h.state.borrow().open_device_access.clone() else {
        return;
    };
    let peer_opt = h
        .state
        .borrow()
        .devices
        .iter()
        .find(|d| d.device_id == open.device_id && d.paired)
        .cloned();
    let Some(peer) = peer_opt else {
        open.dialog.force_close();
        return;
    };
    let peer_names: std::collections::HashMap<String, String> = h
        .state
        .borrow()
        .devices
        .iter()
        .map(|d| (d.device_id.clone(), d.device_name.clone()))
        .collect();
    let _ = &open.page;

    open.dialog
        .set_title(&format!("Access for {}", peer.device_name));

    clear_group(&open.summary_group, &mut open.summary_rows.borrow_mut());
    clear_group(&open.auto_group, &mut open.auto_rows.borrow_mut());
    clear_group(&open.saved_group, &mut open.saved_rows.borrow_mut());

    let is_online = peer.state == ConnectionState::ConnectedAuthenticated;
    let active_route_desc = if is_online {
        match peer.active_transport {
            Some(ConnectionTransport::Lan) => peer
                .active_address
                .as_deref()
                .map(|a| format!("Active • Local network ({a})"))
                .unwrap_or_else(|| "Active • Local network".to_string()),
            Some(ConnectionTransport::Tailscale) => peer
                .active_address
                .as_deref()
                .map(|a| format!("Active • Tailscale ({a})"))
                .unwrap_or_else(|| "Active • Tailscale".to_string()),
            Some(ConnectionTransport::Relay) => {
                let via = peer
                    .active_relay_device_id
                    .as_deref()
                    .and_then(|rid| peer_names.get(rid).map(String::as_str))
                    .unwrap_or("paired device");
                format!("Active • Via {via}")
            }
            None => "Active".to_string(),
        }
    } else {
        peer.state.label().to_string()
    };

    let pref = peer.preferred_access_method_id.as_deref();
    let summary_row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&peer.device_name))
        .subtitle(glib::markup_escape_text(&active_route_desc))
        .build();
    summary_row.add_prefix(&gtk::Image::from_icon_name(peer.icon_name()));

    let auto_btn = gtk::Button::builder()
        .label(if pref.is_none() {
            "Auto (Default)"
        } else {
            "Use Auto"
        })
        .valign(gtk::Align::Center)
        .sensitive(pref.is_some())
        .build();
    if pref.is_some() {
        let h_c = h.clone();
        let dev_id = peer.device_id.clone();
        auto_btn.connect_clicked(move |_| {
            let maybe_cfg = h_c
                .state
                .borrow()
                .devices
                .iter()
                .find(|d| d.device_id == dev_id)
                .map(|p| {
                    let mut cfg = p.access_config();
                    cfg.preferred_access_method_id = None;
                    cfg
                });
            if let Some(cfg) = maybe_cfg {
                let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                    device_id: dev_id.clone(),
                    config: cfg,
                });
                let _ = h_c.cmd_tx.send(DaemonCommand::ConnectPeerViaRoute {
                    device_id: dev_id.clone(),
                    route_id: None,
                });
            }
        });
    }

    let reconnect_btn = gtk::Button::builder()
        .label("Reconnect")
        .valign(gtk::Align::Center)
        .build();
    {
        let tx = h.cmd_tx.clone();
        let dev_id = peer.device_id.clone();
        reconnect_btn.connect_clicked(move |_| {
            let _ = tx.send(DaemonCommand::ConnectPeerViaRoute {
                device_id: dev_id.clone(),
                route_id: None,
            });
        });
    }
    let summary_suffix = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();
    summary_suffix.append(&auto_btn);
    summary_suffix.append(&reconnect_btn);
    summary_row.add_suffix(&summary_suffix);
    let w_sum: gtk::Widget = summary_row.upcast();
    open.summary_group.add(&w_sum);
    open.summary_rows.borrow_mut().push(w_sum);

    // --- Automatic Access rows ---
    let lan_addrs: Vec<&str> = peer
        .discovered_addrs
        .iter()
        .chain(peer.known_addresses.iter())
        .map(String::as_str)
        .filter(|a| !is_tailscale_addr_str(a))
        .collect();
    let lan_sub = lan_addrs
        .first()
        .copied()
        .unwrap_or("Automatically discovered on local network");
    let lan_row = adw::ActionRow::builder()
        .title("Local network")
        .subtitle(glib::markup_escape_text(lan_sub))
        .build();
    let lan_suffix = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();
    if is_online && peer.active_transport == Some(ConnectionTransport::Lan) {
        lan_suffix.append(&route_badge_widget("Connected", true));
    }
    lan_suffix.append(&set_default_route_button(
        h,
        &peer.device_id,
        AUTO_LAN_ROUTE_ID.to_string(),
        pref == Some(AUTO_LAN_ROUTE_ID),
    ));
    let lan_switch = gtk::Switch::builder()
        .active(peer.allow_auto_lan)
        .valign(gtk::Align::Center)
        .build();
    {
        let h_c = h.clone();
        let dev_id = peer.device_id.clone();
        lan_switch.connect_active_notify(move |sw| {
            let active = sw.is_active();
            let maybe_cfg = h_c
                .state
                .borrow()
                .devices
                .iter()
                .find(|d| d.device_id == dev_id)
                .and_then(|p| {
                    if p.allow_auto_lan == active {
                        None
                    } else {
                        let mut cfg = p.access_config();
                        cfg.allow_auto_lan = active;
                        Some(cfg)
                    }
                });
            if let Some(cfg) = maybe_cfg {
                let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                    device_id: dev_id.clone(),
                    config: cfg,
                });
            }
        });
    }
    lan_suffix.append(&lan_switch);
    lan_row.add_suffix(&lan_suffix);
    let w_lan: gtk::Widget = lan_row.upcast();
    open.auto_group.add(&w_lan);
    open.auto_rows.borrow_mut().push(w_lan);

    let ts_sub = peer
        .tailscale_address
        .as_deref()
        .unwrap_or("No Tailscale address learned yet");
    let ts_row = adw::ActionRow::builder()
        .title("Tailscale IP")
        .subtitle(glib::markup_escape_text(ts_sub))
        .build();
    let ts_suffix = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();
    if is_online && peer.active_transport == Some(ConnectionTransport::Tailscale) {
        ts_suffix.append(&route_badge_widget("Connected", true));
    }
    ts_suffix.append(&set_default_route_button(
        h,
        &peer.device_id,
        AUTO_TAILSCALE_ROUTE_ID.to_string(),
        pref == Some(AUTO_TAILSCALE_ROUTE_ID),
    ));
    let ts_switch = gtk::Switch::builder()
        .active(peer.allow_auto_tailscale)
        .valign(gtk::Align::Center)
        .build();
    {
        let h_c = h.clone();
        let dev_id = peer.device_id.clone();
        ts_switch.connect_active_notify(move |sw| {
            let active = sw.is_active();
            let maybe_cfg = h_c
                .state
                .borrow()
                .devices
                .iter()
                .find(|d| d.device_id == dev_id)
                .and_then(|p| {
                    if p.allow_auto_tailscale == active {
                        None
                    } else {
                        let mut cfg = p.access_config();
                        cfg.allow_auto_tailscale = active;
                        Some(cfg)
                    }
                });
            if let Some(cfg) = maybe_cfg {
                let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                    device_id: dev_id.clone(),
                    config: cfg,
                });
            }
        });
    }
    ts_suffix.append(&ts_switch);
    ts_row.add_suffix(&ts_suffix);
    let w_ts: gtk::Widget = ts_row.upcast();
    open.auto_group.add(&w_ts);
    open.auto_rows.borrow_mut().push(w_ts);

    let auto_relay_row = adw::ActionRow::builder()
        .title("Automatic Relay")
        .subtitle(if peer.available_relay_peers.is_empty() {
            "No paired relay currently reaches this device"
        } else {
            "Allow reaching this device through another online paired device"
        })
        .build();
    let auto_relay_switch = gtk::Switch::builder()
        .active(peer.allow_auto_relay)
        .valign(gtk::Align::Center)
        .build();
    {
        let h_c = h.clone();
        let dev_id = peer.device_id.clone();
        auto_relay_switch.connect_active_notify(move |sw| {
            let active = sw.is_active();
            let maybe_cfg = h_c
                .state
                .borrow()
                .devices
                .iter()
                .find(|d| d.device_id == dev_id)
                .and_then(|p| {
                    if p.allow_auto_relay == active {
                        None
                    } else {
                        let mut cfg = p.access_config();
                        cfg.allow_auto_relay = active;
                        Some(cfg)
                    }
                });
            if let Some(cfg) = maybe_cfg {
                let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                    device_id: dev_id.clone(),
                    config: cfg,
                });
            }
        });
    }
    auto_relay_row.add_suffix(&auto_relay_switch);
    let w_ar: gtk::Widget = auto_relay_row.upcast();
    open.auto_group.add(&w_ar);
    open.auto_rows.borrow_mut().push(w_ar);

    for relay_id in &peer.available_relay_peers {
        let relay_name = peer_names
            .get(relay_id)
            .map(String::as_str)
            .unwrap_or(relay_id.as_str());
        let route_id = format!("{RELAY_ROUTE_PREFIX}{relay_id}");
        let r_row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&format!("Via {relay_name}")))
            .subtitle("Available • End-to-end encrypted relay")
            .build();
        let r_suffix = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        if is_online
            && peer.active_transport == Some(ConnectionTransport::Relay)
            && peer.active_relay_device_id.as_deref() == Some(relay_id.as_str())
        {
            r_suffix.append(&route_badge_widget("Connected", true));
        }
        let connect_btn = gtk::Button::builder()
            .label("Connect")
            .valign(gtk::Align::Center)
            .build();
        {
            let tx = h.cmd_tx.clone();
            let dev_id = peer.device_id.clone();
            let rid = route_id.clone();
            connect_btn.connect_clicked(move |_| {
                let _ = tx.send(DaemonCommand::ConnectPeerViaRoute {
                    device_id: dev_id.clone(),
                    route_id: Some(rid.clone()),
                });
            });
        }
        r_suffix.append(&connect_btn);
        r_suffix.append(&set_default_route_button(
            h,
            &peer.device_id,
            route_id.clone(),
            pref == Some(route_id.as_str()),
        ));
        r_row.add_suffix(&r_suffix);
        let w_r: gtk::Widget = r_row.upcast();
        open.auto_group.add(&w_r);
        open.auto_rows.borrow_mut().push(w_r);
    }

    // --- Saved Access Methods rows ---
    if peer.access_methods.is_empty() {
        let empty = adw::ActionRow::builder()
            .title("No saved access methods")
            .subtitle("Click Add Method to save a LAN IP, Tailscale address, hostname, or relay.")
            .activatable(false)
            .build();
        let w_empty: gtk::Widget = empty.upcast();
        open.saved_group.add(&w_empty);
        open.saved_rows.borrow_mut().push(w_empty);
    } else {
        for method in &peer.access_methods {
            let title = method
                .label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| method.kind.label());
            let sub = match method.kind {
                AccessMethodKind::Relay => {
                    let rid = method.relay_device_id.as_deref().unwrap_or("");
                    let rname = peer_names.get(rid).map(String::as_str).unwrap_or(rid);
                    let status = if peer.available_relay_peers.iter().any(|x| x == rid) {
                        "Available"
                    } else {
                        "Unavailable"
                    };
                    format!("Via {rname} • {status}")
                }
                _ => format!(
                    "{} • {}",
                    method.kind.label(),
                    method.address.as_deref().unwrap_or("")
                ),
            };
            let m_row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(title))
                .subtitle(glib::markup_escape_text(&sub))
                .build();
            let m_suffix = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .valign(gtk::Align::Center)
                .build();
            if is_online && peer.active_access_method_id.as_deref() == Some(method.id.as_str()) {
                m_suffix.append(&route_badge_widget("Connected", true));
            }
            if method.enabled {
                m_suffix.append(&set_default_route_button(
                    h,
                    &peer.device_id,
                    method.id.clone(),
                    pref == Some(method.id.as_str()),
                ));
            }
            let m_switch = gtk::Switch::builder()
                .active(method.enabled)
                .valign(gtk::Align::Center)
                .build();
            {
                let h_c = h.clone();
                let dev_id = peer.device_id.clone();
                let mid = method.id.clone();
                m_switch.connect_active_notify(move |sw| {
                    let active = sw.is_active();
                    let maybe_cfg = h_c
                        .state
                        .borrow()
                        .devices
                        .iter()
                        .find(|d| d.device_id == dev_id)
                        .and_then(|p| {
                            let mut cfg = p.access_config();
                            let m = cfg.access_methods.iter_mut().find(|x| x.id == mid)?;
                            if m.enabled == active {
                                return None;
                            }
                            m.enabled = active;
                            if !active && cfg.preferred_access_method_id.as_deref() == Some(mid.as_str()) {
                                cfg.preferred_access_method_id = None;
                            }
                            Some(cfg)
                        });
                    if let Some(cfg) = maybe_cfg {
                        let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                            device_id: dev_id.clone(),
                            config: cfg,
                        });
                    }
                });
            }
            let del_btn = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .valign(gtk::Align::Center)
                .tooltip_text("Remove access method")
                .build();
            del_btn.add_css_class("flat");
            {
                let h_c = h.clone();
                let dev_id = peer.device_id.clone();
                let mid = method.id.clone();
                del_btn.connect_clicked(move |_| {
                    let maybe_cfg = h_c
                        .state
                        .borrow()
                        .devices
                        .iter()
                        .find(|d| d.device_id == dev_id)
                        .map(|p| {
                            let mut cfg = p.access_config();
                            cfg.access_methods.retain(|x| x.id != mid);
                            if cfg.preferred_access_method_id.as_deref() == Some(mid.as_str()) {
                                cfg.preferred_access_method_id = None;
                            }
                            cfg
                        });
                    if let Some(cfg) = maybe_cfg {
                        let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                            device_id: dev_id.clone(),
                            config: cfg,
                        });
                    }
                });
            }
            m_suffix.append(&m_switch);
            m_suffix.append(&del_btn);
            m_row.add_suffix(&m_suffix);
            let w_m: gtk::Widget = m_row.upcast();
            open.saved_group.add(&w_m);
            open.saved_rows.borrow_mut().push(w_m);
        }
    }
}

fn show_add_access_method_dialog(h: &UiHandles, device_id: &str) {
    let parent_widget: Option<gtk::Widget> = h
        .state
        .borrow()
        .open_device_access
        .as_ref()
        .map(|o| o.dialog.clone().upcast())
        .or_else(|| h.main_win.borrow().as_ref().map(|m| m.window.clone().upcast()));
    let Some(parent) = parent_widget else {
        return;
    };

    let relay_candidates: Vec<(String, String)> = h
        .state
        .borrow()
        .devices
        .iter()
        .filter(|d| d.paired && d.device_id != device_id)
        .map(|d| (d.device_id.clone(), d.device_name.clone()))
        .collect();

    let dialog = adw::AlertDialog::builder()
        .heading("Add Access Method")
        .body("Add an IP address, hostname, or paired relay device.")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("add", "Add")]);
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("add"));
    dialog.set_close_response("cancel");

    let list_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list_box.add_css_class("boxed-list");

    let kind_model = gtk::StringList::new(&[
        "Local network",
        "Tailscale",
        "Via paired device (Relay)",
        "Custom address",
    ]);
    let kind_row = adw::ComboRow::builder()
        .title("Type")
        .model(&kind_model)
        .selected(0)
        .build();

    let addr_row = adw::EntryRow::builder()
        .title("Address (IP, IP:port, or hostname)")
        .build();

    let relay_labels: Vec<String> = if relay_candidates.is_empty() {
        vec!["No other paired devices".to_string()]
    } else {
        relay_candidates.iter().map(|(_, n)| n.clone()).collect()
    };
    let relay_refs: Vec<&str> = relay_labels.iter().map(String::as_str).collect();
    let relay_model = gtk::StringList::new(&relay_refs);
    let relay_row = adw::ComboRow::builder()
        .title("Relay Device")
        .model(&relay_model)
        .visible(false)
        .sensitive(!relay_candidates.is_empty())
        .build();

    let label_row = adw::EntryRow::builder()
        .title("Label (optional)")
        .build();

    let default_row = adw::SwitchRow::builder()
        .title("Set as default")
        .build();

    {
        let addr_c = addr_row.clone();
        let relay_c = relay_row.clone();
        kind_row.connect_selected_notify(move |row| {
            let is_relay = row.selected() == 2;
            addr_c.set_visible(!is_relay);
            relay_c.set_visible(is_relay);
        });
    }

    list_box.append(&kind_row);
    list_box.append(&addr_row);
    list_box.append(&relay_row);
    list_box.append(&label_row);
    list_box.append(&default_row);
    dialog.set_extra_child(Some(&list_box));

    let h_c = h.clone();
    let dev_id = device_id.to_string();
    dialog.choose(Some(&parent), gio::Cancellable::NONE, move |resp| {
        if resp != "add" {
            return;
        }
        let kind = match kind_row.selected() {
            0 => AccessMethodKind::Lan,
            1 => AccessMethodKind::Tailscale,
            2 => AccessMethodKind::Relay,
            _ => AccessMethodKind::Custom,
        };
        let label = {
            let s = label_row.text().trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        let (address, relay_device_id) = if kind == AccessMethodKind::Relay {
            let idx = relay_row.selected() as usize;
            let Some((rid, _)) = relay_candidates.get(idx) else {
                show_toast(&h_c, "Pair another device first to use Relay");
                return;
            };
            (None, Some(rid.clone()))
        } else {
            let a = addr_row.text().trim().to_string();
            if a.is_empty() {
                show_toast(&h_c, "Please enter an address");
                return;
            }
            (Some(a), None)
        };
        let set_default = default_row.is_active();
        let maybe_cfg = h_c
            .state
            .borrow()
            .devices
            .iter()
            .find(|d| d.device_id == dev_id)
            .map(|p| {
                let mut cfg = p.access_config();
                let new_id = format!(
                    "m-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                );
                if set_default {
                    cfg.preferred_access_method_id = Some(new_id.clone());
                }
                cfg.access_methods.push(AccessMethod {
                    id: new_id,
                    kind,
                    label,
                    address,
                    relay_device_id,
                    enabled: true,
                });
                cfg
            });
        if let Some(cfg) = maybe_cfg {
            let _ = h_c.cmd_tx.send(DaemonCommand::UpdatePeerAccessConfig {
                device_id: dev_id.clone(),
                config: cfg,
            });
            if set_default {
                let _ = h_c.cmd_tx.send(DaemonCommand::ConnectPeerViaRoute {
                    device_id: dev_id.clone(),
                    route_id: None,
                });
            }
        }
    });
}
