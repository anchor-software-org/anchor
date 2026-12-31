# Changelog

## 2.4.0 — 2026-12-31

Works with 2.0 to 2.3 devices. Changing the stream quality, typing accents and better
scrolling need this version on the PC too.

**Steam Deck**

- [Anchor for Steam Deck](https://github.com/anchor-software-org/anchor-gamemode) is in beta. It needs
  this version on the phone.

**Command line**

- `anchor` can change and create themes, and start and stop streams.

**Viewing the PC on the phone**

- The fullscreen stream has buttons for the keyboard, touch or mouse, screen, quality,
  sound and rotation. They slide away, and a tab at the edge brings them back.
- Type with the phone's own keyboard, which lets the picture show through. A row above
  it has Esc, Tab, Ctrl, Alt, Super, Shift, arrows and F keys.
- Two fingers scroll, with a glide and light ticks. Tap with two fingers to
  right-click, and pinch to zoom.
- Settings has a scroll speed for streamed screens.

**Fixed**

- The phone and PC show the same number when pairing. Before, the phone's number was wrong.
- Cancelling pairing on the phone also removes the request on the PC.
- What you do right after connecting is no longer lost or delayed.
- Sharing an album from the phone sends every file in it.
- PC notifications show up on the phone again after a stream ends.
- The AppImage no longer crashes when it opens on some X11 desktops, such as the Steam Deck's Desktop Mode.
- Sending many files to the phone at once no longer loses some of them. If a file can't
  be received, the phone tells you.
- The PC receives files larger than 256 MB, up to 5 GiB. The limit can be changed in Settings.
- Files that are too large, or don't fit on the PC's disk, are refused before they're sent,
  and both devices say so.
- Sending a very large file from the phone no longer fills its memory, or needs room for a second copy.
- Phone notifications that arrive together all pop up on the PC, not just the newest one.
- Scrolling from the phone works in apps that ignored it.
- The picture keeps its shape instead of stretching to fill the phone.
- Taps land on the screen being streamed when the PC has more than one.
- Accents, other alphabets and emoji can be typed on Sway and Hyprland.
- The icon for playing media, and for Anchor's other notifications, matches the app's icon.

**Lighter on the PC**

- Hiding the window closes it, which frees most of its graphics memory. It opens again on the
  same page, with anything you were typing.
- A window with nothing changing no longer redraws 60 times a second.
- Checking Bluetooth starts no programs while no Bluetooth device is connected.
- Quitting tells connected devices right away.
- Anchor opens faster the first time. It loads only the fonts it uses, and others when a
  character needs them, instead of every font on the PC.
- Starting and stopping streams no longer uses up more graphics memory each time.

**Faster and lighter on the phone**

- What you copy on the PC reaches the phone at once, instead of after a short wait.
- Anchor does far less work while connected. It waits for the PC instead of
  checking for news all the time.
- The phone reconnects in about half a second after Anchor restarts on the PC,
  instead of ten.
- The phone prepares each app's icon once instead of for every notification. Icons that were
  too big to send now show up on the PC.

## 2.3.0 — 2026-12-29

Works with 2.0, 2.1 and 2.2 devices.

**Fixed**

- Text on the phone no longer breaks in the middle of a word or runs down the side
  of the screen, including in extensions and with large text.
- Every screen can be chosen on the phone, even if their names are long.
- Camera and notification access can be allowed with the phone held sideways.
- Starting the AppImage no longer changes the app menu, where it could leave an
  entry that didn't work.
- Anchor's window shows the right icon when it's installed.
- Two devices that connect to each other at the same moment no longer both drop
  the connection.

**Installing on Linux**

- Run the AppImage with `install` to add Anchor to the app menu and get the
  `anchor` command. Run it again from a newer AppImage to update, or
  `anchor uninstall` to remove it.
- The Arch package builds from the released version, supports ARM64, and names its
  command `anchor` instead of `anchor-desktop`.

## 2.2.0 — 2026-12-28

Works with 2.0 and 2.1 devices. USB, auto-connect and the new extension
controls need 2.2 on both.

**Connections**

- Connecting over a USB cable works. Turn on USB tethering on the phone. Pulling
  the cable moves the phone to Wi-Fi, and it goes back to USB when tethering
  returns.
- Auto-connect on the phone has three choices: Off, Reconnect and On.
- Disconnect holds until you connect again, even if the app is reopened.
- Phones find the PC on the local network again, and PCs that go offline leave
  the list.

**Extensions**

- Browse, install and update community extensions from Anchor Desktop. Off until
  you turn it on. You can also install one from a folder.
- Open an extension on the whole phone screen, or from Ctrl+K on the PC.
- Extensions can use bigger buttons and numbers, and vibrate the phone.

**Desktop**

- Control Anchor from a terminal with `anchor <command>`. Off until you turn on
  **Command line** in Settings.
- Settings are saved in `~/.config/anchor/v2/settings.json`. Camera auto-load
  starts off until you turn it on again.
- Link preference, rate control, Wi-Fi discovery and USB discovery now take
  effect. Removed the split-GPU setting, which did nothing.
- The top bar stays usable in narrow windows.

**Fixed**

- The picture no longer freezes on the phone when a stream is switched or
  restarted.
- Ctrl, Shift, Alt and Super sent from a phone work in shortcuts on Wayland.
- Media from the PC shows its cover on the phone, and the playback position
  updates every second.
- Keys and mouse buttons held from a phone are released on the PC when the phone
  disconnects.
- Anchor starts again if its identity files were left empty by a power loss.

**Security**

- Anchor no longer keeps special keys and shortcuts sent from a phone in memory.
  Typed text was never kept.
- Only your user account can read the PC's private key.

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
