//! Lightweight, zero-blocking NDJSON (JSONL) telemetry sink for Anchor Desktop.
//!
//! Disabled by default (single `OnceLock` check, zero heap allocation).
//! Enable by setting `ANCHOR_METRICS=1` (writes to `~/.cache/anchor/metrics.jsonl`)
//! or `ANCHOR_METRICS_LOG=/path/to/file.jsonl`.
//!
//! Every emitted line is a flat JSON object with a `ts_ms` Unix timestamp and a
//! `"t"` layer discriminator (`"frame"`, `"timing"`, `"trace"`, `"transport"`),
//! ready for direct `jq` analysis.

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{self, SyncSender};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const CHANNEL_CAPACITY: usize = 1024;

static SINK: OnceLock<Option<SyncSender<String>>> = OnceLock::new();

fn resolve_metrics_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("ANCHOR_METRICS_LOG") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let enabled = std::env::var("ANCHOR_METRICS")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on"))
        .unwrap_or(false);
    if !enabled {
        return None;
    }
    let base = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    Some(base.join("anchor").join("metrics.jsonl"))
}

fn init_sink() -> Option<SyncSender<String>> {
    let path = resolve_metrics_path()?;
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let mut written = file.metadata().map(|m| m.len()).unwrap_or(0);
    let (tx, rx) = mpsc::sync_channel::<String>(CHANNEL_CAPACITY);

    eprintln!("[anchor] metrics enabled -> {}", path.display());
    let _ = std::thread::Builder::new()
        .name("anchor-metrics".into())
        .spawn(move || {
            let mut writer = BufWriter::new(file);
            for line in rx {
                if written >= MAX_FILE_BYTES {
                    let _ = writer.flush();
                    let rotated = path.with_extension("jsonl.1");
                    let _ = fs::rename(&path, &rotated);
                    if let Ok(fresh) = OpenOptions::new().create(true).write(true).truncate(true).open(&path) {
                        writer = BufWriter::new(fresh);
                        written = 0;
                    }
                }
                if writer.write_all(line.as_bytes()).is_ok() && writer.write_all(b"\n").is_ok() {
                    written = written.saturating_add(line.len() as u64 + 1);
                    let _ = writer.flush();
                }
            }
        });

    Some(tx)
}

fn sink() -> Option<&'static SyncSender<String>> {
    SINK.get_or_init(init_sink).as_ref()
}

/// Returns `true` when metrics collection is enabled (`ANCHOR_METRICS=1` or `ANCHOR_METRICS_LOG`).
pub fn enabled() -> bool {
    sink().is_some()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Emit a structured JSON object (stamping `ts_ms` if absent). Non-blocking: drops if full.
pub fn emit(mut value: serde_json::Value) {
    let Some(tx) = sink() else {
        return;
    };
    if let Some(obj) = value.as_object_mut() {
        obj.entry("ts_ms")
            .or_insert_with(|| serde_json::Value::from(now_unix_ms()));
    }
    let _ = tx.try_send(value.to_string());
}

/// Emit a pre-formatted JSON line (e.g., from `FrameTrace::to_json_log()`). Non-blocking.
pub fn emit_raw(json_line: &str) {
    let Some(tx) = sink() else {
        return;
    };
    let trimmed = json_line.trim();
    if trimmed.is_empty() {
        return;
    }
    let _ = tx.try_send(trimmed.to_string());
}
