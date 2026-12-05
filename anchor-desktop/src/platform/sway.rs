//! Real Sway `OutputBackend` implementation for `anchor_core::DisplayHandle`.
//!
//! Uses `swaymsg -t get_outputs`, `swaymsg create_output`, `swaymsg output <name>
//! resolution ... pos ...`, and `swaymsg output <name> unplug` — matching Anchor's
//! proven Sway virtual-display behavior.

use std::process::Command;

use anchor_core::{OutputBackend, OutputId, OutputInfo};

pub struct SwayOutputBackend;

#[derive(Debug)]
struct SwayOutput {
    name: String,
    x: i64,
    width: u32,
    height: u32,
    refresh_mhz: u32,
}

impl SwayOutputBackend {
    fn query_outputs() -> Result<Vec<SwayOutput>, String> {
        let out = Command::new("swaymsg")
            .args(["-t", "get_outputs", "-r"])
            .output()
            .map_err(|e| format!("swaymsg -t get_outputs failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "swaymsg get_outputs: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let parsed: serde_json::Value =
            serde_json::from_slice(&out.stdout).map_err(|e| format!("invalid sway JSON: {e}"))?;
        let Some(arr) = parsed.as_array() else {
            return Ok(Vec::new());
        };
        let mut results = Vec::new();
        for item in arr {
            let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let rect = item.get("rect");
            let x = rect
                .and_then(|r| r.get("x"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let width = rect
                .and_then(|r| r.get("width"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let height = rect
                .and_then(|r| r.get("height"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let refresh_mhz = item
                .get("current_mode")
                .and_then(|m| m.get("refresh"))
                .and_then(|v| v.as_u64())
                .unwrap_or(60_000) as u32;
            results.push(SwayOutput {
                name: name.to_string(),
                x,
                width,
                height,
                refresh_mhz,
            });
        }
        Ok(results)
    }

    fn run_sway<const N: usize>(args: [&str; N]) -> Result<(), String> {
        let out = Command::new("swaymsg")
            .args(args)
            .output()
            .map_err(|e| format!("swaymsg failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "swaymsg error: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    }
}

impl OutputBackend for SwayOutputBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        Self::query_outputs()
            .unwrap_or_default()
            .into_iter()
            .map(|o| {
                let is_virtual = o.name.starts_with("HEADLESS-");
                OutputInfo {
                    id: OutputId(o.name.clone()),
                    name: o.name,
                    width: o.width,
                    height: o.height,
                    refresh_mhz: o.refresh_mhz,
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
        self.create_virtual_output_scaled(width, height, refresh_mhz, None)
    }

    fn create_virtual_output_scaled(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
        scale: Option<f32>,
    ) -> Result<OutputInfo, String> {
        if width < 64 || height < 64 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err("virtual display dimensions must be even and >= 64x64".into());
        }
        let before = Self::query_outputs()?;
        Self::run_sway(["create_output"])?;
        let after = Self::query_outputs()?;
        let created = after
            .iter()
            .find(|o| !before.iter().any(|old| old.name == o.name))
            .ok_or_else(|| "Sway did not report the newly created virtual output".to_string())?;

        let right_edge = after
            .iter()
            .filter(|o| o.name != created.name)
            .map(|o| o.x + o.width as i64)
            .max()
            .unwrap_or(0);
        let hz = refresh_mhz.unwrap_or(60_000) / 1000;
        let mode = format!("{width}x{height}@{hz}Hz");
        let pos_x = right_edge.to_string();
        Self::run_sway([
            "output",
            &created.name,
            "resolution",
            &mode,
            "pos",
            &pos_x,
            "0",
        ])?;
        if let Some(s) = scale.filter(|s| s.is_finite() && *s >= 0.5 && *s <= 4.0) {
            let scale_str = format!("{s:.2}");
            let _ = Self::run_sway(["output", &created.name, "scale", &scale_str]);
        }

        Ok(OutputInfo {
            id: OutputId(created.name.clone()),
            name: created.name.clone(),
            width,
            height,
            refresh_mhz: hz * 1000,
            is_virtual: true,
        })
    }

    fn remove_virtual_output(&self, id: &OutputId) -> Result<(), String> {
        Self::run_sway(["output", &id.0, "unplug"])
    }
}
