//! Full-screen device detail page (pushed onto the main `adw::NavigationView`).
//!
//! Layout: an `adw::NavigationSplitView` with a section sidebar (Overview, Access,
//! Recent Messages, File Transfers) and a `gtk::Stack` content pane.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::glib;
use adw::gtk;
use adw::prelude::*;
use libadwaita as adw;

use super::{
    clear_group, copy_text_to_clipboard, format_timestamp_hhmm, info_row, is_tailscale_addr_str,
    open_messages_dialog, open_send_files_dialog, show_add_access_method_dialog, show_toast,
    show_unpair_confirmation, UiHandles,
};
use crate::dbus_client::DaemonCommand;
use crate::models::{
    format_bytes, AccessMethodKind, ConnectionState, ConnectionTransport, FormFactor,
    MessageDirection, MessageRecord, PeerSnapshot, TransferDirection, TransferSnapshot,
    TransferStatus, AUTO_LAN_ROUTE_ID, AUTO_TAILSCALE_ROUTE_ID, RELAY_ROUTE_PREFIX,
};
use crate::sms_ui;

const DETAIL_PAGE_TAG: &str = "device-detail";
const MAX_DETAIL_MESSAGES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetailSection {
    Overview,
    Access,
    Messages,
    Transfers,
}

impl DetailSection {
    const ALL: [DetailSection; 4] = [
        DetailSection::Overview,
        DetailSection::Access,
        DetailSection::Messages,
        DetailSection::Transfers,
    ];

    fn title(self) -> &'static str {
        match self {
            DetailSection::Overview => "Overview",
            DetailSection::Access => "Access",
            DetailSection::Messages => "Recent Messages",
            DetailSection::Transfers => "File Transfers",
        }
    }

    fn icon_name(self) -> &'static str {
        match self {
            DetailSection::Overview => "dialog-information-symbolic",
            DetailSection::Access => "network-wired-symbolic",
            DetailSection::Messages => "mail-unread-symbolic",
            DetailSection::Transfers => "folder-download-symbolic",
        }
    }

    fn stack_name(self) -> &'static str {
        match self {
            DetailSection::Overview => "overview",
            DetailSection::Access => "access",
            DetailSection::Messages => "messages",
            DetailSection::Transfers => "transfers",
        }
    }

    fn index(self) -> i32 {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0) as i32
    }
}

type RowStore = Rc<RefCell<Vec<gtk::Widget>>>;

#[derive(Clone)]
struct AccessSection {
    summary_group: adw::PreferencesGroup,
    auto_group: adw::PreferencesGroup,
    saved_group: adw::PreferencesGroup,
    summary_rows: RowStore,
    auto_rows: RowStore,
    saved_rows: RowStore,
}

#[derive(Clone)]
pub(super) struct OpenDeviceDetail {
    device_id: String,
    pub(super) page: adw::NavigationPage,
    sidebar_title: adw::WindowTitle,
    sidebar_list: gtk::ListBox,
    actions_box: gtk::Box,
    overview_group: adw::PreferencesGroup,
    overview_rows: RowStore,
    access: AccessSection,
    messages_group: adw::PreferencesGroup,
    message_rows: RowStore,
    transfers_group: adw::PreferencesGroup,
    transfer_rows: RowStore,
    transfers_send_btn: gtk::Button,
}

impl OpenDeviceDetail {
    fn select_section(&self, section: DetailSection) {
        let row = self.sidebar_list.row_at_index(section.index());
        self.sidebar_list.select_row(row.as_ref());
    }
}

// ---------------------------------------------------------------------------
// Shared quick-action buttons (used on paired device tiles and in the detail header)
// ---------------------------------------------------------------------------

fn flat_icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let btn = gtk::Button::builder()
        .icon_name(icon)
        .valign(gtk::Align::Center)
        .tooltip_text(tooltip)
        .build();
    btn.add_css_class("flat");
    btn
}

pub(super) fn sms_icon_button(h: &UiHandles, device_id: &str) -> gtk::Button {
    let btn = flat_icon_button("chat-message-new-symbolic", "Open SMS & RCS chat window");
    let h_clone = h.clone();
    let id = device_id.to_string();
    btn.connect_clicked(move |_| {
        sms_ui::open_sms_window(&h_clone, Some(id.clone()), None, None);
    });
    btn
}

