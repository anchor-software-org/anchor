use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anchor_core::{
    AnchorCore, CoreConfig, EnvironmentCapabilities, NotificationItem, OperationId,
    VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, PeerEndpoint, PeerId, PeersHandle,
    SessionIdentity, TrustedPeer, camera, clipboard, commands, device, files, input, media,
    notifications, screen, sms, v2,
};
use gpui::{
    AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use rcgen::generate_simple_self_signed;
use sha2::{Digest, Sha256};

use anchor::{
    platform::{
        AppCommand, clipboard as wl_clipboard, discovery,
        single_instance::{self, SingleInstanceOutcome},
        sway::SwayOutputBackend,
        tray,
    },
    ui::AnchorApp,
};

const APP_ID: &str = "io.anchor.desktop";

fn load_or_create_identity(config_dir: &PathBuf) -> (EndpointIdentity, [u8; 32]) {
    let cert_path = config_dir.join("cert.pem");
    let key_path = config_dir.join("key.pem");
    let (cert_pem, key_pem) = if cert_path.exists() && key_path.exists() {
        (
            fs::read_to_string(&cert_path).expect("read cert.pem"),
            fs::read_to_string(&key_path).expect("read key.pem"),
        )
    } else {
        fs::create_dir_all(config_dir).expect("create config dir");
        let generated = generate_simple_self_signed(vec!["anchor.local".into()])
            .expect("generate self-signed cert");
        let cert_pem = generated.cert.pem();
        let key_pem = generated.signing_key.serialize_pem();
        fs::write(&cert_path, &cert_pem).expect("write cert.pem");
        fs::write(&key_path, &key_pem).expect("write key.pem");
        (cert_pem, key_pem)
    };
    let identity = EndpointIdentity::from_pem(cert_pem, key_pem);
    let node_id: [u8; 32] = Sha256::digest(identity.certificate_der().expect("cert der")).into();
    (identity, node_id)
}

fn main() {
    // Enforce single-instance desktop activation BEFORE binding UDP 5027.
    let socket_path = single_instance::default_socket_path();
    let mut instance_guard = match single_instance::acquire_or_activate(socket_path.clone()) {
        Ok(SingleInstanceOutcome::ActivatedExisting) => {
            eprintln!(
                "[anchor] activated existing instance via {}",
                socket_path.display()
            );
            return;
        }
        Ok(SingleInstanceOutcome::Primary(guard)) => Some(guard),
        Err(err) => {
            eprintln!("[anchor] warning: single-instance socket failed ({err}); continuing");
            None
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build Tokio runtime");
    let rt_handle = rt.handle().clone();

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<AppCommand>();
    if let Some(guard) = instance_guard.as_mut() {
        guard.start_listener(cmd_tx.clone());
    }

    let config_dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("anchor")
        .join("v2");
    let shared_folder = dirs::download_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Anchor");

    let (identity, node_id) = load_or_create_identity(&config_dir);
    let local_fp = identity.certificate_fingerprint().expect("local fp");
    let local_cert_der = identity.certificate_der().expect("local cert der");
    let display_name = hostname_or_default();
    let compositor = std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("SWAYSOCK").map(|_| "sway".to_string()))
        .unwrap_or_else(|_| "wayland".to_string());

    let is_demo = std::env::var_os("ANCHOR_DEMO").is_some();
    let has_sway = std::env::var_os("SWAYSOCK").is_some();
    let output_backend: Box<dyn anchor_core::OutputBackend> = if has_sway && !is_demo {
        Box::new(SwayOutputBackend)
    } else {
        Box::new(VirtualOutputBackend::default())
    };

    let core = {
        let _guard = rt.enter();
        AnchorCore::start(CoreConfig {
            endpoint: EndpointConfig {
                bind_address: "0.0.0.0:5027".parse().unwrap(),
                identity,
                session_identity: SessionIdentity {
                    node_id,
                    display_name: display_name.clone(),
                    device_kind: v2::DeviceKind::Desktop as i32,
                    endpoints: vec![v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.desktop".into(),
                        capabilities: vec![
                            device::advertisement(),
                            screen::advertisement(),
                            input::advertisement(),
                            camera::advertisement(),
                            clipboard::advertisement(),
                            files::advertisement(),
                            notifications::advertisement(),
                            sms::advertisement(),
                            media::advertisement(),
                            commands::advertisement(),
                        ],
                    }],
                },
            },
            shared_folder,
            environment: EnvironmentCapabilities {
                compositor,
                screen_sharing: true,
                virtual_displays: has_sway,
                pointer_input: true,
                keyboard_input: true,
            },
            output_backend,
        })
        .expect("start AnchorCore")
    };

    // Load persisted trusted peers from ~/.config/anchor/v2/trusted_peers.txt
    // and auto-save whenever trusted peers change (pairing approval or unpair).
    let trust_path = config_dir.join("trusted_peers.txt");
    let loaded_peers = anchor_core::trust_store::load_trusted_peers(&trust_path);
    if !loaded_peers.is_empty() {
        let peers_handle = core.peers.clone();
        rt.spawn(async move {
            for p in loaded_peers {
                let _ = peers_handle.add_trusted_peer(p).await;
            }
        });
    }
    if !is_demo {
        let save_peers = core.peers.clone();
        let save_path = trust_path.clone();
        let mut watch_rx = core.peers.watch();
        rt.spawn(async move {
            let mut last_saved: Option<Vec<TrustedPeer>> = None;
            while watch_rx.changed().await.is_ok() {
                if let Ok(current) = save_peers.trusted_peers().await
                    && last_saved.as_ref() != Some(&current)
                {
                    let _ = anchor_core::trust_store::save_trusted_peers(&save_path, &current);
                    last_saved = Some(current);
                }
            }
        });
    }

    // Bridge incoming peer clipboard records -> local Wayland clipboard (wl-copy).
    wl_clipboard::spawn_incoming_bridge(core.clipboard.clone(), rt_handle.clone());

    // Start LAN mDNS (_anchor._udp) + USB tether UDP 5028 discovery.
    core.system.push_log(format!(
        "listening on {} (anchor/2, mDNS _anchor._udp, USB probe :5028)",
        core.peers.local_addr()
    ));
    discovery::start(
        discovery::DiscoveryConfig {
            node_id,
            display_name,
            quic_port: core.peers.local_addr().port(),
            cert_der: local_cert_der,
        },
        core.peers.clone(),
        rt_handle.clone(),
    );

    if is_demo {
        let demo_core = core.clone();
        rt.spawn(async move {
            spawn_demo_peers(demo_core, PeerId(node_id), local_fp).await;
        });
    }

    // Pop real Linux desktop notifications (with app icon PNG) when phone notifications arrive.
    {
        let mut notif_rx = core.notifications.watch();
        let icon_dir = std::env::temp_dir().join("anchor-notif-icons");
        let _ = fs::create_dir_all(&icon_dir);
        rt.spawn(async move {
            let mut last_seen_id = 0u64;
            while notif_rx.changed().await.is_ok() {
                let latest = notif_rx.borrow().first().cloned();
                if let Some(item) = latest
                    && item.id > last_seen_id
                {
                    last_seen_id = item.id;
                    let mut n = notify_rust::Notification::new();
                    n.appname(&item.app_name)
                        .summary(&item.title)
                        .body(&item.body);
                    if !item.app_icon_png.is_empty() {
                        let safe_id: String = item
                            .app_id
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        let icon_path = icon_dir.join(format!("{safe_id}.png"));
                        if fs::write(&icon_path, &item.app_icon_png).is_ok() {
                            n.icon(&icon_path.to_string_lossy());
                        }
                    }
                    let _ = n.show();
                }
            }
        });
    }

    // Spawn native Linux Wayland StatusNotifierItem system tray icon.
    let tray_slot: Arc<tokio::sync::Mutex<Option<tray::TrayHandle>>> =
        Arc::new(tokio::sync::Mutex::new(None));
    {
        let tray_slot = tray_slot.clone();
        let tray_tx = cmd_tx.clone();
        rt.spawn(async move {
            let handle = tray::spawn_tray(tray_tx).await;
            *tray_slot.lock().await = Some(handle);
        });
    }

    let window_hidden = Arc::new(AtomicBool::new(false));
    let quitting = Arc::new(AtomicBool::new(false));

    Application::new().run(move |cx| {
        load_bundled_fonts(cx);
        let bounds = Bounds::centered(None, size(px(980.0), px(660.0)), cx);
        let core_clone = core.clone();
        let rt_clone = rt_handle.clone();
        let hidden_for_close = window_hidden.clone();
        let quitting_for_close = quitting.clone();

        let window_handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_decorations: Some(gpui::WindowDecorations::Server),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Anchor".into()),
                        ..Default::default()
                    }),
                    app_id: Some(APP_ID.to_string()),
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title("Anchor");
                    window.on_window_should_close(cx, move |window, _cx| {
                        if quitting_for_close.load(Ordering::SeqCst) {
                            return true;
                        }
                        hide_main_window(window, &hidden_for_close);
                        false
                    });
                    cx.new(|cx| AnchorApp::new(core_clone, rt_clone, cx))
                },
            )
            .expect("open Anchor GPUI window");

        let hidden_for_cmd = window_hidden.clone();
        let quitting_for_cmd = quitting.clone();
        cx.spawn(async move |cx| {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    AppCommand::Show => {
                        let _ = window_handle.update(cx, |_view, window, cx| {
                            show_main_window(window, &hidden_for_cmd);
                            cx.notify();
                        });
                    }
                    AppCommand::Hide => {
                        let _ = window_handle.update(cx, |_view, window, _cx| {
                            hide_main_window(window, &hidden_for_cmd);
                        });
                    }
                    AppCommand::ToggleVisibility => {
                        let _ = window_handle.update(cx, |_view, window, cx| {
                            if hidden_for_cmd.load(Ordering::SeqCst) {
                                show_main_window(window, &hidden_for_cmd);
                                cx.notify();
                            } else {
                                hide_main_window(window, &hidden_for_cmd);
                            }
                        });
                    }
                    AppCommand::Quit => {
                        quitting_for_cmd.store(true, Ordering::SeqCst);
                        let _ = cx.update(|cx| cx.quit());
                        break;
                    }
                }
            }
        })
        .detach();
    });

    // Cleanly tear down the system tray and single-instance socket before exiting.
    rt.block_on(async move {
        if let Some(handle) = tray_slot.lock().await.take() {
            handle.shutdown().await;
        }
    });
    drop(instance_guard);
}

