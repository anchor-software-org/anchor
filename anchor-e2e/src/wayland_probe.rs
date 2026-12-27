//! Real Wayland client (`WaylandInputProbe`) that maps a fullscreen
//! `zwlr_layer_shell_v1` overlay surface onto every output of a headless Sway
//! compositor and records every pointer motion, button, and keyboard event
//! along with the exact output name and surface-local logical coordinates.

use std::{
    collections::HashMap,
    os::unix::{
        io::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
        net::UnixStream,
    },
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use tokio::sync::mpsc;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface,
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, Layer},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity},
};

#[derive(Debug, Clone)]
pub enum ProbeEvent {
    PointerEnter {
        output: String,
        x: f64,
        y: f64,
    },
    PointerMotion {
        output: String,
        x: f64,
        y: f64,
    },
    PointerButton {
        output: Option<String>,
        button: u32,
        pressed: bool,
    },
    Key {
        key: u32,
        pressed: bool,
    },
    /// Depressed modifier mask (Shift is bit 0).
    Modifiers {
        depressed: u32,
    },
}

pub struct WaylandInputProbe {
    rx: mpsc::UnboundedReceiver<ProbeEvent>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WaylandInputProbe {
    /// Connect to `socket_path` and map an overlay probe surface onto every output.
    /// Blocks briefly until at least `expected_outputs` surfaces are configured.
    pub fn connect(socket_path: &Path, expected_outputs: usize) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_inner = stop.clone();
        let sock = socket_path.to_path_buf();

        let thread = thread::Builder::new()
            .name("anchor-e2e-wayland-probe".into())
            .spawn(move || {
                let stream = UnixStream::connect(&sock).expect("connect WaylandInputProbe socket");
                let conn = Connection::from_socket(stream).expect("Wayland Connection from socket");
                let display = conn.display();
                let mut queue = conn.new_event_queue::<ProbeState>();
                let qh = queue.handle();
                let _registry = display.get_registry(&qh, ());

                let mut state = ProbeState {
                    compositor: None,
                    shm: None,
                    layer_shell: None,
                    seat: None,
                    pointer: None,
                    keyboard: None,
                    outputs: HashMap::new(),
                    output_names: HashMap::new(),
                    surface_to_output: HashMap::new(),
                    layer_to_surface: HashMap::new(),
                    configured_outputs: HashMap::new(),
                    buffers: Vec::new(),
                    active_pointer_output: None,
                    tx,
                };

                // Discover globals and wl_output names.
                queue.roundtrip(&mut state).expect("probe roundtrip 1");
                queue.roundtrip(&mut state).expect("probe roundtrip 2");

                state.create_surfaces_for_outputs(&qh);
                let _ = conn.flush();

                let deadline = Instant::now() + Duration::from_secs(5);
                while state.configured_outputs.len() < expected_outputs && Instant::now() < deadline
                {
                    let _ = queue.roundtrip(&mut state);
                    std::thread::sleep(Duration::from_millis(15));
                }
                let _ = ready_tx.send(state.configured_outputs.clone());

                // Event dispatch loop with short poll timeout so Drop exits cleanly.
                let fd = conn.as_fd().as_raw_fd();
                while !stop_inner.load(Ordering::Relaxed) {
                    let _ = queue.dispatch_pending(&mut state);
                    let _ = conn.flush();
                    let Some(guard) = queue.prepare_read() else {
                        continue;
                    };
                    let mut pfd = libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let rc = unsafe { libc::poll(&mut pfd, 1, 25) };
                    if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                        if guard.read().is_err() {
                            break;
                        }
                        if queue.dispatch_pending(&mut state).is_err() {
                            break;
                        }
                    } else {
                        drop(guard);
                    }
                }
            })
            .expect("spawn WaylandInputProbe thread");

        let configured = ready_rx
            .recv_timeout(Duration::from_secs(6))
            .expect("WaylandInputProbe failed to configure output surfaces");
        assert!(
            configured.len() >= expected_outputs,
            "WaylandInputProbe configured {} outputs, expected at least {expected_outputs}",
            configured.len()
        );

        Self {
            rx,
            stop,
            thread: Some(thread),
        }
    }

    pub fn drain(&mut self) {
        while self.rx.try_recv().is_ok() {}
    }

    pub async fn next_event(&mut self, timeout: Duration) -> Option<ProbeEvent> {
        tokio::time::timeout(timeout, self.rx.recv())
            .await
            .ok()
            .flatten()
    }

    pub async fn wait_for<F, T>(&mut self, timeout: Duration, mut pred: F) -> Option<T>
    where
        F: FnMut(ProbeEvent) -> Option<T>,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        while let Some(rem) = deadline.checked_duration_since(tokio::time::Instant::now()) {
            match tokio::time::timeout(rem, self.rx.recv()).await {
                Ok(Some(ev)) => {
                    if let Some(matched) = pred(ev) {
                        return Some(matched);
                    }
                }
                _ => return None,
            }
        }
        None
    }
}

impl Drop for WaylandInputProbe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct ProbeState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    outputs: HashMap<u32, wl_output::WlOutput>,
    output_names: HashMap<u32, String>,
    surface_to_output: HashMap<u32, String>,
    layer_to_surface: HashMap<u32, (wl_surface::WlSurface, String)>,
    configured_outputs: HashMap<String, (u32, u32)>,
    buffers: Vec<(wl_shm_pool::WlShmPool, wl_buffer::WlBuffer)>,
    active_pointer_output: Option<String>,
    tx: mpsc::UnboundedSender<ProbeEvent>,
}

