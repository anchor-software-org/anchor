//! Application chrome: topbar, sidebar, pairing/call banners, and command palette.

use anchor_sdk::{PeerConnectionState, PeerId, PeerSnapshot, TrustState};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use super::icons;
use super::theme::{self, spx as px};
use super::widgets::{connection_label, primary_btn, quiet_btn, render_link_icons, seg_btn};
use super::{AnchorApp, GlobalView, Route};

#[derive(Clone)]
pub(super) enum PaletteIcon {
    Svg(&'static str),
    Extension { name: String, png: Vec<u8> },
}

#[derive(Clone)]
pub(super) struct PaletteItem {
    pub(super) icon: PaletteIcon,
    pub(super) label: String,
    pub(super) hint: String,
    pub(super) action: PaletteAction,
}

#[derive(Clone)]
pub(super) enum PaletteAction {
    OpenGlobal(GlobalView),
    SelectPeer(PeerId),
    OpenExtension(String),
    ClearClipboard,
}

impl AnchorApp {
    pub(super) fn palette_items(&self, peers: &[PeerSnapshot]) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        for p in peers {
            items.push(PaletteItem {
                icon: PaletteIcon::Svg(icons::IC_DEVICES),
                label: p.display_name.clone(),
                hint: connection_label(&p.connection).into(),
                action: PaletteAction::SelectPeer(p.id),
            });
        }
        for view in GlobalView::ALL {
            items.push(PaletteItem {
                icon: PaletteIcon::Svg(view.icon_path()),
                label: view.label().into(),
                hint: "view".into(),
                action: PaletteAction::OpenGlobal(*view),
            });
        }
        let extensions = self.core.extensions.watch().borrow().extensions.clone();
        for ext in extensions.into_iter().filter(|e| e.enabled) {
            items.push(PaletteItem {
                icon: PaletteIcon::Extension {
                    name: ext.icon_name,
                    png: ext.icon_png,
                },
                label: ext.name,
                hint: "extension".into(),
                action: PaletteAction::OpenExtension(ext.id),
            });
        }
        items.push(PaletteItem {
            icon: PaletteIcon::Svg(icons::IC_TRASH),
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

    pub(super) fn run_palette_action(
        &mut self,
        action: PaletteAction,
        peers: &[PeerSnapshot],
        cx: &mut Context<Self>,
    ) {
        match action {
            PaletteAction::OpenGlobal(view) => self.open_global(view),
            PaletteAction::SelectPeer(id) => {
                if let Some(peer) = peers.iter().find(|p| p.id == id) {
                    self.select_peer(peer, cx);
                }
            }
            PaletteAction::OpenExtension(id) => self.route = Route::Extension(id),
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

    fn should_show_csd(&self, window: &gpui::Window) -> bool {
        match self.core.system.state().settings.window_controls {
            anchor_core::WindowControlsMode::Always => true,
            anchor_core::WindowControlsMode::Never => false,
            anchor_core::WindowControlsMode::Auto => {
                matches!(window.window_decorations(), gpui::Decorations::Client { .. })
                    || matches!(
                        &self.core.system.state().env.session,
                        anchor_core::SessionKind::Wayland { compositor }
                            if compositor.to_ascii_lowercase().contains("gnome")
                    )
            }
        }
    }

    pub(super) fn render_csd_resize_handles(
        &self,
        window: &gpui::Window,
    ) -> Vec<gpui::AnyElement> {
        use gpui::{CursorStyle, MouseButton, ResizeEdge};
        if !self.should_show_csd(window) {
            return Vec::new();
        }
        let edge_px = px(5.0);
        let corner_px = px(10.0);
        vec![
            // Top / Bottom / Left / Right edges
            div()
                .id("csd-resize-n")
                .absolute()
                .top_0()
                .left(corner_px)
                .right(corner_px)
                .h(edge_px)
                .cursor(CursorStyle::ResizeUpDown)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::Top))
                .into_any_element(),
            div()
                .id("csd-resize-s")
                .absolute()
                .bottom_0()
                .left(corner_px)
                .right(corner_px)
                .h(edge_px)
                .cursor(CursorStyle::ResizeUpDown)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::Bottom))
                .into_any_element(),
            div()
                .id("csd-resize-w")
                .absolute()
                .left_0()
                .top(corner_px)
                .bottom(corner_px)
                .w(edge_px)
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::Left))
                .into_any_element(),
            div()
                .id("csd-resize-e")
                .absolute()
                .right_0()
                .top(corner_px)
                .bottom(corner_px)
                .w(edge_px)
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::Right))
                .into_any_element(),
            // 4 corners
            div()
                .id("csd-resize-nw")
                .absolute()
                .top_0()
                .left_0()
                .w(corner_px)
                .h(corner_px)
                .cursor(CursorStyle::ResizeUpLeftDownRight)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::TopLeft))
                .into_any_element(),
            div()
                .id("csd-resize-ne")
                .absolute()
                .top_0()
                .right_0()
                .w(corner_px)
                .h(corner_px)
                .cursor(CursorStyle::ResizeUpRightDownLeft)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::TopRight))
                .into_any_element(),
            div()
                .id("csd-resize-sw")
                .absolute()
                .bottom_0()
                .left_0()
                .w(corner_px)
                .h(corner_px)
                .cursor(CursorStyle::ResizeUpRightDownLeft)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::BottomLeft))
                .into_any_element(),
            div()
                .id("csd-resize-se")
                .absolute()
                .bottom_0()
                .right_0()
                .w(corner_px)
                .h(corner_px)
                .cursor(CursorStyle::ResizeUpLeftDownRight)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_resize(ResizeEdge::BottomRight))
                .into_any_element(),
        ]
    }

    pub(super) fn render_csd_titlebar(
        &self,
        window: &gpui::Window,
    ) -> Option<impl IntoElement> {
        if !self.should_show_csd(window) {
            return None;
        }
        Some(
            div()
                .w_full()
                .h(px(30.0))
                .px(px(12.0))
                .bg(theme::surface())
                .border_b_1()
                .border_color(theme::border())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id("csd-drag-area")
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .on_mouse_down(gpui::MouseButton::Left, |ev, window, _| {
                            if ev.click_count >= 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        })
                        .child(icons::anchor_logo(14.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::rock_highlight())
                                .child("Anchor"),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id("win-btn-min")
                                .w(px(26.0))
                                .h(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(13.0))
                                .text_color(theme::rock_highlight())
                                .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
                                .on_click(|_, window, _| window.minimize_window())
                                .child("−"),
                        )
                        .child(
                            div()
                                .id("win-btn-max")
                                .w(px(26.0))
                                .h(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(theme::rock_highlight())
                                .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
                                .on_click(|_, window, _| window.zoom_window())
                                .child("□"),
                        )
                        .child(
                            div()
                                .id("win-btn-close")
                                .w(px(26.0))
                                .h(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(13.0))
                                .text_color(theme::rock_highlight())
                                .hover(|s| s.bg(theme::danger()).text_color(theme::splash()))
                                .on_click(|_, window, _| window.remove_window())
                                .child("×"),
                        ),
                ),
        )
    }

    fn pinned_extensions(&self) -> Vec<anchor_core::ExtensionRecord> {
        let state = self.core.extensions.watch();
        let state = state.borrow();
        state.extensions.iter().filter(|e| e.enabled && e.pinned).cloned().collect()
    }

    pub(super) fn scroll_to_open_tab(&mut self) {
        if self.tabs_route == self.route {
            return;
        }
        self.tabs_route = self.route.clone();
        let tab = match &self.route {
            Route::Global(view) => GlobalView::ALL.iter().position(|v| v == view),
            Route::Extension(id) => self
                .pinned_extensions()
                .iter()
                .position(|e| e.id == *id)
                .map(|i| GlobalView::ALL.len() + i),
            Route::Peer { .. } => None,
        };
        if let Some(tab) = tab {
            self.tabs_scroll.scroll_to_item(tab);
        }
    }

    pub(super) fn render_topbar(
        &self,
        peers: &[PeerSnapshot],
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let community = self.core.community.state();
        let updates = self
            .core
            .extensions
            .watch()
            .borrow()
            .extensions
            .iter()
            .filter(|ext| community.update_for(ext).is_some())
            .count();
        let connected = peers
            .iter()
            .filter(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
            .count();
        let has_csd = self.should_show_csd(window);

        div()
            .h(px(36.0))
            .px(px(14.0))
            .bg(theme::ink())
            .border_b_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .when(!has_csd, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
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
                    })
                    .child(
                        div()
                            .id("top-tabs")
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.tabs_scroll)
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
                                    .flex_shrink_0()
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
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        window.focus(&this.focus_handle, cx);
                                        this.open_global(view);
                                        cx.notify();
                                    }))
                                    .child(icons::icon_el(view.icon_path(), 13.5, fg))
                                    .child(view.label())
                                    .when(view == GlobalView::Extensions && updates > 0, |el| {
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .bg(theme::sky())
                                                .text_size(px(10.5))
                                                .text_color(theme::ink())
                                                .child(updates.to_string()),
                                        )
                                    })
                            }))
                            .children(
                                self.pinned_extensions()
                                    .into_iter()
                                    .map(|ext| {
                                        let active = self.route == Route::Extension(ext.id.clone());
                                        let fg = if active {
                                            theme::splash()
                                        } else {
                                            theme::rock_highlight()
                                        };
                                        let ext_id = ext.id.clone();
                                        div()
                                            .id(SharedString::from(format!("top-ext-{}", ext.id)))
                                            .flex_shrink_0()
                                            .h_full()
                                            .px(px(10.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .border_b_2()
                                            .border_color(if active {
                                                theme::sky()
                                            } else {
                                                theme::ink()
                                            })
                                            .text_size(px(12.5))
                                            .text_color(fg)
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(theme::splash()))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.route = Route::Extension(ext_id.clone());
                                                cx.notify();
                                            }))
                                            .child(icons::extension_icon_el(
                                                &ext.icon_name,
                                                &ext.icon_png,
                                                14.0,
                                                fg,
                                            ))
                                            .child(ext.name)
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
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
                                this.palette_scroll.scroll_to_item(0);
                                this.palette_query.clear();
                                window.focus(&this.focus_handle, cx);
                                cx.notify();
                            }))
                            .child("Ctrl+K"),
                    ),
            )
    }

    pub(super) fn render_sidebar(&self, peers: &[PeerSnapshot], cx: &mut Context<Self>) -> impl IntoElement {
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
                        let active_links = peer.active_links.clone();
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
                            .gap(px(8.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::water_deep()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_peer(&peer_for_click, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .text_color(if selected || online {
                                        theme::splash()
                                    } else {
                                        theme::rock_highlight()
                                    })
                                    .child(peer.display_name.clone()),
                            )
                            .child(if active_links.is_empty() {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::rock())
                                    .child("offline")
                                    .into_any_element()
                            } else {
                                render_link_icons(
                                    &active_links,
                                    13.0,
                                    if selected {
                                        theme::sky()
                                    } else {
                                        theme::rock_highlight()
                                    },
                                )
                                .into_any_element()
                            })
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

    pub(super) fn render_call_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let bt = self.core.bluetooth.state();
        let last_err = bt.last_error.clone();
        let Some(call) = bt.call_audio.active_call.clone() else {
            let err = last_err?;
            return Some(
                div()
                    .absolute()
                    .bottom(px(18.0))
                    .right(px(20.0))
                    .w(px(380.0))
                    .max_w(px(380.0))
                    .overflow_hidden()
                    .p(px(12.0))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::warning())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(12.5))
                            .text_color(theme::splash())
                            .child(err),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            quiet_btn("bt-err-dismiss", "Dismiss").on_click(cx.listener(
                                |this, _, _, _| {
                                    let bt = this.core.bluetooth.clone();
                                    this.rt.spawn(async move { bt.clear_error().await });
                                },
                            )),
                        ),
                    )
                    .into_any_element(),
            );
        };
        let peer_id = call.peer;
        let bt_connected = bt.device_for_peer(peer_id).is_some_and(|d| d.connected);
        let call_id = call.call_id.clone();
        let is_ringing = call.phase == anchor_core::CallPhase::Ringing;
        let audio_on_pc = bt_connected && (bt.call_audio.hfp_active || call.audio_on_pc);
        let muted = call.muted;
        let title = if !call.caller_name.is_empty() {
            call.caller_name.clone()
        } else if !call.caller_number.is_empty() {
            call.caller_number.clone()
        } else {
            "Unknown caller".to_string()
        };
        let subtitle = match call.phase {
            anchor_core::CallPhase::Ringing => {
                if !call.caller_number.is_empty() && call.caller_number != title {
                    format!("Incoming call · {}", call.caller_number)
                } else {
                    "Incoming call".to_string()
                }
            }
            anchor_core::CallPhase::Active => {
                if audio_on_pc {
                    "In call · Audio on PC".to_string()
                } else {
                    "In call · Audio on phone".to_string()
                }
            }
            anchor_core::CallPhase::Held => "Call on hold".to_string(),
        };

        let call_id_ans = call_id.clone();
        let call_id_dec = call_id.clone();
        let call_id_mute = call_id.clone();
        let call_id_route = call_id.clone();
        let call_id_end = call_id;

        Some(
            div()
                .absolute()
                .bottom(px(18.0))
                .right(px(20.0))
                .max_w(px(400.0))
                .p(px(12.0))
                .bg(theme::surface())
                .border_1()
                .border_color(if is_ringing {
                    theme::sky()
                } else {
                    theme::green()
                })
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::splash())
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme::rock_highlight())
                                .child(subtitle),
                        )
                        .when_some(last_err, |el, err| {
                            el.child(
                                div()
                                    .pt(px(2.0))
                                    .text_size(px(11.5))
                                    .text_color(theme::warning())
                                    .child(err),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when(is_ringing && call.can_answer, |el| {
                            el.child(primary_btn("call-answer", "Answer").on_click(
                                cx.listener(move |this, _, _, _| {
                                    let bt = this.core.bluetooth.clone();
                                    let cid = call_id_ans.clone();
                                    this.rt.spawn(async move {
                                        let _ = bt.set_call_audio_route(peer_id, true).await;
                                        let _ = bt
                                            .send_call_command(
                                                peer_id,
                                                cid,
                                                anchor_sdk::calls::CallCommandAction::Answer,
                                                false,
                                                true,
                                            )
                                            .await;
                                    });
                                }),
                            ))
                        })
                        .when(is_ringing, |el| {
                            el.child(quiet_btn("call-decline", "Decline").on_click(
                                cx.listener(move |this, _, _, _| {
                                    let bt = this.core.bluetooth.clone();
                                    let cid = call_id_dec.clone();
                                    this.rt.spawn(async move {
                                        let _ = bt
                                            .send_call_command(
                                                peer_id,
                                                cid,
                                                anchor_sdk::calls::CallCommandAction::Decline,
                                                false,
                                                false,
                                            )
                                            .await;
                                    });
                                }),
                            ))
                        })
                        .when(!is_ringing, |el| {
                            el.child(
                                seg_btn(
                                    "call-mute",
                                    if muted { "Unmute" } else { "Mute" },
                                    muted,
                                )
                                .on_click(cx.listener(move |this, _, _, _| {
                                    let bt = this.core.bluetooth.clone();
                                    let cid = call_id_mute.clone();
                                    let next = !muted;
                                    this.rt.spawn(async move {
                                        if audio_on_pc {
                                            let _ = bt.set_mic_muted(next).await;
                                        }
                                        let _ = bt
                                            .send_call_command(
                                                peer_id,
                                                cid,
                                                anchor_sdk::calls::CallCommandAction::SetMute,
                                                next,
                                                audio_on_pc,
                                            )
                                            .await;
                                    });
                                })),
                            )
                            .when(bt_connected, |el| {
                                el.child(
                                    seg_btn(
                                        "call-route",
                                        if audio_on_pc { "Audio: PC" } else { "Audio: Phone" },
                                        audio_on_pc,
                                    )
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        let bt = this.core.bluetooth.clone();
                                        let cid = call_id_route.clone();
                                        let next = !audio_on_pc;
                                        this.rt.spawn(async move {
                                            let _ = bt.set_call_audio_route(peer_id, next).await;
                                            let _ = bt
                                                .send_call_command(
                                                    peer_id,
                                                    cid,
                                                    anchor_sdk::calls::CallCommandAction::SetAudioRoute,
                                                    muted,
                                                    next,
                                                )
                                                .await;
                                        });
                                    })),
                                )
                            })
                            .when(call.can_hangup, |el| {
                                el.child(quiet_btn("call-hangup", "Hang up").on_click(
                                    cx.listener(move |this, _, _, _| {
                                        let bt = this.core.bluetooth.clone();
                                        let cid = call_id_end.clone();
                                        this.rt.spawn(async move {
                                            let _ = bt
                                                .send_call_command(
                                                    peer_id,
                                                    cid,
                                                    anchor_sdk::calls::CallCommandAction::Hangup,
                                                    false,
                                                    false,
                                                )
                                                .await;
                                        });
                                    }),
                                ))
                            })
                        }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_pairing_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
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
                        .child(format!("{} wants to pair", req.display_name))
                        .child(
                            div()
                                .font_family("IBM Plex Mono")
                                .text_size(px(22.0))
                                .child(req.number),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme::rock())
                                .child("Approve only if the device shows this same number."),
                        ),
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

    pub(super) fn render_palette(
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
                    .max_h(px(480.0))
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
                                    .child("Type to filter peers, views, extensions, or actions…")
                            } else {
                                div()
                                    .text_color(theme::splash())
                                    .child(self.palette_query.clone())
                            })
                            .child(div().text_size(px(11.0)).text_color(theme::rock()).child("esc")),
                    )
                    .child(
                        div()
                            .id("palette-items")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.palette_scroll)
                            .py(px(4.0))
                            .flex()
                            .flex_col()
                            .children(items.into_iter().enumerate().map(|(idx, item)| {
                                let is_sel = idx == selected;
                                let action = item.action.clone();
                                let icon_color = if is_sel {
                                    theme::sky()
                                } else {
                                    theme::rock_highlight()
                                };
                                div()
                                    .id(SharedString::from(format!("pal-{idx}")))
                                    .flex_none()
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
                                            .child(match &item.icon {
                                                PaletteIcon::Svg(path) => {
                                                    icons::icon_el(path, 14.0, icon_color)
                                                }
                                                PaletteIcon::Extension { name, png } => {
                                                    icons::extension_icon_el(
                                                        name, png, 14.0, icon_color,
                                                    )
                                                }
                                            })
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
