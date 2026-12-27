//! Stateless Wayland virtual pointer & keyboard worker.
//!
//! Consumes peer-attributed `PeerInputEvent`s from `InputHandle::subscribe_events()`,
//! stream lifecycle from `DisplayHandle::subscribe_stream_events()`, and output
//! topology from `DisplayHandle::watch()`, and injects them via `InputBackend`
//! (`WaylandInput` or `PortalRemoteDesktopInput`).

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anchor_core::{
    AnchorCore, CapabilityStatus, DisplaySessionState, DisplayStreamEvent, OutputInfo,
    PeerInputEvent, RemoteInputEvent,
};
use anchor_sdk::{PeerId, v2::capabilities::input::PointerButton};
use tokio::runtime::Handle as TokioHandle;

use crate::{
    anchorwayland::input::{InputBackend, OutputGeometry},
    platform::capabilities::InputFactory,
};

const MAX_PENDING_MOTION: usize = 256;

enum InputThreadMsg {
    PeerEvent(PeerInputEvent),
    PeerStreamStarted { peer: PeerId, output_name: String },
    PeerStreamStopped { peer: PeerId },
    OutputLayout(Vec<OutputGeometry>),
}

fn is_droppable_motion(ev: &RemoteInputEvent) -> bool {
    matches!(
        ev,
        RemoteInputEvent::PointerAbsolute { .. }
            | RemoteInputEvent::PointerRelative { .. }
            | RemoteInputEvent::Scroll { .. }
    )
}

/// Authorize a peer's `PointerAbsolute` target strictly against that peer's
/// active streamed output. Returns `Some(output_name)` only when the peer has
/// an active stream and either omitted `target_output_name` or named the exact
/// active output. Stale, unknown, or non-streaming targets are rejected (`None`).
fn authorize_absolute_target<'a>(
    peer_outputs: &'a HashMap<PeerId, String>,
    peer: PeerId,
    requested: Option<&str>,
) -> Option<&'a str> {
    let active = peer_outputs.get(&peer)?.as_str();
    if active.is_empty() {
        return None;
    }
    match requested {
        Some(req) if req != active => None,
        _ => Some(active),
    }
}

/// Every phone drives the compositor's single cursor. Remember who moved it
/// last and where each phone last touched, so one phone's click cannot land
/// where another phone left the cursor.
#[derive(Default)]
struct SharedCursor {
    last_moved_by: Option<PeerId>,
    last_touch: HashMap<PeerId, (f64, f64)>,
    held_buttons: HashMap<PeerId, Vec<u32>>,
    last_active: HashMap<PeerId, Instant>,
}

/// A phone holding a button this long without any pointer input, for example
/// because its Wi-Fi died, no longer keeps other phones off the cursor.
const DRAG_TAKEOVER: Duration = Duration::from_secs(2);

impl SharedCursor {
    /// The first drag wins: `None` while another peer is dragging, otherwise
    /// the buttons of abandoned drags that must be released first.
    fn claim(&mut self, peer: PeerId, now: Instant) -> Option<Vec<u32>> {
        let mut abandoned = Vec::new();
        for (other, held) in &self.held_buttons {
            if *other == peer || held.is_empty() {
                continue;
            }
            let active = self.last_active.get(other);
            if active.is_some_and(|at| now.duration_since(*at) < DRAG_TAKEOVER) {
                return None;
            }
            abandoned.push(*other);
        }
        self.last_active.insert(peer, now);
        Some(
            abandoned
                .iter()
                .flat_map(|other| self.held_buttons.remove(other).unwrap_or_default())
                .collect(),
        )
    }

    fn moved_to(&mut self, peer: PeerId, x: f64, y: f64) {
        self.last_moved_by = Some(peer);
        self.last_touch.insert(peer, (x, y));
    }

    /// Relative motion makes the stored touch position stale.
    fn moved_by(&mut self, peer: PeerId) {
        self.last_moved_by = Some(peer);
        self.last_touch.remove(&peer);
    }

