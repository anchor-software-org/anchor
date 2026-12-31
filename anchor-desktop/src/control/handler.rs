use std::{collections::HashMap, path::PathBuf};

use anchor_core::{
    AnchorCore, DisplayError, MediaTrack, OperationState, StartOnDeviceError, no_setting,
};
use anchor_sdk::{
    PeerConnectionState, PeerId, PeerSnapshot, TrustState,
    v2::capabilities::media::MediaCommandKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Request, WaitingDevices,
    request::{MediaAction, SettingsAction, StreamAction},
};
use crate::platform::AppCommand;
#[cfg(feature = "window")]
use super::request::ThemeAction;
#[cfg(feature = "window")]
use crate::ui::theme::{self, MAX_THEME_JSON_BYTES, ThemeConfig, ThemeStore};

/// Settings that give programs more access, so only the window changes them.
pub(super) const WINDOW_ONLY: [&str; 2] = ["cli_access", "community_extensions"];

/// What a command prints: `text` normally, `data` with `--json`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    pub data: Value,
    /// Sent to the window after the reply, so quitting can't cut it off.
    #[serde(skip)]
    pub then: Option<AppCommand>,
}

impl Reply {
    fn done(then: Option<AppCommand>) -> Self {
        Self {
            text: String::new(),
            data: json!({}),
            then,
        }
    }
}

pub async fn handle(
    core: &AnchorCore,
    request: Request,
    waiting: Option<&WaitingDevices>,
) -> Result<Reply, String> {
    match request {
        Request::Status => Ok(status(core)),
        Request::Devices => Ok(devices(core)),
        Request::Pair { action } => match waiting {
            Some(waiting) => waiting.handle(core, action).await,
            None => Err("Pair devices in Anchor's window".into()),
        },
        Request::Send { files, device } => send(core, files, device.as_deref()).await,
        Request::Media { action, device } => {
            let kind = match action {
                MediaAction::Play => MediaCommandKind::Play,
                MediaAction::Pause => MediaCommandKind::Pause,
                MediaAction::Next => MediaCommandKind::Next,
                MediaAction::Previous => MediaCommandKind::Previous,
            };
            let tracks = core.media.state().remote_by_peer;
            let device = find_media_device(&core.peers.peers(), &tracks, device.as_deref())?;
            core.media.send_command(device.id, kind).await?;
            Ok(Reply::done(None))
        }
        Request::Stream { action: StreamAction::Start { device, display } } => {
            start_stream(core, device.as_deref(), display.as_deref()).await
        }
        Request::Stream { action: StreamAction::Stop { device } } => {
            stop_stream(core, device.as_deref()).await
        }
        Request::Settings { action } => settings(core, action),
        #[cfg(not(feature = "window"))]
        Request::Theme { .. } => Err("Themes are only for Anchor with a window".into()),
        #[cfg(feature = "window")]
        Request::Theme { action } => {
            let changes = !matches!(action, None | Some(ThemeAction::Get { .. }));
            let (text, data) = theme::with_store(|store| themes(store, action))?;
            if changes {
                theme::publish(core, &tokio::runtime::Handle::current());
            }
            Ok(Reply { text, data, then: None })
        }
        Request::Show => Ok(Reply::done(Some(AppCommand::Show))),
        Request::Hide => Ok(Reply::done(Some(AppCommand::Hide))),
        Request::Quit => Ok(Reply::done(Some(AppCommand::Quit))),
    }
}

fn status(core: &AnchorCore) -> Reply {
    let version = env!("CARGO_PKG_VERSION");
    let peers: Vec<PeerSnapshot> = core.peers.peers().into_iter().filter(is_connected).collect();
    let connected: Vec<&str> = peers.iter().map(|p| p.display_name.as_str()).collect();
    let streams: Vec<(&str, String)> = peers
        .iter()
        .filter_map(|p| Some((p.display_name.as_str(), streamed_display(core, p.id)?)))
        .collect();
    let devices = if connected.is_empty() {
        "no devices connected".into()
    } else {
        format!("connected to {}", connected.join(", "))
    };
    let streaming: String = streams
        .iter()
        .map(|(device, display)| format!(", streaming {display} to {device}"))
        .collect();
    let streams: Vec<Value> = streams
        .iter()
        .map(|(device, display)| json!({ "device": device, "display": display }))
        .collect();
    Reply {
        text: format!("Anchor {version}, {devices}{streaming}"),
        data: json!({ "version": version, "connected": connected, "streams": streams }),
        then: None,
    }
}

