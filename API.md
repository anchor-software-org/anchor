# Anchor Core & UI API Boundary Specification

This document defines the target architecture, module boundaries, and public API surfaces for Anchor's **core networking/peer rework** and **desktop UI migration (off Tauri to GPUI)**.

Its purpose is to keep every contributor and agent aligned on **what owns what**, **what is frozen**, and **what gets deleted**, so we don't drift, duplicate abstractions, or rewrite layers twice.

---

## 1. Guiding Principles & Guardrails

1. **Clean break to `anchor/2` (Protocol v2.0) first, then freeze.** Land the v2 wire simplifications (in-band stream headers, single canonical `NodeId`, symmetric `Endpoint` in Rust/Kotlin/Swift) and conformance fixtures as Phase 1, verify Rust ↔ Kotlin interop, and freeze `anchor/2` before building `PeerManager`, `AnchorCore`, and GPUI on top.
2. **Symmetric transport, asymmetric capabilities.** Every device (Linux desktop, Android, iOS) runs the same symmetric transport (`AnchorEndpoint` + `PeerManager`: either side can dial or accept). Feature availability is driven strictly by **advertised capability roles** (e.g., `screen.source` vs `screen.sink`, `camera.source` vs `camera.sink`, `sms.provider` vs `sms.client`), never by connection direction or `DeviceKind`. `DeviceKind` (`Desktop`, `Phone`, `Tablet`) is for UI icons and labels only.
3. **No untyped internal event bus & no `Arc<Mutex<_>>` soup.** Delete `MessageHandler`, `AnchorEvent`, `AnchorMessage::Json`, and string-keyed service routing. Every public handle on `AnchorCore` is a lightweight `Clone` actor handle backed internally by tasks and `watch`/`broadcast` channels — callers and UI code never lock a `Mutex` or manage raw `Arc`s.
4. **Every feature action targets an explicit `PeerId`.** No implicit "the connected phone" or global broadcast toggles. Selecting a peer for screen extension never changes the target for camera, files, clipboard, or SMS.
5. **UI is a thin reactive shell.** The desktop UI (GPUI) holds a handle to `AnchorCore`, reads typed state / subscribes to typed change events, and invokes typed methods. No WebView, no JSON IPC bridge, no `ui_bridge.rs`, and no direct access to sockets, capture threads, or SQLite.
6. **Testable headlessly.** Every networking rule, multi-device failure mode, and feature controller must run in Rust tests without a GUI, compositor, or live phone.

---

## 2. Audit of Current Surface (What Is Being Replaced)

