# Changelog

## 2.1.1 — 2026-12-26

Linux desktop only. Works with Android 2.1.0 and 2.0.0.

- Fixed the AppImage crashing with `SIGILL` on x86-64 CPUs without AVX-512
  (#137) by enabling `ffmpeg-sys-next/build-portable` so vendored FFmpeg builds
  target baseline x86-64 / ARM64 instead of `-march=native`.

## 2.1.0 — 2026-12-25

Works with 2.0 devices. New features need 2.1 on both.

- Play desktop audio on your phone, or use your phone as a microphone.
- Copy PNG images between phone and desktop, up to 64 MiB.
- Screen sharing and remote input on GNOME and KDE Plasma through the desktop
  portal. Virtual displays on Hyprland, GNOME, and KDE Plasma.
- Local extensions, off until you enable them.
- Desktop music shows on the phone again, with working controls. A reconnecting
  phone gets the current track, even when it is paused.
- The virtual webcam prefers `/dev/video42` and switches without a restart.
  Without it, Anchor uses PipeWire.
- The desktop says why when the phone's camera cannot start.
- Extend display, Send files, and Use as webcam are back on a phone's Overview.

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
