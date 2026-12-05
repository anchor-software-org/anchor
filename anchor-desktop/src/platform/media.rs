//! Desktop Linux MPRIS2 media bridge (`org.anchor.media@1`).
//!
//! Bidirectional bridge using `playerctl` (MPRIS2 D-Bus CLI) with graceful
//! degradation when `playerctl` or any media player is absent:
//! - **Phone -> Desktop**: subscribes to `core.peers.subscribe()` for incoming
//!   `MediaCommand` records (`org.anchor.media@1`) and dispatches them to the
//!   active local MPRIS2 player, logging each action via `core.system.push_log`.
//! - **Desktop -> Phone**: polls local MPRIS2 playback metadata and publishes
//!   `MediaTrack` updates to connected peers via `core.media.publish_state(...)`.
//!
//! Zero `Arc<Mutex<_>>`: uses Tokio tasks and channels only.

use std::{
    io,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anchor_core::{AnchorCore, MediaTrack};
use anchor_sdk::{
    PeerConnectionState, PeerEvent, SessionEvent, media,
    v2::capabilities::media::MediaCommandKind,
};
use tokio::{
    runtime::Handle as TokioHandle,
    sync::{broadcast, mpsc},
};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// ASCII Unit Separator used in `playerctl --format` to avoid collisions with
/// tabs or pipes inside song titles/artists.
const FIELD_SEP: char = '\x1f';
const PLAYERCTL_FORMAT: &str = "{{status}}\x1f{{title}}\x1f{{artist}}\x1f{{album}}";

/// Local MPRIS2 transport action dispatched to `playerctl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalMediaAction {
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
    Stop,
    SeekMs(u64),
}

impl LocalMediaAction {
    /// Human-readable label for structured logs.
    pub fn label(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::PlayPause => "play-pause",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Stop => "stop",
            Self::SeekMs(_) => "seek",
        }
    }

    /// Build the `playerctl` CLI arguments for this action.
    pub fn playerctl_args(self) -> Vec<String> {
        match self {
            Self::Play => vec!["play".into()],
            Self::Pause => vec!["pause".into()],
            Self::PlayPause => vec!["play-pause".into()],
            Self::Next => vec!["next".into()],
            Self::Previous => vec!["previous".into()],
            Self::Stop => vec!["stop".into()],
            Self::SeekMs(ms) => vec!["position".into(), format!("{:.3}", ms as f64 / 1000.0)],
        }
    }
}

/// Map a protobuf `MediaCommand` to a `LocalMediaAction`.
pub fn map_media_command(cmd: &media::MediaCommand) -> Option<LocalMediaAction> {
    match MediaCommandKind::try_from(cmd.kind).ok()? {
        MediaCommandKind::Play => Some(LocalMediaAction::Play),
        MediaCommandKind::Pause => Some(LocalMediaAction::Pause),
        MediaCommandKind::Next => Some(LocalMediaAction::Next),
        MediaCommandKind::Previous => Some(LocalMediaAction::Previous),
        MediaCommandKind::Seek => Some(LocalMediaAction::SeekMs(cmd.position_ms)),
        MediaCommandKind::Unspecified => None,
    }
}

/// Parse `playerctl metadata --format '{{status}}\x1f{{title}}\x1f{{artist}}\x1f{{album}}'`
/// output into a `MediaTrack`. Returns `None` if stopped or no title is present.
pub fn parse_playerctl_metadata(raw: &str) -> Option<MediaTrack> {
    let line = raw.lines().next()?.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        return None;
    }
    let mut parts = line.split(FIELD_SEP);
    let status = parts.next()?.trim();
    let title = parts.next().unwrap_or("").trim();
    let artist = parts.next().unwrap_or("").trim();
    let album = parts.next().unwrap_or("").trim();

    let playing = match status {
        "Playing" => true,
        "Paused" => false,
        _ => return None,
    };

    if title.is_empty() {
        return None;
    }

    Some(MediaTrack {
        title: title.to_string(),
        artist: artist.to_string(),
        album: album.to_string(),
        playing,
        artwork_jpeg: Vec::new(),
    })
}

