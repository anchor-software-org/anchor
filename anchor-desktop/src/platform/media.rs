//! Native Linux MPRIS2 media bridge (`org.anchor.media@1`) over session D-Bus (`zbus`).
//!
//! Zero external CLI dependencies (no `playerctl` required):
//! - **Phone -> Desktop**: subscribes to `core.peers.subscribe()` for incoming
//!   `MediaCommand` records (`org.anchor.media@1`) and invokes MPRIS2 methods
//!   directly on active local `org.mpris.MediaPlayer2.*` D-Bus players.
//! - **Desktop -> Phone**: queries local MPRIS2 players over session D-Bus
//!   (excluding Anchor's own phone mirror) and publishes `MediaTrack` updates
//!   to connected peers via `core.media.publish_state(...)`.
//! - **Phone -> Linux media keys / widgets**: exposes an in-process MPRIS2
//!   service (`org.mpris.MediaPlayer2.anchor_phone_media`) via `zbus`.

use std::{
    collections::HashMap,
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
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const POLL_INTERVAL_PLAYING: Duration = Duration::from_secs(1);
const POLL_INTERVAL_IDLE: Duration = Duration::from_secs(3);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const SEEK_DRIFT_THRESHOLD_MS: u64 = 1_500;

const MPRIS_BUS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const MIRROR_BUS_NAME: &str = "org.mpris.MediaPlayer2.anchor_phone_media";
const MPRIS_OBJ_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

/// Local MPRIS2 transport action dispatched directly over session D-Bus.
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

    /// Corresponding `org.mpris.MediaPlayer2.Player` D-Bus method name.
    pub fn mpris_method(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Pause => "Pause",
            Self::PlayPause => "PlayPause",
            Self::Next => "Next",
            Self::Previous => "Previous",
            Self::Stop => "Stop",
            Self::SeekMs(_) => "SetPosition",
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

/// Parse an MPRIS2 `PlaybackStatus` + `Metadata` dictionary into a `MediaTrack`.
/// Returns `None` if stopped or no non-empty title is present.
pub fn parse_mpris_metadata(
    playback_status: &str,
    metadata: &HashMap<String, OwnedValue>,
) -> Option<MediaTrack> {
    parse_mpris_track(playback_status, metadata, 0, None)
}

/// Parse an MPRIS2 `PlaybackStatus`, `Metadata`, and live `Position` (in ms)
/// into a `MediaTrack` anchored at `updated_at`.
pub fn parse_mpris_track(
    playback_status: &str,
    metadata: &HashMap<String, OwnedValue>,
    position_ms: u64,
    updated_at: Option<Instant>,
) -> Option<MediaTrack> {
    let playing = match playback_status {
        "Playing" => true,
        "Paused" => false,
        _ => return None,
    };

    let title = extract_string(metadata.get("xesam:title"))?.trim().to_string();
    if title.is_empty() {
        return None;
    }

    let artist = extract_artists(metadata.get("xesam:artist")).unwrap_or_default();
    let album = extract_string(metadata.get("xesam:album"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let duration_ms = extract_micros_as_ms(metadata.get("mpris:length"));
    let position_ms = if duration_ms > 0 {
        position_ms.min(duration_ms)
    } else {
        position_ms
    };

    Some(MediaTrack {
        title,
        artist,
        album,
        playing,
        position_ms,
        duration_ms,
        updated_at,
        artwork_jpeg: Vec::new(),
    })
}

fn extract_micros_as_ms(val: Option<&OwnedValue>) -> u64 {
    let Some(v) = val else {
        return 0;
    };
    if let Ok(us) = i64::try_from(v) {
        return us.max(0) as u64 / 1_000;
    }
    if let Ok(us) = u64::try_from(v) {
        return us / 1_000;
    }
    if let Ok(us) = i32::try_from(v) {
        return us.max(0) as u64 / 1_000;
    }
    if let Ok(us) = u32::try_from(v) {
        return us as u64 / 1_000;
    }
    0
}

fn extract_string(val: Option<&OwnedValue>) -> Option<String> {
    let v = val?;
    <&str>::try_from(v).ok().map(ToString::to_string)
}

fn extract_artists(val: Option<&OwnedValue>) -> Option<String> {
    let v = val?;
    if let Ok(list) = Vec::<String>::try_from(v.clone()) {
        let joined = list
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        return (!joined.is_empty()).then_some(joined);
    }
    extract_string(Some(v)).map(|s| s.trim().to_string())
}

fn extract_track_id(metadata: &HashMap<String, OwnedValue>) -> Option<String> {
    let v = metadata.get("mpris:trackid")?;
    if let Ok(path) = zbus::zvariant::OwnedObjectPath::try_from(v.clone()) {
        return Some(path.as_str().to_string());
    }
    extract_string(Some(v))
}

/// Decide whether the local MPRIS poller should publish a new track snapshot
/// to connected peers.
///
/// Publishes immediately on track/state/duration changes, on seek/position
/// discontinuities exceeding `SEEK_DRIFT_THRESHOLD_MS` relative to what the
/// remote peer is extrapolating, on `force_sync`, or on `HEARTBEAT_INTERVAL`
/// while playing. Stays quiet during steady-state playback and while paused.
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
    match (current, last_published) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(cur), Some(prev)) => {
            if !cur.metadata_eq(prev) {
                return true;
            }
            let expected_pos = prev.effective_position_ms(now);
            if cur.position_ms.abs_diff(expected_pos) >= SEEK_DRIFT_THRESHOLD_MS {
                return true;
            }
            if cur.playing
                && last_sent_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= HEARTBEAT_INTERVAL)
            {
                return true;
            }
            false
        }
    }
}

