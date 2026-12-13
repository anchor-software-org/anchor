//! Hyprland `OutputBackend` implementation for `anchor_core::DisplayHandle`.
//!
//! Uses `hyprctl monitors all -j`, `hyprctl output create headless`,
//! `hyprctl keyword monitor <name>,<W>x<H>@60,auto,1`, and
//! `hyprctl output remove <name>`.

use std::{collections::HashSet, process::Command};

use anchor_core::{OutputBackend, OutputId, OutputInfo};

pub struct HyprlandOutputBackend;

#[derive(Debug, Clone, PartialEq, Eq)]
struct HyprMonitor {
    name: String,
    width: u32,
    height: u32,
    refresh_mhz: u32,
}

fn parse_hyprctl_monitors_json(raw: &[u8]) -> Result<Vec<HyprMonitor>, String> {
    let parsed: serde_json::Value =
        serde_json::from_slice(raw).map_err(|e| format!("invalid hyprctl JSON: {e}"))?;
    let Some(arr) = parsed.as_array() else {
        return Ok(Vec::new());
    };
    let mut results = Vec::new();
    for item in arr {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let width = item.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let height = item.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let refresh_hz = item
            .get("refreshRate")
            .and_then(|v| v.as_f64())
            .unwrap_or(60.0);
        let refresh_mhz = (refresh_hz * 1000.0).round().max(1.0) as u32;
        results.push(HyprMonitor {
            name: name.to_string(),
            width,
            height,
            refresh_mhz,
        });
    }
    Ok(results)
}

impl HyprlandOutputBackend {
    fn query_monitors() -> Result<Vec<HyprMonitor>, String> {
        let out = Command::new("hyprctl")
            .args(["monitors", "all", "-j"])
            .output()
            .map_err(|e| format!("hyprctl monitors failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "hyprctl monitors: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        parse_hyprctl_monitors_json(&out.stdout)
    }

    fn run_hyprctl<const N: usize>(args: [&str; N]) -> Result<(), String> {
        let out = Command::new("hyprctl")
            .args(args)
            .output()
            .map_err(|e| format!("hyprctl failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "hyprctl error: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    }
}

impl OutputBackend for HyprlandOutputBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        Self::query_monitors()
            .unwrap_or_default()
            .into_iter()
            .map(|m| {
                let is_virtual = m.name.starts_with("HEADLESS-");
                OutputInfo {
                    id: OutputId(m.name.clone()),
                    name: m.name,
                    width: m.width,
                    height: m.height,
                    refresh_mhz: m.refresh_mhz,
                    is_virtual,
                }
            })
            .collect()
    }

    fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    ) -> Result<OutputInfo, String> {
        let before: HashSet<String> = Self::query_monitors()?
            .into_iter()
            .map(|m| m.name)
            .collect();

        Self::run_hyprctl(["output", "create", "headless"])?;

        let mut created: Option<HyprMonitor> = None;
        for _ in 0..10 {
            let after = Self::query_monitors()?;
            if let Some(m) = after.into_iter().find(|m| !before.contains(&m.name)) {
                created = Some(m);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        let created = created.ok_or_else(|| {
            "hyprctl output create headless succeeded but no new monitor appeared".to_string()
        })?;

        let hz = (refresh_mhz.unwrap_or(60_000) / 1000).max(30);
        let rule = format!("{},{width}x{height}@{hz},auto,1", created.name);
        if let Err(err) = Self::run_hyprctl(["keyword", "monitor", &rule]) {
            let _ = Self::run_hyprctl(["output", "remove", &created.name]);
            return Err(format!("failed to configure {}: {err}", created.name));
        }

        Ok(OutputInfo {
            id: OutputId(created.name.clone()),
            name: created.name,
            width,
            height,
            refresh_mhz: hz * 1000,
            is_virtual: true,
        })
    }

    fn remove_virtual_output(&self, id: &OutputId) -> Result<(), String> {
        Self::run_hyprctl(["output", "remove", &id.0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hyprctl_monitors_parses_physical_and_headless_monitors() {
        let json = br#"[
            {"name":"DP-1","width":2560,"height":1440,"refreshRate":143.998},
            {"name":"HEADLESS-2","width":1920,"height":1080,"refreshRate":60.0}
        ]"#;
        let parsed = parse_hyprctl_monitors_json(json).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "DP-1");
        assert_eq!(parsed[0].width, 2560);
        assert_eq!(parsed[0].height, 1440);
        assert_eq!(parsed[0].refresh_mhz, 143_998);
        assert_eq!(parsed[1].name, "HEADLESS-2");
        assert_eq!(parsed[1].refresh_mhz, 60_000);
    }
}
