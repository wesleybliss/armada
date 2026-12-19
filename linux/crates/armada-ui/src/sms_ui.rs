use std::collections::HashMap;
use std::sync::Once;

use adw::glib;
use adw::gtk;
use adw::prelude::*;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use libadwaita as adw;

use crate::dbus_client::DaemonCommand;
use crate::models::{
    ConnectionState, PeerSnapshot, SmsConversation, SmsDeviceCapabilities, SmsMessage,
    SmsStyleKind, SmsStyleSpan, SmsTransport, MAX_TEXT_MESSAGE_BYTES,
};
use crate::ui::{
    buffer_text, copy_text_to_clipboard, format_timestamp_hhmm, open_main_window, UiHandles,
};

#[derive(Default)]
pub struct SmsUiStore {
    pub conversations_by_device: HashMap<String, Vec<SmsConversation>>,
    pub messages_by_thread: HashMap<(String, String), Vec<SmsMessage>>,
    pub capabilities_by_device: HashMap<String, SmsDeviceCapabilities>,
    pub open_window: Option<OpenSmsWindow>,
    pub open_quick_reply: Option<OpenQuickReplyWindow>,
    pub pending_target: Option<(Option<String>, Option<String>)>,
}

#[derive(Clone)]
pub struct OpenSmsWindow {
    pub window: adw::ApplicationWindow,
    pub toast_overlay: adw::ToastOverlay,
    pub banner: adw::Banner,
    pub device_dropdown: gtk::DropDown,
    pub device_ids: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    pub search_entry: gtk::SearchEntry,
    pub conv_list: gtk::ListBox,
    pub chat_avatar: adw::Avatar,
    pub chat_title: adw::WindowTitle,
    pub chat_badge: gtk::Label,
    pub load_older_btn: gtk::Button,
    pub msg_list: gtk::Box,
    pub msg_scroll: gtk::ScrolledWindow,
    pub buffer: gtk::TextBuffer,
    pub send_btn: gtk::Button,
    pub text_view: gtk::TextView,
    pub split_view: adw::NavigationSplitView,
    pub selected_device_id: std::rc::Rc<std::cell::RefCell<Option<String>>>,
    pub selected_thread_key: std::rc::Rc<std::cell::RefCell<Option<String>>>,
    pub sending: std::rc::Rc<std::cell::Cell<bool>>,
    pub last_msg_count: std::rc::Rc<std::cell::Cell<usize>>,
    pub syncing_dropdown: std::rc::Rc<std::cell::Cell<bool>>,
}

#[derive(Clone)]
pub struct OpenQuickReplyWindow {
    pub window: adw::ApplicationWindow,
    pub toast_overlay: adw::ToastOverlay,
    pub avatar: adw::Avatar,
    pub title_lbl: gtk::Label,
    pub subtitle_lbl: gtk::Label,
    pub badge_lbl: gtk::Label,
    pub preview_lbl: gtk::Label,
    pub buffer: gtk::TextBuffer,
    pub send_btn: gtk::Button,
    pub text_view: gtk::TextView,
    pub device_id: String,
    pub thread_key: String,
    pub sending: std::rc::Rc<std::cell::Cell<bool>>,
}

static CSS_ONCE: Once = Once::new();