    /// Where to put the cursor back before `peer` acts, if someone else moved it.
    fn position_to_restore(&mut self, peer: PeerId) -> Option<(f64, f64)> {
        if self.last_moved_by == Some(peer) {
            return None;
        }
        let touch = self.last_touch.get(&peer).copied()?;
        self.last_moved_by = Some(peer);
        Some(touch)
    }

    /// Track a button. Returns false for a release of a button that is not held.
    fn button(&mut self, peer: PeerId, code: u32, pressed: bool) -> bool {
        let held = self.held_buttons.entry(peer).or_default();
        let was_held = held.contains(&code);
        held.retain(|c| *c != code);
        if pressed {
            held.push(code);
        }
        pressed || was_held
    }

    /// Forget `peer`'s touch and return the buttons it still held.
    fn end_stream(&mut self, peer: PeerId) -> Vec<u32> {
        self.last_touch.remove(&peer);
        self.last_active.remove(&peer);
        self.held_buttons.remove(&peer).unwrap_or_default()
    }
}

/// Every phone types on the compositor's single virtual keyboard. Track held
/// keys per phone so they do not release each other's keys or share modifiers.
#[derive(Default)]
struct SharedKeyboard {
    held: HashMap<PeerId, Vec<u32>>,
}

impl SharedKeyboard {
    /// Record a key and return whether the shared key actually changes state.
    fn key(&mut self, peer: PeerId, usage: u32, pressed: bool) -> bool {
        let held_by_others =
            self.held.iter().any(|(other, keys)| *other != peer && keys.contains(&usage));
        let keys = self.held.entry(peer).or_default();
        let was_held = keys.contains(&usage);
        keys.retain(|key| *key != usage);
        if pressed {
            keys.push(usage);
        }
        was_held != pressed && !held_by_others
    }

    /// The xkb modifier mask for the modifier keys `peer` itself holds.
    fn modifiers(&self, peer: PeerId) -> u32 {
        self.held.get(&peer).into_iter().flatten().fold(0, |mask, usage| {
            mask | match usage {
                0xE0 | 0xE4 => 1 << 2, // Control
                0xE1 | 0xE5 => 1 << 0, // Shift
                0xE2 | 0xE6 => 1 << 3, // Alt (Mod1)
                0xE3 | 0xE7 => 1 << 6, // Super (Mod4)
                _ => 0,
            }
        })
    }
}

fn is_pointer_event(event: &RemoteInputEvent) -> bool {
    matches!(
        event,
        RemoteInputEvent::PointerAbsolute { .. }
            | RemoteInputEvent::PointerRelative { .. }
            | RemoteInputEvent::PointerButton { .. }
            | RemoteInputEvent::Scroll { .. }
    )
}

fn restore_cursor(
    backend: &mut dyn InputBackend,
    ts: u32,
    cursor: &mut SharedCursor,
    peer: PeerId,
    output: &str,
) {
    if let Some((x, y)) = cursor.position_to_restore(peer) {
        backend.pointer_motion_absolute_targeted(ts, x, y, Some(output));
        backend.pointer_frame();
    }
}

/// A monitor can vanish mid-drag, and the phone may never send the release.
fn release_held_buttons(backend: &mut dyn InputBackend, ts: u32, buttons: Vec<u32>) {
    if buttons.is_empty() {
        return;
    }
    for code in buttons {
        backend.pointer_button(ts, code, false);
    }
    backend.pointer_frame();
    backend.flush();
}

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

