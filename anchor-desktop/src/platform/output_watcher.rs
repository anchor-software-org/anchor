//! Live output topology watcher for Wayland (`wl_output` / `zxdg_output_v1`)
//! and XDG Desktop Portal (`PortalSessionManager::subscribe_outputs()`).
//!
//! Pushes live hotplug additions, removals, and mode changes directly into
//! `core.display.set_outputs(...)` so `DisplayHandle` stays authoritative and
//! immediately stops streams targeting unplugged outputs.

use std::{collections::HashMap, sync::Arc, thread};

use anchor_core::{AnchorCore, OutputId, OutputInfo};
use tokio::runtime::Handle as TokioHandle;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};

use crate::platform::{capabilities::OutputChoice, portal::PortalSessionManager};

pub fn spawn(
    core: AnchorCore,
    rt: TokioHandle,
    choice: OutputChoice,
    portal_manager: Option<Arc<PortalSessionManager>>,
) {
    match choice {
        OutputChoice::Sway | OutputChoice::Hyprland | OutputChoice::WaylandReadOnly => {
            spawn_wayland_watcher(core, rt);
        }
        OutputChoice::Portal => {
            if let Some(mgr) = portal_manager {
                spawn_portal_watcher(core, rt, mgr);
            }
        }
        OutputChoice::Null => {}
    }
}

fn spawn_portal_watcher(
    core: AnchorCore,
    rt: TokioHandle,
    portal_manager: Arc<PortalSessionManager>,
) {
    rt.spawn(async move {
        let mut rx = portal_manager.subscribe_outputs();
        let initial = rx.borrow().clone();
        if !initial.is_empty() {
            core.display.set_outputs(initial).await;
        }
        while rx.changed().await.is_ok() {
            let outputs = rx.borrow().clone();
            core.display.set_outputs(outputs).await;
        }
    });
}

fn spawn_wayland_watcher(core: AnchorCore, rt: TokioHandle) {
    thread::Builder::new()
        .name("anchor-output-watcher".into())
        .spawn(move || {
            let Ok(conn) = Connection::connect_to_env() else {
                log::warn!("output_watcher: failed to connect to Wayland display");
                return;
            };
            let display = conn.display();
            let mut queue = conn.new_event_queue::<WatcherState>();
            let qh = queue.handle();
            let _registry = display.get_registry(&qh, ());

            let mut state = WatcherState::default();
            // Initial roundtrips bind wl_output + zxdg_output_manager_v1 and receive initial properties.
            if queue.roundtrip(&mut state).is_err()
                || queue.roundtrip(&mut state).is_err()
                || queue.roundtrip(&mut state).is_err()
            {
                log::warn!("output_watcher: initial Wayland roundtrip failed");
                return;
            }

            let mut last_published = state.snapshot();
            if !last_published.is_empty() {
                let d = core.display.clone();
                let snap = last_published.clone();
                rt.spawn(async move {
                    d.set_outputs(snap).await;
                });
            }

            loop {
                state.dirty = false;
                if let Err(err) = queue.blocking_dispatch(&mut state) {
                    log::warn!("output_watcher: Wayland dispatch ended: {err}");
                    break;
                }
                if state.dirty {
                    let snap = state.snapshot();
                    if snap != last_published {
                        last_published = snap.clone();
                        let d = core.display.clone();
                        rt.spawn(async move {
                            d.set_outputs(snap).await;
                        });
                    }
                }
            }
        })
        .ok();
}

#[derive(Clone, Debug, Default)]
struct TrackedOutput {
    global_name: u32,
    name: String,
    mode_width: u32,
    mode_height: u32,
    logical_width: u32,
    logical_height: u32,
    refresh_mhz: u32,
    done_seen: bool,
}

#[derive(Default)]
struct WatcherState {
    xdg_manager: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1>,
    outputs: HashMap<u32, TrackedOutput>,
    output_objects: HashMap<u32, WlOutput>,
    global_to_wl: HashMap<u32, u32>,
    xdg_to_wl: HashMap<u32, u32>,
    dirty: bool,
}