fn ensure_sms_css() {
    CSS_ONCE.call_once(|| {
        let Some(display) = gtk::gdk::Display::default() else {
            return;
        };
        let provider = gtk::CssProvider::new();
        provider.load_from_data(
            "
            .armada-sms-bubble-in {
                background-color: alpha(currentColor, 0.08);
                border-radius: 14px;
            }
            .armada-sms-bubble-out {
                background-color: alpha(@accent_bg_color, 0.22);
                border-radius: 14px;
            }
            .armada-sms-badge {
                background-color: alpha(@accent_bg_color, 0.18);
                color: @accent_color;
                border-radius: 999px;
                padding: 2px 8px;
                font-size: 0.78em;
                font-weight: 700;
            }
            .armada-sms-unread-pill {
                background-color: @accent_bg_color;
                color: @accent_fg_color;
                border-radius: 999px;
                padding: 1px 7px;
                font-size: 0.75em;
                font-weight: 700;
            }
            ",
        );
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

fn load_avatar_texture(path: Option<&str>) -> Option<gtk::gdk::Texture> {
    let p = path?;
    if p.trim().is_empty() {
        return None;
    }
    gtk::gdk::Texture::from_filename(p).ok()
}

fn apply_avatar(avatar: &adw::Avatar, name: &str, avatar_path: Option<&str>) {
    avatar.set_text(Some(name));
    if let Some(tex) = load_avatar_texture(avatar_path) {
        avatar.set_custom_image(Some(&tex));
    } else {
        avatar.set_custom_image(gtk::gdk::Paintable::NONE);
    }
}

fn sms_capable_paired_peers(peers: &[PeerSnapshot]) -> Vec<PeerSnapshot> {
    let mut list: Vec<PeerSnapshot> = peers
        .iter()
        .filter(|p| p.paired && p.supports_sms())
        .cloned()
        .collect();
    list.sort_by(|a, b| {
        let a_on = a.state == ConnectionState::ConnectedAuthenticated;
        let b_on = b.state == ConnectionState::ConnectedAuthenticated;
        b_on.cmp(&a_on).then_with(|| a.device_name.cmp(&b.device_name))
    });
    list
}

fn resolve_target_device(h: &UiHandles, requested: Option<&str>) -> Option<String> {
    let st = h.state.borrow();
    if let Some(req) = requested {
        if st
            .devices
            .iter()
            .any(|d| d.device_id == req && d.supports_sms())
            || st.sms.conversations_by_device.contains_key(req)
        {
            return Some(req.to_string());
        }
    }
    let sms_peers = sms_capable_paired_peers(&st.devices);
    sms_peers.first().map(|d| d.device_id.clone())
}

pub fn open_sms_window(
    h: &UiHandles,
    device_id: Option<String>,
    thread_key: Option<String>,
    startup_id: Option<String>,
) {
    ensure_sms_css();

    if let Some(existing) = h.state.borrow().sms.open_window.clone() {
        if let Some(ref did) = device_id {
            *existing.selected_device_id.borrow_mut() = Some(did.clone());
        }
        if let Some(ref tk) = thread_key {
            *existing.selected_thread_key.borrow_mut() = Some(tk.clone());
        }
        if let Some(ref tok) = startup_id {
            existing.window.set_startup_id(tok);
        }
        existing.window.present();
        request_device_and_thread_sync(h, &existing);
        sync_sms_window(h);
        return;
    }

    let initial_dev = resolve_target_device(h, device_id.as_deref()).or(device_id.clone());
    if initial_dev.is_none() || thread_key.is_some() {
        h.state.borrow_mut().sms.pending_target = Some((device_id.clone(), thread_key.clone()));
    }

    let selected_device_id = std::rc::Rc::new(std::cell::RefCell::new(initial_dev.clone()));
    let selected_thread_key = std::rc::Rc::new(std::cell::RefCell::new(thread_key.clone()));
    let device_ids = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sending = std::rc::Rc::new(std::cell::Cell::new(false));
    let last_msg_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let syncing_dropdown = std::rc::Rc::new(std::cell::Cell::new(false));

    // --- Sidebar ---
    let sidebar_title = adw::WindowTitle::new("Messages", "");
    let refresh_btn = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text("Refresh conversations")
        .build();
    let devices_btn = gtk::Button::builder()
        .icon_name("computer-symbolic")
        .tooltip_text("Open Armada Devices")
        .build();

    let sidebar_header = adw::HeaderBar::builder()
        .title_widget(&sidebar_title)
        .build();
    sidebar_header.pack_start(&refresh_btn);
    sidebar_header.pack_end(&devices_btn);

    let device_dropdown = gtk::DropDown::from_strings(&["No SMS-capable device paired"]);
    device_dropdown.set_margin_start(10);
    device_dropdown.set_margin_end(10);
    device_dropdown.set_margin_top(6);
    device_dropdown.set_visible(false);

    let search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search conversations…")
        .margin_start(10)
        .margin_end(10)
        .margin_top(6)
        .margin_bottom(6)
        .build();

    let conv_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .build();
    conv_list.add_css_class("navigation-sidebar");

    let conv_scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&conv_list)
        .build();

    let sidebar_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    sidebar_box.append(&device_dropdown);
    sidebar_box.append(&search_entry);
    sidebar_box.append(&conv_scroll);

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&sidebar_box));

    let sidebar_page = adw::NavigationPage::builder()
        .title("Messages")
        .child(&sidebar_toolbar)
        .build();

    // --- Chat pane ---
    let chat_avatar = adw::Avatar::builder()
        .size(32)
        .text("SMS")
        .show_initials(true)
        .build();
    let chat_title = adw::WindowTitle::new("Select a conversation", "");
    let chat_badge = gtk::Label::builder()
        .label("SMS")
        .visible(false)
        .valign(gtk::Align::Center)
        .build();
    chat_badge.add_css_class("armada-sms-badge");

    let header_title_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    header_title_box.append(&chat_avatar);
    header_title_box.append(&chat_title);
    header_title_box.append(&chat_badge);

    let chat_header = adw::HeaderBar::builder()
        .title_widget(&header_title_box)
        .build();

    let banner = adw::Banner::builder()
        .title("Phone is offline or SMS history permission is not granted.")
        .revealed(false)
        .build();

    let load_older_btn = gtk::Button::builder()
        .label("Load older messages")
        .halign(gtk::Align::Center)
        .margin_top(6)
        .visible(false)
        .build();
    load_older_btn.add_css_class("pill");

    let msg_list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(14)
        .margin_end(14)
        .vexpand(true)
        .build();

    let msg_content_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    msg_content_box.append(&load_older_btn);
    msg_content_box.append(&msg_list);

    let msg_scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&msg_content_box)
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
        .min_content_height(38)
        .max_content_height(120)
        .hexpand(true)
        .child(&text_view)
        .build();
    let text_frame = gtk::Frame::builder().child(&text_scroll).hexpand(true).build();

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
    composer.append(&text_frame);
    composer.append(&send_btn);

    let chat_body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    chat_body.append(&msg_scroll);
    chat_body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    chat_body.append(&composer);

    let chat_toolbar = adw::ToolbarView::new();
    chat_toolbar.add_top_bar(&chat_header);
    chat_toolbar.add_top_bar(&banner);
    chat_toolbar.set_content(Some(&chat_body));

    let content_page = adw::NavigationPage::builder()
        .title("Conversation")
        .child(&chat_toolbar)
        .build();

    let split_view = adw::NavigationSplitView::builder()
        .sidebar(&sidebar_page)
        .content(&content_page)
        .min_sidebar_width(250.0)
        .max_sidebar_width(340.0)
        .show_content(thread_key.is_some())
        .build();

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&split_view));

    let window = adw::ApplicationWindow::builder()
        .application(&h.app)
        .title("Armada SMS")
        .default_width(880)
        .default_height(620)
        .content(&toast_overlay)
        .build();

    let open = OpenSmsWindow {
        window: window.clone(),
        toast_overlay: toast_overlay.clone(),
        banner,
        device_dropdown: device_dropdown.clone(),
        device_ids: device_ids.clone(),
        search_entry: search_entry.clone(),
        conv_list: conv_list.clone(),
        chat_avatar,
        chat_title,
        chat_badge,
        load_older_btn: load_older_btn.clone(),
        msg_list,
        msg_scroll,
        buffer: buffer.clone(),
        send_btn: send_btn.clone(),
        text_view: text_view.clone(),
        split_view: split_view.clone(),
        selected_device_id: selected_device_id.clone(),
        selected_thread_key: selected_thread_key.clone(),
        sending: sending.clone(),
        last_msg_count,
        syncing_dropdown: syncing_dropdown.clone(),
    };

    // Callbacks
    {
        let h_c = h.clone();
        let o_c = open.clone();
        refresh_btn.connect_clicked(move |_| {
            if let Some(did) = o_c.selected_device_id.borrow().clone() {
                let _ = h_c.cmd_tx.send(DaemonCommand::LoadSmsConversations {
                    device_id: did.clone(),
                    refresh: true,
                });
                if let Some(tk) = o_c.selected_thread_key.borrow().clone() {
                    let _ = h_c.cmd_tx.send(DaemonCommand::LoadSmsMessages {
                        device_id: did,
                        thread_key: tk,
                        refresh: true,
                        before_ts_ms: None,
                    });
                }
            }
        });
    }

    {
        let h_c = h.clone();
        devices_btn.connect_clicked(move |_| {
            open_main_window(&h_c, None);
        });
    }

    {
        let h_c = h.clone();
        let o_c = open.clone();
        device_dropdown.connect_selected_notify(move |dd| {
            if o_c.syncing_dropdown.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let picked = o_c.device_ids.borrow().get(idx).cloned();
            if picked != *o_c.selected_device_id.borrow() {
                *o_c.selected_device_id.borrow_mut() = picked.clone();
                *o_c.selected_thread_key.borrow_mut() = None;
                o_c.last_msg_count.set(0);
                if let Some(did) = picked {
                    let _ = h_c.cmd_tx.send(DaemonCommand::LoadSmsConversations {
                        device_id: did,
                        refresh: true,
                    });
                }
                sync_sms_window(&h_c);
            }
        });
    }

    {
        let h_c = h.clone();
        search_entry.connect_search_changed(move |_| {
            sync_sms_window(&h_c);
        });
    }

    {
        let h_c = h.clone();
        let o_c = open.clone();
        load_older_btn.connect_clicked(move |_| {
            let Some(did) = o_c.selected_device_id.borrow().clone() else {
                return;
            };
            let Some(tk) = o_c.selected_thread_key.borrow().clone() else {
                return;
            };
            let oldest = h_c
                .state
                .borrow()
                .sms
                .messages_by_thread
                .get(&(did.clone(), tk.clone()))
                .and_then(|v| v.first())
                .map(|m| m.timestamp_ms);
            let _ = h_c.cmd_tx.send(DaemonCommand::LoadSmsMessages {
                device_id: did,
                thread_key: tk,
                refresh: true,
                before_ts_ms: oldest,
            });
        });
    }

    let send_action = {
        let h_c = h.clone();
        let o_c = open.clone();
        move || {
            if o_c.sending.get() {
                return;
            }
            let text = buffer_text(&o_c.buffer);
            if text.trim().is_empty() || text.len() > MAX_TEXT_MESSAGE_BYTES {
                return;
            }
            let Some(did) = o_c.selected_device_id.borrow().clone() else {
                return;
            };
            let Some(tk) = o_c.selected_thread_key.borrow().clone() else {
                return;
            };
            let conv = {
                let st = h_c.state.borrow();
                st.sms
                    .conversations_by_device
                    .get(&did)
                    .and_then(|list| list.iter().find(|c| c.thread_key == tk).cloned())
            };
            let reply_key = conv.as_ref().and_then(|c| c.reply_key.clone()).unwrap_or_default();
            let addresses = conv.map(|c| c.addresses).unwrap_or_default();
            o_c.sending.set(true);
            o_c.send_btn.set_sensitive(false);
            let _ = h_c.cmd_tx.send(DaemonCommand::ReplySms {
                device_id: did,
                thread_key: tk,
                reply_key,
                addresses,
                body: text,
            });
        }
    };

    {
        let s_fn = send_action.clone();
        send_btn.connect_clicked(move |_| s_fn());
    }

    {
        let h_c = h.clone();
        let s_fn = send_action.clone();
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let enter_to_send = h_c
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
                s_fn();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        text_view.add_controller(key_ctrl);
    }

    {
        let h_c = h.clone();
        let o_c = open.clone();
        buffer.connect_changed(move |_| {
            update_composer_sensitivity(&h_c, &o_c);
        });
    }

    {
        let h_c = h.clone();
        window.connect_close_request(move |_| {
            h_c.state.borrow_mut().sms.open_window = None;
            glib::Propagation::Proceed
        });
    }

    h.state.borrow_mut().sms.open_window = Some(open.clone());

    if let Some(ref tok) = startup_id {
        window.set_startup_id(tok);
    }
    window.present();

    request_device_and_thread_sync(h, &open);
    sync_sms_window(h);
}

