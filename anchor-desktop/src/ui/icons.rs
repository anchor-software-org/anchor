//! Embedded Zed-style line-art SVG icons shared verbatim with the Android app.
//!
//! All SVGs are compiled into the binary via `include_bytes!` so desktop release
//! builds and AppImages have zero runtime filesystem dependency.

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use gpui::{
    AnyElement, AssetSource, Image, ImageFormat, Img, IntoElement, Result, Rgba, SharedString,
    Styled, StyledImage, Svg, img, svg,
};

use crate::ui::theme::spx as px;

static ANCHOR_LOGO_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();

/// Your one canonical Anchor logo (`assets/icons/anchor_logo_ui.png`, pre-filtered
/// 40×40 Lanczos3 from `anchor_logo_transparent.png` so thin strokes stay crisp at 16–20px).
pub fn anchor_logo(size: f32) -> Img {
    let data = ANCHOR_LOGO_IMAGE
        .get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../assets/icons/anchor_logo_ui.png").to_vec(),
            ))
        })
        .clone();
    img(data)
        .w(px(size))
        .h(px(size))
        .object_fit(gpui::ObjectFit::Contain)
        .flex_none()
}

/// Renders `anchor_logo` when `path == IC_ANCHOR`, or a tinted Zed-style SVG otherwise.
pub fn icon_el(path: &'static str, size: f32, color: Rgba) -> AnyElement {
    if path == IC_ANCHOR {
        anchor_logo(size).into_any_element()
    } else {
        icon(path, size, color).into_any_element()
    }
}

pub const IC_ANCHOR: &str = "icons/ic_anchor.svg";
pub const IC_ARROW_BACK: &str = "icons/ic_arrow_back.svg";
pub const IC_BELL: &str = "icons/ic_bell.svg";
pub const IC_CAMERA: &str = "icons/ic_camera.svg";
pub const IC_CAMERA_FLIP: &str = "icons/ic_camera_flip.svg";
pub const IC_CHEVRON_DOWN: &str = "icons/ic_chevron_down.svg";
pub const IC_CHEVRON_RIGHT: &str = "icons/ic_chevron_right.svg";
pub const IC_CLIPBOARD: &str = "icons/ic_clipboard.svg";
pub const IC_CLOSE: &str = "icons/ic_close.svg";
pub const IC_FILE_IMAGE: &str = "icons/ic_file_image.svg";
pub const IC_FILE_TEXT: &str = "icons/ic_file_text.svg";
pub const IC_FILE_VIDEO: &str = "icons/ic_file_video.svg";
pub const IC_FOLDER: &str = "icons/ic_folder.svg";
pub const IC_LINK_OFF: &str = "icons/ic_link_off.svg";
pub const IC_MENU: &str = "icons/ic_menu.svg";
pub const IC_MESSAGE: &str = "icons/ic_message.svg";
pub const IC_MONITOR: &str = "icons/ic_monitor.svg";
pub const IC_MOUSE_POINTER: &str = "icons/ic_mouse_pointer.svg";
pub const IC_MUSIC: &str = "icons/ic_music.svg";
pub const IC_PALETTE: &str = "icons/ic_palette.svg";
pub const IC_PAUSE: &str = "icons/ic_pause.svg";
pub const IC_PLAY: &str = "icons/ic_play.svg";
pub const IC_SAILBOAT: &str = "icons/ic_sailboat.svg";
pub const IC_SEND: &str = "icons/ic_send.svg";
pub const IC_SKIP_NEXT: &str = "icons/ic_skip_next.svg";
pub const IC_SKIP_PREV: &str = "icons/ic_skip_prev.svg";
pub const IC_SLIDERS: &str = "icons/ic_sliders.svg";
pub const IC_TERMINAL: &str = "icons/ic_terminal.svg";
pub const IC_TRASH: &str = "icons/ic_trash.svg";