fn devices(core: &AnchorCore) -> Reply {
    let paired: Vec<PeerSnapshot> = core
        .peers
        .peers()
        .into_iter()
        .filter(|p| p.trust == TrustState::Trusted)
        .collect();
    let width = paired.iter().map(|p| p.display_name.chars().count()).max();
    let lines: Vec<String> = paired
        .iter()
        .map(|p| {
            let state = if is_connected(p) { "connected" } else { "offline" };
            let width = width.unwrap_or_default();
            format!("{}  {:width$}  {state}", &id_text(p.id)[..8], p.display_name)
        })
        .collect();
    Reply {
        text: if lines.is_empty() {
            "No paired devices".into()
        } else {
            lines.join("\n")
        },
        data: paired
            .iter()
            .map(|p| json!({ "id": id_text(p.id), "name": p.display_name, "connected": is_connected(p) }))
            .collect(),
        then: None,
    }
}

/// The display being captured for a device, if any.
fn streamed_display(core: &AnchorCore, device: PeerId) -> Option<String> {
    if !core.display.is_capturing(device) {
        return None;
    }
    core.display.state().streamed_output(device).map(|o| o.name.clone())
}

async fn start_stream(
    core: &AnchorCore,
    device: Option<&str>,
    display: Option<&str>,
) -> Result<Reply, String> {
    let device = find_device(&core.peers.peers(), device)?;
    let name = &device.display_name;
    let cannot_capture = || {
        let capture = core.system.state().env.screen_capture;
        let reason = capture.detail().unwrap_or_default().to_string();
        (!capture.is_usable()).then(|| format!("This PC can't capture its screen: {reason}"))
    };
    if let Some(error) = cannot_capture() {
        return Err(error);
    }
    core.display.start_on_device(device.id, display).await.map_err(|error| match error {
        StartOnDeviceError::NotConnected => format!("{name} isn't connected"),
        StartOnDeviceError::UnknownOutput(display) => {
            let outputs = core.display.state().outputs;
            let names: Vec<&str> = outputs.iter().map(|o| o.name.as_str()).collect();
            format!("No display \"{display}\". Choose from: {}", names.join(", "))
        }
        StartOnDeviceError::NoAnswer => {
            format!("{name} didn't answer. It may need a newer version of Anchor.")
        }
        StartOnDeviceError::NeedsTap => format!(
            "Anchor isn't open on {name}, and Android doesn't let it open by itself. \
             Tap its notification there to start the stream."
        ),
        StartOnDeviceError::Blocked => format!(
            "Anchor isn't open on {name}, and it may not open by itself or show a notification. \
             Open it there and try again."
        ),
        StartOnDeviceError::Stopped => "The stream was stopped before it started".into(),
        StartOnDeviceError::NoPicture => {
            cannot_capture().unwrap_or_else(|| format!("No picture arrived on {name}"))
        }
        StartOnDeviceError::Disconnected => {
            format!("{name} disconnected before the stream started")
        }
        StartOnDeviceError::Failed(reason) => format!("{name} couldn't start the stream: {reason}"),
    })?;
    let display = streamed_display(core, device.id)
        .ok_or_else(|| format!("The stream to {name} ended as soon as it started"))?;
    Ok(Reply {
        text: format!("Streaming {display} to {name}"),
        data: json!({ "device": id_text(device.id), "display": display }),
        then: None,
    })
}

async fn stop_stream(core: &AnchorCore, device: Option<&str>) -> Result<Reply, String> {
    let mut peers = core.peers.peers();
    if device.is_none() {
        let streaming = |p: &PeerSnapshot| streamed_display(core, p.id).is_some();
        if peers.iter().any(streaming) {
            peers.retain(streaming);
        }
    }
    let device = find_device(&peers, device)?;
    let name = &device.display_name;
    let stopped = core.display.stop_peer(device.id).await.map_err(|error| match error {
        DisplayError::StillCapturing => {
            format!("{name} was told to stop, but this PC is still capturing its screen")
        }
        error => error.to_string(),
    })?;
    Ok(Reply {
        text: if stopped {
            format!("Stopped streaming to {name}")
        } else {
            format!("Nothing was streaming to {name}")
        },
        data: json!({ "device": id_text(device.id), "was_streaming": stopped }),
        then: None,
    })
}

