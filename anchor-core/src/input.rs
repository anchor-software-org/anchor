//! `InputHandle`: over-the-wire `org.anchor.input@1` key/pointer dispatch
//! plus per-`(PeerId, SessionGen)` held-input tracking that auto-releases all
//! held keys and buttons on disconnect.

use std::collections::{HashMap, HashSet};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen, input, v2,
};
use prost::Message as _;
use tokio::sync::{broadcast, mpsc, watch};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputState {
    pub held_keys_by_peer: HashMap<PeerId, Vec<u32>>,
    pub held_buttons_by_peer: HashMap<PeerId, Vec<u32>>,
    pub inbound_held_keys_by_peer: HashMap<PeerId, Vec<u32>>,
    pub inbound_held_buttons_by_peer: HashMap<PeerId, Vec<i32>>,
    pub received_keys: Vec<(PeerId, u32, bool)>,
    pub received_buttons: Vec<(PeerId, i32, bool)>,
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

/// Peer-attributed remote input event emitted by `InputHandle::subscribe_events()`.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerInputEvent {
    pub peer: PeerId,
    pub event: RemoteInputEvent,
}

#[derive(Clone)]
pub struct InputHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<InputState>,
    events_tx: broadcast::Sender<PeerInputEvent>,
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

    pub fn subscribe_events(&self) -> broadcast::Receiver<PeerInputEvent> {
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

#[derive(Default)]
struct InboundPeerHeld {
    keys: HashSet<u32>,
    buttons: HashSet<i32>,
}

async fn run_input_actor(
    peers: PeersHandle,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    state_tx: watch::Sender<InputState>,
    events_tx: broadcast::Sender<PeerInputEvent>,
) {
    let mut held: HashMap<PeerId, PeerHeld> = HashMap::new();
    let mut inbound_held: HashMap<(PeerId, SessionGen), InboundPeerHeld> = HashMap::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut received_keys: Vec<(PeerId, u32, bool)> = Vec::new();
    let mut received_buttons: Vec<(PeerId, i32, bool)> = Vec::new();
    let mut total_auto_releases = 0u64;

    let publish = |held: &HashMap<PeerId, PeerHeld>,
                   inbound_held: &HashMap<(PeerId, SessionGen), InboundPeerHeld>,
                   received_keys: &[(PeerId, u32, bool)],
                   received_buttons: &[(PeerId, i32, bool)],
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
        let mut inbound_keys_map: HashMap<PeerId, HashSet<u32>> = HashMap::new();
        let mut inbound_buttons_map: HashMap<PeerId, HashSet<i32>> = HashMap::new();
        for ((peer, _), h) in inbound_held {
            if !h.keys.is_empty() {
                inbound_keys_map.entry(*peer).or_default().extend(&h.keys);
            }
            if !h.buttons.is_empty() {
                inbound_buttons_map
                    .entry(*peer)
                    .or_default()
                    .extend(&h.buttons);
            }
        }
        let inbound_held_keys_by_peer = inbound_keys_map
            .into_iter()
            .map(|(p, set)| {
                let mut v: Vec<_> = set.into_iter().collect();
                v.sort();
                (p, v)
            })
            .collect();
        let inbound_held_buttons_by_peer = inbound_buttons_map
            .into_iter()
            .map(|(p, set)| {
                let mut v: Vec<_> = set.into_iter().collect();
                v.sort();
                (p, v)
            })
            .collect();
        let _ = tx.send(InputState {
            held_keys_by_peer: keys_map,
            held_buttons_by_peer: buttons_map,
            inbound_held_keys_by_peer,
            inbound_held_buttons_by_peer,
            received_keys: received_keys.to_vec(),
            received_buttons: received_buttons.to_vec(),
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
                publish(
                    &held,
                    &inbound_held,
                    &received_keys,
                    &received_buttons,
                    total_auto_releases,
                    &state_tx,
                );
            }
            Cmd::KeyUp { peer, keycode } => {
                if let Some(entry) = held.get_mut(&peer) {
                    entry.keys.remove(&keycode);
                    let generation = entry.generation;
                    send_input_key(&peers, peer, generation, keycode, false, &mut open_outbound)
                        .await;
                    publish(
                        &held,
                        &inbound_held,
                        &received_keys,
                        &received_buttons,
                        total_auto_releases,
                        &state_tx,
                    );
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
                publish(
                    &held,
                    &inbound_held,
                    &received_keys,
                    &received_buttons,
                    total_auto_releases,
                    &state_tx,
                );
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
                    publish(
                        &held,
                        &inbound_held,
                        &received_keys,
                        &received_buttons,
                        total_auto_releases,
                        &state_tx,
                    );
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
                let mut released = 0u64;
                if let Some(entry) = held.get(&peer)
                    && entry.generation == generation
                {
                    released += (entry.keys.len() + entry.buttons.len()) as u64;
                    held.remove(&peer);
                }
                if let Some(inbound) = inbound_held.remove(&(peer, generation)) {
                    let mut keys: Vec<u32> = inbound.keys.into_iter().collect();
                    keys.sort();
                    for hid_usage in keys {
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::KeyHid {
                                hid_usage,
                                pressed: false,
                            },
                        });
                        received_keys.push((peer, hid_usage, false));
                        released += 1;
                    }
                    let mut buttons: Vec<i32> = inbound.buttons.into_iter().collect();
                    buttons.sort();
                    for button in buttons {
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::PointerButton {
                                button,
                                pressed: false,
                            },
                        });
                        received_buttons.push((peer, button, false));
                        released += 1;
                    }
                }
                if released > 0 {
                    total_auto_releases += released;
                    publish(
                        &held,
                        &inbound_held,
                        &received_keys,
                        &received_buttons,
                        total_auto_releases,
                        &state_tx,
                    );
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
                        if k.pressed {
                            inbound_held
                                .entry((peer, generation))
                                .or_default()
                                .keys
                                .insert(k.hid_usage);
                        } else if let Some(entry) = inbound_held.get_mut(&(peer, generation)) {
                            entry.keys.remove(&k.hid_usage);
                            if entry.keys.is_empty() && entry.buttons.is_empty() {
                                inbound_held.remove(&(peer, generation));
                            }
                        }
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::KeyHid {
                                hid_usage: k.hid_usage,
                                pressed: k.pressed,
                            },
                        });
                        received_keys.push((peer, k.hid_usage, k.pressed));
                        publish(
                            &held,
                            &inbound_held,
                            &received_keys,
                            &received_buttons,
                            total_auto_releases,
                            &state_tx,
                        );
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::TEXT_TYPE_URL => {
                    if let Ok(t) = input::decode_text(&payload) {
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::Text(t.text_utf8),
                        });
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
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::PointerAbsolute {
                                x_norm: (p.x.min(65_535) as f64) / 65_535.0,
                                y_norm: (p.y.min(65_535) as f64) / 65_535.0,
                                target_output_name: target,
                            },
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::POINTER_RELATIVE_TYPE_URL => {
                    if let Ok(p) = input::decode_pointer_relative(&payload) {
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::PointerRelative {
                                dx: p.dx_1000ths as f64 / 1000.0,
                                dy: p.dy_1000ths as f64 / 1000.0,
                            },
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::POINTER_BUTTON_TYPE_URL => {
                    if let Ok(b) = input::decode_pointer_button(&payload) {
                        if b.pressed {
                            inbound_held
                                .entry((peer, generation))
                                .or_default()
                                .buttons
                                .insert(b.button);
                        } else if let Some(entry) = inbound_held.get_mut(&(peer, generation)) {
                            entry.buttons.remove(&b.button);
                            if entry.keys.is_empty() && entry.buttons.is_empty() {
                                inbound_held.remove(&(peer, generation));
                            }
                        }
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::PointerButton {
                                button: b.button,
                                pressed: b.pressed,
                            },
                        });
                        received_buttons.push((peer, b.button, b.pressed));
                        publish(
                            &held,
                            &inbound_held,
                            &received_keys,
                            &received_buttons,
                            total_auto_releases,
                            &state_tx,
                        );
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::SCROLL_TYPE_URL => {
                    if let Ok(s) = input::decode_scroll(&payload) {
                        let _ = events_tx.send(PeerInputEvent {
                            peer,
                            event: RemoteInputEvent::Scroll {
                                horizontal: s.horizontal_120ths as f64 / 120.0,
                                vertical: s.vertical_120ths as f64 / 120.0,
                            },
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
