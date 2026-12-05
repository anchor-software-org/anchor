pub mod theme;

use std::collections::HashSet;

use anchor_core::{
    AnchorCore, DisplayMode, DisplaySessionState, LinkPriorityPolicy, OperationState,
};
use anchor_sdk::{
    IncomingPairingInfo, LinkKind, PeerConnectionState, PeerEvent, PeerId, PeerSnapshot,
    TrustState, camera, commands, files, media, screen, sms,
};
use gpui::{
    Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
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
    Settings,
    System,
}

impl GlobalView {
    const ALL: &'static [GlobalView] = &[
        GlobalView::Devices,
        GlobalView::DisplayTopology,
        GlobalView::Clipboard,
        GlobalView::Transfers,
        GlobalView::Settings,
        GlobalView::System,
    ];

    fn label(self) -> &'static str {
        match self {
            GlobalView::Devices => "Devices",
            GlobalView::DisplayTopology => "Displays",
            GlobalView::Clipboard => "Clipboard",
            GlobalView::Transfers => "Transfers",
            GlobalView::Settings => "Settings",
            GlobalView::System => "Logs",
        }
    }
}

#[derive(Clone)]
struct PaletteItem {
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

/// Anchor v2 GPUI root view:
/// - Taskias UI grammar: flat lists with 1px row dividers, no outlines on sub-boxes,
///   no unnecessary bolding, quiet borderless secondary actions, 3px radii, 36px topbar.
/// - Anchor's original color palette (`#0f1117`, `#4a90e8`, `#0f2240`, `#2a2f36`, `#f0f6ff`).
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
        cx.notify();
    }

    fn palette_items(&self, peers: &[PeerSnapshot]) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        for p in peers {
            items.push(PaletteItem {
                label: p.display_name.clone(),
                hint: format!("{:?}", p.connection),
                action: PaletteAction::SelectPeer(p.id),
            });
        }
        for view in GlobalView::ALL {
            items.push(PaletteItem {
                label: view.label().into(),
                hint: "view".into(),
                action: PaletteAction::OpenGlobal(*view),
            });
        }
        items.push(PaletteItem {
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

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
            && key.eq_ignore_ascii_case("k")
        {
            self.palette_open = !self.palette_open;
            self.palette_index = 0;
            self.palette_query.clear();
            cx.notify();
            return;
        }
        if !self.palette_open {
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.5))
                            .text_color(theme::splash())
                            .child("Anchor"),
                    )
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .children(GlobalView::ALL.iter().copied().map(|view| {
                                let active = self.route == Route::Global(view);
                                div()
                                    .id(SharedString::from(format!("top-{}", view.label())))
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .border_b_2()
                                    .border_color(if active { theme::sky() } else { theme::ink() })
                                    .text_size(px(12.5))
                                    .text_color(if active {
                                        theme::splash()
                                    } else {
                                        theme::rock_highlight()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(theme::splash()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.route = Route::Global(view);
                                        cx.notify();
                                    }))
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
            .child(if peers.is_empty() {
                div()
                    .px(px(14.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme::rock())
                    .child("None connected")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(peers.iter().cloned().map(|peer| {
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
                                        format!("{:?}", peer.connection)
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
                        div()
                            .id(SharedString::from(format!("ptab-{}", t.label())))
                            .pb(px(8.0))
                            .border_b_2()
                            .border_color(if active { theme::sky() } else { theme::ink() })
                            .text_size(px(12.5))
                            .text_color(if active {
                                theme::splash()
                            } else {
                                theme::rock_highlight()
                            })
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme::splash()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.route = Route::Peer {
                                    id: peer_id,
                                    tab: t,
                                };
                                cx.notify();
                            }))
                            .child(t.label())
                    })),
            )
            .child(self.render_peer_tab_body(peer, tab, cx))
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
                                    format!("{:?}", s.state),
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
                let sessions: Vec<_> = self
                    .core
                    .display
                    .state()
                    .sessions
                    .into_iter()
                    .filter(|s| s.peer == peer_id)
                    .collect();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(primary_btn("ext-1080", "Extend 1920×1080").on_click(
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
                            ))
                            .child(quiet_btn("ext-ipad", "Extend 2360×1640").on_click(
                                cx.listener(move |this, _, _, _| {
                                    let d = this.core.display.clone();
                                    this.rt.spawn(async move {
                                        let _ = d
                                            .start_session(
                                                peer_id,
                                                DisplayMode::Extend {
                                                    width: 2360,
                                                    height: 1640,
                                                    refresh_mhz: Some(60_000),
                                                },
                                            )
                                            .await;
                                    });
                                }),
                            )),
                    )
                    .child(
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
                                        format!("{:?}", s.state)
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
                            })),
                    )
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
                                        format!("{:?}", t.state)
                                    },
                                    None,
                                )
                            })),
                    )
                    .into_any_element()
            }
            PeerTab::Messages => {
                let pending = self
                    .core
                    .sms
                    .state()
                    .pending
                    .into_iter()
                    .filter(|m| m.peer == peer_id)
                    .count();
                div()
                    .text_size(px(13.0))
                    .text_color(theme::rock_highlight())
                    .child(format!("{pending} tracked SMS operations."))
                    .into_any_element()
            }
            PeerTab::Camera => {
                let cam = self.core.camera.state();
                div()
                    .text_size(px(13.0))
                    .text_color(theme::rock_highlight())
                    .child(format!("{} fps · {} kbps", cam.fps, cam.bitrate_kbps))
                    .into_any_element()
            }
            PeerTab::Media => div()
                .text_size(px(13.0))
                .text_color(theme::rock_highlight())
                .child("No active media session on this peer.")
                .into_any_element(),
            PeerTab::Commands => div()
                .text_size(px(13.0))
                .text_color(theme::rock_highlight())
                .child("No saved commands yet.")
                .into_any_element(),
        }
    }

    fn render_global_workspace(
        &self,
        view: GlobalView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let body: gpui::AnyElement = match view {
            GlobalView::Devices => {
                let peers = self.core.peers.peers();
                if peers.is_empty() {
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::rock())
                        .child("No paired or discovered peers yet. Listening on UDP 5027.")
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .children(peers.into_iter().map(|peer| {
                            let id = peer.id;
                            let connected =
                                matches!(peer.connection, PeerConnectionState::Connected { .. });
                            let caps_count: usize = peer
                                .endpoints
                                .iter()
                                .map(|e| e.capabilities.len())
                                .sum();
                            let meta = if peer.active_links.is_empty() {
                                format!("{:?} · {:?} · {caps_count} caps", peer.trust, peer.connection)
                            } else {
                                let links = peer
                                    .active_links
                                    .iter()
                                    .map(link_label)
                                    .collect::<Vec<_>>()
                                    .join(" + ");
                                format!("{links} · {caps_count} caps")
                            };
                            let peer_for_open = peer.clone();
                            div()
                                .px(px(14.0))
                                .py(px(12.0))
                                .when(connected, |el| el.border_2().border_color(theme::green()))
                                .when(!connected, |el| el.border_1().border_color(theme::border()))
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
                                                .child(peer.display_name.clone()),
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
                                                SharedString::from(format!("dev-open-{:02x}", id.0[0])),
                                                "Open",
                                            )
                                            .on_click(cx.listener(
                                                move |this, _, _, cx| {
                                                    this.select_peer(&peer_for_open, cx);
                                                },
                                            )),
                                        )
                                        .when(
                                            peer.trust == TrustState::Trusted && !connected,
                                            |el| {
                                                el.child(
                                                    primary_btn(
                                                        SharedString::from(format!(
                                                            "dev-conn-{:02x}",
                                                            id.0[0]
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
                                            },
                                        )
                                        .when(connected, |el| {
                                            el.child(
                                                quiet_btn(
                                                    SharedString::from(format!(
                                                        "dev-disc-{:02x}",
                                                        id.0[0]
                                                    )),
                                                    "Disconnect",
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, _, _| {
                                                        let p = this.core.peers.clone();
                                                        this.rt.spawn(async move {
                                                            let _ = p.disconnect(id).await;
                                                        });
                                                    },
                                                )),
                                            )
                                        })
                                        .child(
                                            quiet_btn(
                                                SharedString::from(format!(
                                                    "dev-unpair-{:02x}",
                                                    id.0[0]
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
                        }))
                        .into_any_element()
                }
            }
            GlobalView::DisplayTopology => {
                let sessions = self.core.display.state().sessions;
                if sessions.is_empty() {
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::rock())
                        .child("No active display sessions. Select a peer on the left to extend or mirror.")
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
                                format!("{:?}", s.state),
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
                }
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
                                list_row(t.file_name, format!("{:?}", t.state), None)
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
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
                                        format!("{} · anchor/2 QUIC", self.core.peers.local_addr()),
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
                                        "LAN mDNS discovery".into(),
                                        "_anchor._udp".into(),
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
                                        "USB tether probe".into(),
                                        "UDP 5028".into(),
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
                                        "v4l2loopback auto-load".into(),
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
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock_highlight())
                                    .child(format!(
                                        "{} · {} (anchor/2) · {} entries",
                                        sys.env.compositor,
                                        self.core.peers.local_addr(),
                                        sys.logs.len()
                                    )),
                            )
                            .child(quiet_btn("clear-logs", "Clear logs").on_click(cx.listener(
                                |this, _, _, _| {
                                    this.core.system.clear_logs();
                                },
                            ))),
                    )
                    .child(if sys.logs.is_empty() {
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::rock())
                            .child("Waiting for events…")
                            .into_any_element()
                    } else {
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(sys.logs.iter().rev().take(40).cloned().map(|line| {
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
            .px(px(28.0))
            .py(px(18.0))
            .bg(theme::ink())
            .flex()
            .flex_col()
            .children(self.render_pairing_banner(cx))
            .child(
                div()
                    .pb(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.0))
                    .text_color(theme::splash())
                    .child(view.label()),
            )
            .child(body)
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
                                            .text_size(px(13.0))
                                            .text_color(theme::splash())
                                            .child(item.label),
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

fn link_label(kind: &LinkKind) -> &'static str {
    match kind {
        LinkKind::UsbTether => "usb",
        LinkKind::LanWifi => "wifi",
        LinkKind::Overlay => "overlay",
        LinkKind::Manual => "manual",
        LinkKind::Bluetooth => "bt",
    }
}
