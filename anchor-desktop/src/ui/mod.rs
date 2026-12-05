pub mod icons;
pub mod messages;
pub mod theme;
pub mod themes_view;

use std::collections::HashSet;

use anchor_core::{
    AnchorCore, DisplayMode, DisplaySessionState, LinkPriorityPolicy, OperationState,
};
use anchor_sdk::{
    IncomingPairingInfo, LinkKind, PeerConnectionState, PeerEvent, PeerId, PeerSnapshot,
    TrustState, camera, commands, files, media, screen, sms,
};
use gpui::{
    AppContext, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use theme::spx as px;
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
                PeerTab::Commands,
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
        if peer.has_capability(commands::CAPABILITY_NAME, commands::CAPABILITY_MAJOR) {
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
            GlobalView::Themes => icons::IC_PALETTE,
            GlobalView::Settings => icons::IC_SLIDERS,
            GlobalView::System => icons::IC_TERMINAL,
        }
    }
}

#[derive(Clone)]
struct PaletteItem {
    icon: &'static str,
    label: String,
    hint: String,
    action: PaletteAction,
}

#[derive(Clone)]
enum PaletteAction {
    OpenGlobal(GlobalView),
    SelectPeer(PeerId),
    ClearClipboard,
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

    /// Programmatically navigate to a view for automated mock gallery captures.
    pub fn set_demo_scene(&mut self, scene: &str, peer_id: Option<PeerId>, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.palette_query.clear();
        match scene {
            "devices" => self.route = Route::Global(GlobalView::Devices),
            "display" => self.route = Route::Global(GlobalView::DisplayTopology),
            "clipboard" => self.route = Route::Global(GlobalView::Clipboard),
            "themes" => self.route = Route::Global(GlobalView::Themes),
            "settings" => self.route = Route::Global(GlobalView::Settings),
            "palette" => {
                self.route = Route::Global(GlobalView::Devices);
                self.palette_open = true;
            }
            "peer-overview" => {
                if let Some(id) = peer_id {
                    self.route = Route::Peer {
                        id,
                        tab: PeerTab::Overview,
                    };
                }
            }
            "peer-display" => {
                if let Some(id) = peer_id {
                    self.route = Route::Peer {
                        id,
                        tab: PeerTab::Display,
                    };
                }
            }
            "peer-messages" => {
                if let Some(id) = peer_id {
                    self.route = Route::Peer {
                        id,
                        tab: PeerTab::Messages,
                    };
                    self.messages_panel
                        .update(cx, |panel, cx| panel.set_peer(id, cx));
                }
            }
            "peer-media" => {
                if let Some(id) = peer_id {
                    self.route = Route::Peer {
                        id,
                        tab: PeerTab::Media,
                    };
                }
            }
            "peer-commands" => {
                if let Some(id) = peer_id {
                    self.route = Route::Peer {
                        id,
                        tab: PeerTab::Commands,
                    };
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn palette_items(&self, peers: &[PeerSnapshot]) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        for p in peers {
            items.push(PaletteItem {
                icon: icons::IC_ANCHOR,
                label: p.display_name.clone(),
                hint: connection_label(&p.connection).into(),
                action: PaletteAction::SelectPeer(p.id),
            });
        }
        for view in GlobalView::ALL {
            items.push(PaletteItem {
                icon: view.icon_path(),
                label: view.label().into(),
                hint: "view".into(),
                action: PaletteAction::OpenGlobal(*view),
            });
        }
        items.push(PaletteItem {
            icon: icons::IC_TRASH,
            label: "Clear clipboard history".into(),
            hint: "action".into(),
            action: PaletteAction::ClearClipboard,
        });
        let q = self.palette_query.trim().to_lowercase();
        if q.is_empty() {
            items
        } else {
            items
                .into_iter()
                .filter(|item| {
                    item.label.to_lowercase().contains(&q) || item.hint.to_lowercase().contains(&q)
                })
                .collect()
        }
    }

    fn run_palette_action(
        &mut self,
        action: PaletteAction,
        peers: &[PeerSnapshot],
        cx: &mut Context<Self>,
    ) {
        match action {
            PaletteAction::OpenGlobal(view) => self.route = Route::Global(view),
            PaletteAction::SelectPeer(id) => {
                if let Some(peer) = peers.iter().find(|p| p.id == id) {
                    self.select_peer(peer, cx);
                }
            }
            PaletteAction::ClearClipboard => {
                let clip = self.core.clipboard.clone();
                self.rt.spawn(async move { clip.clear_history().await });
            }
        }
        self.palette_open = false;
        self.palette_index = 0;
        self.palette_query.clear();
        cx.notify();
    }

    /// Shared Virtual Display builder matching the original Anchor v1 options:
    /// Match device vs Custom size, Device selector, Portrait/Landscape orientation,
    /// 0.25x/0.5x/Native/2x resolution scale, Match phone DPI compositor scale,
    /// custom Width × Height inputs, and live capture-load summary.
    fn render_virtual_display_builder(
        &self,
        fixed_peer: Option<PeerId>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dstate = self.core.display.state();
        let peers = self.core.peers.peers();
        let display_devices: Vec<(PeerId, String, anchor_core::PeerDisplayInfo)> = peers
            .iter()
            .filter_map(|p| {
                let info = dstate.peer_displays.get(&p.id)?;
                if info.width >= 64 && info.height >= 64 {
                    Some((p.id, p.display_name.clone(), info.clone()))
                } else {
                    None
                }
            })
            .collect();

        let selected_device = fixed_peer
            .and_then(|pid| display_devices.iter().find(|(id, _, _)| *id == pid))
            .or_else(|| {
                self.virtual_device_id
                    .and_then(|pid| display_devices.iter().find(|(id, _, _)| *id == pid))
            })
            .or_else(|| display_devices.first())
            .cloned();

        let effective_mode = if self.virtual_size_mode == VirtualSizeMode::Device
            && selected_device.is_none()
        {
            VirtualSizeMode::Custom
        } else {
            self.virtual_size_mode
        };

        let (final_w, final_h, dpi_scale) = match effective_mode {
            VirtualSizeMode::Device => {
                if let Some((_, _, info)) = &selected_device {
                    let short_edge = info.width.min(info.height);
                    let long_edge = info.width.max(info.height);
                    let (raw_w, raw_h) = match self.virtual_orientation {
                        VirtualOrientation::Portrait => (short_edge, long_edge),
                        VirtualOrientation::Landscape => (long_edge, short_edge),
                    };
                    let w = (((raw_w as f32 * self.virtual_scale) / 2.0).round() as u32 * 2)
                        .clamp(64, 7680);
                    let h = (((raw_h as f32 * self.virtual_scale) / 2.0).round() as u32 * 2)
                        .clamp(64, 4320);
                    let comp_scale = if self.match_phone_dpi {
                        Some(info.recommended_scale())
                    } else {
                        None
                    };
                    (w, h, comp_scale)
                } else {
                    (1920, 1080, None)
                }
            }
            VirtualSizeMode::Custom => {
                let w = self
                    .virtual_width_draft
                    .parse::<u32>()
                    .unwrap_or(1920)
                    .clamp(64, 7680)
                    & !1;
                let h = self
                    .virtual_height_draft
                    .parse::<u32>()
                    .unwrap_or(1080)
                    .clamp(64, 4320)
                    & !1;
                let comp_scale = if self.match_phone_dpi {
                    selected_device.as_ref().map(|(_, _, i)| i.recommended_scale())
                } else {
                    None
                };
                (w, h, comp_scale)
            }
        };

        let pixels = final_w as u64 * final_h as u64;
        let load_label = if pixels <= 1_100_000 {
            "Light capture load"
        } else if pixels <= 3_000_000 {
            "Standard capture load"
        } else {
            "High-detail capture load"
        };

        let match_label = selected_device
            .as_ref()
            .map(|(_, name, _)| format!("Match {name}"))
            .unwrap_or_else(|| "Match device".into());

        let w_focused = self.active_input == ActiveInput::VirtualWidth;
        let h_focused = self.active_input == ActiveInput::VirtualHeight;
        let match_dpi = self.match_phone_dpi;

        div()
            .max_w(px(560.0))
            .p(px(14.0))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap(px(12.0))
            // Row 1: Size mode (Match device vs Custom size) + Match phone DPI toggle
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w(px(88.0))
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(theme::rock())
                            .child("Mode"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                seg_btn(
                                    "vd-mode-dev",
                                    &match_label,
                                    effective_mode == VirtualSizeMode::Device,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.virtual_size_mode = VirtualSizeMode::Device;
                                    cx.notify();
                                })),
                            )
                            .child(
                                seg_btn(
                                    "vd-mode-custom",
                                    "Custom size",
                                    effective_mode == VirtualSizeMode::Custom,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.virtual_size_mode = VirtualSizeMode::Custom;
                                    cx.notify();
                                })),
                            )
                            .child(
                                seg_btn(
                                    "vd-match-dpi",
                                    if match_dpi {
                                        "Match DPI: On"
                                    } else {
                                        "Match DPI: Off"
                                    },
                                    match_dpi,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.match_phone_dpi = !this.match_phone_dpi;
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            // Row 2: Device mode controls (Device picker, Orientation, Scale) OR Custom W × H
            .child(if effective_mode == VirtualSizeMode::Device {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .when(fixed_peer.is_none() && display_devices.len() > 1, |el| {
                        let sel_id = selected_device.as_ref().map(|(id, _, _)| *id);
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(
                                    div()
                                        .w(px(88.0))
                                        .flex_none()
                                        .text_size(px(12.0))
                                        .text_color(theme::rock())
                                        .child("Device"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(4.0))
                                        .children(display_devices.iter().map(|(id, name, info)| {
                                            let pid = *id;
                                            seg_btn(
                                                SharedString::from(format!("vd-dev-{:02x}", pid.0[0])),
                                                &format!("{name} ({}×{})", info.width, info.height),
                                                sel_id == Some(pid),
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.virtual_device_id = Some(pid);
                                                cx.notify();
                                            }))
                                        })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(88.0))
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock())
                                    .child("Orientation"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        seg_btn(
                                            "vd-ori-portrait",
                                            "Portrait",
                                            self.virtual_orientation == VirtualOrientation::Portrait,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.virtual_orientation = VirtualOrientation::Portrait;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        seg_btn(
                                            "vd-ori-landscape",
                                            "Landscape",
                                            self.virtual_orientation == VirtualOrientation::Landscape,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.virtual_orientation = VirtualOrientation::Landscape;
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(88.0))
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock())
                                    .child("Scale"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .children([0.25f32, 0.5, 1.0, 2.0].into_iter().map(|sc| {
                                        let label = if (sc - 1.0).abs() < 0.01 {
                                            "Native".to_string()
                                        } else {
                                            format!("{sc}×")
                                        };
                                        seg_btn(
                                            SharedString::from(format!("vd-sc-{}", (sc * 100.0) as u32)),
                                            &label,
                                            (self.virtual_scale - sc).abs() < 0.01,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.virtual_scale = sc;
                                            cx.notify();
                                        }))
                                    })),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("vd-width-in")
                                    .w(px(88.0))
                                    .h(px(28.0))
                                    .px(px(8.0))
                                    .bg(theme::ink())
                                    .border_1()
                                    .border_color(if w_focused {
                                        theme::sky()
                                    } else {
                                        theme::border()
                                    })
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.0))
                                    .text_color(theme::splash())
                                    .child(self.virtual_width_draft.clone())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_input = ActiveInput::VirtualWidth;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock())
                                    .child("×"),
                            )
                            .child(
                                div()
                                    .id("vd-height-in")
                                    .w(px(88.0))
                                    .h(px(28.0))
                                    .px(px(8.0))
                                    .bg(theme::ink())
                                    .border_1()
                                    .border_color(if h_focused {
                                        theme::sky()
                                    } else {
                                        theme::border()
                                    })
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.0))
                                    .text_color(theme::splash())
                                    .child(self.virtual_height_draft.clone())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_input = ActiveInput::VirtualHeight;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .children(
                                [(1280u32, 720u32), (1920, 1080), (2560, 1440)]
                                    .into_iter()
                                    .map(|(pw, ph)| {
                                        quiet_btn(
                                            SharedString::from(format!("vd-pre-{pw}x{ph}")),
                                            &format!("{pw}×{ph}"),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.virtual_width_draft = pw.to_string();
                                            this.virtual_height_draft = ph.to_string();
                                            cx.notify();
                                        }))
                                    }),
                            ),
                    )
                    .into_any_element()
            })
            // Row 3: Live resolution summary + capture load + Create / Extend button
            .child(
                div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(13.0))
                                    .text_color(theme::splash())
                                    .child(format!("{final_w} × {final_h}")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme::rock_highlight())
                                    .child(match dpi_scale {
                                        Some(s) => format!("{load_label} · DPI scale {s:.2}×"),
                                        None => load_label.to_string(),
                                    }),
                            ),
                    )
                    .child(match fixed_peer {
                        Some(pid) => primary_btn(
                            "vd-extend-btn",
                            &format!("Extend {final_w}×{final_h}"),
                        )
                        .on_click(cx.listener(move |this, _, _, _| {
                            let d = this.core.display.clone();
                            let sys = this.core.system.clone();
                            this.rt.spawn(async move {
                                match d
                                    .start_session_with_scale(
                                        pid,
                                        DisplayMode::Extend {
                                            width: final_w,
                                            height: final_h,
                                            refresh_mhz: Some(60_000),
                                        },
                                        dpi_scale,
                                    )
                                    .await
                                {
                                    Ok(_) => sys.push_log(format!(
                                        "extended display {final_w}×{final_h} (scale={dpi_scale:?})"
                                    )),
                                    Err(err) => sys.push_log(format!("extend display failed: {err}")),
                                }
                            });
                        })),
                        None => primary_btn("vd-create-btn", "Create display").on_click(
                            cx.listener(move |this, _, _, _| {
                                let d = this.core.display.clone();
                                let sys = this.core.system.clone();
                                this.rt.spawn(async move {
                                    match d
                                        .create_virtual_output(
                                            final_w,
                                            final_h,
                                            Some(60_000),
                                            dpi_scale,
                                        )
                                        .await
                                    {
                                        Ok(out) => sys.push_log(format!(
                                            "created virtual display {} ({}×{}, scale={dpi_scale:?})",
                                            out.name, out.width, out.height
                                        )),
                                        Err(err) => sys.push_log(format!(
                                            "virtual display failed: {err}"
                                        )),
                                    }
                                });
                            }),
                        ),
                    }),
            )
    }

    fn submit_new_command(&mut self, cx: &mut Context<Self>) {
        let name = self.cmd_name_draft.trim().to_string();
        let shell = self.cmd_shell_draft.trim().to_string();
        if name.is_empty() || shell.is_empty() {
            return;
        }
        let id = format!(
            "cmd-{}",
            name.to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>()
        );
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

    /// Taskias-style compact 36px topbar with clean 2px bottom active indicator.
    fn render_topbar(&self, peers: &[PeerSnapshot], cx: &mut Context<Self>) -> impl IntoElement {
        let connected = peers
            .iter()
            .filter(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
            .count();

        div()
            .h(px(36.0))
            .px(px(14.0))
            .bg(theme::ink())
            .border_b_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icons::anchor_logo(16.0))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .text_color(theme::splash())
                                    .child("Anchor"),
                            ),
                    )
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .children(GlobalView::ALL.iter().copied().map(|view| {
                                let active = self.route == Route::Global(view);
                                let fg = if active {
                                    theme::splash()
                                } else {
                                    theme::rock_highlight()
                                };
                                div()
                                    .id(SharedString::from(format!("top-{}", view.label())))
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .border_b_2()
                                    .border_color(if active { theme::sky() } else { theme::ink() })
                                    .text_size(px(12.5))
                                    .text_color(fg)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(theme::splash()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.route = Route::Global(view);
                                        cx.notify();
                                    }))
                                    .child(icons::icon_el(view.icon_path(), 13.5, fg))
                                    .child(view.label())
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .text_size(px(11.5))
                    .text_color(theme::rock())
                    .child(format!("{connected}/{} peers", peers.len()))
                    .child(
                        div()
                            .id("open-palette-top")
                            .px(px(6.0))
                            .py(px(2.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.palette_open = !this.palette_open;
                                this.palette_index = 0;
                                this.palette_query.clear();
                                window.focus(&this.focus_handle);
                                cx.notify();
                            }))
                            .child("Ctrl+K"),
                    ),
            )
    }

    /// Quiet, borderless peer sidebar (matching Taskias's 190px sidebar rhythm).
    fn render_sidebar(&self, peers: &[PeerSnapshot], cx: &mut Context<Self>) -> impl IntoElement {
        let listen_addr = self.core.peers.local_addr().to_string();

        let paired_peers: Vec<PeerSnapshot> = peers
            .iter()
            .filter(|p| {
                p.trust == TrustState::Trusted
                    || matches!(p.connection, PeerConnectionState::Connected { .. })
            })
            .cloned()
            .collect();

        div()
            .w(px(200.0))
            .h_full()
            .bg(theme::ink())
            .border_r_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.0))
                    .pt(px(14.0))
                    .pb(px(6.0))
                    .text_size(px(11.0))
                    .text_color(theme::rock())
                    .child("Peers"),
            )
            .child(if paired_peers.is_empty() {
                div()
                    .px(px(14.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme::rock())
                    .child("None paired")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(paired_peers.into_iter().map(|peer| {
                        let selected = matches!(self.route, Route::Peer { id, .. } if id == peer.id);
                        let online =
                            matches!(peer.connection, PeerConnectionState::Connected { .. });
                        let link_text = peer
                            .active_links
                            .first()
                            .map(link_label)
                            .unwrap_or("offline");
                        let peer_for_click = peer.clone();

                        div()
                            .id(SharedString::from(format!("peer-{:02x}", peer.id.0[0])))
                            .px(px(14.0))
                            .py(px(7.0))
                            .border_l_2()
                            .border_color(if selected { theme::sky() } else { theme::ink() })
                            .bg(if selected {
                                theme::water_mid()
                            } else {
                                theme::ink()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::water_deep()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_peer(&peer_for_click, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(if selected || online {
                                        theme::splash()
                                    } else {
                                        theme::rock_highlight()
                                    })
                                    .child(peer.display_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::rock())
                                    .child(link_text),
                            )
                    }))
                    .into_any_element()
            })
            .child(
                div()
                    .mt_auto()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(theme::border())
                    .text_size(px(11.0))
                    .text_color(theme::rock())
                    .child(listen_addr),
            )
    }

    fn render_pairing_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let req = self.pending_pairing.clone()?;
        let pairing_id = req.pairing_id;
        Some(
            div()
                .mb(px(14.0))
                .px(px(12.0))
                .py(px(10.0))
                .border_l_2()
                .border_color(theme::sky())
                .bg(theme::water_deep())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::splash())
                        .child(format!(
                            "Pairing request from {} ({:02x}{:02x}:{:02x}{:02x}…)",
                            req.display_name,
                            req.certificate_fingerprint[0],
                            req.certificate_fingerprint[1],
                            req.certificate_fingerprint[2],
                            req.certificate_fingerprint[3],
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(
                            primary_btn("approve-pair", "Approve").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let peers = this.core.peers.clone();
                                    this.rt.spawn(async move {
                                        let _ = peers.respond_to_pairing(pairing_id, true).await;
                                    });
                                    this.pending_pairing = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            quiet_btn("reject-pair", "Reject").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let peers = this.core.peers.clone();
                                    this.rt.spawn(async move {
                                        let _ = peers.respond_to_pairing(pairing_id, false).await;
                                    });
                                    this.pending_pairing = None;
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        )
    }

    fn render_peer_workspace(
        &self,
        peer: &PeerSnapshot,
        tab: PeerTab,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let peer_id = peer.id;
        let connected = matches!(peer.connection, PeerConnectionState::Connected { .. });
        let tabs = PeerTab::available_for(peer);

        div()
            .flex_1()
            .h_full()
            .px(px(28.0))
            .py(px(18.0))
            .bg(theme::ink())
            .flex()
            .flex_col()
            .children(self.render_pairing_banner(cx))
            // Clean heading row (no card box)
            .child(
                div()
                    .pb(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(16.0))
                                    .text_color(theme::splash())
                                    .child(peer.display_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock_highlight())
                                    .child(if peer.active_links.is_empty() {
                                        connection_label(&peer.connection).to_string()
                                    } else {
                                        peer.active_links
                                            .iter()
                                            .map(link_label)
                                            .collect::<Vec<_>>()
                                            .join(" · ")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .when(peer.trust == TrustState::Trusted && !connected, |el| {
                                el.child(primary_btn("p-conn", "Connect").on_click(cx.listener(
                                    move |this, _, _, _| {
                                        let peers = this.core.peers.clone();
                                        this.rt.spawn(async move {
                                            let _ = peers.connect(peer_id).await;
                                        });
                                    },
                                )))
                            })
                            .when(connected, |el| {
                                el.child(quiet_btn("p-disc", "Disconnect").on_click(cx.listener(
                                    move |this, _, _, _| {
                                        let peers = this.core.peers.clone();
                                        this.rt.spawn(async move {
                                            let _ = peers.disconnect(peer_id).await;
                                        });
                                    },
                                )))
                            })
                            .child(quiet_btn("p-unpair", "Unpair").on_click(cx.listener(
                                move |this, _, _, _| {
                                    let peers = this.core.peers.clone();
                                    this.rt.spawn(async move {
                                        let _ = peers.unpair(peer_id).await;
                                    });
                                },
                            ))),
                    ),
            )
            // Inline underline tabs (zero boxes)
            .child(
                div()
                    .mb(px(14.0))
                    .border_b_1()
                    .border_color(theme::border())
                    .flex()
                    .gap(px(16.0))
                    .children(tabs.into_iter().map(|t| {
                        let active = tab == t;
                        let fg = if active {
                            theme::splash()
                        } else {
                            theme::rock_highlight()
                        };
                        div()
                            .id(SharedString::from(format!("ptab-{}", t.label())))
                            .pb(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .border_b_2()
                            .border_color(if active { theme::sky() } else { theme::ink() })
                            .text_size(px(12.5))
                            .text_color(fg)
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme::splash()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.route = Route::Peer {
                                    id: peer_id,
                                    tab: t,
                                };
                                cx.notify();
                            }))
                            .child(icons::icon_el(t.icon_path(), 13.0, fg))
                            .child(t.label())
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.render_peer_tab_body(peer, tab, cx)),
            )
    }

    fn render_peer_tab_body(
        &self,
        peer: &PeerSnapshot,
        tab: PeerTab,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let peer_id = peer.id;
        match tab {
            PeerTab::Overview => {
                let sessions: Vec<_> = self
                    .core
                    .display
                    .state()
                    .sessions
                    .into_iter()
                    .filter(|s| s.peer == peer_id)
                    .collect();
                let notifs = self.core.notifications.list(Some(peer_id));

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .when(
                                peer.has_capability(
                                    screen::CAPABILITY_NAME,
                                    screen::CAPABILITY_MAJOR,
                                ),
                                |el| {
                                    el.child(
                                        primary_btn("qa-ext", "Extend display").on_click(
                                            cx.listener(move |this, _, _, _| {
                                                let d = this.core.display.clone();
                                                this.rt.spawn(async move {
                                                    let _ = d
                                                        .start_session(
                                                            peer_id,
                                                            DisplayMode::Extend {
                                                                width: 1920,
                                                                height: 1080,
                                                                refresh_mhz: Some(60_000),
                                                            },
                                                        )
                                                        .await;
                                                });
                                            }),
                                        ),
                                    )
                                },
                            )
                            .when(
                                peer.has_capability(files::CAPABILITY_NAME, files::CAPABILITY_MAJOR),
                                |el| {
                                    el.child(quiet_btn("qa-file", "Send files…").on_click(
                                        cx.listener(move |this, _, _, _| {
                                            let f = this.core.files.clone();
                                            this.rt.spawn(async move {
                                                if let Some(paths) =
                                                    rfd::FileDialog::new().pick_files()
                                                {
                                                    let _ = f.send_files(peer_id, paths).await;
                                                }
                                            });
                                        }),
                                    ))
                                },
                            )
                            .when(
                                peer.has_capability(
                                    camera::CAPABILITY_NAME,
                                    camera::CAPABILITY_MAJOR,
                                ),
                                |el| {
                                    let active =
                                        self.core.camera.state().source_peer == Some(peer_id);
                                    el.child(
                                        quiet_btn(
                                            "qa-cam",
                                            if active {
                                                "Stop webcam"
                                            } else {
                                                "Use as webcam"
                                            },
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let next = if active { None } else { Some(peer_id) };
                                            this.core.camera.set_source_peer(next);
                                            cx.notify();
                                        })),
                                    )
                                },
                            ),
                    )
                    // Bluetooth Link & HFP Call Audio card
                    .child({
                        let bt_state = self.core.bluetooth.state();
                        let bound_dev = bt_state.device_for_peer(peer_id).cloned();
                        let hfp_active = bt_state.call_audio.hfp_active;
                        let mic_muted = bt_state.call_audio.mic_muted;
                        let vol_pct = (bt_state.call_audio.call_volume * 100.0).round() as u32;
                        let bt_connected = bound_dev.as_ref().is_some_and(|d| d.connected);
                        let status_line = if !bt_state.adapter.available {
                            "No Bluetooth adapter detected".to_string()
                        } else if bt_state.adapter.soft_blocked {
                            "Bluetooth adapter is soft-blocked".to_string()
                        } else if !bt_state.adapter.powered {
                            "Bluetooth adapter is powered off".to_string()
                        } else if let Some(ref dev) = bound_dev {
                            if dev.connected {
                                if hfp_active {
                                    format!("{} · Call audio active on PC · Vol {}%", dev.name, vol_pct)
                                } else if dev.supports_hfp() {
                                    format!("{} · Connected · HFP call audio ready", dev.name)
                                } else {
                                    format!("{} · Connected", dev.name)
                                }
                            } else {
                                format!("{} · Paired (disconnected)", dev.name)
                            }
                        } else {
                            "Not linked to a paired Bluetooth device".to_string()
                        };
                        let paired_candidates: Vec<_> = bt_state
                            .devices
                            .iter()
                            .filter(|d| d.paired)
                            .take(4)
                            .cloned()
                            .collect();

                        div()
                            .p(px(12.0))
                            .bg(theme::surface())
                            .border_1()
                            .border_color(if bt_connected {
                                theme::green()
                            } else {
                                theme::border()
                            })
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme::splash())
                                                    .child("Bluetooth & Call Audio"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme::rock_highlight())
                                                    .child(status_line),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(
                                                bt_state.adapter.available
                                                    && !bt_state.adapter.powered
                                                    && !bt_state.adapter.soft_blocked,
                                                |el| {
                                                    el.child(
                                                        primary_btn("bt-power-on", "Turn on BT")
                                                            .on_click(cx.listener(|this, _, _, _| {
                                                                let bt = this.core.bluetooth.clone();
                                                                this.rt.spawn(async move {
                                                                    let _ = bt.set_powered(true).await;
                                                                });
                                                            })),
                                                    )
                                                },
                                            )
                                            .when(bound_dev.is_some() && bt_state.adapter.powered, |el| {
                                                el.child(if bt_connected {
                                                    quiet_btn("bt-disc", "Disconnect BT")
                                                        .on_click(cx.listener(move |this, _, _, _| {
                                                            let bt = this.core.bluetooth.clone();
                                                            this.rt.spawn(async move {
                                                                let _ = bt.disconnect_peer(peer_id).await;
                                                            });
                                                        }))
                                                        .into_any_element()
                                                } else {
                                                    primary_btn("bt-conn", "Connect BT")
                                                        .on_click(cx.listener(move |this, _, _, _| {
                                                            let bt = this.core.bluetooth.clone();
                                                            this.rt.spawn(async move {
                                                                let _ = bt.connect_peer(peer_id).await;
                                                            });
                                                        }))
                                                        .into_any_element()
                                                })
                                            })
                                            .when(bt_connected, |el| {
                                                el.child(
                                                    seg_btn(
                                                        "bt-hfp-route",
                                                        if hfp_active {
                                                            "Call audio: PC"
                                                        } else {
                                                            "Route call audio"
                                                        },
                                                        hfp_active,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        let bt = this.core.bluetooth.clone();
                                                        this.rt.spawn(async move {
                                                            let _ = bt
                                                                .set_call_audio_route(peer_id, !hfp_active)
                                                                .await;
                                                        });
                                                    })),
                                                )
                                                .child(
                                                    seg_btn(
                                                        "bt-mic-mute",
                                                        if mic_muted { "Mic muted" } else { "Mute mic" },
                                                        mic_muted,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        let bt = this.core.bluetooth.clone();
                                                        this.rt.spawn(async move {
                                                            let _ = bt.set_mic_muted(!mic_muted).await;
                                                        });
                                                    })),
                                                )
                                            }),
                                    ),
                            )
                            .when(bound_dev.is_none() && !paired_candidates.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(theme::rock())
                                                .child("Link paired device:"),
                                        )
                                        .children(paired_candidates.into_iter().map(|d| {
                                            let mac = d.address;
                                            quiet_btn(
                                                SharedString::from(format!(
                                                    "bt-bind-{:02x}{:02x}",
                                                    mac[4], mac[5]
                                                )),
                                                &d.name,
                                            )
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let bt = this.core.bluetooth.clone();
                                                this.rt.spawn(async move {
                                                    bt.bind_peer(peer_id, mac).await;
                                                });
                                            }))
                                        })),
                                )
                            })
                    })
                    // Flat list rows (Taskias style: 1px dividers, no outer box)
                    .child(
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(sessions.into_iter().map(|s| {
                                let id = s.id;
                                list_row(
                                    format!("Display {}", s.output.0),
                                    display_state_label(&s.state),
                                    Some(
                                        quiet_btn(
                                            SharedString::from(format!("ov-stop-{}", id.0)),
                                            "Stop",
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            let d = this.core.display.clone();
                                            this.rt.spawn(async move {
                                                let _ = d.stop_session(id).await;
                                            });
                                        }))
                                        .into_any_element(),
                                    ),
                                )
                            }))
                            .children(notifs.into_iter().take(12).map(|n| {
                                let icon_el = if !n.app_icon_png.is_empty() {
                                    let img_data = std::sync::Arc::new(gpui::Image::from_bytes(
                                        gpui::ImageFormat::Png,
                                        n.app_icon_png,
                                    ));
                                    Some(
                                        gpui::img(img_data)
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .flex_none()
                                            .into_any_element(),
                                    )
                                } else {
                                    None
                                };
                                div()
                                    .min_h(px(38.0))
                                    .px(px(6.0))
                                    .py(px(6.0))
                                    .border_b_1()
                                    .border_color(theme::border())
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .hover(|s| s.bg(theme::surface()))
                                    .children(icon_el)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme::splash())
                                                    .child(format!("{} — {}", n.app_name, n.title)),
                                            )
                                            .when(!n.body.is_empty(), |el| {
                                                let body = if n.body.chars().count() > 140 {
                                                    let truncated: String =
                                                        n.body.chars().take(140).collect();
                                                    format!("{truncated}…")
                                                } else {
                                                    n.body
                                                };
                                                el.child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(theme::rock_highlight())
                                                        .child(body),
                                                )
                                            }),
                                    )
                            })),
                    )
                    .into_any_element()
            }
            PeerTab::Display => {
                let dstate = self.core.display.state();
                let sessions: Vec<_> = dstate
                    .sessions
                    .into_iter()
                    .filter(|s| s.peer == peer_id)
                    .collect();
                let live_metrics = dstate.peer_metrics.get(&peer_id).cloned();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .when_some(live_metrics, |el, m| {
                        let kb = m.frame_size_bytes as f32 / 1024.0;
                        el.child(
                            div()
                                .px(px(12.0))
                                .py(px(8.0))
                                .bg(theme::surface())
                                .border_1()
                                .border_color(theme::green())
                                .flex()
                                .items_center()
                                .gap(px(20.0))
                                .font_family("IBM Plex Mono")
                                .text_size(px(12.0))
                                .child(
                                    div()
                                        .text_color(theme::green())
                                        .child(format!("{} fps", m.fps)),
                                )
                                .child(
                                    div()
                                        .text_color(theme::splash())
                                        .child(format!("{} ms/frame", m.avg_frame_ms)),
                                )
                                .child(
                                    div()
                                        .text_color(theme::rock_highlight())
                                        .child(format!("{kb:.1} KB/frame")),
                                ),
                        )
                    })
                    .child(self.render_virtual_display_builder(Some(peer_id), cx))
                    .when(!dstate.outputs.is_empty(), |el| {
                        el.child(section_subhead("Mirror existing output")).child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.0))
                                .children(dstate.outputs.iter().take(6).map(|out| {
                                    let out_id = out.id.clone();
                                    let label = format!("Mirror {} ({}×{})", out.name, out.width, out.height);
                                    quiet_btn(
                                        SharedString::from(format!("mir-{}", out.name)),
                                        &label,
                                    )
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        let d = this.core.display.clone();
                                        let output = out_id.clone();
                                        this.rt.spawn(async move {
                                            let _ = d
                                                .start_session(peer_id, DisplayMode::Mirror { output })
                                                .await;
                                        });
                                    }))
                                })),
                        )
                    })
                    .child(section_subhead("Active sessions"))
                    .child(if sessions.is_empty() {
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::rock())
                            .child("No active display sessions on this peer.")
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(sessions.into_iter().map(|s| {
                                let id = s.id;
                                list_row(
                                    s.output.0,
                                    if s.state == DisplaySessionState::Live {
                                        "live".into()
                                    } else {
                                        display_state_label(&s.state)
                                    },
                                    Some(
                                        quiet_btn(
                                            SharedString::from(format!("d-stop-{}", id.0)),
                                            "Stop",
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            let d = this.core.display.clone();
                                            this.rt.spawn(async move {
                                                let _ = d.stop_session(id).await;
                                            });
                                        }))
                                        .into_any_element(),
                                    ),
                                )
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            PeerTab::Files => {
                let transfers: Vec<_> = self
                    .core
                    .files
                    .state()
                    .transfers
                    .into_iter()
                    .filter(|t| t.peer == peer_id)
                    .collect();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div().flex().items_center().child(primary_btn("pf-send", "Send files…").on_click(cx.listener(
                            move |this, _, _, _| {
                                let f = this.core.files.clone();
                                this.rt.spawn(async move {
                                    if let Some(paths) = rfd::FileDialog::new().pick_files() {
                                        let _ = f.send_files(peer_id, paths).await;
                                    }
                                });
                            },
                        ))),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(transfers.into_iter().map(|t| {
                                list_row(
                                    t.file_name,
                                    if t.state == OperationState::Completed {
                                        "verified".into()
                                    } else {
                                        op_state_label(&t.state)
                                    },
                                    None,
                                )
                            })),
                    )
                    .into_any_element()
            }
            PeerTab::Messages => self.messages_panel.clone().into_any_element(),
            PeerTab::Camera => {
                let cam = self.core.camera.state();
                let is_source = cam.source_peer == Some(peer_id);
                let dev_label = cam
                    .loopback_device
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "Virtual webcam not ready".into());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .p(px(12.0))
                            .bg(theme::surface())
                            .border_1()
                            .border_color(if is_source {
                                theme::green()
                            } else {
                                theme::border()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme::splash())
                                            .child(format!(
                                                "{} fps · {} kbps · torch {}",
                                                cam.fps,
                                                cam.bitrate_kbps,
                                                if cam.torch { "on" } else { "off" }
                                            )),
                                    )
                                    .child(
                                        div()
                                            .font_family("IBM Plex Mono")
                                            .text_size(px(11.5))
                                            .text_color(theme::rock_highlight())
                                            .child(dev_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        seg_btn(
                                            "cam-torch-btn",
                                            if cam.torch { "Torch: On" } else { "Torch: Off" },
                                            cam.torch,
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            this.core.camera.set_torch(!cam.torch);
                                        })),
                                    )
                                    .child(
                                        primary_btn(
                                            "cam-src-btn",
                                            if is_source {
                                                "Stop webcam"
                                            } else {
                                                "Use as webcam"
                                            },
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            this.core.camera.set_source_peer(if is_source {
                                                None
                                            } else {
                                                Some(peer_id)
                                            });
                                        })),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
            PeerTab::Media => {
                let mstate = self.core.media.state();
                let track = mstate.remote_by_peer.get(&peer_id).cloned();
                let playing = track.as_ref().is_some_and(|t| t.playing);
                let artwork_img = track
                    .as_ref()
                    .filter(|t| !t.artwork_jpeg.is_empty())
                    .map(|t| {
                        let fmt = if t.artwork_jpeg.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
                            gpui::ImageFormat::Png
                        } else {
                            gpui::ImageFormat::Jpeg
                        };
                        std::sync::Arc::new(gpui::Image::from_bytes(fmt, t.artwork_jpeg.clone()))
                    });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .p(px(14.0))
                            .bg(theme::surface())
                            .border_1()
                            .border_color(if playing {
                                theme::green()
                            } else {
                                theme::border()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .when_some(artwork_img, |el, art| {
                                        use gpui::StyledImage;
                                        el.child(
                                            div()
                                                .w(px(64.0))
                                                .h(px(64.0))
                                                .flex_none()
                                                .overflow_hidden()
                                                .border_1()
                                                .border_color(theme::border())
                                                .bg(theme::ink())
                                                .child(
                                                    gpui::img(art)
                                                        .size_full()
                                                        .object_fit(gpui::ObjectFit::Cover),
                                                ),
                                        )
                                    })
                                    .child(match track {
                                        Some(t) => div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.0))
                                            .child(
                                                div()
                                                    .text_size(px(14.0))
                                                    .text_color(theme::splash())
                                                    .child(if t.title.is_empty() {
                                                        "Unknown title".to_string()
                                                    } else {
                                                        t.title
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme::rock_highlight())
                                                    .child(format!(
                                                        "{}{}{}",
                                                        t.artist,
                                                        if !t.album.is_empty() { " · " } else { "" },
                                                        t.album
                                                    )),
                                            )
                                            .into_any_element(),
                                        None => div()
                                            .text_size(px(13.0))
                                            .text_color(theme::rock_highlight())
                                            .child("No active media reported from this peer.")
                                            .into_any_element(),
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(quiet_btn("med-prev", "Prev").on_click(
                                        cx.listener(move |this, _, _, _| {
                                            let m = this.core.media.clone();
                                            this.rt.spawn(async move {
                                                let _ = m
                                                    .send_command(
                                                        peer_id,
                                                        anchor_sdk::v2::capabilities::media::MediaCommandKind::Previous,
                                                    )
                                                    .await;
                                            });
                                        }),
                                    ))
                                    .child(
                                        primary_btn(
                                            "med-toggle",
                                            if playing { "Pause" } else { "Play" },
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            let m = this.core.media.clone();
                                            let kind = if playing {
                                                anchor_sdk::v2::capabilities::media::MediaCommandKind::Pause
                                            } else {
                                                anchor_sdk::v2::capabilities::media::MediaCommandKind::Play
                                            };
                                            this.rt.spawn(async move {
                                                let _ = m.send_command(peer_id, kind).await;
                                            });
                                        })),
                                    )
                                    .child(quiet_btn("med-next", "Next").on_click(
                                        cx.listener(move |this, _, _, _| {
                                            let m = this.core.media.clone();
                                            this.rt.spawn(async move {
                                                let _ = m
                                                    .send_command(
                                                        peer_id,
                                                        anchor_sdk::v2::capabilities::media::MediaCommandKind::Next,
                                                    )
                                                    .await;
                                            });
                                        }),
                                    )),
                            ),
                    )
                    .into_any_element()
            }
            PeerTab::Commands => {
                let cstate = self.core.commands.state();
                let name_focused = self.active_input == ActiveInput::CmdName;
                let shell_focused = self.active_input == ActiveInput::CmdShell;
                let peer_executes_commands =
                    peer.device_kind != anchor_sdk::v2::DeviceKind::Phone as i32
                        && peer.has_capability(commands::CAPABILITY_NAME, commands::CAPABILITY_MAJOR);
                let peer_runs: Vec<_> = cstate
                    .runs
                    .into_iter()
                    .filter(|r| r.peer == peer_id)
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    // Create command form
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("cmd-name-input")
                                    .w(px(180.0))
                                    .h(px(30.0))
                                    .px(px(8.0))
                                    .bg(theme::surface())
                                    .border_1()
                                    .border_color(if name_focused {
                                        theme::sky()
                                    } else {
                                        theme::border()
                                    })
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .text_size(px(12.5))
                                    .text_color(if self.cmd_name_draft.is_empty() {
                                        theme::rock()
                                    } else {
                                        theme::splash()
                                    })
                                    .child(if self.cmd_name_draft.is_empty() {
                                        "Command name…".to_string()
                                    } else {
                                        self.cmd_name_draft.clone()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_input = ActiveInput::CmdName;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("cmd-shell-input")
                                    .flex_1()
                                    .h(px(30.0))
                                    .px(px(8.0))
                                    .bg(theme::surface())
                                    .border_1()
                                    .border_color(if shell_focused {
                                        theme::sky()
                                    } else {
                                        theme::border()
                                    })
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.0))
                                    .text_color(if self.cmd_shell_draft.is_empty() {
                                        theme::rock()
                                    } else {
                                        theme::splash()
                                    })
                                    .child(if self.cmd_shell_draft.is_empty() {
                                        "Shell command (e.g. systemctl suspend)…".to_string()
                                    } else {
                                        self.cmd_shell_draft.clone()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_input = ActiveInput::CmdShell;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                seg_btn(
                                    "cmd-detach-toggle",
                                    if self.cmd_detach_draft {
                                        "Detached (GUI)"
                                    } else {
                                        "Headless (capture)"
                                    },
                                    self.cmd_detach_draft,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cmd_detach_draft = !this.cmd_detach_draft;
                                    cx.notify();
                                })),
                            )
                            .child(primary_btn("cmd-add-btn", "Add command").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.submit_new_command(cx);
                                }),
                            )),
                    )
                    // Saved commands list
                    .child(if cstate.saved.is_empty() {
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::rock())
                            .child("No saved commands yet. Add one above to run it locally or on this peer.")
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(cstate.saved.into_iter().map(|cmd| {
                                let cmd_id_run = cmd.id.clone();
                                let cmd_id_del = cmd.id.clone();
                                let shell_local = cmd.command.clone();
                                let name_local = cmd.name.clone();
                                let subtitle = if cmd.detach {
                                    format!("{} · detached", cmd.command)
                                } else {
                                    cmd.command
                                };
                                list_row(
                                    cmd.name,
                                    subtitle,
                                    Some(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(peer_executes_commands, |el| {
                                                el.child(
                                                    primary_btn(
                                                        SharedString::from(format!(
                                                            "cmd-run-{}",
                                                            cmd.id
                                                        )),
                                                        "Run on peer",
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        let c = this.core.commands.clone();
                                                        let sys = this.core.system.clone();
                                                        let id = cmd_id_run.clone();
                                                        this.rt.spawn(async move {
                                                            match c.run_remote(peer_id, &id).await {
                                                                Ok(op) => sys.push_log(format!(
                                                                    "dispatched remote command '{id}' (op={})",
                                                                    op.0
                                                                )),
                                                                Err(err) => sys.push_log(format!(
                                                                    "remote command '{id}' failed: {err}"
                                                                )),
                                                            }
                                                        });
                                                    })),
                                                )
                                            })
                                            .child(
                                                quiet_btn(
                                                    SharedString::from(format!("cmd-loc-{}", cmd.id)),
                                                    "Run local",
                                                )
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    let sys = this.core.system.clone();
                                                    let sh = shell_local.clone();
                                                    let nm = name_local.clone();
                                                    this.rt.spawn(async move {
                                                        let out = tokio::task::spawn_blocking(move || {
                                                            std::process::Command::new("sh")
                                                                .args(["-c", &sh])
                                                                .output()
                                                        })
                                                        .await;
                                                        match out {
                                                            Ok(Ok(o)) => {
                                                                let stdout = String::from_utf8_lossy(&o.stdout)
                                                                    .trim()
                                                                    .to_string();
                                                                sys.push_log(format!(
                                                                    "local cmd '{nm}' exited {}: {}",
                                                                    o.status.code().unwrap_or(-1),
                                                                    if stdout.is_empty() { "(no output)" } else { &stdout }
                                                                ));
                                                            }
                                                            _ => sys.push_log(format!(
                                                                "local cmd '{nm}' failed to launch"
                                                            )),
                                                        }
                                                    });
                                                })),
                                            )
                                            .child(
                                                quiet_btn(
                                                    SharedString::from(format!("cmd-del-{}", cmd.id)),
                                                    "Delete",
                                                )
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    let c = this.core.commands.clone();
                                                    let id = cmd_id_del.clone();
                                                    this.rt.spawn(async move {
                                                        c.delete(id).await;
                                                    });
                                                })),
                                            )
                                            .into_any_element(),
                                    ),
                                )
                            }))
                            .into_any_element()
                    })
                    // Recent runs on this peer
                    .when(!peer_runs.is_empty(), |el| {
                        el.child(section_subhead("Recent runs")).child(
                            div()
                                .border_t_1()
                                .border_color(theme::border())
                                .flex()
                                .flex_col()
                                .children(peer_runs.into_iter().rev().take(10).map(|run| {
                                    list_row(
                                        run.command_id,
                                        op_state_label(&run.state),
                                        None,
                                    )
                                })),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn render_global_workspace(
        &self,
        view: GlobalView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let body: gpui::AnyElement = match view {
            GlobalView::Devices => {
                let all_peers = self.core.peers.peers();
                let paired: Vec<_> = all_peers
                    .iter()
                    .filter(|p| p.trust == TrustState::Trusted)
                    .cloned()
                    .collect();
                let nearby: Vec<_> = all_peers
                    .into_iter()
                    .filter(|p| p.trust == TrustState::Untrusted)
                    .collect();
                if paired.is_empty() && nearby.is_empty() {
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::rock())
                        .child("No paired devices yet. Open Anchor on your phone to connect.")
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(16.0))
                        .when(!paired.is_empty(), |el| {
                            el.child(section_subhead("Paired devices")).child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .children(paired.into_iter().map(|peer| {
                                        let id = peer.id;
                                        let connected = matches!(
                                            peer.connection,
                                            PeerConnectionState::Connected { .. }
                                        );
                                        let battery_suffix = self
                                            .core
                                            .display
                                            .state()
                                            .peer_displays
                                            .get(&id)
                                            .filter(|d| d.battery_percent > 0)
                                            .map(|d| {
                                                if d.charging {
                                                    format!(" · {}% charging", d.battery_percent)
                                                } else {
                                                    format!(" · {}%", d.battery_percent)
                                                }
                                            })
                                            .unwrap_or_default();
                                        let meta = if connected {
                                            if peer.active_links.is_empty() {
                                                format!("Connected{battery_suffix}")
                                            } else {
                                                let links = peer
                                                    .active_links
                                                    .iter()
                                                    .map(link_label)
                                                    .collect::<Vec<_>>()
                                                    .join(" + ");
                                                format!("Connected · {links}{battery_suffix}")
                                            }
                                        } else if matches!(
                                            peer.connection,
                                            PeerConnectionState::Connecting
                                        ) {
                                            "Connecting…".to_string()
                                        } else {
                                            "Offline".to_string()
                                        };
                                        let name = if peer.display_name.is_empty() {
                                            format!("Device {:02x}{:02x}", id.0[0], id.0[1])
                                        } else {
                                            peer.display_name.clone()
                                        };
                                        let peer_for_open = peer.clone();
                                        div()
                                            .px(px(14.0))
                                            .py(px(12.0))
                                            .when(connected, |el| {
                                                el.border_2().border_color(theme::green())
                                            })
                                            .when(!connected, |el| {
                                                el.border_1().border_color(theme::border())
                                            })
                                            .bg(theme::surface())
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.5))
                                                            .text_color(theme::splash())
                                                            .child(name),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(theme::rock_highlight())
                                                            .child(meta),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        quiet_btn(
                                                            SharedString::from(format!(
                                                                "dev-open-{:02x}{:02x}",
                                                                id.0[0], id.0[1]
                                                            )),
                                                            "Open",
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.select_peer(&peer_for_open, cx);
                                                            },
                                                        )),
                                                    )
                                                    .when(!connected, |el| {
                                                        el.child(
                                                            primary_btn(
                                                                SharedString::from(format!(
                                                                    "dev-conn-{:02x}{:02x}",
                                                                    id.0[0], id.0[1]
                                                                )),
                                                                "Connect",
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, _| {
                                                                    let p = this.core.peers.clone();
                                                                    this.rt.spawn(async move {
                                                                        let _ = p.connect(id).await;
                                                                    });
                                                                },
                                                            )),
                                                        )
                                                    })
                                                    .when(connected, |el| {
                                                        el.child(
                                                            quiet_btn(
                                                                SharedString::from(format!(
                                                                    "dev-disc-{:02x}{:02x}",
                                                                    id.0[0], id.0[1]
                                                                )),
                                                                "Disconnect",
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, _| {
                                                                    let p = this.core.peers.clone();
                                                                    this.rt.spawn(async move {
                                                                        let _ =
                                                                            p.disconnect(id).await;
                                                                    });
                                                                },
                                                            )),
                                                        )
                                                    })
                                                    .child(
                                                        quiet_btn(
                                                            SharedString::from(format!(
                                                                "dev-unpair-{:02x}{:02x}",
                                                                id.0[0], id.0[1]
                                                            )),
                                                            "Unpair",
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, _| {
                                                                let p = this.core.peers.clone();
                                                                this.rt.spawn(async move {
                                                                    let _ = p.unpair(id).await;
                                                                });
                                                            },
                                                        )),
                                                    ),
                                            )
                                    })),
                            )
                        })
                        .when(!nearby.is_empty(), |el| {
                            el.child(section_subhead("Nearby (unpaired)")).child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .children(nearby.into_iter().map(|peer| {
                                        let id = peer.id;
                                        let name = if peer.display_name.is_empty() {
                                            format!("Device {:02x}{:02x}", id.0[0], id.0[1])
                                        } else {
                                            peer.display_name.clone()
                                        };
                                        div()
                                            .px(px(14.0))
                                            .py(px(10.0))
                                            .border_1()
                                            .border_color(theme::border())
                                            .bg(theme::ink())
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme::rock_highlight())
                                                            .child(name),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family("IBM Plex Mono")
                                                            .text_size(px(11.0))
                                                            .text_color(theme::rock())
                                                            .child(format!(
                                                                "Unpaired · {:02x}{:02x}{:02x}{:02x}…",
                                                                id.0[0], id.0[1], id.0[2], id.0[3]
                                                            )),
                                                    ),
                                            )
                                    })),
                            )
                        })
                        .into_any_element()
                }
            }
            GlobalView::DisplayTopology => {
                let dstate = self.core.display.state();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    // Full original Virtual Display builder (Match device / Custom, Portrait / Landscape, 0.25x / 0.5x / Native / 2x, DPI scale)
                    .child(section_subhead("Create virtual display"))
                    .child(self.render_virtual_display_builder(None, cx))
                    // Detected & Virtual Outputs
                    .child(section_subhead("Outputs"))
                    .child(
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(dstate.outputs.into_iter().map(|o| {
                                let id = o.id.clone();
                                let meta = format!(
                                    "{}×{} @ {} Hz{}",
                                    o.width,
                                    o.height,
                                    o.refresh_mhz / 1000,
                                    if o.is_virtual { " · Created by Anchor" } else { "" }
                                );
                                list_row(
                                    o.name,
                                    meta,
                                    if o.is_virtual {
                                        Some(
                                            quiet_btn(
                                                SharedString::from(format!("g-unplug-{}", id.0)),
                                                "Destroy",
                                            )
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let d = this.core.display.clone();
                                                let oid = id.clone();
                                                this.rt.spawn(async move {
                                                    let _ = d.remove_virtual_output(oid).await;
                                                });
                                            }))
                                            .into_any_element(),
                                        )
                                    } else {
                                        None
                                    },
                                )
                            })),
                    )
                    // Active streaming sessions
                    .child(section_subhead("Active Sessions"))
                    .child(if dstate.sessions.is_empty() {
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::rock())
                            .child("No active display sessions. Select a peer on the left to extend or mirror.")
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(dstate.sessions.into_iter().map(|s| {
                                let id = s.id;
                                list_row(
                                    s.output.0,
                                    display_state_label(&s.state),
                                    Some(
                                        quiet_btn(
                                            SharedString::from(format!("g-stop-{}", id.0)),
                                            "Stop",
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            let d = this.core.display.clone();
                                            this.rt.spawn(async move {
                                                let _ = d.stop_session(id).await;
                                            });
                                        }))
                                        .into_any_element(),
                                    ),
                                )
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            GlobalView::Clipboard => {
                let history = self.core.clipboard.state().history;
                let peers = self.core.peers.peers();
                let targets: Vec<PeerId> = self.clipboard_targets.iter().copied().collect();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    // Multi-device target bar
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock())
                                            .child("Send to:"),
                                    )
                                    .children(peers.iter().map(|p| {
                                        let id = p.id;
                                        let active = self.clipboard_targets.contains(&id);
                                        seg_btn(
                                            SharedString::from(format!("ctgt-{:02x}", id.0[0])),
                                            &p.display_name,
                                            active,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !this.clipboard_targets.remove(&id) {
                                                this.clipboard_targets.insert(id);
                                            }
                                            cx.notify();
                                        }))
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child({
                                        let auto = crate::platform::clipboard::is_auto_send_enabled();
                                        seg_btn(
                                            "g-clip-auto",
                                            if auto { "Auto-send: On" } else { "Auto-send: Off" },
                                            auto,
                                        )
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            crate::platform::clipboard::set_auto_send_enabled(!auto);
                                            cx.notify();
                                        }))
                                    })
                                    .child(
                                        primary_btn("g-clip-send-local", "Send desktop clipboard")
                                            .on_click(cx.listener({
                                                let targets = targets.clone();
                                                move |this, _, _, _| {
                                                    let tgts = if targets.is_empty() {
                                                        this.core
                                                            .peers
                                                            .peers()
                                                            .into_iter()
                                                            .filter(|p| {
                                                                matches!(
                                                                    p.connection,
                                                                    PeerConnectionState::Connected { .. }
                                                                )
                                                            })
                                                            .map(|p| p.id)
                                                            .collect()
                                                    } else {
                                                        targets.clone()
                                                    };
                                                    if tgts.is_empty() {
                                                        return;
                                                    }
                                                    let c = this.core.clipboard.clone();
                                                    this.rt.spawn(async move {
                                                        if let Some(text) =
                                                            crate::platform::clipboard::get_local_clipboard()
                                                        {
                                                            let _ = c.send_text(text, &tgts).await;
                                                        }
                                                    });
                                                }
                                            })),
                                    )
                                    .child(quiet_btn("g-clip-clear", "Clear history").on_click(
                                        cx.listener(|this, _, _, _| {
                                            let c = this.core.clipboard.clone();
                                            this.rt.spawn(async move { c.clear_history().await });
                                        }),
                                    )),
                            ),
                    )
                    .child(if history.is_empty() {
                        div()
                            .text_size(px(13.0))
                            .text_color(theme::rock())
                            .child("Clipboard history is empty.")
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(history.into_iter().enumerate().map(|(idx, item)| {
                                let origin = match item.source {
                                    Some(src) => peers
                                        .iter()
                                        .find(|p| p.id == src)
                                        .map(|p| format!("from {}", p.display_name))
                                        .unwrap_or_else(|| "from peer".into()),
                                    None => "local".into(),
                                };
                                let text_to_send = item.text.clone();
                                let send_targets = targets.clone();
                                let send_label = if send_targets.is_empty() {
                                    "Pick target above"
                                } else {
                                    "Send"
                                };
                                let text_to_copy = item.text.clone();
                                list_row(
                                    item.text,
                                    origin,
                                    Some(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                quiet_btn(
                                                    SharedString::from(format!("ccopy-{idx}")),
                                                    "Copy",
                                                )
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    let t = text_to_copy.clone();
                                                    this.rt.spawn(async move {
                                                        let _ =
                                                            crate::platform::clipboard::set_local_clipboard(&t);
                                                    });
                                                })),
                                            )
                                            .child(
                                                quiet_btn(
                                                    SharedString::from(format!("csend-{idx}")),
                                                    send_label,
                                                )
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    if send_targets.is_empty() {
                                                        return;
                                                    }
                                                    let c = this.core.clipboard.clone();
                                                    let t = text_to_send.clone();
                                                    let tgts = send_targets.clone();
                                                    this.rt.spawn(async move {
                                                        let _ = c.send_text(t, &tgts).await;
                                                    });
                                                })),
                                            )
                                            .into_any_element(),
                                    ),
                                )
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            GlobalView::Transfers => {
                let f = self.core.files.state();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme::rock_highlight())
                            .child(format!("Folder: {}", f.shared_folder.display())),
                    )
                    .child(if f.transfers.is_empty() {
                        div()
                            .text_size(px(13.0))
                            .text_color(theme::rock())
                            .child("No file transfers yet.")
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(f.transfers.into_iter().map(|t| {
                                list_row(t.file_name, op_state_label(&t.state), None)
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            GlobalView::Themes => self.themes_panel.clone().into_any_element(),
            GlobalView::Settings => {
                let sys = self.core.system.state();
                let s = &sys.settings;
                let files = self.core.files.state();
                let cam = self.core.camera.state();
                let local_id = self.core.peers.local_id();
                let id_short = format!(
                    "{:02x}{:02x}{:02x}{:02x}:{:02x}{:02x}{:02x}{:02x}…",
                    local_id.0[0],
                    local_id.0[1],
                    local_id.0[2],
                    local_id.0[3],
                    local_id.0[4],
                    local_id.0[5],
                    local_id.0[6],
                    local_id.0[7],
                );

                div()
                    .flex()
                    .flex_col()
                    .gap(px(18.0))
                    // 1. Network & Discovery
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(section_subhead("Network & Discovery"))
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(theme::border())
                                    .flex()
                                    .flex_col()
                                    .child(list_row(
                                        "Node identity".into(),
                                        id_short,
                                        None,
                                    ))
                                    .child(list_row(
                                        "Listen endpoint".into(),
                                        self.core.peers.local_addr().to_string(),
                                        None,
                                    ))
                                    .child(list_row(
                                        "Preferred connection link".into(),
                                        "when a peer is reachable over both USB and Wi-Fi".into(),
                                        Some(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .child(
                                                    seg_btn(
                                                        "lp-usb",
                                                        "USB first",
                                                        s.link_priority == LinkPriorityPolicy::UsbFirst,
                                                    )
                                                    .on_click(cx.listener(|this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.link_priority =
                                                                LinkPriorityPolicy::UsbFirst;
                                                        });
                                                    })),
                                                )
                                                .child(
                                                    seg_btn(
                                                        "lp-wifi",
                                                        "Wi-Fi first",
                                                        s.link_priority == LinkPriorityPolicy::WifiFirst,
                                                    )
                                                    .on_click(cx.listener(|this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.link_priority =
                                                                LinkPriorityPolicy::WifiFirst;
                                                        });
                                                    })),
                                                )
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "LAN discovery".into(),
                                        "Find devices on local Wi-Fi".into(),
                                        Some(
                                            seg_btn("set-mdns", if s.mdns_discovery { "On" } else { "Off" }, s.mdns_discovery)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    this.core.system.update_settings(|st| {
                                                        st.mdns_discovery = !st.mdns_discovery;
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "USB link discovery".into(),
                                        "Find devices over USB tethering".into(),
                                        Some(
                                            seg_btn("set-usb", if s.usb_probe_discovery { "On" } else { "Off" }, s.usb_probe_discovery)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    this.core.system.update_settings(|st| {
                                                        st.usb_probe_discovery = !st.usb_probe_discovery;
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    )),
                            ),
                    )
                    // 2. Display & Encoding
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(section_subhead("Display & Encoding"))
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(theme::border())
                                    .flex()
                                    .flex_col()
                                    .child(list_row(
                                        "Compositor".into(),
                                        format!(
                                            "{} · virtual displays: {}",
                                            sys.env.compositor,
                                            if sys.env.virtual_displays { "supported" } else { "unavailable" }
                                        ),
                                        None,
                                    ))
                                    .child(list_row(
                                        "Target FPS".into(),
                                        String::new(),
                                        Some(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .children([30u32, 60, 120].into_iter().map(|fps| {
                                                    seg_btn(
                                                        SharedString::from(format!("fps-{fps}")),
                                                        &format!("{fps}"),
                                                        s.encode_fps == fps,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.encode_fps = fps;
                                                        });
                                                    }))
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Bitrate".into(),
                                        "Mbps".into(),
                                        Some(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .children([10u32, 20, 30].into_iter().map(|mbps| {
                                                    seg_btn(
                                                        SharedString::from(format!("br-{mbps}")),
                                                        &format!("{mbps}M"),
                                                        s.encode_bitrate_mbps == mbps,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.encode_bitrate_mbps = mbps;
                                                        });
                                                    }))
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Rate control".into(),
                                        String::new(),
                                        Some(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .children(["VBR", "CBR"].into_iter().map(|rc| {
                                                    seg_btn(
                                                        SharedString::from(format!("rc-{rc}")),
                                                        rc,
                                                        s.rate_control == rc,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.rate_control = rc.into();
                                                        });
                                                    }))
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Split-GPU VPP".into(),
                                        "color convert on capture GPU, encode on iGPU".into(),
                                        Some(
                                            seg_btn("set-split", if s.split_gpu_vpp { "Auto" } else { "Off" }, s.split_gpu_vpp)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    this.core.system.update_settings(|st| {
                                                        st.split_gpu_vpp = !st.split_gpu_vpp;
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    )),
                            ),
                    )
                    // 3. Camera & Files
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(section_subhead("Camera & Files"))
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(theme::border())
                                    .flex()
                                    .flex_col()
                                    .child(list_row(
                                        "Auto-create virtual webcam".into(),
                                        "/dev/video42".into(),
                                        Some(
                                            seg_btn("set-cam-auto", if s.camera_auto_load { "On" } else { "Off" }, s.camera_auto_load)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    this.core.system.update_settings(|st| {
                                                        st.camera_auto_load = !st.camera_auto_load;
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Camera stream".into(),
                                        format!("{} fps · {} kbps", cam.fps, cam.bitrate_kbps),
                                        Some(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .children([(30u32, 2000u32), (30, 6000), (60, 6000)].into_iter().map(|(fps, br)| {
                                                    seg_btn(
                                                        SharedString::from(format!("cam-{fps}-{br}")),
                                                        &format!("{fps}p/{}M", br / 1000),
                                                        cam.fps == fps && cam.bitrate_kbps == br,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.camera.set_stream_params(fps, br);
                                                    }))
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Shared folder".into(),
                                        files.shared_folder.display().to_string(),
                                        Some(
                                            quiet_btn("set-folder", "Choose…")
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    let f = this.core.files.clone();
                                                    this.rt.spawn(async move {
                                                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                                            f.set_shared_folder(dir).await;
                                                        }
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    )),
                            ),
                    )
                    .into_any_element()
            }
            GlobalView::System => {
                let sys = self.core.system.state();
                let query = self.log_search.trim().to_lowercase();
                let total_logs = sys.logs.len();
                let filtered: Vec<String> = sys
                    .logs
                    .iter()
                    .rev()
                    .filter(|line| query.is_empty() || line.to_lowercase().contains(&query))
                    .take(80)
                    .cloned()
                    .collect();
                let search_focused = self.active_input == ActiveInput::LogSearch;

                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("log-search-box")
                                    .flex_1()
                                    .h(px(30.0))
                                    .px(px(10.0))
                                    .bg(theme::surface())
                                    .border_1()
                                    .border_color(if search_focused {
                                        theme::sky()
                                    } else {
                                        theme::border()
                                    })
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.0))
                                    .text_color(if self.log_search.is_empty() {
                                        theme::rock()
                                    } else {
                                        theme::splash()
                                    })
                                    .child(if self.log_search.is_empty() {
                                        "Filter logs… (type to search, Esc to clear)".to_string()
                                    } else {
                                        self.log_search.clone()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_input = ActiveInput::LogSearch;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme::rock_highlight())
                                    .child(if query.is_empty() {
                                        format!("{total_logs} entries")
                                    } else {
                                        format!("{} / {total_logs} matching", filtered.len())
                                    }),
                            )
                            .when(!self.log_search.is_empty(), |el| {
                                el.child(quiet_btn("clear-log-filter", "Clear filter").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.log_search.clear();
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(quiet_btn("clear-logs", "Clear logs").on_click(cx.listener(
                                |this, _, _, _| {
                                    this.core.system.clear_logs();
                                },
                            ))),
                    )
                    .child(if filtered.is_empty() {
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::rock())
                            .child(if query.is_empty() {
                                "Waiting for events…".to_string()
                            } else {
                                format!("No logs matching \"{}\".", self.log_search)
                            })
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(filtered.into_iter().map(|line| {
                                div()
                                    .py(px(5.0))
                                    .px(px(6.0))
                                    .border_b_1()
                                    .border_color(theme::border())
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(11.5))
                                    .text_color(theme::rock_highlight())
                                    .child(line)
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
        };

        div()
            .flex_1()
            .h_full()
            .min_h_0()
            .px(px(28.0))
            .py(px(18.0))
            .bg(theme::ink())
            .flex()
            .flex_col()
            .children(self.render_pairing_banner(cx))
            .child(
                div()
                    .pb(px(12.0))
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.0))
                    .text_color(theme::splash())
                    .child(view.label()),
            )
            .child(
                div()
                    .id("global-workspace-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }

    fn render_command_palette(
        &self,
        peers: &[PeerSnapshot],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = self.palette_items(peers);
        let selected = self.palette_index.min(items.len().saturating_sub(1));

        div()
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x07090dcc))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(64.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.palette_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("palette-modal")
                    .w(px(460.0))
                    .max_h(px(360.0))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::surface())
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(12.0))
                            .py(px(9.0))
                            .border_b_1()
                            .border_color(theme::border())
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.5))
                            .child(if self.palette_query.is_empty() {
                                div()
                                    .text_color(theme::rock())
                                    .child("Type to filter peers, views, or actions…")
                            } else {
                                div()
                                    .text_color(theme::splash())
                                    .child(self.palette_query.clone())
                            })
                            .child(div().text_size(px(11.0)).text_color(theme::rock()).child("esc")),
                    )
                    .child(
                        div()
                            .py(px(4.0))
                            .flex()
                            .flex_col()
                            .children(items.into_iter().enumerate().map(|(idx, item)| {
                                let is_sel = idx == selected;
                                let action = item.action.clone();
                                div()
                                    .id(SharedString::from(format!("pal-{idx}")))
                                    .px(px(12.0))
                                    .py(px(7.0))
                                    .bg(if is_sel {
                                        theme::water_mid()
                                    } else {
                                        theme::surface()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::water_deep()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let peers = this.core.peers.peers();
                                        this.run_palette_action(action.clone(), &peers, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(icons::icon_el(
                                                item.icon,
                                                14.0,
                                                if is_sel {
                                                    theme::sky()
                                                } else {
                                                    theme::rock_highlight()
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme::splash())
                                                    .child(item.label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme::rock())
                                            .child(item.hint),
                                    )
                            })),
                    ),
            )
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
                el.child(self.render_command_palette(&peers, cx))
            })
    }
}

// ── Quiet, flat primitives (Taskias grammar, Anchor colors) ─────────────────

fn list_row(
    title: String,
    meta: String,
    action: Option<gpui::AnyElement>,
) -> gpui::Div {
    div()
        .min_h(px(38.0))
        .px(px(6.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(theme::border())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .hover(|s| s.bg(theme::surface()))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::splash())
                        .child(title),
                )
                .when(!meta.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme::rock_highlight())
                            .child(meta),
                    )
                }),
        )
        .children(action)
}

fn primary_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(10.0))
        .py(px(5.0))
        .bg(theme::sky())
        .text_size(px(12.5))
        .text_color(theme::ink())
        .cursor_pointer()
        .hover(|s| s.bg(theme::sky_hover()))
        .child(label.to_string())
}

fn quiet_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(8.0))
        .py(px(5.0))
        .text_size(px(12.5))
        .text_color(theme::splash_ring())
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
        .child(label.to_string())
}

