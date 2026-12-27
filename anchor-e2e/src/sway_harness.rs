//! Headless Sway compositor harness + headless `anchor` process launcher.

use std::{
    fs,
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anchor_sdk::{NODE_ID_BYTES, PeerId, SHA256_BYTES, TrustedPeer};
use serde::Deserialize;
use tempfile::TempDir;

#[derive(Debug, Clone, Deserialize)]
pub struct ReadyInfo {
    pub addr: SocketAddr,
    pub node_id_hex: String,
    pub cert_fingerprint_hex: String,
    pub outputs: Vec<String>,
}

impl ReadyInfo {
    pub fn peer_id(&self) -> PeerId {
        let bytes = hex_decode(&self.node_id_hex).expect("valid node_id_hex");
        let arr: [u8; NODE_ID_BYTES] = bytes.try_into().expect("32-byte node_id");
        PeerId(arr)
    }

    pub fn cert_fingerprint(&self) -> [u8; SHA256_BYTES] {
        let bytes = hex_decode(&self.cert_fingerprint_hex).expect("valid cert_fingerprint_hex");
        bytes.try_into().expect("32-byte cert fingerprint")
    }
}

pub struct AnchorProcess {
    child: Child,
    pub ready: ReadyInfo,
    _config_dir: TempDir,
}

impl Drop for AnchorProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct HeadlessSway {
    child: Child,
    pub runtime_dir: TempDir,
    pub wayland_display: String,
    pub sway_sock: PathBuf,
}

impl HeadlessSway {
    /// Launch an isolated headless `sway` compositor with 3 configured outputs:
    /// - `HEADLESS-1` at `-1280,-200` `1280x720`
    /// - `HEADLESS-2` at `0,0` `1920x1080`
    /// - `HEADLESS-3` at `1920,100` `2560x1440` scale `1.5`
    pub fn start() -> Self {
        let runtime_dir = tempfile::tempdir().expect("create XDG_RUNTIME_DIR");
        fs::set_permissions(runtime_dir.path(), fs::Permissions::from_mode(0o700))
            .expect("chmod 0700 runtime_dir");

        let cfg_path = runtime_dir.path().join("sway.conf");
        fs::write(
            &cfg_path,
            "default_border none\nfocus_follows_mouse yes\nbar { mode invisible }\n",
        )
        .expect("write sway config");

        let mut cmd = Command::new("sway");
        cmd.arg("-c")
            .arg(&cfg_path)
            .env("XDG_RUNTIME_DIR", runtime_dir.path())
            .env("WLR_BACKENDS", "headless")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman")
            .env("XDG_CURRENT_DESKTOP", "sway")
            .env("XDG_SESSION_TYPE", "wayland")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("SWAYSOCK")
            .env_remove("DISPLAY")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .env_remove("I3SOCK")
            .env("DBUS_SESSION_BUS_ADDRESS", no_session_bus(runtime_dir.path()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = cmd.spawn().expect("spawn headless sway");

        // Wait for wayland-* and sway-ipc.*.sock to appear.
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut wayland_display = None;
        let mut sway_sock = None;
        while Instant::now() < deadline {
            if let Ok(entries) = fs::read_dir(runtime_dir.path()) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("wayland-") && !name.ends_with(".lock") {
                        wayland_display = Some(name);
                    } else if name.starts_with("sway-ipc.") && name.ends_with(".sock") {
                        sway_sock = Some(entry.path());
                    }
                }
            }
            if wayland_display.is_some() && sway_sock.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let sway = Self {
            child,
            runtime_dir,
            wayland_display: wayland_display.expect("headless sway did not create WAYLAND_DISPLAY"),
            sway_sock: sway_sock.expect("headless sway did not create SWAYSOCK"),
        };

        // Ensure we have 3 headless outputs: HEADLESS-1, HEADLESS-2, HEADLESS-3.
        let existing = sway.get_outputs().expect("initial swaymsg get_outputs");
        for _ in existing.len()..3 {
            sway.swaymsg(&["create_output"])
                .expect("swaymsg create_output");
        }

        sway.swaymsg(&[
            "--",
            "output",
            "HEADLESS-1",
            "resolution",
            "1280x720@60Hz",
            "pos",
            "-1280",
            "-200",
            "scale",
            "1",
        ])
        .expect("configure HEADLESS-1");
        sway.swaymsg(&[
            "output",
            "HEADLESS-2",
            "resolution",
            "1920x1080@60Hz",
            "pos",
            "0",
            "0",
            "scale",
            "1",
        ])
        .expect("configure HEADLESS-2");
        sway.swaymsg(&[
            "output",
            "HEADLESS-3",
            "resolution",
            "2560x1440@60Hz",
            "pos",
            "1920",
            "100",
            "scale",
            "1.5",
        ])
        .expect("configure HEADLESS-3");

        sway
    }

    pub fn swaymsg(&self, args: &[&str]) -> Result<String, String> {
        let out = Command::new("swaymsg")
            .args(args)
            .env("XDG_RUNTIME_DIR", self.runtime_dir.path())
            .env("WAYLAND_DISPLAY", &self.wayland_display)
            .env("SWAYSOCK", &self.sway_sock)
            .output()
            .map_err(|e| format!("swaymsg spawn failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "swaymsg {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn get_outputs(&self) -> Result<Vec<serde_json::Value>, String> {
        let raw = self.swaymsg(&["-t", "get_outputs", "-r"])?;
        serde_json::from_str(&raw).map_err(|e| format!("invalid sway outputs JSON: {e}"))
    }

    pub fn unplug_output(&self, name: &str) -> Result<(), String> {
        self.swaymsg(&["output", name, "unplug"]).map(|_| ())
    }

    pub fn wayland_socket_path(&self) -> PathBuf {
        self.runtime_dir.path().join(&self.wayland_display)
    }

    /// Spawn headless `anchor` connected to this Sway instance with pre-trusted peers.
    pub fn spawn_anchor(&self, trusted_peers: &[TrustedPeer]) -> AnchorProcess {
        let config_dir = tempfile::tempdir().expect("create XDG_CONFIG_HOME");
        let v2_dir = config_dir.path().join("anchor").join("v2");
        fs::create_dir_all(&v2_dir).expect("create anchor v2 config dir");
        let trust_path = v2_dir.join("trusted_peers.txt");
        anchor_core::trust_store::save_trusted_peers(&trust_path, trusted_peers)
            .expect("write trusted_peers.txt");

        let ready_file = config_dir.path().join("anchor_ready.json");
        let bin = find_anchor_binary();

        let mut cmd = Command::new(&bin);
        cmd.env("ANCHOR_HEADLESS", "1")
            .env("ANCHOR_BIND_ADDR", "127.0.0.1:0")
            .env("ANCHOR_READY_FILE", &ready_file)
            .env("XDG_CONFIG_HOME", config_dir.path())
            .env("XDG_RUNTIME_DIR", self.runtime_dir.path())
            .env("WAYLAND_DISPLAY", &self.wayland_display)
            .env("SWAYSOCK", &self.sway_sock)
            .env("XDG_CURRENT_DESKTOP", "sway")
            .env("XDG_SESSION_TYPE", "wayland")
            .env_remove("DISPLAY")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                no_session_bus(self.runtime_dir.path()),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());

        let mut child = cmd
            .spawn()
            .unwrap_or_else(|e| panic!("failed to spawn anchor binary at {}: {e}", bin.display()));

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("headless anchor exited early with status {status}");
            }
            if ready_file.exists()
                && let Ok(raw) = fs::read_to_string(&ready_file)
                && let Ok(ready) = serde_json::from_str::<ReadyInfo>(&raw)
            {
                return AnchorProcess {
                    child,
                    ready,
                    _config_dir: config_dir,
                };
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let _ = child.kill();
        panic!(
            "timed out waiting for ANCHOR_READY_FILE at {}",
            ready_file.display()
        );
    }
}

impl Drop for HeadlessSway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Address with no listener, so tests never reach the developer's session bus.
fn no_session_bus(runtime_dir: &Path) -> String {
    format!("unix:path={}/no-session-bus", runtime_dir.display())
}

pub fn find_anchor_binary() -> PathBuf {
    if let Ok(p) = std::env::var("ANCHOR_BIN") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return path;
        }
    }
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        let candidate = Path::new(&target_dir).join("debug").join("anchor");
        if candidate.is_file() {
            return candidate;
        }
    }
    let sibling =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../anchor-desktop/target/debug/anchor");
    if sibling.is_file() {
        return sibling;
    }
    panic!(
        "could not locate `anchor` binary; build anchor-desktop first or set ANCHOR_BIN / CARGO_TARGET_DIR"
    );
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length".into());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().chunks_exact(2) {
        let hi = (chunk[0] as char)
            .to_digit(16)
            .ok_or_else(|| "invalid hex".to_string())?;
        let lo = (chunk[1] as char)
            .to_digit(16)
            .ok_or_else(|| "invalid hex".to_string())?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}
