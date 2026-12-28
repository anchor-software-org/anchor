<h1>
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="assets/anchor-banner.png">
    <img src="assets/anchor-banner.gif" alt="Anchor">
  </picture>
</h1>

<p align="center">
  <strong>Continuity for Linux</strong>
</p>

<p align="center">
  <a href="https://anchor-software.org/"><img src="https://img.shields.io/badge/Website-183755?style=for-the-badge" alt="Website"></a>
  <a href="https://anchor-software.org/downloads"><img src="https://img.shields.io/badge/Download-175C96?style=for-the-badge" alt="Download"></a>
  <a href="https://anchor-software.org/docs"><img src="https://img.shields.io/badge/Docs-183755?style=for-the-badge" alt="Docs"></a>
  <a href="https://anchor-software.org/discord"><img src="https://img.shields.io/badge/Discord-5865F2?style=for-the-badge&amp;logo=discord&amp;logoColor=white" alt="Join Discord"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#gallery">Gallery</a> ·
  <a href="#install-and-develop">Install</a> ·
  <a href="#learn-more">Learn more</a> ·
  <a href="#feedback">Feedback</a>
</p>

## Features

Anchor connects your Android phone or tablet to your Linux desktop, and turns it into a second monitor.

### Second screen and input

| Feature | What you can do |
| --- | --- |
| **Second monitor** | Extend your desktop onto a phone or tablet with a virtual display, or mirror a monitor you already have. |
| **Touch input** | Tap, drag, and type on the streamed desktop. |
| **Touchpad and keyboard** | Control your desktop from your phone without streaming the screen. |

### Messages and calls

| Feature | What you can do |
| --- | --- |
| **SMS and MMS** | Read conversations, view attachments, and send messages from Linux. |
| **Notifications** | See Android notifications on Linux, and desktop notifications on your phone. |
| **Call audio** | Route phone call audio through your PC over Bluetooth. |

### Camera, audio, and media

| Feature | What you can do |
| --- | --- |
| **Phone as webcam** | Use your phone's camera in Linux apps, with zoom and torch controls. |
| **Phone as microphone** | Use your phone as a wireless mic for your PC. |
| **Desktop audio on your phone** | Listen to your PC's sound through your phone. |
| **Media controls** | See what's playing, with album art, and control playback between devices. |

### Sharing and automation

| Feature | What you can do |
| --- | --- |
| **Clipboard** | Copy text and PNG images on Linux and paste them on Android. Send your phone's clipboard back with a tap. |
| **File transfer** | Send files in either direction. |
| **Remote commands** | Run saved scripts or open desktop apps from your phone. |
| **Themes** | Build a custom theme and sync it between desktop and phone. |

Devices connect directly over Wi-Fi, USB tethering, or a VPN such as Tailscale. Connections are
encrypted with TLS 1.3.

**Requirements:** a Linux Wayland desktop and Android 11 or newer. Some features depend on your
desktop environment, so check the [compatibility guide](docs/public/getting-started/compatibility.md)
before installing.

## Gallery

| Devices & Multi-Link | Virtual Displays |
| :---: | :---: |
| ![Devices](docs/public/assets/gallery/desktop-devices.png) | ![Virtual Displays](docs/public/assets/gallery/desktop-display.png) |
| **SMS & MMS Messaging** | **Themes & Custom Theme Maker** |
| ![Messages](docs/public/assets/gallery/desktop-messages.png) | ![Themes](docs/public/assets/gallery/desktop-themes.png) |

See the full **[Gallery](docs/public/gallery.md)** for Media controls, Notifications, Clipboard sync, Remote Commands, and the `Ctrl+K` Command Palette.

## Install and develop

On Linux, download the AppImage from the
[downloads page](https://anchor-software.org/downloads) and run it with `install`.
On Android, get Anchor from
[F-Droid](https://f-droid.org/packages/com.anchor.software/). For Arch Linux,
updating and other details, see the
[installation guide](docs/public/getting-started/installation.md).

Development commands run inside one of two [devenv](https://devenv.sh/)
environments. Enter the environment for the part of Anchor you are working on.

To build and install the Android debug app:

```bash
devenv shell
android-install
```

To run the Linux desktop app in development:

```bash
cd anchor-desktop
devenv shell
dev
```

See the [development environment guide](docs/developer/development-environment.md)
for SDK setup, checks, production builds, and the complete command reference.

## Learn more

- [Gallery](docs/public/gallery.md)
- [Compatibility](docs/public/getting-started/compatibility.md)
- [Clipboard sync](docs/public/tutorials/clipboard-sync.md)
- [Extend the display](docs/public/tutorials/extend-display.md)
- [Use a phone as a webcam](docs/public/tutorials/phone-as-webcam.md)
- [Feature comparison](docs/public/reference/feature-comparison.md)
- [Command line](docs/public/reference/command-line.md)
- [Contributing](CONTRIBUTING.md)
- [SDK and protocol](anchor-sdk/README.md)

## Feedback

[Open an issue](https://github.com/anchor-software-org/anchor/issues/new/choose), chat in the [Discord](https://anchor-software.org/discord), or [email us](mailto:devs@anchor-software.org).

## License

Anchor is licensed under the [GPL-3.0](LICENSE).

## Disclaimer 

This project was made with assistance from agentic dev tools. See my policy on its usage [here](https://github.com/anchor-software-org/anchor/blob/main/CONTRIBUTING.md#ai-assisted-development)

## Acknowledgements

Credit and thanks to [KDE Connect](https://kdeconnect.kde.org) and its contributors.
