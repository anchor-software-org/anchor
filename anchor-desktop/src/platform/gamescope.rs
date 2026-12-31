//! Screen capture and input for SteamOS Game Mode.
//!
//! Gamescope offers its picture as a PipeWire source and takes input on a libei socket. Both are open to the user's
//! own programs, so nothing asks for permission.

use std::{
    env,
    os::{fd::IntoRawFd, unix::net::UnixStream},
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use anchor_core::{OutputBackend, OutputId, OutputInfo as CoreOutputInfo};
use anchor_pipewire::{PipeWireFrameData, PipeWireVideoStream};
use reis::{
    ei,
    event::{Connection, Device, DeviceCapability, EiEvent},
};
use serde_json::Value;

use crate::{
    anchorwayland::{
        capture_backend::{CaptureBackend, CapturedFrame, OutputInfo},
        input::{
            InputBackend, OutputGeometry,
            wayland::{UsKeys, hid_usage_to_evdev, modifier_to_evdev, special_key_to_evdev, us_keys},
        },
    },
    platform::portal::map_pixel_format,
};

const OUTPUT_NAME: &str = "Game Mode";
const KEY_LEFTSHIFT: u32 = 42;

fn runtime_path(name: &str) -> PathBuf {
    PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name)
}

/// H.264 can only encode even sizes, so an odd last row or column is left out.
fn even(size: u32) -> u32 {
    size & !1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Source {
    node_id: u32,
    width: u32,
    height: u32,
}

fn find_source() -> Result<Source, String> {
    let output = Command::new("pw-dump")
        .output()
        .map_err(|e| format!("cannot run pw-dump: {e}"))?;
    parse_source(&output.stdout).ok_or_else(|| "Gamescope is not offering its picture".into())
}

fn parse_source(dump: &[u8]) -> Option<Source> {
    let objects: Vec<Value> = serde_json::from_slice(dump).ok()?;
    objects.iter().find_map(|object| {
        let info = &object["info"];
        if info["props"]["node.name"] != "gamescope" || info["props"]["media.class"] != "Video/Source" {
            return None;
        }
        let size = &info["params"]["EnumFormat"][0]["size"];
        Some(Source {
            node_id: object["id"].as_u64()?.try_into().ok()?,
            width: even(size["width"].as_u64()?.try_into().ok()?),
            height: even(size["height"].as_u64()?.try_into().ok()?),
        })
    })
}

pub struct GamescopeOutputBackend;

impl OutputBackend for GamescopeOutputBackend {
    /// Asked once, at startup, which can be just before Gamescope is ready.
    fn list_outputs(&self) -> Vec<CoreOutputInfo> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let source = loop {
            match find_source() {
                Ok(source) => break source,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(250)),
                Err(err) => {
                    eprintln!("[anchor] {err}");
                    return Vec::new();
                }
            }
        };
        vec![CoreOutputInfo {
            id: OutputId(OUTPUT_NAME.into()),
            name: OUTPUT_NAME.into(),
            width: source.width,
            height: source.height,
            refresh_mhz: 60_000,
            is_virtual: false,
        }]
    }

    fn create_virtual_output(&self, _: u32, _: u32, _: Option<u32>) -> Result<CoreOutputInfo, String> {
        Err("Game Mode has no virtual displays".into())
    }

    fn remove_virtual_output(&self, _: &OutputId) -> Result<(), String> {
        Err("Game Mode has no virtual displays".into())
    }
}

#[derive(Default)]
pub struct GamescopeCapture {
    stream: Option<PipeWireVideoStream>,
    source: Option<Source>,
}

impl GamescopeCapture {
    fn connect(&mut self) -> Result<(), String> {
        let source = find_source()?;
        let socket = UnixStream::connect(runtime_path("pipewire-0")).map_err(|e| format!("cannot reach PipeWire: {e}"))?;
        self.stream = Some(PipeWireVideoStream::connect_with_dmabuf(
            socket.into_raw_fd(),
            source.node_id,
            false,
        )?);
        self.source = Some(source);
        Ok(())
    }
}

