//! Local out-of-process extension host and `org.anchor.ui@1` declarative UI
//! bridge.
//!
//! Security & isolation guarantees:
//! - **Zero public IPC socket:** Enabled extensions are spawned by Anchor with
//!   private `stdin`/`stdout`/`stderr` pipes (`kill_on_drop(true)`). No other
//!   local process can connect to or spoof an extension.
//! - **Explicit user opt-in:** Dropping a folder in `~/.config/anchor/extensions/`
//!   only discovers its `manifest.json`; extensions never auto-run until
//!   enabled via [`ExtensionsHandle::set_enabled`].
//! - **Reserved namespace:** Extensions cannot claim `org.anchor.*` IDs or
//!   capabilities.
//! - **Fault isolation:** Crashes, malformed JSON, oversized `UiTree`s, and
//!   crash loops are isolated to that single extension and surfaced as an
//!   in-app error state without disrupting Anchor or QUIC peer sessions.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent,
    ui::{
        self, ExtensionCatalog, ExtensionControlAction, ExtensionDescriptor, ExtensionStatus,
        MAX_ICON_PNG_BYTES, UiBadge, UiButton, UiCard, UiDivider, UiEmphasis, UiEvent,
        UiEventPayload, UiGrid, UiHStack, UiHaptic, UiMetric, UiNode, UiNodeKind, UiProgress, UiSelect,
        UiSelectOption, UiSize, UiSlider, UiText, UiTextInput, UiToast, UiToggle, UiTone, UiTree,
        UiTreeUpdate, UiVStack, validate_ui_tree,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, watch},
};

use crate::{SystemHandle, community::{installed_version, is_removable}};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_LINE_BYTES: usize = 512 * 1024;
const MAX_STDERR_LINES: usize = 40;
const MAX_CRASHES_IN_WINDOW: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const BACKOFF_SECS: &[u64] = &[1, 2, 5, 15];

/// On-disk `manifest.json` inside `<extensions_dir>/<folder>/manifest.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    /// A whole number for listed extensions. Your own can use anything.
    #[serde(default)]
    pub version: serde_json::Value,
    #[serde(default)]
    pub description: String,
    /// Either a semantic icon name (e.g. `"lightbulb"`, `"bolt"`, `"sliders"`,
    /// `"terminal"`, `"puzzle"`) or a relative `.png` filename (e.g. `"icon.png"`).
    #[serde(default)]
    pub icon: Option<String>,
    /// Command + arguments to launch (e.g. `["python3", "main.py"]` or `["./run.sh"]`).
    pub exec: Vec<String>,
    /// Optional additional capability names declared by this extension.
    /// Any `org.anchor.*` name is rejected.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Live snapshot of one discovered extension for Desktop UI and `org.anchor.ui@1`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon_name: String,
    pub icon_png: Vec<u8>,
    pub enabled: bool,
    pub pinned: bool,
    pub status: ExtensionStatus,
    pub error: String,
    pub stderr_tail: Vec<String>,
    pub ui_tree: Option<UiTree>,
    pub last_toast: Option<UiToast>,
    pub dir: PathBuf,
    pub installed_version: Option<u32>,
    pub removable: bool,
}

