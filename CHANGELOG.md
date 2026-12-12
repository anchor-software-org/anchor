# Changelog

## 2.0.0 — 2026-12-12

**Upgrade both devices.** Anchor Protocol v2 is incompatible with 1.x. Install
Anchor Desktop 2.0 before updating the Android app.

- Native GPUI desktop on Linux Wayland, with a new device and display interface.
- Lower CPU use during screen sharing: desktop datagram batching is on by
  default, and Android backs off idle polling while the screen is streaming.
- Preserved Protobuf Lite field names needed for connections in R8-optimized APKs.

## 1.0.0 — 2026-09-26

First stable Anchor release.

- Align the Android and Linux desktop applications with Anchor SDK 1.0.0 and
  Anchor Protocol v1.
- Pair Android devices and Linux desktops directly using authenticated,
  certificate-pinned transport.
- Provide optional messaging, notification, clipboard, file-transfer, camera,
  media, display, and remote-input features.