| Current Component | Location | Problem | Target Disposition |
| :--- | :--- | :--- | :--- |
| `MessageHandler` + `AnchorEvent` | `anchor-desktop/src/anchorapp/message_handler.rs`, `event.rs` | Dedicated OS thread routing `AnchorMessage::Json(String)` by string service IDs (`"smsplugin"`, `"foghorn"`, etc.); `AnchorTarget::Device` broadcasts globally | **Delete.** Replace with direct typed method calls & typed broadcast/watch channels. |
| `Plugin` trait + `*_plugin.rs` + `sdk_*.rs` split | `anchor-desktop/src/anchorapp/plugin.rs`, `*_plugin.rs`, `sdk_*.rs` | Each feature is split across two layers (legacy broker thread + SDK binding); `DeviceManager::new` takes 9 `Sdk*Binding` args + `broker_tx` | **Consolidate** into single typed feature services registered on `AnchorCore`. |
| `DeviceManager` + `SdkServer` | `anchor-desktop/src/anchorapp/device/manager.rs`, `sdk_server.rs` | Desktop-only listener; no outgoing dial, no simultaneous-dial tie-breaking, no session generation IDs | **Replace** with symmetric `PeerManager` (dial + listen). |
| `DesktopRuntime` + `DesktopController` | `anchor-desktop/src/app.rs`, `ui_bridge.rs` | Exposes ~15 raw `Arc<Mutex<...>>` handles; `ui_bridge.rs` flattens everything into a monolithic JSON `DesktopState` polled on `"state-dirty"` | **Replace** with `AnchorCore` exposing typed service handles and per-domain reactive state. |
| `tauri_app.rs` + `frontend/` | `anchor-desktop/src/tauri_app.rs`, `anchor-desktop/frontend/` | WebView + Node/Svelte toolchain + ~35 Tauri command wrappers; global `set_streaming(bool)` and `select_output(usize)` | **Replace** with native Rust **GPUI** frontend + `ksni` tray + `rfd` file dialogs. |
| `AnchorPluginWayland` | `anchor-desktop/src/anchorwayland/wayland_plugin.rs` | Single global capture loop tied to `broker_tx` and a single `FrameBroadcaster` | **Keep** capture/encode internals (`screencopy.rs`, `vaapi_encoder.rs`, split-GPU VPP); **wrap** in `DisplayService` supporting independent `(OutputId → PeerId)` sessions. |
| Kotlin `QuicTransport` | `anchor-sdk/kotlin/.../QuicTransport.kt` | Exposes only `connect()`, preventing phone ↔ phone and desktop → phone dialing | **Extend** with `listen()` / `accept()` to match Rust's symmetric `Endpoint`. |
| Android `MessageBroker` | `anchor/app/.../core/MessageBroker.kt` | Same untyped `AnchorMessage.Json` broadcast bus as desktop | **Migrate** incrementally to typed `PeerManager` + feature services after Rust core stabilizes. |

---

## 3. Target Layer Architecture

Dependencies strictly flow **downward**. Lower layers never import or know about higher layers.

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ Layer 4: UI Shells                                                      │
│   Desktop: GPUI (+ ksni tray, rfd dialogs, single-instance lock)        │
│   Android: Jetpack Compose   |   iOS: SwiftUI                           │
│   Owns: layout, rendering, user prompts, OS window/tray lifecycle       │
├─────────────────────────────────────────────────────────────────────────┤
│ Layer 3: AnchorCore & Feature Services                                  │
│   DisplayService · InputService · ClipboardService · FileService        │
│   CameraService · NotificationService · SmsService · MediaService       │
│   CommandService · SystemService                                        │
│   Owns: feature state, persistence (SQLite/settings), platform bridges  │
│         (Wayland capture/input, V4L2, MPRIS, notifications, fs)         │
├─────────────────────────────────────────────────────────────────────────┤
│ Layer 2: PeerManager                                                    │
│   Peer graph · lifecycle · simultaneous-dial resolution · generation    │
│   IDs · candidate address merging · trust/revocation · backoff          │
│   Owns: "one logical active session per authenticated PeerId"           │
├─────────────────────────────────────────────────────────────────────────┤
│ Layer 1: Transport & Session SDK (anchor-sdk/{rust,kotlin,swift})       │
│   Symmetric QUIC Endpoint (dial + listen) · mTLS pin check ·            │
│   ControlEnvelope framing · Capability / Stream / Datagram handles      │
├─────────────────────────────────────────────────────────────────────────┤
│ Layer 0: Wire Protocol (anchor-sdk/protocol/anchor/v2)                  │
│   ALPN `anchor/2` · ANCR 2.0 · in-band StreamHeader · canonical NodeId  │
│   Conformance fixtures · ANFR video datagram framing                    │
└─────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Core Identifiers & Shared Value Types

All layers above Layer 0 share these exact primitives:

```rust
/// 32-byte authenticated peer identity (derived from the peer's public identity key
/// and bound to its pinned TLS certificate fingerprint). Never a hostname or IP.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PeerId(pub [u8; 32]);

/// Monotonic local generation counter for a peer's active session.
/// Every capability/stream/datagram handle carries a SessionGen so stale callbacks
/// from a previous connection can never close or mutate a replacement session.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SessionGen(pub u64);

/// Unique local identifier for a Wayland output (physical or virtual).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct OutputId(pub String);

/// Unique identifier for an active display-extension or mirroring session.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DisplaySessionId(pub u64);

/// Unique identifier for a user-initiated feature operation (clipboard send,
/// file transfer, SMS send, remote command).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct OperationId(pub u64);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum LinkKind {
    /// Preferred over Wi-Fi when both reach the same peer.
    UsbTether = 0,
    LanWifi = 1,
    Overlay = 2,   // Tailscale, WireGuard, etc.
    Manual = 3,    // User-entered IPv4/IPv6 address
    Bluetooth = 4, // Native BT RFCOMM/HFP (future Layer 1 transport)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PeerEndpoint {
    Udp(std::net::SocketAddr),
    BluetoothRfcomm { mac: [u8; 6], channel: u8 },
}

/// Per-capability link routing policy evaluated by `PeerManager` (Layer 2).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LinkPreference {
    /// Pick the highest-priority active link (UsbTether → LanWifi → Overlay → Manual → Bluetooth).
    #[default]
    Fastest,
    /// Require a QUIC/IP link (screen sharing, camera, bulk files).
    QuicOnly,
    /// Prefer Bluetooth when available (e.g. call audio / HFP coordination), falling back to QUIC.
    PreferBluetooth,
    /// Pin strictly to a Bluetooth link.
    BluetoothOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAddress {
    pub endpoint: PeerEndpoint,
    pub kind: LinkKind,
    pub last_seen_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PeerConnectionState {
    Offline,
    Connecting,
    Authenticating,
    Connected { gen: SessionGen, active_link: LinkKind },
    Disconnected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrustState {
    Untrusted,
    PairingPending,
    Trusted,
    Revoked,
}

/// Observable lifecycle for non-trivial feature operations.
/// "Bytes written to socket" must never be reported as `Completed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationState {
    Queued,
    Sent,
    Accepted,
    Completed,
    Failed { reason: String },
    /// Connection dropped after send before remote acknowledgment arrived.
    /// Non-idempotent actions (SMS, commands) must surface this and never auto-retry.
    OutcomeUnknown,
}
```

---

## 5. Layer 0 & Layer 1: `anchor/2` Wire Protocol & Symmetric SDK Boundary

**Locations:** `anchor-sdk/protocol/anchor/v2`, `anchor-sdk/rust`, `anchor-sdk/kotlin`, `anchor-sdk/swift`

### `anchor/2` Wire Changes (Clean Break from `anchor/1`)
- **ALPN & preface:** TLS ALPN `anchor/2`; control stream preface `ANCR` + `major=2` + `minor=0`. No `anchor/1` fallback.
- **In-band stream headers (replaces `StreamOpen` / `StreamOpened` / `StreamClose`):**
  - Remove `StreamOpen`, `StreamOpened`, and `StreamClose` from `ControlEnvelope`, and remove `quic_stream_id` from the wire contract.
  - Every newly opened data QUIC bidirectional stream begins with:
    `unsigned-varint length + StreamHeader { capability_session_id: uint64, payload_type_url: string }` followed immediately by application bytes (0 extra RTT, no cross-stream ordering race, and cleanly compatible with Apple `Network.framework`).
  - If `capability_session_id` is not open or `payload_type_url` was not advertised, the receiver immediately resets the QUIC stream with a protocol error code. QUIC FIN / RESET is the sole stream completion/rejection signal.
- **Single canonical identity (`NodeId`):** Remove legacy `inviter_device_id` and `approver_device_id` UUID strings from `pairing.proto`. The 32-byte `NodeId` (paired with the pinned leaf TLS certificate) is the sole peer identifier across pairing, discovery, and storage.
- **Keep unchanged:** Mutual-TLS certificate pinning, pairing transcript hash + local SAS derivation, odd/even `CapabilityOpen` session IDs, `DatagramFlowOpen`/`DatagramFlowOpened`, `ANFR` datagram framing, and the 10 capability payload schemas.

### Layer 1 SDK Responsibilities
- **Pluggable symmetric transports** under one `Session` + `ControlEnvelope` contract:
  - **QUIC transport (implemented):** both `connect(addr, expected_pin)` and `listen(bind_addr)` on every supported platform (Rust/Quinn, Kotlin/MsQuic, Swift/`Network.framework`), supporting reliable streams + unreliable datagrams.
  - **Bluetooth transport (future slot):** native RFCOMM + TLS 1.3 (same pinned leaf cert, same `ANCR 2.0` control framing, `supports_datagrams = false`) plus HFP MAC coordination for call audio — plugs into Layer 1 without changing Layers 2–4.
- Mutual-TLS certificate verification against the host's pinned-peer store (never trusting claimed `node_id` or display name).
- `ANCR` preface + length-delimited `ControlEnvelope` framing (1 MiB hard cap enforced before allocation) and in-band `StreamHeader` framing on data streams.
- Explicit `SessionHello` / `SessionReady` handshake and `PairingHello` isolation (pairing connections cannot open capabilities).
- Capability session, reliable bidirectional stream, and datagram flow handles with observable backpressure (bounded queues; send failures are returned, never silently dropped).

### Explicitly Out of Scope for Layer 1
- mDNS / USB discovery
- Reconnect policy or backoff timers
- Simultaneous-dial tie-breaking
- Trust-store file format or UI pairing prompts
- Feature business logic

---

## 6. Layer 2: `PeerManager` Boundary

**Location:** New crate or module `anchor-peer` (or `anchor-sdk/rust/src/peer_manager.rs`), mirrored in Kotlin/Swift.

`PeerManager` sits directly above Layer 1 and owns the **device graph and connection lifecycle**. Features never manage sockets, IP addresses, or reconnect loops.

### Platform Adapter Traits (Injected for Production & Deterministic Testing)

```rust
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
    fn sleep(&self, dur: std::time::Duration) -> BoxFuture<'_, ()>;
}