impl ExtensionRecord {
    pub fn to_descriptor(&self) -> ExtensionDescriptor {
        ExtensionDescriptor {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            icon_name: self.icon_name.clone(),
            icon_png: self.icon_png.clone(),
            status: self.status as i32,
            error: self.error.clone(),
            ui_tree: self.ui_tree.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtensionsState {
    pub extensions_dir: PathBuf,
    pub extensions: Vec<ExtensionRecord>,
    pub revision: u64,
}

#[derive(Clone)]
pub struct ExtensionsHandle {
    state_tx: watch::Sender<ExtensionsState>,
    cmd_tx: mpsc::UnboundedSender<HostCmd>,
}

enum HostCmd {
    Rescan,
    SetEnabled { id: String, enabled: bool },
    SetPinned { id: String, pinned: bool },
    Restart { id: String },
    SendEvent(UiEvent),
}

enum ChildMsg {
    UiTree { id: String, run_id: u64, tree: UiTree },
    Toast { id: String, run_id: u64, toast: UiToast },
    Haptic { id: String, run_id: u64, haptic: UiHaptic },
    StderrLine { id: String, run_id: u64, line: String },
    ProtocolError { id: String, run_id: u64, message: String },
    Exited { id: String, run_id: u64, status: String },
    RetryTimer { id: String, run_id: u64 },
}

struct ManagedExtension {
    manifest: ExtensionManifest,
    dir: PathBuf,
    record: ExtensionRecord,
    run_id: u64,
    stdin_tx: Option<mpsc::Sender<String>>,
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    crash_times: VecDeque<Instant>,
    tree_rev: u64,
}

impl ExtensionsHandle {
    pub fn disabled() -> Self {
        let (state_tx, _rx) = watch::channel(ExtensionsState::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        Self { state_tx, cmd_tx }
    }

    pub fn spawn(
        peers: PeersHandle,
        system: SystemHandle,
        extensions_dir: PathBuf,
        enabled_store_path: PathBuf,
    ) -> Self {
        let (state_tx, _rx) = watch::channel(ExtensionsState {
            extensions_dir: extensions_dir.clone(),
            extensions: Vec::new(),
            revision: 0,
        });
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let handle = Self {
            state_tx: state_tx.clone(),
            cmd_tx,
        };
        tokio::spawn(run_extensions_actor(
            peers,
            system,
            extensions_dir,
            enabled_store_path,
            state_tx,
            cmd_rx,
        ));
        handle
    }

    pub fn watch(&self) -> watch::Receiver<ExtensionsState> {
        self.state_tx.subscribe()
    }

    pub fn rescan(&self) {
        let _ = self.cmd_tx.send(HostCmd::Rescan);
    }

    pub fn set_enabled(&self, id: impl Into<String>, enabled: bool) {
        let _ = self.cmd_tx.send(HostCmd::SetEnabled {
            id: id.into(),
            enabled,
        });
    }

    pub fn set_pinned(&self, id: impl Into<String>, pinned: bool) {
        let _ = self.cmd_tx.send(HostCmd::SetPinned {
            id: id.into(),
            pinned,
        });
    }

    pub fn restart(&self, id: impl Into<String>) {
        let _ = self.cmd_tx.send(HostCmd::Restart { id: id.into() });
    }

    pub fn send_event(&self, event: UiEvent) {
        let _ = self.cmd_tx.send(HostCmd::SendEvent(event));
    }
}

/// Validate a manifest ID and capability list so extensions cannot impersonate
/// Anchor's reserved `org.anchor.*` namespace or escape their directory.
pub fn validate_manifest(m: &ExtensionManifest) -> Result<(), String> {
    let id = m.id.trim();
    if id.is_empty() {
        return Err("extension manifest id must not be empty".into());
    }
    if id.starts_with("org.anchor.") || id == "org.anchor" {
        return Err(format!(
            "extension id '{id}' is in the reserved org.anchor.* namespace"
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(format!(
            "extension id '{id}' contains invalid characters (use ASCII alphanumerics, '.', '-', '_')"
        ));
    }
    if m.name.trim().is_empty() {
        return Err(format!("extension '{id}' manifest name must not be empty"));
    }
    if m.exec.is_empty() || m.exec[0].trim().is_empty() {
        return Err(format!("extension '{id}' manifest exec must not be empty"));
    }
    for cap in &m.capabilities {
        let c = cap.trim();
        if c.starts_with("org.anchor.") || c == "org.anchor" {
            return Err(format!(
                "extension '{id}' cannot declare reserved capability '{c}'"
            ));
        }
    }
    Ok(())
}

fn load_icon(ext_dir: &Path, icon_spec: Option<&str>) -> (String, Vec<u8>) {
    let Some(spec) = icon_spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return ("puzzle".into(), Vec::new());
    };
    if spec.ends_with(".png") || spec.ends_with(".PNG") {
        // Prevent path traversal outside the extension directory.
        let rel = Path::new(spec);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return ("puzzle".into(), Vec::new());
        }
        let full = ext_dir.join(rel);
        if let Ok(bytes) = fs::read(&full)
            && bytes.len() <= MAX_ICON_PNG_BYTES
            && bytes.starts_with(PNG_MAGIC)
        {
            return ("custom".into(), bytes);
        }
        return ("puzzle".into(), Vec::new());
    }
    (spec.to_ascii_lowercase(), Vec::new())
}

fn load_enabled_set(path: &Path) -> BTreeSet<String> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

fn save_enabled_set(path: &Path, set: &BTreeSet<String>) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let list: Vec<&String> = set.iter().collect();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = fs::write(path, json);
    }
}

fn discover_manifests(dir: &Path, system: &SystemHandle) -> Vec<(PathBuf, ExtensionManifest)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("manifest.json");
        if !manifest_path.is_file() {
            continue;
        }
        let raw = match fs::read_to_string(&manifest_path) {
            Ok(s) => s,
            Err(err) => {
                system.push_log(format!(
                    "extensions: failed reading {}: {err}",
                    manifest_path.display()
                ));
                continue;
            }
        };
        let manifest: ExtensionManifest = match serde_json::from_str(&raw) {
            Ok(m) => m,
            Err(err) => {
                system.push_log(format!(
                    "extensions: invalid JSON in {}: {err}",
                    manifest_path.display()
                ));
                continue;
            }
        };
        if let Err(err) = validate_manifest(&manifest) {
            system.push_log(format!(
                "extensions: rejected {}: {err}",
                manifest_path.display()
            ));
            continue;
        }
        found.push((path, manifest));
    }
    found.sort_by(|a, b| a.1.id.cmp(&b.1.id));
    found
}