fn request_device_and_thread_sync(h: &UiHandles, open: &OpenSmsWindow) {
    if !h.state.borrow().online {
        return;
    }
    if let Some(did) = open.selected_device_id.borrow().clone() {
        let _ = h.cmd_tx.send(DaemonCommand::LoadSmsConversations {
            device_id: did.clone(),
            refresh: true,
        });
        if let Some(tk) = open.selected_thread_key.borrow().clone() {
            let _ = h.cmd_tx.send(DaemonCommand::LoadSmsMessages {
                device_id: did.clone(),
                thread_key: tk.clone(),
                refresh: true,
                before_ts_ms: None,
            });
            let _ = h.cmd_tx.send(DaemonCommand::MarkSmsRead {
                device_id: did,
                thread_key: tk,
            });
        }
    }
}

fn update_composer_sensitivity(h: &UiHandles, open: &OpenSmsWindow) {
    let text = buffer_text(&open.buffer);
    let st = h.state.borrow();
    let did_opt = open.selected_device_id.borrow().clone();
    let tk_opt = open.selected_thread_key.borrow().clone();
    let is_auth = did_opt
        .as_deref()
        .is_some_and(|did| st.is_peer_authenticated(did));
    let can_reply = match (did_opt, tk_opt) {
        (Some(did), Some(tk)) => st
            .sms
            .conversations_by_device
            .get(&did)
            .and_then(|v| v.iter().find(|c| c.thread_key == tk))
            .map_or(true, |c| c.can_reply || c.addresses.len() == 1),
        _ => false,
    };
    let valid = !open.sending.get()
        && is_auth
        && can_reply
        && !text.trim().is_empty()
        && text.len() <= MAX_TEXT_MESSAGE_BYTES;
    open.send_btn.set_sensitive(valid);
}