impl CaptureBackend for GamescopeCapture {
    fn init(&mut self) -> Result<(), String> {
        anchor_pipewire::ensure_loaded()?;
        self.connect()?;
        // Gamescope only sends a picture when it changes, so a still screen would stay black.
        if let Some(stream) = &mut self.stream
            && stream.next_frame(Duration::from_millis(300)).is_err()
            && let Err(err) = nudge_pointer()
        {
            log::warn!("Could not ask Gamescope for a first picture: {err}");
        }
        Ok(())
    }

    fn capture_frame(&mut self, _output_index: usize) -> Result<CapturedFrame, String> {
        if self.stream.is_none() {
            self.connect()?;
        }
        let Some(stream) = &mut self.stream else {
            return Err("not connected to Gamescope".into());
        };
        let frame = match stream.next_frame(Duration::from_millis(500)) {
            Ok(frame) => frame,
            Err(err) => {
                // Gamescope may have restarted, which gives it a new source.
                self.stream = None;
                return Err(err);
            }
        };
        let PipeWireFrameData::Pixels(pixels) = frame.data else {
            return Err("Gamescope sent a DMA-BUF that was not asked for".into());
        };
        let format = map_pixel_format(frame.format);
        let (width, height) = (even(frame.width), even(frame.height));
        Ok(CapturedFrame::from_pixels(pixels, width, height, frame.stride, format))
    }

    fn get_outputs(&self) -> Vec<OutputInfo> {
        self.source
            .iter()
            .map(|source| OutputInfo {
                id: 0,
                name: OUTPUT_NAME.into(),
                description: OUTPUT_NAME.into(),
                width: source.width,
                height: source.height,
                refresh_rate_mhz: 60_000,
                x: 0,
                y: 0,
            })
            .collect()
    }

    fn supports_zero_copy_encoding(&self) -> bool {
        false
    }

    fn prefer_cpu_capture(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn shutdown(&mut self) {
        self.stream = None;
    }
}

/// What Gamescope takes input on, once it has accepted the connection.
struct Input {
    connection: Connection,
    devices: Vec<Device>,
}

impl Input {
    /// Sends one event to the device that has `T`. The first error means Gamescope is gone.
    fn send<T: ei::Interface>(&self, event: impl FnOnce(T)) -> Result<(), String> {
        let (device, interface) = self
            .devices
            .iter()
            .find_map(|device| Some((device, device.interface::<T>()?)))
            .ok_or_else(|| format!("Gamescope takes no {} input", T::NAME))?;
        event(interface);
        device.device().frame(self.connection.serial(), now_micros());
        self.connection.flush().map_err(|e| e.to_string())
    }
}

fn now_micros() -> u64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a valid place to write the time to.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1_000
}

/// Connects and passes on each change until Gamescope goes away or `changed` returns false.
fn follow_input(mut changed: impl FnMut(Input) -> bool) -> Result<(), String> {
    let name = env::var("LIBEI_SOCKET").unwrap_or_else(|_| "gamescope-0-ei".into());
    let socket = UnixStream::connect(runtime_path(&name)).map_err(|e| format!("cannot reach Gamescope: {e}"))?;
    let context = ei::Context::new(socket).map_err(|e| e.to_string())?;
    let (connection, events) = context
        .handshake_blocking("Anchor", ei::handshake::ContextType::Sender)
        .map_err(|e| e.to_string())?;
    let mut devices: Vec<Device> = Vec::new();
    for event in events {
        match event.map_err(|e| e.to_string())? {
            EiEvent::SeatAdded(added) => {
                added.seat.bind_capabilities(
                    DeviceCapability::Pointer
                        | DeviceCapability::PointerAbsolute
                        | DeviceCapability::Keyboard
                        | DeviceCapability::Scroll
                        | DeviceCapability::Button,
                );
                connection.flush().map_err(|e| e.to_string())?;
                continue;
            }
            EiEvent::DeviceResumed(resumed) => {
                resumed.device.device().start_emulating(resumed.serial, 1);
                connection.flush().map_err(|e| e.to_string())?;
                devices.push(resumed.device);
            }
            EiEvent::DevicePaused(paused) => devices.retain(|d| *d != paused.device),
            EiEvent::DeviceRemoved(removed) => devices.retain(|d| *d != removed.device),
            EiEvent::Disconnected(gone) => {
                return Err(gone.explanation.unwrap_or_else(|| "Gamescope closed the connection".into()));
            }
            _ => continue,
        }
        let input = Input {
            connection: connection.clone(),
            devices: devices.clone(),
        };
        if !changed(input) {
            return Ok(());
        }
    }
    Err("Gamescope closed the connection".into())
}

