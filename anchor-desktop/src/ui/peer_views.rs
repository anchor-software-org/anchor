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
                                if t == PeerTab::Calls {
                                    let has_contacts = this
                                        .core
                                        .sms
                                        .state()
                                        .conversations
                                        .get(&peer_id)
                                        .is_some_and(|list| !list.is_empty());
                                    if !has_contacts {
                                        let sms = this.core.sms.clone();
                                        this.rt.spawn(async move {
                                            sms.request_conversations(peer_id).await;
                                        });
                                    }
                                }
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
            PeerTab::Calls => self.render_peer_calls_tab(peer_id, cx),
            PeerTab::Camera => self.render_peer_camera_tab(peer_id, cx),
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

    fn render_peer_media_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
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

    fn render_peer_calls_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let bt = self.core.bluetooth.state();
        let active_call = bt
            .call_audio
            .active_call
            .clone()
            .filter(|c| c.peer == peer_id);
        let bt_connected = bt.device_for_peer(peer_id).is_some_and(|d| d.connected);
        let sms_state = self.core.sms.state();
        let raw_threads = sms_state
            .conversations
            .get(&peer_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let all_contacts = extract_call_contacts(raw_threads);
        let query = self.call_number_draft.text();
        let filtered_contacts = filter_call_contacts(&all_contacts, query);
        let dial_focused = self.active_input == ActiveInput::CallNumber;
        let has_query = !self.call_number_draft.is_empty();
        let feedback = self
            .call_dial_feedback
            .clone()
            .or_else(|| bt.last_error.clone());

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            // Active call status & controls
            .when_some(active_call, |el, call| {
                let is_ringing = call.phase == anchor_core::CallPhase::Ringing;
                let audio_on_pc = bt_connected && (bt.call_audio.hfp_active || call.audio_on_pc);
                let muted = call.muted;
                let title = if !call.caller_name.is_empty() {
                    call.caller_name.clone()
                } else if !call.caller_number.is_empty() {
                    call.caller_number.clone()
                } else {
                    "Active call".to_string()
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
                        let route_label = if audio_on_pc {
                            "Audio on PC"
                        } else {
                            "Audio on phone"
                        };
                        if !call.caller_number.is_empty() && call.caller_number != title {
                            format!("In call · {} · {route_label}", call.caller_number)
                        } else {
                            format!("In call · {route_label}")
                        }
                    }
                    anchor_core::CallPhase::Held => "Call on hold".to_string(),
                };
                let cid_ans = call.call_id.clone();
                let cid_dec = call.call_id.clone();
                let cid_mute = call.call_id.clone();
                let cid_route = call.call_id.clone();
                let cid_end = call.call_id.clone();

                el.child(
                    div()
                        .p(px(12.0))
                        .bg(theme::surface())
                        .border_1()
                        .border_color(if is_ringing {
                            theme::sky()
                        } else {
                            theme::green()
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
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
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(is_ringing && call.can_answer, |row| {
                                    row.child(primary_btn("calls-tab-answer", "Answer").on_click(
                                        cx.listener(move |this, _, _, _| {
                                            let bt = this.core.bluetooth.clone();
                                            let cid = cid_ans.clone();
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
                                .when(is_ringing, |row| {
                                    row.child(quiet_btn("calls-tab-decline", "Decline").on_click(
                                        cx.listener(move |this, _, _, _| {
                                            let bt = this.core.bluetooth.clone();
                                            let cid = cid_dec.clone();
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
                                .when(!is_ringing, |row| {
                                    row.child(
                                        seg_btn(
                                            "calls-tab-mute",
                                            if muted { "Unmute" } else { "Mute" },
                                            muted,
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            let bt = this.core.bluetooth.clone();
                                            let cid = cid_mute.clone();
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
                                    .when(bt_connected, |r| {
                                        r.child(
                                            seg_btn(
                                                "calls-tab-route",
                                                if audio_on_pc {
                                                    "Audio: PC"
                                                } else {
                                                    "Audio: Phone"
                                                },
                                                audio_on_pc,
                                            )
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let bt = this.core.bluetooth.clone();
                                                let cid = cid_route.clone();
                                                let next = !audio_on_pc;
                                                this.rt.spawn(async move {
                                                    let _ =
                                                        bt.set_call_audio_route(peer_id, next).await;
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
                                    .child(
                                        quiet_btn("calls-tab-end", "End call")
                                            .border_color(theme::danger())
                                            .text_color(theme::danger())
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let bt = this.core.bluetooth.clone();
                                                let cid = cid_end.clone();
                                                this.rt.spawn(async move {
                                                    let _ = bt.end_call(peer_id, Some(cid)).await;
                                                });
                                            })),
                                    )
                                }),
                        ),
                )
            })
            // Dialer input at top
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_subhead("Dial number"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                text_input_box(
                                    "call-number-input",
                                    &self.call_number_draft,
                                    "Enter phone number or search contacts…",
                                    dial_focused,
                                    false,
                                )
                                .flex_1()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                        this.active_input = ActiveInput::CallNumber;
                                        this.call_number_draft.handle_mouse_down(event);
                                        window.focus(&this.focus_handle);
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_move(cx.listener(
                                    |this, event: &MouseMoveEvent, _window, cx| {
                                        if this.active_input == ActiveInput::CallNumber
                                            && this.call_number_draft.handle_mouse_move(event)
                                        {
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                            .when(has_query, |row| {
                                row.child(quiet_btn("call-number-clear", "Clear").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.call_number_draft.clear();
                                        this.call_dial_feedback = None;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(primary_btn("call-dial-btn", "Call").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.submit_dial_call(peer_id, cx);
                                }),
                            )),
                    )
                    .when_some(feedback, |col, msg| {
                        col.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme::warning())
                                .child(msg),
                        )
                    }),
            )
            // Contacts list
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_subhead(&format!(
                                "Contacts ({})",
                                filtered_contacts.len()
                            )))
                            .child(quiet_btn("calls-refresh-contacts", "Refresh").on_click(
                                cx.listener(move |this, _, _, _| {
                                    let sms = this.core.sms.clone();
                                    this.rt.spawn(async move {
                                        sms.request_conversations(peer_id).await;
                                    });
                                }),
                            )),
                    )
                    .child(if filtered_contacts.is_empty() {
                        let msg = if all_contacts.is_empty() {
                            "No synced contacts yet — connect your phone to load contacts, or enter any number above to call."
                        } else {
                            "No matching contacts — press Call to dial the entered number."
                        };
                        empty_state(msg).into_any_element()
                    } else {
                        div()
                            .id("calls-contacts-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(filtered_contacts.into_iter().enumerate().map(
                                |(idx, contact)| {
                                    let number = contact.address.clone();
                                    let name = contact.display_name.clone();
                                    let subtitle = if name != number {
                                        number.clone()
                                    } else {
                                        String::new()
                                    };
                                    list_row(
                                        name,
                                        subtitle,
                                        Some(
                                            quiet_btn(
                                                SharedString::from(format!("call-contact-{idx}")),
                                                "Call",
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.call_dial_feedback = None;
                                                let bt = this.core.bluetooth.clone();
                                                let sys = this.core.system.clone();
                                                let num = number.clone();
                                                this.rt.spawn(async move {
                                                    if let Err(err) =
                                                        bt.dial_call(peer_id, num.clone()).await
                                                    {
                                                        sys.push_log(format!(
                                                            "failed to dial {num}: {err}"
                                                        ));
                                                    } else {
                                                        sys.push_log(format!("dialing {num}"));
                                                    }
                                                });
                                                cx.notify();
                                            }))
                                            .into_any_element(),
                                        ),
                                    )
                                },
                            ))
                            .into_any_element()
                    }),
            )
            .into_any_element()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CallContact {
    display_name: String,
    address: String,
}

fn normalize_phone_digits(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

fn extract_call_contacts(threads: &[anchor_core::SmsThreadSummary]) -> Vec<CallContact> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for thread in threads {
        let addr = thread.address.trim();
        if addr.is_empty() || anchor_core::sanitize_phone_number(addr).is_err() {
            continue;
        }
        let digits = normalize_phone_digits(addr);
        let dedupe_key = if digits.is_empty() {
            addr.to_ascii_lowercase()
        } else {
            digits
        };
        if !seen.insert(dedupe_key) {
            continue;
        }
        let display_name = if thread.display_name.trim().is_empty() {
            addr.to_string()
        } else {
            thread.display_name.trim().to_string()
        };
        out.push(CallContact {
            display_name,
            address: addr.to_string(),
        });
    }
    out
}

fn filter_call_contacts<'a>(contacts: &'a [CallContact], query: &str) -> Vec<&'a CallContact> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return contacts.iter().collect();
    }
    let lower = trimmed.to_ascii_lowercase();
    let query_digits = normalize_phone_digits(trimmed);
    contacts
        .iter()
        .filter(|c| {
            c.display_name.to_ascii_lowercase().contains(&lower)
                || c.address.to_ascii_lowercase().contains(&lower)
                || (!query_digits.is_empty()
                    && normalize_phone_digits(&c.address).contains(&query_digits))
        })
        .collect()
}

#[cfg(test)]
mod call_contacts_tests {
    use super::*;
    use anchor_core::SmsThreadSummary;

    fn thread(id: i64, name: &str, address: &str) -> SmsThreadSummary {
        SmsThreadSummary {
            thread_id: id,
            display_name: name.into(),
            address: address.into(),
            avatar_jpeg: Vec::new(),
            last_body: String::new(),
            last_timestamp_ms: 0,
            unread: false,
        }
    }

    #[test]
    fn extract_deduplicates_by_digits_and_skips_non_dialable() {
        let threads = vec![
            thread(1, "Alex Rivera", "+1 (555) 014-2000"),
            thread(2, "Alex Duplicate", "+15550142000"),
            thread(3, "Bank Alerts", "ALERT"),
            thread(4, "", "+1 555-0199"),
        ];
        let contacts = extract_call_contacts(&threads);
        assert_eq!(contacts.len(), 2);
        assert_eq!(contacts[0].display_name, "Alex Rivera");
        assert_eq!(contacts[0].address, "+1 (555) 014-2000");
        assert_eq!(contacts[1].display_name, "+1 555-0199");
        assert_eq!(contacts[1].address, "+1 555-0199");
    }

    #[test]
    fn filter_matches_by_name_formatted_number_and_digits() {
        let contacts = vec![
            CallContact {
                display_name: "Alex Rivera".into(),
                address: "+1 (555) 014-2000".into(),
            },
            CallContact {
                display_name: "Maya Chen".into(),
                address: "+1 555-0199".into(),
            },
        ];
        assert_eq!(filter_call_contacts(&contacts, "").len(), 2);
        assert_eq!(filter_call_contacts(&contacts, "maya").len(), 1);
        assert_eq!(filter_call_contacts(&contacts, "5550142").len(), 1);
        assert_eq!(filter_call_contacts(&contacts, "9999").len(), 0);
    }
}