pub(super) fn messages_icon_button(h: &UiHandles, device_id: &str) -> gtk::Button {
    let btn = flat_icon_button("mail-unread-symbolic", "View and send text snippets");
    let h_clone = h.clone();
    let id = device_id.to_string();
    btn.connect_clicked(move |_| {
        open_messages_dialog(&h_clone, &id);
    });
    btn
}

pub(super) fn send_files_icon_button(h: &UiHandles, peer: &PeerSnapshot) -> gtk::Button {
    let is_authenticated = peer.state == ConnectionState::ConnectedAuthenticated;
    let btn = flat_icon_button(
        "document-send-symbolic",
        if is_authenticated {
            "Send files to this device"
        } else {
            "Device must be online to send files"
        },
    );
    btn.set_sensitive(is_authenticated);
    let h_clone = h.clone();
    let id = peer.device_id.clone();
    let name = peer.device_name.clone();
    btn.connect_clicked(move |_| {
        open_send_files_dialog(&h_clone, &id, &name);
    });
    btn
}

// ---------------------------------------------------------------------------
// Open / close
// ---------------------------------------------------------------------------

fn paired_peer(h: &UiHandles, device_id: &str) -> Option<PeerSnapshot> {
    h.state
        .borrow()
        .devices
        .iter()
        .find(|d| d.device_id == device_id && d.paired)
        .cloned()
}

fn scrolled_page(children: &[&adw::PreferencesGroup]) -> gtk::ScrolledWindow {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(20)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    for child in children {
        content.append(*child);
    }
    let clamp = adw::Clamp::builder()
        .maximum_size(640)
        .child(&content)
        .build();
    gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build()
}

fn sidebar_row(section: DetailSection) -> gtk::ListBoxRow {
    let row_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(6)
        .margin_end(6)
        .build();
    row_box.append(&gtk::Image::from_icon_name(section.icon_name()));
    row_box.append(
        &gtk::Label::builder()
            .label(section.title())
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build(),
    );
    gtk::ListBoxRow::builder().child(&row_box).build()
}