fn section_subhead(label: &str) -> gpui::Div {
    div()
        .pb(px(6.0))
        .text_size(px(11.5))
        .text_color(theme::rock())
        .child(label.to_string())
}

fn seg_btn(
    id: impl Into<gpui::ElementId>,
    label: &str,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(8.0))
        .py(px(3.0))
        .border_1()
        .border_color(if active { theme::sky() } else { theme::border() })
        .bg(if active {
            theme::water_mid()
        } else {
            theme::ink()
        })
        .text_size(px(11.5))
        .text_color(if active {
            theme::splash()
        } else {
            theme::rock_highlight()
        })
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
        .child(label.to_string())
}

fn connection_label(state: &PeerConnectionState) -> &'static str {
    match state {
        PeerConnectionState::Connected { .. } => "Connected",
        PeerConnectionState::Connecting => "Connecting…",
        PeerConnectionState::Offline | PeerConnectionState::Disconnected => "Offline",
    }
}

fn display_state_label(state: &DisplaySessionState) -> String {
    match state {
        DisplaySessionState::Starting => "Starting…".into(),
        DisplaySessionState::Live => "Live".into(),
        DisplaySessionState::Disconnected => "Disconnected".into(),
        DisplaySessionState::Error(e) => format!("Error: {e}"),
    }
}

fn op_state_label(state: &OperationState) -> String {
    match state {
        OperationState::Queued => "Queued".into(),
        OperationState::Sent => "Sending…".into(),
        OperationState::Accepted => "Running…".into(),
        OperationState::Completed => "Done".into(),
        OperationState::OutcomeUnknown => "Disconnected (status unknown)".into(),
        OperationState::Failed { reason } => format!("Failed: {reason}"),
    }
}

fn link_label(kind: &LinkKind) -> &'static str {
    match kind {
        LinkKind::UsbTether => "usb",
        LinkKind::LanWifi => "wifi",
        LinkKind::Overlay => "overlay",
        LinkKind::Manual => "manual",
        LinkKind::Bluetooth => "bt",
    }
}
