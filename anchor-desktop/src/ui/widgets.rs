//! Shared quiet, flat UI primitives and status label helpers.

use anchor_core::{DisplaySessionState, OperationState};
use anchor_sdk::{LinkKind, PeerConnectionState};
use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder,
};

use super::icons;
use super::theme::{self, spx as px};

// ── Quiet, flat primitives (Taskias grammar, Anchor colors) ─────────────────

/// Collapse newlines/tabs and truncate to at most `max_chars` Unicode scalar values
/// with a trailing `…`, preventing arbitrarily long peer/media/clipboard text from
/// expanding GPUI flex containers past the viewport width.
pub(super) fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    let single: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = single.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

pub(super) fn list_row(
    title: String,
    meta: String,
    action: Option<gpui::AnyElement>,
) -> gpui::Div {
    let safe_title = truncate_ellipsis(&title, 72);
    let safe_meta = truncate_ellipsis(&meta, 96);
    div()
        .w_full()
        .min_w_0()
        .min_h(px(38.0))
        .px(px(6.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(theme::border())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .overflow_hidden()
        .hover(|s| s.bg(theme::surface()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_baseline()
                .gap(px(10.0))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(13.0))
                        .text_color(theme::splash())
                        .child(safe_title),
                )
                .when(!safe_meta.is_empty(), |el| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .text_color(theme::rock_highlight())
                            .child(safe_meta),
                    )
                }),
        )
        .children(action)
}

pub(super) fn primary_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(30.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(theme::sky())
        .bg(theme::sky())
        .text_size(px(12.0))
        .text_color(theme::ink())
        .cursor_pointer()
        .hover(|s| s.bg(theme::sky_hover()).border_color(theme::sky_hover()))
        .child(label.to_string())
}

pub(super) fn quiet_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(30.0))
        .px(px(11.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(theme::border())
        .bg(theme::ink())
        .text_size(px(12.0))
        .text_color(theme::splash_ring())
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
        .child(label.to_string())
}

pub(super) fn section_subhead(label: &str) -> gpui::Div {
    div()
        .pb(px(4.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::rock_highlight())
        .child(label.to_string())
}

pub(super) fn card(border_color: gpui::Rgba) -> gpui::Div {
    div()
        .p(px(12.0))
        .bg(theme::surface())
        .border_1()
        .border_color(border_color)
        .flex()
        .flex_col()
        .gap(px(8.0))
}

pub(super) fn empty_state(msg: impl Into<String>) -> gpui::Div {
    div()
        .text_size(px(12.5))
        .text_color(theme::rock())
        .child(msg.into())
}

pub(super) fn seg_btn(
    id: impl Into<gpui::ElementId>,
    label: &str,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(30.0))
        .px(px(11.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(if active { theme::sky() } else { theme::border() })
        .bg(if active {
            theme::water_mid()
        } else {
            theme::ink()
        })
        .text_size(px(12.0))
        .text_color(if active {
            theme::splash()
        } else {
            theme::rock_highlight()
        })
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
        .child(label.to_string())
}

/// Outer container for seamless joined segmented-control items (`joined_seg`).
pub(super) fn seg_group() -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .border_1()
        .border_color(theme::border())
        .bg(theme::ink())
}

/// Seamless joined segmented-control item (shared outer border, 2px sky bottom bar when active).
pub(super) fn joined_seg(
    id: impl Into<gpui::ElementId>,
    label: &str,
    active: bool,
    is_last: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .h(px(30.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(!is_last, |el| el.border_r_1().border_color(theme::border()))
        .bg(if active {
            theme::water_deep()
        } else {
            theme::ink()
        })
        .hover(|s| s.bg(theme::water_deep()))
        .text_size(px(12.0))
        .text_color(if active {
            theme::splash()
        } else {
            theme::rock_highlight()
        })
        .child(label.to_string())
        .when(active, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.0))
                    .bg(theme::sky()),
            )
        })
}

