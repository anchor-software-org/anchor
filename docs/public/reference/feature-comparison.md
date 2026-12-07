# Feature reference

Anchor connects an Android phone or tablet to a Linux desktop. Android and Linux are the supported platforms. iOS is preview-only.

## What Anchor can do

| Feature | What it supports |
| --- | --- |
| Screen streaming | Stream a Linux desktop output to your phone or tablet. Mirror a physical monitor or create a virtual display. |
| Touch input | Use the phone screen for pointer, touch, and keyboard input on the streamed display. |
| Clipboard sync | Sync text and PNG images from Linux to Android automatically. Send text from Android to Linux on demand. |
| File transfer | Send files in either direction. Android saves received files to Downloads. |
| SMS and MMS | Read phone conversations, view attachments, and send messages from Linux. |
| Phone calls | Route phone call audio through Linux over Bluetooth HFP with BlueZ and PipeWire. |
| Notifications | Show Android notifications on your Linux desktop and review them in the device overview. |
| Media controls | View now-playing track info and album art, control playback, and integrate with Linux MPRIS2 media keys. |
| Remote input | Use your phone as a touchpad and keyboard for your Linux desktop. |
| Phone camera | Use your Android camera as a Linux webcam through a V4L2 loopback device. |
| Remote commands | Define trusted shell commands on Linux (headless or detached GUI) and run them from your phone. |
| Themes | Switch built-in themes, build custom palettes, and sync the theme and adaptive icon to Android. |

## Platform support

### Linux desktop

- Wayland is required.
- Screen capture requires `zwlr_screencopy_manager_v1`.
- Virtual displays require Sway (`swaymsg`).
- Clipboard sync requires wlroots data-control, `ext-data-control`, or XWayland on GNOME.
- Phone camera requires `v4l2loopback`.
- Phone call audio requires BlueZ and PipeWire.
- Hardware H.264 encoding uses VAAPI when available. Software encoding is the fallback.

### Android

- Android 11 (API 30) or newer is required.
- Connect over local Wi-Fi, Tailscale, or USB tethering.
- Android permissions are required for SMS, notifications, camera, and media controls.

### iOS

iOS and iPadOS are preview-only. Expect missing features and transport differences compared to Android.

## Not currently provided

Anchor does not provide phone filesystem browsing from a desktop file manager or instant hotspot setup.

Feature availability depends on your Linux compositor, Android version, device permissions, and hardware.