fn settings(core: &AnchorCore, action: Option<SettingsAction>) -> Result<Reply, String> {
    if let Some(SettingsAction::Set { name, value }) = &action {
        if WINDOW_ONLY.contains(&name.as_str()) {
            return Err(format!("{name} can only be changed in Anchor's settings"));
        }
        // Numbers and true/false are JSON; anything else is text.
        let value = serde_json::from_str(value).unwrap_or_else(|_| json!(value));
        core.system.set_setting(name, value)?;
    }
    let values = core.system.state().settings.values();
    let plain = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_string);
    let (text, data) = match action {
        None => {
            let width = values.keys().map(String::len).max().unwrap_or_default();
            let lines: Vec<String> = values
                .iter()
                .map(|(name, value)| format!("{name:width$}  {}", plain(value)))
                .collect();
            (lines.join("\n"), Value::Object(values))
        }
        Some(SettingsAction::Get { name } | SettingsAction::Set { name, .. }) => {
            let value = values.get(&name).ok_or_else(|| no_setting(&name))?;
            (plain(value), value.clone())
        }
    };
    Ok(Reply { text, data, then: None })
}

#[cfg(feature = "window")]
fn themes(store: &mut ThemeStore, action: Option<ThemeAction>) -> Result<(String, Value), String> {
    let theme = match action {
        None => {
            let list = store.list();
            let active = |theme: &ThemeConfig| theme.id == store.active_id();
            let width = list.iter().map(|t| t.id.len()).max().unwrap_or_default();
            let lines: Vec<String> = list
                .iter()
                .map(|t| format!("{} {:width$}  {}", if active(t) { "*" } else { " " }, t.id, t.name))
                .collect();
            let data = list
                .iter()
                .map(|t| json!({ "id": t.id, "name": t.name, "active": active(t) }))
                .collect();
            return Ok((lines.join("\n"), data));
        }
        Some(ThemeAction::Get { id }) => {
            let id = id.unwrap_or_else(|| store.active_id().into());
            let theme = store.get(&id).ok_or_else(|| format!("theme '{id}' not found"))?;
            let text = theme.to_json_pretty().map_err(|e| e.to_string())?;
            return Ok((text, json!(theme)));
        }
        Some(ThemeAction::Apply { id }) => store.apply(&id),
        Some(ThemeAction::Create { name }) => {
            store.create(&name).and_then(|saved| store.apply(&saved.id))
        }
        Some(ThemeAction::Import { file }) => {
            let failed = |e| format!("{}: {e}", file.display());
            let size = std::fs::metadata(&file).map_err(|e| failed(e.to_string()))?.len();
            if size > MAX_THEME_JSON_BYTES as u64 {
                return Err(failed("too large for a theme".into()));
            }
            let raw = std::fs::read_to_string(&file).map_err(|e| failed(e.to_string()))?;
            store.import_json(&raw)
        }
        Some(ThemeAction::Set { color, value }) => {
            let mut theme = store.editable(&store.active_theme());
            let mut colors = json!(theme.colors);
            let known = colors.as_object_mut().expect("colors are an object");
            if !known.contains_key(&color) {
                let names: Vec<&str> = known.keys().map(String::as_str).collect();
                return Err(format!("No color \"{color}\". Choose from: {}", names.join(", ")));
            }
            known.insert(color, json!(value));
            theme.colors = serde_json::from_value(colors).map_err(|e| e.to_string())?;
            store.upsert(theme).and_then(|saved| store.apply(&saved.id))
        }
        Some(ThemeAction::Delete { id }) => {
            store.delete(&id).map_err(|e| e.to_string())?;
            return Ok((format!("Deleted {id}"), json!({ "active": store.active_id() })));
        }
    };
    let theme = theme.map_err(|e| e.to_string())?;
    Ok((format!("{} ({})", theme.name, theme.id), json!(theme)))
}