async fn run_extensions_actor(
    peers: PeersHandle,
    system: SystemHandle,
    extensions_dir: PathBuf,
    enabled_store_path: PathBuf,
    state_tx: watch::Sender<ExtensionsState>,
    mut cmd_rx: mpsc::UnboundedReceiver<HostCmd>,
) {
    let mut enabled_ids = load_enabled_set(&enabled_store_path);
    let pinned_store_path = enabled_store_path.with_file_name("pinned_extensions.json");
    let mut pinned_ids = load_enabled_set(&pinned_store_path);
    let mut managed: BTreeMap<String, ManagedExtension> = BTreeMap::new();
    let (child_tx, mut child_rx) = mpsc::channel::<ChildMsg>(256);

    // Active `org.anchor.ui@1` capability sessions by peer.
    let mut ui_sessions: HashMap<PeerId, u64> = HashMap::new();
    let mut peer_events = peers.subscribe();

    // Initial discovery (auto-starts only previously user-enabled extensions).
    rescan_extensions(
        &extensions_dir,
        &enabled_ids,
        &pinned_ids,
        &mut managed,
        &child_tx,
        &system,
    );
    publish_state(&extensions_dir, &managed, &state_tx);

    let mut rescan_ticker = tokio::time::interval(Duration::from_secs(5));
    rescan_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    rescan_ticker.tick().await;

    loop {
        tokio::select! {
            _ = rescan_ticker.tick() => {
                let prev_ids: Vec<(String, String)> = managed
                    .values()
                    .map(|m| (m.record.id.clone(), m.record.name.clone()))
                    .collect();
                rescan_extensions(&extensions_dir, &enabled_ids, &pinned_ids, &mut managed, &child_tx, &system);
                let new_ids: Vec<(String, String)> = managed
                    .values()
                    .map(|m| (m.record.id.clone(), m.record.name.clone()))
                    .collect();
                if new_ids != prev_ids {
                    publish_state(&extensions_dir, &managed, &state_tx);
                    broadcast_catalog(&peers, &ui_sessions, &managed).await;
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    HostCmd::Rescan => {
                        rescan_extensions(&extensions_dir, &enabled_ids, &pinned_ids, &mut managed, &child_tx, &system);
                        publish_state(&extensions_dir, &managed, &state_tx);
                        broadcast_catalog(&peers, &ui_sessions, &managed).await;
                    }
                    HostCmd::SetPinned { id, pinned } => {
                        if pinned {
                            pinned_ids.insert(id.clone());
                        } else {
                            pinned_ids.remove(&id);
                        }
                        save_enabled_set(&pinned_store_path, &pinned_ids);
                        if let Some(ext) = managed.get_mut(&id) {
                            ext.record.pinned = pinned;
                            publish_state(&extensions_dir, &managed, &state_tx);
                        }
                    }
                    HostCmd::SetEnabled { id, enabled } => {
                        if enabled {
                            enabled_ids.insert(id.clone());
                        } else {
                            enabled_ids.remove(&id);
                        }
                        save_enabled_set(&enabled_store_path, &enabled_ids);
                        if let Some(ext) = managed.get_mut(&id) {
                            ext.record.enabled = enabled;
                            if enabled {
                                ext.crash_times.clear();
                                ext.record.error.clear();
                                spawn_child(ext, &child_tx, &system);
                            } else {
                                stop_child(ext);
                                ext.record.status = ExtensionStatus::Stopped;
                                ext.record.error.clear();
                                ext.record.ui_tree = None;
                            }
                            publish_state(&extensions_dir, &managed, &state_tx);
                            broadcast_catalog(&peers, &ui_sessions, &managed).await;
                        }
                    }
                    HostCmd::Restart { id } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.record.enabled
                        {
                            ext.crash_times.clear();
                            ext.record.error.clear();
                            stop_child(ext);
                            spawn_child(ext, &child_tx, &system);
                            let rec = ext.record.clone();
                            publish_state(&extensions_dir, &managed, &state_tx);
                            broadcast_tree_update(&peers, &ui_sessions, &rec, None, UiHaptic::None).await;
                        }
                    }
                    HostCmd::SendEvent(event) => {
                        if let Some(ext) = managed.get(&event.extension_id)
                            && let Some(tx) = ext.stdin_tx.as_ref()
                        {
                            let line = format_event_json(&event);
                            let _ = tx.try_send(line);
                        }
                    }
                }
            }
            Some(msg) = child_rx.recv() => {
                match msg {
                    ChildMsg::UiTree { id, run_id, mut tree } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.run_id == run_id
                        {
                            if let Err(err) = validate_ui_tree(&tree) {
                                push_stderr(&mut ext.record.stderr_tail, format!("[anchor] rejected UiTree: {err}"));
                                system.push_log(format!("extension '{id}': rejected UiTree: {err}"));
                                publish_state(&extensions_dir, &managed, &state_tx);
                                continue;
                            }
                            ext.tree_rev = ext.tree_rev.saturating_add(1);
                            if tree.revision == 0 {
                                tree.revision = ext.tree_rev;
                            }
                            ext.record.status = ExtensionStatus::Running;
                            ext.record.error.clear();
                            ext.record.last_toast = None;
                            ext.record.ui_tree = Some(tree);
                            let rec = ext.record.clone();
                            publish_state(&extensions_dir, &managed, &state_tx);
                            broadcast_tree_update(&peers, &ui_sessions, &rec, None, UiHaptic::None).await;
                        }
                    }
                    ChildMsg::Toast { id, run_id, toast } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.run_id == run_id
                        {
                            ext.record.last_toast = Some(toast.clone());
                            let rec = ext.record.clone();
                            publish_state(&extensions_dir, &managed, &state_tx);
                            broadcast_tree_update(&peers, &ui_sessions, &rec, Some(toast), UiHaptic::None).await;
                        }
                    }
                    ChildMsg::Haptic { id, run_id, haptic } => {
                        if let Some(ext) = managed.get(&id)
                            && ext.run_id == run_id
                        {
                            broadcast_tree_update(&peers, &ui_sessions, &ext.record, None, haptic).await;
                        }
                    }
                    ChildMsg::StderrLine { id, run_id, line } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.run_id == run_id
                        {
                            push_stderr(&mut ext.record.stderr_tail, line);
                            publish_state(&extensions_dir, &managed, &state_tx);
                        }
                    }
                    ChildMsg::ProtocolError { id, run_id, message } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.run_id == run_id
                        {
                            if ext.record.ui_tree.is_none() {
                                ext.record.error = format!(
                                    "It's running, but Anchor can't read what it sends ({message})"
                                );
                            }
                            push_stderr(&mut ext.record.stderr_tail, format!("[anchor] {message}"));
                            publish_state(&extensions_dir, &managed, &state_tx);
                        }
                    }
                    ChildMsg::Exited { id, run_id, status } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.run_id == run_id
                        {
                            ext.stdin_tx = None;
                            ext.stop_tx = None;
                            if !ext.record.enabled {
                                ext.record.status = ExtensionStatus::Stopped;
                                publish_state(&extensions_dir, &managed, &state_tx);
                                continue;
                            }
                            let now = Instant::now();
                            while ext
                                .crash_times
                                .front()
                                .is_some_and(|t| now.duration_since(*t) > CRASH_WINDOW)
                            {
                                ext.crash_times.pop_front();
                            }
                            ext.crash_times.push_back(now);
                            let last_err = ext
                                .record
                                .stderr_tail
                                .last()
                                .cloned()
                                .unwrap_or_default();
                            ext.record.error = if last_err.is_empty() {
                                format!("process exited ({status})")
                            } else {
                                format!("process exited ({status}): {last_err}")
                            };
                            if ext.crash_times.len() >= MAX_CRASHES_IN_WINDOW {
                                ext.record.status = ExtensionStatus::CrashLoop;
                                system.push_log(format!(
                                    "extension '{id}' crashed {} times in {}s; auto-restart paused",
                                    ext.crash_times.len(),
                                    CRASH_WINDOW.as_secs()
                                ));
                            } else {
                                ext.record.status = ExtensionStatus::Error;
                                let idx = (ext.crash_times.len() - 1).min(BACKOFF_SECS.len() - 1);
                                let delay = Duration::from_secs(BACKOFF_SECS[idx]);
                                system.push_log(format!(
                                    "extension '{id}' exited ({status}); restarting in {}s",
                                    delay.as_secs()
                                ));
                                let retry_tx = child_tx.clone();
                                let retry_id = id.clone();
                                let retry_run = run_id;
                                tokio::spawn(async move {
                                    tokio::time::sleep(delay).await;
                                    let _ = retry_tx
                                        .send(ChildMsg::RetryTimer {
                                            id: retry_id,
                                            run_id: retry_run,
                                        })
                                        .await;
                                });
                            }
                            let rec = ext.record.clone();
                            publish_state(&extensions_dir, &managed, &state_tx);
                            broadcast_tree_update(&peers, &ui_sessions, &rec, None, UiHaptic::None).await;
                        }
                    }
                    ChildMsg::RetryTimer { id, run_id } => {
                        if let Some(ext) = managed.get_mut(&id)
                            && ext.run_id == run_id
                            && ext.record.enabled
                            && ext.record.status == ExtensionStatus::Error
                        {
                            spawn_child(ext, &child_tx, &system);
                            let rec = ext.record.clone();
                            publish_state(&extensions_dir, &managed, &state_tx);
                            broadcast_tree_update(&peers, &ui_sessions, &rec, None, UiHaptic::None).await;
                        }
                    }
                }
            }
            ev = peer_events.recv() => {
                match ev {
                    Ok(PeerEvent::Disconnected { peer, .. }) => {
                        ui_sessions.remove(&peer);
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event: SessionEvent::CapabilityOpenRequested {
                            request_id,
                            capability_session_id,
                            endpoint_id,
                            capability_name,
                            capability_major,
                        },
                    }) if capability_name == ui::CAPABILITY_NAME
                        && capability_major == ui::CAPABILITY_MAJOR =>
                    {
                        if let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                            && cur_gen == generation
                        {
                            if session
                                .accept_capability_open(
                                    request_id,
                                    capability_session_id,
                                    &endpoint_id,
                                    &capability_name,
                                    capability_major,
                                )
                                .await
                                .is_ok()
                            {
                                ui_sessions.insert(peer, capability_session_id);
                                send_catalog_and_trees(&session, capability_session_id, &managed)
                                    .await;
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event: SessionEvent::CapabilityRecord {
                            capability_session_id,
                            type_url,
                            payload,
                        },
                        ..
                    }) if ui_sessions.get(&peer) == Some(&capability_session_id) => {
                        if type_url == ui::EVENT_TYPE_URL {
                            if let Ok(event) = ui::decode_event(&payload)
                                && let Some(ext) = managed.get(&event.extension_id)
                                && let Some(tx) = ext.stdin_tx.as_ref()
                            {
                                let _ = tx.try_send(format_event_json(&event));
                            }
                        } else if type_url == ui::CONTROL_TYPE_URL
                            && let Ok(ctrl) = ui::decode_control(&payload)
                        {
                            match ExtensionControlAction::try_from(ctrl.action) {
                                Ok(ExtensionControlAction::ExtensionControlRefresh) => {
                                    if let Ok(Some((_, session))) =
                                        peers.session_for(peer, LinkPreference::Fastest).await
                                    {
                                        send_catalog_and_trees(
                                            &session,
                                            capability_session_id,
                                            &managed,
                                        )
                                        .await;
                                    }
                                }
                                Ok(ExtensionControlAction::ExtensionControlRestart) => {
                                    if let Some(ext) = managed.get_mut(&ctrl.extension_id)
                                        && ext.record.enabled
                                    {
                                        ext.crash_times.clear();
                                        ext.record.error.clear();
                                        stop_child(ext);
                                        spawn_child(ext, &child_tx, &system);
                                        let rec = ext.record.clone();
                                        publish_state(&extensions_dir, &managed, &state_tx);
                                        broadcast_tree_update(&peers, &ui_sessions, &rec, None, UiHaptic::None).await;
                                    }
                                }
                                Err(_) => {}
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        }
    }
}

fn rescan_extensions(
    dir: &Path,
    enabled_ids: &BTreeSet<String>,
    pinned_ids: &BTreeSet<String>,
    managed: &mut BTreeMap<String, ManagedExtension>,
    child_tx: &mpsc::Sender<ChildMsg>,
    system: &SystemHandle,
) {
    let discovered = discover_manifests(dir, system);
    let mut seen = BTreeSet::new();
    for (ext_dir, manifest) in discovered {
        seen.insert(manifest.id.clone());
        let (icon_name, icon_png) = load_icon(&ext_dir, manifest.icon.as_deref());
        let enabled = enabled_ids.contains(&manifest.id);
        let pinned = pinned_ids.contains(&manifest.id);
        if let Some(existing) = managed.get_mut(&manifest.id) {
            existing.manifest = manifest.clone();
            existing.dir = ext_dir.clone();
            existing.record.name = manifest.name;
            existing.record.description = manifest.description;
            existing.record.icon_name = icon_name;
            existing.record.icon_png = icon_png;
            existing.record.pinned = pinned;
            existing.record.installed_version = installed_version(&ext_dir);
            existing.record.removable = is_removable(&ext_dir);
            existing.record.dir = ext_dir;
            continue;
        }
        let mut ext = ManagedExtension {
            record: ExtensionRecord {
                id: manifest.id.clone(),
                name: manifest.name.clone(),
                description: manifest.description.clone(),
                icon_name,
                icon_png,
                enabled,
                pinned,
                status: ExtensionStatus::Stopped,
                error: String::new(),
                stderr_tail: Vec::new(),
                ui_tree: None,
                last_toast: None,
                installed_version: installed_version(&ext_dir),
                removable: is_removable(&ext_dir),
                dir: ext_dir.clone(),
            },
            manifest,
            dir: ext_dir,
            run_id: 0,
            stdin_tx: None,
            stop_tx: None,
            crash_times: VecDeque::new(),
            tree_rev: 0,
        };
        if enabled {
            spawn_child(&mut ext, child_tx, system);
        }
        managed.insert(ext.record.id.clone(), ext);
    }
    let removed: Vec<String> = managed
        .keys()
        .filter(|id| !seen.contains(*id))
        .cloned()
        .collect();
    for id in removed {
        if let Some(mut ext) = managed.remove(&id) {
            stop_child(&mut ext);
        }
    }
}

/// Read a single newline-delimited line without buffering past `max_bytes`.
/// Returns `Ok(None)` on EOF, `Ok(Some(Ok(line)))` for a valid line, or
/// `Ok(Some(Err(())))` if the line exceeded `max_bytes` (the remainder of the
/// oversized line is drained safely).
async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<Result<String, ()>>> {
    let mut out = Vec::new();
    let mut exceeded = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            if out.is_empty() && !exceeded {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if !exceeded {
                if out.len() + pos > max_bytes {
                    exceeded = true;
                } else {
                    out.extend_from_slice(&buf[..pos]);
                }
            }
            reader.consume(pos + 1);
            break;
        }
        let len = buf.len();
        if !exceeded {
            if out.len() + len > max_bytes {
                exceeded = true;
                out.clear();
            } else {
                out.extend_from_slice(buf);
            }
        }
        reader.consume(len);
    }
    if exceeded {
        Ok(Some(Err(())))
    } else {
        Ok(Some(Ok(String::from_utf8_lossy(&out).into_owned())))
    }
}

fn stop_child(ext: &mut ManagedExtension) {
    ext.run_id = ext.run_id.wrapping_add(1);
    ext.stdin_tx = None;
    if let Some(stop) = ext.stop_tx.take() {
        let _ = stop.send(());
    }
}

fn spawn_child(
    ext: &mut ManagedExtension,
    child_tx: &mpsc::Sender<ChildMsg>,
    system: &SystemHandle,
) {
    ext.run_id = ext.run_id.wrapping_add(1);
    let run_id = ext.run_id;
    let id = ext.record.id.clone();

    let raw_prog = &ext.manifest.exec[0];
    let program = if raw_prog.contains('/') && !Path::new(raw_prog).is_absolute() {
        ext.dir.join(raw_prog)
    } else {
        PathBuf::from(raw_prog)
    };

    let mut cmd = Command::new(&program);
    cmd.args(&ext.manifest.exec[1..])
        .current_dir(&ext.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            ext.record.status = ExtensionStatus::Error;
            let reason = match err.kind() {
                std::io::ErrorKind::NotFound => "it's missing or not installed".into(),
                std::io::ErrorKind::PermissionDenied => "it isn't executable".into(),
                _ => err.to_string(),
            };
            ext.record.error = format!("Can't start {raw_prog}: {reason}");
            system.push_log(format!(
                "extension '{id}': failed to start {}: {err}",
                program.display()
            ));
            return;
        }
    };

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(64);
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    ext.stdin_tx = Some(stdin_tx.clone());
    ext.stop_tx = Some(stop_tx);
    ext.record.status = ExtensionStatus::Running;
    ext.record.error.clear();

    let init_line = serde_json::json!({
        "type": "init",
        "extension_id": id,
    })
    .to_string();
    let _ = stdin_tx.try_send(init_line);

    // Private stdin writer task.
    if let Some(mut stdin) = stdin {
        tokio::spawn(async move {
            while let Some(mut line) = stdin_rx.recv().await {
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
        });
    }

    // Private stdout NDJSON reader task (bounded framing, bounded queue).
    if let Some(stdout) = stdout {
        let tx = child_tx.clone();
        let ext_id = id.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(line_res)) = read_bounded_line(&mut reader, MAX_LINE_BYTES).await {
                let line = match line_res {
                    Ok(s) => s,
                    Err(()) => {
                        let _ = tx.try_send(ChildMsg::ProtocolError {
                            id: ext_id.clone(),
                            run_id,
                            message: format!("stdout line exceeded {MAX_LINE_BYTES} bytes"),
                        });
                        continue;
                    }
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match parse_extension_stdout(trimmed) {
                    Ok(ParsedStdout::Ui(tree)) => {
                        let _ = tx.try_send(ChildMsg::UiTree {
                            id: ext_id.clone(),
                            run_id,
                            tree,
                        });
                    }
                    Ok(ParsedStdout::Toast(toast)) => {
                        let _ = tx.try_send(ChildMsg::Toast {
                            id: ext_id.clone(),
                            run_id,
                            toast,
                        });
                    }
                    Ok(ParsedStdout::Haptic(haptic)) => {
                        let _ = tx.try_send(ChildMsg::Haptic {
                            id: ext_id.clone(),
                            run_id,
                            haptic,
                        });
                    }
                    Ok(ParsedStdout::Ignore) => {}
                    Err(err) => {
                        let _ = tx.try_send(ChildMsg::ProtocolError {
                            id: ext_id.clone(),
                            run_id,
                            message: err,
                        });
                    }
                }
            }
        });
    }

    // Stderr capture task (bounded framing, bounded queue).
    if let Some(stderr) = stderr {
        let tx = child_tx.clone();
        let ext_id = id.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            while let Ok(Some(line_res)) = read_bounded_line(&mut reader, 8192).await {
                if let Ok(raw) = line_res {
                    let line = raw.trim_end().to_string();
                    if !line.is_empty() {
                        let _ = tx.try_send(ChildMsg::StderrLine {
                            id: ext_id.clone(),
                            run_id,
                            line,
                        });
                    }
                }
            }
        });
    }

    // Process supervisor task.
    let tx = child_tx.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = &mut stop_rx => {
                let _ = child.kill().await;
            }
            res = child.wait() => {
                let status = match res {
                    Ok(s) => s.to_string(),
                    Err(e) => format!("wait error: {e}"),
                };
                let _ = tx.send(ChildMsg::Exited { id, run_id, status }).await;
            }
        }
    });
}

