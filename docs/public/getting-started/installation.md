# Installation

Anchor has a Linux desktop app and an Android app. Install the desktop app on the Linux computer you want to connect to your phone.

## Linux desktop

### AppImage

Download the AppImage for your CPU from the [Downloads](/downloads) page. Use `x86_64` for Intel and AMD, or `aarch64` for ARM64. Then make it executable and install it, using the name of the file you downloaded:

```bash
chmod +x Anchor-VERSION-x86_64.AppImage
./Anchor-VERSION-x86_64.AppImage install
```

This copies Anchor to `~/.local/bin/anchor` and adds it to your app menu. You can then delete the downloaded file.

- **Update:** download the new AppImage and run `install` again.
- **Remove:** run `anchor uninstall`. Your settings and paired devices are kept in `~/.config/anchor`.
- **Try it without installing:** run the AppImage without `install`.

Most Linux desktops run the AppImage without extra steps. If it reports a missing `libfuse.so.2` file, install FUSE 2:

```bash
# Ubuntu or Debian
sudo apt install libfuse2

# Arch Linux
sudo pacman -S fuse2
```

### Arch Linux

Build and install the package from the Anchor repository:

```bash
git clone --depth 1 https://github.com/anchor-software-org/anchor.git
cd anchor/packaging/linux
makepkg -si
```

To update, run `git pull` and `makepkg -si` again. To remove it, run `sudo pacman -R anchor-desktop`.

It can't be installed together with the Solana `anchor` package, because both add a command named `anchor`.

### Build from source

Install Nix and [devenv](https://devenv.sh/), then run these commands:

```bash
git clone https://github.com/anchor-software-org/anchor.git
cd anchor/anchor-desktop
devenv shell
dev
```

## Android

Install Anchor from [F-Droid](https://f-droid.org/packages/com.anchor.software/) on a phone or tablet running Android 11 or newer. Use version 2 on both devices. Version 1 and version 2 cannot connect to each other. Connect the phone to the same Wi-Fi network as your Linux desktop, or connect it with a USB cable and enable **USB tethering**.

## Phone as a webcam

Most desktops already run PipeWire, and Anchor uses it to create the webcam. You do not need to install anything else.

If an app cannot see the PipeWire camera, install `v4l2loopback` as a fallback:

```bash
# Ubuntu or Debian
sudo apt install v4l2loopback-dkms

# Fedora (RPM Fusion)
sudo dnf install akmod-v4l2loopback kernel-devel-$(uname -r)

# Arch Linux
sudo pacman -S v4l2loopback-dkms
```

Then load it and restart Anchor:

```bash
sudo modprobe v4l2loopback devices=1 video_nr=42 card_label="Anchor Camera" exclusive_caps=1
```

If your system uses Secure Boot, you may need to sign the module.

## Next step

After you install both apps, read [Compatibility](/docs/compatibility) before you pair your devices.
