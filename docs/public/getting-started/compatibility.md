# Compatibility

Anchor supports an Android phone or tablet paired with a Linux desktop running Wayland.

## Linux desktop

| Requirement | Support |
|---|---|
| Operating system | Linux |
| Session | Wayland |
| Screen sharing | A compositor that provides `zwlr_screencopy_manager_v1` |
| Virtual display | Sway |
| Video encoding | VAAPI when available, or software H.264 |
| Phone call audio | BlueZ and PipeWire (HFP) |

Anchor starts on any Wayland compositor. Screen sharing requires the `zwlr_screencopy_manager_v1` protocol. Most wlroots compositors provide it, including Sway, Hyprland, river, Wayfire, and labwc. If your compositor does not provide this protocol, screen sharing is not available.

Anchor creates virtual displays with `swaymsg`, so virtual displays work only on Sway. On Hyprland, you can stream an existing output, but Anchor does not create or resize a virtual output.

Clipboard sync depends on your compositor:

- wlroots data-control on compositors that provide it
- `ext-data-control` on compositors that provide the standard protocol
- XWayland on GNOME/Mutter, when XWayland is enabled and `DISPLAY` is set

Other desktop features use Wayland input and output protocols. Their availability depends on what your compositor exposes.

VAAPI lowers CPU usage, but it is optional. If VAAPI is not available, Anchor falls back to software H.264 encoding.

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
- Linux X11 desktop sessions
- Screen sharing on Wayland compositors without `zwlr_screencopy_manager_v1`
- Virtual displays outside Sway