fn push_stderr(tail: &mut Vec<String>, line: String) {
    if tail.len() >= MAX_STDERR_LINES {
        tail.remove(0);
    }
    tail.push(line);
}

fn publish_state(
    extensions_dir: &Path,
    managed: &BTreeMap<String, ManagedExtension>,
    state_tx: &watch::Sender<ExtensionsState>,
) {
    let prev_rev = state_tx.borrow().revision;
    let extensions = managed.values().map(|m| m.record.clone()).collect();
    state_tx.send_replace(ExtensionsState {
        extensions_dir: extensions_dir.to_path_buf(),
        extensions,
        revision: prev_rev.saturating_add(1),
    });
}

fn build_catalog_metadata(managed: &BTreeMap<String, ManagedExtension>) -> ExtensionCatalog {
    ExtensionCatalog {
        extensions: managed
            .values()
            .filter(|m| m.record.enabled)
            .map(|m| {
                let mut desc = m.record.to_descriptor();
                // Send UiTrees individually via UiTreeUpdate so the aggregate
                // ExtensionCatalog record stays well below the 1 MiB SDK cap.
                desc.ui_tree = None;
                desc
            })
            .collect(),
    }
}

async fn send_catalog_and_trees(
    session: &anchor_sdk::Session,
    cap_id: u64,
    managed: &BTreeMap<String, ManagedExtension>,
) {
    let payload = ui::encode_catalog(&build_catalog_metadata(managed));
    let _ = session
        .send_record(cap_id, ui::CATALOG_TYPE_URL, payload)
        .await;
    for ext in managed.values().filter(|m| m.record.enabled) {
        if ext.record.ui_tree.is_some() {
            let update = UiTreeUpdate {
                extension_id: ext.record.id.clone(),
                status: ext.record.status as i32,
                error: ext.record.error.clone(),
                ui_tree: ext.record.ui_tree.clone(),
                toast: None,
                haptic: UiHaptic::None as i32,
            };
            let _ = session
                .send_record(cap_id, ui::TREE_UPDATE_TYPE_URL, ui::encode_tree_update(&update))
                .await;
        }
    }
}