fn outputs_to_geometry(outputs: &[OutputInfo]) -> Vec<OutputGeometry> {
    outputs
        .iter()
        .map(|o| OutputGeometry {
            name: o.name.clone(),
            x: 0,
            y: 0,
            width: o.width,
            height: o.height,
        })
        .collect()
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

    // Unbounded channel + atomic counter for droppable motion/scroll so key,
    // button, text, and stream-lifecycle messages are NEVER dropped under backpressure.
    let (tx, rx) = mpsc::channel::<InputThreadMsg>();
    let pending_motion = Arc::new(AtomicUsize::new(0));
    let pending_motion_rx = pending_motion.clone();
    let system = core.system.clone();

    // Seed initial peer_outputs and output topology from DisplayHandle's current state.
    let initial_display = core.display.state();
    let initial_geoms = outputs_to_geometry(&initial_display.outputs);
    let mut initial_peer_outputs: HashMap<PeerId, String> = HashMap::new();
    for s in &initial_display.sessions {
        if s.state == DisplaySessionState::Live {
            initial_peer_outputs.insert(s.peer, s.output.0.clone());
        }
    }
    for (peer, out) in &initial_display.remote_screen_starts {
        initial_peer_outputs
            .entry(*peer)
            .or_insert_with(|| out.clone());
    }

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
            if !initial_geoms.is_empty() {
                backend.set_output_layout(&initial_geoms);
            }
            let mut peer_outputs = initial_peer_outputs;
            let mut cursor = SharedCursor::default();
            let mut keyboard = SharedKeyboard::default();
            let start = Instant::now();
            while let Ok(msg) = rx.recv() {
                let ts = start.elapsed().as_millis() as u32;
                match msg {
                    InputThreadMsg::PeerStreamStarted { peer, output_name } => {
                        if peer_outputs.get(&peer) != Some(&output_name) {
                            release_held_buttons(backend.as_mut(), ts, cursor.end_stream(peer));
                        }
                        peer_outputs.insert(peer, output_name);
                    }
                    InputThreadMsg::PeerStreamStopped { peer } => {
                        release_held_buttons(backend.as_mut(), ts, cursor.end_stream(peer));
                        peer_outputs.remove(&peer);
                    }
                    InputThreadMsg::OutputLayout(geoms) => {
                        backend.set_output_layout(&geoms);
                    }
                    InputThreadMsg::PeerEvent(PeerInputEvent { peer, event }) => {
                        if is_droppable_motion(&event) {
                            pending_motion_rx.fetch_sub(1, Ordering::Relaxed);
                        }
                        if is_pointer_event(&event) {
                            let Some(abandoned) = cursor.claim(peer, Instant::now()) else {
                                continue; // Another phone is dragging.
                            };
                            release_held_buttons(backend.as_mut(), ts, abandoned);
                        }
                        match event {
                            RemoteInputEvent::PointerAbsolute {
                                x_norm,
                                y_norm,
                                target_output_name,
                            } => {
                                let Some(authorized) = authorize_absolute_target(
                                    &peer_outputs,
                                    peer,
                                    target_output_name.as_deref(),
                                ) else {
                                    log::debug!(
                                        "Input: rejecting unauthorized PointerAbsolute from peer {:?} (requested={:?}, active={:?})",
                                        peer,
                                        target_output_name,
                                        peer_outputs.get(&peer)
                                    );
                                    continue;
                                };
                                backend.pointer_motion_absolute_targeted(
                                    ts,
                                    x_norm,
                                    y_norm,
                                    Some(authorized),
                                );
                                cursor.moved_to(peer, x_norm, y_norm);
                                backend.pointer_frame();
                                backend.flush();
                            }
                            RemoteInputEvent::PointerRelative { dx, dy } => {
                                if let Some(active) = peer_outputs.get(&peer) {
                                    let _ = backend.select_pointer_for_output(active);
                                }
                                cursor.moved_by(peer);
                                backend.pointer_motion(ts, dx, dy);
                                backend.pointer_frame();
                                backend.flush();
                            }
                            RemoteInputEvent::PointerButton { button, pressed } => {
                                if let Some(code) = pointer_button_to_linux_code(button) {
                                    if !cursor.button(peer, code, pressed) {
                                        continue; // Already released when its stream ended.
                                    }
                                    if let Some(active) = peer_outputs.get(&peer) {
                                        let _ = backend.select_pointer_for_output(active);
                                        restore_cursor(backend.as_mut(), ts, &mut cursor, peer, active);
                                    }
                                    backend.pointer_button(ts, code, pressed);
                                    backend.pointer_frame();
                                    backend.flush();
                                }
                            }
                            RemoteInputEvent::Scroll {
                                horizontal,
                                vertical,
                            } => {
                                if let Some(active) = peer_outputs.get(&peer) {
                                    let _ = backend.select_pointer_for_output(active);
                                    restore_cursor(backend.as_mut(), ts, &mut cursor, peer, active);
                                }
                                if horizontal.abs() > 0.001 {
                                    backend.pointer_axis(ts, true, horizontal * 15.0);
                                }
                                if vertical.abs() > 0.001 {
                                    backend.pointer_axis(ts, false, vertical * 15.0);
                                }
                                backend.pointer_frame();
                                backend.flush();
                            }
                            RemoteInputEvent::Text(text) => {
                                backend.set_modifiers(0);
                                backend.type_text(ts, &text);
                                backend.flush();
                            }
                            RemoteInputEvent::KeyHid { hid_usage, pressed } => {
                                let changed = keyboard.key(peer, hid_usage, pressed);
                                backend.set_modifiers(keyboard.modifiers(peer));
                                if changed {
                                    let _ = backend.key_hid(ts, hid_usage, pressed);
                                }
                                backend.flush();
                            }
                        }
                    }
                }
            }
        })
        .ok();

    // Forward DisplayStreamEvent lifecycle into the input thread (never dropped).
    {
        let tx = tx.clone();
        let display = core.display.clone();
        rt.spawn(async move {
            let mut stream_events = display.subscribe_stream_events();
            loop {
                match stream_events.recv().await {
                    Ok(DisplayStreamEvent::Start {
                        peer, output_name, ..
                    }) => {
                        if tx
                            .send(InputThreadMsg::PeerStreamStarted { peer, output_name })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(DisplayStreamEvent::Stop { peer }) => {
                        if tx.send(InputThreadMsg::PeerStreamStopped { peer }).is_err() {
                            break;
                        }
                    }
                    Ok(DisplayStreamEvent::ForceKeyframe { .. }) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // Resync from authoritative DisplayState snapshot on lag.
                        let st = display.state();
                        for s in &st.sessions {
                            if s.state == DisplaySessionState::Live {
                                let _ = tx.send(InputThreadMsg::PeerStreamStarted {
                                    peer: s.peer,
                                    output_name: s.output.0.clone(),
                                });
                            }
                        }
                        for (peer, out) in &st.remote_screen_starts {
                            let _ = tx.send(InputThreadMsg::PeerStreamStarted {
                                peer: *peer,
                                output_name: out.clone(),
                            });
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Forward DisplayHandle output topology changes into the input thread (never dropped).
    {
        let tx = tx.clone();
        let mut display_watch = core.display.watch();
        rt.spawn(async move {
            let mut last_outputs = display_watch.borrow().outputs.clone();
            while display_watch.changed().await.is_ok() {
                let current = display_watch.borrow().outputs.clone();
                if current != last_outputs {
                    let geoms = outputs_to_geometry(&current);
                    last_outputs = current;
                    if tx.send(InputThreadMsg::OutputLayout(geoms)).is_err() {
                        break;
                    }
                }
            }
        });
    }

    // Forward PeerInputEvent into the input thread; only drop motion/scroll under backpressure.
    rt.spawn(async move {
        let mut events = core.input.subscribe_events();
        loop {
            match events.recv().await {
                Ok(ev) => {
                    if is_droppable_motion(&ev.event) {
                        if pending_motion.load(Ordering::Relaxed) >= MAX_PENDING_MOTION {
                            continue;
                        }
                        pending_motion.fetch_add(1, Ordering::Relaxed);
                    }
                    if tx.send(InputThreadMsg::PeerEvent(ev)).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_cursor_restores_position_only_after_another_peer_moved_it() {
        let (a, b) = (PeerId([1; 32]), PeerId([2; 32]));
        let mut cursor = SharedCursor::default();
        cursor.moved_to(a, 0.1, 0.2);
        assert_eq!(cursor.position_to_restore(a), None);
        cursor.moved_to(b, 0.8, 0.9);
        assert_eq!(cursor.position_to_restore(a), Some((0.1, 0.2)));
        assert_eq!(cursor.position_to_restore(a), None);
        cursor.moved_by(a);
        cursor.moved_by(b);
        assert_eq!(cursor.position_to_restore(a), None);
    }

    #[test]
    fn first_drag_wins_until_released_or_abandoned() {
        let (a, b) = (PeerId([1; 32]), PeerId([2; 32]));
        let now = Instant::now();
        let mut cursor = SharedCursor::default();
        assert_eq!(cursor.claim(a, now), Some(vec![]));
        cursor.button(a, 0x110, true);
        assert_eq!(cursor.claim(b, now), None);
        assert_eq!(cursor.claim(a, now), Some(vec![]));
        assert_eq!(cursor.claim(b, now + DRAG_TAKEOVER), Some(vec![0x110]));
        assert!(!cursor.button(a, 0x110, false));

        cursor.button(b, 0x110, true);
        cursor.button(b, 0x110, false);
        assert_eq!(cursor.claim(a, now + DRAG_TAKEOVER), Some(vec![]));
    }

    #[test]
    fn shared_keyboard_keeps_phones_apart() {
        let (a, b) = (PeerId([1; 32]), PeerId([2; 32]));
        let mut keyboard = SharedKeyboard::default();
        assert!(keyboard.key(a, 0xE1, true));
        assert!(keyboard.key(a, 0x04, true));
        assert_eq!((keyboard.modifiers(a), keyboard.modifiers(b)), (1, 0));
        assert!(!keyboard.key(b, 0x04, true));
        assert!(!keyboard.key(b, 0x04, false));
        assert!(keyboard.key(a, 0x04, false));
        assert!(!keyboard.key(a, 0x04, false));
        assert!(keyboard.key(a, 0xE1, false));
        assert_eq!(keyboard.modifiers(a), 0);
        for (usage, mask) in [(0xE0, 4), (0xE1, 1), (0xE2, 8), (0xE3, 64)] {
            keyboard.key(a, usage, true);
            assert_eq!((keyboard.modifiers(a), keyboard.modifiers(b)), (mask, 0));
            keyboard.key(a, usage, false);
        }
    }

    #[test]
    fn ending_a_stream_releases_held_buttons_once() {
        let peer = PeerId([1; 32]);
        let mut cursor = SharedCursor::default();
        assert!(cursor.button(peer, 0x110, true));
        assert_eq!(cursor.end_stream(peer), vec![0x110]);
        assert!(!cursor.button(peer, 0x110, false));
        assert!(cursor.end_stream(peer).is_empty());
    }

    #[test]
    fn authorize_absolute_target_enforces_per_peer_active_output() {
        let peer_a = PeerId([0x01; 32]);
        let peer_b = PeerId([0x02; 32]);
        let peer_c = PeerId([0x03; 32]);
        let mut map = HashMap::new();
        map.insert(peer_a, "HEADLESS-1".to_string());
        map.insert(peer_b, "HEADLESS-3".to_string());

        // Matching target accepted for each concurrent peer
        assert_eq!(
            authorize_absolute_target(&map, peer_a, Some("HEADLESS-1")),
            Some("HEADLESS-1")
        );
        assert_eq!(
            authorize_absolute_target(&map, peer_b, Some("HEADLESS-3")),
            Some("HEADLESS-3")
        );
        // Omitted target uses that peer's active output
        assert_eq!(
            authorize_absolute_target(&map, peer_a, None),
            Some("HEADLESS-1")
        );
        // Cross-peer / stale / unknown target rejected
        assert_eq!(
            authorize_absolute_target(&map, peer_a, Some("HEADLESS-3")),
            None
        );
        assert_eq!(
            authorize_absolute_target(&map, peer_a, Some("NONEXISTENT")),
            None
        );
        // Non-streaming peer rejected
        assert_eq!(
            authorize_absolute_target(&map, peer_c, Some("HEADLESS-1")),
            None
        );
        assert_eq!(authorize_absolute_target(&map, peer_c, None), None);
    }
}