pub trait TrustStore: Send + Sync {
    fn local_identity(&self) -> &LocalIdentity;
    fn trust_state(&self, peer: &PeerId) -> TrustState;
    fn pinned_cert_der(&self, peer: &PeerId) -> Option<Vec<u8>>;
    fn save_trusted_peer(&self, record: TrustedPeerRecord) -> Result<(), StoreError>;
    fn revoke_peer(&self, peer: &PeerId) -> Result<(), StoreError>;
    fn list_trusted(&self) -> Vec<TrustedPeerRecord>;
}

pub trait DiscoverySource: Send + Sync {
    /// Emits address candidates from mDNS, USB UDP probe (5028), or manual entry.
    fn subscribe(&self) -> broadcast::Receiver<DiscoveryEvent>;
}
```

### Public `PeerManager` Surface (`PeersHandle`)

One logical `PeerId` may hold **multiple concurrent transport links** (e.g., a `Quic` link over Wi-Fi/USB *and* a `Bluetooth` link simultaneously), all authenticated to the same pinned certificate. `unpair(peer)` revokes trust and closes *all* active links to that peer.

```rust
// Cheap-to-clone actor handle — zero Arc<Mutex<_>> exposed.
impl PeersHandle {
    /// Current snapshot of all known (trusted + discovered) peers.
    pub fn peers(&self) -> Vec<PeerSnapshot>;
    pub fn peer(&self, id: PeerId) -> Option<PeerSnapshot>;
    pub fn watch(&self) -> watch::Receiver<Vec<PeerSnapshot>>;

    /// Subscribe to peer lifecycle, capability catalog, and pairing request events.
    pub fn subscribe(&self) -> broadcast::Receiver<PeerEvent>;

    /// Pairing lifecycle (works over QR/mDNS or a raw IPv4/IPv6 address, in either direction).
    pub async fn pair_address(&self, addr: std::net::SocketAddr) -> Result<PairingOutcome, PeerError>;
    pub async fn respond_to_pairing(&self, pairing_id: u64, accept: bool) -> Result<(), PeerError>;
    pub async fn unpair(&self, peer: PeerId) -> Result<(), PeerError>;