/// Decide whether the local MPRIS poller should publish a new track snapshot
/// to connected peers.
pub fn should_publish_track(
    current: Option<&MediaTrack>,
    last_published: Option<&MediaTrack>,
    last_sent_at: Option<Instant>,
    now: Instant,
    force_sync: bool,
) -> bool {
    if force_sync {
        return current.is_some();
    }
    if current != last_published {
        return true;
    }
    if let Some(track) = current
        && track.playing
        && last_sent_at.is_none_or(|t| now.saturating_duration_since(t) >= HEARTBEAT_INTERVAL)
    {
        return true;
    }
    false
}

/// Spawn both directions of the Linux MPRIS2 media bridge:
/// 1. Incoming `org.anchor.media@1` `MediaCommand` -> local `playerctl` dispatch.
/// 2. Local MPRIS2 playback metadata poller -> `core.media.publish_state(...)`.
pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    let (sync_tx, sync_rx) = mpsc::channel::<()>(8);

    rt.spawn(run_command_listener(core.clone(), sync_tx));
    rt.spawn(run_local_mpris_poller(core.clone(), sync_rx));
    rt.spawn(run_phone_mpris_server(core, rt.clone()));
}

// ── Incoming MediaCommand listener ──────────────────────────────────────────

async fn run_command_listener(core: AnchorCore, sync_tx: mpsc::Sender<()>) {
    let mut peer_events = core.peers.subscribe();

    loop {
        match peer_events.recv().await {
            Ok(PeerEvent::Connected { .. }) => {
                // Prompt the poller to push the current local track to the newly
                // connected peer immediately.
                let _ = sync_tx.try_send(());
            }
            Ok(PeerEvent::SessionEvent {
                peer,
                event:
                    SessionEvent::CapabilityRecord {
                        type_url, payload, ..
                    },
                ..
            }) if type_url == media::COMMAND_TYPE_URL => {
                let Ok(cmd) = media::decode_command(&payload) else {
                    log::warn!("[media] failed to decode incoming MediaCommand");
                    continue;
                };
                let Some(action) = map_media_command(&cmd) else {
                    log::debug!("[media] ignoring unspecified MediaCommand kind={}", cmd.kind);
                    continue;
                };

                let label = action.label();
                let res = tokio::task::spawn_blocking(move || dispatch_playerctl(action)).await;
                match res {
                    Ok(Ok(())) => {
                        core.system.push_log(format!(
                            "media: executed {label} from peer {:02x}{:02x}…",
                            peer.0[0], peer.0[1]
                        ));
                        // Refresh local state right away so the phone sees the new play/pause state.
                        let _ = sync_tx.try_send(());
                    }
                    Ok(Err(err)) => {
                        core.system.push_log(format!(
                            "media: {label} from peer {:02x}{:02x}… failed ({err})",
                            peer.0[0], peer.0[1]
                        ));
                    }
                    Err(err) => {
                        log::warn!("[media] command worker panicked: {err}");
                    }
                }
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                log::debug!("[media] peer event bus lagged by {skipped} events");
            }
            Err(broadcast::error::RecvError::Closed) => break,
            _ => {}
        }
    }
}

// ── Local MPRIS2 poller ─────────────────────────────────────────────────────

enum QueryResult {
    Track(Option<MediaTrack>),
    PlayerctlMissing,
}