pub(super) fn open_device_detail(h: &UiHandles, device_id: &str, section: DetailSection) {
    let Some(mw) = h.main_win.borrow().clone() else {
        return;
    };

    let existing = h.state.borrow().open_device_detail.clone();
    if let Some(ex) = existing {
        if ex.device_id == device_id && mw.nav_view.visible_page().as_ref() == Some(&ex.page) {
            ex.select_section(section);
            mw.window.present();
            return;
        }
    }

    let Some(peer) = paired_peer(h, device_id) else {
        show_toast(h, "Device must be paired to view its details");
        return;
    };

    // --- Sidebar ---------------------------------------------------------
    let sidebar_title = adw::WindowTitle::new(&peer.device_name, "");
    let back_btn = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Back to devices")
        .build();
    {
        let nav = mw.nav_view.clone();
        back_btn.connect_clicked(move |_| {
            nav.pop();
        });
    }
    let sidebar_header = adw::HeaderBar::builder()
        .title_widget(&sidebar_title)
        .show_back_button(false)
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    sidebar_header.pack_start(&back_btn);

    let sidebar_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .build();
    sidebar_list.add_css_class("navigation-sidebar");
    for section in DetailSection::ALL {
        sidebar_list.append(&sidebar_row(section));
    }
    let sidebar_scrolled = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&sidebar_list)
        .build();
    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&sidebar_scrolled));
    let sidebar_page = adw::NavigationPage::builder()
        .title(&peer.device_name)
        .child(&sidebar_toolbar)
        .build();

    // --- Content ---------------------------------------------------------
    let content_title = adw::WindowTitle::new(section.title(), "");
    let actions_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(2)
        .valign(gtk::Align::Center)
        .build();
    let content_header = adw::HeaderBar::builder()
        .title_widget(&content_title)
        .show_back_button(false)
        .build();
    content_header.pack_end(&actions_box);

    // Overview page
    let overview_group = adw::PreferencesGroup::builder().title("Device").build();
    let danger_group = adw::PreferencesGroup::builder()
        .title("Danger Zone")
        .build();
    let unpair_row = adw::ActionRow::builder()
        .title("Unpair Device")
        .subtitle(
            "Remove this device from Armada. You will need to verify a new pairing code to reconnect.",
        )
        .activatable(false)
        .build();
    let unpair_btn = gtk::Button::builder()
        .label("Unpair")
        .valign(gtk::Align::Center)
        .build();
    unpair_btn.add_css_class("destructive-action");
    {
        let h_c = h.clone();
        let id = device_id.to_string();
        unpair_btn.connect_clicked(move |_| {
            let name = h_c.state.borrow().peer_name(&id);
            show_unpair_confirmation(&h_c, &id, &name);
        });
    }
    unpair_row.add_suffix(&unpair_btn);
    danger_group.add(&unpair_row);

    // Access page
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

    // Messages page
    let messages_group = adw::PreferencesGroup::builder()
        .title("Recent Messages")
        .build();
    let open_chat_btn = gtk::Button::builder()
        .label("Open Chat")
        .valign(gtk::Align::Center)
        .build();
    {
        let h_c = h.clone();
        let id = device_id.to_string();
        open_chat_btn.connect_clicked(move |_| {
            open_messages_dialog(&h_c, &id);
        });
    }
    messages_group.set_header_suffix(Some(&open_chat_btn));

    // Transfers page
    let transfers_group = adw::PreferencesGroup::builder()
        .title("File Transfers")
        .build();
    let transfers_send_btn = gtk::Button::builder()
        .label("Send Files")
        .valign(gtk::Align::Center)
        .sensitive(false)
        .build();
    {
        let h_c = h.clone();
        let id = device_id.to_string();
        transfers_send_btn.connect_clicked(move |_| {
            let name = h_c.state.borrow().peer_name(&id);
            open_send_files_dialog(&h_c, &id, &name);
        });
    }
    transfers_group.set_header_suffix(Some(&transfers_send_btn));

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();
    stack.add_named(
        &scrolled_page(&[&overview_group, &danger_group]),
        Some(DetailSection::Overview.stack_name()),
    );
    stack.add_named(
        &scrolled_page(&[&summary_group, &auto_group, &saved_group]),
        Some(DetailSection::Access.stack_name()),
    );
    stack.add_named(
        &scrolled_page(&[&messages_group]),
        Some(DetailSection::Messages.stack_name()),
    );
    stack.add_named(
        &scrolled_page(&[&transfers_group]),
        Some(DetailSection::Transfers.stack_name()),
    );

    let content_toolbar = adw::ToolbarView::new();
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.set_content(Some(&stack));
    let content_page = adw::NavigationPage::builder()
        .title(section.title())
        .child(&content_toolbar)
        .build();

    {
        let stack = stack.clone();
        let content_title = content_title.clone();
        let content_page = content_page.clone();
        sidebar_list.connect_row_selected(move |_, row| {
            let Some(row) = row else {
                return;
            };
            let Some(section) = DetailSection::ALL.get(row.index() as usize).copied() else {
                return;
            };
            stack.set_visible_child_name(section.stack_name());
            content_title.set_title(section.title());
            content_page.set_title(section.title());
        });
    }

    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(190.0)
        .max_sidebar_width(230.0)
        .sidebar_width_fraction(0.28)
        .sidebar(&sidebar_page)
        .content(&content_page)
        .build();

    let page = adw::NavigationPage::builder()
        .tag(DETAIL_PAGE_TAG)
        .title(&peer.device_name)
        .child(&split_view)
        .build();

    let open = OpenDeviceDetail {
        device_id: device_id.to_string(),
        page: page.clone(),
        sidebar_title,
        sidebar_list,
        actions_box,
        overview_group,
        overview_rows: Rc::new(RefCell::new(Vec::new())),
        access: AccessSection {
            summary_group,
            auto_group,
            saved_group,
            summary_rows: Rc::new(RefCell::new(Vec::new())),
            auto_rows: Rc::new(RefCell::new(Vec::new())),
            saved_rows: Rc::new(RefCell::new(Vec::new())),
        },
        messages_group,
        message_rows: Rc::new(RefCell::new(Vec::new())),
        transfers_group,
        transfer_rows: Rc::new(RefCell::new(Vec::new())),
        transfers_send_btn,
    };

    h.state.borrow_mut().open_device_detail = Some(open.clone());
    sync_open_device_detail(h);
    open.select_section(section);

    if mw.nav_view.find_page(DETAIL_PAGE_TAG).is_some() {
        // Another device's detail page is still in the stack; swap it out.
        mw.nav_view.replace(&[mw.main_page.clone(), page]);
    } else {
        mw.nav_view.push(&page);
    }
    mw.window.present();
}

/// Drop the open detail state and return to the main page.
pub(super) fn close_open_device_detail(h: &UiHandles) {
    let open = h.state.borrow_mut().open_device_detail.take();
    if open.is_some() {
        let nav = h.main_win.borrow().as_ref().map(|m| m.nav_view.clone());
        if let Some(nav) = nav {
            nav.pop_to_tag("main");
        }
    }
}

