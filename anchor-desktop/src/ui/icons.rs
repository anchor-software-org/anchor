//! Embedded Zed-style line-art SVG icons shared verbatim with the Android app.
//!
//! All SVGs are compiled into the binary via `include_bytes!` so desktop release
//! builds and AppImages have zero runtime filesystem dependency.

use std::{
    borrow::Cow,
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    io::Cursor,
    sync::{Arc, Mutex, OnceLock},
};

use gpui::{
    AnyElement, AssetSource, Image, ImageFormat, IntoElement, Result, Rgba, SharedString, Styled,
    Svg, svg,
};

use crate::ui::theme::{self, spx as px};

static NOTIF_ICON_CACHE: OnceLock<Mutex<HashMap<u64, Arc<Image>>>> = OnceLock::new();

/// Downscale and cache a notification app icon PNG using Lanczos3 at 48×48 (2× HiDPI
/// for a 24×24 logical slot) so thin strokes stay smooth instead of aliasing in GPUI.
pub fn cached_notification_icon(png_bytes: &[u8]) -> Option<Arc<Image>> {
    if png_bytes.is_empty() {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    png_bytes.hash(&mut hasher);
    let key = hasher.finish();

    let cache = NOTIF_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }

    let final_bytes = match image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
    {
        Ok(decoded) if decoded.width() > 48 || decoded.height() > 48 => {
            let resized = decoded.resize(48, 48, image::imageops::FilterType::Lanczos3);
            let mut out = Vec::new();
            if resized
                .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
                .is_ok()
            {
                out
            } else {
                png_bytes.to_vec()
            }
        }
        _ => png_bytes.to_vec(),
    };

    let arc = Arc::new(Image::from_bytes(ImageFormat::Png, final_bytes));
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 128 {
            guard.clear();
        }
        guard.insert(key, arc.clone());
    }
    Some(arc)
}

/// Your one canonical Anchor logo (`assets/icons/anchor_logo.svg`, traced 1:1 from
/// `anchor_logo_transparent.png` with `currentColor` so it scales cleanly at any
/// UI zoom level and tints live with `theme::app_icon()`).
pub fn anchor_logo(size: f32) -> Svg {
    icon(IC_ANCHOR, size, theme::app_icon())
}

/// Renders any embedded Anchor SVG icon tinted with `color`.
pub fn icon_el(path: &'static str, size: f32, color: Rgba) -> AnyElement {
    icon(path, size, color).into_any_element()
}

/// Resolve a semantic extension icon name to a built-in embedded SVG icon.
pub fn extension_svg_path(icon_name: &str) -> &'static str {
    match icon_name.trim().to_ascii_lowercase().as_str() {
        "bell" | "notif" | "notifications" => IC_BELL,
        "bluetooth" | "ble" => IC_BLUETOOTH,
        "camera" | "video" => IC_CAMERA,
        "clipboard" | "copy" => IC_CLIPBOARD,
        "folder" | "files" => IC_FOLDER,
        "globe" | "web" | "home" => IC_GLOBE,
        "message" | "chat" => IC_MESSAGE,
        "monitor" | "display" | "screen" => IC_MONITOR,
        "mouse" | "pointer" => IC_MOUSE_POINTER,
        "music" | "audio" | "media" => IC_MUSIC,
        "palette" | "color" | "lightbulb" | "light" | "lamp" => IC_PALETTE,
        "phone" | "call" | "calls" => IC_PHONE,
        "play" | "power" | "bolt" => IC_PLAY,
        "send" => IC_SEND,
        "sliders" | "controls" | "mixer" => IC_SLIDERS,
        "terminal" | "shell" | "cpu" | "code" => IC_TERMINAL,
        "usb" => IC_USB,
        "wifi" | "network" => IC_WIFI,
        _ => IC_SLIDERS,
    }
}

/// Renders an extension icon: uses the custom PNG icon if provided in
/// `manifest.json`, otherwise renders the mapped semantic SVG icon tinted with
/// `color`.
pub fn extension_icon_el(icon_name: &str, icon_png: &[u8], size: f32, color: Rgba) -> AnyElement {
    if let Some(img_arc) = cached_notification_icon(icon_png) {
        return gpui::img(img_arc)
            .w(px(size))
            .h(px(size))
            .flex_none()
            .into_any_element();
    }
    icon_el(extension_svg_path(icon_name), size, color)
}