impl ProbeState {
    fn create_surfaces_for_outputs(&mut self, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(layer_shell)) =
            (self.compositor.clone(), self.layer_shell.clone())
        else {
            return;
        };
        let mut entries: Vec<(u32, String, wl_output::WlOutput)> = self
            .outputs
            .iter()
            .filter_map(|(&id, out)| {
                self.output_names
                    .get(&id)
                    .map(|name| (id, name.clone(), out.clone()))
            })
            .collect();
        entries.sort_by(|a, b| a.1.cmp(&b.1));

        for (_id, name, output) in entries {
            let surface = compositor.create_surface(qh, ());
            let layer_surface = layer_shell.get_layer_surface(
                &surface,
                Some(&output),
                Layer::Overlay,
                format!("anchor-probe-{name}"),
                qh,
                (),
            );
            layer_surface.set_size(0, 0);
            layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            layer_surface.set_exclusive_zone(-1);
            if name == "HEADLESS-2" {
                layer_surface.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
            } else {
                layer_surface.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
            }
            surface.commit();

            let surf_id = surface.id().protocol_id();
            let layer_id = layer_surface.id().protocol_id();
            self.surface_to_output.insert(surf_id, name.clone());
            self.layer_to_surface.insert(layer_id, (surface, name));
        }
    }

    fn create_solid_buffer(
        &mut self,
        qh: &QueueHandle<Self>,
        width: u32,
        height: u32,
        argb: u32,
    ) -> Option<wl_buffer::WlBuffer> {
        let shm = self.shm.as_ref()?;
        let w = width.max(1);
        let h = height.max(1);
        let stride = w * 4;
        let size = (stride * h) as usize;

        let cname = std::ffi::CString::new("anchor-e2e-probe-shm").unwrap();
        let raw_fd = unsafe { libc::memfd_create(cname.as_ptr(), libc::MFD_CLOEXEC) };
        if raw_fd < 0 {
            return None;
        }
        unsafe {
            if libc::ftruncate(raw_fd, size as libc::off_t) != 0 {
                libc::close(raw_fd);
                return None;
            }
            let ptr = libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                raw_fd,
                0,
            );
            if ptr != libc::MAP_FAILED {
                let pixels = std::slice::from_raw_parts_mut(ptr as *mut u32, (w * h) as usize);
                pixels.fill(argb);
                libc::munmap(ptr, size);
            }
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let borrowed = unsafe { BorrowedFd::borrow_raw(owned.as_raw_fd()) };
        let pool = shm.create_pool(borrowed, size as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            w as i32,
            h as i32,
            stride as i32,
            wl_shm::Format::Argb8888,
            qh,
            (),
        );
        self.buffers.push((pool, buffer.clone()));
        Some(buffer)
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, version.min(5), qh, ());
                    state.seat = Some(seat);
                }
                "wl_output" => {
                    let out: wl_output::WlOutput = registry.bind(name, version.min(4), qh, ());
                    state.outputs.insert(out.id().protocol_id(), out);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for ProbeState {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.output_names.insert(proxy.id().protocol_id(), name);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ProbeState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event
            && let WEnum::Value(caps) = capabilities
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for ProbeState {
    fn event(
        state: &mut Self,
        layer_surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            layer_surface.ack_configure(serial);
            let layer_id = layer_surface.id().protocol_id();
            if let Some((surface, name)) = state.layer_to_surface.get(&layer_id).cloned() {
                let color = match name.as_str() {
                    "HEADLESS-1" => 0xFF224488,
                    "HEADLESS-2" => 0xFF228844,
                    "HEADLESS-3" => 0xFF884422,
                    _ => 0xFF555555,
                };
                if let Some(buf) = state.create_solid_buffer(qh, width, height, color) {
                    surface.attach(Some(&buf), 0, 0);
                    surface.damage_buffer(0, 0, width as i32, height as i32);
                    surface.commit();
                    state.configured_outputs.insert(name, (width, height));
                }
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(output) = state
                    .surface_to_output
                    .get(&surface.id().protocol_id())
                    .cloned()
                {
                    state.active_pointer_output = Some(output.clone());
                    let _ = state.tx.send(ProbeEvent::PointerEnter {
                        output,
                        x: surface_x,
                        y: surface_y,
                    });
                }
            }
            wl_pointer::Event::Leave { .. } => {
                state.active_pointer_output = None;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(output) = state.active_pointer_output.clone() {
                    let _ = state.tx.send(ProbeEvent::PointerMotion {
                        output,
                        x: surface_x,
                        y: surface_y,
                    });
                }
            }
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                if let WEnum::Value(s) = btn_state {
                    let pressed = s == wl_pointer::ButtonState::Pressed;
                    let _ = state.tx.send(ProbeEvent::PointerButton {
                        output: state.active_pointer_output.clone(),
                        button,
                        pressed,
                    });
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Modifiers { mods_depressed, .. } = event {
            let _ = state.tx.send(ProbeEvent::Modifiers {
                depressed: mods_depressed,
            });
        } else if let wl_keyboard::Event::Key {
            key,
            state: key_state,
            ..
        } = event
            && let WEnum::Value(s) = key_state
        {
            let pressed = s == wl_keyboard::KeyState::Pressed;
            let _ = state.tx.send(ProbeEvent::Key { key, pressed });
        }
    }
}

delegate_noop!(ProbeState: ignore wl_compositor::WlCompositor);
delegate_noop!(ProbeState: ignore wl_surface::WlSurface);
delegate_noop!(ProbeState: ignore wl_shm::WlShm);
delegate_noop!(ProbeState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ProbeState: ignore wl_buffer::WlBuffer);
delegate_noop!(ProbeState: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
