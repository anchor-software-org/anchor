//! `InputHandle`: over-the-wire `org.anchor.input@1` key/pointer dispatch
//! plus per-`(PeerId, SessionGen)` held-input tracking that auto-releases all
//! held keys and buttons on disconnect, in both directions.

use std::collections::{HashMap, HashSet};

use anchor_sdk::{
    LinkKind, LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen, input, v2,
};
use prost::Message as _;
use tokio::sync::{broadcast, mpsc, watch};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputState {
    pub held_keys_by_peer: HashMap<PeerId, Vec<u32>>,
    pub held_buttons_by_peer: HashMap<PeerId, Vec<u32>>,
    pub total_auto_releases: u64,
}

enum Cmd {
    KeyDown {
        peer: PeerId,
        generation: SessionGen,
        keycode: u32,
    },
    KeyUp {
        peer: PeerId,
        keycode: u32,
    },
    ButtonDown {
        peer: PeerId,
        generation: SessionGen,
        button: u32,
    },
    ButtonUp {
        peer: PeerId,
        button: u32,
    },
    PeerDisconnected {
        peer: PeerId,
        generation: SessionGen,
    },
    PeerConnected {
        peer: PeerId,
        generation: SessionGen,
    },
    WireEvent {
        peer: PeerId,
        generation: SessionGen,
        event: SessionEvent,
    },
}

/// Typed remote input events emitted by `InputHandle` for the platform
/// virtual-input worker (`WaylandInput`).
#[derive(Clone, Debug, PartialEq)]
pub enum RemoteInputEvent {
    PointerAbsolute {
        peer: PeerId,
        x_norm: f64,
        y_norm: f64,
        target_output_name: Option<String>,
    },
    PointerRelative {
        dx: f64,
        dy: f64,
    },
    PointerButton {
        button: i32,
        pressed: bool,
    },
    Scroll {
        horizontal: f64,
        vertical: f64,
    },
    Text(String),
    KeyHid {
        hid_usage: u32,
        pressed: bool,
    },
}

#[derive(Clone)]
pub struct InputHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<InputState>,
    events_tx: broadcast::Sender<RemoteInputEvent>,
}

impl InputHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(256);
        let (state_tx, state_rx) = watch::channel(InputState::default());
        let (events_tx, _) = broadcast::channel(512);

        let mut peer_events = peers.subscribe();
        let ev_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let _ = ev_tx
                            .send(Cmd::PeerDisconnected { peer, generation })
                            .await;
                    }
                    Ok(PeerEvent::Connected {
                        peer,
                        generation,
                        link,
                    }) if link != LinkKind::Bluetooth => {
                        let _ = ev_tx.send(Cmd::PeerConnected { peer, generation }).await;
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    }) => {
                        let _ = ev_tx
                            .send(Cmd::WireEvent {
                                peer,
                                generation,
                                event,
                            })
                            .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        tokio::spawn(run_input_actor(peers, cmd_rx, state_tx, events_tx.clone()));
        Self {
            cmd_tx,
            state_rx,
            events_tx,
        }
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<RemoteInputEvent> {
        self.events_tx.subscribe()
    }

    pub fn state(&self) -> InputState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<InputState> {
        self.state_rx.clone()
    }

    pub async fn key_down(&self, peer: PeerId, generation: SessionGen, keycode: u32) {
        let _ = self
            .cmd_tx
            .send(Cmd::KeyDown {
                peer,
                generation,
                keycode,
            })
            .await;
    }

    pub async fn key_up(&self, peer: PeerId, keycode: u32) {
        let _ = self.cmd_tx.send(Cmd::KeyUp { peer, keycode }).await;
    }

    pub async fn button_down(&self, peer: PeerId, generation: SessionGen, button: u32) {
        let _ = self
            .cmd_tx
            .send(Cmd::ButtonDown {
                peer,
                generation,
                button,
            })
            .await;
    }

    pub async fn button_up(&self, peer: PeerId, button: u32) {
        let _ = self.cmd_tx.send(Cmd::ButtonUp { peer, button }).await;
    }
}

struct PeerHeld {
    generation: SessionGen,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
}

/// What a peer is holding down on this device.
struct PressedHere {
    generation: SessionGen,
    keys: HashSet<u32>,
    buttons: HashSet<i32>,
}

impl PressedHere {
    fn release(self, events_tx: &broadcast::Sender<RemoteInputEvent>) {
        for hid_usage in self.keys {
            let _ = events_tx.send(RemoteInputEvent::KeyHid {
                hid_usage,
                pressed: false,
            });
        }
        for button in self.buttons {
            let _ = events_tx.send(RemoteInputEvent::PointerButton {
                button,
                pressed: false,
            });
        }
    }
}

