//! Stateless Wayland virtual pointer & keyboard worker.
//!
//! Consumes typed `RemoteInputEvent`s from `InputHandle::subscribe_events()`
//! and injects them via `anchorwayland::input::WaylandInput` (`zwlr-virtual-pointer`
//! + `zwp-virtual-keyboard`). Zero `PeersHandle` subscriptions, zero `Arc<Mutex>`.

use std::{thread, time::Instant};

use anchor_core::{AnchorCore, RemoteInputEvent};
use anchor_sdk::v2::capabilities::input::PointerButton;
use tokio::runtime::Handle as TokioHandle;

use crate::anchorwayland::input::{InputBackend, WaylandInput};

fn pointer_button_to_linux_code(button: i32) -> Option<u32> {
    match PointerButton::try_from(button).ok()? {
        PointerButton::Left => Some(0x110),    // BTN_LEFT
        PointerButton::Right => Some(0x111),   // BTN_RIGHT
        PointerButton::Middle => Some(0x112),  // BTN_MIDDLE
        PointerButton::Back => Some(0x113),    // BTN_SIDE
        PointerButton::Forward => Some(0x114), // BTN_EXTRA
        PointerButton::Unspecified => None,
    }
}

pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<RemoteInputEvent>(512);
    let system = core.system.clone();

    // Dedicated OS thread because WaylandInput holds !Send Wayland proxies.
    thread::Builder::new()
        .name("anchor-wayland-input".into())
        .spawn(move || {
            let mut wl = match WaylandInput::new() {
                Ok(w) => {
                    system.push_log(format!(
                        "virtual input ready (keyboard={})",
                        w.has_keyboard()
                    ));
                    w
                }
                Err(err) => {
                    system.push_log(format!("virtual input unavailable: {err}"));
                    return;
                }
            };
            let start = Instant::now();
            while let Ok(ev) = rx.recv() {
                let ts = start.elapsed().as_millis() as u32;
                match ev {
                    RemoteInputEvent::PointerAbsolute {
                        x_norm,
                        y_norm,
                        target_output_name,
                    } => {
                        wl.pointer_motion_absolute_targeted(
                            ts,
                            x_norm,
                            y_norm,
                            target_output_name.as_deref(),
                        );
                        wl.pointer_frame();
                        wl.flush();
                    }
                    RemoteInputEvent::PointerRelative { dx, dy } => {
                        wl.pointer_motion(ts, dx, dy);
                        wl.pointer_frame();
                        wl.flush();
                    }
                    RemoteInputEvent::PointerButton { button, pressed } => {
                        if let Some(code) = pointer_button_to_linux_code(button) {
                            wl.pointer_button(ts, code, pressed);
                            wl.pointer_frame();
                            wl.flush();
                        }
                    }
                    RemoteInputEvent::Scroll {
                        horizontal,
                        vertical,
                    } => {
                        if horizontal.abs() > 0.001 {
                            wl.pointer_axis(ts, true, horizontal * 15.0);
                        }
                        if vertical.abs() > 0.001 {
                            wl.pointer_axis(ts, false, vertical * 15.0);
                        }
                        wl.pointer_frame();
                        wl.flush();
                    }
                    RemoteInputEvent::Text(text) => {
                        wl.type_text(ts, &text);
                        wl.flush();
                    }
                    RemoteInputEvent::KeyHid { hid_usage, pressed } => {
                        let _ = wl.key_hid(ts, hid_usage, pressed);
                        wl.flush();
                    }
                }
            }
        })
        .ok();

    rt.spawn(async move {
        let mut events = core.input.subscribe_events();
        loop {
            match events.recv().await {
                Ok(ev) => {
                    let _ = tx.try_send(ev);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}
