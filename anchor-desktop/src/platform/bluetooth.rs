//! Linux BlueZ (D-Bus) + PipeWire (HFP-HF / A2DP) Bluetooth & Call Audio backend.
//!
//! Talks directly to system D-Bus `org.bluez` via `zbus` (blocking connection
//! invoked on Tokio's blocking pool by `BluetoothHandle`) and coordinates
//! PipeWire HFP-HF / A2DP call audio profiles via `pactl`/`wpctl`.

use std::collections::HashMap;
use std::process::Command;
use std::sync::OnceLock;

use anchor_core::{
    BluetoothAdapterStatus, BluetoothBackend, BluetoothDeviceInfo, CallAudioProbe, format_mac,
    parse_mac,
};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const BLUEZ_DEST: &str = "org.bluez";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";
const AGENT_MANAGER_IFACE: &str = "org.bluez.AgentManager1";
const ANCHOR_AGENT_PATH: &str = "/org/anchor/bt_agent";

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

static AGENT_CONN: OnceLock<zbus::blocking::Connection> = OnceLock::new();

struct AnchorBluezAgent;

#[zbus::interface(name = "org.bluez.Agent1")]
impl AnchorBluezAgent {
    fn release(&self) {}

    fn request_confirmation(&self, device: OwnedObjectPath, passkey: u32) {
        log::info!(
            "[bluetooth] auto-confirming pairing for {} (passkey {:06})",
            device.as_str(),
            passkey
        );
        // Mark device Trusted so future connects require zero prompts.
        if let Ok(conn) = zbus::blocking::Connection::system() {
            let _ = conn.call_method(
                Some(BLUEZ_DEST),
                device.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &(DEVICE_IFACE, "Trusted", Value::from(true)),
            );
        }
    }

    fn request_authorization(&self, device: OwnedObjectPath) {
        log::info!("[bluetooth] authorizing {}", device.as_str());
    }

    fn authorize_service(&self, device: OwnedObjectPath, uuid: &str) {
        log::info!("[bluetooth] authorizing service {uuid} for {}", device.as_str());
    }

    fn cancel(&self) {}
}

fn ensure_agent_registered() -> Result<(), String> {
    if AGENT_CONN.get().is_none() {
        let conn = zbus::blocking::connection::Builder::system()
            .map_err(|e| format!("system D-Bus builder failed: {e}"))?
            .serve_at(ANCHOR_AGENT_PATH, AnchorBluezAgent)
            .map_err(|e| format!("serve BlueZ Agent1 failed: {e}"))?
            .build()
            .map_err(|e| format!("connect system D-Bus for Agent1 failed: {e}"))?;
        let _ = AGENT_CONN.set(conn);
    }
    let Some(conn) = AGENT_CONN.get() else {
        return Err("BlueZ agent connection unavailable".into());
    };
    let path = ObjectPath::try_from(ANCHOR_AGENT_PATH).map_err(|e| e.to_string())?;
    let reg = conn.call_method(
        Some(BLUEZ_DEST),
        "/org/bluez",
        Some(AGENT_MANAGER_IFACE),
        "RegisterAgent",
        &(&path, "DisplayYesNo"),
    );
    if let Err(e) = reg {
        let msg = e.to_string();
        if !msg.contains("AlreadyExists") {
            return Err(format!("BlueZ RegisterAgent failed: {msg}"));
        }
    }
    let _ = conn.call_method(
        Some(BLUEZ_DEST),
        "/org/bluez",
        Some(AGENT_MANAGER_IFACE),
        "RequestDefaultAgent",
        &(&path,),
    );
    Ok(())
}

/// Real Linux BlueZ + PipeWire backend.
#[derive(Default)]
pub struct LinuxBluetoothBackend;