pub fn on_daemon_online(h: &UiHandles) {
    let pending = h.state.borrow_mut().sms.pending_target.take();
    if let Some((req_dev, req_thread)) = pending {
        if let Some(open) = h.state.borrow().sms.open_window.clone() {
            if let Some(did) = resolve_target_device(h, req_dev.as_deref()) {
                *open.selected_device_id.borrow_mut() = Some(did);
            }
            if req_thread.is_some() {
                *open.selected_thread_key.borrow_mut() = req_thread;
            }
            request_device_and_thread_sync(h, &open);
        }
    } else if let Some(open) = h.state.borrow().sms.open_window.clone() {
        if open.selected_device_id.borrow().is_none() {
            if let Some(did) = resolve_target_device(h, None) {
                *open.selected_device_id.borrow_mut() = Some(did);
            }
        }
        request_device_and_thread_sync(h, &open);
    }

    if let Some(qr) = h.state.borrow().sms.open_quick_reply.clone() {
        let _ = h.cmd_tx.send(DaemonCommand::LoadSmsConversations {
            device_id: qr.device_id.clone(),
            refresh: false,
        });
        let _ = h.cmd_tx.send(DaemonCommand::LoadSmsMessages {
            device_id: qr.device_id,
            thread_key: qr.thread_key,
            refresh: false,
            before_ts_ms: None,
        });
    }

    sync_sms_ui(h, None);
}

pub fn sync_sms_ui(h: &UiHandles, reply_finished: Option<(String, String, bool, Option<String>)>) {
    // Handle DaemonOnline late target resolution
    let pending = {
        let mut st = h.state.borrow_mut();
        if st.online {
            st.sms.pending_target.take()
        } else {
            None
        }
    };
    if let Some((req_dev, req_thread)) = pending {
        if let Some(open) = h.state.borrow().sms.open_window.clone() {
            let resolved_dev = resolve_target_device(h, req_dev.as_deref());
            if let Some(did) = resolved_dev {
                *open.selected_device_id.borrow_mut() = Some(did);
            }
            if req_thread.is_some() {
                *open.selected_thread_key.borrow_mut() = req_thread;
            }
            request_device_and_thread_sync(h, &open);
        }
    }

    if let Some((did, tk, ok, err)) = reply_finished {
        let open_opt = h.state.borrow().sms.open_window.clone();
        if let Some(open) = open_opt {
            if open.selected_device_id.borrow().as_deref() == Some(did.as_str())
                && open.selected_thread_key.borrow().as_deref() == Some(tk.as_str())
            {
                open.sending.set(false);
                if ok {
                    open.buffer.set_text("");
                } else {
                    let msg = err.clone().unwrap_or_else(|| "Reply failed".into());
                    let toast = adw::Toast::new(&msg);
                    toast.set_timeout(5);
                    open.toast_overlay.add_toast(toast);
                }
                update_composer_sensitivity(h, &open);
            }
        }
        let qr_opt = h.state.borrow().sms.open_quick_reply.clone();
        if let Some(qr) = qr_opt {
            if qr.device_id == did && qr.thread_key == tk {
                qr.sending.set(false);
                if ok {
                    qr.window.close();
                } else {
                    qr.send_btn.set_sensitive(true);
                    let msg = err.unwrap_or_else(|| "Reply failed".into());
                    let toast = adw::Toast::new(&msg);
                    toast.set_timeout(5);
                    qr.toast_overlay.add_toast(toast);
                }
            }
        }
    }

    sync_sms_window(h);
    sync_quick_reply_window(h);
}