async fn broadcast_catalog(
    peers: &PeersHandle,
    ui_sessions: &HashMap<PeerId, u64>,
    managed: &BTreeMap<String, ManagedExtension>,
) {
    if ui_sessions.is_empty() {
        return;
    }
    for (&peer, &cap_id) in ui_sessions {
        if let Ok(Some((_, session))) = peers.session_for(peer, LinkPreference::Fastest).await {
            send_catalog_and_trees(&session, cap_id, managed).await;
        }
    }
}

async fn broadcast_tree_update(
    peers: &PeersHandle,
    ui_sessions: &HashMap<PeerId, u64>,
    record: &ExtensionRecord,
    toast: Option<UiToast>,
    haptic: UiHaptic,
) {
    if ui_sessions.is_empty() || !record.enabled {
        return;
    }
    let update = UiTreeUpdate {
        extension_id: record.id.clone(),
        status: record.status as i32,
        error: record.error.clone(),
        ui_tree: record.ui_tree.clone(),
        toast,
        haptic: haptic as i32,
    };
    let payload = ui::encode_tree_update(&update);
    for (&peer, &cap_id) in ui_sessions {
        if let Ok(Some((_, session))) = peers.session_for(peer, LinkPreference::Fastest).await {
            let _ = session
                .send_record(cap_id, ui::TREE_UPDATE_TYPE_URL, payload.clone())
                .await;
        }
    }
}