/// Choose the local MPRIS2 polling cadence: 1s while a local player is
/// actively playing (to catch seeks/track transitions promptly), and a
/// quieter idle cadence while paused or stopped.
pub fn poll_interval_for(current: Option<&MediaTrack>) -> Duration {
    if current.is_some_and(|t| t.playing) {
        POLL_INTERVAL_PLAYING
    } else {
        POLL_INTERVAL_IDLE
    }
}

/// Spawn all three halves of the native Linux MPRIS2 media bridge:
/// 1. Incoming `org.anchor.media@1` `MediaCommand` -> local MPRIS2 D-Bus dispatch.
/// 2. Local MPRIS2 playback metadata poller -> `core.media.publish_state(...)`.
/// 3. Virtual MPRIS2 D-Bus player mirroring connected phone media to Linux media keys.
pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    let (sync_tx, sync_rx) = mpsc::channel::<()>(8);

    rt.spawn(run_command_listener(core.clone(), sync_tx));
    rt.spawn(run_local_mpris_poller(core.clone(), sync_rx));
    rt.spawn(run_phone_mpris_server(core, rt.clone()));
}

// ── Native zbus MPRIS2 client helpers ───────────────────────────────────────

async fn list_local_mpris_players(conn: &zbus::Connection) -> Result<Vec<String>, String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ListNames",
            &(),
        )
        .await
        .map_err(|e| format!("D-Bus ListNames failed: {e}"))?;
    let names: Vec<String> = reply
        .body()
        .deserialize()
        .map_err(|e| format!("invalid ListNames reply: {e}"))?;
    Ok(names
        .into_iter()
        .filter(|n| n.starts_with(MPRIS_BUS_PREFIX) && n != MIRROR_BUS_NAME)
        .collect())
}

async fn get_player_status(conn: &zbus::Connection, bus_name: &str) -> Option<String> {
    let reply = conn
        .call_method(
            Some(bus_name),
            MPRIS_OBJ_PATH,
            Some(DBUS_PROPS_IFACE),
            "Get",
            &(MPRIS_PLAYER_IFACE, "PlaybackStatus"),
        )
        .await
        .ok()?;
    let val: OwnedValue = reply.body().deserialize().ok()?;
    <&str>::try_from(&val).ok().map(ToString::to_string)
}

