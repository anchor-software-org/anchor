# Command line

`anchor` opens the desktop app. `anchor <command>` controls the one that is already running, from a terminal, a script or a keyboard shortcut.

This is off by default. Turn on **Command line** in Anchor's **Settings**. Any program running under your account can then use these commands.

| Command | What it does |
|---|---|
| `anchor status` | Shows the version and connected devices |
| `anchor devices` | Lists paired devices |
| `anchor send <files>` | Sends files to a device and waits until they are sent |
| `anchor media play` | Controls what a device is playing: `play`, `pause`, `next` or `previous` |
| `anchor settings` | Lists the settings and their values |
| `anchor settings get <name>` | Shows one setting |
| `anchor settings set <name> <value>` | Changes one setting |
| `anchor show`, `anchor hide` | Shows or hides the window |
| `anchor quit` | Quits Anchor |

If more than one device is connected, choose one with `--device` and its name, part of its name, or its ID from `anchor devices`:

```sh
anchor send photo.jpg --device tablet
```

`anchor media` doesn't need `--device` if only one device is playing, or if none are and only one is paused. It fails if there is nothing playing or paused. On Android, Anchor needs notification access to see and control media.

## Settings

```sh
anchor settings set link_priority wifi_first
```

Changes are saved and apply the same way as in the window; some only affect new streams. If a value isn't allowed, the error says what is. **Command line** and **Community extensions** can only be changed in the window.

## Scripts

Add `--json` for JSON output. Commands exit with `0` if they worked, `1` if they failed and `2` if they were typed wrong. With `--json`, a failed command prints `{"error": "..."}`.
