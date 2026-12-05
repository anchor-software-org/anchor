use std::sync::{Arc, Mutex};
use std::time::Duration;

use anchor_core::{
    ActiveCallInfo, AnchorCore, BluetoothAdapterStatus, BluetoothBackend, BluetoothDeviceInfo,
    CallAudioProbe, CallPhase, CoreConfig, EnvironmentCapabilities, UUID_A2DP_SOURCE, UUID_HFP_AG,
    VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerId, PeersHandle, SHA256_BYTES, SessionIdentity, TrustedPeer, v2,
};
use proptest::prelude::*;
use rcgen::generate_simple_self_signed;

struct MockBtState {
    adapter: BluetoothAdapterStatus,
    devices: Vec<BluetoothDeviceInfo>,
    hfp_active: bool,
    a2dp_active: bool,
    mic_muted: bool,
    call_volume: f32,
}

#[derive(Clone)]
struct MockBluetoothBackend {
    inner: Arc<Mutex<MockBtState>>,
}

impl MockBluetoothBackend {
    fn new(powered: bool, soft_blocked: bool, devices: Vec<BluetoothDeviceInfo>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(MockBtState {
                adapter: BluetoothAdapterStatus {
                    available: true,
                    powered: powered && !soft_blocked,
                    soft_blocked,
                    name: "vm-hci0".into(),
                    discovering: false,
                },
                devices,
                hfp_active: false,
                a2dp_active: false,
                mic_muted: false,
                call_volume: 0.8,
            })),
        }
    }
}

impl BluetoothBackend for MockBluetoothBackend {
    fn probe_adapter(&self) -> BluetoothAdapterStatus {
        self.inner.lock().unwrap().adapter.clone()
    }

    fn set_powered(&self, powered: bool) -> Result<(), String> {
        let mut s = self.inner.lock().unwrap();
        if powered && s.adapter.soft_blocked {
            return Err("Bluetooth adapter is soft-blocked".into());
        }
        s.adapter.powered = powered;
        if !powered {
            for d in &mut s.devices {
                d.connected = false;
            }
            s.hfp_active = false;
            s.a2dp_active = false;
        }
        Ok(())
    }

    fn list_devices(&self) -> Result<Vec<BluetoothDeviceInfo>, String> {
        Ok(self.inner.lock().unwrap().devices.clone())
    }

    fn connect_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let mut s = self.inner.lock().unwrap();
        if !s.adapter.powered {
            return Err("Bluetooth adapter is powered off".into());
        }
        let dev = s
            .devices
            .iter_mut()
            .find(|d| d.address == mac)
            .ok_or_else(|| "device not found".to_string())?;
        dev.connected = true;
        s.a2dp_active = dev.supports_a2dp();
        Ok(())
    }

    fn disconnect_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let mut s = self.inner.lock().unwrap();
        if let Some(dev) = s.devices.iter_mut().find(|d| d.address == mac) {
            dev.connected = false;
        }
        s.hfp_active = false;
        s.a2dp_active = false;
        Ok(())
    }

    fn probe_call_audio(&self, mac: Option<[u8; 6]>) -> CallAudioProbe {
        let s = self.inner.lock().unwrap();
        let any_conn = s.adapter.powered
            && mac.is_some_and(|m| s.devices.iter().any(|d| d.address == m && d.connected));
        CallAudioProbe {
            hfp_active: any_conn && s.hfp_active,
            a2dp_active: any_conn && s.a2dp_active,
            mic_muted: s.mic_muted,
            call_volume: s.call_volume,
            active_device_mac: if any_conn { mac } else { None },
        }
    }

    fn set_call_audio_route(&self, mac: [u8; 6], route_to_pc: bool) -> Result<(), String> {
        let mut s = self.inner.lock().unwrap();
        if !s.adapter.powered {
            return Err("Bluetooth adapter is powered off".into());
        }
        let connected = s
            .devices
            .iter()
            .any(|d| d.address == mac && d.connected && d.supports_hfp());
        if !connected {
            return Err("HFP device is not connected".into());
        }
        s.hfp_active = route_to_pc;
        s.a2dp_active = !route_to_pc;
        Ok(())
    }

    fn set_mic_muted(&self, muted: bool) -> Result<(), String> {
        self.inner.lock().unwrap().mic_muted = muted;
        Ok(())
    }

    fn set_call_volume(&self, volume: f32) -> Result<(), String> {
        self.inner.lock().unwrap().call_volume = volume.clamp(0.0, 1.0);
        Ok(())
    }
}