const EMBEDDED_ICONS: &[(&str, &[u8])] = &[
    (IC_ANCHOR, include_bytes!("../../assets/icons/ic_anchor.svg")),
    (IC_ARROW_BACK, include_bytes!("../../assets/icons/ic_arrow_back.svg")),
    (IC_BELL, include_bytes!("../../assets/icons/ic_bell.svg")),
    (IC_CAMERA, include_bytes!("../../assets/icons/ic_camera.svg")),
    (IC_CAMERA_FLIP, include_bytes!("../../assets/icons/ic_camera_flip.svg")),
    (IC_CHEVRON_DOWN, include_bytes!("../../assets/icons/ic_chevron_down.svg")),
    (IC_CHEVRON_RIGHT, include_bytes!("../../assets/icons/ic_chevron_right.svg")),
    (IC_CLIPBOARD, include_bytes!("../../assets/icons/ic_clipboard.svg")),
    (IC_CLOSE, include_bytes!("../../assets/icons/ic_close.svg")),
    (IC_FILE_IMAGE, include_bytes!("../../assets/icons/ic_file_image.svg")),
    (IC_FILE_TEXT, include_bytes!("../../assets/icons/ic_file_text.svg")),
    (IC_FILE_VIDEO, include_bytes!("../../assets/icons/ic_file_video.svg")),
    (IC_FOLDER, include_bytes!("../../assets/icons/ic_folder.svg")),
    (IC_LINK_OFF, include_bytes!("../../assets/icons/ic_link_off.svg")),
    (IC_MENU, include_bytes!("../../assets/icons/ic_menu.svg")),
    (IC_MESSAGE, include_bytes!("../../assets/icons/ic_message.svg")),
    (IC_MONITOR, include_bytes!("../../assets/icons/ic_monitor.svg")),
    (IC_MOUSE_POINTER, include_bytes!("../../assets/icons/ic_mouse_pointer.svg")),
    (IC_MUSIC, include_bytes!("../../assets/icons/ic_music.svg")),
    (IC_PALETTE, include_bytes!("../../assets/icons/ic_palette.svg")),
    (IC_PAUSE, include_bytes!("../../assets/icons/ic_pause.svg")),
    (IC_PLAY, include_bytes!("../../assets/icons/ic_play.svg")),
    (IC_SAILBOAT, include_bytes!("../../assets/icons/ic_sailboat.svg")),
    (IC_SEND, include_bytes!("../../assets/icons/ic_send.svg")),
    (IC_SKIP_NEXT, include_bytes!("../../assets/icons/ic_skip_next.svg")),
    (IC_SKIP_PREV, include_bytes!("../../assets/icons/ic_skip_prev.svg")),
    (IC_SLIDERS, include_bytes!("../../assets/icons/ic_sliders.svg")),
    (IC_TERMINAL, include_bytes!("../../assets/icons/ic_terminal.svg")),
    (IC_TRASH, include_bytes!("../../assets/icons/ic_trash.svg")),
];

/// GPUI asset source serving Anchor's compiled-in SVG icons.
pub struct AnchorAssets;

impl AssetSource for AnchorAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(EMBEDDED_ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        Ok(EMBEDDED_ICONS
            .iter()
            .filter(|(p, _)| prefix.is_empty() || p.starts_with(prefix))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// Render an embedded Anchor SVG icon at `size` px tinted with `color`.
pub fn icon(path: &'static str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_icons_load_as_valid_svgs() {
        let assets = AnchorAssets;
        let listed = assets.list("icons").expect("list icons");
        assert_eq!(listed.len(), EMBEDDED_ICONS.len());
        assert_eq!(listed.len(), 29);

        for (path, _) in EMBEDDED_ICONS {
            let bytes = assets
                .load(path)
                .expect("load icon")
                .expect("icon must exist");
            let text = std::str::from_utf8(&bytes).expect("utf-8 svg");
            assert!(
                text.starts_with("<svg ") && text.contains("viewBox=\"0 0 24 24\""),
                "invalid svg header for {path}"
            );
            assert!(
                text.contains("currentColor"),
                "svg {path} should use currentColor for GPUI tinting"
            );
        }
    }
}
