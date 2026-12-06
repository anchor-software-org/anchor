//! Display streaming & virtual display builder views (per-peer and global topology).

use anchor_core::{DisplayMode, DisplaySessionState};
use anchor_sdk::PeerId;
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use super::theme::{self, spx as px};
use super::widgets::{display_state_label, list_row, primary_btn, quiet_btn, section_subhead, seg_btn};
use super::{ActiveInput, AnchorApp, VirtualOrientation, VirtualSizeMode};

impl AnchorApp {
    /// Shared Virtual Display builder matching the original Anchor v1 options:
    /// Match device vs Custom size, Device selector, Portrait/Landscape orientation,
    /// 0.25x/0.5x/Native/2x resolution scale, Match phone DPI compositor scale,
    /// custom Width × Height inputs, and live capture-load summary.
    pub(super) fn render_virtual_display_builder(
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
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.5))
                                    .text_color(theme::splash())
                                    .child(format!("{final_w} × {final_h}")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock())
                                    .child(match dpi_scale {
                                        Some(s) => format!("{load_label} · DPI {s:.2}×"),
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

    pub(super) fn render_peer_display_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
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

    pub(super) fn render_global_displays(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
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
}