async fn get_player_metadata(
    conn: &zbus::Connection,
    bus_name: &str,
) -> Option<HashMap<String, OwnedValue>> {
    let reply = conn
        .call_method(
            Some(bus_name),
            MPRIS_OBJ_PATH,
            Some(DBUS_PROPS_IFACE),
            "Get",
            &(MPRIS_PLAYER_IFACE, "Metadata"),
        )
        .await
        .ok()?;
    let val: OwnedValue = reply.body().deserialize().ok()?;
    HashMap::<String, OwnedValue>::try_from(val).ok()
}

/// Pick the best local non-mirror player (preferring Playing, then Paused, then first).
async fn pick_active_player(conn: &zbus::Connection) -> Result<Option<(String, String)>, String> {
    let players = list_local_mpris_players(conn).await?;
    let mut paused: Option<(String, String)> = None;
    let mut fallback: Option<(String, String)> = None;

    for bus in players {
        let status = get_player_status(conn, &bus).await.unwrap_or_default();
        if status == "Playing" {
            return Ok(Some((bus, status)));
        }
        if status == "Paused" && paused.is_none() {
            paused = Some((bus, status));
        } else if fallback.is_none() {
            fallback = Some((bus, status));
        }
    }
    Ok(paused.or(fallback))
}

async fn get_player_position_ms(conn: &zbus::Connection, bus_name: &str) -> u64 {
    let Ok(reply) = conn
        .call_method(
            Some(bus_name),
            MPRIS_OBJ_PATH,
            Some(DBUS_PROPS_IFACE),
            "Get",
            &(MPRIS_PLAYER_IFACE, "Position"),
        )
        .await
    else {
        return 0;
    };
    let Ok(val) = reply.body().deserialize::<OwnedValue>() else {
        return 0;
    };
    extract_micros_as_ms(Some(&val))
}

async fn query_local_media_track(conn: &zbus::Connection) -> Option<MediaTrack> {
    let (bus, status) = pick_active_player(conn).await.ok()??;
    if status != "Playing" && status != "Paused" {
        return None;
    }
    let metadata = get_player_metadata(conn, &bus).await?;
    let position_ms = get_player_position_ms(conn, &bus).await;
    parse_mpris_track(&status, &metadata, position_ms, Some(Instant::now()))
}

async fn dispatch_mpris_action(
    conn: &zbus::Connection,
    action: LocalMediaAction,
) -> Result<(), String> {
    let Some((bus, _)) = pick_active_player(conn).await? else {
        return Err("no active local MPRIS2 player found".into());
    };
    match action {
        LocalMediaAction::SeekMs(ms) => {
            let metadata = get_player_metadata(conn, &bus)
                .await
                .ok_or_else(|| "player metadata unavailable for seek".to_string())?;
            let track_id = extract_track_id(&metadata)
                .ok_or_else(|| "player did not expose mpris:trackid".to_string())?;
            let obj = ObjectPath::try_from(track_id.as_str())
                .map_err(|e| format!("invalid mpris:trackid: {e}"))?;
            let pos_us = (ms as i64).saturating_mul(1000);
            conn.call_method(
                Some(bus.as_str()),
                MPRIS_OBJ_PATH,
                Some(MPRIS_PLAYER_IFACE),
                "SetPosition",
                &(&obj, pos_us),
            )
            .await
            .map_err(|e| format!("MPRIS SetPosition failed: {e}"))?;
        }
        other => {
            conn.call_method(
                Some(bus.as_str()),
                MPRIS_OBJ_PATH,
                Some(MPRIS_PLAYER_IFACE),
                other.mpris_method(),
                &(),
            )
            .await
            .map_err(|e| format!("MPRIS {} failed: {e}", other.mpris_method()))?;
        }
    }
    Ok(())
}

// ── Incoming MediaCommand listener ──────────────────────────────────────────