async fn run_local_mpris_poller(core: AnchorCore, mut sync_rx: mpsc::Receiver<()>) {
    let mut last_published: Option<MediaTrack> = None;
    let mut last_sent_at: Option<Instant> = None;
    let mut interval = tokio::time::interval(POLL_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        let force_sync = tokio::select! {
            _ = interval.tick() => false,
            msg = sync_rx.recv() => {
                if msg.is_none() {
                    break;
                }
                true
            }
        };

        let query = tokio::task::spawn_blocking(query_local_media_track).await;
        let current = match query {
            Ok(QueryResult::Track(track)) => track,
            Ok(QueryResult::PlayerctlMissing) => {
                core.system.push_log(
                    "media: playerctl not installed; local MPRIS metadata publishing disabled"
                        .to_string(),
                );
                return;
            }
            Err(_) => continue,
        };

        let now = Instant::now();
        if !should_publish_track(
            current.as_ref(),
            last_published.as_ref(),
            last_sent_at,
            now,
            force_sync,
        ) {
            continue;
        }

        let targets: Vec<_> = core
            .peers
            .peers()
            .into_iter()
            .filter(|p| {
                matches!(p.connection, PeerConnectionState::Connected { .. })
                    && p.has_capability(media::CAPABILITY_NAME, media::CAPABILITY_MAJOR)
            })
            .map(|p| p.id)
            .collect();

        if targets.is_empty() {
            // Update local cache only when no peers are connected so a future
            // connect triggers a fresh publish via `force_sync`.
            continue;
        }

        let wire_track = current.clone().unwrap_or(MediaTrack {
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            playing: false,
            artwork_jpeg: Vec::new(),
        });

        let mut any_sent = false;
        for peer in targets {
            if core.media.publish_state(peer, wire_track.clone()).await.is_ok() {
                any_sent = true;
            }
        }

        if any_sent {
            last_published = current;
            last_sent_at = Some(now);
        }
    }
}

fn dispatch_playerctl(action: LocalMediaAction) -> Result<(), String> {
    let args = action.playerctl_args();
    let output = Command::new("playerctl")
        .arg("--ignore-player=anchor_phone_media")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                "playerctl not installed".to_string()
            } else {
                format!("failed to spawn playerctl: {e}")
            }
        })?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            Err(format!("playerctl exited with {}", output.status))
        } else {
            Err(stderr)
        }
    }
}

