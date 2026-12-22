//! Per-peer workspace and tab views (Overview, Files, Camera, Media, Commands).

use anchor_core::DisplayMode;
use anchor_sdk::{
    PeerConnectionState, PeerId, PeerSnapshot, TrustState, camera, commands, files, screen,
};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};

use super::icons;
use super::text_input::text_input_box;
use super::theme::{self, spx as px};
use super::widgets::{
    card, connection_label, display_state_label, empty_state, icon_btn, joined_seg, list_row,
    op_state_label, primary_btn, primary_icon_btn, quiet_btn, render_link_icons,
    render_transfer_row, section_subhead, seg_btn, seg_group, truncate_ellipsis,
};
use super::{ActiveInput, AnchorApp, PeerTab, Route};

impl AnchorApp {
    pub(super) fn render_peer_workspace(
        &self,
        peer: &PeerSnapshot,
        tab: PeerTab,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let peer_id = peer.id;
        let _connected = matches!(peer.connection, PeerConnectionState::Connected { .. });
        let tabs = PeerTab::available_for(peer);

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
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
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(16.0))
                                    .text_color(theme::splash())
                                    .child(peer.display_name.clone()),
                            )
                            .child(if peer.active_links.is_empty() {
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock_highlight())
                                    .child(connection_label(&peer.connection).to_string())
                                    .into_any_element()
                            } else {
                                render_link_icons(&peer.active_links, 14.0, theme::rock_highlight())
                                    .into_any_element()
                            }),
                    )
                    .child({
                        let quic_connected = peer.active_links.iter().any(|l| l.is_quic());
                        div()
                            .flex()
                            .gap(px(6.0))
                            .when(peer.trust == TrustState::Trusted && !quic_connected, |el| {
                                el.child(primary_btn("p-conn", "Connect").on_click(cx.listener(
                                    move |this, _, _, _| {
                                        let peers = this.core.peers.clone();
                                        this.rt.spawn(async move {
                                            let _ = peers.connect(peer_id).await;
                                        });
                                    },
                                )))
                            })
                            .when(quic_connected, |el| {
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
                            )))
                    }),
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
            PeerTab::Overview => self.render_peer_overview_tab(peer, cx),
            PeerTab::Display => self.render_peer_display_tab(peer_id, cx),
            PeerTab::Files => self.render_peer_files_tab(peer_id, cx),
            PeerTab::Messages => self.messages_panel.clone().into_any_element(),
            PeerTab::Camera => self.render_peer_camera_tab(peer_id, cx),
            PeerTab::Audio => self.render_peer_audio_tab(peer_id, cx),
            PeerTab::Media => self.render_peer_media_tab(peer_id, cx),
            PeerTab::Commands => self.render_commands_view(Some(peer), cx),
        }
    }

    fn render_peer_overview_tab(
        &self,
        peer: &PeerSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let peer_id = peer.id;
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
                let is_pairing = bt_state.pairing_peer == Some(peer_id);
                let hfp_active = bt_state.call_audio.hfp_active;
                let mic_muted = bt_state.call_audio.mic_muted;
                let vol_pct = (bt_state.call_audio.call_volume * 100.0).round() as u32;
                let bt_connected = bound_dev.as_ref().is_some_and(|d| d.connected);
                let status_line = if is_pairing {
                    "Pairing… tap Pair on your phone".to_string()
                } else if !bt_state.adapter.available {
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
                } else if let Some(ref err) = bt_state.last_error {
                    err.clone()
                } else {
                    "Pair Bluetooth for hands-free call audio & media sink".to_string()
                };
                let paired_candidates: Vec<_> = bt_state
                    .devices
                    .iter()
                    .filter(|d| d.paired)
                    .take(4)
                    .cloned()
                    .collect();

                card(if bt_connected {
                    theme::green()
                } else {
                    theme::border()
                })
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
                                    .when(is_pairing, |el| {
                                        el.child(
                                            quiet_btn("bt-pair-cancel", "Cancel").on_click(
                                                cx.listener(|this, _, _, _| {
                                                    let bt = this.core.bluetooth.clone();
                                                    this.rt.spawn(async move {
                                                        bt.cancel_bluetooth_pairing().await;
                                                    });
                                                }),
                                            ),
                                        )
                                    })
                                    .when(
                                        !is_pairing
                                            && bound_dev.is_none()
                                            && bt_state.adapter.available,
                                        |el| {
                                            el.child(
                                                primary_btn("bt-pair-start", "Pair Bluetooth")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, _| {
                                                            let bt =
                                                                this.core.bluetooth.clone();
                                                            this.rt.spawn(async move {
                                                                let _ = bt
                                                                    .start_bluetooth_pairing(
                                                                        peer_id, 60,
                                                                    )
                                                                    .await;
                                                            });
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                    .when(
                                        !is_pairing
                                            && bound_dev.is_some()
                                            && bt_state.adapter.available
                                            && !bt_state.adapter.powered
                                            && !bt_state.adapter.soft_blocked,
                                        |el| {
                                            el.child(
                                                primary_btn("bt-power-on", "Turn on Bluetooth")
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
                                            quiet_btn("bt-disc", "Disconnect Bluetooth")
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    let bt = this.core.bluetooth.clone();
                                                    this.rt.spawn(async move {
                                                        let _ = bt.disconnect_peer(peer_id).await;
                                                    });
                                                }))
                                                .into_any_element()
                                        } else {
                                            primary_btn("bt-conn", "Connect Bluetooth")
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
            // Active display sessions (if any)
            .when(!sessions.is_empty(), |el| {
                el.child(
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
                        })),
                )
            })
            // Notifications (with per-item dismiss and Clear all)
            .when(!notifs.is_empty(), |el| {
                let count = notifs.len();
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(section_subhead(&format!("Notifications ({count})")))
                        .child(quiet_btn("ov-notifs-clear", "Clear all").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.core.notifications.clear(Some(peer_id));
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .border_t_1()
                        .border_color(theme::border())
                        .flex()
                        .flex_col()
                        .children(notifs.into_iter().take(12).map(|n| {
                            let nid = n.id;
                            let icon_el =
                                icons::cached_notification_icon(&n.app_icon_png).map(|img_data| {
                                    use gpui::StyledImage;
                                    gpui::img(img_data)
                                        .w(px(24.0))
                                        .h(px(24.0))
                                        .object_fit(gpui::ObjectFit::Contain)
                                        .flex_none()
                                        .into_any_element()
                                });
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
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::splash())
                                                .child(if n.title.is_empty() {
                                                    n.app_name.clone()
                                                } else {
                                                    n.title
                                                }),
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
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.0))
                                        .when(!n.app_name.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(theme::rock())
                                                    .child(n.app_name),
                                            )
                                        })
                                        .child(
                                            quiet_btn(
                                                SharedString::from(format!("ov-notif-del-{nid}")),
                                                "×",
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.core.notifications.dismiss(nid);
                                                cx.notify();
                                            })),
                                        ),
                                )
                        })),
                )
            })
            .into_any_element()
    }

    fn render_peer_files_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let fstate = self.core.files.state();
        let transfers: Vec<_> = fstate
            .transfers
            .into_iter()
            .filter(|t| t.peer == peer_id)
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div().flex().items_center().child(
                    primary_btn("pf-send", "Send files…").on_click(cx.listener(
                        move |this, _, _, _| {
                            let f = this.core.files.clone();
                            this.rt.spawn(async move {
                                if let Some(paths) = rfd::FileDialog::new().pick_files() {
                                    let _ = f.send_files(peer_id, paths).await;
                                }
                            });
                        },
                    )),
                ),
            )
            .child(
                div()
                    .max_w(px(560.0))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .children(
                        transfers
                            .iter()
                            .map(|t| render_transfer_row("pf", t, &fstate.shared_folder)),
                    ),
            )
            .into_any_element()
    }

    fn render_peer_camera_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cam = self.core.camera.state();
        let has_loopback = cam.loopback_device.is_some();
        let is_source = has_loopback && cam.source_peer == Some(peer_id);
        let dev_label = cam
            .loopback_device
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                "Install and load the v4l2loopback kernel module to enable virtual webcam".into()
            });
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .max_w(px(620.0))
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
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme::splash())
                                    .child(if has_loopback {
                                        format!(
                                            "{} fps · {} kbps · torch {}",
                                            cam.fps,
                                            cam.bitrate_kbps,
                                            if cam.torch { "on" } else { "off" }
                                        )
                                    } else {
                                        "Virtual webcam unavailable".to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(if has_loopback {
                                        "IBM Plex Mono"
                                    } else {
                                        "IBM Plex Sans"
                                    })
                                    .text_size(px(12.0))
                                    .text_color(theme::rock_highlight())
                                    .child(dev_label),
                            ),
                    )
                    .when(!has_loopback, |el| {
                        el.child(
                            primary_btn("cam-load-v4l2", "Create virtual webcam").on_click(
                                cx.listener(|this, _, _, _| {
                                    let cam = this.core.camera.clone();
                                    let sys = this.core.system.clone();
                                    this.rt.spawn(async move {
                                        let res = tokio::task::spawn_blocking(
                                            crate::platform::camera::load_v4l2loopback,
                                        )
                                        .await;
                                        match res {
                                            Ok(Ok(dev)) => {
                                                sys.push_log(format!(
                                                    "camera: virtual webcam created at {}",
                                                    dev.display()
                                                ));
                                                cam.set_loopback_device(Some(dev));
                                            }
                                            Ok(Err(err)) => {
                                                sys.push_log(format!(
                                                    "camera: failed to create virtual webcam: {err}"
                                                ));
                                            }
                                            Err(err) => {
                                                sys.push_log(format!(
                                                    "camera: virtual webcam task failed: {err}"
                                                ));
                                            }
                                        }
                                    });
                                }),
                            ),
                        )
                    })
                    .when(has_loopback, |el| {
                        el.child(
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
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_peer_audio_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let audio = self.core.audio.state();
        let pipewire_ok = self.core.system.state().env.audio_bridge.is_usable();
        let mic_active = audio.mic_source_peer == Some(peer_id);
        let desktop_active = audio.desktop_target_peer == Some(peer_id);

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            // ── Card 1: Phone as Microphone (PHONE_TO_DESKTOP) ──
            .child(
                div()
                    .max_w(px(640.0))
                    .p(px(12.0))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(if mic_active && audio.mic_status == "Streaming" {
                        theme::green()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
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
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme::splash())
                                            .child("Phone as Microphone"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock_highlight())
                                            .child(if pipewire_ok {
                                                format!(
                                                    "{} · {} · {} Hz · {} ch",
                                                    audio.mic_status,
                                                    audio.mic_codec.label(),
                                                    audio.mic_sample_rate_hz,
                                                    audio.mic_channels
                                                )
                                            } else {
                                                "PipeWire unavailable (libpipewire-0.3.so.0 not found)"
                                                    .into()
                                            }),
                                    ),
                            )
                            .when(pipewire_ok, |el| {
                                el.child(
                                    primary_btn(
                                        "audio-mic-toggle",
                                        if mic_active && audio.mic_status != "Streaming" {
                                            "Cancel"
                                        } else if mic_active {
                                            "Stop mic"
                                        } else {
                                            "Use as mic"
                                        },
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.audio.set_mic_source_peer(if mic_active {
                                                None
                                            } else {
                                                Some(peer_id)
                                            });
                                        },
                                    )),
                                )
                            }),
                    )
                    .when(pipewire_ok, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    seg_btn(
                                        "audio-mic-mute",
                                        if audio.mic_muted {
                                            "Muted"
                                        } else {
                                            "Mute"
                                        },
                                        audio.mic_muted,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            let muted = !this.core.audio.state().mic_muted;
                                            this.core.audio.set_mic_muted(muted);
                                        },
                                    )),
                                )
                                .child(
                                    seg_btn(
                                        "audio-mic-aec",
                                        if audio.mic_aec_enabled {
                                            "AEC: On"
                                        } else {
                                            "AEC: Off"
                                        },
                                        audio.mic_aec_enabled,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            let aec = !this.core.audio.state().mic_aec_enabled;
                                            this.core.audio.set_mic_aec(aec);
                                        },
                                    )),
                                )
                                .child(
                                    seg_btn(
                                        "audio-mic-codec-opus",
                                        "Opus",
                                        audio.mic_codec == anchor_core::AudioCodecChoice::Opus,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core
                                                .audio
                                                .set_mic_codec(anchor_core::AudioCodecChoice::Opus);
                                        },
                                    )),
                                )
                                .child(
                                    seg_btn(
                                        "audio-mic-codec-pcm",
                                        "PCM",
                                        audio.mic_codec == anchor_core::AudioCodecChoice::PcmS16Le,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.audio.set_mic_codec(
                                                anchor_core::AudioCodecChoice::PcmS16Le,
                                            );
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            // ── Card 2: Desktop Audio to Phone (DESKTOP_TO_PHONE) ──
            .child(
                div()
                    .max_w(px(640.0))
                    .p(px(12.0))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(if desktop_active {
                        theme::green()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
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
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme::splash())
                                            .child("Desktop Audio to Phone"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock_highlight())
                                            .child(if pipewire_ok {
                                                format!(
                                                    "{} · {} · {} Hz · {} ch",
                                                    audio.desktop_status,
                                                    audio.desktop_codec.label(),
                                                    audio.desktop_sample_rate_hz,
                                                    audio.desktop_channels
                                                )
                                            } else {
                                                "PipeWire unavailable (libpipewire-0.3.so.0 not found)"
                                                    .into()
                                            }),
                                    ),
                            )
                            .when(pipewire_ok, |el| {
                                el.child(
                                    primary_btn(
                                        "audio-desktop-toggle",
                                        if desktop_active {
                                            "Stop audio"
                                        } else {
                                            "Stream to phone"
                                        },
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.audio.set_desktop_target_peer(
                                                if desktop_active {
                                                    None
                                                } else {
                                                    Some(peer_id)
                                                },
                                            );
                                        },
                                    )),
                                )
                            }),
                    )
                    .when(pipewire_ok, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    seg_btn(
                                        "audio-desktop-mute",
                                        if audio.desktop_muted {
                                            "Muted"
                                        } else {
                                            "Mute"
                                        },
                                        audio.desktop_muted,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            let muted = !this.core.audio.state().desktop_muted;
                                            this.core.audio.set_desktop_muted(muted);
                                        },
                                    )),
                                )
                                .child(
                                    seg_btn(
                                        "audio-desktop-codec-opus",
                                        "Opus",
                                        audio.desktop_codec == anchor_core::AudioCodecChoice::Opus,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.audio.set_desktop_codec(
                                                anchor_core::AudioCodecChoice::Opus,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    seg_btn(
                                        "audio-desktop-codec-pcm",
                                        "PCM",
                                        audio.desktop_codec
                                            == anchor_core::AudioCodecChoice::PcmS16Le,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.audio.set_desktop_codec(
                                                anchor_core::AudioCodecChoice::PcmS16Le,
                                            );
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_peer_media_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mstate = self.core.media.state();
        let track = mstate.remote_by_peer.get(&peer_id).cloned();
        let playing = track.as_ref().is_some_and(|t| t.playing);
        let now = std::time::Instant::now();
        let progress_info = track
            .as_ref()
            .filter(|t| t.duration_ms > 0 || t.position_ms > 0)
            .map(|t| {
                (
                    t.effective_position_ms(now),
                    t.duration_ms,
                    t.progress_fraction(now),
                )
            });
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
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(680.0))
                    .min_w_0()
                    .overflow_hidden()
                    .p(px(14.0))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(if playing {
                        theme::green()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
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
                                        Some(t) => {
                                            let title = if t.title.is_empty() {
                                                "Unknown title".to_string()
                                            } else {
                                                truncate_ellipsis(&t.title, 48)
                                            };
                                            let subtitle = truncate_ellipsis(
                                                &format!(
                                                    "{}{}{}",
                                                    t.artist,
                                                    if !t.album.is_empty() { " · " } else { "" },
                                                    t.album
                                                ),
                                                64,
                                            );
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .flex()
                                                .flex_col()
                                                .gap(px(3.0))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_size(px(14.0))
                                                        .text_color(theme::splash())
                                                        .child(title),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_size(px(12.0))
                                                        .text_color(theme::rock_highlight())
                                                        .child(subtitle),
                                                )
                                                .into_any_element()
                                        }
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
                                    .child(icon_btn("med-prev", icons::IC_SKIP_PREV).on_click(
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
                                        primary_icon_btn(
                                            "med-toggle",
                                            if playing {
                                                icons::IC_PAUSE
                                            } else {
                                                icons::IC_PLAY
                                            },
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
                                    .child(icon_btn("med-next", icons::IC_SKIP_NEXT).on_click(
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
                    .when_some(progress_info, |el, (pos_ms, dur_ms, frac)| {
                        el.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div().w_full().h(px(3.0)).bg(theme::border()).child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(frac))
                                            .bg(if playing {
                                                theme::green()
                                            } else {
                                                theme::sky()
                                            }),
                                    ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .font_family("IBM Plex Mono")
                                        .text_size(px(11.0))
                                        .child(
                                            div()
                                                .text_color(theme::rock_highlight())
                                                .child(format_media_time(pos_ms)),
                                        )
                                        .when(dur_ms > 0, |row| {
                                            row.child(
                                                div()
                                                    .text_color(theme::rock())
                                                    .child(format_media_time(dur_ms)),
                                            )
                                        }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_commands_view(
        &self,
        remote_peer: Option<&PeerSnapshot>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let remote_peer_id = remote_peer.map(|p| p.id);
        let cstate = self.core.commands.state();
        let name_focused = self.active_input == ActiveInput::CmdName;
        let shell_focused = self.active_input == ActiveInput::CmdShell;
        let peer_executes_commands = remote_peer.is_some_and(|peer| {
            peer.device_kind != anchor_sdk::v2::DeviceKind::Phone as i32
                && peer.has_capability(commands::CAPABILITY_NAME, commands::CAPABILITY_MAJOR)
        });
        let peer_runs: Vec<_> = match remote_peer_id {
            Some(pid) => cstate.runs.into_iter().filter(|r| r.peer == pid).collect(),
            None => Vec::new(),
        };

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
                        text_input_box(
                            "cmd-name-input",
                            &self.cmd_name_draft,
                            "Command name…",
                            name_focused,
                            false,
                        )
                        .w(px(180.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.active_input = ActiveInput::CmdName;
                                this.cmd_name_draft.handle_mouse_down(event);
                                window.focus(&this.focus_handle);
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                            if this.active_input == ActiveInput::CmdName
                                && this.cmd_name_draft.handle_mouse_move(event)
                            {
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        text_input_box(
                            "cmd-shell-input",
                            &self.cmd_shell_draft,
                            "Shell command (e.g. systemctl suspend)…",
                            shell_focused,
                            true,
                        )
                        .flex_1()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.active_input = ActiveInput::CmdShell;
                                this.cmd_shell_draft.handle_mouse_down(event);
                                window.focus(&this.focus_handle);
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                            if this.active_input == ActiveInput::CmdShell
                                && this.cmd_shell_draft.handle_mouse_move(event)
                            {
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        seg_group()
                            .child(
                                joined_seg(
                                    "cmd-mode-supervised",
                                    "Supervised",
                                    !self.cmd_detach_draft,
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cmd_detach_draft = false;
                                    cx.notify();
                                })),
                            )
                            .child(
                                joined_seg(
                                    "cmd-mode-detached",
                                    "Detached",
                                    self.cmd_detach_draft,
                                    true,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cmd_detach_draft = true;
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        primary_btn(
                            "cmd-add-btn",
                            if self.cmd_editing_id.is_some() {
                                "Save"
                            } else {
                                "Add command"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit_new_command(cx);
                        })),
                    )
                    .when(self.cmd_editing_id.is_some(), |el| {
                        el.child(quiet_btn("cmd-cancel-edit", "Cancel").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.cmd_editing_id = None;
                                this.cmd_name_draft.clear();
                                this.cmd_shell_draft.clear();
                                this.cmd_detach_draft = false;
                                this.active_input = ActiveInput::None;
                                cx.notify();
                            }),
                        ))
                    }),
            )
            // Saved commands list
            .child(if cstate.saved.is_empty() {
                empty_state("No saved commands yet. Add one above to run it locally or on this peer.")
                    .into_any_element()
            } else {
                div()
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .children(cstate.saved.into_iter().map(|cmd| {
                        let cmd_id_run = cmd.id.clone();
                        let cmd_id_loc = cmd.id.clone();
                        let cmd_id_edit = cmd.id.clone();
                        let cmd_id_del = cmd.id.clone();
                        let shell_edit = cmd.command.clone();
                        let name_local = cmd.name.clone();
                        let name_edit = cmd.name.clone();
                        let detach_edit = cmd.detach;
                        let active_run = cstate
                            .running
                            .iter()
                            .find(|r| r.command_id == cmd.id)
                            .cloned();
                        let subtitle = if let Some(ref run) = active_run {
                            format!("{} · running (PID {})", cmd.command, run.pid)
                        } else if cmd.detach {
                            format!("{} · detached", cmd.command)
                        } else {
                            format!("{} · supervised", cmd.command)
                        };
                        list_row(
                            cmd.name,
                            subtitle,
                            Some(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when_some(
                                        remote_peer_id.filter(|_| peer_executes_commands),
                                        |el, target_peer| {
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
                                                        match c.run_remote(target_peer, &id).await {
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
                                        },
                                    )
                                    .child(
                                        quiet_btn(
                                            SharedString::from(format!(
                                                "cmd-edit-{}",
                                                cmd.id
                                            )),
                                            "Edit",
                                        )
                                        .on_click(cx.listener(
                                            move |this, _, window, cx| {
                                                this.cmd_editing_id =
                                                    Some(cmd_id_edit.clone());
                                                this.cmd_name_draft.set(name_edit.clone());
                                                this.cmd_shell_draft.set(shell_edit.clone());
                                                this.cmd_detach_draft = detach_edit;
                                                this.active_input = ActiveInput::CmdShell;
                                                window.focus(&this.focus_handle);
                                                cx.notify();
                                            },
                                        )),
                                    )
                                    .when_some(active_run, |el, run| {
                                        let rid = run.run_id;
                                        let nm = name_local.clone();
                                        el.child(
                                            quiet_btn(
                                                SharedString::from(format!(
                                                    "cmd-kill-{rid}"
                                                )),
                                                "Kill",
                                            )
                                            .border_color(theme::danger())
                                            .text_color(theme::danger())
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let c = this.core.commands.clone();
                                                let sys = this.core.system.clone();
                                                let nm = nm.clone();
                                                this.rt.spawn(async move {
                                                    if c.kill_running(rid).await {
                                                        sys.push_log(format!(
                                                            "killed supervised command '{nm}' (run={rid})"
                                                        ));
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
                                            let c = this.core.commands.clone();
                                            let sys = this.core.system.clone();
                                            let id = cmd_id_loc.clone();
                                            let nm = name_local.clone();
                                            this.rt.spawn(async move {
                                                match c.run_local(&id).await {
                                                    Ok(rid) => sys.push_log(format!(
                                                        "started local command '{nm}' (id={rid})"
                                                    )),
                                                    Err(err) => sys.push_log(format!(
                                                        "local command '{nm}' failed: {err}"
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

/// Format milliseconds as `m:ss` (or `h:mm:ss` when >= 1 hour).
pub(crate) fn format_media_time(ms: u64) -> String {
    let total_secs = ms / 1_000;
    let hours = total_secs / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::format_media_time;

    #[test]
    fn format_media_time_formats_seconds_minutes_and_hours() {
        assert_eq!(format_media_time(0), "0:00");
        assert_eq!(format_media_time(999), "0:00");
        assert_eq!(format_media_time(1_000), "0:01");
        assert_eq!(format_media_time(65_000), "1:05");
        assert_eq!(format_media_time(243_000), "4:03");
        assert_eq!(format_media_time(3_661_000), "1:01:01");
    }
}
