# Sync your clipboard

Anchor syncs text and PNG images between your Linux desktop and your Android phone.

Desktop clipboard changes sync to your phone automatically. Android blocks background clipboard reads, so you must tap a button in Anchor to send the phone clipboard to your desktop.

![Clipboard sync history with auto-send toggle and per-device targeting](../assets/gallery/desktop-clipboard.png)

## Before you start

- Install Anchor on both devices and pair them. See [Installation](/docs/installation).
- Keep both devices connected.
- Run the desktop app in a supported Wayland session. See [Compatibility](/docs/compatibility).

## Send from desktop to phone

1. Open **Clipboard** in Anchor on your desktop.
2. Copy text or a PNG image in any desktop app.
3. Anchor adds the item to its clipboard history and sends it to your phone.
4. Paste the item on your phone.

Desktop auto-send is enabled by default. If you turn it off in desktop settings, Anchor keeps copied items locally until you send them manually.

## Send from phone to desktop

1. Copy the text you want to send on your phone.
2. Open **Clipboard Sync** in the Android app while the app is in the foreground.
3. Tap **Send to Desktop**.
4. Paste the text on your Linux desktop.

Android sends text from the current clipboard. It does not send images to the desktop.

## Use clipboard history

Anchor stores up to 50 recent clipboard items on each device by default.

- On Linux, click **Copy** on an item to copy it locally, or click **Send again** to send it to a specific device.
- On Android, tap a history item to copy it to the phone clipboard.
- Click **Clear all** on Linux or tap the trash icon on Android to clear that device's history.

Items larger than the size limit are skipped. The default desktop limit is 1 MB.

## Troubleshooting

### Nothing arrives on the phone

- Check that both devices are connected.
- Check that desktop clipboard auto-send is enabled.
- Confirm that your desktop runs a supported Wayland session.
- Check the desktop **Clipboard** view to verify that Anchor captured the item. Unsupported formats are not sent.

### Send to Desktop does nothing

Copy the text, switch directly to Anchor, and tap **Send to Desktop**. Android allows Anchor to read the clipboard only while the app is in the foreground.

Anchor also skips an item if it matches the last item already sent.

### An image does not arrive

Only PNG images are supported. Images larger than the configured size limit are skipped.
