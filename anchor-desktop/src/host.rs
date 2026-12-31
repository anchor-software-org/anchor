//! Everything Anchor does apart from its window, so other programs can run it too.

use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anchor_core::{AnchorCore, CoreConfig};
use anchor_sdk::{EndpointConfig, EndpointIdentity, SessionIdentity, TrustedPeer, v2};
use rcgen::generate_simple_self_signed;
use sha2::{Digest, Sha256};
use tokio::{
    runtime::Handle,
    signal::unix::{SignalKind, signal},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};

use crate::{
    control,
    platform::{
        AppCommand, audio as pw_audio, camera as v4l_camera,
        capabilities::{PlatformPlan, WindowControl},
        clipboard as wl_clipboard, discovery, display_stream, input as wl_input,
        media as mpris_media, notifications as desktop_notifications,
        single_instance::{self, SingleInstanceGuard, SingleInstanceOutcome},
    },
};

/// This user's claim on being the only Anchor that runs.
pub struct Instance(Option<SingleInstanceGuard>);

impl Instance {
    /// Returns `None`, and shows the other Anchor's window, if one is running already.
    pub fn claim() -> Option<Self> {
        let path = single_instance::default_socket_path();
        match single_instance::acquire_or_activate(path.clone()) {
            Ok(SingleInstanceOutcome::ActivatedExisting) => {
                eprintln!("[anchor] activated existing instance via {}", path.display());
                None
            }
            Ok(SingleInstanceOutcome::Primary(guard)) => Some(Self(Some(guard))),
            Err(err) => {
                eprintln!("[anchor] warning: single-instance socket failed ({err}); continuing");
                Some(Self(None))
            }
        }
    }
}

pub struct HostOptions {
    pub config_dir: PathBuf,
    /// Without a window, logs are printed, and the `anchor` command is always on and can pair devices.
    pub has_window: bool,
}

/// A running Anchor.
pub struct Host {
    pub core: AnchorCore,
    pub command_tx: UnboundedSender<AppCommand>,
    /// What the `anchor` command and a second launch ask for.
    pub commands: UnboundedReceiver<AppCommand>,
    pub window_control: WindowControl,
    /// Lets another Anchor start once this is dropped.
    pub instance: Instance,
}

pub fn default_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("anchor")
        .join("v2")
}

impl Host {
    pub fn start(mut instance: Instance, options: HostOptions, rt: Handle) -> Self {
        let config_dir = options.config_dir;
        let (command_tx, commands) = unbounded_channel();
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
                Arc::new(crate::platform::bluetooth::LinuxBluetoothBackend),
                anchor_core::CapabilityRegistry::new(),
                extensions_dir,
                enabled_extensions_path,
            )
            .expect("start AnchorCore")
        };
        if !options.has_window {
            core.system.print_logs();
        }
        core.system.load_settings(config_dir.join("settings.json"));
        let waiting = (!options.has_window).then(|| control::WaitingDevices::follow(&core, &rt));
        if let Some(listener) = instance.0.as_mut().and_then(|g| g.take_listener())
            && let Err(e) = control::server::spawn(listener, core.clone(), command_tx.clone(), &rt, waiting)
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
        wl_clipboard::spawn_bridge(core.clone(), rt.clone());

        // Start display streaming + virtual input using the backends selected by PlatformPlan.
        display_stream::spawn(core.clone(), rt.clone(), capture_factory);
        wl_input::spawn(core.clone(), rt.clone(), input_factory);
        v4l_camera::spawn(core.clone(), rt.clone());
        pw_audio::spawn(core.clone(), rt.clone());
        mpris_media::spawn(core.clone(), rt.clone());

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
            rt.clone(),
        );

        // Bidirectional Linux desktop notifications (Phone -> notify-rust, Desktop dbus-monitor -> Phone).
        desktop_notifications::spawn(core.clone(), rt.clone());

        Self {
            core,
            command_tx,
            commands,
            window_control,
            instance,
        }
    }

    /// Runs until `anchor quit` or the system stops this program, then tells connected devices.
    pub async fn run_until_quit(mut self) {
        wait_to_quit(&mut self.commands).await;
        shutdown(&self.core).await;
    }
}

/// Tells connected devices that this Anchor is closing.
pub async fn shutdown(core: &AnchorCore) {
    let _ = tokio::time::timeout(Duration::from_secs(1), core.shutdown()).await;
}

async fn wait_to_quit(commands: &mut UnboundedReceiver<AppCommand>) {
    let mut stop = signal(SignalKind::terminate()).expect("listen for SIGTERM");
    let mut interrupt = signal(SignalKind::interrupt()).expect("listen for SIGINT");
    loop {
        tokio::select! {
            command = commands.recv() => {
                if matches!(command, None | Some(AppCommand::Quit)) {
                    return;
                }
            }
            _ = stop.recv() => return,
            _ = interrupt.recv() => return,
        }
    }
}

fn hostname_or_default() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux Desktop".to_string())
}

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