impl LinuxBluetoothBackend {
    fn get_managed_objects() -> Result<ManagedObjects, String> {
        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        let reply = conn
            .call_method(
                Some(BLUEZ_DEST),
                "/",
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .map_err(|e| format!("BlueZ GetManagedObjects failed: {e}"))?;
        reply
            .body()
            .deserialize::<ManagedObjects>()
            .map_err(|e| format!("decode BlueZ objects: {e}"))
    }

    fn first_adapter_path(objects: &ManagedObjects) -> Option<String> {
        let mut paths: Vec<String> = objects
            .iter()
            .filter(|(_, ifaces)| ifaces.contains_key(ADAPTER_IFACE))
            .map(|(p, _)| p.as_str().to_string())
            .collect();
        paths.sort();
        paths.into_iter().next()
    }

    fn find_device_path(objects: &ManagedObjects, mac: [u8; 6]) -> Option<String> {
        let target = format_mac(mac);
        for (path, ifaces) in objects {
            let Some(props) = ifaces.get(DEVICE_IFACE) else {
                continue;
            };
            if let Some(addr) = get_string(props, "Address")
                && addr.eq_ignore_ascii_case(&target)
            {
                return Some(path.as_str().to_string());
            }
        }
        None
    }
}

fn get_bool(props: &HashMap<String, OwnedValue>, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn get_string(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    props.get(key).and_then(|v| String::try_from(v.clone()).ok())
}

fn get_string_vec(props: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
    props
        .get(key)
        .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
        .unwrap_or_default()
}

/// Convert a 6-byte MAC into PipeWire / PulseAudio's `bluez_card.AA_BB_CC_DD_EE_FF` name.
pub fn bluez_card_name(mac: [u8; 6]) -> String {
    format!(
        "bluez_card.{:02X}_{:02X}_{:02X}_{:02X}_{:02X}_{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Parse `rfkill list bluetooth` output to detect soft-block status.
pub fn parse_rfkill_soft_blocked(output: &str) -> bool {
    let mut in_bt = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if !line.starts_with('\t') && !line.starts_with(' ') {
            in_bt = trimmed.to_ascii_lowercase().contains("bluetooth");
        } else if in_bt && trimmed.to_ascii_lowercase().starts_with("soft blocked:") {
            return trimmed.to_ascii_lowercase().contains("yes");
        }
    }
    false
}

/// Parse `pactl list cards` output to find the `Active Profile:` of `bluez_card.<MAC>`.
pub fn parse_pipewire_card_active_profile(cards_output: &str, mac: [u8; 6]) -> Option<String> {
    let target = bluez_card_name(mac);
    let mut in_card = false;
    for line in cards_output.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("Name:") {
            in_card = name.trim().eq_ignore_ascii_case(&target);
        } else if in_card && let Some(profile) = trimmed.strip_prefix("Active Profile:") {
            return Some(profile.trim().to_string());
        }
    }
    None
}

/// Parse `pactl list sources short` + `pactl list sinks short` for active HFP/A2DP nodes.
pub fn parse_pipewire_bluez_nodes(
    sources_short: &str,
    sinks_short: &str,
    target_mac: Option<[u8; 6]>,
) -> (bool, bool, Option<[u8; 6]>) {
    let mac_needle = target_mac.map(|m| {
        format!(
            "{:02X}_{:02X}_{:02X}_{:02X}_{:02X}_{:02X}",
            m[0], m[1], m[2], m[3], m[4], m[5]
        )
    });

    let mut hfp_active = false;
    let mut a2dp_active = false;
    let mut found_mac = None;

    for line in sources_short.lines().chain(sinks_short.lines()) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let Some(node) = cols.get(1) else { continue };
        if !node.contains("bluez_") {
            continue;
        }
        if let Some(ref needle) = mac_needle
            && !node.to_ascii_uppercase().contains(needle)
        {
            continue;
        }
        let lower = node.to_ascii_lowercase();
        if lower.contains("hfp") || lower.contains("headset") || lower.contains("handsfree") {
            hfp_active = true;
        }
        if lower.contains("a2dp") {
            a2dp_active = true;
        }
        if found_mac.is_none()
            && let Some(mac) = extract_mac_from_bluez_node(node)
        {
            found_mac = Some(mac);
        }
    }

    (hfp_active, a2dp_active, found_mac.or(target_mac))
}

fn extract_mac_from_bluez_node(node: &str) -> Option<[u8; 6]> {
    for part in node.split('.') {
        if part.len() == 17 && part.chars().filter(|&c| c == '_').count() == 5 {
            let colon = part.replace('_', ":");
            if let Some(mac) = parse_mac(&colon) {
                return Some(mac);
            }
        }
    }
    None
}

/// Parse `wpctl get-volume` output like `Volume: 0.75` or `Volume: 0.75 [MUTED]`.
pub fn parse_wpctl_volume(output: &str) -> (f32, bool) {
    let muted = output.contains("[MUTED]");
    let vol = output
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    (vol, muted)
}

impl BluetoothBackend for LinuxBluetoothBackend {
    fn probe_adapter(&self) -> BluetoothAdapterStatus {
        let soft_blocked = Command::new("rfkill")
            .args(["list", "bluetooth"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_rfkill_soft_blocked(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or(false);

        let Ok(objects) = Self::get_managed_objects() else {
            return BluetoothAdapterStatus {
                available: false,
                soft_blocked,
                ..Default::default()
            };
        };
        let Some(adapter_path) = Self::first_adapter_path(&objects) else {
            return BluetoothAdapterStatus {
                available: false,
                soft_blocked,
                ..Default::default()
            };
        };
        let props = objects
            .iter()
            .find(|(p, _)| p.as_str() == adapter_path)
            .and_then(|(_, ifaces)| ifaces.get(ADAPTER_IFACE));

        let Some(props) = props else {
            return BluetoothAdapterStatus::default();
        };

        BluetoothAdapterStatus {
            available: true,
            powered: get_bool(props, "Powered"),
            soft_blocked,
            address: get_string(props, "Address").and_then(|s| parse_mac(&s)),
            name: get_string(props, "Alias")
                .or_else(|| get_string(props, "Name"))
                .unwrap_or_else(|| "Bluetooth".into()),
            discovering: get_bool(props, "Discovering"),
        }
    }

    fn set_powered(&self, powered: bool) -> Result<(), String> {
        let objects = Self::get_managed_objects()?;
        let adapter_path = Self::first_adapter_path(&objects)
            .ok_or_else(|| "no Bluetooth adapter found".to_string())?;
        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        conn.call_method(
            Some(BLUEZ_DEST),
            adapter_path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(ADAPTER_IFACE, "Powered", Value::from(powered)),
        )
        .map_err(|e| format!("failed to set Bluetooth power: {e}"))?;
        Ok(())
    }

    fn list_devices(&self) -> Result<Vec<BluetoothDeviceInfo>, String> {
        let objects = Self::get_managed_objects()?;
        let mut out = Vec::new();
        for (path, ifaces) in objects {
            let Some(props) = ifaces.get(DEVICE_IFACE) else {
                continue;
            };
            let Some(addr_str) = get_string(props, "Address") else {
                continue;
            };
            let Some(address) = parse_mac(&addr_str) else {
                continue;
            };
            let name = get_string(props, "Alias")
                .or_else(|| get_string(props, "Name"))
                .unwrap_or_else(|| addr_str.clone());
            out.push(BluetoothDeviceInfo {
                address,
                object_path: path.as_str().to_string(),
                name,
                paired: get_bool(props, "Paired"),
                trusted: get_bool(props, "Trusted"),
                connected: get_bool(props, "Connected"),
                uuids: get_string_vec(props, "UUIDs"),
            });
        }
        Ok(out)
    }

    fn connect_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let objects = Self::get_managed_objects()?;
        let dev_path = Self::find_device_path(&objects, mac)
            .ok_or_else(|| format!("Bluetooth device {} not found in BlueZ", format_mac(mac)))?;
        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        conn.call_method(
            Some(BLUEZ_DEST),
            dev_path.as_str(),
            Some(DEVICE_IFACE),
            "Connect",
            &(),
        )
        .map_err(|e| format!("BlueZ Connect failed: {e}"))?;
        Ok(())
    }

    fn disconnect_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let objects = Self::get_managed_objects()?;
        let Some(dev_path) = Self::find_device_path(&objects, mac) else {
            return Ok(());
        };
        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        conn.call_method(
            Some(BLUEZ_DEST),
            dev_path.as_str(),
            Some(DEVICE_IFACE),
            "Disconnect",
            &(),
        )
        .map_err(|e| format!("BlueZ Disconnect failed: {e}"))?;
        Ok(())
    }

    fn probe_call_audio(&self, mac: Option<[u8; 6]>) -> CallAudioProbe {
        let sources = Command::new("pactl")
            .args(["list", "sources", "short"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let sinks = Command::new("pactl")
            .args(["list", "sinks", "short"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();

        let (mut hfp_active, mut a2dp_active, active_device_mac) =
            parse_pipewire_bluez_nodes(&sources, &sinks, mac);

        // Phone cards in PipeWire expose `Active Profile: audio-gateway` (A2DP Source + HFP AG)
        // which spawns dynamic `bluez_input`/`bluez_output` nodes only while audio is flowing.
        if let Some(target_mac) = active_device_mac.or(mac) {
            let cards = Command::new("pactl")
                .args(["list", "cards"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            if let Some(profile) = parse_pipewire_card_active_profile(&cards, target_mac) {
                let p = profile.to_ascii_lowercase();
                if p == "audio-gateway" {
                    hfp_active = true;
                    a2dp_active = true;
                } else if p.contains("headset") || p.contains("hfp") {
                    hfp_active = true;
                } else if p.contains("a2dp") {
                    a2dp_active = true;
                }
            }
        }

        let (_, mic_muted) = Command::new("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_wpctl_volume(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or((1.0, false));

        let (call_volume, _) = Command::new("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_wpctl_volume(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or((1.0, false));

        CallAudioProbe {
            hfp_active,
            a2dp_active,
            mic_muted,
            call_volume,
            active_device_mac,
        }
    }

    fn set_call_audio_route(&self, mac: [u8; 6], route_to_pc: bool) -> Result<(), String> {
        let card = bluez_card_name(mac);
        let candidates: &[&str] = if route_to_pc {
            &["audio-gateway", "headset-head-unit"]
        } else {
            &["off", "a2dp-sink"]
        };
        let mut last_err = String::new();
        for profile in candidates {
            let out = Command::new("pactl")
                .args(["set-card-profile", &card, profile])
                .output()
                .map_err(|e| format!("failed to run pactl: {e}"))?;
            if out.status.success() {
                return Ok(());
            }
            last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        }
        Err(format!("pactl set-card-profile {card} failed: {last_err}"))
    }

    fn set_mic_muted(&self, muted: bool) -> Result<(), String> {
        let arg = if muted { "1" } else { "0" };
        let out = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", arg])
            .output()
            .map_err(|e| format!("failed to run wpctl: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.contains("Translate ID error") || err.contains("not a valid ID") {
                return Err("No microphone detected on this PC".into());
            }
            return Err(err);
        }
        Ok(())
    }

    fn set_call_volume(&self, volume: f32) -> Result<(), String> {
        let v = format!("{:.2}", volume.clamp(0.0, 1.0));
        let out = Command::new("wpctl")
            .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &v])
            .output()
            .map_err(|e| format!("failed to run wpctl: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(())
    }

    fn begin_pairing(&self, timeout_secs: u32) -> Result<([u8; 6], String), String> {
        // Best-effort unblock if soft-blocked.
        let _ = Command::new("rfkill")
            .args(["unblock", "bluetooth"])
            .status();
        let objects = Self::get_managed_objects()?;
        let adapter_path = Self::first_adapter_path(&objects)
            .ok_or_else(|| "no Bluetooth adapter found".to_string())?;
        let props = objects
            .iter()
            .find(|(p, _)| p.as_str() == adapter_path)
            .and_then(|(_, ifaces)| ifaces.get(ADAPTER_IFACE))
            .ok_or_else(|| "Bluetooth adapter properties missing".to_string())?;
        let mac = get_string(props, "Address")
            .and_then(|s| parse_mac(&s))
            .ok_or_else(|| "Bluetooth adapter MAC unavailable".to_string())?;
        let name = get_string(props, "Alias")
            .or_else(|| get_string(props, "Name"))
            .unwrap_or_else(|| "Anchor Desktop".into());

        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        let set_prop = |prop: &str, val: Value<'_>| -> Result<(), String> {
            conn.call_method(
                Some(BLUEZ_DEST),
                adapter_path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &(ADAPTER_IFACE, prop, val),
            )
            .map(|_| ())
            .map_err(|e| format!("set Adapter1.{prop} failed: {e}"))
        };

        set_prop("Powered", Value::from(true))?;
        set_prop("PairableTimeout", Value::from(timeout_secs))?;
        set_prop("DiscoverableTimeout", Value::from(timeout_secs))?;
        set_prop("Pairable", Value::from(true))?;
        set_prop("Discoverable", Value::from(true))?;

        if let Err(e) = ensure_agent_registered() {
            log::warn!("[bluetooth] agent registration fallback: {e}");
        }
        Ok((mac, name))
    }

    fn finish_pairing(&self) -> Result<(), String> {
        let objects = Self::get_managed_objects()?;
        let Some(adapter_path) = Self::first_adapter_path(&objects) else {
            return Ok(());
        };
        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        for prop in ["Discoverable", "Pairable"] {
            let _ = conn.call_method(
                Some(BLUEZ_DEST),
                adapter_path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &(ADAPTER_IFACE, prop, Value::from(false)),
            );
        }
        Ok(())
    }

    fn remove_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let objects = Self::get_managed_objects()?;
        let Some(adapter_path) = Self::first_adapter_path(&objects) else {
            return Ok(());
        };
        let Some(dev_path) = Self::find_device_path(&objects, mac) else {
            return Ok(());
        };
        let conn = zbus::blocking::Connection::system()
            .map_err(|e| format!("system D-Bus unavailable: {e}"))?;
        let obj_path = ObjectPath::try_from(dev_path.as_str()).map_err(|e| e.to_string())?;
        conn.call_method(
            Some(BLUEZ_DEST),
            adapter_path.as_str(),
            Some(ADAPTER_IFACE),
            "RemoveDevice",
            &(&obj_path,),
        )
        .map(|_| ())
        .map_err(|e| format!("BlueZ RemoveDevice failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluez_card_name_formats_uppercase_underscore_mac() {
        assert_eq!(
            bluez_card_name([0xAA, 0xBB, 0xCC, 0x01, 0x02, 0xFF]),
            "bluez_card.AA_BB_CC_01_02_FF"
        );
    }

    #[test]
    fn parse_rfkill_detects_soft_blocked_bluetooth() {
        let blocked = "0: hci0: Bluetooth\n\tSoft blocked: yes\n\tHard blocked: no\n1: phy0: Wireless LAN\n\tSoft blocked: no\n";
        assert!(parse_rfkill_soft_blocked(blocked));

        let unblocked = "0: hci0: Bluetooth\n\tSoft blocked: no\n\tHard blocked: no\n";
        assert!(!parse_rfkill_soft_blocked(unblocked));
    }

    #[test]
    fn parse_pipewire_bluez_nodes_detects_hfp_and_a2dp_for_target_mac() {
        let mac = [0x80, 0x99, 0xE7, 0xF4, 0x92, 0xD6];
        let sources = "71\tbluez_input.80_99_E7_F4_92_D6.headset-head-unit\tPipeWire\ts16le 1ch 16000Hz\tRUNNING\n";
        let sinks = "72\tbluez_output.80_99_E7_F4_92_D6.a2dp-sink\tPipeWire\tfloat32le 2ch 48000Hz\tIDLE\n";
        let (hfp, a2dp, detected) = parse_pipewire_bluez_nodes(sources, sinks, Some(mac));
        assert!(hfp);
        assert!(a2dp);
        assert_eq!(detected, Some(mac));

        // Unrelated MAC must not match.
        let other = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let (hfp2, a2dp2, _) = parse_pipewire_bluez_nodes(sources, sinks, Some(other));
        assert!(!hfp2);
        assert!(!a2dp2);
    }

    #[test]
    fn parse_pipewire_card_active_profile_reads_phone_audio_gateway() {
        let mac = [0x5C, 0xDC, 0x49, 0x41, 0xA1, 0x89];
        let sample = "\
Card #3406
\tName: bluez_card.5C_DC_49_41_A1_89
\tDriver: module-bluez5-device.c
\tProfiles:
\t\toff: Off
\t\taudio-gateway: Audio Gateway (A2DP Source & HSP/HFP AG)
\tActive Profile: audio-gateway
";
        assert_eq!(
            parse_pipewire_card_active_profile(sample, mac).as_deref(),
            Some("audio-gateway")
        );
        assert_eq!(
            parse_pipewire_card_active_profile(sample, [0x11; 6]),
            None
        );
    }

    #[test]
    fn parse_wpctl_volume_extracts_level_and_mute_flag() {
        assert_eq!(parse_wpctl_volume("Volume: 0.65\n"), (0.65, false));
        assert_eq!(parse_wpctl_volume("Volume: 0.40 [MUTED]\n"), (0.40, true));
        assert_eq!(parse_wpctl_volume("Volume: 1.50\n"), (1.0, false));
    }
}