impl WatcherState {
    fn snapshot(&self) -> Vec<OutputInfo> {
        let mut entries: Vec<&TrackedOutput> = self
            .outputs
            .values()
            .filter(|o| o.done_seen && !o.name.is_empty() && (o.mode_width > 0 || o.logical_width > 0))
            .collect();
        entries.sort_by_key(|o| o.global_name);
        entries
            .into_iter()
            .map(|o| {
                let width = if o.mode_width > 0 {
                    o.mode_width
                } else {
                    o.logical_width
                };
                let height = if o.mode_height > 0 {
                    o.mode_height
                } else {
                    o.logical_height
                };
                let refresh_mhz = if o.refresh_mhz > 0 {
                    o.refresh_mhz
                } else {
                    60_000
                };
                OutputInfo {
                    id: OutputId(o.name.clone()),
                    name: o.name.clone(),
                    width,
                    height,
                    refresh_mhz,
                    is_virtual: o.name.starts_with("HEADLESS-"),
                }
            })
            .collect()
    }
}

impl Dispatch<WlRegistry, ()> for WatcherState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_output" => {
                    let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, ());
                    let wl_id = output.id().protocol_id();
                    state.global_to_wl.insert(name, wl_id);
                    state.outputs.insert(
                        wl_id,
                        TrackedOutput {
                            global_name: name,
                            refresh_mhz: 60_000,
                            ..TrackedOutput::default()
                        },
                    );
                    if let Some(mgr) = state.xdg_manager.as_ref() {
                        let xdg = mgr.get_xdg_output(&output, qh, ());
                        state.xdg_to_wl.insert(xdg.id().protocol_id(), wl_id);
                    }
                    state.output_objects.insert(wl_id, output);
                }
                "zxdg_output_manager_v1" => {
                    let mgr = registry
                        .bind::<zxdg_output_manager_v1::ZxdgOutputManagerV1, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        );
                    for (&wl_id, output) in &state.output_objects {
                        let xdg = mgr.get_xdg_output(output, qh, ());
                        state.xdg_to_wl.insert(xdg.id().protocol_id(), wl_id);
                    }
                    state.xdg_manager = Some(mgr);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(wl_id) = state.global_to_wl.remove(&name) {
                    state.outputs.remove(&wl_id);
                    state.output_objects.remove(&wl_id);
                    state.xdg_to_wl.retain(|_, v| *v != wl_id);
                    state.dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for WatcherState {
    fn event(
        state: &mut Self,
        proxy: &WlOutput,
        event: wl_output::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let wl_id = proxy.id().protocol_id();
        let Some(entry) = state.outputs.get_mut(&wl_id) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => {
                entry.name = name;
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                let is_current = matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current));
                if is_current || entry.mode_width == 0 {
                    entry.mode_width = width.max(0) as u32;
                    entry.mode_height = height.max(0) as u32;
                    if refresh > 0 {
                        entry.refresh_mhz = refresh as u32;
                    }
                }
            }
            wl_output::Event::Done => {
                entry.done_seen = true;
                state.dirty = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, ()> for WatcherState {
    fn event(
        state: &mut Self,
        proxy: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let xdg_id = proxy.id().protocol_id();
        let Some(&wl_id) = state.xdg_to_wl.get(&xdg_id) else {
            return;
        };
        let Some(entry) = state.outputs.get_mut(&wl_id) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::Name { name } => {
                if entry.name.is_empty() {
                    entry.name = name;
                }
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                entry.logical_width = width.max(0) as u32;
                entry.logical_height = height.max(0) as u32;
            }
            zxdg_output_v1::Event::Done => {
                entry.done_seen = true;
                state.dirty = true;
            }
            _ => {}
        }
    }
}

delegate_noop!(WatcherState: ignore zxdg_output_manager_v1::ZxdgOutputManagerV1);
