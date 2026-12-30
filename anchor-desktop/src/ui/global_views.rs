//! Global workspace views: Devices, Clipboard, Transfers, Settings, and Logs.

use anchor_core::{CliAccess, LinkPriorityPolicy};
use anchor_sdk::{PeerConnectionState, PeerId, TrustState};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};

use super::text_input::text_input_box;
use super::theme::{self, spx as px};
use super::widgets::{
    empty_state, joined_seg, list_row, primary_btn, quiet_btn, render_transfer_row,
    section_subhead, seg_btn, seg_group, toggle_pill,
};
use super::{ActiveInput, AnchorApp, GlobalView};

impl AnchorApp {
    pub(super) fn camera_output_row(
        &self,
        cam: &anchor_core::CameraState,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::platform::camera::{OUTPUT_HEIGHT, OUTPUT_WIDTH};
        let device = match &cam.loopback_device {
            Some(path) if cam.has_v4l2() => format!("V4L2 · {}", path.display()),
            Some(_) => "PipeWire · Anchor Camera".into(),
            None => "Virtual webcam unavailable".into(),
        };
        let status = if cam.creating_loopback {
            "Creating V4L2 webcam…".into()
        } else if cam.loopback_device.is_none() {
            "Requires v4l2loopback or PipeWire".into()
        } else {
            let rate = if cam.source_peer.is_some() || cam.decoded_fps > 0 {
                format!("{} fps decoded", cam.decoded_fps)
            } else {
                "Ready".into()
            };
            format!("{OUTPUT_WIDTH}×{OUTPUT_HEIGHT} · {rate}")
        };
        let action = (!cam.has_v4l2() && !cam.creating_loopback).then(|| {
            quiet_btn("cam-load-v4l2", "Create V4L2 webcam")
                .on_click(cx.listener(|this, _, _, _| this.core.camera.request_loopback()))
                .into_any_element()
        });
        div()
            .flex()
            .flex_col()
            .child(list_row(device, status, action))
            .when_some(cam.loopback_error.clone(), |el, error| {
                el.child(div().text_size(px(12.0)).text_color(theme::splash()).child(error))
            })
    }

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
                    empty_state("No paired devices yet. Open Anchor on your phone to connect.")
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
                                                    .map(|l| l.label())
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
                                        primary_btn("g-clip-send-local", if crate::platform::clipboard::file_offer().is_some() {
                                            "Send image as file (>64 MiB)"
                                        } else { "Send desktop clipboard" })
                                            .on_click(cx.listener({
                                                let offer = crate::platform::clipboard::file_offer();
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
                                                    if let Some(file) = offer.clone() {
                                                        let files = this.core.files.clone();
                                                        this.rt.spawn(async move {
                                                            for peer in tgts {
                                                                let _ = files.send_files(peer, vec![file.path().to_owned()]).await;
                                                            }
                                                        });
                                                        return;
                                                    }
                                                    let c = this.core.clipboard.clone();
                                                    this.rt.spawn(async move {
                                                        if let Some(png) =
                                                            crate::platform::clipboard::get_local_clipboard_png()
                                                        {
                                                            let _ = c.send_png(png, &tgts).await;
                                                        } else if let Some(text) =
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
                        empty_state("Clipboard history is empty.").into_any_element()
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
                                let png_to_send = item.png.clone();
                                let send_targets = targets.clone();
                                let send_label = if send_targets.is_empty() {
                                    "Pick target above"
                                } else {
                                    "Send"
                                };
                                let text_to_copy = item.text.clone();
                                let png_to_copy = item.png.clone();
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
                                                    let p = png_to_copy.clone();
                                                    this.rt.spawn(async move {
                                                        if let Some(png) = p {
                                                            let _ = crate::platform::clipboard::set_local_clipboard_png(&png);
                                                        } else {
                                                            let _ = crate::platform::clipboard::set_local_clipboard(&t);
                                                        }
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
                                                    let p = png_to_send.clone();
                                                    let tgts = send_targets.clone();
                                                    this.rt.spawn(async move {
                                                        if let Some(png) = p {
                                                            let _ = c.send_png(png.to_vec(), &tgts).await;
                                                        } else {
                                                            let _ = c.send_text(t, &tgts).await;
                                                        }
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
                        empty_state("No file transfers yet.").into_any_element()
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
            GlobalView::Extensions => self.render_extensions_view(cx),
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
                                        "Window buttons".into(),
                                        "auto shows minimize/maximize/close when the compositor omits titlebars (e.g. GNOME)".into(),
                                        Some(
                                            div()
                                                .flex()
                                                .gap(px(6.0))
                                                .children(
                                                    [
                                                        (anchor_core::WindowControlsMode::Auto, "Auto"),
                                                        (anchor_core::WindowControlsMode::Always, "Always"),
                                                        (anchor_core::WindowControlsMode::Never, "Never"),
                                                    ]
                                                    .into_iter()
                                                    .map(|(mode, label)| {
                                                        let active = s.window_controls == mode;
                                                        let id = SharedString::from(format!("win-ctrl-{label}"));
                                                        let btn = if active {
                                                            primary_btn(id, label)
                                                        } else {
                                                            quiet_btn(id, label)
                                                        };
                                                        btn.on_click(cx.listener(move |this, _, _, _| {
                                                            this.core.system.update_settings(|cfg| {
                                                                cfg.window_controls = mode;
                                                            });
                                                        }))
                                                    }),
                                                )
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Command line".into(),
                                        "Let programs on this PC control Anchor with the anchor command".into(),
                                        Some(
                                            toggle_pill("set-cli", s.cli_access != CliAccess::Off)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    this.core.system.update_settings(|st| {
                                                        st.cli_access = match st.cli_access {
                                                            CliAccess::Off => CliAccess::Basic,
                                                            CliAccess::Basic => CliAccess::Off,
                                                        };
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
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
                                            seg_group()
                                                .child(
                                                    joined_seg(
                                                        "lp-usb",
                                                        "USB first",
                                                        s.link_priority == LinkPriorityPolicy::UsbFirst,
                                                        false,
                                                    )
                                                    .on_click(cx.listener(|this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.link_priority =
                                                                LinkPriorityPolicy::UsbFirst;
                                                        });
                                                    })),
                                                )
                                                .child(
                                                    joined_seg(
                                                        "lp-wifi",
                                                        "Wi-Fi first",
                                                        s.link_priority == LinkPriorityPolicy::WifiFirst,
                                                        true,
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
                                            toggle_pill("set-mdns", s.mdns_discovery)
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
                                            toggle_pill("set-usb", s.usb_probe_discovery)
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
                                        "Session".into(),
                                        format!(
                                            "{} · capture: {} · virtual displays: {}",
                                            sys.env.compositor_label(),
                                            sys.env.screen_capture.summary(),
                                            sys.env.virtual_displays.summary()
                                        ),
                                        None,
                                    ))
                                    .child(list_row(
                                        "Input & Clipboard".into(),
                                        format!(
                                            "pointer: {} · keyboard: {} · clipboard: {}",
                                            sys.env.pointer_input.summary(),
                                            sys.env.keyboard_input.summary(),
                                            sys.env.clipboard.summary()
                                        ),
                                        None,
                                    ))
                                    .child(list_row(
                                        "Target FPS".into(),
                                        String::new(),
                                        Some(
                                            seg_group()
                                                .children([30u32, 60, 120].into_iter().enumerate().map(|(idx, fps)| {
                                                    joined_seg(
                                                        SharedString::from(format!("fps-{fps}")),
                                                        &format!("{fps}"),
                                                        s.encode_fps == fps,
                                                        idx == 2,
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
                                            seg_group()
                                                .children([10u32, 20, 30].into_iter().enumerate().map(|(idx, mbps)| {
                                                    joined_seg(
                                                        SharedString::from(format!("br-{mbps}")),
                                                        &format!("{mbps}M"),
                                                        s.encode_bitrate_mbps == mbps,
                                                        idx == 2,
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
                                        "Low CPU streaming".into(),
                                        "Send each frame as a batch. Applies to new streams.".into(),
                                        Some(
                                            toggle_pill("set-batch-display", s.batch_display_datagrams)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    this.core.system.update_settings(|st| {
                                                        st.batch_display_datagrams = !st.batch_display_datagrams;
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Rate control".into(),
                                        "Applies to new streams.".into(),
                                        Some(
                                            seg_group()
                                                .children(["VBR", "CBR"].into_iter().enumerate().map(|(idx, rc)| {
                                                    joined_seg(
                                                        SharedString::from(format!("rc-{rc}")),
                                                        rc,
                                                        s.rate_control == rc,
                                                        idx == 1,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.rate_control = rc.into();
                                                        });
                                                    }))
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
                                            toggle_pill("set-bt-auto-audio", s.bt_auto_route_audio)
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.core.system.update_settings(|st| {
                                                    st.bt_auto_route_audio = !st.bt_auto_route_audio;
                                                });
                                            }))
                                            .into_any_element(),
                                        ),
                                    ))
                                    .child(self.camera_output_row(&cam, cx))
                                    .child(list_row(
                                        "Auto-create virtual webcam".into(),
                                        "Load V4L2 on launch · may request administrator approval".into(),
                                        Some(
                                            toggle_pill("set-cam-auto", s.camera_auto_load)
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    let next = !this.core.system.state().settings.camera_auto_load;
                                                    this.core.system.update_settings(|st| {
                                                        st.camera_auto_load = next;
                                                    });
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Camera stream target".into(),
                                        format!("{} fps · {} kbps", cam.fps, cam.bitrate_kbps),
                                        Some(
                                            seg_group()
                                                .children([(30u32, 2000u32), (30, 6000), (60, 6000), (60, 12000)].into_iter().enumerate().map(|(idx, (fps, br))| {
                                                    joined_seg(
                                                        SharedString::from(format!("cam-{fps}-{br}")),
                                                        &format!("{fps} fps/{}M", br / 1000),
                                                        cam.fps == fps && cam.bitrate_kbps == br,
                                                        idx == 3,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.camera.set_stream_params(fps, br);
                                                    }))
                                                }))
                                                .into_any_element(),
                                        ),
                                    ))
                                    .child(list_row(
                                        "Largest file to receive".into(),
                                        "Larger files are refused. So are files that don't fit on the disk.".into(),
                                        Some(
                                            seg_group()
                                                .children([1u32, 5, 20, 100].into_iter().enumerate().map(|(idx, gib)| {
                                                    joined_seg(
                                                        SharedString::from(format!("max-receive-{gib}")),
                                                        &format!("{gib} GiB"),
                                                        s.max_receive_gib == gib,
                                                        idx == 3,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.core.system.update_settings(|st| {
                                                            st.max_receive_gib = gib;
                                                        });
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
                let query = self.log_search.text().trim().to_lowercase();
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
                                text_input_box(
                                    "log-search-box",
                                    &self.log_search,
                                    "Filter logs… (type to search, Esc to clear)",
                                    search_focused,
                                    true,
                                )
                                .flex_1()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                        this.active_input = ActiveInput::LogSearch;
                                        this.log_search.handle_mouse_down(event);
                                        window.focus(&this.focus_handle, cx);
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_move(cx.listener(
                                    |this, event: &MouseMoveEvent, _window, cx| {
                                        if this.active_input == ActiveInput::LogSearch
                                            && this.log_search.handle_mouse_move(event)
                                        {
                                            cx.notify();
                                        }
                                    },
                                )),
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
                        empty_state(if query.is_empty() {
                            "Waiting for events…".to_string()
                        } else {
                            format!("No logs matching \"{}\".", self.log_search.text())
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
