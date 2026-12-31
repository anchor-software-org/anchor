# Command line

`anchor` opens the desktop app. `anchor <command>` controls the one that is already running, from a terminal, a script or a keyboard shortcut.

This is off by default. Turn on **Command line** in Anchor's **Settings**. Any program running under your account can then use these commands.

| Command | What it does |
|---|---|
| `anchor status` | Shows the version, connected devices and running streams |
| `anchor devices` | Lists paired devices |
| `anchor send <files>` | Sends files to a device |
| `anchor media play` | Controls what a device is playing: `play`, `pause`, `next` or `previous` |
| `anchor stream start` | Shows this PC's screen on a device |
| `anchor stream stop` | Stops it |
| `anchor settings` | Lists the settings and their values |
| `anchor settings get <name>` | Shows one setting |
| `anchor settings set <name> <value>` | Changes one setting |
| `anchor theme` | Lists the themes and marks the active one |
| `anchor theme apply <id>` | Uses a theme |
| `anchor theme create <name>` | Copies the active theme under a new name and uses the copy |
| `anchor theme set <color> <value>` | Changes a color of the active theme |
| `anchor theme get [id]` | Prints a theme as JSON |
| `anchor theme import <file>` | Adds a theme from a JSON file |
| `anchor theme delete <id>` | Deletes a theme you added |
| `anchor show`, `anchor hide` | Shows or hides the window |
| `anchor quit` | Quits Anchor |

If more than one device is connected, choose one with `--device` and its name, part of its name, or its ID from `anchor devices`:

```sh
anchor send photo.jpg --device tablet
```

`anchor media` doesn't need `--device` if only one device is playing, or if none are and only one is paused. It fails if there is nothing playing or paused. On Android, Anchor needs notification access to see and control media.

## Streams

```sh
anchor stream start --device phone --display HDMI-A-1
```

`start` opens the stream screen on the phone and returns once the picture is there. Without `--display`, it shows the display that was streamed last. A stream that is already running keeps going, and naming another display switches to it. The phone uses the quality chosen in its app.

If Anchor isn't open on the phone, Android usually doesn't let it open by itself. The phone then shows a notification instead, and `start` fails with a message saying so. Tapping the notification within two minutes starts the stream.

`stop` returns once this PC has stopped capturing its screen. Stopping when nothing is streaming isn't an error. Without `--device`, it stops the only stream there is.

`start` needs a version of Anchor on the phone that knows this command. `stop` works with older ones too. The iPhone and iPad app can't be asked to start yet.

## Settings

```sh
anchor settings set encode_fps 30
```

Changes are saved and apply the same way as in the window; some only affect new streams. If a value isn't allowed, the error says what is. **Command line** and **Community extensions** can only be changed in the window.

## Themes

```sh
anchor theme create "My theme"
anchor theme set accent "#88C0D0"
```

A new theme starts with the colors of the active one, and `create` prints its ID. Built-in themes can't be changed, so without `create`, `set` copies the active one first and switches to the copy. Quote the color, as `#` starts a comment in most shells. `anchor theme get` lists the names of the colors, and its output can be saved to a file and imported on another computer. Connected phones get the changes too.

## Scripts

Add `--json` for JSON output. Commands exit with `0` if they worked, `1` if they failed and `2` if they were typed wrong. With `--json`, a failed command prints `{"error": "..."}`.
