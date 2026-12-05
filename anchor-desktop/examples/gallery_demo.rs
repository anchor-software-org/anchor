//! Standalone mock gallery screenshot generator for Anchor v2 Desktop.
//!
//! Spins up an isolated `AnchorCore` + loopback mock `Pixel 9 Pro` and
//! `Galaxy Tab S10` peers over `127.0.0.1:0` with 100% synthetic data
//! (zero real device IDs, contacts, or config mutations), then captures
//! clean screenshots of each view via Sway + `grim`.

use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anchor::ui::{AnchorApp, icons::AnchorAssets};
use anchor_core::{
    AnchorCore, CoreConfig, EnvironmentCapabilities, SavedCommand, VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, LinkPreference, NODE_ID_BYTES,
    PeerConnectionState, PeerEndpoint, PeerEvent, PeerId, PeersHandle, SessionEvent,
    SessionIdentity, TrustedPeer, camera, clipboard, commands, device, files, input, media,
    notifications, screen, sms, v2,
};
use gpui::{
    AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use rcgen::generate_simple_self_signed;

fn make_identity() -> (EndpointIdentity, [u8; 32]) {
    let generated = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let id = EndpointIdentity::from_pem(
        generated.cert.pem(),
        generated.signing_key.serialize_pem(),
    );
    let fp = id.certificate_fingerprint().unwrap();
    (id, fp)
}

fn capture_demo_window(out_path: &PathBuf) {
    let py = r#"
import json, subprocess, sys
tree = json.loads(subprocess.check_output(["swaymsg", "-t", "get_tree"]))
def find(n):
    if n.get("app_id") == "io.anchor.gallery-demo" or n.get("name") == "Anchor Gallery Demo":
        r = n["rect"]
        print(f"{r['x']},{r['y']} {r['width']}x{r['height']}")
        sys.exit(0)
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        find(c)
find(tree)
sys.exit(1)
"#;
    let Ok(out) = Command::new("python3").arg("-c").arg(py).output() else {
        return;
    };
    if !out.status.success() {
        eprintln!("[gallery_demo] window not found for {}", out_path.display());
        return;
    }
    let geom = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let status = Command::new("grim")
        .args(["-g", &geom, &out_path.to_string_lossy()])
        .status();
    eprintln!(
        "[gallery_demo] captured {} ({geom}) -> {:?}",
        out_path.display(),
        status.ok().map(|s| s.success())
    );
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn sms_msg(
    id: i64,
    conv_id: i64,
    addr: &str,
    name: &str,
    body: &str,
    ts: u64,
    outgoing: bool,
    read: bool,
) -> sms::ConversationMessage {
    sms::ConversationMessage {
        message_id: id,
        conversation_id: conv_id,
        event: 0,
        body: body.into(),
        addresses: vec![v2::capabilities::sms::SmsAddress {
            address: addr.into(),
            display_name: name.into(),
            avatar_jpeg: vec![],
        }],
        timestamp_unix_ms: ts,
        message_type: if outgoing { 2 } else { 1 },
        read,
        subscription_id: 1,
        attachments: vec![],
    }
}

fn main() {
    let out_dir = PathBuf::from(
        std::env::var("ANCHOR_DEMO_OUT").unwrap_or_else(|_| "../docs/public/assets/gallery".into()),
    );
    fs::create_dir_all(&out_dir).expect("create gallery output dir");

    let demo_shared = PathBuf::from("/tmp/opencode/anchor-gallery-demo-shared");
    let _ = fs::create_dir_all(&demo_shared);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let (desktop_id, desktop_fp) = make_identity();
    let desktop_node = [0xAA; NODE_ID_BYTES];
    let desktop_peer_id = PeerId(desktop_node);

    let (phone_id, phone_fp) = make_identity();
    let phone_node = [0x11; NODE_ID_BYTES];
    let phone_peer_id = PeerId(phone_node);

    let (tablet_id, tablet_fp) = make_identity();
    let tablet_node = [0x22; NODE_ID_BYTES];
    let tablet_peer_id = PeerId(tablet_node);

    let core = {
        let _guard = rt.enter();
        AnchorCore::start(CoreConfig {
            endpoint: EndpointConfig {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                identity: desktop_id,
                session_identity: SessionIdentity {
                    node_id: desktop_node,
                    display_name: "Workstation".into(),
                    device_kind: v2::DeviceKind::Desktop as i32,
                    endpoints: vec![v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.desktop".into(),
                        capabilities: vec![
                            screen::advertisement(),
                            input::advertisement(),
                            clipboard::advertisement(),
                            files::advertisement(),
                            notifications::advertisement(),
                            sms::advertisement(),
                            media::advertisement(),
                            camera::advertisement(),
                            commands::advertisement(),
                            device::advertisement(),
                        ],
                    }],
                },
            },
            shared_folder: demo_shared,
            environment: EnvironmentCapabilities {
                compositor: "Sway (Wayland)".into(),
                screen_sharing: true,
                virtual_displays: true,
                pointer_input: true,
                keyboard_input: true,
            },
            output_backend: Box::new(VirtualOutputBackend::default()),
        })
        .expect("start demo AnchorCore")
    };

    let (phone_peers, tablet_peers) = {
        let _guard = rt.enter();
        let phone = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: phone_id,
            session_identity: SessionIdentity {
                node_id: phone_node,
                display_name: "Pixel 9 Pro".into(),
                device_kind: v2::DeviceKind::Phone as i32,
                endpoints: vec![],
            },
        })
        .expect("start mock phone");

        let tablet = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: tablet_id,
            session_identity: SessionIdentity {
                node_id: tablet_node,
                display_name: "Galaxy Tab S10".into(),
                device_kind: v2::DeviceKind::Tablet as i32,
                endpoints: vec![],
            },
        })
        .expect("start mock tablet");

        (phone, tablet)
    };

    let desktop_addr = core.peers.local_addr();
    let phone_addr = phone_peers.local_addr();
    let tablet_addr = tablet_peers.local_addr();

    rt.block_on(async {
        for (pid, name, kind, fp, addr, link) in [
            (
                phone_peer_id,
                "Pixel 9 Pro",
                v2::DeviceKind::Phone as i32,
                phone_fp,
                phone_addr,
                LinkKind::UsbTether,
            ),
            (
                tablet_peer_id,
                "Galaxy Tab S10",
                v2::DeviceKind::Tablet as i32,
                tablet_fp,
                tablet_addr,
                LinkKind::LanWifi,
            ),
        ] {
            core.peers
                .add_trusted_peer(TrustedPeer {
                    id: pid,
                    display_name: name.into(),
                    device_kind: kind,
                    certificate_fingerprint: fp,
                    server_name: "anchor.local".into(),
                })
                .await
                .unwrap();
            core.peers
                .record_address(pid, PeerEndpoint::Udp(addr), link)
                .await
                .unwrap();
        }

        for peers in [&phone_peers, &tablet_peers] {
            peers
                .add_trusted_peer(TrustedPeer {
                    id: desktop_peer_id,
                    display_name: "Workstation".into(),
                    device_kind: v2::DeviceKind::Desktop as i32,
                    certificate_fingerprint: desktop_fp,
                    server_name: "anchor.local".into(),
                })
                .await
                .unwrap();
            peers
                .record_address(
                    desktop_peer_id,
                    PeerEndpoint::Udp(desktop_addr),
                    LinkKind::LanWifi,
                )
                .await
                .unwrap();
        }

        core.peers.connect(phone_peer_id).await.unwrap();
        core.peers.connect(tablet_peer_id).await.unwrap();

        let mut rx = core.peers.watch();
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let connected = rx
                    .borrow()
                    .iter()
                    .filter(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
                    .count();
                if connected >= 2 {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;

        let _ = core
            .display
            .create_virtual_output(1080, 2400, Some(60), Some(2.0))
            .await;

        for cmd in [
            SavedCommand {
                id: "demo-lock".into(),
                name: "Lock workstation".into(),
                command: "swaylock -f -c 2e3440".into(),
                description: "Lock the Wayland session immediately".into(),
                detach: false,
            },
            SavedCommand {
                id: "demo-term".into(),
                name: "Open terminal".into(),
                command: "foot".into(),
                description: "Launch a new terminal window".into(),
                detach: true,
            },
            SavedCommand {
                id: "demo-dnd".into(),
                name: "Toggle Do Not Disturb".into(),
                command: "makoctl mode -t do-not-disturb".into(),
                description: "Silence desktop notifications".into(),
                detach: false,
            },
            SavedCommand {
                id: "demo-suspend".into(),
                name: "Suspend".into(),
                command: "systemctl suspend".into(),
                description: "Put workstation to sleep".into(),
                detach: false,
            },
        ] {
            core.commands.upsert(cmd).await;
        }

        if let Ok(Some((_, sess))) = phone_peers
            .session_for(desktop_peer_id, LinkPreference::Fastest)
            .await
        {
            if let Ok((_, cid)) = sess
                .request_capability_open(
                    "io.anchor.desktop",
                    device::CAPABILITY_NAME,
                    device::CAPABILITY_MAJOR,
                )
                .await
            {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = sess
                    .send_record(
                        cid,
                        device::STATE_TYPE_URL,
                        device::encode_state(device::DeviceState {
                            battery_percent: 84,
                            charging: true,
                            on_wifi: true,
                            device_name: "Pixel 9 Pro".into(),
                            display_width: 1080,
                            display_height: 2400,
                            display_dpi: 420,
                        }),
                    )
                    .await;
            }

            if let Ok((_, cid)) = sess
                .request_capability_open(
                    "io.anchor.desktop",
                    media::CAPABILITY_NAME,
                    media::CAPABILITY_MAJOR,
                )
                .await
            {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let art = fs::read("/tmp/opencode/demo-album-art.png").unwrap_or_default();
                let _ = sess
                    .send_record(
                        cid,
                        media::STATE_TYPE_URL,
                        media::encode_state(media::MediaState {
                            playing: true,
                            title: "Midnight City".into(),
                            artist: "M83".into(),
                            album: "Hurry Up, We're Dreaming".into(),
                            artwork_jpeg: art,
                            ..Default::default()
                        }),
                    )
                    .await;
            }

            if let Ok((_, cid)) = sess
                .request_capability_open(
                    "io.anchor.desktop",
                    notifications::CAPABILITY_NAME,
                    notifications::CAPABILITY_MAJOR,
                )
                .await
            {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let samples = [
                    ("org.signal", "Signal", "Alex Rivera", "Are we still on for coffee at 3?"),
                    ("org.calendar", "Calendar", "Design Sync", "Starts in 10 minutes · Room 4B"),
                    ("com.github", "GitHub", "anchor-v2", "CI passed on pull request #142"),
                ];
                for (i, (app_id, app, title, body)) in samples.into_iter().enumerate() {
                    let _ = sess
                        .send_record(
                            cid,
                            notifications::POSTED_TYPE_URL,
                            notifications::encode_posted(notifications::NotificationPosted {
                                notification_id: format!("demo-n-{i}"),
                                application_id: app_id.into(),
                                application_name: app.into(),
                                title: title.into(),
                                body: body.into(),
                                posted_at_unix_ms: now_ms() - (i as u64 * 180_000),
                                actions: vec![],
                                app_icon_png: vec![],
                            }),
                        )
                        .await;
                }
            }

            if let Ok((_, cid)) = sess
                .request_capability_open(
                    "io.anchor.desktop",
                    clipboard::CAPABILITY_NAME,
                    clipboard::CAPABILITY_MAJOR,
                )
                .await
            {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = sess
                    .send_record(
                        cid,
                        clipboard::PUBLISH_TYPE_URL,
                        clipboard::encode_text(
                            phone_node,
                            1,
                            "https://anchor-software.org/docs/extend-display",
                        ),
                    )
                    .await;
            }

            if let Ok((_, cid)) = sess
                .request_capability_open(
                    "io.anchor.desktop",
                    sms::CAPABILITY_NAME,
                    sms::CAPABILITY_MAJOR,
                )
                .await
            {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let base_ts = now_ms();
                let list = sms::ConversationList {
                    latest_messages: vec![
                        sms_msg(
                            10,
                            1,
                            "+1 555-0142",
                            "Alex Rivera",
                            "Just tested extending my display over USB — 120Hz feels native!",
                            base_ts - 60_000,
                            false,
                            false,
                        ),
                        sms_msg(
                            20,
                            2,
                            "+1 555-0198",
                            "Maya Chen",
                            "Sent over the Nord theme JSON, let me know what you think",
                            base_ts - 900_000,
                            false,
                            true,
                        ),
                        sms_msg(
                            30,
                            3,
                            "+1 555-0174",
                            "Sam Patel",
                            "See you at the coffee shop around 3",
                            base_ts - 3_600_000,
                            true,
                            true,
                        ),
                    ],
                };
                let _ = sess
                    .send_record(
                        cid,
                        sms::CONVERSATION_LIST_TYPE_URL,
                        sms::encode_conversation_list(list),
                    )
                    .await;

                let snap = sms::ConversationSnapshot {
                    conversation_id: 1,
                    messages: vec![
                        sms_msg(
                            1,
                            1,
                            "+1 555-0142",
                            "Alex Rivera",
                            "Hey! Did you get the new Anchor desktop build running on Sway?",
                            base_ts - 480_000,
                            false,
                            true,
                        ),
                        sms_msg(
                            2,
                            1,
                            "+1 555-0142",
                            "Alex Rivera",
                            "Yep, replying right from the GPUI Messages tab now.",
                            base_ts - 360_000,
                            true,
                            true,
                        ),
                        sms_msg(
                            3,
                            1,
                            "+1 555-0142",
                            "Alex Rivera",
                            "Clipboard sync + media controls + virtual display all in one app is so clean.",
                            base_ts - 180_000,
                            true,
                            true,
                        ),
                        sms_msg(
                            4,
                            1,
                            "+1 555-0142",
                            "Alex Rivera",
                            "Just tested extending my display over USB — 120Hz feels native!",
                            base_ts - 60_000,
                            false,
                            false,
                        ),
                    ],
                    has_more_before: false,
                };
                let _ = sess
                    .send_record(
                        cid,
                        sms::CONVERSATION_SNAPSHOT_TYPE_URL,
                        sms::encode_conversation_snapshot(snap),
                    )
                    .await;
            }
        }

        if let Ok(Some((_, sess))) = tablet_peers
            .session_for(desktop_peer_id, LinkPreference::Fastest)
            .await
        {
            if let Ok((_, cid)) = sess
                .request_capability_open(
                    "io.anchor.desktop",
                    device::CAPABILITY_NAME,
                    device::CAPABILITY_MAJOR,
                )
                .await
            {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = sess
                    .send_record(
                        cid,
                        device::STATE_TYPE_URL,
                        device::encode_state(device::DeviceState {
                            battery_percent: 92,
                            charging: false,
                            on_wifi: true,
                            device_name: "Galaxy Tab S10".into(),
                            display_width: 2800,
                            display_height: 1752,
                            display_dpi: 266,
                        }),
                    )
                    .await;
            }
        }
    });

    // Spawn synthetic SMS responder on mock Pixel 9 Pro.
    let mut phone_ev = phone_peers.subscribe();
    let phone_peers_bg = phone_peers.clone();
    rt.spawn(async move {
        let base_ts = now_ms();
        while let Ok(ev) = phone_ev.recv().await {
            let PeerEvent::SessionEvent {
                peer,
                generation,
                event,
            } = ev
            else {
                continue;
            };
            if peer != desktop_peer_id {
                continue;
            }
            let Ok(Some((cur_gen, sess))) = phone_peers_bg
                .session_for(desktop_peer_id, LinkPreference::Fastest)
                .await
            else {
                continue;
            };
            if cur_gen != generation {
                continue;
            }
            match event {
                SessionEvent::CapabilityOpenRequested {
                    request_id,
                    capability_session_id,
                    endpoint_id,
                    capability_name,
                    capability_major,
                } if capability_name == sms::CAPABILITY_NAME
                    && capability_major == sms::CAPABILITY_MAJOR =>
                {
                    let _ = sess
                        .accept_capability_open(
                            request_id,
                            capability_session_id,
                            &endpoint_id,
                            &capability_name,
                            capability_major,
                        )
                        .await;
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    ..
                } if type_url == sms::CONVERSATION_LIST_REQUEST_TYPE_URL => {
                    let list = sms::ConversationList {
                        latest_messages: vec![
                            sms_msg(
                                10,
                                1,
                                "+1 555-0142",
                                "Alex Rivera",
                                "Just tested extending my display over USB — 120Hz feels native!",
                                base_ts - 60_000,
                                false,
                                false,
                            ),
                            sms_msg(
                                20,
                                2,
                                "+1 555-0198",
                                "Maya Chen",
                                "Sent over the Nord theme JSON, let me know what you think",
                                base_ts - 900_000,
                                false,
                                true,
                            ),
                            sms_msg(
                                30,
                                3,
                                "+1 555-0174",
                                "Sam Patel",
                                "See you at the coffee shop around 3",
                                base_ts - 3_600_000,
                                true,
                                true,
                            ),
                        ],
                    };
                    let _ = sess
                        .send_record(
                            capability_session_id,
                            sms::CONVERSATION_LIST_TYPE_URL,
                            sms::encode_conversation_list(list),
                        )
                        .await;
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    ..
                } if type_url == sms::CONVERSATION_REQUEST_TYPE_URL => {
                    let snap = sms::ConversationSnapshot {
                        conversation_id: 1,
                        messages: vec![
                            sms_msg(
                                1,
                                1,
                                "+1 555-0142",
                                "Alex Rivera",
                                "Hey! Did you get the new Anchor desktop build running on Sway?",
                                base_ts - 480_000,
                                false,
                                true,
                            ),
                            sms_msg(
                                2,
                                1,
                                "+1 555-0142",
                                "Alex Rivera",
                                "Yep, replying right from the GPUI Messages tab now.",
                                base_ts - 360_000,
                                true,
                                true,
                            ),
                            sms_msg(
                                3,
                                1,
                                "+1 555-0142",
                                "Alex Rivera",
                                "Clipboard sync + media controls + virtual display all in one app is so clean.",
                                base_ts - 180_000,
                                true,
                                true,
                            ),
                            sms_msg(
                                4,
                                1,
                                "+1 555-0142",
                                "Alex Rivera",
                                "Just tested extending my display over USB — 120Hz feels native!",
                                base_ts - 60_000,
                                false,
                                false,
                            ),
                        ],
                        has_more_before: false,
                    };
                    let _ = sess
                        .send_record(
                            capability_session_id,
                            sms::CONVERSATION_SNAPSHOT_TYPE_URL,
                            sms::encode_conversation_snapshot(snap),
                        )
                        .await;
                }
                _ => {}
            }
        }
    });

    let _keep_alive = (phone_peers, tablet_peers);
    let rt_handle = rt.handle().clone();

    Application::new()
        .with_assets(AnchorAssets)
        .run(move |cx| {
            let bounds = Bounds::centered(None, size(px(1180.0), px(740.0)), cx);
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        app_id: Some("io.anchor.gallery-demo".into()),
                        titlebar: Some(TitlebarOptions {
                            title: Some("Anchor Gallery Demo".into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    |window, cx| {
                        window.set_window_title("Anchor Gallery Demo");
                        cx.new(|cx| AnchorApp::new(core.clone(), rt_handle.clone(), cx))
                    },
                )
                .expect("open demo window");

            let app_entity = win.entity(cx).expect("window entity");
            let out_dir_bg = out_dir.clone();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                let _ = Command::new("swaymsg")
                    .arg(r#"[app_id="io.anchor.gallery-demo"] floating enable, resize set 1180 740, move position center"#)
                    .status();
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;

                let scenes: &[(&str, &str)] = &[
                    ("devices", "desktop-devices.png"),
                    ("display", "desktop-display.png"),
                    ("peer-overview", "desktop-overview.png"),
                    ("peer-messages", "desktop-messages.png"),
                    ("peer-media", "desktop-media.png"),
                    ("clipboard", "desktop-clipboard.png"),
                    ("peer-commands", "desktop-commands.png"),
                    ("themes", "desktop-themes.png"),
                    ("palette", "desktop-palette.png"),
                ];

                for (scene, filename) in scenes {
                    let _ = app_entity.update(cx, |app, cx| {
                        app.set_demo_scene(scene, Some(phone_peer_id), cx);
                    });
                    let wait_ms = if *scene == "peer-messages" { 900 } else { 550 };
                    cx.background_executor()
                        .timer(Duration::from_millis(wait_ms))
                        .await;
                    capture_demo_window(&out_dir_bg.join(filename));
                }

                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
