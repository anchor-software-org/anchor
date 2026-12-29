//! Stateless Wayland virtual pointer & keyboard worker.
//!
//! Consumes typed `RemoteInputEvent`s from `InputHandle::subscribe_events()`
//! and injects them via `anchorwayland::input::WaylandInput` (`zwlr-virtual-pointer`
//! + `zwp-virtual-keyboard`). Zero `PeersHandle` subscriptions, zero `Arc<Mutex>`.

use std::{thread, time::Instant};

use anchor_core::{AnchorCore, CapabilityStatus, RemoteInputEvent};
use anchor_sdk::v2::capabilities::input::PointerButton;
use tokio::runtime::Handle as TokioHandle;

use crate::platform::capabilities::InputFactory;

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

pub fn spawn(core: AnchorCore, rt: TokioHandle, input_factory: Option<InputFactory>) {
    let Some(factory) = input_factory else {
        let reason = core
            .system
            .state()
            .env
            .pointer_input
            .detail()
            .unwrap_or("no input backend selected")
            .to_string();
        core.system
            .push_log(format!("virtual input skipped: {reason}"));
        return;
    };

    let (tx, rx) = std::sync::mpsc::sync_channel::<RemoteInputEvent>(512);
    let system = core.system.clone();
    let display = core.display.watch();

    // Dedicated OS thread because WaylandInput holds !Send Wayland proxies.
    thread::Builder::new()
        .name("anchor-wayland-input".into())
        .spawn(move || {
            let mut backend = match factory() {
                Ok(b) => {
                    let has_kb = b.has_keyboard();
                    system.push_log(format!("virtual input ready (keyboard={has_kb})"));
                    if !has_kb {
                        system.update_environment(|env| {
                            env.keyboard_input = CapabilityStatus::unavailable(
                                "input backend initialized without virtual keyboard support",
                            );
                        });
                    }
                    b
                }
                Err(err) => {
                    system.push_log(format!("virtual input unavailable: {err}"));
                    system.update_environment(|env| {
                        env.pointer_input = CapabilityStatus::unavailable(err.clone());
                        env.keyboard_input = CapabilityStatus::unavailable(err.clone());
                    });
                    return;
                }
            };
            let start = Instant::now();
            let mut mapped = None;
            while let Ok(ev) = rx.recv() {
                let ts = start.elapsed().as_millis() as u32;
                match ev {
                    RemoteInputEvent::PointerAbsolute {
                        peer,
                        x_norm,
                        y_norm,
                        target_output_name,
                    } => {
                        // A touch on the picture lands on the output being streamed.
                        let streamed = display
                            .borrow()
                            .streamed_output(peer)
                            .map(|o| (o.name.clone(), o.width, o.height));
                        if streamed != mapped
                            && let Some((name, width, height)) = &streamed
                        {
                            backend.set_stream_info(name, *width, *height, None, None);
                            mapped = streamed.clone();
                        }
                        let target = target_output_name.or(streamed.map(|(name, ..)| name));
                        backend.pointer_motion_absolute_targeted(
                            ts,
                            x_norm,
                            y_norm,
                            target.as_deref(),
                        );
                        backend.pointer_frame();
                        backend.flush();
                    }
                    RemoteInputEvent::PointerRelative { dx, dy } => {
                        backend.pointer_motion(ts, dx, dy);
                        backend.pointer_frame();
                        backend.flush();
                    }
                    RemoteInputEvent::PointerButton { button, pressed } => {
                        if let Some(code) = pointer_button_to_linux_code(button) {
                            backend.pointer_button(ts, code, pressed);
                            backend.pointer_frame();
                            backend.flush();
                        }
                    }
                    RemoteInputEvent::Scroll {
                        horizontal,
                        vertical,
                    } => {
                        if horizontal.abs() > 0.001 {
                            backend.pointer_axis(ts, true, horizontal * 15.0);
                        }
                        if vertical.abs() > 0.001 {
                            backend.pointer_axis(ts, false, vertical * 15.0);
                        }
                        if horizontal == 0.0 && vertical == 0.0 {
                            backend.pointer_axis_stop(ts);
                        }
                        backend.pointer_frame();
                        backend.flush();
                    }
                    RemoteInputEvent::Text(text) => {
                        backend.type_text(ts, &text);
                        backend.flush();
                    }
                    RemoteInputEvent::KeyHid { hid_usage, pressed } => {
                        let _ = backend.key_hid(ts, hid_usage, pressed);
                        backend.flush();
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