pub const IC_ANCHOR: &str = "icons/anchor_logo.svg";
pub const IC_ARROW_BACK: &str = "icons/ic_arrow_back.svg";
pub const IC_ARROW_UP_RIGHT: &str = "icons/ic_arrow_up_right.svg";
pub const IC_BELL: &str = "icons/ic_bell.svg";
pub const IC_BLUETOOTH: &str = "icons/ic_bluetooth.svg";
pub const IC_CAMERA: &str = "icons/ic_camera.svg";
pub const IC_CAMERA_FLIP: &str = "icons/ic_camera_flip.svg";
pub const IC_CHEVRON_DOWN: &str = "icons/ic_chevron_down.svg";
pub const IC_CHEVRON_RIGHT: &str = "icons/ic_chevron_right.svg";
pub const IC_CLIPBOARD: &str = "icons/ic_clipboard.svg";
pub const IC_CLOSE: &str = "icons/ic_close.svg";
pub const IC_DEVICES: &str = "icons/ic_devices.svg";
pub const IC_FILE_IMAGE: &str = "icons/ic_file_image.svg";
pub const IC_FILE_TEXT: &str = "icons/ic_file_text.svg";
pub const IC_FILE_VIDEO: &str = "icons/ic_file_video.svg";
pub const IC_FOLDER: &str = "icons/ic_folder.svg";
pub const IC_GLOBE: &str = "icons/ic_globe.svg";
pub const IC_LINK_OFF: &str = "icons/ic_link_off.svg";
pub const IC_MENU: &str = "icons/ic_menu.svg";
pub const IC_MESSAGE: &str = "icons/ic_message.svg";
pub const IC_MONITOR: &str = "icons/ic_monitor.svg";
pub const IC_MOUSE_POINTER: &str = "icons/ic_mouse_pointer.svg";
pub const IC_MUSIC: &str = "icons/ic_music.svg";
pub const IC_PALETTE: &str = "icons/ic_palette.svg";
pub const IC_PAUSE: &str = "icons/ic_pause.svg";
pub const IC_PHONE: &str = "icons/ic_phone.svg";
pub const IC_PLAY: &str = "icons/ic_play.svg";
pub const IC_SAILBOAT: &str = "icons/ic_sailboat.svg";
pub const IC_SEND: &str = "icons/ic_send.svg";
pub const IC_SKIP_NEXT: &str = "icons/ic_skip_next.svg";
pub const IC_SKIP_PREV: &str = "icons/ic_skip_prev.svg";
pub const IC_SLIDERS: &str = "icons/ic_sliders.svg";
pub const IC_TERMINAL: &str = "icons/ic_terminal.svg";
pub const IC_TRASH: &str = "icons/ic_trash.svg";
pub const IC_USB: &str = "icons/ic_usb.svg";
pub const IC_WIFI: &str = "icons/ic_wifi.svg";

const EMBEDDED_ICONS: &[(&str, &[u8])] = &[
    (IC_ANCHOR, include_bytes!("../../assets/icons/anchor_logo.svg")),
    (IC_ARROW_BACK, include_bytes!("../../assets/icons/ic_arrow_back.svg")),
    (IC_ARROW_UP_RIGHT, include_bytes!("../../assets/icons/ic_arrow_up_right.svg")),
    (IC_BELL, include_bytes!("../../assets/icons/ic_bell.svg")),
    (IC_BLUETOOTH, include_bytes!("../../assets/icons/ic_bluetooth.svg")),
    (IC_CAMERA, include_bytes!("../../assets/icons/ic_camera.svg")),
    (IC_CAMERA_FLIP, include_bytes!("../../assets/icons/ic_camera_flip.svg")),
    (IC_CHEVRON_DOWN, include_bytes!("../../assets/icons/ic_chevron_down.svg")),
    (IC_CHEVRON_RIGHT, include_bytes!("../../assets/icons/ic_chevron_right.svg")),
    (IC_CLIPBOARD, include_bytes!("../../assets/icons/ic_clipboard.svg")),
    (IC_CLOSE, include_bytes!("../../assets/icons/ic_close.svg")),
    (IC_DEVICES, include_bytes!("../../assets/icons/ic_devices.svg")),
    (IC_FILE_IMAGE, include_bytes!("../../assets/icons/ic_file_image.svg")),
    (IC_FILE_TEXT, include_bytes!("../../assets/icons/ic_file_text.svg")),
    (IC_FILE_VIDEO, include_bytes!("../../assets/icons/ic_file_video.svg")),
    (IC_FOLDER, include_bytes!("../../assets/icons/ic_folder.svg")),
    (IC_GLOBE, include_bytes!("../../assets/icons/ic_globe.svg")),
    (IC_LINK_OFF, include_bytes!("../../assets/icons/ic_link_off.svg")),
    (IC_MENU, include_bytes!("../../assets/icons/ic_menu.svg")),
    (IC_MESSAGE, include_bytes!("../../assets/icons/ic_message.svg")),
    (IC_MONITOR, include_bytes!("../../assets/icons/ic_monitor.svg")),
    (IC_MOUSE_POINTER, include_bytes!("../../assets/icons/ic_mouse_pointer.svg")),
    (IC_MUSIC, include_bytes!("../../assets/icons/ic_music.svg")),
    (IC_PALETTE, include_bytes!("../../assets/icons/ic_palette.svg")),
    (IC_PAUSE, include_bytes!("../../assets/icons/ic_pause.svg")),
    (IC_PHONE, include_bytes!("../../assets/icons/ic_phone.svg")),
    (IC_PLAY, include_bytes!("../../assets/icons/ic_play.svg")),
    (IC_SAILBOAT, include_bytes!("../../assets/icons/ic_sailboat.svg")),
    (IC_SEND, include_bytes!("../../assets/icons/ic_send.svg")),
    (IC_SKIP_NEXT, include_bytes!("../../assets/icons/ic_skip_next.svg")),
    (IC_SKIP_PREV, include_bytes!("../../assets/icons/ic_skip_prev.svg")),
    (IC_SLIDERS, include_bytes!("../../assets/icons/ic_sliders.svg")),
    (IC_TERMINAL, include_bytes!("../../assets/icons/ic_terminal.svg")),
    (IC_TRASH, include_bytes!("../../assets/icons/ic_trash.svg")),
    (IC_USB, include_bytes!("../../assets/icons/ic_usb.svg")),
    (IC_WIFI, include_bytes!("../../assets/icons/ic_wifi.svg")),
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
        assert_eq!(listed.len(), 36);

        for (path, _) in EMBEDDED_ICONS {
            let bytes = assets
                .load(path)
                .expect("load icon")
                .expect("icon must exist");
            let text = std::str::from_utf8(&bytes).expect("utf-8 svg");
            assert!(
                text.starts_with("<svg ") && text.contains("viewBox=\""),
                "invalid svg header for {path}"
            );
            assert!(
                text.contains("currentColor"),
                "svg {path} should use currentColor for GPUI tinting"
            );
        }
    }
}
