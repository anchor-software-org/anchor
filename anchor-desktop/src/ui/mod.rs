mod chrome;
mod display_view;
mod global_views;
pub mod icons;
pub mod messages;
mod peer_views;
pub mod theme;
pub mod themes_view;
mod widgets;

use std::collections::HashSet;

use anchor_core::AnchorCore;
use anchor_sdk::{
    IncomingPairingInfo, PeerEvent, PeerId, PeerSnapshot, camera, commands, files, media, screen,
    sms,
};
use gpui::{
    AppContext, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, Styled, Window, div, prelude::FluentBuilder,
};
use tokio::runtime::Handle as TokioHandle;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Route {
    Peer { id: PeerId, tab: PeerTab },
    Global(GlobalView),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PeerTab {
    Overview,
    Display,
    Files,
    Messages,
    Camera,
    Media,
    Commands,
}

impl PeerTab {
    fn label(self) -> &'static str {
        match self {
            PeerTab::Overview => "Overview",
            PeerTab::Display => "Display",
            PeerTab::Files => "Files",
            PeerTab::Messages => "Messages",
            PeerTab::Camera => "Camera",
            PeerTab::Media => "Media",
            PeerTab::Commands => "Commands",
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            PeerTab::Overview => icons::IC_BELL,
            PeerTab::Display => icons::IC_SAILBOAT,
            PeerTab::Files => icons::IC_FOLDER,
            PeerTab::Messages => icons::IC_MESSAGE,
            PeerTab::Camera => icons::IC_CAMERA,
            PeerTab::Media => icons::IC_MUSIC,
            PeerTab::Commands => icons::IC_TERMINAL,
        }
    }

    fn available_for(peer: &PeerSnapshot) -> Vec<PeerTab> {
        // If a peer advertises explicit endpoints (v2 symmetric peer), filter
        // tabs strictly by its advertised capabilities. If it sends an empty
        // endpoint list (Android client that opens capabilities on desktop),
        // expose the standard interactive tabs once connected.
        if peer.endpoints.is_empty() {
            return vec![
                PeerTab::Overview,
                PeerTab::Display,
                PeerTab::Files,
                PeerTab::Messages,
                PeerTab::Camera,
                PeerTab::Media,
            ];
        }
        let mut tabs = vec![PeerTab::Overview];
        if peer.has_capability(screen::CAPABILITY_NAME, screen::CAPABILITY_MAJOR) {
            tabs.push(PeerTab::Display);
        }
        if peer.has_capability(files::CAPABILITY_NAME, files::CAPABILITY_MAJOR) {
            tabs.push(PeerTab::Files);
        }
        if peer.has_capability(sms::CAPABILITY_NAME, sms::CAPABILITY_MAJOR) {
            tabs.push(PeerTab::Messages);
        }
        if peer.has_capability(camera::CAPABILITY_NAME, camera::CAPABILITY_MAJOR) {
            tabs.push(PeerTab::Camera);
        }
        if peer.has_capability(media::CAPABILITY_NAME, media::CAPABILITY_MAJOR) {
            tabs.push(PeerTab::Media);
        }
        if peer.device_kind != anchor_sdk::v2::DeviceKind::Phone as i32
            && peer.has_capability(commands::CAPABILITY_NAME, commands::CAPABILITY_MAJOR)
        {
            tabs.push(PeerTab::Commands);
        }
        tabs
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GlobalView {
    Devices,
    DisplayTopology,
    Clipboard,
    Transfers,
    Commands,
    Themes,
    Settings,
    System,
}

impl GlobalView {
    const ALL: &'static [GlobalView] = &[
        GlobalView::Devices,
        GlobalView::DisplayTopology,
        GlobalView::Clipboard,
        GlobalView::Transfers,
        GlobalView::Commands,
        GlobalView::Themes,
        GlobalView::Settings,
        GlobalView::System,
    ];

    fn label(self) -> &'static str {
        match self {
            GlobalView::Devices => "Devices",
            GlobalView::DisplayTopology => "Displays",
            GlobalView::Clipboard => "Clipboard",
            GlobalView::Transfers => "Transfers",
            GlobalView::Commands => "Commands",
            GlobalView::Themes => "Themes",
            GlobalView::Settings => "Settings",
            GlobalView::System => "Logs",
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            GlobalView::Devices => icons::IC_ANCHOR,
            GlobalView::DisplayTopology => icons::IC_MONITOR,
            GlobalView::Clipboard => icons::IC_CLIPBOARD,
            GlobalView::Transfers => icons::IC_FOLDER,
            GlobalView::Commands => icons::IC_TERMINAL,
            GlobalView::Themes => icons::IC_PALETTE,
            GlobalView::Settings => icons::IC_SLIDERS,
            GlobalView::System => icons::IC_FILE_TEXT,
        }
    }
}


