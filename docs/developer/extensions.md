# Extensions and Custom Capabilities

Anchor separates protocol/transport (`anchor-sdk`), stateful runtime (`anchor-core`), and UI shells (`anchor-desktop`, Android `app`). There are two ways to extend Anchor:

1. **Local out-of-process extensions (`org.anchor.ui@1`):** Drop a script or binary + `manifest.json` into `~/.config/anchor/extensions/<folder>/`. Anchor renders your declarative UI natively in Desktop (GPUI) and Android (Jetpack Compose) with zero recompilation.
2. **Custom protocol capabilities (`CapabilityProvider` / `anchor-sdk`):** Build a standalone Rust, Kotlin, or Swift app speaking custom protobuf records over Anchor's authenticated mTLS QUIC transport.

---

## 1. Local Out-of-Process Extensions (`org.anchor.ui@1`)

### Installing community extensions

In Anchor Desktop, open **Extensions**, then **Browse**, and click **Turn on community extensions**. This is off by default, and Anchor doesn't contact GitHub for extensions until you turn it on. It then lists the extensions in [anchor-software-org/extensions](https://github.com/anchor-software-org/extensions), each with an **Install** button. Type to search by name, author or description.

The list pins one version, a whole number such as `3`, and SHA-256 checksum per extension. Anchor downloads `<id>-<cpu>.tar.gz` (or `<id>-any.tar.gz`) from the extension's GitHub release and refuses it if the checksum differs. New installs start disabled. While community extensions are on, Anchor checks the list for updates when it starts and when you open the Extensions page. It never installs an update by itself. Folders you added yourself are never replaced or removed.

To try a local list, run a debug build with `ANCHOR_COMMUNITY_SOURCE=http://127.0.0.1:<port>`. Anchor reads `/extensions.json` and `/<owner>/<repo>/releases/download/<version>/` from it.

### Installing from a folder

Open **Extensions**, click **Install from folder**, and choose the folder that has `manifest.json` in it. Anchor copies it, leaving out hidden files, `target/` and `dist/`. Choose the same folder again to replace the copy after a change.

### Directory layout

```text
~/.config/anchor/extensions/my-extension/
├── manifest.json
├── icon.png          # optional custom PNG icon (<= 64 KiB)
└── main.py           # any executable (Python, Go, Rust, Node, shell, etc.)
```

### `manifest.json`

```json
{
  "id": "com.example.blelight",
  "name": "Desk Lamp",
  "description": "Control Bluetooth LE desk lamp",
  "icon": "icon.png",
  "exec": ["python3", "-u", "main.py"]
}
```

- **`id`:** ASCII alphanumerics, `.`, `-`, `_`. Must not start with `org.anchor.` (reserved for built-in Anchor capabilities).
- **`icon`:** Either a relative `.png` filename inside the extension directory (validated PNG header, `<= 64 KiB`, no `..` path traversal) or a semantic icon name (`lightbulb`, `bolt`, `bluetooth`, `sliders`, `terminal`, `music`, `bell`, `camera`, `monitor`, `wifi`, `globe`, `folder`, `palette`).
- **`exec`:** Command and arguments. Relative paths containing `/` (such as `./run.sh`) resolve inside the extension folder; bare names (such as `python3`) resolve via `PATH` with working directory set to the extension folder.

### Security and fault isolation

- **Explicit opt-in:** Discovered extensions start disabled and never auto-run until enabled in Anchor Desktop (**Extensions -> Enable**).
- **No public IPC socket:** Anchor spawns each enabled extension with private `stdin`/`stdout`/`stderr` pipes (`kill_on_drop(true)`). Other local processes cannot connect to or spoof an extension.
- **Crash isolation:** Non-zero exits capture the last 40 lines of `stderr`, surface an error card with a **Restart** button, and apply exponential backoff (`1s -> 2s -> 5s -> 15s`, pausing at `CrashLoop` after 5 crashes in 60s) without affecting Anchor or peer QUIC sessions.
- **Validation:** Every `UiTree` is validated against max depth (`16`), max nodes (`500`), and max encoded size (`256 KiB`).

### NDJSON `stdio` protocol

**Extension -> Anchor (`stdout`, one JSON object per line):**
- Render UI: `{"type":"ui","tree":{ ... }}`
- Toast message: `{"type":"toast","tone":"danger","message":"Device unreachable"}`
- Vibrate the phone: `{"type":"haptic","effect":"heavy"}`. It only plays while the extension is on the phone's screen.

**Anchor -> Extension (`stdin`, one JSON object per line):**
- Startup: `{"type":"init","extension_id":"com.example.blelight"}`
- User interaction:
  - Button: `{"type":"event","action_id":"preset_warm","click":true}`
  - Toggle: `{"type":"event","action_id":"power","toggle":false}`
  - Slider: `{"type":"event","action_id":"brightness","slider":75.0}`
  - Select: `{"type":"event","action_id":"bulb","select":"EC:16:8B:71:8C:F7"}`
  - TextInput: `{"type":"event","action_id":"query","text":"hello"}`

### Supported `UiNode` types

- **Layouts:** `vstack` (`gap`, `children`), `hstack` (`gap`, `children`), `grid` (`columns`, `gap`, `children`), `card` (`title`, `subtitle`, `children`)
- **Display:** `text` (`text`, `emphasis`: `title|subtitle|body|caption|mono`, `tone`), `badge` (`text`, `tone`), `progress` (`label`, `value` `0.0..1.0`, `tone`), `metric` (`label`, `value`, `unit`, `tone`, `size`), `divider`
- **Controls:** `button` (`id`, `label`, `icon`, `tone`, `disabled`, `size`: `default|large|extra_large`, `haptic`), `toggle` (`id`, `label`, `checked`, `disabled`), `slider` (`id`, `label`, `min`, `max`, `step`, `value`, `unit`, `optimistic`, `disabled`), `select` (`id`, `label`, `options`, `selected`, `disabled`), `text_input` (`id`, `label`, `placeholder`, `value`, `submit_label`, `disabled`)
- **Size:** `default`, `large` or `extra_large`, for buttons and metrics. On the phone, `large` and `extra_large` buttons fill the width they're given and are much taller. Use `extra_large` for the one button people press without looking, or the one number they read at a glance. Older versions of Anchor ignore `size`.
- **Haptics:** `tick`, `click`, `heavy` or `double`. Give a button a `haptic` to feel it on press; buttons don't vibrate otherwise. People can turn all vibration off in the phone's settings.
- **Semantic tones:** `default`, `primary`, `success`, `warning`, `danger`, `muted` (mapped to the user's active Anchor theme on both Desktop and Android).

---

## 2. Custom Protocol Capabilities (`CapabilityProvider` / `anchor-sdk`)

For standalone apps or Rust integrations that need custom binary/protobuf records or QUIC datagrams:

1. **Rust (`anchor-core`):** Implement `anchor_core::CapabilityProvider`, register it in `CapabilityRegistry`, and start the node with `AnchorCore::start_with_providers(...)`. Open peer capabilities with `anchor_core::open_peer_capability(...)`. See `anchor-core/tests/custom_capabilities.rs` for a complete end-to-end mTLS QUIC example.
2. **Kotlin / Android (`anchor-sdk`):** Check `session.peer.advertises(endpointId, name, major)` or call `session.openCapabilityIfAdvertised(endpointId, name, major)` on `AnchorSession`.
