use std::cell::RefCell;
use std::rc::Rc;

use adw::gio;
use adw::glib;
use adw::gtk;
use adw::prelude::*;
use libadwaita as adw;
use tokio::sync::mpsc;

use crate::dbus_client::{DaemonCommand, UiEvent};
use crate::models::{
    format_bytes, ConnectionState, LocalInfo, PeerSnapshot, PendingPairInfo, TransferDirection,
    TransferSnapshot, TransferStatus,
};

struct AppState {
    online: bool,
    local_info: Option<LocalInfo>,
    devices: Vec<PeerSnapshot>,
    transfers: Vec<TransferSnapshot>,
    incoming_pairs: Vec<PendingPairInfo>,

    incoming_rows: Vec<gtk::Widget>,
    paired_rows: Vec<gtk::Widget>,
    nearby_rows: Vec<gtk::Widget>,
    transfer_rows: Vec<gtk::Widget>,
}

impl AppState {
    fn new() -> Self {
        Self {
            online: false,
            local_info: None,
            devices: Vec::new(),
            transfers: Vec::new(),
            incoming_pairs: Vec::new(),
            incoming_rows: Vec::new(),
            paired_rows: Vec::new(),
            nearby_rows: Vec::new(),
            transfer_rows: Vec::new(),
        }
    }

    fn peer_name(&self, peer_id: &str) -> String {
        self.devices
            .iter()
            .find(|d| d.device_id == peer_id)
            .map(|d| d.device_name.clone())
            .unwrap_or_else(|| peer_id.to_string())
    }
}

#[derive(Clone)]
struct UiHandles {
    app: adw::Application,
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    window_title: adw::WindowTitle,
    banner: adw::Banner,
    discover_btn: gtk::Button,
    connect_ip_btn: gtk::Button,
    info_btn: gtk::Button,
    incoming_group: adw::PreferencesGroup,
    paired_group: adw::PreferencesGroup,
    nearby_group: adw::PreferencesGroup,
    transfers_group: adw::PreferencesGroup,
    cmd_tx: mpsc::UnboundedSender<DaemonCommand>,
    state: Rc<RefCell<AppState>>,
}

pub fn build_ui(
    app: &adw::Application,
    cmd_tx: mpsc::UnboundedSender<DaemonCommand>,
    mut ui_rx: mpsc::UnboundedReceiver<UiEvent>,
) {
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

    let header = adw::HeaderBar::builder()
        .title_widget(&window_title)
        .build();
    header.pack_start(&discover_btn);
    header.pack_end(&info_btn);
    header.pack_end(&connect_ip_btn);

    let banner = adw::Banner::builder()
        .title("Armada background daemon is not running. Start armada-daemon or run systemctl --user start armada-daemon.")
        .button_label("Retry")
        .revealed(true)
        .build();

    let incoming_group = adw::PreferencesGroup::builder()
        .title("Incoming Pairing Requests")
        .visible(false)
        .build();

    let paired_group = adw::PreferencesGroup::builder()
        .title("Paired Devices")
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
    toolbar_view.set_content(Some(&scrolled));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Armada")
        .default_width(680)
        .default_height(620)
        .content(&toast_overlay)
        .build();

    let handles = UiHandles {
        app: app.clone(),
        window: window.clone(),
        toast_overlay,
        window_title,
        banner: banner.clone(),
        discover_btn: discover_btn.clone(),
        connect_ip_btn: connect_ip_btn.clone(),
        info_btn: info_btn.clone(),
        incoming_group,
        paired_group,
        nearby_group,
        transfers_group,
        cmd_tx: cmd_tx.clone(),
        state: Rc::new(RefCell::new(AppState::new())),
    };

    // Initial empty-state rendering
    render_all(&handles);

    // Header bar & banner callbacks
    {
        let tx = cmd_tx.clone();
        banner.connect_button_clicked(move |_| {
            let _ = tx.send(DaemonCommand::Reconnect);
        });
    }
    {
        let tx = cmd_tx.clone();
        discover_btn.connect_clicked(move |_| {
            let _ = tx.send(DaemonCommand::TriggerDiscovery);
        });
    }
    {
        let h = handles.clone();
        connect_ip_btn.connect_clicked(move |_| {
            show_connect_by_ip_dialog(&h);
        });
    }
    {
        let h = handles.clone();
        info_btn.connect_clicked(move |_| {
            show_local_info_dialog(&h);
        });
    }

    // Consume D-Bus events on the GTK main loop
    let handles_loop = handles.clone();
    glib::MainContext::default().spawn_local(async move {
        while let Some(event) = ui_rx.recv().await {
            handle_ui_event(&handles_loop, event);
        }
    });

    window.present();
}

