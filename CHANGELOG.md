# Changelog

## 2.0.1 — 2026-12-22

Linux desktop only. Works with Android 2.0.0.

- Fixed the AppImage failing to start on systems without FFmpeg 4.x (#134).
  FFmpeg is now built in, and the AppImage includes the X11 keyboard libraries
  it needs.
- The AppImage uses the system VA-API library when there is one, so hardware
  encoding works with current GPU drivers. It includes a copy for systems
  without one.
- The built-in FFmpeg supports zero-copy screen capture.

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
