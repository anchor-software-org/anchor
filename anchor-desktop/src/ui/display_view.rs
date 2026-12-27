//! Display streaming & virtual display topology views (per-peer and global).

use anchor_core::{DisplayMode, DisplaySessionState, OutputInfo};
use anchor_sdk::PeerId;
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};

use super::text_input::text_input_box;
use super::theme::{self, spx as px};
use super::widgets::{
    display_state_label, joined_seg, panel_card, primary_btn, quiet_btn, seg_group, status_badge,
    toggle_pill,
};
use super::{ActiveInput, AnchorApp, VirtualOrientation, VirtualSizeMode};

struct ResolvedVirtualConfig {
    display_devices: Vec<(PeerId, String, anchor_core::PeerDisplayInfo)>,
    selected_device: Option<(PeerId, String, anchor_core::PeerDisplayInfo)>,
    effective_mode: VirtualSizeMode,
    final_w: u32,
    final_h: u32,
    dpi_scale: Option<f32>,
    is_heavy: bool,
    target_peer: Option<(PeerId, String)>,
}

/// Compute proportional pixel box sizes for a monitor in the spatial preview canvas.
fn proportional_box(w: u32, h: u32, px_per_unit: f32) -> (f32, f32) {
    let aspect = (w as f32 / h.max(1) as f32).clamp(0.42, 2.6);
    let raw_h = (h as f32 * px_per_unit).clamp(96.0, 156.0);
    let bw = (raw_h * aspect).clamp(84.0, 250.0);
    let bh = (bw / aspect).clamp(84.0, 156.0);
    (bw, bh)
}

impl AnchorApp {
    fn resolve_virtual_config(
        &self,
        fixed_peer: Option<PeerId>,
        dstate: &anchor_core::DisplayState,
    ) -> ResolvedVirtualConfig {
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
                    .text()
                    .parse::<u32>()
                    .unwrap_or(1920)
                    .clamp(64, 7680)
                    & !1;
                let h = self
                    .virtual_height_draft
                    .text()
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

        let target_peer = fixed_peer
            .and_then(|pid| {
                peers
                    .iter()
                    .find(|p| p.id == pid)
                    .map(|p| (p.id, p.display_name.clone()))
            })
            .or_else(|| {
                selected_device
                    .as_ref()
                    .map(|(id, name, _)| (*id, name.clone()))
            })
            .or_else(|| {
                peers
                    .iter()
                    .find(|p| matches!(p.connection, anchor_sdk::PeerConnectionState::Connected { .. }))
                    .map(|p| (p.id, p.display_name.clone()))
            });

        let pixels = final_w as u64 * final_h as u64;
        ResolvedVirtualConfig {
            display_devices,
            selected_device,
            effective_mode,
            final_w,
            final_h,
            dpi_scale,
            is_heavy: pixels > 3_000_000,
            target_peer,
        }
    }

