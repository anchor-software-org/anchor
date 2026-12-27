//! `TestPhonePeer`: real `anchor/2` QUIC mTLS peer acting as a mobile client
//! for screen streaming (H.264 datagrams + control records) and remote input.

use std::time::Duration;

use crate::h264::{SpsInfo, parse_access_unit};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, Session, SessionEvent, SessionIdentity,
    TrustedPeer, input, screen, v2,
    video_frame::{FRAME_KIND_SCREEN, FrameHeader, Reassembler},
};
use prost::Message as _;
use rcgen::generate_simple_self_signed;
use tokio::sync::broadcast;

use crate::sway_harness::ReadyInfo;

#[derive(Clone)]
pub struct PhoneIdentity {
    pub peer_id: PeerId,
    pub display_name: String,
    pub cert_fingerprint: [u8; SHA256_BYTES],
    identity: EndpointIdentity,
}

impl PhoneIdentity {
    pub fn generate(byte: u8, display_name: &str) -> Self {
        let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let cert_fingerprint = identity.certificate_fingerprint().unwrap();
        Self {
            peer_id: PeerId([byte; NODE_ID_BYTES]),
            display_name: display_name.to_string(),
            cert_fingerprint,
            identity,
        }
    }

    pub fn to_trusted_peer(&self) -> TrustedPeer {
        TrustedPeer {
            id: self.peer_id,
            display_name: self.display_name.clone(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: self.cert_fingerprint,
            server_name: "anchor.local".into(),
        }
    }
}

pub struct TestPhonePeer {
    pub peer_id: PeerId,
    pub desktop_id: PeerId,
    peers: PeersHandle,
    session: Session,
    pub screen_cid: u64,
    pub flow_id: u64,
    pub input_cid: u64,
    events: broadcast::Receiver<PeerEvent>,
    reassembler: Reassembler,
    /// Desktop stream clock of the last complete frame, in microseconds.
    pub last_frame_pts_us: u64,
    /// Number of the last complete frame. Like the Android app, anything not
    /// newer is thrown away, even after a stream restarts.
    last_sequence: Option<u64>,
}

impl TestPhonePeer {
    pub async fn connect(id: PhoneIdentity, desktop: &ReadyInfo) -> Self {
        let desktop_id = desktop.peer_id();
        let peers = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: id.identity,
            session_identity: SessionIdentity {
                node_id: id.peer_id.0,
                display_name: id.display_name.clone(),
                device_kind: v2::DeviceKind::Phone as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.phone".into(),
                    capabilities: vec![screen::advertisement(), input::advertisement()],
                }],
            },
        })
        .expect("start TestPhonePeer endpoint");

        peers
            .add_trusted_peer(TrustedPeer {
                id: desktop_id,
                display_name: "Desktop".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                certificate_fingerprint: desktop.cert_fingerprint(),
                server_name: "anchor.local".into(),
            })
            .await
            .unwrap();
        peers
            .record_address(desktop_id, PeerEndpoint::Udp(desktop.addr), LinkKind::LanWifi)
            .await
            .unwrap();

        let mut events = peers.subscribe();
        peers.connect(desktop_id).await.expect("connect to desktop");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if peers
                    .peer(desktop_id)
                    .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("phone connected to desktop");

        let (_, session) = peers
            .active_session(desktop_id)
            .await
            .unwrap()
            .expect("active session");

        // Open org.anchor.screen@1
        let (screen_req, screen_cid) = session
            .request_capability_open(
                screen::ENDPOINT_ID,
                screen::CAPABILITY_NAME,
                screen::CAPABILITY_MAJOR,
            )
            .await
            .unwrap();
        wait_cap_opened(&mut events, screen_req, screen_cid).await;

        // Open screen frame datagram flow
        let (flow_req, flow_id) = session
            .request_datagram_flow_open(screen_cid, screen::FRAME_TYPE_URL)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(PeerEvent::SessionEvent {
                    event:
                        SessionEvent::DatagramFlowOpened {
                            response_to,
                            flow_id: opened,
                        },
                    ..
                }) = events.recv().await
                    && response_to == flow_req
                    && opened == flow_id
                {
                    return;
                }
            }
        })
        .await
        .expect("screen datagram flow opened");

        // Open org.anchor.input@1
        let (input_req, input_cid) = session
            .request_capability_open(
                input::ENDPOINT_ID,
                input::CAPABILITY_NAME,
                input::CAPABILITY_MAJOR,
            )
            .await
            .unwrap();
        wait_cap_opened(&mut events, input_req, input_cid).await;

        Self {
            peer_id: id.peer_id,
            desktop_id,
            peers,
            session,
            screen_cid,
            flow_id,
            input_cid,
            events,
            reassembler: Reassembler::default(),
            last_frame_pts_us: 0,
            last_sequence: None,
        }
    }

    pub async fn send_screen_start(&self, output_id: &str) {
        let bytes = v2::capabilities::screen::ScreenStart {
            max_fps: 60,
            target_bitrate_kbps: 10_000,
            output_id: output_id.to_string(),
        }
        .encode_to_vec();
        self.session
            .send_record(self.screen_cid, screen::START_TYPE_URL, bytes)
            .await
            .unwrap();
    }

    /// What a real phone sends when its decoder loses a frame.
    pub async fn send_request_keyframe(&self) {
        let _ = self
            .session
            .send_record(self.screen_cid, screen::REQUEST_KEYFRAME_TYPE_URL, Vec::new())
            .await;
    }

    pub async fn send_screen_stop(&self) {
        let bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
        self.session
            .send_record(self.screen_cid, screen::STOP_TYPE_URL, bytes)
            .await
            .unwrap();
    }

    pub async fn send_select_output(&self, output_id: &str) {
        let bytes = v2::capabilities::screen::ScreenSelectOutput {
            output_id: output_id.to_string(),
        }
        .encode_to_vec();
        self.session
            .send_record(self.screen_cid, screen::SELECT_OUTPUT_TYPE_URL, bytes)
            .await
            .unwrap();
    }

    pub async fn send_pointer_absolute(
        &self,
        x_norm: f64,
        y_norm: f64,
        target_output_name: Option<&str>,
    ) {
        let payload = v2::capabilities::input::InputPointerAbsolute {
            x: (x_norm.clamp(0.0, 1.0) * 65_535.0).round() as u32,
            y: (y_norm.clamp(0.0, 1.0) * 65_535.0).round() as u32,
            target_output_name: target_output_name.unwrap_or("").to_string(),
        }
        .encode_to_vec();
        self.session
            .send_record(self.input_cid, input::POINTER_ABSOLUTE_TYPE_URL, payload)
            .await
            .unwrap();
    }

    pub async fn send_pointer_button(
        &self,
        button: v2::capabilities::input::PointerButton,
        pressed: bool,
    ) {
        let payload = v2::capabilities::input::InputPointerButton {
            button: button as i32,
            pressed,
        }
        .encode_to_vec();
        self.session
            .send_record(self.input_cid, input::POINTER_BUTTON_TYPE_URL, payload)
            .await
            .unwrap();
    }

    pub async fn send_key_hid(&self, hid_usage: u32, pressed: bool) {
        let payload = v2::capabilities::input::InputKey { hid_usage, pressed }.encode_to_vec();
        self.session
            .send_record(self.input_cid, input::KEY_TYPE_URL, payload)
            .await
            .unwrap();
    }

    /// Receive the next complete reassembled H.264 Annex-B access unit.
    pub async fn recv_h264_frame(&mut self, timeout: Duration) -> Result<Vec<u8>, String> {
        let deadline = tokio::time::Instant::now() + timeout;
        while let Some(rem) = deadline.checked_duration_since(tokio::time::Instant::now()) {
            let dgram = tokio::time::timeout(rem, self.session.recv_datagram())
                .await
                .map_err(|_| "timed out waiting for H.264 datagram".to_string())?
                .map_err(|e| format!("recv_datagram failed: {e}"))?;
            if let Some(au) = self.reassembler.add_datagram(
                &dgram,
                FRAME_KIND_SCREEN,
                self.screen_cid,
                self.flow_id,
            ) {
                if let Ok((header, _)) = FrameHeader::decode(&dgram) {
                    if self.last_sequence.is_some_and(|last| header.sequence <= last) {
                        continue;
                    }
                    self.last_sequence = Some(header.sequence);
                    self.last_frame_pts_us = header.presentation_time_us;
                }
                return Ok(au);
            }
        }
        Err("timed out assembling H.264 frame".into())
    }

    /// Wait until a `ScreenOutputList` matching `pred` arrives.
    pub async fn wait_output_list<F>(
        &mut self,
        timeout: Duration,
        mut pred: F,
    ) -> Result<Vec<screen::ScreenOutput>, String>
    where
        F: FnMut(&[screen::ScreenOutput]) -> bool,
    {
        tokio::time::timeout(timeout, async {
            loop {
                match self.events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        event:
                            SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == screen::OUTPUT_LIST_TYPE_URL => {
                        if let Ok(list) =
                            v2::capabilities::screen::ScreenOutputList::decode(payload.as_slice())
                            && pred(&list.outputs)
                        {
                            return Ok(list.outputs);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("peer events closed".into());
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| "timed out waiting for matching ScreenOutputList".to_string())?
    }

    /// Wait until a `ScreenStatus` with `expected_state` arrives.
    pub async fn wait_screen_status(
        &mut self,
        expected_state: v2::capabilities::screen::ScreenState,
        timeout: Duration,
    ) -> Result<screen::ScreenStatus, String> {
        tokio::time::timeout(timeout, async {
            loop {
                match self.events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        event:
                            SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == screen::STATUS_TYPE_URL => {
                        if let Ok(st) = screen::ScreenStatus::decode(payload.as_slice())
                            && st.state == expected_state as i32
                        {
                            return Ok(st);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("peer events closed".into());
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| format!("timed out waiting for ScreenStatus({expected_state:?})"))?
    }

    pub async fn disconnect(self) {
        let _ = self.peers.disconnect(self.desktop_id).await;
        self.peers.shutdown().await;
    }
}

async fn wait_cap_opened(
    events: &mut broadcast::Receiver<PeerEvent>,
    expected_req: u64,
    expected_cid: u64,
) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityOpened {
                        response_to,
                        capability_session_id,
                    },
                ..
            }) = events.recv().await
                && response_to == expected_req
                && capability_session_id == expected_cid
            {
                return;
            }
        }
    })
    .await
    .expect("capability opened");
}

/// Wait for a decodable keyframe (SPS + PPS + IDR) of exactly `expected_w` x `expected_h`.
pub async fn recv_sps_idr_with_dims(
    peer: &mut TestPhonePeer,
    expected_w: u32,
    expected_h: u32,
    timeout: Duration,
) -> SpsInfo {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_sps = None;
    while let Some(rem) = deadline.checked_duration_since(tokio::time::Instant::now()) {
        if let Ok(au) = peer.recv_h264_frame(rem).await {
            let parsed = parse_access_unit(&au);
            if parsed.has_sps && parsed.has_pps && parsed.has_idr
                && let Some(sps) = parsed.sps
            {
                if sps.width == expected_w && sps.height == expected_h {
                    return sps;
                }
                last_sps = Some(sps);
            }
        }
    }
    panic!(
        "timed out waiting for H.264 SPS+PPS+IDR {expected_w}x{expected_h} (last seen: {last_sps:?})"
    );
}