fn handle_ui_event(h: &UiHandles, event: UiEvent) {
    match event {
        UiEvent::DaemonOnline {
            local_info,
            devices,
            transfers,
            pending_pairs,
        } => {
            {
                let mut st = h.state.borrow_mut();
                st.online = true;
                st.local_info = Some(local_info.clone());
                st.devices = devices;
                st.transfers = transfers;
                st.incoming_pairs = merge_incoming_pairs(&st.devices, Some(pending_pairs));
            }
            h.banner.set_revealed(false);
            h.window_title.set_subtitle(&local_info.device_name);
            h.discover_btn.set_sensitive(true);
            h.connect_ip_btn.set_sensitive(true);
            h.info_btn.set_sensitive(true);
            render_all(h);
        }
        UiEvent::DaemonOffline { reason } => {
            tracing::debug!("Daemon offline: {reason}");
            {
                let mut st = h.state.borrow_mut();
                st.online = false;
                st.local_info = None;
                st.devices.clear();
                st.transfers.clear();
                st.incoming_pairs.clear();
            }
            h.banner.set_revealed(true);
            h.window_title.set_subtitle("Offline");
            h.discover_btn.set_sensitive(false);
            h.connect_ip_btn.set_sensitive(false);
            h.info_btn.set_sensitive(false);
            render_all(h);
        }
        UiEvent::LocalInfoUpdated(info) => {
            h.window_title.set_subtitle(&info.device_name);
            h.state.borrow_mut().local_info = Some(info);
        }
        UiEvent::DevicesUpdated(devices) => {
            {
                let mut st = h.state.borrow_mut();
                st.devices = devices;
                st.incoming_pairs = merge_incoming_pairs(&st.devices, None);
            }
            render_incoming_pairs(h);
            render_paired_devices(h);
            render_nearby_devices(h);
            render_transfers(h);
        }
        UiEvent::TransfersUpdated(transfers) => {
            h.state.borrow_mut().transfers = transfers;
            render_transfers(h);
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
        UiEvent::Toast(msg) => {
            show_toast(h, &msg);
        }
    }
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

fn show_toast(h: &UiHandles, msg: &str) {
    let toast = adw::Toast::new(msg);
    toast.set_timeout(4);
    h.toast_overlay.add_toast(toast);
}

fn clear_group(group: &adw::PreferencesGroup, rows: &mut Vec<gtk::Widget>) {
    for widget in rows.drain(..) {
        group.remove(&widget);
    }
}

fn render_all(h: &UiHandles) {
    render_incoming_pairs(h);
    render_paired_devices(h);
    render_nearby_devices(h);
    render_transfers(h);
}

fn render_incoming_pairs(h: &UiHandles) {
    let incoming = {
        let st = h.state.borrow();
        st.incoming_pairs.clone()
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&h.incoming_group, &mut st.incoming_rows);
    }

    h.incoming_group.set_visible(!incoming.is_empty());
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
        row.add_prefix(&gtk::Image::from_icon_name(req.device_type.icon_name()));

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
        h.incoming_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().incoming_rows = added;
}

fn render_paired_devices(h: &UiHandles) {
    let (online, paired) = {
        let st = h.state.borrow();
        let paired: Vec<PeerSnapshot> = st.devices.iter().filter(|d| d.paired).cloned().collect();
        (st.online, paired)
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&h.paired_group, &mut st.paired_rows);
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
        h.paired_group.add(&w);
        added.push(w);
        h.state.borrow_mut().paired_rows = added;
        return;
    }

    for peer in paired {
        let mut subtitle = peer.state.label().to_string();
        if let Some(bat) = &peer.battery {
            if let Some(bat_str) = bat.summary() {
                subtitle.push_str(&format!(" • {bat_str}"));
            }
        }

        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&peer.device_name))
            .subtitle(glib::markup_escape_text(&subtitle))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(peer.device_type.icon_name()));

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

        suffix_box.append(&send_btn);
        suffix_box.append(&unpair_btn);
        row.add_suffix(&suffix_box);

        let w: gtk::Widget = row.upcast();
        h.paired_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().paired_rows = added;
}

