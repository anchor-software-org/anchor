# Media controls and remote commands

Anchor lets you control media playback across your phone and desktop, and run saved Linux shell commands from your phone.

## Control media playback

![Now playing card with square album artwork and transport controls](../assets/gallery/desktop-media.png)

### Before you start

- Pair and connect your Android phone.
- Grant **Notification access** on Android so Anchor can read active media sessions.

### Use media controls

1. Play audio or video on your phone.
2. Open the **Media** tab for that device in Anchor on Linux.
3. View the track title, artist, and album art.
4. Click **Prev**, **Play** / **Pause**, or **Next** to control playback.

Anchor also integrates with Linux MPRIS2, so your keyboard media keys can control phone playback directly.

## Run remote commands

![Saved shell commands with headless and detached GUI execution modes](../assets/gallery/desktop-commands.png)

Remote commands let you save trusted Linux commands and trigger them locally or from your phone.

### Create a command

1. Open **Commands** in Anchor on Linux.
2. Click **Add command** and enter a name and shell command.
3. Choose an execution mode:
   - **Headless (capture)** runs scripts in the background and captures their output.
   - **Detached (GUI)** launches desktop applications without blocking Anchor.
4. Save the command.

### Trigger a command

- On Linux, click **Run** next to any saved command.
- On Android, open **Commands** and tap the command you want to run on your desktop.

Only commands you explicitly save on your Linux desktop can be triggered from your phone.