    /// Connection & address lifecycle.
    pub async fn connect(&self, peer: PeerId) -> Result<SessionGen, PeerError>;
    pub async fn disconnect(&self, peer: PeerId) -> Result<(), PeerError>;
    pub async fn record_address(&self, peer: PeerId, endpoint: PeerEndpoint, kind: LinkKind) -> Result<(), PeerError>;

    /// Resolve the best active session for a peer honoring a capability's `LinkPreference`
    /// (`Fastest`, `QuicOnly`, `PreferBluetooth`, `BluetoothOnly`).
    pub async fn session_for(&self, peer: PeerId, pref: LinkPreference) -> Result<Option<(SessionGen, Session)>, PeerError>;
}
```

### Mandatory `PeerManager` Invariants ("Nasty Cases")

| Scenario | Required Behavior |
| :--- | :--- |
| **Simultaneous dialing** (A dials B while B dials A) | Both sides authenticate, then apply the same deterministic tie-breaker (e.g., lexicographically smaller `PeerId` keeps its outbound connection) before exposing the session to features. Losing connection closes cleanly. |
| **Stale session events** | Every handle and callback carries `SessionGen`. Events from `gen < current_gen` are ignored and cannot close or mutate the active session. |
| **Multiple addresses for one peer** | Wi-Fi, USB tether, IPv4, and IPv6 endpoints merge into one `PeerSnapshot`'s candidate list (never duplicate peers). Prefer `UsbTether` over `LanWifi` on new dials/reconnects. |
| **Stale discovery address** | Dial attempts have a strict timeout budget so fallback candidates are tried and the UI never hangs in `Connecting`. |
| **Live unpair / revocation** | Immediately revokes trust, closes active sessions, invalidates all capability handles, and rejects future connections. Discovery can never re-trust a revoked peer. |
| **Slow or misbehaving peer** | Per-peer bounded send/receive queues and stream limits. One stalled or malformed peer is closed without affecting any other peer's session or latency. |
| **Disconnect** | Immediately fails pending requests, invalidates handles, and emits `PeerEvent::Disconnected { peer, gen }` so features release resources (held input keys, camera streams, incomplete transfers). Reconnect uses bounded backoff with jitter. |

---

## 7. Layer 3: `AnchorCore` & Typed Feature Services

**Location:** `anchor-desktop/src/core/` (or workspace crate `anchor-core`).

`AnchorCore` is the single composition root that replaces `AnchorAppInstance`, `DesktopRuntime`, `MessageHandler`, and `ui_bridge.rs`.

```rust
#[derive(Clone)]
pub struct AnchorCore {
    // Cheap-to-clone actor handles — no Arc<Mutex<_>> exposed to callers or UI.
    pub peers: PeersHandle,
    pub display: DisplayHandle,
    pub input: InputHandle,
    pub clipboard: ClipboardHandle,
    pub files: FilesHandle,
    pub camera: CameraHandle,
    pub notifications: NotificationsHandle,
    pub sms: SmsHandle,
    pub media: MediaHandle,
    pub commands: CommandsHandle,
    pub system: SystemHandle,
}
```

Each service owns:
- Its own **typed state** (exposed via `watch::Receiver<T>` or snapshot getters + change notifications).
- Its own **capability registration** and **`LinkPreference`** with `PeersHandle` (e.g., `Display`/`Camera` use `LinkPreference::QuicOnly`, `Clipboard`/`Sms`/`Files`/`Media`/`Notifications`/`Commands` use `LinkPreference::Fastest`, and future `Calls`/HFP audio uses `LinkPreference::PreferBluetooth`).
- Its own **disconnect & recovery policy** (explicitly documented below).

### 7.1 `DisplayService` (Screen Extension & Mirroring)
Replaces the global `set_streaming(bool)` + `select_output(usize)` model with explicit per-peer bindings.

```rust
pub enum DisplayMode {
    Mirror { output: OutputId },
    Extend { width: u32, height: u32, refresh_mhz: Option<u32> },
}

