use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anchor_core::{AnchorCore, CoreConfig};
use anchor_sdk::{EndpointConfig, EndpointIdentity, SessionIdentity, TrustedPeer, v2};
use clap::Parser;
use gpui::{
    AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use rcgen::generate_simple_self_signed;
use sha2::{Digest, Sha256};

use anchor::{
    control::{self, Cli},
    platform::{
        AppCommand, audio as pw_audio, camera as v4l_camera,
        capabilities::{PlatformPlan, WindowControl},
        clipboard as wl_clipboard, discovery, display_stream, input as wl_input,
        media as mpris_media, notifications as desktop_notifications,
        single_instance::{self, SingleInstanceOutcome},
        tray,
    },
    ui::AnchorApp,
};

struct SystemLogBridge(anchor_core::SystemHandle);

impl log::Log for SystemLogBridge {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        meta.level() <= log::Level::Info
            && (meta.target().starts_with("anchor")
                || meta.target().starts_with("mdns")
                || meta.level() <= log::Level::Warn)
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let lvl = record.level();
            let target = record.target().rsplit("::").next().unwrap_or(record.target());
            self.0
                .push_log(format!("[{lvl} {target}] {}", record.args()));
        }
    }

    fn flush(&self) {}
}

const APP_ID: &str = "io.anchor.desktop";

/// Writes a file and waits until it's on the disk, so losing power can't leave it empty.
fn write_synced(path: &Path, contents: &str, mode: u32) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    io::Write::write_all(&mut file, contents.as_bytes())?;
    file.sync_all()
}