pub fn sync_sms_window(h: &UiHandles) {
    let Some(open) = h.state.borrow().sms.open_window.clone() else {
        return;
    };

    let (online, sms_peers, selected_dev, selected_tk, convs, caps, msgs) = {
        let st = h.state.borrow();
        let sms_peers = sms_capable_paired_peers(&st.devices);
        let mut sel_dev = open.selected_device_id.borrow().clone();
        let sel_invalid = match sel_dev.as_deref() {
            None => true,
            Some(did) if !sms_peers.is_empty() => !sms_peers.iter().any(|p| p.device_id == did),
            Some(did) => st
                .devices
                .iter()
                .find(|p| p.device_id == did)
                .is_some_and(|p| !p.supports_sms()),
        };
        if sel_invalid {
            sel_dev = sms_peers.first().map(|p| p.device_id.clone());
            *open.selected_device_id.borrow_mut() = sel_dev.clone();
            if sel_dev.is_none() {
                *open.selected_thread_key.borrow_mut() = None;
            }
        }
        let convs = sel_dev
            .as_deref()
            .and_then(|d| st.sms.conversations_by_device.get(d).cloned())
            .unwrap_or_default();
        let caps = sel_dev
            .as_deref()
            .and_then(|d| st.sms.capabilities_by_device.get(d).cloned())
            .unwrap_or_default();

        let mut sel_tk = open.selected_thread_key.borrow().clone();
        if sel_tk.is_none() {
            if let Some(first_c) = convs.first() {
                sel_tk = Some(first_c.thread_key.clone());
                *open.selected_thread_key.borrow_mut() = sel_tk.clone();
            }
        }
        let msgs = match (sel_dev.as_deref(), sel_tk.as_deref()) {
            (Some(d), Some(t)) => st
                .sms
                .messages_by_thread
                .get(&(d.to_string(), t.to_string()))
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        (st.online, sms_peers, sel_dev, sel_tk, convs, caps, msgs)
    };

    // Update device dropdown
    open.syncing_dropdown.set(true);
    let ids: Vec<String> = sms_peers.iter().map(|p| p.device_id.clone()).collect();
    let labels: Vec<String> = sms_peers
        .iter()
        .map(|p| format!("{} ({})", p.device_name, p.state.label()))
        .collect();
    if labels.is_empty() {
        open.device_dropdown
            .set_model(Some(&gtk::StringList::new(&["No SMS-capable device paired"])));
        open.device_dropdown.set_visible(false);
    } else {
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        open.device_dropdown
            .set_model(Some(&gtk::StringList::new(&refs)));
        if let Some(pos) = selected_dev.as_ref().and_then(|d| ids.iter().position(|x| x == d)) {
            open.device_dropdown.set_selected(pos as u32);
        }
        open.device_dropdown.set_visible(labels.len() > 1);
    }
    *open.device_ids.borrow_mut() = ids;
    open.syncing_dropdown.set(false);

    // Banner state
    if !online {
        open.banner.set_title("Armada background daemon is offline.");
        open.banner.set_revealed(true);
    } else if let Some(ref did) = selected_dev {
        let peer_online = h.state.borrow().is_peer_authenticated(did);
        if !peer_online {
            open.banner
                .set_title("Phone is offline — showing cached conversations.");
            open.banner.set_revealed(true);
        } else if !caps.has_sms_history_permission && convs.is_empty() {
            open.banner.set_title(
                "Grant Notification Access or SMS permission on your Android phone to view messages.",
            );
            open.banner.set_revealed(true);
        } else {
            open.banner.set_revealed(false);
        }
    } else {
        open.banner
            .set_title("Pair an SMS-capable device in Armada to mirror SMS & RCS.");
        open.banner.set_revealed(true);
    }

    // Sidebar conversation rows
    while let Some(child) = open.conv_list.first_child() {
        open.conv_list.remove(&child);
    }
    let query = open.search_entry.text().trim().to_lowercase();
    let filtered: Vec<&SmsConversation> = convs
        .iter()
        .filter(|c| {
            query.is_empty()
                || c.title.to_lowercase().contains(&query)
                || c.last_message_preview.to_lowercase().contains(&query)
                || c.addresses.iter().any(|a| a.to_lowercase().contains(&query))
        })
        .collect();

    if filtered.is_empty() {
        let lbl = gtk::Label::builder()
            .label(if convs.is_empty() {
                "No conversations yet"
            } else {
                "No matching conversations"
            })
            .margin_top(24)
            .margin_bottom(24)
            .build();
        lbl.add_css_class("dim-label");
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .child(&lbl)
            .build();
        open.conv_list.append(&row);
    } else {
        for conv in filtered {
            let row_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(8)
                .margin_end(8)
                .build();

            let av = adw::Avatar::builder()
                .size(40)
                .text(&conv.title)
                .show_initials(true)
                .build();
            apply_avatar(&av, &conv.title, conv.avatar_path.as_deref());

            let col = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .hexpand(true)
                .build();

            let top = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .build();
            let title_lbl = gtk::Label::builder()
                .label(&conv.title)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            if conv.unread_count > 0 {
                title_lbl.add_css_class("heading");
            }
            top.append(&title_lbl);

            if conv.transport == SmsTransport::Rcs {
                let rcs = gtk::Label::new(Some("RCS"));
                rcs.add_css_class("armada-sms-badge");
                top.append(&rcs);
            }
            let ts = format_timestamp_hhmm(conv.last_timestamp_ms);
            if !ts.is_empty() {
                let ts_lbl = gtk::Label::new(Some(&ts));
                ts_lbl.add_css_class("dim-label");
                ts_lbl.add_css_class("caption");
                top.append(&ts_lbl);
            }

            let bottom = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .build();
            let preview_lbl = gtk::Label::builder()
                .label(&conv.last_message_preview)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            preview_lbl.add_css_class("dim-label");
            preview_lbl.add_css_class("caption");
            bottom.append(&preview_lbl);

            if conv.unread_count > 0 {
                let unread_lbl = gtk::Label::new(Some(&conv.unread_count.to_string()));
                unread_lbl.add_css_class("armada-sms-unread-pill");
                bottom.append(&unread_lbl);
            }

            col.append(&top);
            col.append(&bottom);
            row_box.append(&av);
            row_box.append(&col);

            let row = gtk::ListBoxRow::builder().child(&row_box).build();
            let is_selected = selected_tk.as_deref() == Some(conv.thread_key.as_str());
            let h_c = h.clone();
            let o_c = open.clone();
            let tk_click = conv.thread_key.clone();
            let did_click = selected_dev.clone();
            let gesture = gtk::GestureClick::new();
            gesture.connect_released(move |_, _, _, _| {
                let Some(did) = did_click.clone() else {
                    return;
                };
                *o_c.selected_thread_key.borrow_mut() = Some(tk_click.clone());
                o_c.last_msg_count.set(0);
                o_c.split_view.set_show_content(true);
                let _ = h_c.cmd_tx.send(DaemonCommand::LoadSmsMessages {
                    device_id: did.clone(),
                    thread_key: tk_click.clone(),
                    refresh: true,
                    before_ts_ms: None,
                });
                let _ = h_c.cmd_tx.send(DaemonCommand::MarkSmsRead {
                    device_id: did,
                    thread_key: tk_click.clone(),
                });
                sync_sms_window(&h_c);
                o_c.text_view.grab_focus();
            });
            row.add_controller(gesture);
            open.conv_list.append(&row);
            if is_selected {
                open.conv_list.select_row(Some(&row));
            }
        }
    }

    // Active conversation header & timeline
    let active_conv = selected_tk
        .as_deref()
        .and_then(|tk| convs.iter().find(|c| c.thread_key == tk));

    if let Some(conv) = active_conv {
        apply_avatar(&open.chat_avatar, &conv.title, conv.avatar_path.as_deref());
        open.chat_title.set_title(&conv.title);
        let subtitle = if conv.addresses.is_empty() {
            conv.transport.label().to_string()
        } else {
            conv.addresses.join(", ")
        };
        open.chat_title.set_subtitle(&subtitle);
        open.chat_badge.set_label(conv.transport.label());
        open.chat_badge.set_visible(true);
        open.load_older_btn.set_visible(!msgs.is_empty() && conv.thread_key.starts_with("thread:"));
    } else {
        apply_avatar(&open.chat_avatar, "SMS", None);
        open.chat_title.set_title("No conversation selected");
        open.chat_title.set_subtitle("");
        open.chat_badge.set_visible(false);
        open.load_older_btn.set_visible(false);
    }

    while let Some(child) = open.msg_list.first_child() {
        open.msg_list.remove(&child);
    }

    if msgs.is_empty() {
        let empty = gtk::Label::builder()
            .label(if active_conv.is_some() {
                "No messages loaded yet."
            } else {
                "Select a conversation on the left or receive a text notification to start chatting."
            })
            .wrap(true)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        empty.add_css_class("dim-label");
        open.msg_list.append(&empty);
    } else {
        for msg in &msgs {
            open.msg_list
                .append(&build_message_bubble(msg, active_conv.is_some_and(|c| c.is_group)));
        }
    }

    let new_count = msgs.len();
    if new_count != open.last_msg_count.get() {
        open.last_msg_count.set(new_count);
        let scroll = open.msg_scroll.clone();
        glib::idle_add_local_once(move || {
            let adj = scroll.vadjustment();
            adj.set_value((adj.upper() - adj.page_size()).max(0.0));
        });
    }

    update_composer_sensitivity(h, &open);
}

fn build_message_bubble(msg: &SmsMessage, is_group: bool) -> gtk::Box {
    let bubble = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .halign(if msg.is_outgoing {
            gtk::Align::End
        } else {
            gtk::Align::Start
        })
        .margin_start(if msg.is_outgoing { 64 } else { 0 })
        .margin_end(if msg.is_outgoing { 0 } else { 64 })
        .build();
    bubble.add_css_class(if msg.is_outgoing {
        "armada-sms-bubble-out"
    } else {
        "armada-sms-bubble-in"
    });

    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(10)
        .build();

    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .build();

    let who = if msg.is_outgoing {
        "You".to_string()
    } else if is_group {
        msg.sender_name.clone()
    } else {
        msg.sender_name.clone()
    };
    let ts = format_timestamp_hhmm(msg.timestamp_ms);
    let mut meta = if ts.is_empty() {
        who
    } else {
        format!("{who} • {ts}")
    };
    if msg.transport == SmsTransport::Rcs {
        meta.push_str(" • RCS");
    }
    let meta_lbl = gtk::Label::builder()
        .label(&meta)
        .xalign(0.0)
        .hexpand(true)
        .build();
    meta_lbl.add_css_class("dim-label");
    meta_lbl.add_css_class("caption");

    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy message")
        .build();
    copy_btn.add_css_class("flat");
    {
        let text = msg.body.clone();
        copy_btn.connect_clicked(move |_| {
            copy_text_to_clipboard(&text);
        });
    }

    header.append(&meta_lbl);
    header.append(&copy_btn);
    inner.append(&header);

    for att in &msg.attachments {
        if let Some(ref b64) = att.thumbnail_base64 {
            if let Ok(bytes) = BASE64_STD.decode(b64.trim()) {
                if let Ok(tex) = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
                    let pic = gtk::Picture::for_paintable(&tex);
                    pic.set_content_fit(gtk::ContentFit::ScaleDown);
                    pic.set_size_request(-1, 180);
                    inner.append(&pic);
                    continue;
                }
            }
        }
        let att_name = att
            .file_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&att.mime_type);
        let att_lbl = gtk::Label::builder()
            .label(&format!("Attachment: {att_name}"))
            .xalign(0.0)
            .build();
        att_lbl.add_css_class("dim-label");
        att_lbl.add_css_class("caption");
        inner.append(&att_lbl);
    }

    if !msg.body.is_empty() {
        let markup = format_sms_pango_markup(&msg.body, &msg.spans, true);
        let body_lbl = gtk::Label::builder()
            .use_markup(true)
            .label(&markup)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .build();
        body_lbl.connect_activate_link(|_, uri| {
            open_external_uri(uri);
            glib::Propagation::Stop
        });
        inner.append(&body_lbl);
    }

    bubble.append(&inner);
    bubble
}