fn make_cert() -> (EndpointIdentity, [u8; SHA256_BYTES]) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let id = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fp = id.certificate_fingerprint().unwrap();
    (id, fp)
}

fn phone_bt_device(mac: [u8; 6], name: &str, connected: bool) -> BluetoothDeviceInfo {
    BluetoothDeviceInfo {
        address: mac,
        object_path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01".into(),
        name: name.into(),
        paired: true,
        trusted: true,
        connected,
        uuids: vec![UUID_HFP_AG.into(), UUID_A2DP_SOURCE.into()],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bluetooth_auto_binds_by_name_and_coexists_with_quic_link() {
    let phone_mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01];
    let backend = Arc::new(MockBluetoothBackend::new(
        true,
        false,
        vec![phone_bt_device(phone_mac, "Pixel 9 Pro", false)],
    ));

    let (d_id, d_fp) = make_cert();
    let (p_id, p_fp) = make_cert();
    let desktop_peer = PeerId([0xD1; NODE_ID_BYTES]);
    let phone_peer = PeerId([0xE1; NODE_ID_BYTES]);

    let dir = tempfile::tempdir().unwrap();
    let core = AnchorCore::start_with_bluetooth(
        CoreConfig {
            endpoint: EndpointConfig {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                identity: d_id,
                session_identity: SessionIdentity {
                    node_id: desktop_peer.0,
                    display_name: "Workstation".into(),
                    device_kind: v2::DeviceKind::Desktop as i32,
                    endpoints: vec![],
                },
            },
            shared_folder: dir.path().to_path_buf(),
            environment: EnvironmentCapabilities::default(),
            output_backend: Box::new(VirtualOutputBackend::default()),
        },
        backend.clone(),
    )
    .unwrap();

    let phone = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: p_id,
        session_identity: SessionIdentity {
            node_id: phone_peer.0,
            display_name: "Pixel 9 Pro".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            endpoints: vec![],
        },
    })
    .unwrap();

    // Trust and connect over real loopback QUIC first.
    core.peers
        .add_trusted_peer(TrustedPeer {
            id: phone_peer,
            display_name: "Pixel 9 Pro".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: p_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    core.peers
        .record_address(
            phone_peer,
            PeerEndpoint::Udp(phone.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();
    phone
        .add_trusted_peer(TrustedPeer {
            id: desktop_peer,
            display_name: "Workstation".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: d_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone
        .record_address(
            desktop_peer,
            PeerEndpoint::Udp(core.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();
    core.peers.connect(phone_peer).await.unwrap();

    // Refresh Bluetooth: should auto-bind "Pixel 9 Pro" by name.
    core.bluetooth.refresh().await;
    assert_eq!(
        core.bluetooth.state().peer_bindings.get(&phone_peer),
        Some(&phone_mac)
    );

    // Connect Bluetooth -> PeerManager must now show BOTH LanWifi AND Bluetooth!
    core.bluetooth.connect_peer(phone_peer).await.unwrap();
    let snap = core
        .peers
        .watch()
        .borrow()
        .iter()
        .find(|p| p.id == phone_peer)
        .unwrap()
        .clone();
    assert_eq!(snap.active_links, vec![LinkKind::LanWifi, LinkKind::Bluetooth]);
    assert!(matches!(
        snap.connection,
        PeerConnectionState::Connected {
            active_link: LinkKind::LanWifi,
            ..
        }
    ));

    // Disconnect Bluetooth -> QUIC LanWifi link MUST stay alive!
    core.bluetooth.disconnect_peer(phone_peer).await.unwrap();
    let snap2 = core
        .peers
        .watch()
        .borrow()
        .iter()
        .find(|p| p.id == phone_peer)
        .unwrap()
        .clone();
    assert_eq!(snap2.active_links, vec![LinkKind::LanWifi]);

    // Reconnect Bluetooth, then drop QUIC -> Peer stays Connected via Bluetooth!
    core.bluetooth.connect_peer(phone_peer).await.unwrap();
    phone.disconnect(desktop_peer).await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let snap3 = core
        .peers
        .watch()
        .borrow()
        .iter()
        .find(|p| p.id == phone_peer)
        .unwrap()
        .clone();
    assert_eq!(snap3.active_links, vec![LinkKind::Bluetooth]);
    assert!(matches!(
        snap3.connection,
        PeerConnectionState::Connected {
            active_link: LinkKind::Bluetooth,
            ..
        }
    ));

    core.shutdown().await;
    phone.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bluetooth_call_audio_route_mute_and_volume_invariants() {
    let phone_mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x02];
    let backend = Arc::new(MockBluetoothBackend::new(
        false,
        true,
        vec![phone_bt_device(phone_mac, "Pixel 9 Pro", false)],
    ));

    let (d_id, _) = make_cert();
    let (_, p_fp) = make_cert();
    let phone_peer = PeerId([0xE2; NODE_ID_BYTES]);
    let dir = tempfile::tempdir().unwrap();
    let core = AnchorCore::start_with_bluetooth(
        CoreConfig {
            endpoint: EndpointConfig {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                identity: d_id,
                session_identity: SessionIdentity {
                    node_id: [0xD2; NODE_ID_BYTES],
                    display_name: "Workstation".into(),
                    device_kind: v2::DeviceKind::Desktop as i32,
                    endpoints: vec![],
                },
            },
            shared_folder: dir.path().to_path_buf(),
            environment: EnvironmentCapabilities::default(),
            output_backend: Box::new(VirtualOutputBackend::default()),
        },
        backend.clone(),
    )
    .unwrap();

    core.peers
        .add_trusted_peer(TrustedPeer {
            id: phone_peer,
            display_name: "Pixel 9 Pro".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: p_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    core.bluetooth.bind_peer(phone_peer, phone_mac).await;

    // While soft-blocked, powering on fails cleanly with an error.
    assert!(core.bluetooth.set_powered(true).await.is_err());
    assert!(core.bluetooth.state().adapter.soft_blocked);

    // Unblock and power on.
    backend.inner.lock().unwrap().adapter.soft_blocked = false;
    core.bluetooth.set_powered(true).await.unwrap();
    core.bluetooth.connect_peer(phone_peer).await.unwrap();

    // Incoming call -> route audio to PC -> mute -> clamp volume -> end call.
    core.bluetooth
        .set_active_call(Some(ActiveCallInfo {
            peer: phone_peer,
            caller_name: "Alex Rivera".into(),
            caller_number: "+1 555-0142".into(),
            phase: CallPhase::Active,
            audio_on_pc: false,
            started_at_unix_ms: 1_700_000_000_000,
        }))
        .await;
    core.bluetooth
        .set_call_audio_route(phone_peer, true)
        .await
        .unwrap();
    assert!(core.bluetooth.state().call_audio.hfp_active);
    assert!(
        core.bluetooth
            .state()
            .call_audio
            .active_call
            .as_ref()
            .unwrap()
            .audio_on_pc
    );

    core.bluetooth.set_mic_muted(true).await.unwrap();
    assert!(core.bluetooth.state().call_audio.mic_muted);

    core.bluetooth.set_call_volume(1.75).await.unwrap();
    assert_eq!(core.bluetooth.state().call_audio.call_volume, 1.0);
    core.bluetooth.set_call_volume(-0.25).await.unwrap();
    assert_eq!(core.bluetooth.state().call_audio.call_volume, 0.0);
    core.bluetooth.set_call_volume(0.65).await.unwrap();
    assert!((core.bluetooth.state().call_audio.call_volume - 0.65).abs() < 0.001);

    // Powering off adapter must immediately clear HFP + Bluetooth link slot.
    core.bluetooth.set_powered(false).await.unwrap();
    let bt = core.bluetooth.state();
    assert!(!bt.adapter.powered);
    assert!(!bt.call_audio.hfp_active);
    let snap = core
        .peers
        .watch()
        .borrow()
        .iter()
        .find(|p| p.id == phone_peer)
        .unwrap()
        .clone();
    assert!(!snap.active_links.contains(&LinkKind::Bluetooth));

    core.shutdown().await;
}

#[derive(Clone, Debug)]
enum BtAction {
    Power(bool),
    Connect,
    Disconnect,
    RouteToPc(bool),
    Mute(bool),
    Volume(f32),
}

fn bt_action_strategy() -> impl Strategy<Value = BtAction> {
    prop_oneof![
        any::<bool>().prop_map(BtAction::Power),
        Just(BtAction::Connect),
        Just(BtAction::Disconnect),
        any::<bool>().prop_map(BtAction::RouteToPc),
        any::<bool>().prop_map(BtAction::Mute),
        (-1.0f32..2.5f32).prop_map(BtAction::Volume),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn prop_bluetooth_and_call_audio_state_machine_invariants(
        actions in prop::collection::vec(bt_action_strategy(), 1..25)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mac = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
            let backend = Arc::new(MockBluetoothBackend::new(
                true,
                false,
                vec![phone_bt_device(mac, "Test Phone", false)],
            ));
            let (d_id, _) = make_cert();
            let (_, p_fp) = make_cert();
            let phone_peer = PeerId([0x99; NODE_ID_BYTES]);
            let dir = tempfile::tempdir().unwrap();
            let core = AnchorCore::start_with_bluetooth(
                CoreConfig {
                    endpoint: EndpointConfig {
                        bind_address: "127.0.0.1:0".parse().unwrap(),
                        identity: d_id,
                        session_identity: SessionIdentity {
                            node_id: [0x88; NODE_ID_BYTES],
                            display_name: "VM".into(),
                            device_kind: v2::DeviceKind::Desktop as i32,
                            endpoints: vec![],
                        },
                    },
                    shared_folder: dir.path().to_path_buf(),
                    environment: EnvironmentCapabilities::default(),
                    output_backend: Box::new(VirtualOutputBackend::default()),
                },
                backend,
            )
            .unwrap();

            core.peers
                .add_trusted_peer(TrustedPeer {
                    id: phone_peer,
                    display_name: "Test Phone".into(),
                    device_kind: v2::DeviceKind::Phone as i32,
                    certificate_fingerprint: p_fp,
                    server_name: "anchor.local".into(),
                })
                .await
                .unwrap();
            core.bluetooth.bind_peer(phone_peer, mac).await;

            for action in actions {
                match action {
                    BtAction::Power(on) => { let _ = core.bluetooth.set_powered(on).await; }
                    BtAction::Connect => { let _ = core.bluetooth.connect_peer(phone_peer).await; }
                    BtAction::Disconnect => { let _ = core.bluetooth.disconnect_peer(phone_peer).await; }
                    BtAction::RouteToPc(pc) => { let _ = core.bluetooth.set_call_audio_route(phone_peer, pc).await; }
                    BtAction::Mute(m) => { let _ = core.bluetooth.set_mic_muted(m).await; }
                    BtAction::Volume(v) => { let _ = core.bluetooth.set_call_volume(v).await; }
                }

                let st = core.bluetooth.state();
                let snap = core
                    .peers
                    .watch()
                    .borrow()
                    .iter()
                    .find(|p| p.id == phone_peer)
                    .unwrap()
                    .clone();
                let dev_connected = st
                    .device_for_peer(phone_peer)
                    .is_some_and(|d| d.connected);
                let bt_in_peers = snap.active_links.contains(&LinkKind::Bluetooth);

                // Invariant 1: Volume is always strictly clamped to [0.0, 1.0].
                assert!((0.0..=1.0).contains(&st.call_audio.call_volume));
                // Invariant 2: PeerManager's Bluetooth link slot ALWAYS matches adapter.powered && dev.connected.
                assert_eq!(bt_in_peers, st.adapter.powered && dev_connected);
                // Invariant 3: HFP call audio can NEVER be active when adapter is off or device disconnected.
                if !st.adapter.powered || !dev_connected {
                    assert!(!st.call_audio.hfp_active);
                }
            }

            core.shutdown().await;
        });
    }
}
