# Installation

Anchor has a Linux desktop app and an Android app. Install the desktop app on the Linux computer you want to connect to your phone.

## Linux desktop

### AppImage

Download the AppImage for your CPU from the [Downloads](/downloads) page. Anchor provides builds for x86-64 and ARM64.

Make the file executable and run it:

```bash
chmod +x Anchor-x86_64.AppImage
./Anchor-x86_64.AppImage
```

If you use an ARM64 system, replace `x86_64` with `aarch64`.

Most Linux desktop systems run the AppImage without extra steps. If the app reports a missing `libfuse.so.2` file, install FUSE 2:

```bash
# Ubuntu or Debian
sudo apt install libfuse2

# Arch Linux
sudo pacman -S fuse2
```

If FUSE is not available, run the AppImage without mounting it:

```bash
./Anchor-x86_64.AppImage --appimage-extract-and-run
```

Anchor v2 uses a native GPUI desktop interface on Wayland. A standard Wayland desktop installation includes the required graphics and Wayland libraries.

### Build from source

Source builds use [devenv](https://devenv.sh/) and Nix. Install both tools, then run these commands from the repository root:

```bash
devenv shell
cargo run -p anchor-desktop
```

## Android

Install the Anchor Android app on a phone or tablet running Android 11 or newer. Connect the phone to the same Wi-Fi network as your Linux desktop, or connect it with a USB cable and enable **USB tethering**.

## Phone as a webcam

The webcam feature requires the `v4l2loopback` kernel module. Install the package for your distribution:

```bash
# Ubuntu or Debian
sudo apt install v4l2loopback-dkms

# Fedora (RPM Fusion)
sudo dnf install akmod-v4l2loopback kernel-devel-$(uname -r)

# Arch Linux (AUR)
yay -S v4l2loopback-dkms
```

After you install the package, load the module:

```bash
sudo modprobe v4l2loopback
```

Anchor can also load the module from **Settings -> Camera**. The feature creates `/dev/video42`. If the module does not load, check that it was built for your running kernel. If your system uses Secure Boot, you may need to sign the module.

## Next step

After you install both apps, read [Compatibility](/docs/compatibility) before you pair your devices.