async fn send(
    core: &AnchorCore,
    files: Vec<PathBuf>,
    device: Option<&str>,
) -> Result<Reply, String> {
    let device = find_device(&core.peers.peers(), device)?;
    for file in &files {
        let info = std::fs::metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
        if !info.is_file() {
            return Err(format!("{} is not a file", file.display()));
        }
    }
    // Returns once every transfer has finished or failed.
    let ids = core
        .files
        .send_files(device.id, files.clone())
        .await
        .map_err(|e| e.to_string())?;
    let transfers = core.files.state().transfers;
    let states = ids
        .iter()
        .map(|id| transfers.iter().find(|t| t.id == *id).map(|t| &t.state));
    check_sent(&files, states)?;
    let what = match files.as_slice() {
        [file] => file.file_name().unwrap_or_default().to_string_lossy().into(),
        _ => format!("{} files", files.len()),
    };
    Ok(Reply {
        text: format!("Sent {what} to {}", device.display_name),
        data: json!({ "device": id_text(device.id), "files": files }),
        then: None,
    })
}

/// An error naming every file that isn't known to have been sent. The state is
/// missing if the transfer history was cleared meanwhile.
fn check_sent<'a>(
    files: &[PathBuf],
    states: impl Iterator<Item = Option<&'a OperationState>>,
) -> Result<(), String> {
    let failed: Vec<String> = files
        .iter()
        .zip(states)
        .filter_map(|(file, state)| {
            let reason = match state {
                Some(OperationState::Completed) => return None,
                Some(OperationState::Failed { reason }) => reason.as_str(),
                _ => "not confirmed",
            };
            Some(format!("{}: {reason}", file.display()))
        })
        .collect();
    if failed.is_empty() {
        return Ok(());
    }
    let sent = files.len() - failed.len();
    Err(format!(
        "Sent {sent} of {}. Not sent: {}",
        files.len(),
        failed.join("; ")
    ))
}

/// The connected device matching `wanted`, or the only one connected.
fn find_device(peers: &[PeerSnapshot], wanted: Option<&str>) -> Result<PeerSnapshot, String> {
    let connected: Vec<&PeerSnapshot> = peers.iter().filter(|p| is_connected(p)).collect();
    let found = match wanted.map(str::to_lowercase) {
        None => connected,
        Some(wanted) => {
            let (exact, partial): (Vec<_>, Vec<_>) = connected
                .into_iter()
                .filter(|p| {
                    p.display_name.to_lowercase().contains(&wanted)
                        || id_text(p.id).starts_with(&wanted)
                })
                .partition(|p| p.display_name.to_lowercase() == wanted);
            if exact.is_empty() { partial } else { exact }
        }
    };
    match (found.as_slice(), wanted) {
        ([device], _) => Ok((*device).clone()),
        ([], None) => Err("No device is connected".into()),
        ([], Some(wanted)) => Err(format!("No connected device matches \"{wanted}\"")),
        (several, _) => {
            let names: Vec<String> = several
                .iter()
                .map(|p| format!("{} ({})", p.display_name, &id_text(p.id)[..8]))
                .collect();
            Err(format!("Choose a device with --device: {}", names.join(", ")))
        }
    }
}

/// Like [`find_device`], but the device must have media. With no device named,
/// one that is playing is chosen over one that is paused.
fn find_media_device(
    peers: &[PeerSnapshot],
    tracks: &HashMap<PeerId, MediaTrack>,
    wanted: Option<&str>,
) -> Result<PeerSnapshot, String> {
    let nothing_on = |name: &str| format!("Nothing is playing or paused on {name}");
    if wanted.is_some() {
        let device = find_device(peers, wanted)?;
        return if tracks.contains_key(&device.id) {
            Ok(device)
        } else {
            Err(nothing_on(&device.display_name))
        };
    }
    let connected: Vec<PeerSnapshot> = peers.iter().filter(|p| is_connected(p)).cloned().collect();
    let with_track = |accept: fn(&MediaTrack) -> bool| -> Vec<PeerSnapshot> {
        connected
            .iter()
            .filter(|p| tracks.get(&p.id).is_some_and(accept))
            .cloned()
            .collect()
    };
    for found in [with_track(|t| t.playing), with_track(|_| true)] {
        if !found.is_empty() {
            return find_device(&found, None);
        }
    }
    match connected.as_slice() {
        [] => find_device(&connected, None),
        [device] => Err(nothing_on(&device.display_name)),
        _ => Err(nothing_on("any connected device")),
    }
}

