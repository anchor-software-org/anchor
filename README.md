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

Anchor currently supports:
- extending or mirroring your Linux Wayland desktop to a phone or tablet (virtual displays + low-latency H.264 + touch/keyboard input)
- sharing clipboard text across devices
- showing Android notifications on Linux
- reading and sending SMS and MMS from Linux
- transferring files
- using the phone camera as a Linux video device
- controlling media playback between devices (with album art & MPRIS2)
- running saved remote commands (headless scripts or detached GUI apps)
- syncing custom themes between desktop and mobile

The supported desktop session is Linux Wayland. Android support requires
Android 11 (API 30) or newer. See the [compatibility guide](docs/public/getting-started/compatibility.md)
before installing.

## Gallery

| Devices & Multi-Link | Virtual Displays |
| :---: | :---: |
| ![Devices](docs/public/assets/gallery/desktop-devices.png) | ![Virtual Displays](docs/public/assets/gallery/desktop-display.png) |
| **SMS & MMS Messaging** | **Themes & Custom Theme Maker** |
| ![Messages](docs/public/assets/gallery/desktop-messages.png) | ![Themes](docs/public/assets/gallery/desktop-themes.png) |

See the full **[Gallery](docs/public/gallery.md)** for Media controls, Notifications, Clipboard sync, Remote Commands, and the `Ctrl+K` Command Palette.

## Install and develop

For packages and compositor requirements
[installation guide](docs/public/getting-started/installation.md).

Development commands run inside one of two [devenv](https://devenv.sh/)
environments. Enter the environment for the part of Anchor you are working on.

To build and install the Android debug app:
For development 
[docs/developer/development-environment.md](docs/developer/development-environment.md)

Quick start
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
- [Contributing](CONTRIBUTING.md)
- [SDK and protocol](anchor-sdk/README.md)

## Feedback

[Open an issue](https://github.com/anchor-software-org/anchor/issues/new/choose), chat in the [Discord](https://anchor-software.org/discord), or [email us](mailto:devs@anchor-software.org).

## License

Anchor is licensed under the [GPL-3.0](LICENSE).

## Disclaimer 

This project was made with assistance from agentic dev tools. See my policy on its usage [here](https://github.com/anchor-software-org/anchor/blob/main/CONTRIBUTING.md#ai-assisted-development)