fn format_event_json(event: &UiEvent) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("type".into(), serde_json::Value::String("event".into()));
    obj.insert(
        "action_id".into(),
        serde_json::Value::String(event.action_id.clone()),
    );
    match event.payload.as_ref() {
        Some(UiEventPayload::Click(v)) => {
            obj.insert("click".into(), serde_json::Value::Bool(*v));
        }
        Some(UiEventPayload::ToggleValue(v)) => {
            obj.insert("toggle".into(), serde_json::Value::Bool(*v));
        }
        Some(UiEventPayload::SliderValue(v)) => {
            if let Some(n) = serde_json::Number::from_f64(*v as f64) {
                obj.insert("slider".into(), serde_json::Value::Number(n));
            }
        }
        Some(UiEventPayload::SelectValue(v)) => {
            obj.insert("select".into(), serde_json::Value::String(v.clone()));
        }
        Some(UiEventPayload::TextValue(v)) => {
            obj.insert("text".into(), serde_json::Value::String(v.clone()));
        }
        None => {}
    }
    serde_json::Value::Object(obj).to_string()
}

// ── Ergonomic NDJSON -> Protobuf UiTree parser ──────────────────────────────

enum ParsedStdout {
    Ui(UiTree),
    Toast(UiToast),
    Haptic(UiHaptic),
    Ignore,
}