pub struct DisplaySession {
    pub id: DisplaySessionId,
    pub peer: PeerId,
    pub output: OutputId,
    pub mode: DisplayMode,
    pub state: DisplaySessionState, // Starting | Live | Disconnected | Error(String)
    pub metrics: Option<CaptureMetrics>,
}

impl DisplayService {
    pub fn outputs(&self) -> Vec<OutputInfo>;
    pub fn sessions(&self) -> Vec<DisplaySession>;
    pub fn subscribe(&self) -> watch::Receiver<DisplayState>;

    /// Bind a specific output (or newly created virtual display) to a specific peer.
    /// Verifies the peer advertises screen-receive capability before creating outputs.
    pub async fn start_session(&self, peer: PeerId, mode: DisplayMode) -> Result<DisplaySessionId, DisplayError>;
    pub async fn stop_session(&self, id: DisplaySessionId) -> Result<(), DisplayError>;

    /// Explicit virtual output management (Sway today; extensible to other compositors).
    pub async fn remove_virtual_output(&self, output: &OutputId) -> Result<(), DisplayError>;

    /// Optional local preview frame handle (zero-copy or RGBA buffer for GPUI; no base64/data-URL).
    pub fn set_preview_enabled(&self, session: DisplaySessionId, enabled: bool);
    pub fn latest_preview_frame(&self, session: DisplaySessionId) -> Option<Arc<PreviewFrame>>;
}
```

**Recovery & Multi-Device Rules:**
- Multiple independent sessions (`virtual output A → Phone A`, `virtual output B → Phone B`) can run concurrently.
- If `Phone B` disconnects, session B transitions to `Disconnected`; it **never** retargets `Phone A`, and stopping A leaves B unaffected.
- On reconnect, discard stale frames, renegotiate encoder params, and request a fresh IDR keyframe.

### 7.2 `InputService`
- Bound to a `(PeerId, DisplaySessionId)` or explicit target output.
- On `PeerEvent::Disconnected`, immediately releases all held pointer buttons and keyboard keys so nothing gets stuck down.

### 7.3 `ClipboardService`
```rust
impl ClipboardService {
    pub fn history(&self) -> Vec<ClipboardItem>;
    pub fn subscribe(&self) -> watch::Receiver<ClipboardState>;

    /// Explicit send to one or more selected peers. Returns an OperationId for dedup/status.
    pub async fn send_text(&self, text: String, targets: &[PeerId]) -> Result<OperationId, ClipboardError>;
    pub async fn send_history_item(&self, hash: &str, targets: &[PeerId]) -> Result<OperationId, ClipboardError>;
    pub fn copy_to_local(&self, hash: &str) -> Result<(), ClipboardError>;
    pub fn clear_history(&self);
}
```
**Rules:**
- Receiving a clipboard item from a peer applies it locally once and **never** triggers forwarding to other peers (prevents 3+ device loops).
- Suppress duplicate application by `OperationId` within a bounded retention window.

### 7.4 `FileService`
```rust
impl FileService {
    pub fn transfers(&self) -> Vec<TransferRecord>;
    pub fn shared_folder(&self) -> PathBuf;
    pub fn set_shared_folder(&self, path: PathBuf) -> Result<(), FileError>;
    pub fn subscribe(&self) -> watch::Receiver<FileState>;

    pub async fn send_files(&self, peer: PeerId, paths: Vec<PathBuf>) -> Result<Vec<OperationId>, FileError>;
    pub async fn cancel_transfer(&self, id: OperationId) -> Result<(), FileError>;
    pub fn clear_history(&self);
}
```
**Rules:**
- Incoming files write to a temp file (`.anchor-incoming-*`) and are published only after size + integrity verification.
- Interrupted transfers transition cleanly to `Failed`; never publish a partial file as complete.

### 7.5 `CameraService`
```rust
impl CameraService {
    pub fn state(&self) -> CameraState;
    pub fn subscribe(&self) -> watch::Receiver<CameraState>;