pub fn open_quick_reply_window(
    h: &UiHandles,
    device_id: String,
    thread_key: String,
    startup_id: Option<String>,
) {
    ensure_sms_css();

    if let Some(existing) = h.state.borrow().sms.open_quick_reply.clone() {
        if existing.device_id == device_id && existing.thread_key == thread_key {
            if let Some(ref tok) = startup_id {
                existing.window.set_startup_id(tok);
            }
            existing.window.present();
            existing.text_view.grab_focus();
            return;
        }
        existing.window.close();
    }

    let sending = std::rc::Rc::new(std::cell::Cell::new(false));
    let avatar = adw::Avatar::builder()
        .size(38)
        .text("SMS")
        .show_initials(true)
        .build();
    let title_lbl = gtk::Label::builder()
        .label("Reply")
        .xalign(0.0)
        .hexpand(true)
        .build();
    title_lbl.add_css_class("heading");
    let subtitle_lbl = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    subtitle_lbl.add_css_class("dim-label");
    subtitle_lbl.add_css_class("caption");
    let badge_lbl = gtk::Label::builder()
        .label("SMS")
        .valign(gtk::Align::Center)
        .build();
    badge_lbl.add_css_class("armada-sms-badge");

    let open_chat_btn = gtk::Button::builder()
        .label("Open Chat")
        .valign(gtk::Align::Center)
        .build();

    let title_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(&title_lbl);
    title_col.append(&subtitle_lbl);

    let top_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    top_row.append(&avatar);
    top_row.append(&title_col);
    top_row.append(&badge_lbl);
    top_row.append(&open_chat_btn);

    let preview_lbl = gtk::Label::builder()
        .use_markup(true)
        .label("")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();

    let preview_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(110)
        .child(&preview_lbl)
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
        .min_content_height(42)
        .max_content_height(100)
        .hexpand(true)
        .child(&text_view)
        .build();
    let text_frame = gtk::Frame::builder().child(&text_scroll).hexpand(true).build();

    let send_btn = gtk::Button::builder()
        .label("Send")
        .valign(gtk::Align::End)
        .sensitive(false)
        .build();
    send_btn.add_css_class("suggested-action");

    let composer = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    composer.append(&text_frame);
    composer.append(&send_btn);

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .build();
    root.append(&top_row);
    root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    root.append(&preview_scroll);
    root.append(&composer);

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&root));

    let window = adw::ApplicationWindow::builder()
        .application(&h.app)
        .title("Quick Reply")
        .default_width(440)
        .default_height(230)
        .content(&toast_overlay)
        .build();

    let qr = OpenQuickReplyWindow {
        window: window.clone(),
        toast_overlay,
        avatar,
        title_lbl,
        subtitle_lbl,
        badge_lbl,
        preview_lbl,
        buffer: buffer.clone(),
        send_btn: send_btn.clone(),
        text_view: text_view.clone(),
        device_id: device_id.clone(),
        thread_key: thread_key.clone(),
        sending: sending.clone(),
    };

    {
        let h_c = h.clone();
        let did = device_id.clone();
        let tk = thread_key.clone();
        let win_c = window.clone();
        open_chat_btn.connect_clicked(move |_| {
            open_sms_window(&h_c, Some(did.clone()), Some(tk.clone()), None);
            win_c.close();
        });
    }

    let send_fn = {
        let h_c = h.clone();
        let qr_c = qr.clone();
        move || {
            if qr_c.sending.get() {
                return;
            }
            let text = buffer_text(&qr_c.buffer);
            if text.trim().is_empty() || text.len() > MAX_TEXT_MESSAGE_BYTES {
                return;
            }
            let conv = {
                let st = h_c.state.borrow();
                st.sms
                    .conversations_by_device
                    .get(&qr_c.device_id)
                    .and_then(|v| v.iter().find(|c| c.thread_key == qr_c.thread_key).cloned())
            };
            let reply_key = conv.as_ref().and_then(|c| c.reply_key.clone()).unwrap_or_default();
            let addresses = conv.map(|c| c.addresses).unwrap_or_default();
            qr_c.sending.set(true);
            qr_c.send_btn.set_sensitive(false);
            let _ = h_c.cmd_tx.send(DaemonCommand::ReplySms {
                device_id: qr_c.device_id.clone(),
                thread_key: qr_c.thread_key.clone(),
                reply_key,
                addresses,
                body: text,
            });
        }
    };

    {
        let s = send_fn.clone();
        send_btn.connect_clicked(move |_| s());
    }

    {
        let qr_c = qr.clone();
        buffer.connect_changed(move |buf| {
            let text = buffer_text(buf);
            qr_c.send_btn
                .set_sensitive(!qr_c.sending.get() && !text.trim().is_empty() && text.len() <= MAX_TEXT_MESSAGE_BYTES);
        });
    }

    {
        let h_c = h.clone();
        let win_c = window.clone();
        let s = send_fn.clone();
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if key == gtk::gdk::Key::Escape {
                win_c.close();
                return glib::Propagation::Stop;
            }
            let enter_to_send = h_c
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
                s();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        text_view.add_controller(key_ctrl);
    }

    {
        let h_c = h.clone();
        window.connect_close_request(move |_| {
            h_c.state.borrow_mut().sms.open_quick_reply = None;
            glib::Propagation::Proceed
        });
    }

    h.state.borrow_mut().sms.open_quick_reply = Some(qr);
    if h.state.borrow().online {
        let _ = h.cmd_tx.send(DaemonCommand::LoadSmsConversations {
            device_id: device_id.clone(),
            refresh: false,
        });
        let _ = h.cmd_tx.send(DaemonCommand::LoadSmsMessages {
            device_id,
            thread_key,
            refresh: false,
            before_ts_ms: None,
        });
    }
    sync_quick_reply_window(h);
    if let Some(ref tok) = startup_id {
        window.set_startup_id(tok);
    }
    window.present();
    text_view.grab_focus();
}