/// Moves the pointer one pixel and back, which makes Gamescope draw.
fn nudge_pointer() -> Result<(), String> {
    let mut result = Ok(());
    follow_input(|input| {
        if input.devices.is_empty() {
            return true;
        }
        result = [1.0, -1.0].into_iter().try_for_each(|x| {
            thread::sleep(Duration::from_millis(30));
            input.send(|pointer: ei::Pointer| pointer.motion_relative(x, 0.0))
        });
        false
    })?;
    result
}

pub struct GamescopeInput {
    input: Arc<Mutex<Option<Input>>>,
    keys: UsKeys,
    width: u32,
    height: u32,
}

impl GamescopeInput {
    pub fn new() -> Result<Self, String> {
        let input = Arc::new(Mutex::new(None));
        let weak = Arc::downgrade(&input);
        thread::Builder::new()
            .name("anchor-gamescope-input".into())
            .spawn(move || {
                // Gamescope restarts with Game Mode, so connect again until Anchor stops.
                while weak.strong_count() > 0 {
                    let ended = follow_input(|now| {
                        let Some(input) = weak.upgrade() else {
                            return false;
                        };
                        *input.lock().unwrap() = Some(now);
                        true
                    });
                    if let Some(input) = weak.upgrade()
                        && input.lock().unwrap().take().is_some()
                        && let Err(err) = ended
                    {
                        log::warn!("Input to Gamescope stopped: {err}");
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            })
            .map_err(|e| e.to_string())?;
        let (width, height) = find_source().map_or((1280, 800), |s| (s.width, s.height));
        Ok(Self {
            input,
            keys: us_keys(),
            width,
            height,
        })
    }

    fn send<T: ei::Interface>(&self, event: impl FnOnce(T)) {
        if let Some(input) = &*self.input.lock().unwrap()
            && let Err(err) = input.send(event)
        {
            log::warn!("Gamescope did not take input: {err}");
        }
    }

    fn key(&self, code: u32, pressed: bool) {
        let state = if pressed {
            ei::keyboard::KeyState::Press
        } else {
            ei::keyboard::KeyState::Released
        };
        self.send(|keyboard: ei::Keyboard| keyboard.key(code, state));
    }

    /// Presses `code` while holding `modifiers`, then lets everything go.
    fn press(&self, modifiers: &[u32], code: u32) {
        for &modifier in modifiers {
            self.key(modifier, true);
        }
        self.key(code, true);
        self.key(code, false);
        for &modifier in modifiers.iter().rev() {
            self.key(modifier, false);
        }
    }
}

impl InputBackend for GamescopeInput {
    fn total_extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn stream_mapping(&self) -> (u32, u32, i32, i32) {
        (self.width, self.height, 0, 0)
    }

    fn has_keyboard(&self) -> bool {
        true
    }

    fn set_stream_info(&mut self, _name: &str, width: u32, height: u32, _x: Option<i32>, _y: Option<i32>) {
        if width > 0 && height > 0 {
            (self.width, self.height) = (width, height);
        }
    }

    fn set_output_layout(&mut self, _outputs: &[OutputGeometry]) {}

    fn pointer_motion(&mut self, _time: u32, dx: f64, dy: f64) {
        self.send(|pointer: ei::Pointer| pointer.motion_relative(dx as f32, dy as f32));
    }

    fn pointer_motion_absolute(&mut self, _time: u32, x_norm: f64, y_norm: f64) {
        let x = x_norm.clamp(0.0, 1.0) * f64::from(self.width - 1);
        let y = y_norm.clamp(0.0, 1.0) * f64::from(self.height - 1);
        self.send(|pointer: ei::PointerAbsolute| pointer.motion_absolute(x as f32, y as f32));
    }

    fn pointer_button(&mut self, _time: u32, button: u32, pressed: bool) {
        let state = if pressed {
            ei::button::ButtonState::Press
        } else {
            ei::button::ButtonState::Released
        };
        self.send(|buttons: ei::Button| buttons.button(button, state));
    }

    fn pointer_axis(&mut self, _time: u32, horizontal: bool, value: f64) {
        let (x, y) = if horizontal { (value, 0.0) } else { (0.0, value) };
        self.send(|scroll: ei::Scroll| scroll.scroll(x as f32, y as f32));
    }

    fn pointer_axis_stop(&mut self, _time: u32) {
        self.send(|scroll: ei::Scroll| scroll.scroll_stop(1, 1, 0));
    }

    fn pointer_frame(&mut self) {}

    /// Types what a US keyboard can. Gamescope has no way to type other characters.
    fn type_text(&mut self, _time: u32, text: &str) {
        for ch in text.chars() {
            match (ch, self.keys.get(&ch)) {
                ('\n', _) => self.press(&[], 28),
                ('\t', _) => self.press(&[], 15),
                (_, Some(&(code, true))) => self.press(&[KEY_LEFTSHIFT], code),
                (_, Some(&(code, false))) => self.press(&[], code),
                (_, None) => {}
            }
        }
    }

    fn key_special(&mut self, _time: u32, key: &str) -> bool {
        let code = special_key_to_evdev(key);
        if let Some(code) = code {
            self.press(&[], code);
        }
        code.is_some()
    }

    fn key_combo(&mut self, _time: u32, modifiers: &[String], key: &str) {
        let modifiers: Vec<u32> = modifiers.iter().filter_map(|m| modifier_to_evdev(m)).collect();
        let letter = || {
            let ch = key.chars().next()?.to_ascii_lowercase();
            self.keys.get(&ch).map(|&(code, _)| code)
        };
        if let Some(code) = special_key_to_evdev(key).or_else(letter) {
            self.press(&modifiers, code);
        }
    }

    fn key_hid(&mut self, _time: u32, hid_usage: u32, pressed: bool) -> bool {
        let code = hid_usage_to_evdev(hid_usage);
        if let Some(code) = code {
            self.key(code, pressed);
        }
        code.is_some()
    }

    fn flush(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_is_found_among_other_nodes() {
        let node = |id: u32, name: &str, class: &str| {
            serde_json::json!({ "id": id, "info": {
                "props": { "node.name": name, "media.class": class },
                "params": { "EnumFormat": [{ "size": { "width": 1281, "height": 801 } }] },
            }})
        };
        let dump = |nodes: &[Value]| serde_json::to_vec(nodes).unwrap();
        let client = serde_json::json!({ "id": 1, "info": { "props": { "application.name": "gamescope" } } });
        let others = [client, node(2, "webcam", "Video/Source"), node(3, "gamescope", "Stream/Output/Audio")];
        assert_eq!(parse_source(&dump(&others)), None);

        let all = [&others[..], &[node(70, "gamescope", "Video/Source")]].concat();
        // An odd size is made even, or the encoder refuses it.
        let found = Source { node_id: 70, width: 1280, height: 800 };
        assert_eq!(parse_source(&dump(&all)), Some(found));
        assert_eq!(parse_source(b"not json"), None);
    }
}