    pub async fn setup_loopback(&self, retry: bool) -> Result<PathBuf, CameraError>;
    pub fn set_source_peer(&self, peer: Option<PeerId>);
    pub async fn set_stream_params(&self, peer: PeerId, fps: u32, bitrate_kbps: u32) -> Result<(), CameraError>;
    pub async fn set_zoom(&self, peer: PeerId, value: f32) -> Result<(), CameraError>;
    pub async fn set_exposure(&self, peer: PeerId, value: i32) -> Result<(), CameraError>;
    pub async fn set_torch(&self, peer: PeerId, enabled: bool) -> Result<(), CameraError>;
    pub async fn switch_lens(&self, peer: PeerId) -> Result<(), CameraError>;
}
```

### 7.6 `NotificationService`
- Stores notifications tagged with `source_peer: PeerId`.
- `list(filter: Option<PeerId>)`, `dismiss(id)`, `clear(peer: Option<PeerId>)`, `icon_bytes(icon_key) -> Option<Arc<[u8]>>` (raw image bytes for GPUI, no base64 data URLs).

### 7.7 `SmsService`
- All threads and sends are scoped to `peer: PeerId`.
- `threads(peer: PeerId)`, `messages(peer: PeerId, thread_id: i64)`, `contact_photo_bytes(peer: PeerId, thread_id: i64)`, `send(peer: PeerId, thread_id: i64, body: String) -> Result<OperationId, SmsError>`, `clear_cache(peer: Option<PeerId>)`.
- **Rule:** Never auto-retry `send` after a disconnect; if the link drops before acknowledgment, report `OperationState::OutcomeUnknown`.

### 7.8 `MediaService`
- `local_media()`, `remote_media(peer: PeerId)`, `send_command(target: MediaTarget, cmd: MediaCommand)` where `MediaTarget` is `Local` or `Peer(PeerId)`.

### 7.9 `CommandService`
- Local saved commands CRUD (`list`, `create`, `update`, `delete`), plus `run_local(id)` and `run_remote(peer: PeerId, id) -> Result<OperationId, CommandError>`.
- **Rule:** Never auto-retry remote command execution after an ambiguous disconnect (`OperationState::OutcomeUnknown`).

### 7.10 `SystemService`
- Exposes compositor/environment capability flags (`screen_sharing`, `pointer_input`, `keyboard_input`, `virtual_displays`), structured log ring (`LogBuffer`), and typed `Settings` read/write.

---

## 8. Layer 4: Desktop UI Shell Boundary (GPUI Migration)

**Location:** `anchor-desktop/src/ui/` (replacing `tauri_app.rs`, `ui_bridge.rs`, and `anchor-desktop/frontend/`).

### What the GPUI Shell Owns
- Application window, views, navigation, themes, and keyboard shortcuts.
- System tray integration (`ksni` / StatusNotifierItem on Wayland: Show / Quit).
- Single-instance desktop activation (Unix domain socket / lockfile in `$XDG_RUNTIME_DIR`).
- Native file/folder pickers (`rfd`).
- Rendering `PreviewFrame`, notification icons, and contact photos directly from in-memory bytes (no base64 encoding or WebView IPC).
- **Action-specific device pickers:** each feature view (Screen Extension, Camera, Files, Clipboard, SMS, Media) selects its own `PeerId` independently and disables peers that don't advertise the required capability.

### What the GPUI Shell Must Never Do
- Import `quinn`, `rustls`, `wayland-client`, `ffmpeg`, `rusqlite`, or `anchor-sdk` wire types directly.
- Serialize internal state to JSON to talk to `AnchorCore`.
- Mutate backend state except by calling methods on `AnchorCore` services.
- Silently retarget an active session when the user changes a dropdown selection in a form.

---

## 9. Testing & Verification Boundaries

Every layer has an explicit test target before shipping:

| Layer | Test Type | What It Must Prove |
| :--- | :--- | :--- |
| **Layer 0** | Conformance fixtures (`anchor-sdk/protocol/fixtures/v2`) | Byte-exact cross-language protobuf, `ANCR 2.0` framing, and in-band `StreamHeader` (accepted & rejected cases). |
| **Layer 1** | SDK transport tests (`anchor-sdk/rust`, `kotlin`, `swift`) | Symmetric dial/listen, mTLS pin rejection, bounded queues, stream/datagram backpressure. |
| **Layer 2** | Deterministic `PeerManager` tests (fake `Clock`, fake `DiscoverySource`, fake transport) | Simultaneous dialing convergence, stale `SessionGen` ignored, candidate merging, backoff/jitter, live revocation, bounded per-peer queues. |
| **Layer 2+1** | Real QUIC + `tc netem` / Linux network namespaces | Packet loss, delay, reordering, bandwidth limits, Wi-Fi ↔ USB failover, control latency under video + file load. |
| **Layer 3** | Headless `AnchorCore` integration tests | Multi-device display routing (`Output A → Peer A`, `Output B → Peer B`, disconnect B never affects A), clipboard loop prevention across 3 peers, file temp/hash integrity, SMS/command `OutcomeUnknown` (zero duplicate execution). |
| **Cross-platform** | 2 Android + 2 Linux acceptance suite | Direct phone ↔ phone and computer ↔ computer sessions; taking one computer offline preserves unrelated sessions. |

---

## 10. Delivery Sequence & Change Control

### Delivery Sequence (Strict Phase Gates)
1. **Phase 1 — `anchor/2` Protocol & Symmetric SDKs:** Define `anchor/v2` schemas + conformance fixtures (in-band `StreamHeader`, single `NodeId`), implement in Rust + Kotlin (including Kotlin `listen()`/`accept()`), verify Rust ↔ Kotlin mTLS QUIC interop, then **freeze `anchor/2`**.
2. **Phase 2 — `PeerManager` & Network Test Harness:** Implement Layer 2 with injectable `Clock`/`TrustStore`/`DiscoverySource`, prove all nasty-case invariants in deterministic unit tests + real QUIC + `tc netem` scenarios.
3. **Phase 3 — `AnchorCore` & Typed Feature Services:** Replace `MessageHandler`, `DesktopRuntime`, `*_plugin.rs`, `sdk_*.rs`, and `ui_bridge.rs` with typed services; prove multi-device display routing (`Output A → Peer A`, `Output B → Peer B`) and per-feature recovery headlessly.
4. **Phase 4 — GPUI Desktop Shell:** Build the native GPUI frontend (+ `ksni` tray, `rfd` dialogs, single-instance lock) directly on `AnchorCore`, then delete Tauri + Svelte frontend.

### Frozen (Do Not Rewrite Without Explicit Scope Change)
- `anchor-sdk/protocol/anchor/v2/*.proto` and `fixtures/v2/` (frozen once Phase 1 passes interop)
- `anchor-desktop/src/anchorwayland/vaapi_encoder.rs` (split-GPU VPP, DMA-BUF zero-copy, BT.709, low-latency tuning)
- `anchor-desktop/src/anchorwayland/screencopy.rs`
- `anchor-sdk/rust/src/video_frame.rs` (`ANFR` fragmentation + XOR parity codec)

### Scheduled for Deletion Once Replaced
- `anchor-sdk/protocol/anchor/v1/` (once all platforms cut over to `anchor/2`)
- `anchor-desktop/src/anchorapp/message_handler.rs`
- `anchor-desktop/src/anchorapp/event.rs`
- `anchor-desktop/src/anchorapp/plugin.rs`
- `anchor-desktop/src/anchorapp/sdk_*.rs` (merged into Layer 3 feature services)
- `anchor-desktop/src/ui_bridge.rs`
- `anchor-desktop/src/tauri_app.rs`
- `anchor-desktop/frontend/` and `anchor-desktop/tauri.conf.json`