// ---------------------------------------------------------------------------
// Live sync
// ---------------------------------------------------------------------------

fn transport_label(h: &UiHandles, peer: &PeerSnapshot) -> Option<String> {
    if peer.state != ConnectionState::ConnectedAuthenticated {
        return None;
    }
    match peer.active_transport {
        Some(ConnectionTransport::Lan) => Some("Local network".to_string()),
        Some(ConnectionTransport::Tailscale) => Some("Tailscale".to_string()),
        Some(ConnectionTransport::Relay) => {
            let via = peer
                .active_relay_device_id
                .as_deref()
                .map(|rid| h.state.borrow().peer_name(rid))
                .unwrap_or_else(|| "paired device".to_string());
            Some(format!("Via {via}"))
        }
        None => None,
    }
}

fn status_summary(h: &UiHandles, peer: &PeerSnapshot, with_battery: bool) -> String {
    let mut s = peer.state.label().to_string();
    if let Some(t) = transport_label(h, peer) {
        s.push_str(&format!(" • {t}"));
    }
    if with_battery {
        if let Some(bat_str) = peer.battery.as_ref().and_then(|b| b.summary()) {
            s.push_str(&format!(" • {bat_str}"));
        }
    }
    s
}

fn form_factor_label(ff: FormFactor) -> Option<&'static str> {
    match ff {
        FormFactor::Phone => Some("Phone"),
        FormFactor::Tablet => Some("Tablet"),
        FormFactor::Desktop => Some("Desktop"),
        FormFactor::Laptop => Some("Laptop"),
        FormFactor::Unknown => None,
    }
}

/// Refresh every section of the open detail page; pops back to the main page if
/// the device is no longer paired.
pub(super) fn sync_open_device_detail(h: &UiHandles) {
    let Some(open) = h.state.borrow().open_device_detail.clone() else {
        return;
    };
    let Some(peer) = paired_peer(h, &open.device_id) else {
        close_open_device_detail(h);
        return;
    };

    open.sidebar_title.set_title(&peer.device_name);
    open.sidebar_title
        .set_subtitle(&status_summary(h, &peer, true));
    open.page.set_title(&peer.device_name);

    sync_actions(h, &open, &peer);
    sync_overview(h, &open, &peer);

    let peer_names: HashMap<String, String> = h
        .state
        .borrow()
        .devices
        .iter()
        .map(|d| (d.device_id.clone(), d.device_name.clone()))
        .collect();
    clear_group(
        &open.access.summary_group,
        &mut open.access.summary_rows.borrow_mut(),
    );
    clear_group(
        &open.access.auto_group,
        &mut open.access.auto_rows.borrow_mut(),
    );
    clear_group(
        &open.access.saved_group,
        &mut open.access.saved_rows.borrow_mut(),
    );
    render_access_section(h, &open.access, &peer, &peer_names);

    sync_messages(h, &open, &peer);
    sync_transfers(h, &open, &peer);
}

pub(super) fn sync_open_device_detail_messages(h: &UiHandles) {
    let Some(open) = h.state.borrow().open_device_detail.clone() else {
        return;
    };
    if let Some(peer) = paired_peer(h, &open.device_id) {
        sync_messages(h, &open, &peer);
    }
}

pub(super) fn sync_open_device_detail_transfers(h: &UiHandles) {
    let Some(open) = h.state.borrow().open_device_detail.clone() else {
        return;
    };
    if let Some(peer) = paired_peer(h, &open.device_id) {
        sync_transfers(h, &open, &peer);
    }
}

fn sync_actions(h: &UiHandles, open: &OpenDeviceDetail, peer: &PeerSnapshot) {
    while let Some(child) = open.actions_box.first_child() {
        open.actions_box.remove(&child);
    }
    if peer.supports_sms() {
        open.actions_box
            .append(&sms_icon_button(h, &peer.device_id));
    }
    open.actions_box
        .append(&messages_icon_button(h, &peer.device_id));
    open.actions_box.append(&send_files_icon_button(h, peer));
}

