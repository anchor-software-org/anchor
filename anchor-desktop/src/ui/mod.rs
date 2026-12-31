mod chrome;
mod display_view;
mod extensions_view;
pub mod fonts;
mod global_views;
pub mod icons;
pub mod messages;
mod peer_views;
pub mod text_input;
pub mod theme;
pub mod themes_view;
mod widgets;

use std::collections::HashSet;

use anchor_core::AnchorCore;
use anchor_sdk::{
    IncomingPairingInfo, PeerEvent, PeerId, PeerSnapshot, audio, camera, commands, files, media,
    screen, sms,
};
use gpui::{
    AppContext, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, Styled, Window, div, prelude::FluentBuilder,
};
use text_input::{TextFieldKeyOutcome, TextFieldOpts, TextFieldState};
use tokio::runtime::Handle as TokioHandle;

#[derive(Clone, PartialEq, Eq, Debug)]
enum Route {
    Peer { id: PeerId, tab: PeerTab },
    Global(GlobalView),
    Extension(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PeerTab {
    Overview,
    Display,
    Files,
    Messages,
    Camera,
    Audio,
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
            PeerTab::Audio => "Audio",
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
            PeerTab::Audio => icons::IC_SLIDERS,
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
                PeerTab::Audio,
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
        if peer.has_capability(audio::CAPABILITY_NAME, audio::CAPABILITY_MAJOR) {
            tabs.push(PeerTab::Audio);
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
    Extensions,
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
        GlobalView::Extensions,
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
            GlobalView::Extensions => "Extensions",
            GlobalView::Themes => "Themes",
            GlobalView::Settings => "Settings",
            GlobalView::System => "Logs",
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            GlobalView::Devices => icons::IC_DEVICES,
            GlobalView::DisplayTopology => icons::IC_MONITOR,
            GlobalView::Clipboard => icons::IC_CLIPBOARD,
            GlobalView::Transfers => icons::IC_FOLDER,
            GlobalView::Commands => icons::IC_TERMINAL,
            GlobalView::Extensions => icons::IC_GLOBE,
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
    ExtSearch,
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

pub struct AnchorApp {
    /// What had the keyboard, for when the window is opened again.
    focused: Option<FocusHandle>,
    core: AnchorCore,
    rt: TokioHandle,
    route: Route,
    pending_pairing: Option<IncomingPairingInfo>,
    focus_handle: FocusHandle,
    palette_open: bool,
    palette_index: usize,
    palette_scroll: gpui::ScrollHandle,
    tabs_scroll: gpui::ScrollHandle,
    /// The tab last scrolled into view.
    tabs_route: Route,
    palette_query: String,
    clipboard_targets: HashSet<PeerId>,
    virtual_size_mode: VirtualSizeMode,
    virtual_device_id: Option<PeerId>,
    virtual_orientation: VirtualOrientation,
    virtual_scale: f32,
    virtual_width_draft: TextFieldState,
    virtual_height_draft: TextFieldState,
    match_phone_dpi: bool,
    log_search: TextFieldState,
    ext_search: TextFieldState,
    ext_browse: bool,
    active_input: ActiveInput,
    cmd_editing_id: Option<String>,
    cmd_name_draft: TextFieldState,
    cmd_shell_draft: TextFieldState,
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
        let mut audio_watch = core.audio.watch();
        let mut notif_watch = core.notifications.watch();
        let mut sms_watch = core.sms.watch();
        let mut media_watch = core.media.watch();
        let mut commands_watch = core.commands.watch();
        let mut themes_watch = core.themes.watch();
        let mut bluetooth_watch = core.bluetooth.watch();
        let mut extensions_watch = core.extensions.watch();
        let mut community_watch = core.community.watch();

        // Event-driven UI wakeup: wake immediately on any AnchorCore state change
        // via tokio::select! (drops UI update latency from up to 150ms -> <1ms),
        // plus a 1-second tick only while media is actively playing so live
        // playback position & progress bar advance smoothly every second.
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::channel::<Option<PeerEvent>>(64);
        rt.spawn(async move {
            let mut media_tick = tokio::time::interval(std::time::Duration::from_secs(1));
            media_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let media_playing = media_watch.borrow().has_playing();
                let pairing = tokio::select! {
                    ev = events_rx.recv() => match ev {
                        Ok(
                            event @ (PeerEvent::PairingRequested(_)
                            | PeerEvent::PairingWithdrawn { .. }),
                        ) => Some(event),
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
                    res = audio_watch.changed() => { if res.is_err() { break; } None },
                    res = notif_watch.changed() => { if res.is_err() { break; } None },
                    res = sms_watch.changed() => { if res.is_err() { break; } None },
                    res = media_watch.changed() => {
                        if res.is_err() {
                            break;
                        }
                        media_tick.reset();
                        None
                    },
                    res = commands_watch.changed() => { if res.is_err() { break; } None },
                    res = themes_watch.changed() => { if res.is_err() { break; } None },
                    res = bluetooth_watch.changed() => { if res.is_err() { break; } None },
                    res = extensions_watch.changed() => { if res.is_err() { break; } None },
                    res = community_watch.changed() => { if res.is_err() { break; } None },
                    _ = media_tick.tick(), if media_playing => None,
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
                        match pairing {
                            Some(PeerEvent::PairingRequested(info)) => {
                                app.pending_pairing = Some(info);
                            }
                            Some(PeerEvent::PairingWithdrawn { pairing_id }) => {
                                app.pending_pairing.take_if(|p| p.pairing_id == pairing_id);
                            }
                            _ => {}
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
            focused: None,
            core,
            rt,
            route: Route::Global(GlobalView::Devices),
            pending_pairing: None,
            focus_handle: cx.focus_handle(),
            palette_open: false,
            palette_index: 0,
            palette_scroll: gpui::ScrollHandle::new(),
            tabs_scroll: gpui::ScrollHandle::new(),
            tabs_route: Route::Global(GlobalView::Devices),
            palette_query: String::new(),
            clipboard_targets: HashSet::new(),
            virtual_size_mode: VirtualSizeMode::Device,
            virtual_device_id: None,
            virtual_orientation: VirtualOrientation::Portrait,
            virtual_scale: 1.0,
            virtual_width_draft: TextFieldState::new("1920"),
            virtual_height_draft: TextFieldState::new("1080"),
            match_phone_dpi: true,
            log_search: TextFieldState::default(),
            ext_search: TextFieldState::default(),
            ext_browse: false,
            active_input: ActiveInput::None,
            cmd_editing_id: None,
            cmd_name_draft: TextFieldState::default(),
            cmd_shell_draft: TextFieldState::default(),
            cmd_detach_draft: false,
            messages_panel,
            themes_panel,
        }
    }

    pub fn focused(&self) -> Option<&FocusHandle> {
        self.focused.as_ref()
    }

    fn open_global(&mut self, view: GlobalView) {
        if view == GlobalView::Extensions {
            self.core.community.ensure_loaded();
        }
        self.route = Route::Global(view);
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
            Route::Global(_) | Route::Extension(_) => PeerTab::Overview,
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
        let name = self.cmd_name_draft.text().trim().to_string();
        let shell = self.cmd_shell_draft.text().trim().to_string();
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
            self.palette_scroll.scroll_to_item(0);
            self.palette_query.clear();
            cx.notify();
            return;
        }
        if !self.palette_open {
            // Route keyboard input to focused inline text boxes (Logs search, Command creation, Virtual display).
            let target = if self.route == Route::Global(GlobalView::Extensions) {
                if self.ext_browse && self.core.community.state().enabled {
                    ActiveInput::ExtSearch
                } else {
                    ActiveInput::None
                }
            } else if self.active_input != ActiveInput::None {
                self.active_input
            } else if self.route == Route::Global(GlobalView::System) {
                ActiveInput::LogSearch
            } else {
                ActiveInput::None
            };
            if target != ActiveInput::None {
                let (field, opts) = match target {
                    ActiveInput::LogSearch => (&mut self.log_search, TextFieldOpts::default()),
                    ActiveInput::ExtSearch => (&mut self.ext_search, TextFieldOpts::default()),
                    ActiveInput::CmdName => (&mut self.cmd_name_draft, TextFieldOpts::default()),
                    ActiveInput::CmdShell => (&mut self.cmd_shell_draft, TextFieldOpts::default()),
                    ActiveInput::VirtualWidth => (
                        &mut self.virtual_width_draft,
                        TextFieldOpts {
                            max_chars: Some(5),
                            digits_only: true,
                            ..Default::default()
                        },
                    ),
                    ActiveInput::VirtualHeight => (
                        &mut self.virtual_height_draft,
                        TextFieldOpts {
                            max_chars: Some(5),
                            digits_only: true,
                            ..Default::default()
                        },
                    ),
                    ActiveInput::None => unreachable!(),
                };
                match field.handle_key_down(event, cx, opts) {
                    TextFieldKeyOutcome::Changed => cx.notify(),
                    TextFieldKeyOutcome::Escape => {
                        if target == ActiveInput::LogSearch {
                            self.log_search.clear();
                        } else if target == ActiveInput::ExtSearch {
                            self.ext_search.clear();
                        } else {
                            self.active_input = ActiveInput::None;
                        }
                        cx.notify();
                    }
                    TextFieldKeyOutcome::Tab { .. } => {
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
                    TextFieldKeyOutcome::Submit => {
                        if matches!(target, ActiveInput::CmdName | ActiveInput::CmdShell) {
                            self.submit_new_command(cx);
                        }
                    }
                    TextFieldKeyOutcome::Ignored => {}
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
                    self.palette_scroll.scroll_to_item(self.palette_index);
                    cx.notify();
                }
            }
            "up" => {
                if !items.is_empty() {
                    self.palette_index = (self.palette_index + items.len() - 1) % items.len();
                    self.palette_scroll.scroll_to_item(self.palette_index);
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
                self.palette_scroll.scroll_to_item(0);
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
                    self.palette_scroll.scroll_to_item(0);
                    cx.notify();
                }
            }
        }
    }

}

impl Render for AnchorApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focused = window.focused(cx);
        let peers = self.core.peers.peers();

        let right = match self.route.clone() {
            Route::Peer { id, tab } => {
                if let Some(peer) = peers.iter().find(|p| p.id == id) {
                    self.render_peer_workspace(peer, tab, cx).into_any_element()
                } else {
                    self.render_global_workspace(GlobalView::DisplayTopology, cx)
                        .into_any_element()
                }
            }
            Route::Global(view) => self.render_global_workspace(view, cx).into_any_element(),
            Route::Extension(ext_id) => self
                .render_single_extension_workspace(&ext_id, cx)
                .into_any_element(),
        };

        self.scroll_to_open_tab();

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
            .children(self.render_csd_titlebar(window))
            .child(self.render_topbar(&peers, window, cx))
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
            .children(self.render_csd_resize_handles(window))
    }
}
