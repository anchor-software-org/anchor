//! Native Linux Wayland system tray icon via `ksni` (StatusNotifierItem over D-Bus).
//!
//! Uses Anchor's embedded 64x64 PNG logo decoded to ARGB32 network byte order.
//! If the desktop environment does not run a `StatusNotifierWatcher` (or D-Bus
//! is unavailable), startup logs a message and continues cleanly without crashing.

use image::GenericImageView;
use ksni::{Icon, MenuItem, OfflineReason, ToolTip, Tray, TrayMethods, menu::StandardItem};
use tokio::sync::mpsc::UnboundedSender;

use super::AppCommand;

static ANCHOR_LOGO_64_PNG: &[u8] = include_bytes!("../../../assets/anchor_logo_64.png");

/// Decode Anchor's bundled 64x64 PNG icon into StatusNotifierItem ARGB32 format.
pub fn decode_tray_icon() -> Icon {
    let img = image::load_from_memory_with_format(ANCHOR_LOGO_64_PNG, image::ImageFormat::Png)
        .expect("bundled anchor_logo_64.png must be a valid PNG");
    let (width, height) = img.dimensions();
    let mut data = img.into_rgba8().into_vec();
    for pixel in data.as_chunks_mut::<4>().0 {
        // RGBA -> ARGB (network byte order)
        pixel.rotate_right(1);
    }
    Icon {
        width: width as i32,
        height: height as i32,
        data,
    }
}

struct AnchorTray {
    tx: UnboundedSender<AppCommand>,
    icon: Icon,
}

impl Tray for AnchorTray {
    fn id(&self) -> String {
        "io.anchor.desktop".into()
    }

    fn title(&self) -> String {
        "Anchor".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.icon.clone()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Anchor".into(),
            description: "Anchor desktop peer".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(AppCommand::ToggleVisibility);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Show / Hide".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(AppCommand::ToggleVisibility);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(AppCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        eprintln!("[anchor] StatusNotifierWatcher went offline ({reason:?}); waiting for reconnect");
        true
    }
}

/// Handle to the running system tray service, if one was registered.
pub struct TrayHandle(Option<ksni::Handle<AnchorTray>>);

impl TrayHandle {
    /// Cleanly unregister the system tray item on application exit.
    pub async fn shutdown(self) {
        if let Some(handle) = self.0 {
            handle.shutdown().await;
        }
    }
}

/// Register the StatusNotifierItem tray icon over the session D-Bus.
///
/// Never panics or fails the application if no StatusNotifierWatcher is running.
pub async fn spawn_tray(tx: UnboundedSender<AppCommand>) -> TrayHandle {
    let tray = AnchorTray {
        tx,
        icon: decode_tray_icon(),
    };
    match tray.spawn().await {
        Ok(handle) => {
            eprintln!("[anchor] system tray icon registered (StatusNotifierItem)");
            TrayHandle(Some(handle))
        }
        Err(err) => {
            eprintln!("[anchor] system tray unavailable ({err}); continuing without tray icon");
            TrayHandle(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_tray_icon_produces_valid_argb32() {
        let icon = decode_tray_icon();
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.data.len(), 64 * 64 * 4);
        // Ensure at least some pixels are non-transparent (alpha byte is index 0 in ARGB32).
        let opaque_pixels = icon.data.chunks_exact(4).filter(|px| px[0] > 0).count();
        assert!(opaque_pixels > 0, "tray icon should contain visible pixels");
    }
}
