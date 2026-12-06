//! Global workspace views: Devices, Clipboard, Transfers, Settings, and Logs.

use anchor_core::LinkPriorityPolicy;
use anchor_sdk::{PeerConnectionState, PeerId, TrustState};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use super::theme::{self, spx as px};
use super::widgets::{
    link_label, list_row, primary_btn, quiet_btn, render_transfer_row, section_subhead, seg_btn,
};
use super::{ActiveInput, AnchorApp, GlobalView};

impl AnchorApp {
    pub(super) fn render_global_workspace(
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
                                                    .when(!peer.active_links.iter().any(|l| l.is_quic()), |el| {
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
                                                    .when(peer.active_links.iter().any(|l| l.is_quic()), |el| {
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
            GlobalView::DisplayTopology => self.render_global_displays(cx),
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
                            .max_w(px(560.0))
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(
                                f.transfers
                                    .iter()
                                    .map(|t| render_transfer_row("gt", t, &f.shared_folder)),
                            )
                            .into_any_element()
                    })
                    .into_any_element()
            }
            GlobalView::Commands => self.render_commands_view(None, cx),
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
                                        "Auto-route phone audio to PC".into(),
                                        "Route Bluetooth calls & media audio to PC automatically".into(),
                                        Some(
                                            seg_btn(
                                                "set-bt-auto-audio",
                                                if s.bt_auto_route_audio { "On" } else { "Off" },
                                                s.bt_auto_route_audio,
                                            )
                                            .on_click(cx.listener(|this, _, _, _| {
                                                let next = !this.core.system.state().settings.bt_auto_route_audio;
                                                this.core.system.update_settings(|st| {
                                                    st.bt_auto_route_audio = next;
                                                });
                                                let bt = this.core.bluetooth.clone();
                                                this.rt.spawn(async move {
                                                    bt.set_auto_route_audio(next).await;
                                                });
                                            }))
                                            .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Auto-create virtual webcam".into(),
                                        "/dev/video42".into(),
                                        Some(
                                            seg_btn("set-cam-auto", if s.camera_auto_load { "On" } else { "Off" }, s.camera_auto_load)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    let next = !this.core.system.state().settings.camera_auto_load;
                                                    this.core.system.update_settings(|st| {
                                                        st.camera_auto_load = next;
                                                    });
                                                    if next && this.core.camera.state().loopback_device.is_none() {
                                                        let cam = this.core.camera.clone();
                                                        let sys = this.core.system.clone();
                                                        this.rt.spawn(async move {
                                                            if let Ok(Ok(dev)) = tokio::task::spawn_blocking(
                                                                crate::platform::camera::load_v4l2loopback,
                                                            )
                                                            .await
                                                            {
                                                                sys.push_log(format!(
                                                                    "camera: virtual webcam created at {}",
                                                                    dev.display()
                                                                ));
                                                                cam.set_loopback_device(Some(dev));
                                                            }
                                                        });
                                                    }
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
                                                .children([(30u32, 2000u32), (30, 6000), (60, 6000), (60, 12000)].into_iter().map(|(fps, br)| {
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
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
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
}