fn parse_extension_stdout(line: &str) -> Result<ParsedStdout, String> {
    let val: serde_json::Value =
        serde_json::from_str(line).map_err(|e| format!("invalid JSON: {e}"))?;
    let ty = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match ty {
        "ui" => {
            let revision = val.get("revision").and_then(|v| v.as_u64()).unwrap_or(0);
            let root_val = val
                .get("tree")
                .or_else(|| val.get("root"))
                .ok_or_else(|| "ui message missing 'tree' field".to_string())?;
            let root = parse_ui_node(root_val)?;
            Ok(ParsedStdout::Ui(UiTree {
                revision,
                root: Some(root),
            }))
        }
        "toast" => {
            let message = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let tone = parse_tone(val.get("tone").and_then(|v| v.as_str())) as i32;
            Ok(ParsedStdout::Toast(UiToast { tone, message }))
        }
        "haptic" => Ok(ParsedStdout::Haptic(parse_haptic(val.get("effect").and_then(|v| v.as_str())))),
        "pong" | "log" => Ok(ParsedStdout::Ignore),
        other => Err(format!("unknown extension message type '{other}'")),
    }
}

fn parse_tone(s: Option<&str>) -> UiTone {
    match s.unwrap_or("default").to_ascii_lowercase().as_str() {
        "primary" | "accent" => UiTone::Primary,
        "success" | "ok" | "green" => UiTone::Success,
        "warning" | "warn" | "yellow" => UiTone::Warning,
        "danger" | "error" | "red" => UiTone::Danger,
        "muted" | "secondary" => UiTone::Muted,
        _ => UiTone::Default,
    }
}

fn parse_emphasis(s: Option<&str>) -> UiEmphasis {
    match s.unwrap_or("body").to_ascii_lowercase().as_str() {
        "title" => UiEmphasis::Title,
        "subtitle" => UiEmphasis::Subtitle,
        "caption" => UiEmphasis::Caption,
        "mono" | "code" => UiEmphasis::Mono,
        _ => UiEmphasis::Body,
    }
}

fn parse_size(s: Option<&str>) -> UiSize {
    match s.unwrap_or("default").to_ascii_lowercase().as_str() {
        "large" => UiSize::Large,
        "extra_large" => UiSize::ExtraLarge,
        _ => UiSize::Default,
    }
}

fn parse_haptic(s: Option<&str>) -> UiHaptic {
    match s.unwrap_or("none").to_ascii_lowercase().as_str() {
        "tick" => UiHaptic::Tick,
        "click" => UiHaptic::Click,
        "heavy" => UiHaptic::Heavy,
        "double" => UiHaptic::Double,
        _ => UiHaptic::None,
    }
}

fn parse_children(v: &serde_json::Value) -> Result<Vec<UiNode>, String> {
    let Some(arr) = v.get("children").and_then(|c| c.as_array()) else {
        return Ok(Vec::new());
    };
    arr.iter().map(parse_ui_node).collect()
}