fn sync_overview(h: &UiHandles, open: &OpenDeviceDetail, peer: &PeerSnapshot) {
    clear_group(&open.overview_group, &mut open.overview_rows.borrow_mut());

    let mut rows: Vec<adw::ActionRow> = vec![
        info_row("Name", &peer.device_name),
        info_row("Status", &status_summary(h, peer, false)),
    ];
    if let Some(bat_str) = peer
        .battery
        .as_ref()
        .filter(|b| b.is_present)
        .and_then(|b| b.summary())
    {
        rows.push(info_row("Battery", &bat_str));
    }
    let mut type_str = peer.device_type.label().to_string();
    if let Some(ff) = peer.form_factor.and_then(FormFactor::normalize) {
        if let Some(label) = form_factor_label(ff) {
            type_str.push_str(&format!(" • {label}"));
        }
    }
    rows.push(info_row("Device type", &type_str));
    if let Some(fp) = peer.cert_fingerprint.as_deref().filter(|s| !s.is_empty()) {
        rows.push(info_row("Certificate fingerprint", fp));
    }

    for row in rows {
        let w: gtk::Widget = row.upcast();
        open.overview_group.add(&w);
        open.overview_rows.borrow_mut().push(w);
    }
}

fn empty_row(title: &str, subtitle: &str) -> gtk::Widget {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable(false)
        .build()
        .upcast()
}

fn sync_messages(h: &UiHandles, open: &OpenDeviceDetail, peer: &PeerSnapshot) {
    let recent: Vec<MessageRecord> = h
        .state
        .borrow()
        .messages
        .iter()
        .rev()
        .filter(|m| m.device_id == open.device_id)
        .take(MAX_DETAIL_MESSAGES)
        .cloned()
        .collect();

    clear_group(&open.messages_group, &mut open.message_rows.borrow_mut());

    if recent.is_empty() {
        let w = empty_row(
            "No messages",
            "Text snippets exchanged with this device will appear here.",
        );
        open.messages_group.add(&w);
        open.message_rows.borrow_mut().push(w);
        return;
    }

    for msg in recent {
        let prefix = match msg.direction {
            MessageDirection::Incoming => format!("From {}", peer.device_name),
            MessageDirection::Outgoing => "Sent".to_string(),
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

        let copy_btn = flat_icon_button("edit-copy-symbolic", "Copy snippet");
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
        open.messages_group.add(&w);
        open.message_rows.borrow_mut().push(w);
    }
}

fn sync_transfers(h: &UiHandles, open: &OpenDeviceDetail, peer: &PeerSnapshot) {
    let transfers: Vec<TransferSnapshot> = h
        .state
        .borrow()
        .transfers
        .iter()
        .filter(|t| t.peer_id == open.device_id)
        .cloned()
        .collect();

    open.transfers_send_btn
        .set_sensitive(peer.state == ConnectionState::ConnectedAuthenticated);
    clear_group(&open.transfers_group, &mut open.transfer_rows.borrow_mut());

    if transfers.is_empty() {
        let w = empty_row(
            "No file transfers",
            "Active and recent file transfers with this device will appear here.",
        );
        open.transfers_group.add(&w);
        open.transfer_rows.borrow_mut().push(w);
        return;
    }

    // Active transfers first, then recent ones in reverse order.
    let mut ordered: Vec<&TransferSnapshot> = transfers.iter().rev().collect();
    ordered.sort_by_key(|t| !t.status.is_active());

    for transfer in ordered {
        let w = build_transfer_row(h, transfer, &peer.device_name);
        open.transfers_group.add(&w);
        open.transfer_rows.borrow_mut().push(w);
    }
}

fn build_transfer_row(h: &UiHandles, transfer: &TransferSnapshot, peer_name: &str) -> gtk::Widget {
    let direction_title = match transfer.direction {
        TransferDirection::Outgoing => format!("Sending to {peer_name}"),
        TransferDirection::Incoming => format!("Receiving from {peer_name}"),
    };

    let files_summary = match transfer.items.as_slice() {
        [] => "0 files".to_string(),
        [single] => single.name.clone(),
        [first, rest @ ..] => format!(
            "{} files ({}, +{} more)",
            transfer.items.len(),
            first.name,
            rest.len()
        ),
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

    pref_row.upcast()
}

// ---------------------------------------------------------------------------
// Access section (moved from the former "Device Access" modal)
// ---------------------------------------------------------------------------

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
        .label(if is_default {
            "Default"
        } else {
            "Set as default"
        })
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
fn render_access_section(
    h: &UiHandles,
    open: &AccessSection,
    peer: &PeerSnapshot,
    peer_names: &HashMap<String, String>,
) {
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
                            if !active
                                && cfg.preferred_access_method_id.as_deref() == Some(mid.as_str())
                            {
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
