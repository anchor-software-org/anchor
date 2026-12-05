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

#[derive(Clone)]
pub struct InputHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<InputState>,
}

impl InputHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(256);
        let (state_tx, state_rx) = watch::channel(InputState::default());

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

        tokio::spawn(run_input_actor(peers, cmd_rx, state_tx));
        Self { cmd_tx, state_rx }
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

async fn run_input_actor(
    peers: PeersHandle,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    state_tx: watch::Sender<InputState>,
) {
    let mut held: HashMap<PeerId, PeerHeld> = HashMap::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut received_keys: Vec<(PeerId, u32, bool)> = Vec::new();
    let mut received_buttons: Vec<(PeerId, i32, bool)> = Vec::new();
    let mut total_auto_releases = 0u64;

    let publish = |held: &HashMap<PeerId, PeerHeld>,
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
        let _ = tx.send(InputState {
            held_keys_by_peer: keys_map,
            held_buttons_by_peer: buttons_map,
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
                        &received_keys,
                        &received_buttons,
                        total_auto_releases,
                        &state_tx,
                    );
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
                if let Some(entry) = held.get(&peer)
                    && entry.generation == generation
                {
                    let released = (entry.keys.len() + entry.buttons.len()) as u64;
                    held.remove(&peer);
                    total_auto_releases += released;
                    publish(
                        &held,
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
                        received_keys.push((peer, k.hid_usage, k.pressed));
                        publish(
                            &held,
                            &received_keys,
                            &received_buttons,
                            total_auto_releases,
                            &state_tx,
                        );
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == input::POINTER_BUTTON_TYPE_URL => {
                    if let Ok(b) = input::decode_pointer_button(&payload) {
                        received_buttons.push((peer, b.button, b.pressed));
                        publish(
                            &held,
                            &received_keys,
                            &received_buttons,
                            total_auto_releases,
                            &state_tx,
                        );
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
