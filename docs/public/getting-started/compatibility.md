# Compatibility

Anchor supports an Android phone or tablet paired with a Linux desktop.

## Linux desktop support matrix

Anchor probes the host session once at startup (`PlatformPlan`) and selects native backends for clipboard (`anchor-wl-clipboard`), notifications (`zbus` `BecomeMonitor`), media (`zbus` MPRIS2), PipeWire webcam (`anchor_camera`), and XDG Desktop Portals (eliminating `wl-copy`, `playerctl`, `dbus-monitor`, and `v4l2loopback`). Virtual display management uses `swaymsg` on Sway and `hyprctl` on Hyprland, and Bluetooth call audio uses `wpctl` (`pactl` fallback).

| Feature | Sway / wlroots (`labwc`, `river`, `Wayfire`) | Hyprland | KDE Plasma 6 (Wayland) | GNOME 46+ (Wayland) | X11 |
|---|---|---|---|---|---|
| **Screen sharing** | `wlr-screencopy` (DMA-BUF + `wl_shm`) | `wlr-screencopy` (DMA-BUF + `wl_shm`) | XDG Portal `ScreenCast` + PipeWire | XDG Portal `ScreenCast` + PipeWire | XDG Portal (if available) |
| **Virtual display** | Sway (`swaymsg`) | Hyprland (`hyprctl` `HEADLESS-N`) | Portal `ScreenCast` virtual source | Portal `ScreenCast` virtual source | Not supported |
| **Remote input** | `zwlr_virtual_pointer` + `zwp_virtual_keyboard` | `zwlr_virtual_pointer` + `zwp_virtual_keyboard` | XDG Portal `RemoteDesktop` | XDG Portal `RemoteDesktop` | XDG Portal `RemoteDesktop` |
| **Clipboard sync** | Native `wlr-data-control` / `ext-data-control` | Native `ext-data-control` / `wlr-data-control` | Native `ext-data-control` | XWayland bridge (when `DISPLAY` is set) | Native X11 |
| **Notifications** | Native D-Bus (`zbus` `BecomeMonitor`) | Native D-Bus (`zbus` `BecomeMonitor`) | Native D-Bus (`zbus` `BecomeMonitor`) | Native D-Bus (`zbus` `BecomeMonitor`) | Native D-Bus (`zbus` `BecomeMonitor`) |
| **Phone as webcam** | PipeWire `Video/Source` (`anchor_camera`) or `v4l2loopback` | PipeWire `Video/Source` (`anchor_camera`) or `v4l2loopback` | PipeWire `Video/Source` (`anchor_camera`) or `v4l2loopback` | PipeWire `Video/Source` (`anchor_camera`) or `v4l2loopback` | PipeWire `Video/Source` (`anchor_camera`) or `v4l2loopback` |
| **Media control** | Native MPRIS2 (`zbus`) | Native MPRIS2 (`zbus`) | Native MPRIS2 (`zbus`) | Native MPRIS2 (`zbus`) | Native MPRIS2 (`zbus`) |
| **System tray** | StatusNotifierItem (skipped if no watcher) | StatusNotifierItem (skipped if no watcher) | Native KDE StatusNotifierItem | Ubuntu AppIndicators / SNI (skipped if no watcher) | StatusNotifierItem |
| **Call audio (BT)** | PipeWire (`wpctl`) + BlueZ HFP | PipeWire (`wpctl`) + BlueZ HFP | PipeWire (`wpctl`) + BlueZ HFP | PipeWire (`wpctl`) + BlueZ HFP | PipeWire (`wpctl`) + BlueZ HFP |
| **Local extensions (`org.anchor.ui@1`)** | Supported | Supported | Supported | Supported | Supported |

### Linux desktop notes

- **Dynamic capability advertisement:** Anchor Desktop only advertises host-bound capabilities (`org.anchor.screen`, `org.anchor.input`, `org.anchor.camera`, `org.anchor.clipboard`) when a usable backend is detected on the host. Android negotiates dynamically and skips any unadvertised capability.
- **Screen sharing & video encoding:**
  - `wlr-screencopy` supports zero-copy DMA-BUF encoding with VAAPI and falls back to `wl_shm` + software `libx264` when DMA-BUF or hardware encoding is unavailable.
  - KDE Plasma 6 and GNOME Wayland use XDG Desktop Portal (`ScreenCast` + `RemoteDesktop`) over PipeWire (`dlopen("libpipewire-0.3.so.0")`). Anchor saves the portal `restore_token` when supported so subsequent sessions resume without repeat permission prompts.
  - VAAPI / NVENC / AMF hardware encoding is used when available, with automatic fallback to bundled software `libx264`.
- **Phone as webcam:** Anchor registers an unprivileged PipeWire `Video/Source` node (`anchor_camera`) at runtime when PipeWire is available, so `v4l2loopback` and root privileges are no longer required. `v4l2loopback` remains supported when present.
- **Clipboard on GNOME Wayland:** Mutter does not expose `ext-data-control` or `wlr-data-control`. Clipboard sync works on GNOME Wayland when XWayland is enabled (`DISPLAY` is set); pure Wayland GNOME sessions without XWayland do not advertise `org.anchor.clipboard`.
- **Call audio:** Requires a Bluetooth adapter with BlueZ and PipeWire (`wpctl`). When `org.bluez` is not running, Anchor silently omits Bluetooth call audio with no error banner.

## Android

The Android app requires Android 11 or newer (API level 30).

Your phone connects to the desktop over Wi-Fi on the same local network. You can also connect across networks with Tailscale or a similar mesh VPN.

Anchor also supports a wired USB connection:

1. Connect the phone to the Linux desktop with a USB cable.
2. Enable **USB tethering** on the phone (usually under **Settings -> Network & internet -> Hotspot & tethering**). You can also open the **USB tethering** shortcut inside Anchor under **Settings -> Connection Status**.
3. Wait for the desktop to get an address on the new USB link. Anchor prefers the USB link over Wi-Fi when both paths reach the same desktop.

If USB tethering adds a default route through your phone, your desktop may send internet traffic over mobile data. To prevent this on NetworkManager, run:

```bash
nmcli connection modify <connection> ipv4.never-default yes
```

You can also enable **Use this connection only for resources on its network** in your network settings.

Desktop-to-Android clipboard sync runs automatically. Android blocks background clipboard reads, so you must open Anchor and tap **Send to Desktop** to send the phone clipboard.

## iOS and iPadOS

iOS and iPadOS support is preview-only. It is not part of the supported release target.

An experimental iPad version exists, but it is still in development. It connects over the network using the desktop address. A USB cable is only for pairing, installation, and debugging on iPadOS.

## Not supported

- Windows or macOS desktop hosts
- Virtual displays on X11 sessions
- Clipboard sync on pure GNOME Wayland sessions without XWayland