pub fn sync_quick_reply_window(h: &UiHandles) {
    let Some(qr) = h.state.borrow().sms.open_quick_reply.clone() else {
        return;
    };
    let (conv, latest_msg, peer_name) = {
        let st = h.state.borrow();
        let conv = st
            .sms
            .conversations_by_device
            .get(&qr.device_id)
            .and_then(|v| v.iter().find(|c| c.thread_key == qr.thread_key).cloned());
        let latest = st
            .sms
            .messages_by_thread
            .get(&(qr.device_id.clone(), qr.thread_key.clone()))
            .and_then(|v| v.last().cloned());
        (conv, latest, st.peer_name(&qr.device_id))
    };

    if let Some(c) = conv {
        apply_avatar(&qr.avatar, &c.title, c.avatar_path.as_deref());
        qr.title_lbl.set_label(&c.title);
        qr.subtitle_lbl.set_label(&peer_name);
        qr.badge_lbl.set_label(c.transport.label());
        if let Some(m) = latest_msg {
            qr.preview_lbl
                .set_markup(&format_sms_pango_markup(&m.body, &m.spans, false));
        } else {
            qr.preview_lbl
                .set_markup(&xml_escape(&c.last_message_preview));
        }
    } else {
        qr.title_lbl.set_label("Reply");
        qr.subtitle_lbl.set_label(&peer_name);
    }
}