fn query_local_media_track() -> QueryResult {
    let output = match Command::new("playerctl")
        .args([
            "--ignore-player=anchor_phone_media",
            "metadata",
            "--format",
            PLAYERCTL_FORMAT,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        Ok(out) => out,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return QueryResult::PlayerctlMissing;
        }
        Err(_) => return QueryResult::Track(None),
    };

    if !output.status.success() {
        return QueryResult::Track(None);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    QueryResult::Track(parse_playerctl_metadata(&stdout))
}

// ── Virtual MPRIS2 D-Bus Player (Phone -> Linux media keys / playerctl / Waybar) ──

struct MprisRoot;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl MprisRoot {
    fn raise(&self) {}
    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> &'static str {
        "Anchor Phone"
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct MprisPlayer {
    core: AnchorCore,
    rt: TokioHandle,
}

impl MprisPlayer {
    fn current_peer_and_track(&self) -> Option<(anchor_sdk::PeerId, MediaTrack)> {
        let state = self.core.media.state();
        state
            .remote_by_peer
            .iter()
            .find(|(_, t)| t.playing)
            .or_else(|| state.remote_by_peer.iter().next())
            .map(|(p, t)| (*p, t.clone()))
    }

    fn dispatch(&self, kind: MediaCommandKind) {
        let Some((peer, _)) = self.current_peer_and_track() else {
            return;
        };
        let media = self.core.media.clone();
        self.rt.spawn(async move {
            let _ = media.send_command(peer, kind).await;
        });
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl MprisPlayer {
    fn next(&self) {
        self.dispatch(MediaCommandKind::Next);
    }
    fn previous(&self) {
        self.dispatch(MediaCommandKind::Previous);
    }
    fn pause(&self) {
        self.dispatch(MediaCommandKind::Pause);
    }
    fn play_pause(&self) {
        let playing = self
            .current_peer_and_track()
            .is_some_and(|(_, t)| t.playing);
        self.dispatch(if playing {
            MediaCommandKind::Pause
        } else {
            MediaCommandKind::Play
        });
    }
    fn stop(&self) {
        self.dispatch(MediaCommandKind::Pause);
    }
    fn play(&self) {
        self.dispatch(MediaCommandKind::Play);
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        match self.current_peer_and_track() {
            Some((_, t)) if t.playing => "Playing".into(),
            Some(_) => "Paused".into(),
            None => "Stopped".into(),
        }
    }

    #[zbus(property)]
    fn metadata(&self) -> std::collections::HashMap<String, zbus::zvariant::OwnedValue> {
        let mut map: std::collections::HashMap<String, zbus::zvariant::OwnedValue> =
            std::collections::HashMap::new();
        if let Ok(path) = zbus::zvariant::ObjectPath::try_from("/org/anchor/phone/track/0") {
            map.insert("mpris:trackid".into(), zbus::zvariant::Value::from(path).try_into().unwrap());
        }
        if let Some((_, t)) = self.current_peer_and_track() {
            if let Ok(v) = zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(t.title)) {
                map.insert("xesam:title".into(), v);
            }
            if !t.artist.is_empty()
                && let Ok(v) =
                    zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(vec![t.artist]))
            {
                map.insert("xesam:artist".into(), v);
            }
            if !t.album.is_empty()
                && let Ok(v) =
                    zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(t.album))
            {
                map.insert("xesam:album".into(), v);
            }
        }
        map
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn position(&self) -> i64 {
        0
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

async fn run_phone_mpris_server(core: AnchorCore, rt: TokioHandle) {
    let conn = match zbus::connection::Builder::session()
        .and_then(|b| b.name("org.mpris.MediaPlayer2.anchor_phone_media"))
        .and_then(|b| b.serve_at("/org/mpris/MediaPlayer2", MprisRoot))
        .and_then(|b| {
            b.serve_at(
                "/org/mpris/MediaPlayer2",
                MprisPlayer {
                    core: core.clone(),
                    rt: rt.clone(),
                },
            )
        }) {
        Ok(builder) => match builder.build().await {
            Ok(c) => {
                core.system.push_log(
                    "MPRIS2 player registered (org.mpris.MediaPlayer2.anchor_phone_media)",
                );
                c
            }
            Err(err) => {
                core.system
                    .push_log(format!("MPRIS2 player unavailable: {err}"));
                return;
            }
        },
        Err(err) => {
            core.system
                .push_log(format!("MPRIS2 player unavailable: {err}"));
            return;
        }
    };

    let mut media_rx = core.media.watch();
    while media_rx.changed().await.is_ok() {
        if let Ok(iface_ref) = conn
            .object_server()
            .interface::<_, MprisPlayer>("/org/mpris/MediaPlayer2")
            .await
        {
            let emitter = iface_ref.signal_emitter();
            let iface = iface_ref.get().await;
            let _ = iface.playback_status_changed(emitter).await;
            let _ = iface.metadata_changed(emitter).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_playerctl_metadata_parses_playing_and_paused_tracks() {
        let playing = format!("Playing{FIELD_SEP}Bohemian Rhapsody{FIELD_SEP}Queen{FIELD_SEP}A Night at the Opera\n");
        assert_eq!(
            parse_playerctl_metadata(&playing),
            Some(MediaTrack {
                title: "Bohemian Rhapsody".into(),
                artist: "Queen".into(),
                album: "A Night at the Opera".into(),
                playing: true,
                artwork_jpeg: Vec::new(),
            })
        );

        let paused = format!("Paused{FIELD_SEP}Track Name{FIELD_SEP}{FIELD_SEP}\n");
        assert_eq!(
            parse_playerctl_metadata(&paused),
            Some(MediaTrack {
                title: "Track Name".into(),
                artist: String::new(),
                album: String::new(),
                playing: false,
                artwork_jpeg: Vec::new(),
            })
        );
    }

    #[test]
    fn parse_playerctl_metadata_ignores_stopped_or_empty_title() {
        let stopped = format!("Stopped{FIELD_SEP}Song{FIELD_SEP}Artist{FIELD_SEP}Album");
        assert_eq!(parse_playerctl_metadata(&stopped), None);

        let empty_title = format!("Playing{FIELD_SEP}   {FIELD_SEP}Artist{FIELD_SEP}Album");
        assert_eq!(parse_playerctl_metadata(&empty_title), None);
        assert_eq!(parse_playerctl_metadata(""), None);
    }

    #[test]
    fn map_media_command_handles_all_proto_kinds() {
        assert_eq!(
            map_media_command(&media::MediaCommand {
                kind: MediaCommandKind::Play as i32,
                position_ms: 0,
            }),
            Some(LocalMediaAction::Play)
        );
        assert_eq!(
            map_media_command(&media::MediaCommand {
                kind: MediaCommandKind::Pause as i32,
                position_ms: 0,
            }),
            Some(LocalMediaAction::Pause)
        );
        assert_eq!(
            map_media_command(&media::MediaCommand {
                kind: MediaCommandKind::Next as i32,
                position_ms: 0,
            }),
            Some(LocalMediaAction::Next)
        );
        assert_eq!(
            map_media_command(&media::MediaCommand {
                kind: MediaCommandKind::Previous as i32,
                position_ms: 0,
            }),
            Some(LocalMediaAction::Previous)
        );
        assert_eq!(
            map_media_command(&media::MediaCommand {
                kind: MediaCommandKind::Seek as i32,
                position_ms: 42_500,
            }),
            Some(LocalMediaAction::SeekMs(42_500))
        );
        assert_eq!(
            map_media_command(&media::MediaCommand {
                kind: MediaCommandKind::Unspecified as i32,
                position_ms: 0,
            }),
            None
        );
    }

    #[test]
    fn local_media_action_builds_expected_playerctl_args() {
        assert_eq!(LocalMediaAction::Play.playerctl_args(), vec!["play"]);
        assert_eq!(LocalMediaAction::Pause.playerctl_args(), vec!["pause"]);
        assert_eq!(
            LocalMediaAction::PlayPause.playerctl_args(),
            vec!["play-pause"]
        );
        assert_eq!(LocalMediaAction::Next.playerctl_args(), vec!["next"]);
        assert_eq!(
            LocalMediaAction::Previous.playerctl_args(),
            vec!["previous"]
        );
        assert_eq!(LocalMediaAction::Stop.playerctl_args(), vec!["stop"]);
        assert_eq!(
            LocalMediaAction::SeekMs(12_345).playerctl_args(),
            vec!["position", "12.345"]
        );
    }

    #[test]
    fn should_publish_track_respects_changes_heartbeat_and_force_sync() {
        let track = MediaTrack {
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            playing: true,
            artwork_jpeg: Vec::new(),
        };
        let now = Instant::now();

        // First track -> publish
        assert!(should_publish_track(Some(&track), None, None, now, false));
        // Unchanged within heartbeat -> skip
        assert!(!should_publish_track(
            Some(&track),
            Some(&track),
            Some(now),
            now + Duration::from_secs(3),
            false
        ));
        // Unchanged past heartbeat while playing -> publish
        assert!(should_publish_track(
            Some(&track),
            Some(&track),
            Some(now),
            now + HEARTBEAT_INTERVAL,
            false
        ));
        // Force sync on peer connect -> publish if track exists, skip if None
        assert!(should_publish_track(
            Some(&track),
            Some(&track),
            Some(now),
            now,
            true
        ));
        assert!(!should_publish_track(None, None, Some(now), now, true));
        // Transition from Some -> None -> publish stop
        assert!(should_publish_track(None, Some(&track), Some(now), now, false));
    }
}