fn pressed_by(
    pressed_here: &mut HashMap<PeerId, PressedHere>,
    peer: PeerId,
    generation: SessionGen,
) -> &mut PressedHere {
    let entry = pressed_here.entry(peer).or_insert_with(|| PressedHere {
        generation,
        keys: HashSet::new(),
        buttons: HashSet::new(),
    });
    entry.generation = generation;
    entry
}

async fn run_input_actor(
    peers: PeersHandle,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    state_tx: watch::Sender<InputState>,
    events_tx: broadcast::Sender<RemoteInputEvent>,
) {
    let mut held: HashMap<PeerId, PeerHeld> = HashMap::new();
    let mut pressed_here: HashMap<PeerId, PressedHere> = HashMap::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut total_auto_releases = 0u64;

    let publish = |held: &HashMap<PeerId, PeerHeld>,
                   total_auto_releases: u64,
                   tx: &watch::Sender<InputState>| {
        let mut keys_map = HashMap::new();
        let mut buttons_map = HashMap::new();
        for (peer, h) in held {
            if !h.keys.is_empty() {
                let mut v: Vec<_> = h.keys.iter().copied().collect();
                v.sort();
                keys_map.insert(*peer, v);
            }
            if !h.buttons.is_empty() {
                let mut v: Vec<_> = h.buttons.iter().copied().collect();
                v.sort();
                buttons_map.insert(*peer, v);
            }
        }
        let _ = tx.send(InputState {
            held_keys_by_peer: keys_map,
            held_buttons_by_peer: buttons_map,
            total_auto_releases,
        });
    };

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::KeyDown {
                peer,
                generation,
                keycode,
            } => {
                let entry = held.entry(peer).or_insert_with(|| PeerHeld {
                    generation,
                    keys: HashSet::new(),
                    buttons: HashSet::new(),
                });
                entry.generation = generation;
                entry.keys.insert(keycode);
                send_input_key(&peers, peer, generation, keycode, true, &mut open_outbound).await;
                publish(&held, total_auto_releases, &state_tx);
            }
            Cmd::KeyUp { peer, keycode } => {
                if let Some(entry) = held.get_mut(&peer) {
                    entry.keys.remove(&keycode);
                    let generation = entry.generation;
                    send_input_key(&peers, peer, generation, keycode, false, &mut open_outbound)
                        .await;
                    publish(&held, total_auto_releases, &state_tx);
                }
            }
            Cmd::ButtonDown {
                peer,
                generation,
                button,
            } => {
                let entry = held.entry(peer).or_insert_with(|| PeerHeld {
                    generation,
                    keys: HashSet::new(),
                    buttons: HashSet::new(),
                });
                entry.generation = generation;
                entry.buttons.insert(button);
                send_input_button(
                    &peers,
                    peer,
                    generation,
                    button as i32,
                    true,
                    &mut open_outbound,
                )
                .await;
                publish(&held, total_auto_releases, &state_tx);
            }
            Cmd::ButtonUp { peer, button } => {
                if let Some(entry) = held.get_mut(&peer) {
                    entry.buttons.remove(&button);
                    let generation = entry.generation;
                    send_input_button(
                        &peers,
                        peer,
                        generation,
                        button as i32,
                        false,
                        &mut open_outbound,
                    )
                    .await;
                    publish(&held, total_auto_releases, &state_tx);
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
                if pressed_here
                    .get(&peer)
                    .is_some_and(|p| p.generation <= generation)
                    && let Some(pressed) = pressed_here.remove(&peer)
                {
                    pressed.release(&events_tx);
                }
                if let Some(entry) = held.get(&peer)
                    && entry.generation == generation
                {
                    let released = (entry.keys.len() + entry.buttons.len()) as u64;
                    held.remove(&peer);
                    total_auto_releases += released;
                    publish(&held, total_auto_releases, &state_tx);
                }
            }
            // A connection that is replaced doesn't report a disconnect.
            Cmd::PeerConnected { peer, generation } => {
                if pressed_here
                    .get(&peer)
                    .is_some_and(|p| p.generation < generation)
                    && let Some(pressed) = pressed_here.remove(&peer)
                {
                    pressed.release(&events_tx);
                }
            }
            Cmd::WireEvent {
                peer,
                generation,
                event,
            } => match event {
                SessionEvent::CapabilityOpenRequested {
                    request_id,
                    capability_session_id,
                    endpoint_id,
                    capability_name,
                    capability_major,
                } if capability_name == input::CAPABILITY_NAME
                    && capability_major == input::CAPABILITY_MAJOR =>
                {
                    if let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::Fastest).await
                        && cur_gen == generation
                    {
                        let _ = session
                            .accept_capability_open(
                                request_id,
                                capability_session_id,
                                &endpoint_id,
                                &capability_name,
                                capability_major,
                            )
                            .await;
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::KEY_TYPE_URL => {
                    if let Ok(k) = input::decode_key(&payload) {
                        let keys = &mut pressed_by(&mut pressed_here, peer, generation).keys;
                        if k.pressed {
                            keys.insert(k.hid_usage);
                        } else {
                            keys.remove(&k.hid_usage);
                        }
                        let _ = events_tx.send(RemoteInputEvent::KeyHid {
                            hid_usage: k.hid_usage,
                            pressed: k.pressed,
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::TEXT_TYPE_URL => {
                    if let Ok(t) = input::decode_text(&payload) {
                        let _ = events_tx.send(RemoteInputEvent::Text(t.text_utf8));
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::POINTER_ABSOLUTE_TYPE_URL => {
                    if let Ok(p) = input::decode_pointer_absolute(&payload) {
                        let target = if p.target_output_name.is_empty() {
                            None
                        } else {
                            Some(p.target_output_name)
                        };
                        let _ = events_tx.send(RemoteInputEvent::PointerAbsolute {
                            peer,
                            x_norm: (p.x.min(65_535) as f64) / 65_535.0,
                            y_norm: (p.y.min(65_535) as f64) / 65_535.0,
                            target_output_name: target,
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::POINTER_RELATIVE_TYPE_URL => {
                    if let Ok(p) = input::decode_pointer_relative(&payload) {
                        let _ = events_tx.send(RemoteInputEvent::PointerRelative {
                            dx: p.dx_1000ths as f64 / 1000.0,
                            dy: p.dy_1000ths as f64 / 1000.0,
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::POINTER_BUTTON_TYPE_URL => {
                    if let Ok(b) = input::decode_pointer_button(&payload) {
                        let buttons = &mut pressed_by(&mut pressed_here, peer, generation).buttons;
                        if b.pressed {
                            buttons.insert(b.button);
                        } else {
                            buttons.remove(&b.button);
                        }
                        let _ = events_tx.send(RemoteInputEvent::PointerButton {
                            button: b.button,
                            pressed: b.pressed,
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::SCROLL_TYPE_URL => {
                    if let Ok(s) = input::decode_scroll(&payload) {
                        let _ = events_tx.send(RemoteInputEvent::Scroll {
                            horizontal: s.horizontal_120ths as f64 / 120.0,
                            vertical: s.vertical_120ths as f64 / 120.0,
                        });
                    }
                }
                _ => {}
            },
        }
    }
}

async fn send_input_key(
    peers: &PeersHandle,
    peer: PeerId,
    generation: SessionGen,
    hid_usage: u32,
    pressed: bool,
    cache: &mut HashMap<(PeerId, SessionGen), u64>,
) {
    if let Ok(Some((cur_gen, session))) = peers.session_for(peer, LinkPreference::Fastest).await
        && cur_gen == generation
        && let Ok(cid) = crate::wire::ensure_capability_open(
            peers,
            peer,
            generation,
            &session,
            input::CAPABILITY_NAME,
            input::CAPABILITY_MAJOR,
            cache,
        )
        .await
    {
        let payload = v2::capabilities::input::InputKey { hid_usage, pressed }.encode_to_vec();
        let _ = session.send_record(cid, input::KEY_TYPE_URL, payload).await;
    }
}

async fn send_input_button(
    peers: &PeersHandle,
    peer: PeerId,
    generation: SessionGen,
    button: i32,
    pressed: bool,
    cache: &mut HashMap<(PeerId, SessionGen), u64>,
) {
    if let Ok(Some((cur_gen, session))) = peers.session_for(peer, LinkPreference::Fastest).await
        && cur_gen == generation
        && let Ok(cid) = crate::wire::ensure_capability_open(
            peers,
            peer,
            generation,
            &session,
            input::CAPABILITY_NAME,
            input::CAPABILITY_MAJOR,
            cache,
        )
        .await
    {
        let payload = v2::capabilities::input::InputPointerButton { button, pressed }.encode_to_vec();
        let _ = session
            .send_record(cid, input::POINTER_BUTTON_TYPE_URL, payload)
            .await;
    }
}