/// Compact 24px monospace `On` / `Off` bordered boolean toggle button.
pub(super) fn toggle_pill(
    id: impl Into<gpui::ElementId>,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(24.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(if on { theme::sky() } else { theme::border() })
        .bg(if on {
            theme::water_deep()
        } else {
            theme::surface()
        })
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()))
        .font_family("IBM Plex Mono")
        .text_size(px(11.0))
        .text_color(if on {
            theme::sky()
        } else {
            theme::rock_highlight()
        })
        .child(if on { "On" } else { "Off" })
}

/// Titled surface card with a 1px border and a bottom-bordered header bar.
pub(super) fn panel_card(title: &str) -> gpui::Div {
    div()
        .min_w_0()
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(16.0))
                .py(px(11.0))
                .border_b_1()
                .border_color(theme::border())
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::splash())
                .child(title.to_string()),
        )
}

/// Compact 1px bordered status badge.
pub(super) fn status_badge(label: impl Into<String>, color: gpui::Rgba) -> gpui::Div {
    div()
        .flex_none()
        .px(px(5.0))
        .py(px(1.0))
        .border_1()
        .border_color(color)
        .text_size(px(10.0))
        .text_color(color)
        .child(label.into())
}

pub(super) fn connection_label(state: &PeerConnectionState) -> &'static str {
    match state {
        PeerConnectionState::Connected { .. } => "Connected",
        PeerConnectionState::Connecting => "Connecting…",
        PeerConnectionState::Offline | PeerConnectionState::Disconnected => "Offline",
    }
}

pub(super) fn display_state_label(state: &DisplaySessionState) -> String {
    match state {
        DisplaySessionState::Starting => "Starting…".into(),
        DisplaySessionState::Live => "Live".into(),
        DisplaySessionState::Disconnected => "Disconnected".into(),
        DisplaySessionState::Error(e) => format!("Error: {e}"),
    }
}

pub(super) fn op_state_label(state: &OperationState) -> String {
    match state {
        OperationState::Queued => "Queued".into(),
        OperationState::Sent => "Sending…".into(),
        OperationState::Accepted => "Running…".into(),
        OperationState::Completed => "Done".into(),
        OperationState::OutcomeUnknown => "Disconnected (status unknown)".into(),
        OperationState::Failed { reason } => format!("Failed: {reason}"),
    }
}

pub(super) fn link_label(kind: &LinkKind) -> &'static str {
    match kind {
        LinkKind::UsbTether => "USB",
        LinkKind::LanWifi => "Wi-Fi",
        LinkKind::Overlay => "Network",
        LinkKind::Manual => "Direct",
        LinkKind::Bluetooth => "Bluetooth",
    }
}

pub(super) fn link_icon_path(kind: &LinkKind) -> &'static str {
    match kind {
        LinkKind::UsbTether => icons::IC_USB,
        LinkKind::LanWifi => icons::IC_WIFI,
        LinkKind::Overlay | LinkKind::Manual => icons::IC_GLOBE,
        LinkKind::Bluetooth => icons::IC_BLUETOOTH,
    }
}

pub(super) fn render_link_icons(links: &[LinkKind], size: f32, color: gpui::Rgba) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .children(
            links
                .iter()
                .map(|kind| icons::icon(link_icon_path(kind), size, color)),
        )
}

pub(super) fn icon_btn(
    id: impl Into<gpui::ElementId>,
    icon_path: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(30.0))
        .h(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(theme::border())
        .bg(theme::ink())
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()))
        .child(icons::icon(icon_path, 14.0, theme::splash_ring()))
}

pub(super) fn primary_icon_btn(
    id: impl Into<gpui::ElementId>,
    icon_path: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(34.0))
        .h(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(theme::sky())
        .bg(theme::sky())
        .cursor_pointer()
        .hover(|s| s.bg(theme::sky_hover()).border_color(theme::sky_hover()))
        .child(icons::icon(icon_path, 14.0, theme::ink()))
}