fn open_external_uri(uri: &str) {
    let lower = uri.trim().to_ascii_lowercase();
    if !(lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:"))
    {
        return;
    }
    if let Ok(mut child) = std::process::Command::new("xdg-open")
        .arg(uri)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn format_sms_pango_markup(body: &str, spans: &[SmsStyleSpan], allow_links: bool) -> String {
    let chars: Vec<char> = body.chars().collect();
    let len = chars.len();
    if len == 0 {
        return String::new();
    }
    let mut normalized: Vec<SmsStyleSpan> = spans
        .iter()
        .filter_map(|s| {
            let start = s.start.min(len);
            let end = s.end.min(len);
            if start < end {
                Some(SmsStyleSpan {
                    start,
                    end,
                    style: s.style,
                    url: s.url.clone(),
                })
            } else {
                None
            }
        })
        .collect();

    if allow_links {
        let mut i = 0;
        while i < len {
            let starts_url = starts_ci(&chars[i..], "https://")
                || starts_ci(&chars[i..], "http://")
                || (starts_ci(&chars[i..], "www.")
                    && (i == 0
                        || chars[i - 1].is_whitespace()
                        || matches!(chars[i - 1], '(' | '[' | '<')));
            if !starts_url {
                i += 1;
                continue;
            }
            let mut end = i;
            while end < len && !chars[end].is_whitespace() && !matches!(chars[end], '<' | '>' | '"' | '\'') {
                end += 1;
            }
            while end > i && matches!(chars[end - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']') {
                if chars[end - 1] == ')' && chars[i..end - 1].contains(&'(') {
                    break;
                }
                end -= 1;
            }
            let disp: String = chars[i..end].iter().collect();
            let href = if disp.to_ascii_lowercase().starts_with("www.") {
                format!("https://{disp}")
            } else {
                disp
            };
            let overlaps = normalized
                .iter()
                .any(|s| s.style == SmsStyleKind::Link && !(end <= s.start || i >= s.end));
            if !overlaps {
                normalized.push(SmsStyleSpan {
                    start: i,
                    end,
                    style: SmsStyleKind::Link,
                    url: Some(href),
                });
            }
            i = end.max(i + 1);
        }
    }

    if normalized.is_empty() {
        return xml_escape(body);
    }

    let mut bounds = Vec::with_capacity(normalized.len() * 2 + 2);
    bounds.push(0);
    bounds.push(len);
    for s in &normalized {
        bounds.push(s.start);
        bounds.push(s.end);
    }
    bounds.sort_unstable();
    bounds.dedup();

    let mut out = String::with_capacity(body.len() + 32);
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a >= b {
            continue;
        }
        let seg: String = chars[a..b].iter().collect();
        let esc = xml_escape(&seg);
        let (mut bold, mut italic, mut under, mut strike, mut mono) = (false, false, false, false, false);
        let mut href: Option<String> = None;
        for s in &normalized {
            if s.start <= a && b <= s.end {
                match s.style {
                    SmsStyleKind::Bold => bold = true,
                    SmsStyleKind::Italic => italic = true,
                    SmsStyleKind::Underline => under = true,
                    SmsStyleKind::Strikethrough => strike = true,
                    SmsStyleKind::Monospace => mono = true,
                    SmsStyleKind::Link => {
                        if href.is_none() {
                            let raw = s.url.as_deref().filter(|u| !u.trim().is_empty()).unwrap_or(&seg);
                            let low = raw.to_ascii_lowercase();
                            if low.starts_with("https://")
                                || low.starts_with("http://")
                                || low.starts_with("mailto:")
                                || low.starts_with("tel:")
                            {
                                href = Some(raw.to_string());
                            } else if low.starts_with("www.") {
                                href = Some(format!("https://{raw}"));
                            }
                        }
                    }
                }
            }
        }
        if let Some(ref h) = href {
            out.push_str("<a href=\"");
            out.push_str(&xml_escape(h));
            out.push_str("\">");
        }
        if bold {
            out.push_str("<b>");
        }
        if italic {
            out.push_str("<i>");
        }
        if under {
            out.push_str("<u>");
        }
        if strike {
            out.push_str("<s>");
        }
        if mono {
            out.push_str("<tt>");
        }
        out.push_str(&esc);
        if mono {
            out.push_str("</tt>");
        }
        if strike {
            out.push_str("</s>");
        }
        if under {
            out.push_str("</u>");
        }
        if italic {
            out.push_str("</i>");
        }
        if bold {
            out.push_str("</b>");
        }
        if href.is_some() {
            out.push_str("</a>");
        }
    }
    out
}

fn starts_ci(slice: &[char], prefix: &str) -> bool {
    for (idx, pc) in prefix.chars().enumerate() {
        let Some(&sc) = slice.get(idx) else {
            return false;
        };
        if !sc.eq_ignore_ascii_case(&pc) {
            return false;
        }
    }
    true
}