    fn render_topology_canvas(
        outputs: &[OutputInfo],
        active_outputs: &[(String, bool)],
        cfg: &ResolvedVirtualConfig,
        virtual_supported: bool,
    ) -> gpui::Div {
        let max_h = outputs
            .iter()
            .map(|o| o.height)
            .chain(virtual_supported.then_some(cfg.final_h))
            .max()
            .unwrap_or(1080)
            .max(1) as f32;
        let px_per_unit = (156.0 / max_h).min(0.11);

        let staged_name = cfg
            .selected_device
            .as_ref()
            .map(|(_, name, _)| name.clone())
            .unwrap_or_else(|| "Virtual".into());
        let (stage_w, stage_h) = proportional_box(cfg.final_w, cfg.final_h, px_per_unit);

        div()
            .w_full()
            .min_h(px(210.0))
            .p(px(24.0))
            .bg(theme::ink())
            .border_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .overflow_hidden()
            .children(outputs.iter().map(|o| {
                let (bw, bh) = proportional_box(o.width, o.height, px_per_unit);
                let is_live = active_outputs
                    .iter()
                    .any(|(name, live)| name == &o.id.0 && *live);
                let border = if is_live {
                    theme::green()
                } else if o.is_virtual {
                    theme::sky()
                } else {
                    theme::border()
                };
                div()
                    .w(px(bw))
                    .h(px(bh))
                    .flex_none()
                    .p(px(10.0))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .justify_between()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::splash())
                                    .child(o.name.clone()),
                            )
                            .when(is_live, |el| {
                                el.child(status_badge("Live", theme::green()))
                            }),
                    )
                    .child(
                        div()
                            .font_family("IBM Plex Mono")
                            .text_size(px(10.5))
                            .text_color(theme::rock_highlight())
                            .whitespace_nowrap()
                            .child(format!("{}×{} · {} Hz", o.width, o.height, o.refresh_mhz / 1000)),
                    )
            }))
            // Staged virtual display preview (only when compositor supports virtual outputs)
            .when(virtual_supported, |el| {
                el.child(
                    div()
                        .w(px(stage_w))
                        .h(px(stage_h))
                        .flex_none()
                        .p(px(10.0))
                        .bg(gpui::rgba(0x5b9bea0a))
                        .border_1()
                        .border_dashed()
                        .border_color(gpui::rgba(0x5b9beaa8))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .overflow_hidden()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_family("IBM Plex Mono")
                                .text_size(px(10.5))
                                .text_color(theme::sky())
                                .child("+ Preview"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(11.0))
                                        .text_color(theme::rock_highlight())
                                        .child(staged_name),
                                )
                                .child(
                                    div()
                                        .font_family("IBM Plex Mono")
                                        .text_size(px(10.5))
                                        .text_color(theme::rock_highlight())
                                        .whitespace_nowrap()
                                        .child(format!("{}×{}", cfg.final_w, cfg.final_h)),
                                ),
                        )
                        .child(
                            div()
                                .font_family("IBM Plex Mono")
                                .text_size(px(9.5))
                                .text_color(theme::rock())
                                .whitespace_nowrap()
                                .child("Not created"),
                        ),
                )
            })
    }

    fn render_builder_panel(
        &self,
        fixed_peer: Option<PeerId>,
        cfg: &ResolvedVirtualConfig,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let match_label = cfg
            .selected_device
            .as_ref()
            .map(|(_, name, _)| format!("Match {name}"))
            .unwrap_or_else(|| "Match device".into());

        let w_focused = self.active_input == ActiveInput::VirtualWidth;
        let h_focused = self.active_input == ActiveInput::VirtualHeight;
        let match_dpi = self.match_phone_dpi;
        let final_w = cfg.final_w;
        let final_h = cfg.final_h;
        let dpi_scale = cfg.dpi_scale;
        let target_peer = cfg.target_peer.clone();

        panel_card("New virtual display")
            .flex_1()
            .justify_between()
            // Body
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    // Mode
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(82.0))
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(theme::rock_highlight())
                                    .child("Mode"),
                            )
                            .child(
                                seg_group()
                                    .child(
                                        joined_seg(
                                            "vd-mode-dev",
                                            &match_label,
                                            cfg.effective_mode == VirtualSizeMode::Device,
                                            false,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.virtual_size_mode = VirtualSizeMode::Device;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        joined_seg(
                                            "vd-mode-custom",
                                            "Custom",
                                            cfg.effective_mode == VirtualSizeMode::Custom,
                                            true,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.virtual_size_mode = VirtualSizeMode::Custom;
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    // Device mode vs Custom mode rows
                    .child(if cfg.effective_mode == VirtualSizeMode::Device {
                        let sel_id = cfg.selected_device.as_ref().map(|(id, _, _)| *id);
                        let dev_count = cfg.display_devices.len();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .when(fixed_peer.is_none() && dev_count > 1, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(12.0))
                                        .child(
                                            div()
                                                .w(px(82.0))
                                                .flex_none()
                                                .text_size(px(12.0))
                                                .text_color(theme::rock_highlight())
                                                .child("Device"),
                                        )
                                        .child(seg_group().children(
                                            cfg.display_devices.iter().enumerate().map(
                                                |(idx, (id, name, _))| {
                                                    let pid = *id;
                                                    joined_seg(
                                                        SharedString::from(format!(
                                                            "vd-dev-{:02x}",
                                                            pid.0[0]
                                                        )),
                                                        name,
                                                        sel_id == Some(pid),
                                                        idx + 1 == dev_count,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.virtual_device_id = Some(pid);
                                                        cx.notify();
                                                    }))
                                                },
                                            ),
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .w(px(82.0))
                                            .flex_none()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock_highlight())
                                            .child("Orientation"),
                                    )
                                    .child(
                                        seg_group()
                                            .child(
                                                joined_seg(
                                                    "vd-ori-portrait",
                                                    "Portrait",
                                                    self.virtual_orientation
                                                        == VirtualOrientation::Portrait,
                                                    false,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.virtual_orientation =
                                                        VirtualOrientation::Portrait;
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                joined_seg(
                                                    "vd-ori-landscape",
                                                    "Landscape",
                                                    self.virtual_orientation
                                                        == VirtualOrientation::Landscape,
                                                    true,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.virtual_orientation =
                                                        VirtualOrientation::Landscape;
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
                                            .w(px(82.0))
                                            .flex_none()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock_highlight())
                                            .child("Scale"),
                                    )
                                    .child(seg_group().children(
                                        [0.25f32, 0.5, 1.0, 2.0].into_iter().enumerate().map(
                                            |(idx, sc)| {
                                                let label = if (sc - 1.0).abs() < 0.01 {
                                                    "Native".to_string()
                                                } else {
                                                    format!("{sc}×")
                                                };
                                                joined_seg(
                                                    SharedString::from(format!(
                                                        "vd-sc-{}",
                                                        (sc * 100.0) as u32
                                                    )),
                                                    &label,
                                                    (self.virtual_scale - sc).abs() < 0.01,
                                                    idx == 3,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.virtual_scale = sc;
                                                    cx.notify();
                                                }))
                                            },
                                        ),
                                    )),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .w(px(82.0))
                                            .flex_none()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock_highlight())
                                            .child("Size"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                text_input_box(
                                                    "vd-width-in",
                                                    &self.virtual_width_draft,
                                                    "1920",
                                                    w_focused,
                                                    true,
                                                )
                                                .w(px(84.0))
                                                .bg(theme::ink())
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        |this, event: &MouseDownEvent, window, cx| {
                                                            this.active_input =
                                                                ActiveInput::VirtualWidth;
                                                            this.virtual_width_draft
                                                                .handle_mouse_down(event);
                                                            window.focus(&this.focus_handle);
                                                            cx.notify();
                                                        },
                                                    ),
                                                )
                                                .on_mouse_move(cx.listener(
                                                    |this, event: &MouseMoveEvent, _window, cx| {
                                                        if this.active_input
                                                            == ActiveInput::VirtualWidth
                                                            && this
                                                                .virtual_width_draft
                                                                .handle_mouse_move(event)
                                                        {
                                                            cx.notify();
                                                        }
                                                    },
                                                )),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme::rock())
                                                    .child("×"),
                                            )
                                            .child(
                                                text_input_box(
                                                    "vd-height-in",
                                                    &self.virtual_height_draft,
                                                    "1080",
                                                    h_focused,
                                                    true,
                                                )
                                                .w(px(84.0))
                                                .bg(theme::ink())
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        |this, event: &MouseDownEvent, window, cx| {
                                                            this.active_input =
                                                                ActiveInput::VirtualHeight;
                                                            this.virtual_height_draft
                                                                .handle_mouse_down(event);
                                                            window.focus(&this.focus_handle);
                                                            cx.notify();
                                                        },
                                                    ),
                                                )
                                                .on_mouse_move(cx.listener(
                                                    |this, event: &MouseMoveEvent, _window, cx| {
                                                        if this.active_input
                                                            == ActiveInput::VirtualHeight
                                                            && this
                                                                .virtual_height_draft
                                                                .handle_mouse_move(event)
                                                        {
                                                            cx.notify();
                                                        }
                                                    },
                                                )),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(div().w(px(82.0)).flex_none())
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(4.0))
                                            .children(
                                                [(1280u32, 720u32), (1920, 1080), (2560, 1440)]
                                                    .into_iter()
                                                    .map(|(pw, ph)| {
                                                        quiet_btn(
                                                            SharedString::from(format!(
                                                                "vd-pre-{pw}x{ph}"
                                                            )),
                                                            &format!("{pw}×{ph}"),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.virtual_width_draft
                                                                    .set(pw.to_string());
                                                                this.virtual_height_draft
                                                                    .set(ph.to_string());
                                                                cx.notify();
                                                            },
                                                        ))
                                                    }),
                                            ),
                                    ),
                            )
                            .into_any_element()
                    })
                    // Dedicated Match DPI toggle row (separated from Mode)
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(7.0))
                            .bg(theme::ink())
                            .border_1()
                            .border_color(theme::border())
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme::splash())
                                    .child(match dpi_scale {
                                        Some(s) => format!("Match DPI ({s:.2}×)"),
                                        None => "Match DPI".to_string(),
                                    }),
                            )
                            .child(
                                toggle_pill("vd-match-dpi", match_dpi).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.match_phone_dpi = !this.match_phone_dpi;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            // Footer
            .child(
                div()
                    .px(px(16.0))
                    .py(px(11.0))
                    .border_t_1()
                    .border_color(theme::border())
                    .bg(theme::ink())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .font_family("IBM Plex Mono")
                                    .text_size(px(12.5))
                                    .text_color(theme::splash())
                                    .child(format!("{final_w} × {final_h}")),
                            )
                            .when(cfg.is_heavy, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(theme::warning())
                                        .child("Heavy load"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(fixed_peer.is_none() && target_peer.is_some(), |el| {
                                el.child(quiet_btn("vd-create-only-btn", "Create only").on_click(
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
                                ))
                            })
                            .child(match target_peer {
                                Some((pid, _)) => primary_btn(
                                    "vd-extend-btn",
                                    if fixed_peer.is_some() {
                                        "Extend"
                                    } else {
                                        "Create & Extend"
                                    },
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
                                            Err(err) => sys.push_log(format!(
                                                "extend display failed: {err}"
                                            )),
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
                    ),
            )
    }

    fn render_outputs_panel(
        &self,
        dstate: &anchor_core::DisplayState,
        fixed_peer: Option<PeerId>,
        target_peer: Option<(PeerId, String)>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let peers = self.core.peers.peers();
        let peer_name = |pid: PeerId| -> String {
            peers
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.display_name.clone())
                .unwrap_or_else(|| format!("{:02x}{:02x}", pid.0[0], pid.0[1]))
        };

        let viewers: Vec<_> = dstate
            .viewers()
            .into_iter()
            .filter(|v| fixed_peer.is_none_or(|pid| v.peer == pid))
            .collect();

        // Anyone on an output that isn't listed yet (e.g., still starting up)
        let extra_viewers: Vec<_> = viewers
            .iter()
            .filter(|v| !dstate.outputs.iter().any(|o| o.id == v.output))
            .cloned()
            .collect();

        panel_card("Outputs").flex_1().child(
                div()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(dstate.outputs.iter().map(|o| {
                        let oid = o.id.clone();
                        let watching: Vec<_> =
                            viewers.iter().filter(|v| v.output == o.id).cloned().collect();
                        let is_live =
                            watching.iter().any(|v| v.state == DisplaySessionState::Live);
                        let target_watching = target_peer
                            .as_ref()
                            .is_some_and(|(pid, _)| watching.iter().any(|v| v.peer == *pid));
                        let who = watching
                            .iter()
                            .map(|v| {
                                format!("{} → {}", display_state_label(&v.state), peer_name(v.peer))
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        let meta = match watching.len() {
                            1.. => format!("{}×{} · {who}", o.width, o.height),
                            0 => format!(
                                "{}×{} @ {} Hz{}",
                                o.width,
                                o.height,
                                o.refresh_mhz / 1000,
                                if o.is_virtual { " · Virtual" } else { "" }
                            ),
                        };

                        div()
                            .px(px(12.0))
                            .py(px(10.0))
                            .bg(theme::ink())
                            .border_1()
                            .border_color(if is_live {
                                theme::green()
                            } else {
                                theme::border()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .font_family("IBM Plex Mono")
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::splash())
                                            .child(o.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .font_family("IBM Plex Mono")
                                            .text_size(px(11.0))
                                            .text_color(if is_live {
                                                theme::green()
                                            } else {
                                                theme::rock_highlight()
                                            })
                                            .child(meta),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .children(watching.iter().enumerate().map(|(n, v)| {
                                        let pid = v.peer;
                                        let label = if watching.len() > 1 {
                                            format!("Stop {}", peer_name(pid))
                                        } else {
                                            "Stop".to_string()
                                        };
                                        quiet_btn(
                                            SharedString::from(format!("disp-stop-{}-{n}", o.name)),
                                            &label,
                                        )
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            let d = this.core.display.clone();
                                            this.rt.spawn(async move {
                                                let _ = d.stop_viewer(pid).await;
                                            });
                                        }))
                                    }))
                                    .when(!target_watching, |el| {
                                        el.when_some(target_peer.clone(), |el, (pid, pname)| {
                                            let out_for_mir = oid.clone();
                                            let btn_label = if o.is_virtual {
                                                if fixed_peer.is_some() {
                                                    "Stream".to_string()
                                                } else {
                                                    format!("Stream to {pname}")
                                                }
                                            } else if fixed_peer.is_some() {
                                                "Mirror".to_string()
                                            } else {
                                                format!("Mirror to {pname}")
                                            };
                                            el.child(
                                                quiet_btn(
                                                    SharedString::from(format!(
                                                        "disp-mir-{}",
                                                        o.name
                                                    )),
                                                    &btn_label,
                                                )
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    let d = this.core.display.clone();
                                                    let output = out_for_mir.clone();
                                                    this.rt.spawn(async move {
                                                        let _ = d
                                                            .start_session(
                                                                pid,
                                                                DisplayMode::Mirror { output },
                                                            )
                                                            .await;
                                                    });
                                                })),
                                            )
                                        })
                                    })
                                    .when(o.is_virtual, |el| {
                                        let out_for_rm = oid.clone();
                                        el.child(
                                            quiet_btn(
                                                SharedString::from(format!(
                                                    "disp-rm-{}",
                                                    out_for_rm.0
                                                )),
                                                "Remove",
                                            )
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let d = this.core.display.clone();
                                                let remove_id = out_for_rm.clone();
                                                this.rt.spawn(async move {
                                                    let _ =
                                                        d.remove_virtual_output(remove_id).await;
                                                });
                                            })),
                                        )
                                    }),
                            )
                    }))
                    .children(extra_viewers.into_iter().map(|s| {
                        let pid = s.peer;
                        div()
                            .px(px(12.0))
                            .py(px(10.0))
                            .bg(theme::ink())
                            .border_1()
                            .border_color(theme::sky())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .font_family("IBM Plex Mono")
                                            .text_size(px(12.5))
                                            .text_color(theme::splash())
                                            .child(s.output.0.clone()),
                                    )
                                    .child(
                                        div()
                                            .font_family("IBM Plex Mono")
                                            .text_size(px(11.0))
                                            .text_color(theme::rock_highlight())
                                            .child(format!(
                                                "{} → {}",
                                                display_state_label(&s.state),
                                                peer_name(s.peer)
                                            )),
                                    ),
                            )
                            .child(
                                quiet_btn(
                                    SharedString::from(format!(
                                        "disp-stop-extra-{:02x?}",
                                        &pid.0[..4]
                                    )),
                                    "Stop",
                                )
                                .on_click(cx.listener(move |this, _, _, _| {
                                    let d = this.core.display.clone();
                                    this.rt.spawn(async move {
                                        let _ = d.stop_viewer(pid).await;
                                    });
                                })),
                            )
                    })),
            )
    }

    fn render_displays_workspace(
        &self,
        fixed_peer: Option<PeerId>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let dstate = self.core.display.state();
        let sys_env = self.core.system.state().env;
        let capture_supported = sys_env.screen_capture.is_usable();
        let virtual_supported = sys_env.virtual_displays.is_usable();
        let cfg = self.resolve_virtual_config(fixed_peer, &dstate);
        let active_outputs: Vec<(String, bool)> = dstate
            .viewers()
            .iter()
            .filter(|s| fixed_peer.is_none_or(|pid| s.peer == pid))
            .map(|s| (s.output.0.clone(), s.state == DisplaySessionState::Live))
            .collect();
        let live_metrics = fixed_peer.and_then(|pid| dstate.peer_metrics.get(&pid).cloned());

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.0))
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
            .child(Self::render_topology_canvas(
                &dstate.outputs,
                &active_outputs,
                &cfg,
                virtual_supported,
            ))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(16.0))
                    .child(if capture_supported {
                        self.render_outputs_panel(
                            &dstate,
                            fixed_peer,
                            cfg.target_peer.clone(),
                            cx,
                        )
                    } else {
                        panel_card("Screen sharing unavailable").flex_1().child(
                            div()
                                .p(px(16.0))
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme::rock_highlight())
                                        .child(format!(
                                            "Screen capture is unavailable on {}.",
                                            sys_env.compositor_label()
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme::rock())
                                        .child(
                                            sys_env
                                                .screen_capture
                                                .detail()
                                                .unwrap_or("No compatible capture backend was detected.")
                                                .to_string(),
                                        ),
                                ),
                        )
                    })
                    .child(if virtual_supported {
                        self.render_builder_panel(fixed_peer, &cfg, cx)
                    } else {
                        panel_card("Virtual displays unavailable").flex_1().child(
                                div()
                                    .p(px(16.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(theme::rock_highlight())
                                            .child(format!(
                                                "{} does not support creating virtual outputs.",
                                                sys_env.compositor_label()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme::rock())
                                            .child(
                                                sys_env
                                                    .virtual_displays
                                                    .detail()
                                                    .unwrap_or("Virtual displays are unavailable in this session.")
                                                    .to_string(),
                                            ),
                                    ),
                            )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_peer_display_tab(
        &self,
        peer_id: PeerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.render_displays_workspace(Some(peer_id), cx)
    }

    pub(super) fn render_global_displays(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.render_displays_workspace(None, cx)
    }
}