fn hide_main_window(window: &mut gpui::Window, hidden: &AtomicBool) {
    hidden.store(true, Ordering::SeqCst);
    window.minimize_window();
    if std::env::var_os("SWAYSOCK").is_some() {
        let _ = std::process::Command::new("swaymsg")
            .args([format!(r#"[app_id="{APP_ID}"] move scratchpad"#)])
            .spawn();
    }
}

fn show_main_window(window: &mut gpui::Window, hidden: &AtomicBool) {
    let was_hidden = hidden.swap(false, Ordering::SeqCst);
    if std::env::var_os("SWAYSOCK").is_some() {
        let cmd = if was_hidden {
            format!(r#"[app_id="{APP_ID}"] scratchpad show; [app_id="{APP_ID}"] focus"#)
        } else {
            format!(r#"[app_id="{APP_ID}"] focus"#)
        };
        let _ = std::process::Command::new("swaymsg").arg(cmd).spawn();
    }
    window.activate_window();
}

fn load_bundled_fonts(cx: &gpui::App) {
    let Ok(dir) = std::env::var("ANCHOR_FONT_DIR") else {
        return;
    };
    let mut fonts = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if (name.starts_with("IBMPlexSans-") || name.starts_with("IBMPlexMono-"))
                && (name.ends_with(".otf") || name.ends_with(".ttf"))
                && let Ok(bytes) = fs::read(&path)
            {
                fonts.push(std::borrow::Cow::Owned(bytes));
            }
        }
    }
    if !fonts.is_empty() {
        let _ = cx.text_system().add_fonts(fonts);
    }
}

async fn spawn_demo_peers(core: AnchorCore, host_id: PeerId, host_fp: [u8; 32]) {
    let specs: Vec<(u8, &str, v2::DeviceKind, LinkKind, Vec<v2::CapabilityAdvertisement>)> = vec![
        (
            0xA1,
            "Pixel 9 Pro",
            v2::DeviceKind::Phone,
            LinkKind::UsbTether,
            vec![
                screen::advertisement(),
                camera::advertisement(),
                sms::advertisement(),
                notifications::advertisement(),
                files::advertisement(),
                clipboard::advertisement(),
                media::advertisement(),
            ],
        ),
        (
            0xB2,
            "iPad Pro 11\"",
            v2::DeviceKind::Tablet,
            LinkKind::LanWifi,
            vec![
                screen::advertisement(),
                files::advertisement(),
                clipboard::advertisement(),
            ],
        ),
        (
            0xC3,
            "Linux Workstation",
            v2::DeviceKind::Desktop,
            LinkKind::LanWifi,
            vec![
                screen::advertisement(),
                files::advertisement(),
                clipboard::advertisement(),
                commands::advertisement(),
            ],
        ),
    ];

    let mut handles = Vec::new();
    for (byte, name, kind, link, caps) in specs {
        let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let fp = identity.certificate_fingerprint().unwrap();
        let peer_id = PeerId([byte; 32]);
        let peer_handle = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity,
            session_identity: SessionIdentity {
                node_id: peer_id.0,
                display_name: name.into(),
                device_kind: kind as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.demo".into(),
                    capabilities: caps,
                }],
            },
        })
        .unwrap();

        peer_handle
            .add_trusted_peer(TrustedPeer {
                id: host_id,
                display_name: "Host".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                certificate_fingerprint: host_fp,
                server_name: "anchor.local".into(),
            })
            .await
            .unwrap();

        core.peers
            .add_trusted_peer(TrustedPeer {
                id: peer_id,
                display_name: name.into(),
                device_kind: kind as i32,
                certificate_fingerprint: fp,
                server_name: "anchor.local".into(),
            })
            .await
            .unwrap();
        core.peers
            .record_address(peer_id, PeerEndpoint::Udp(peer_handle.local_addr()), link)
            .await
            .unwrap();
        let _ = core.peers.connect(peer_id).await;
        handles.push(peer_handle);
    }

    // Seed sample notifications and clipboard entries for visual inspection.
    core.notifications.push(NotificationItem {
        id: 1,
        source_peer: PeerId([0xA1; 32]),
        app_id: "org.thoughtcrime.securesms".into(),
        app_name: "Signal".into(),
        title: "Alex".into(),
        body: "Are we still on for 7?".into(),
        timestamp_ms: 0,
        app_icon_png: vec![],
    });
    let _ = core
        .clipboard
        .receive_from_peer(
            PeerId([0xB2; 32]),
            OperationId(1),
            "cargo test --manifest-path anchor-core/Cargo.toml",
        )
        .await;

    // Keep demo peer handles alive for the lifetime of the app.
    std::future::pending::<()>().await;
    drop(handles);
}

fn hostname_or_default() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux Desktop".to_string())
}