async fn run_command_listener(core: AnchorCore, sync_tx: mpsc::Sender<()>) {
    let conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(err) => {
            core.system
                .push_log(format!("media: session D-Bus unavailable ({err})"));
            return;
        }
    };
    let mut peer_events = core.peers.subscribe();

    loop {
        match peer_events.recv().await {
            Ok(PeerEvent::Connected { .. }) => {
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
                match dispatch_mpris_action(&conn, action).await {
                    Ok(()) => {
                        core.system.push_log(format!(
                            "media: executed {label} via MPRIS2 from peer {:02x}{:02x}…",
                            peer.0[0], peer.0[1]
                        ));
                        let _ = sync_tx.try_send(());
                    }
                    Err(err) => {
                        core.system.push_log(format!(
                            "media: {label} from peer {:02x}{:02x}… failed ({err})",
                            peer.0[0], peer.0[1]
                        ));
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

async fn run_local_mpris_poller(core: AnchorCore, mut sync_rx: mpsc::Receiver<()>) {
    let Ok(conn) = zbus::Connection::session().await else {
        return;
    };
    let mut last_published: Option<MediaTrack> = None;
    let mut last_sent_at: Option<Instant> = None;
    let mut next_delay = Duration::ZERO;

    loop {
        let force_sync = tokio::select! {
            _ = tokio::time::sleep(next_delay) => false,
            msg = sync_rx.recv() => {
                if msg.is_none() {
                    break;
                }
                true
            }
        };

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
            next_delay = POLL_INTERVAL_IDLE;
            continue;
        }

        let current = query_local_media_track(&conn).await;
        next_delay = poll_interval_for(current.as_ref());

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

        let wire_track = current.clone().unwrap_or(MediaTrack {
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            playing: false,
            position_ms: 0,
            duration_ms: 0,
            updated_at: None,
            artwork_jpeg: Vec::new(),
        });

        let mut any_sent = false;
        for peer in targets {
            if core.media.publish_state(peer, wire_track.clone()).await.is_ok() {
                any_sent = true;
            }
        }

        if any_sent {
            if current.as_ref().map(|t| (&t.title, t.playing))
                != last_published.as_ref().map(|t| (&t.title, t.playing))
                && let Some(ref track) = current
            {
                core.system.push_log(format!(
                    "media: synced local track '{}' ({}) to peer(s)",
                    track.title,
                    if track.playing { "Playing" } else { "Paused" }
                ));
            }
            last_published = current;
            last_sent_at = Some(now);
        }
    }
}

// ── Virtual MPRIS2 D-Bus Player (Phone -> Linux media keys / GNOME / KDE / Waybar) ──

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
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut map: HashMap<String, OwnedValue> = HashMap::new();
        if let Ok(path) = ObjectPath::try_from("/org/anchor/phone/track/0") {
            map.insert("mpris:trackid".into(), Value::from(path).try_into().unwrap());
        }
        if let Some((_, t)) = self.current_peer_and_track() {
            if let Ok(v) = OwnedValue::try_from(Value::from(t.title)) {
                map.insert("xesam:title".into(), v);
            }
            if !t.artist.is_empty()
                && let Ok(v) = OwnedValue::try_from(Value::from(vec![t.artist]))
            {
                map.insert("xesam:artist".into(), v);
            }
            if !t.album.is_empty()
                && let Ok(v) = OwnedValue::try_from(Value::from(t.album))
            {
                map.insert("xesam:album".into(), v);
            }
            if t.duration_ms > 0
                && let Ok(v) =
                    OwnedValue::try_from(Value::from((t.duration_ms as i64).saturating_mul(1_000)))
            {
                map.insert("mpris:length".into(), v);
            }
        }
        map
    }

    #[zbus(signal)]
    async fn seeked(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        position: i64,
    ) -> zbus::Result<()>;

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
        self.current_peer_and_track().map_or(0, |(_, t)| {
            (t.effective_position_ms(Instant::now()) as i64).saturating_mul(1_000)
        })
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
        .and_then(|b| b.name(MIRROR_BUS_NAME))
        .and_then(|b| b.serve_at(MPRIS_OBJ_PATH, MprisRoot))
        .and_then(|b| {
            b.serve_at(
                MPRIS_OBJ_PATH,
                MprisPlayer {
                    core: core.clone(),
                    rt: rt.clone(),
                },
            )
        }) {
        Ok(builder) => match builder.build().await {
            Ok(c) => {
                core.system.push_log(format!(
                    "MPRIS2 player registered ({MIRROR_BUS_NAME})"
                ));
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
    let mut last_track: Option<MediaTrack> = None;
    while media_rx.changed().await.is_ok() {
        if let Ok(iface_ref) = conn
            .object_server()
            .interface::<_, MprisPlayer>(MPRIS_OBJ_PATH)
            .await
        {
            let emitter = iface_ref.signal_emitter();
            let iface = iface_ref.get().await;
            let current = iface.current_peer_and_track().map(|(_, t)| t);
            let _ = iface.playback_status_changed(emitter).await;
            let _ = iface.metadata_changed(emitter).await;
            if let Some(ref cur) = current {
                let now = Instant::now();
                let pos_jumped = match last_track.as_ref() {
                    None => true,
                    Some(prev) => {
                        !cur.metadata_eq(prev)
                            || cur
                                .position_ms
                                .abs_diff(prev.effective_position_ms(now))
                                >= SEEK_DRIFT_THRESHOLD_MS
                    }
                };
                if pos_jumped {
                    let pos_us = (cur.effective_position_ms(now) as i64).saturating_mul(1_000);
                    let _ = MprisPlayer::seeked(emitter, pos_us).await;
                }
            }
            last_track = current;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_meta(title: &str, artists: &[&str], album: &str) -> HashMap<String, OwnedValue> {
        let mut m = HashMap::new();
        m.insert(
            "xesam:title".into(),
            OwnedValue::try_from(Value::from(title)).unwrap(),
        );
        let artist_vec: Vec<String> = artists.iter().map(|s| s.to_string()).collect();
        m.insert(
            "xesam:artist".into(),
            OwnedValue::try_from(Value::from(artist_vec)).unwrap(),
        );
        m.insert(
            "xesam:album".into(),
            OwnedValue::try_from(Value::from(album)).unwrap(),
        );
        m
    }

    #[test]
    fn parse_mpris_metadata_parses_playing_and_paused_tracks() {
        let mut playing = mk_meta("Bohemian Rhapsody", &["Queen"], "A Night at the Opera");
        playing.insert(
            "mpris:length".into(),
            OwnedValue::try_from(Value::from(354_000_000i64)).unwrap(),
        );
        assert_eq!(
            parse_mpris_metadata("Playing", &playing),
            Some(MediaTrack {
                title: "Bohemian Rhapsody".into(),
                artist: "Queen".into(),
                album: "A Night at the Opera".into(),
                playing: true,
                position_ms: 0,
                duration_ms: 354_000,
                updated_at: None,
                artwork_jpeg: Vec::new(),
            })
        );

        let t0 = Instant::now();
        let mut paused = mk_meta("Track Name", &[], "");
        paused.insert(
            "mpris:length".into(),
            OwnedValue::try_from(Value::from(120_000_000u64)).unwrap(),
        );
        assert_eq!(
            parse_mpris_track("Paused", &paused, 45_000, Some(t0)),
            Some(MediaTrack {
                title: "Track Name".into(),
                artist: String::new(),
                album: String::new(),
                playing: false,
                position_ms: 45_000,
                duration_ms: 120_000,
                updated_at: Some(t0),
                artwork_jpeg: Vec::new(),
            })
        );

        // Position past mpris:length is clamped to duration_ms.
        assert_eq!(
            parse_mpris_track("Playing", &paused, 999_000, Some(t0))
                .unwrap()
                .position_ms,
            120_000
        );
    }

    #[test]
    fn parse_mpris_metadata_ignores_stopped_or_empty_title() {
        let meta = mk_meta("Song", &["Artist"], "Album");
        assert_eq!(parse_mpris_metadata("Stopped", &meta), None);

        let empty_title = mk_meta("   ", &["Artist"], "Album");
        assert_eq!(parse_mpris_metadata("Playing", &empty_title), None);
        assert_eq!(parse_mpris_metadata("Playing", &HashMap::new()), None);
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
    fn local_media_action_maps_to_expected_mpris_methods() {
        assert_eq!(LocalMediaAction::Play.mpris_method(), "Play");
        assert_eq!(LocalMediaAction::Pause.mpris_method(), "Pause");
        assert_eq!(LocalMediaAction::PlayPause.mpris_method(), "PlayPause");
        assert_eq!(LocalMediaAction::Next.mpris_method(), "Next");
        assert_eq!(LocalMediaAction::Previous.mpris_method(), "Previous");
        assert_eq!(LocalMediaAction::Stop.mpris_method(), "Stop");
        assert_eq!(LocalMediaAction::SeekMs(12_345).mpris_method(), "SetPosition");
    }

    #[test]
    fn should_publish_track_respects_changes_seeks_heartbeat_and_force_sync() {
        let t0 = Instant::now();
        let track = MediaTrack {
            title: "Time".into(),
            artist: "Pink Floyd".into(),
            album: "DSOTM".into(),
            playing: true,
            position_ms: 10_000,
            duration_ms: 420_000,
            updated_at: Some(t0),
            artwork_jpeg: Vec::new(),
        };

        // Initial publish.
        assert!(should_publish_track(Some(&track), None, None, t0, false));

        // 5s later with smooth position progression (~15s): stay quiet, no QUIC spam.
        let t5 = t0 + Duration::from_secs(5);
        let smooth_5s = MediaTrack {
            position_ms: 15_050,
            updated_at: Some(t5),
            ..track.clone()
        };
        assert!(!should_publish_track(
            Some(&smooth_5s),
            Some(&track),
            Some(t0),
            t5,
            false
        ));

        // User seeks to 60s at t=5s: drift is ~45s -> publish immediately.
        let seeked = MediaTrack {
            position_ms: 60_000,
            updated_at: Some(t5),
            ..track.clone()
        };
        assert!(should_publish_track(
            Some(&seeked),
            Some(&track),
            Some(t0),
            t5,
            false
        ));

        // Heartbeat elapsed while playing -> publish anchor refresh.
        let t_hb = t0 + HEARTBEAT_INTERVAL;
        let smooth_hb = MediaTrack {
            position_ms: 10_000 + HEARTBEAT_INTERVAL.as_millis() as u64,
            updated_at: Some(t_hb),
            ..track.clone()
        };
        assert!(should_publish_track(
            Some(&smooth_hb),
            Some(&track),
            Some(t0),
            t_hb,
            false
        ));

        // Force sync publishes even inside heartbeat window.
        assert!(should_publish_track(
            Some(&smooth_5s),
            Some(&track),
            Some(t0),
            t0 + Duration::from_secs(1),
            true
        ));
        assert!(!should_publish_track(None, None, None, t0, true));

        // Paused track stays quiet even past HEARTBEAT_INTERVAL, but publishes on seek.
        let paused = MediaTrack {
            playing: false,
            ..track.clone()
        };
        assert!(!should_publish_track(
            Some(&paused),
            Some(&paused),
            Some(t0),
            t0 + Duration::from_secs(60),
            false
        ));
        let paused_seeked = MediaTrack {
            position_ms: 30_000,
            ..paused.clone()
        };
        assert!(should_publish_track(
            Some(&paused_seeked),
            Some(&paused),
            Some(t0),
            t0 + Duration::from_secs(2),
            false
        ));
    }

    #[test]
    fn poll_interval_is_1s_while_playing_and_idle_otherwise() {
        let playing = MediaTrack {
            title: "Song".into(),
            playing: true,
            ..Default::default()
        };
        let paused = MediaTrack {
            title: "Song".into(),
            playing: false,
            ..Default::default()
        };
        assert_eq!(poll_interval_for(Some(&playing)), POLL_INTERVAL_PLAYING);
        assert_eq!(poll_interval_for(Some(&paused)), POLL_INTERVAL_IDLE);
        assert_eq!(poll_interval_for(None), POLL_INTERVAL_IDLE);
    }
}