fn render_nearby_devices(h: &UiHandles) {
    let (online, nearby) = {
        let st = h.state.borrow();
        let nearby: Vec<PeerSnapshot> = st.devices.iter().filter(|d| !d.paired).cloned().collect();
        (st.online, nearby)
    };

    {
        let mut st = h.state.borrow_mut();
        clear_group(&h.nearby_group, &mut st.nearby_rows);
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
        h.nearby_group.add(&w);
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

        let outgoing_pending = peer
            .pending_pairing
            .as_ref()
            .filter(|p| !p.incoming);

        let subtitle = if let Some(pending) = outgoing_pending {
            format!(
                "Pairing pending (code {}) • {}",
                pending.verification_code, addr_text
            )
        } else {
            addr_text
        };

        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&peer.device_name))
            .subtitle(glib::markup_escape_text(&subtitle))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(peer.device_type.icon_name()));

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
        h.nearby_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().nearby_rows = added;
}

fn render_transfers(h: &UiHandles) {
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
        clear_group(&h.transfers_group, &mut st.transfer_rows);
    }

    let mut added = Vec::new();
    if transfers.is_empty() {
        let empty_row = adw::ActionRow::builder()
            .title("No file transfers")
            .subtitle("Active and recent file transfers will appear here.")
            .activatable(false)
            .build();
        let w: gtk::Widget = empty_row.upcast();
        h.transfers_group.add(&w);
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
        h.transfers_group.add(&w);
        added.push(w);
    }

    h.state.borrow_mut().transfer_rows = added;
}

fn open_send_files_dialog(h: &UiHandles, device_id: &str, device_name: &str) {
    let dialog = gtk::FileDialog::builder()
        .title(format!("Send Files to {device_name}"))
        .modal(true)
        .build();

    let tx = h.cmd_tx.clone();
    let id = device_id.to_string();
    let name = device_name.to_string();
    let h_clone = h.clone();

    dialog.open_multiple(Some(&h.window), gio::Cancellable::NONE, move |res| {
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

    dialog.choose(Some(&h.window), gio::Cancellable::NONE, move |response| {
        if response == "unpair" {
            let _ = tx.send(DaemonCommand::UnpairDevice {
                device_id: id.clone(),
                device_name: name.clone(),
            });
        }
    });
}

fn show_connect_by_ip_dialog(h: &UiHandles) {
    let dialog = adw::AlertDialog::builder()
        .heading("Connect by IP")
        .body("Enter the remote device's IP address and TCP port (e.g. 192.168.1.42:7420).")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("connect", "Connect")]);
    dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("connect"));
    dialog.set_close_response("cancel");

    let entry = gtk::Entry::builder()
        .placeholder_text("192.168.1.42:7420")
        .activates_default(true)
        .margin_top(6)
        .build();
    dialog.set_extra_child(Some(&entry));

    let h_clone = h.clone();
    dialog.choose(Some(&h.window), gio::Cancellable::NONE, move |response| {
        if response == "connect" {
            let addr = entry.text().trim().to_string();
            if addr.is_empty() {
                show_toast(&h_clone, "Please enter an ip:port address");
                return;
            }
            let _ = h_clone
                .cmd_tx
                .send(DaemonCommand::RequestPairByAddress { address: addr });
        }
    });
}

fn show_local_info_dialog(h: &UiHandles) {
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

    list_box.append(&info_row("Device Name", &format!("{} ({})", info.device_name, info.device_type.label())));
    list_box.append(&info_row("Device UUID", &info.device_id));
    list_box.append(&info_row("Ports", &ports));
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
    dialog.choose(Some(&h.window), gio::Cancellable::NONE, |_| {});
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
    let dialog = gtk::FileDialog::builder()
        .title("Select Download Directory")
        .modal(true)
        .build();

    let tx = h.cmd_tx.clone();
    dialog.select_folder(Some(&h.window), gio::Cancellable::NONE, move |res| {
        if let Ok(folder) = res {
            if let Some(path) = folder.path() {
                let _ = tx.send(DaemonCommand::SetDownloadDir {
                    path: path.display().to_string(),
                });
            }
        }
    });
}