fn is_connected(peer: &PeerSnapshot) -> bool {
    peer.trust == TrustState::Trusted
        && matches!(peer.connection, PeerConnectionState::Connected { .. })
}

fn id_text(id: PeerId) -> String {
    id.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use anchor_sdk::{LinkKind, SessionGen};

    use super::*;

    fn peer(byte: u8, name: &str, connected: bool) -> PeerSnapshot {
        PeerSnapshot {
            id: PeerId([byte; 32]),
            display_name: name.into(),
            device_kind: 0,
            trust: TrustState::Trusted,
            connection: if connected {
                PeerConnectionState::Connected {
                    generation: SessionGen(1),
                    active_link: LinkKind::LanWifi,
                }
            } else {
                PeerConnectionState::Offline
            },
            active_links: Vec::new(),
            addresses: Vec::new(),
            endpoints: Vec::new(),
        }
    }

    #[test]
    fn devices_are_found_by_name_or_id() {
        let peers = [
            peer(1, "Tab", true),
            peer(2, "Tab E", true),
            peer(3, "Phone", false),
        ];
        let find = |wanted| find_device(&peers, wanted).map(|p| p.id.0[0]);

        assert_eq!(find(Some("tab")), Ok(1), "an exact name wins");
        assert_eq!(find(Some("tab e")), Ok(2));
        assert_eq!(find(Some("0202")), Ok(2));
        assert!(find(Some("phone")).unwrap_err().contains("No connected device"));
        assert!(find(None).unwrap_err().contains("Tab E (02020202)"));
        assert_eq!(find_device(&peers[1..], None).unwrap().id.0[0], 2);
        assert!(find_device(&peers[2..], None).is_err());

        let mut stranger = peer(4, "Stranger", true);
        stranger.trust = TrustState::Untrusted;
        assert!(find_device(&[stranger], None).is_err());
    }

    #[test]
    fn media_goes_to_the_device_that_has_some() {
        let peers = [
            peer(1, "Tab", true),
            peer(2, "Phone", true),
            peer(3, "Old", false),
        ];
        let find = |media: &[(u8, bool)], wanted| {
            let tracks = media
                .iter()
                .map(|&(id, playing)| {
                    let track = MediaTrack {
                        playing,
                        ..Default::default()
                    };
                    (PeerId([id; 32]), track)
                })
                .collect();
            find_media_device(&peers, &tracks, wanted).map(|p| p.id.0[0])
        };

        assert_eq!(find(&[(1, false), (2, true)], None), Ok(2), "playing wins");
        assert_eq!(find(&[(1, false)], None), Ok(1), "paused is next");
        assert_eq!(find(&[(1, false), (2, true)], Some("tab")), Ok(1));
        assert!(find(&[(1, true), (2, true)], None).unwrap_err().contains("--device"));
        assert_eq!(
            find(&[(2, true)], Some("tab")).unwrap_err(),
            "Nothing is playing or paused on Tab"
        );
        assert_eq!(
            find(&[(3, true)], None).unwrap_err(),
            "Nothing is playing or paused on any connected device"
        );
        assert_eq!(
            find_media_device(&peers[2..], &HashMap::new(), None).unwrap_err(),
            "No device is connected"
        );
    }

    #[test]
    fn themes_can_be_listed_edited_shared_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let open = || ThemeStore::load_from_dir(dir.path().into());
        let mut store = open();
        let mut run = |action| themes(&mut store, action);
        let set = |color: &str, value: &str| {
            Some(ThemeAction::Set { color: color.into(), value: value.into() })
        };

        assert!(run(None).unwrap().0.starts_with("* anchor-nord "));
        let (_, built_in) = run(Some(ThemeAction::Get { id: None })).unwrap();

        // Changing a built-in theme makes a copy and uses it; more changes stay in the copy.
        run(set("accent", "#112233")).unwrap();
        let (exported, copy) = run(Some(ThemeAction::Get { id: None })).unwrap();
        run(set("bg", "#000000")).unwrap();
        assert_eq!(copy["id"], "anchor-nord-custom");
        assert_eq!(copy["colors"]["accent"], "#112233");
        assert_eq!(copy["colors"]["bg"], built_in["colors"]["bg"]);
        assert_eq!(run(None).unwrap().1.as_array().unwrap().len(), 6);
        let nord = Some(ThemeAction::Get { id: Some("anchor-nord".into()) });
        assert_eq!(run(nord).unwrap().1, built_in);

        // Going back to the built-in theme and changing it again keeps the first copy.
        let first = run(Some(ThemeAction::Get { id: None })).unwrap();
        run(Some(ThemeAction::Apply { id: "anchor-nord".into() })).unwrap();
        assert_eq!(run(set("accent", "#445566")).unwrap().1["id"], "anchor-nord-custom2");
        run(Some(ThemeAction::Apply { id: "anchor-nord-custom".into() })).unwrap();
        assert_eq!(run(Some(ThemeAction::Get { id: None })).unwrap(), first);

        // A new theme starts as a copy of the active one, which stays as it was.
        let create = |name: &str| Some(ThemeAction::Create { name: name.into() });
        let (text, created) = run(create("  Élan: Night & Day! ")).unwrap();
        assert_eq!(text, "Élan: Night & Day! (lan-night-day)");
        assert_eq!(created["colors"], first.1["colors"]);
        assert_eq!(run(Some(ThemeAction::Get { id: None })).unwrap().1, created);
        run(set("accent", "#778899")).unwrap();
        run(Some(ThemeAction::Apply { id: "anchor-nord-custom".into() })).unwrap();
        assert_eq!(run(Some(ThemeAction::Get { id: None })).unwrap(), first);

        // Mistakes change nothing.
        let before = run(Some(ThemeAction::Get { id: None })).unwrap();
        let listed = run(None).unwrap();
        for taken in ["Élan night day", "Anchor Nord"] {
            assert!(run(create(taken)).unwrap_err().contains("already has the ID"));
        }
        for bad in ["", "日本", "!?"] {
            assert!(run(create(bad)).is_err(), "{bad}");
        }
        assert_eq!(run(None).unwrap(), listed);
        assert!(run(set("acent", "#112233")).unwrap_err().contains("accent_hover"));
        assert!(run(set("accent", "blue")).is_err());
        assert!(run(Some(ThemeAction::Apply { id: "nope".into() })).is_err());
        assert!(run(Some(ThemeAction::Delete { id: "anchor-nord".into() })).is_err());
        let missing = dir.path().join("missing.json");
        assert!(run(Some(ThemeAction::Import { file: missing })).is_err());
        assert_eq!(run(Some(ThemeAction::Get { id: None })).unwrap(), before);

        // What `get` prints can be imported.
        run(Some(ThemeAction::Delete { id: "anchor-nord-custom".into() })).unwrap();
        assert_eq!(run(Some(ThemeAction::Get { id: None })).unwrap().1, built_in);
        let file = dir.path().join("shared.json");
        std::fs::write(&file, exported).unwrap();
        run(Some(ThemeAction::Import { file })).unwrap();
        run(Some(ThemeAction::Apply { id: "anchor-nord-custom".into() })).unwrap();
        let restarted = themes(&mut open(), Some(ThemeAction::Get { id: None })).unwrap();
        assert_eq!(restarted.1, copy);
    }

    #[test]
    fn files_not_known_to_be_sent_are_reported() {
        let files: Vec<PathBuf> = ["a", "b", "c"].map(PathBuf::from).into();
        let done = OperationState::Completed;
        let failed = OperationState::Failed {
            reason: "disconnected".into(),
        };
        assert_eq!(check_sent(&files, [Some(&done); 3].into_iter()), Ok(()));
        assert_eq!(
            check_sent(&files, [Some(&done), Some(&failed), None].into_iter()).unwrap_err(),
            "Sent 1 of 3. Not sent: b: disconnected; c: not confirmed"
        );
    }
}