fn format_transfer_progress(done: u64, total: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let done_clamped = done.min(total) as f64;
    let total_f = total as f64;
    if total_f >= GB {
        format!("{:.2} / {:.2} GB", done_clamped / GB, total_f / GB)
    } else if total_f >= MB {
        format!("{:.1} / {:.1} MB", done_clamped / MB, total_f / MB)
    } else if total_f >= KB {
        format!("{:.0} / {:.0} KB", done_clamped / KB, total_f / KB)
    } else {
        format!("{done} / {total} B")
    }
}

pub(super) fn render_transfer_row(
    id_prefix: &str,
    t: &anchor_core::TransferRecord,
    shared_folder: &std::path::Path,
) -> gpui::Div {
    let in_progress = matches!(
        t.state,
        OperationState::Queued | OperationState::Sent | OperationState::Accepted
    );
    let subtitle = match &t.state {
        OperationState::Completed => String::new(),
        OperationState::Queued | OperationState::Sent | OperationState::Accepted => {
            if t.size_bytes > 0 {
                format_transfer_progress(t.bytes_done, t.size_bytes)
            } else if t.direction == anchor_core::TransferDirection::Receive {
                "Receiving…".into()
            } else {
                "Sending…".into()
            }
        }
        other => op_state_label(other),
    };

    if in_progress {
        let frac = if t.size_bytes > 0 {
            (t.bytes_done.min(t.size_bytes) as f32 / t.size_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        return div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(theme::border())
            .hover(|s| s.bg(theme::surface()))
            .child(
                div()
                    .min_h(px(38.0))
                    .px(px(6.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme::splash())
                                    .child(t.file_name.clone()),
                            )
                            .when(!subtitle.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(theme::rock_highlight())
                                        .child(subtitle),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(3.0))
                    .bg(theme::border())
                    .child(div().h_full().w(gpui::relative(frac)).bg(theme::sky())),
            );
    }

    let file_path = t
        .final_path
        .clone()
        .unwrap_or_else(|| shared_folder.join(&t.file_name));
    let folder_path = file_path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| shared_folder.to_path_buf());
    let file_exists = file_path.exists();
    let folder_exists = folder_path.exists();

    let actions = if t.state == OperationState::Completed && (file_exists || folder_exists) {
        let mut row = div().flex().items_center().gap(px(6.0));
        if folder_exists {
            let target = if file_exists {
                file_path.clone()
            } else {
                folder_path.clone()
            };
            row = row.child(
                icon_btn(
                    gpui::SharedString::from(format!("{id_prefix}-dir-{}", t.id.0)),
                    icons::IC_FOLDER,
                )
                .on_click(move |_, _, _| {
                    crate::platform::portal::open_path(&target, true);
                }),
            );
        }
        if file_exists {
            let fp = file_path.clone();
            row = row.child(
                icon_btn(
                    gpui::SharedString::from(format!("{id_prefix}-open-{}", t.id.0)),
                    icons::IC_ARROW_UP_RIGHT,
                )
                .on_click(move |_, _, _| {
                    crate::platform::portal::open_path(&fp, false);
                }),
            );
        }
        Some(row.into_any_element())
    } else {
        None
    };

    list_row(t.file_name.clone(), subtitle, actions)
}

#[cfg(test)]
mod tests {
    use super::truncate_ellipsis;

    #[test]
    fn truncate_ellipsis_handles_cjk_emoji_and_long_media_metadata() {
        assert_eq!(truncate_ellipsis("short", 10), "short");
        assert_eq!(truncate_ellipsis("line1\n  line2\tline3", 64), "line1 line2 line3");
        let long_jp = "Mai Sakurajima(CV:Asami Seto), Tomoe Koga(CV:Nao Toyama) · 【青春ブタ野郎はバニーガール先輩の夢を見ない】 不可思議のカルテ";
        let cut = truncate_ellipsis(long_jp, 32);
        assert!(cut.ends_with('…'));
        assert_eq!(cut.chars().count(), 33);
        let emoji = "✉️🎵🔥🚀✨🎉";
        assert_eq!(truncate_ellipsis(emoji, 3), "✉️🎵…");
    }
}