#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveInput {
    None,
    LogSearch,
    CmdName,
    CmdShell,
    VirtualWidth,
    VirtualHeight,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualSizeMode {
    Device,
    Custom,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualOrientation {
    Portrait,
    Landscape,
}

/// Anchor v2 GPUI root view:
/// - Taskias UI grammar: flat lists with 1px row dividers, no outlines on sub-boxes,
///   no unnecessary bolding, quiet borderless secondary actions, 0px sharp corners, 36px topbar.
/// - Taskias Nord slate palette (`#2e3440`, `#3b4252`, `#434c5e`) + Anchor sky (`#5b9bea`) + green (`#a3be8c`).
/// - Zed-style `Ctrl+K` command palette.
pub struct AnchorApp {
    core: AnchorCore,
    rt: TokioHandle,
    route: Route,
    pending_pairing: Option<IncomingPairingInfo>,
    focus_handle: FocusHandle,
    palette_open: bool,
    palette_index: usize,
    palette_query: String,
    clipboard_targets: HashSet<PeerId>,
    virtual_size_mode: VirtualSizeMode,
    virtual_device_id: Option<PeerId>,
    virtual_orientation: VirtualOrientation,
    virtual_scale: f32,
    virtual_width_draft: String,
    virtual_height_draft: String,
    match_phone_dpi: bool,
    log_search: String,
    active_input: ActiveInput,
    cmd_editing_id: Option<String>,
    cmd_name_draft: String,
    cmd_shell_draft: String,
    cmd_detach_draft: bool,
    messages_panel: gpui::Entity<messages::MessagesPanel>,
    themes_panel: gpui::Entity<themes_view::ThemesPanel>,
}

impl AnchorApp {
    pub fn new(core: AnchorCore, rt: TokioHandle, cx: &mut Context<Self>) -> Self {
        let mut events_rx = core.peers.subscribe();
        let mut peers_watch = core.peers.watch();
        let mut display_watch = core.display.watch();
        let mut clipboard_watch = core.clipboard.watch();
        let mut files_watch = core.files.watch();
        let mut system_watch = core.system.watch();
        let mut camera_watch = core.camera.watch();
        let mut notif_watch = core.notifications.watch();
        let mut sms_watch = core.sms.watch();
        let mut media_watch = core.media.watch();
        let mut commands_watch = core.commands.watch();
        let mut themes_watch = core.themes.watch();
        let mut bluetooth_watch = core.bluetooth.watch();

        // Event-driven UI wakeup: wake immediately on any AnchorCore state change
        // via tokio::select! (drops UI update latency from up to 150ms -> <1ms).
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::channel::<Option<IncomingPairingInfo>>(64);
        rt.spawn(async move {
            loop {
                let pairing = tokio::select! {
                    ev = events_rx.recv() => match ev {
                        Ok(PeerEvent::PairingRequested(info)) => Some(info),
                        Ok(_) => None,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(_) => continue,
                    },
                    res = peers_watch.changed() => { if res.is_err() { break; } None },
                    res = display_watch.changed() => { if res.is_err() { break; } None },
                    res = clipboard_watch.changed() => { if res.is_err() { break; } None },
                    res = files_watch.changed() => { if res.is_err() { break; } None },
                    res = system_watch.changed() => { if res.is_err() { break; } None },
                    res = camera_watch.changed() => { if res.is_err() { break; } None },
                    res = notif_watch.changed() => { if res.is_err() { break; } None },
                    res = sms_watch.changed() => { if res.is_err() { break; } None },
                    res = media_watch.changed() => { if res.is_err() { break; } None },
                    res = commands_watch.changed() => { if res.is_err() { break; } None },
                    res = themes_watch.changed() => { if res.is_err() { break; } None },
                    res = bluetooth_watch.changed() => { if res.is_err() { break; } None },
                };
                if wake_tx.send(pairing).await.is_err() {
                    break;
                }
            }
        });

        cx.spawn(async move |this, cx| {
            while let Some(pairing) = wake_rx.recv().await {
                if this
                    .update(cx, |app, cx| {
                        if let Some(info) = pairing {
                            app.pending_pairing = Some(info);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let messages_panel = cx.new(|cx| messages::MessagesPanel::new(core.clone(), rt.clone(), cx));
        let themes_panel = cx.new(|cx| themes_view::ThemesPanel::new(core.clone(), rt.clone(), cx));
        Self {
            core,
            rt,
            route: Route::Global(GlobalView::Devices),
            pending_pairing: None,
            focus_handle: cx.focus_handle(),
            palette_open: false,
            palette_index: 0,
            palette_query: String::new(),
            clipboard_targets: HashSet::new(),
            virtual_size_mode: VirtualSizeMode::Device,
            virtual_device_id: None,
            virtual_orientation: VirtualOrientation::Portrait,
            virtual_scale: 1.0,
            virtual_width_draft: "1920".into(),
            virtual_height_draft: "1080".into(),
            match_phone_dpi: true,
            log_search: String::new(),
            active_input: ActiveInput::None,
            cmd_editing_id: None,
            cmd_name_draft: String::new(),
            cmd_shell_draft: String::new(),
            cmd_detach_draft: false,
            messages_panel,
            themes_panel,
        }
    }

    fn select_peer(&mut self, peer: &PeerSnapshot, cx: &mut Context<Self>) {
        let desired_tab = match self.route {
            Route::Peer { tab, .. } => {
                if PeerTab::available_for(peer).contains(&tab) {
                    tab
                } else {
                    PeerTab::Overview
                }
            }
            Route::Global(_) => PeerTab::Overview,
        };
        self.route = Route::Peer {
            id: peer.id,
            tab: desired_tab,
        };
        let pid = peer.id;
        self.messages_panel
            .update(cx, |panel, cx| panel.set_peer(pid, cx));
        cx.notify();
    }

    fn submit_new_command(&mut self, cx: &mut Context<Self>) {
        let name = self.cmd_name_draft.trim().to_string();
        let shell = self.cmd_shell_draft.trim().to_string();
        if name.is_empty() || shell.is_empty() {
            return;
        }
        let id = self.cmd_editing_id.take().unwrap_or_else(|| {
            format!(
                "cmd-{}",
                name.to_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect::<String>()
            )
        });
        let cmd = anchor_core::SavedCommand {
            id,
            name: name.clone(),
            command: shell,
            description: String::new(),
            detach: self.cmd_detach_draft,
        };
        self.cmd_name_draft.clear();
        self.cmd_shell_draft.clear();
        self.cmd_detach_draft = false;
        self.active_input = ActiveInput::None;
        let commands = self.core.commands.clone();
        let system = self.core.system.clone();
        self.rt.spawn(async move {
            commands.upsert(cmd).await;
            system.push_log(format!("saved command '{name}'"));
        });
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let ctrl_or_cmd = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        if ctrl_or_cmd {
            match key {
                "=" | "+" => {
                    let pct = theme::adjust_ui_scale(10);
                    self.core.system.push_log(format!("UI zoom: {pct}%"));
                    cx.notify();
                    return;
                }
                "-" | "_" => {
                    let pct = theme::adjust_ui_scale(-10);
                    self.core.system.push_log(format!("UI zoom: {pct}%"));
                    cx.notify();
                    return;
                }
                "0" => {
                    let pct = theme::reset_ui_scale();
                    self.core.system.push_log(format!("UI zoom: {pct}%"));
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if ctrl_or_cmd && key.eq_ignore_ascii_case("k") {
            self.palette_open = !self.palette_open;
            self.palette_index = 0;
            self.palette_query.clear();
            cx.notify();
            return;
        }
        if !self.palette_open {
            // Route keyboard input to focused inline text boxes (Logs search, Command creation).
            let target = if self.active_input != ActiveInput::None {
                self.active_input
            } else if self.route == Route::Global(GlobalView::System) {
                ActiveInput::LogSearch
            } else {
                ActiveInput::None
            };
            if target != ActiveInput::None {
                match key {
                    "escape" => {
                        match target {
                            ActiveInput::LogSearch => self.log_search.clear(),
                            ActiveInput::CmdName
                            | ActiveInput::CmdShell
                            | ActiveInput::VirtualWidth
                            | ActiveInput::VirtualHeight => {
                                self.active_input = ActiveInput::None;
                            }
                            ActiveInput::None => {}
                        }
                        cx.notify();
                    }
                    "tab" => {
                        match target {
                            ActiveInput::CmdName => self.active_input = ActiveInput::CmdShell,
                            ActiveInput::CmdShell => self.active_input = ActiveInput::CmdName,
                            ActiveInput::VirtualWidth => {
                                self.active_input = ActiveInput::VirtualHeight
                            }
                            ActiveInput::VirtualHeight => {
                                self.active_input = ActiveInput::VirtualWidth
                            }
                            _ => {}
                        }
                        cx.notify();
                    }
                    "enter" => {
                        if matches!(target, ActiveInput::CmdName | ActiveInput::CmdShell) {
                            self.submit_new_command(cx);
                        }
                    }
                    "backspace" => {
                        match target {
                            ActiveInput::LogSearch => {
                                self.log_search.pop();
                            }
                            ActiveInput::CmdName => {
                                self.cmd_name_draft.pop();
                            }
                            ActiveInput::CmdShell => {
                                self.cmd_shell_draft.pop();
                            }
                            ActiveInput::VirtualWidth => {
                                self.virtual_width_draft.pop();
                            }
                            ActiveInput::VirtualHeight => {
                                self.virtual_height_draft.pop();
                            }
                            ActiveInput::None => {}
                        }
                        cx.notify();
                    }
                    _ => {
                        if ctrl_or_cmd && key.eq_ignore_ascii_case("v") {
                            let pasted = cx
                                .read_from_clipboard()
                                .and_then(|item| item.text())
                                .or_else(crate::platform::clipboard::get_local_clipboard)
                                .unwrap_or_default();
                            let clean = pasted.replace(['\r', '\n'], " ");
                            if !clean.is_empty() {
                                match target {
                                    ActiveInput::LogSearch => self.log_search.push_str(&clean),
                                    ActiveInput::CmdName => self.cmd_name_draft.push_str(&clean),
                                    ActiveInput::CmdShell => self.cmd_shell_draft.push_str(&clean),
                                    ActiveInput::VirtualWidth => {
                                        for c in clean.chars().filter(|c| c.is_ascii_digit()) {
                                            if self.virtual_width_draft.len() < 5 {
                                                self.virtual_width_draft.push(c);
                                            }
                                        }
                                    }
                                    ActiveInput::VirtualHeight => {
                                        for c in clean.chars().filter(|c| c.is_ascii_digit()) {
                                            if self.virtual_height_draft.len() < 5 {
                                                self.virtual_height_draft.push(c);
                                            }
                                        }
                                    }
                                    ActiveInput::None => {}
                                }
                                cx.notify();
                            }
                            return;
                        }
                        if ctrl_or_cmd && key.eq_ignore_ascii_case("c") {
                            let val = match target {
                                ActiveInput::LogSearch => &self.log_search,
                                ActiveInput::CmdName => &self.cmd_name_draft,
                                ActiveInput::CmdShell => &self.cmd_shell_draft,
                                ActiveInput::VirtualWidth => &self.virtual_width_draft,
                                ActiveInput::VirtualHeight => &self.virtual_height_draft,
                                ActiveInput::None => "",
                            };
                            if !val.is_empty() {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    val.to_string(),
                                ));
                            }
                            return;
                        }
                        if ctrl_or_cmd && key.eq_ignore_ascii_case("u") {
                            match target {
                                ActiveInput::LogSearch => self.log_search.clear(),
                                ActiveInput::CmdName => self.cmd_name_draft.clear(),
                                ActiveInput::CmdShell => self.cmd_shell_draft.clear(),
                                ActiveInput::VirtualWidth => self.virtual_width_draft.clear(),
                                ActiveInput::VirtualHeight => self.virtual_height_draft.clear(),
                                ActiveInput::None => {}
                            }
                            cx.notify();
                            return;
                        }
                        if !event.keystroke.modifiers.control
                            && !event.keystroke.modifiers.alt
                            && !event.keystroke.modifiers.platform
                            && let Some(ch) = &event.keystroke.key_char
                            && !ch.is_empty()
                        {
                            match target {
                                ActiveInput::LogSearch => self.log_search.push_str(ch),
                                ActiveInput::CmdName => self.cmd_name_draft.push_str(ch),
                                ActiveInput::CmdShell => self.cmd_shell_draft.push_str(ch),
                                ActiveInput::VirtualWidth => {
                                    if ch.chars().all(|c| c.is_ascii_digit())
                                        && self.virtual_width_draft.len() < 5
                                    {
                                        self.virtual_width_draft.push_str(ch);
                                    }
                                }
                                ActiveInput::VirtualHeight => {
                                    if ch.chars().all(|c| c.is_ascii_digit())
                                        && self.virtual_height_draft.len() < 5
                                    {
                                        self.virtual_height_draft.push_str(ch);
                                    }
                                }
                                ActiveInput::None => {}
                            }
                            cx.notify();
                        }
                    }
                }
            }
            return;
        }
        let peers = self.core.peers.peers();
        let items = self.palette_items(&peers);
        match key {
            "escape" => {
                self.palette_open = false;
                self.palette_query.clear();
                cx.notify();
            }
            "down" => {
                if !items.is_empty() {
                    self.palette_index = (self.palette_index + 1) % items.len();
                    cx.notify();
                }
            }
            "up" => {
                if !items.is_empty() {
                    self.palette_index = (self.palette_index + items.len() - 1) % items.len();
                    cx.notify();
                }
            }
            "enter" => {
                if let Some(item) = items.get(self.palette_index).cloned() {
                    self.run_palette_action(item.action, &peers, cx);
                }
            }
            "backspace" => {
                self.palette_query.pop();
                self.palette_index = 0;
                cx.notify();
            }
            _ => {
                if !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                    && !event.keystroke.modifiers.platform
                    && let Some(ch) = &event.keystroke.key_char
                    && !ch.is_empty()
                {
                    self.palette_query.push_str(ch);
                    self.palette_index = 0;
                    cx.notify();
                }
            }
        }
    }

}

impl Render for AnchorApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let peers = self.core.peers.peers();

        let right = match self.route {
            Route::Peer { id, tab } => {
                if let Some(peer) = peers.iter().find(|p| p.id == id) {
                    self.render_peer_workspace(peer, tab, cx).into_any_element()
                } else {
                    self.render_global_workspace(GlobalView::DisplayTopology, cx)
                        .into_any_element()
                }
            }
            Route::Global(view) => self.render_global_workspace(view, cx).into_any_element(),
        };

        div()
            .size_full()
            .relative()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .bg(theme::ink())
            .text_color(theme::splash())
            .font_family("IBM Plex Sans")
            .child(self.render_topbar(&peers, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h_0()
                    .child(self.render_sidebar(&peers, cx))
                    .child(right),
            )
            .when(self.palette_open, |el| {
                el.child(self.render_palette(&peers, cx))
            })
            .children(self.render_call_banner(cx))
    }
}