fn parse_ui_node(v: &serde_json::Value) -> Result<UiNode, String> {
    let ty = v
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "UiNode missing 'type'".to_string())?;
    let s = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let b = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    let f = |k: &str, d: f32| v.get(k).and_then(|x| x.as_f64()).map(|n| n as f32).unwrap_or(d);
    let u = |k: &str, d: u32| v.get(k).and_then(|x| x.as_u64()).map(|n| n as u32).unwrap_or(d);
    let tone = parse_tone(v.get("tone").and_then(|x| x.as_str())) as i32;

    let kind = match ty.to_ascii_lowercase().as_str() {
        "vstack" | "column" => UiNodeKind::Vstack(UiVStack {
            gap: u("gap", 10),
            children: parse_children(v)?,
        }),
        "hstack" | "row" => UiNodeKind::Hstack(UiHStack {
            gap: u("gap", 8),
            children: parse_children(v)?,
        }),
        "grid" => UiNodeKind::Grid(UiGrid {
            columns: u("columns", 0),
            gap: u("gap", 8),
            children: parse_children(v)?,
        }),
        "card" => UiNodeKind::Card(UiCard {
            title: s("title"),
            subtitle: s("subtitle"),
            children: parse_children(v)?,
        }),
        "text" => UiNodeKind::Text(UiText {
            text: s("text"),
            emphasis: parse_emphasis(v.get("emphasis").and_then(|x| x.as_str())) as i32,
            tone,
        }),
        "badge" => UiNodeKind::Badge(UiBadge { text: s("text"), tone }),
        "progress" => UiNodeKind::Progress(UiProgress {
            label: s("label"),
            value: f("value", 0.0).clamp(0.0, 1.0),
            tone,
        }),
        "metric" => UiNodeKind::Metric(UiMetric {
            label: s("label"),
            value: s("value"),
            unit: s("unit"),
            tone,
            size: parse_size(v.get("size").and_then(|x| x.as_str())) as i32,
        }),
        "divider" => UiNodeKind::Divider(UiDivider {}),
        "button" => UiNodeKind::Button(UiButton {
            id: s("id"),
            label: s("label"),
            icon_name: s("icon"),
            tone,
            disabled: b("disabled"),
            size: parse_size(v.get("size").and_then(|x| x.as_str())) as i32,
            haptic: parse_haptic(v.get("haptic").and_then(|x| x.as_str())) as i32,
        }),
        "toggle" | "switch" => UiNodeKind::Toggle(UiToggle {
            id: s("id"),
            label: s("label"),
            checked: v
                .get("checked")
                .or_else(|| v.get("value"))
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            disabled: b("disabled"),
        }),
        "slider" => UiNodeKind::Slider(UiSlider {
            id: s("id"),
            label: s("label"),
            min: f("min", 0.0),
            max: f("max", 100.0),
            step: f("step", 1.0),
            value: f("value", 0.0),
            unit: s("unit"),
            disabled: b("disabled"),
            optimistic: v.get("optimistic").and_then(|x| x.as_bool()).unwrap_or(true),
        }),
        "select" => {
            let options = v
                .get("options")
                .and_then(|o| o.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            if let Some(str_val) = item.as_str() {
                                Some(UiSelectOption {
                                    value: str_val.to_string(),
                                    label: str_val.to_string(),
                                })
                            } else {
                                Some(UiSelectOption {
                                    value: item.get("value")?.as_str()?.to_string(),
                                    label: item
                                        .get("label")
                                        .and_then(|l| l.as_str())
                                        .unwrap_or_else(|| {
                                            item.get("value").and_then(|v| v.as_str()).unwrap_or("")
                                        })
                                        .to_string(),
                                })
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            UiNodeKind::Select(UiSelect {
                id: s("id"),
                label: s("label"),
                options,
                selected: s("selected"),
                disabled: b("disabled"),
            })
        }
        "text_input" | "input" => UiNodeKind::TextInput(UiTextInput {
            id: s("id"),
            label: s("label"),
            placeholder: s("placeholder"),
            value: s("value"),
            submit_label: {
                let sl = s("submit_label");
                if sl.is_empty() { "Send".into() } else { sl }
            },
            disabled: b("disabled"),
        }),
        other => return Err(format!("unsupported UiNode type '{other}'")),
    };
    Ok(UiNode { kind: Some(kind) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_rejects_reserved_anchor_namespace() {
        let bad_id = ExtensionManifest {
            id: "org.anchor.fake".into(),
            name: "Fake".into(),
            version: Default::default(),
            description: String::new(),
            icon: None,
            exec: vec!["./run.sh".into()],
            capabilities: vec![],
        };
        assert!(validate_manifest(&bad_id).is_err());

        let bad_cap = ExtensionManifest {
            id: "com.example.ok".into(),
            name: "OK".into(),
            version: Default::default(),
            description: String::new(),
            icon: None,
            exec: vec!["./run.sh".into()],
            capabilities: vec!["org.anchor.clipboard".into()],
        };
        assert!(validate_manifest(&bad_cap).is_err());
    }

    #[test]
    fn buttons_and_metrics_take_a_size() {
        let button = |json: &str| {
            let node = parse_ui_node(&serde_json::from_str(json).unwrap()).unwrap();
            let Some(UiNodeKind::Button(button)) = node.kind else { panic!("expected button") };
            button
        };
        let next = button(r#"{"type":"button","id":"next","icon":"next","size":"extra_large"}"#);
        assert_eq!((next.size(), next.icon_name.as_str()), (UiSize::ExtraLarge, "next"));
        assert_eq!(button(r#"{"type":"button","size":"large"}"#).size(), UiSize::Large);
        for plain in [r#"{"type":"button"}"#, r#"{"type":"button","size":"giant"}"#] {
            assert_eq!(button(plain).size(), UiSize::Default);
        }
        let metric = serde_json::json!({"type": "metric", "value": "4:12", "size": "extra_large"});
        let Some(UiNodeKind::Metric(metric)) = parse_ui_node(&metric).unwrap().kind else { panic!("expected metric") };
        assert_eq!(metric.size(), UiSize::ExtraLarge);
    }

    #[test]
    fn nothing_vibrates_unless_the_extension_asks() {
        let button = |json: serde_json::Value| {
            let Some(UiNodeKind::Button(button)) = parse_ui_node(&json).unwrap().kind else { panic!("expected button") };
            button.haptic()
        };
        assert_eq!(button(serde_json::json!({"type": "button"})), UiHaptic::None);
        assert_eq!(button(serde_json::json!({"type": "button", "haptic": "buzz"})), UiHaptic::None);
        assert_eq!(button(serde_json::json!({"type": "button", "haptic": "double"})), UiHaptic::Double);
        let message = parse_extension_stdout(r#"{"type":"haptic","effect":"heavy"}"#);
        assert!(matches!(message, Ok(ParsedStdout::Haptic(UiHaptic::Heavy))));
    }

    #[test]
    fn parses_ergonomic_ndjson_ui_tree() {
        let json = r#"{"type":"ui","tree":{"type":"card","title":"Desk Lamp","children":[{"type":"toggle","id":"power","label":"Power","checked":true},{"type":"slider","id":"brightness","label":"Brightness","min":0,"max":100,"value":75,"unit":"%"}]}}"#;
        match parse_extension_stdout(json).unwrap() {
            ParsedStdout::Ui(tree) => {
                assert!(validate_ui_tree(&tree).is_ok());
                let Some(UiNode {
                    kind: Some(UiNodeKind::Card(card)),
                }) = tree.root
                else {
                    panic!("expected card root");
                };
                assert_eq!(card.title, "Desk Lamp");
                assert_eq!(card.children.len(), 2);
            }
            _ => panic!("expected ui"),
        }
    }
}