fn load_or_create_identity(config_dir: &PathBuf) -> (EndpointIdentity, [u8; 32]) {
    let cert_path = config_dir.join("cert.pem");
    let key_path = config_dir.join("key.pem");
    let has_content = |path: &Path| fs::metadata(path).is_ok_and(|file| file.len() > 0);
    let (cert_pem, key_pem) = if has_content(&cert_path) && has_content(&key_path) {
        // Older versions let other users read the key.
        if let Err(err) = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)) {
            eprintln!("[anchor] warning: couldn't make key.pem private: {err}");
        }
        (
            fs::read_to_string(&cert_path).expect("read cert.pem"),
            fs::read_to_string(&key_path).expect("read key.pem"),
        )
    } else {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(config_dir)
            .expect("create config dir");
        let generated = generate_simple_self_signed(vec!["anchor.local".into()])
            .expect("generate self-signed cert");
        let cert_pem = generated.cert.pem();
        let key_pem = generated.signing_key.serialize_pem();
        write_synced(&cert_path, &cert_pem, 0o644).expect("write cert.pem");
        write_synced(&key_path, &key_pem, 0o600).expect("write key.pem");
        (cert_pem, key_pem)
    };
    let identity = EndpointIdentity::from_pem(cert_pem, key_pem);
    let node_id: [u8; 32] = Sha256::digest(identity.certificate_der().expect("cert der")).into();
    (identity, node_id)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let socket_path = single_instance::default_socket_path();
    if let Some(request) = cli.request {
        return control::client::run(&socket_path, request, cli.json);
    }

    // Enforce single-instance desktop activation BEFORE binding UDP 5027.
    let mut instance_guard = match single_instance::acquire_or_activate(socket_path.clone()) {
        Ok(SingleInstanceOutcome::ActivatedExisting) => {
            eprintln!(
                "[anchor] activated existing instance via {}",
                socket_path.display()
            );
            return ExitCode::SUCCESS;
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
    let config_dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("anchor")
        .join("v2");
    anchor::ui::theme::init_from_config_dir(&config_dir);
    let shared_folder = dirs::download_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Anchor");

    let (identity, node_id) = load_or_create_identity(&config_dir);
    let local_cert_der = identity.certificate_der().expect("local cert der");
    let display_name = hostname_or_default();
    let plan = PlatformPlan::detect();
    let advertised_capabilities = plan.advertised_capabilities();
    let PlatformPlan {
        selection: _,
        capabilities: environment,
        output_backend,
        capture_factory,
        input_factory,
        window_control,
    } = plan;

    let core = {
        let _guard = rt.enter();
        let extensions_dir = config_dir
            .parent()
            .unwrap_or(&config_dir)
            .join("extensions");
        let enabled_extensions_path = config_dir.join("enabled_extensions.json");
        AnchorCore::start_with_extensions(
            CoreConfig {
                endpoint: EndpointConfig {
                    bind_address: "0.0.0.0:5027".parse().unwrap(),
                    identity,
                    session_identity: SessionIdentity {
                        node_id,
                        display_name: display_name.clone(),
                        device_kind: v2::DeviceKind::Desktop as i32,
                        endpoints: vec![v2::EndpointAdvertisement {
                            endpoint_id: "io.anchor.desktop".into(),
                            capabilities: advertised_capabilities,
                        }],
                    },
                },
                shared_folder,
                environment,
                output_backend,
            },
            Arc::new(anchor::platform::bluetooth::LinuxBluetoothBackend),
            anchor_core::CapabilityRegistry::new(),
            extensions_dir,
            enabled_extensions_path,
        )
        .expect("start AnchorCore")
    };
    core.system.load_settings(config_dir.join("settings.json"));
    if let Some(listener) = instance_guard.as_mut().and_then(|g| g.take_listener())
        && let Err(e) = control::server::spawn(listener, core.clone(), cmd_tx.clone(), &rt_handle)
    {
        eprintln!("[anchor] warning: can't listen for commands ({e}); continuing");
    }

    // Follow the phone audio setting, however it is changed.
    {
        let bt = core.bluetooth.clone();
        let mut settings = core.system.watch();
        rt.spawn(async move {
            let mut applied = false;
            loop {
                let wanted = settings.borrow_and_update().settings.bt_auto_route_audio;
                if wanted != applied {
                    bt.set_auto_route_audio(wanted).await;
                    applied = wanted;
                }
                if settings.changed().await.is_err() {
                    return;
                }
            }
        });
    }

    // Load persisted Bluetooth peer bindings and auto-save on change, plus
    // periodically refresh BlueZ + PipeWire HFP/A2DP call audio state.
    {
        let bt = core.bluetooth.clone();
        let bindings_path = config_dir.join("bluetooth_bindings.txt");
        let saved_bindings = anchor_core::load_peer_bindings(&bindings_path);
        rt.spawn(async move {
            for (peer, mac) in saved_bindings {
                bt.bind_peer(peer, mac).await;
            }
            let mut bt_watch = bt.watch();
            let mut last_saved = bt_watch.borrow().peer_bindings.clone();
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        bt.refresh().await;
                    }
                    res = bt_watch.changed() => {
                        if res.is_err() { break; }
                        let current = bt_watch.borrow().peer_bindings.clone();
                        if current != last_saved {
                            let _ = anchor_core::save_peer_bindings(&bindings_path, &current);
                            last_saved = current;
                        }
                    }
                }
            }
        });
    }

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
    {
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

    // Load persisted saved commands (~/.config/anchor/v2/commands.json) and auto-save changes.
    // Also publish desktop themes catalog to connected peers and merge incoming mobile themes.
    {
        let (initial_themes, _) = anchor::ui::theme::synced_catalog_snapshot();
        core.themes
            .set_local_catalog(initial_themes, String::new());
        let themes_handle = core.themes.clone();
        let sys_handle = core.system.clone();
        rt.spawn(async move {
            let mut rx = themes_handle.watch();
            let mut last_rev = rx.borrow().received_revision;
            while rx.changed().await.is_ok() {
                let state = rx.borrow().clone();
                if state.received_revision != last_rev {
                    last_rev = state.received_revision;
                    let mut merged_total = 0usize;
                    let mut requested_active: Option<String> = None;
                    for catalog in state.remote_by_peer.values() {
                        merged_total += anchor::ui::theme::merge_remote_catalog(&catalog.themes);
                        if !catalog.active_theme_id.is_empty() {
                            requested_active = Some(catalog.active_theme_id.clone());
                        }
                    }
                    let mut applied_remote = false;
                    if let Some(ref target_id) = requested_active
                        && target_id != &anchor::ui::theme::active_theme_id()
                        && anchor::ui::theme::apply_theme(target_id).is_ok()
                    {
                        applied_remote = true;
                        sys_handle.push_log(format!(
                            "applied synced theme '{target_id}' from connected device"
                        ));
                    }
                    if merged_total > 0 || applied_remote {
                        if merged_total > 0 {
                            sys_handle.push_log(format!(
                                "synced {merged_total} theme(s) from connected device"
                            ));
                        }
                        let (entries, _) = anchor::ui::theme::synced_catalog_snapshot();
                        themes_handle.set_local_catalog(entries, String::new());
                    }
                }
            }
        });
    }
    {
        let cmd_path = config_dir.join("commands.json");
        let cmd_handle = core.commands.clone();
        rt.spawn(async move {
            if let Ok(raw) = fs::read_to_string(&cmd_path)
                && let Ok(list) = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            {
                for item in list {
                    if let (Some(id), Some(name), Some(command)) = (
                        item.get("id").and_then(|v| v.as_str()),
                        item.get("name").and_then(|v| v.as_str()),
                        item.get("command").and_then(|v| v.as_str()),
                    ) {
                        cmd_handle
                            .upsert(anchor_core::SavedCommand {
                                id: id.to_string(),
                                name: name.to_string(),
                                command: command.to_string(),
                                description: item
                                    .get("description")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                detach: item
                                    .get("detach")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false),
                            })
                            .await;
                    }
                }
            }
            let mut rx = cmd_handle.watch();
            while rx.changed().await.is_ok() {
                let saved: Vec<serde_json::Value> = rx
                    .borrow()
                    .saved
                    .iter()
                    .map(|c| {
                        serde_json::json!({
                            "id": c.id,
                            "name": c.name,
                            "command": c.command,
                            "description": c.description,
                            "detach": c.detach,
                        })
                    })
                    .collect();
                if let Ok(json) = serde_json::to_string_pretty(&saved) {
                    let _ = fs::write(&cmd_path, json);
                }
            }
        });
    }

    // Route Rust `log` output from anchor/anchorwayland/anchor-sdk into the live Logs tab.
    let _ = log::set_boxed_logger(Box::new(SystemLogBridge(core.system.clone())));
    log::set_max_level(log::LevelFilter::Info);

    {
        let env_caps = core.system.state().env;
        core.system.push_log(format!(
            "platform: {} | capture={} | virtual={} | pointer={} | keyboard={} | clipboard={}",
            env_caps.compositor_label(),
            env_caps.screen_capture.summary(),
            env_caps.virtual_displays.summary(),
            env_caps.pointer_input.summary(),
            env_caps.keyboard_input.summary(),
            env_caps.clipboard.summary(),
        ));
    }

    // Bridge incoming peer clipboard records -> local Wayland clipboard (wl-copy)
    // AND watch local Wayland clipboard -> auto-send to connected peers (loop-free).
    wl_clipboard::spawn_bridge(core.clone(), rt_handle.clone());

    // Start display streaming + virtual input using the backends selected by PlatformPlan.
    display_stream::spawn(core.clone(), rt_handle.clone(), capture_factory);
    wl_input::spawn(core.clone(), rt_handle.clone(), input_factory);
    v4l_camera::spawn(core.clone(), rt_handle.clone());
    pw_audio::spawn(core.clone(), rt_handle.clone());
    mpris_media::spawn(core.clone(), rt_handle.clone());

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
        core.system.clone(),
        rt_handle.clone(),
    );

    // Bidirectional Linux desktop notifications (Phone -> notify-rust, Desktop dbus-monitor -> Phone).
    desktop_notifications::spawn(core.clone(), rt_handle.clone());

    // Spawn native Linux Wayland StatusNotifierItem system tray icon.
    let (tray_ready_tx, mut tray_ready_rx) = tokio::sync::oneshot::channel();
    {
        let tray_tx = cmd_tx.clone();
        rt.spawn(async move {
            let handle = tray::spawn_tray(tray_tx).await;
            let _ = tray_ready_tx.send(handle);
        });
    }

    let window_hidden = Arc::new(AtomicBool::new(false));
    let quitting = Arc::new(AtomicBool::new(false));

    Application::new()
        .with_assets(anchor::ui::icons::AnchorAssets)
        .run(move |cx| {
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
                        hide_main_window(window, &hidden_for_close, window_control);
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
                            show_main_window(window, &hidden_for_cmd, window_control);
                            cx.notify();
                        });
                    }
                    AppCommand::Hide => {
                        let _ = window_handle.update(cx, |_view, window, _cx| {
                            hide_main_window(window, &hidden_for_cmd, window_control);
                        });
                    }
                    AppCommand::ToggleVisibility => {
                        let _ = window_handle.update(cx, |_view, window, cx| {
                            if hidden_for_cmd.load(Ordering::SeqCst) {
                                show_main_window(window, &hidden_for_cmd, window_control);
                                cx.notify();
                            } else {
                                hide_main_window(window, &hidden_for_cmd, window_control);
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
        if let Ok(handle) = tray_ready_rx.try_recv() {
            handle.shutdown().await;
        }
    });
    drop(instance_guard);
    ExitCode::SUCCESS
}

fn hide_main_window(window: &mut gpui::Window, hidden: &AtomicBool, ctl: WindowControl) {
    hidden.store(true, Ordering::SeqCst);
    window.minimize_window();
    ctl.hide(APP_ID);
}

fn show_main_window(window: &mut gpui::Window, hidden: &AtomicBool, ctl: WindowControl) {
    let was_hidden = hidden.swap(false, Ordering::SeqCst);
    ctl.show(APP_ID, was_hidden);
    window.activate_window();
}

fn load_bundled_fonts(cx: &gpui::App) {
    let mut fonts = Vec::new();
    if let Ok(dir) = std::env::var("ANCHOR_FONT_DIR")
        && let Ok(entries) = fs::read_dir(&dir)
    {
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

    // Load NotoColorEmoji so GPUI's Linux text_system (`postscript_name == "NotoColorEmoji"`)
    // renders full-color emojis across Messages, Notifications, Media, and Clipboard.
    let emoji_candidates: Vec<PathBuf> = std::env::var("ANCHOR_EMOJI_FONT")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain(
            [
                "/usr/share/fonts/noto/NotoColorEmoji.ttf",
                "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
                "/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf",
                "/run/current-system/sw/share/fonts/noto/NotoColorEmoji.ttf",
            ]
            .into_iter()
            .map(PathBuf::from),
        )
        .collect();
    for path in emoji_candidates {
        if let Ok(bytes) = fs::read(&path) {
            fonts.push(std::borrow::Cow::Owned(bytes));
            break;
        }
    }

    if !fonts.is_empty() {
        let _ = cx.text_system().add_fonts(fonts);
    }
}

fn hostname_or_default() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux Desktop".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_user_can_read_the_private_key() {
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("anchor");
        let key = config.join("key.pem");

        let (_, created) = load_or_create_identity(&config);
        assert_eq!((mode(&config), mode(&key)), (0o700, 0o600));

        // A key from an older version is made private, and stays the same.
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
        let (_, loaded) = load_or_create_identity(&config);
        assert_eq!((mode(&key), created), (0o600, loaded));

        // So is one that is replaced because its certificate is missing.
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_file(config.join("cert.pem")).unwrap();
        load_or_create_identity(&config);
        assert_eq!(mode(&key), 0o600);
    }

    #[test]
    fn empty_identity_files_are_replaced() {
        for empty in [&["cert.pem"][..], &["key.pem"], &["cert.pem", "key.pem"]] {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().to_path_buf();
            load_or_create_identity(&config);
            for name in empty {
                fs::write(config.join(name), "").unwrap();
            }

            let (_, replaced) = load_or_create_identity(&config);
            let (_, loaded) = load_or_create_identity(&config);
            assert_eq!(replaced, loaded);
        }
    }
}
