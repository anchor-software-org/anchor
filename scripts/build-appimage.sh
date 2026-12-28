#!/usr/bin/env bash
set -euo pipefail

# Build an AppImage for Anchor.
# Requires: cargo, curl, and imagemagick (for icon resize)
#
# Output: anchor-desktop/target/appimage/Anchor-<architecture>.AppImage

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(dirname "$SCRIPT_DIR")"
DESKTOP_DIR="$PROJECT_DIR/anchor-desktop"
APPIMAGE_DIR="$DESKTOP_DIR/target/appimage"
APPDIR="$APPIMAGE_DIR/AppDir"
ASSETS_DIR="$PROJECT_DIR/assets"
BUILD_TARGET_DIR="${CARGO_TARGET_DIR:-$DESKTOP_DIR/target}"

if [[ "$BUILD_TARGET_DIR" != /* ]]; then
    BUILD_TARGET_DIR="$DESKTOP_DIR/$BUILD_TARGET_DIR"
fi

# -- Host architecture and tool path --------------------------------------
case "$(uname -m)" in
    x86_64|amd64) HOST_ARCH="x86_64" ;;
    aarch64|arm64) HOST_ARCH="aarch64" ;;
    *)
        echo "Unsupported AppImage architecture: $(uname -m)"
        echo "Supported architectures: x86_64 and aarch64"
        exit 1
        ;;
esac

ARCH="${ARCH:-$HOST_ARCH}"
case "$ARCH" in
    x86_64|amd64) ARCH="x86_64" ;;
    aarch64|arm64) ARCH="aarch64" ;;
    *)
        echo "Unsupported AppImage architecture: $ARCH"
        exit 1
        ;;
esac

if [ "$ARCH" != "$HOST_ARCH" ]; then
    echo "Cross-architecture AppImage builds are not supported by this script."
    echo "Host architecture: $HOST_ARCH; requested architecture: $ARCH"
    exit 1
fi

APPIMAGETOOL_VERSION="1.9.1"
case "$ARCH" in
    x86_64) APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0" ;;
    aarch64) APPIMAGETOOL_SHA256="f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158" ;;
esac

if [ -z "${APPIMAGETOOL:-}" ]; then
    TOOL_STATE_DIR="${DEVENV_STATE:-${XDG_CACHE_HOME:-$HOME/.cache}/anchor}/appimage-tools"
    APPIMAGETOOL="$TOOL_STATE_DIR/appimagetool-$APPIMAGETOOL_VERSION-$ARCH.AppImage"

    if [ ! -x "$APPIMAGETOOL" ]; then
        mkdir -p "$TOOL_STATE_DIR"
        APPIMAGETOOL_DOWNLOAD="$APPIMAGETOOL.download"
        APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-$ARCH.AppImage"

        echo "==> Downloading appimagetool $APPIMAGETOOL_VERSION for $ARCH..."
        curl -fL --retry 3 "$APPIMAGETOOL_URL" -o "$APPIMAGETOOL_DOWNLOAD"
        echo "$APPIMAGETOOL_SHA256  $APPIMAGETOOL_DOWNLOAD" | sha256sum --check --status
        chmod +x "$APPIMAGETOOL_DOWNLOAD"
        mv "$APPIMAGETOOL_DOWNLOAD" "$APPIMAGETOOL"
    fi
elif [ ! -x "$APPIMAGETOOL" ]; then
    echo "APPIMAGETOOL is not executable: $APPIMAGETOOL"
    exit 1
fi

if [ -n "${APPIMAGE_EMULATOR:-}" ]; then
    if [ ! -x "$APPIMAGE_EMULATOR" ]; then
        echo "APPIMAGE_EMULATOR is not executable: $APPIMAGE_EMULATOR" >&2
        exit 1
    fi
fi

# qemu-user binaries built for binfmt run in preserve-argv0 mode (kernel flag
# P): the argument after the program path becomes the guest argv[0], so it
# must be repeated when invoking a program explicitly.
run_appimage_tool() {
    if [ -n "${APPIMAGE_EMULATOR:-}" ]; then
        "$APPIMAGE_EMULATOR" "$1" "$@"
    else
        "$@"
    fi
}

echo "==> Building $ARCH AppImage on $HOST_ARCH host"

if [ "${APPIMAGE_PACKAGE_ONLY:-0}" = "1" ]; then
    for required in "$APPDIR/AppRun" "$APPDIR/usr/bin/anchor"; do
        if [ ! -e "$required" ]; then
            echo "APPIMAGE_PACKAGE_ONLY=1 but $required is missing." >&2
            echo "Run a full build first to produce the AppDir." >&2
            exit 1
        fi
    done
    echo "==> Reusing existing AppDir (APPIMAGE_PACKAGE_ONLY=1)"
else

# -- Build release application --------------------------------------------
echo "==> Building Anchor (release profile, static FFmpeg)..."
cd "$DESKTOP_DIR"

# ffmpeg-sys-next keeps its first FFmpeg build even when the configure flags in
# .cargo/config.toml change, so a cached build can lack libdrm. Rebuild it unless
# libdrm is confirmed. Search by name: Cargo's build layout varies by version.
ffmpeg_configs() {
    [ -d "$BUILD_TARGET_DIR/release/build" ] || return 0
    find "$BUILD_TARGET_DIR/release/build" -path '*ffmpeg-sys-next*/out/*' \
        -name config.h -exec grep -HE '^#define CONFIG_LIBDRM ' {} +
}
libdrm_confirmed() {
    local configs
    configs="$(ffmpeg_configs)" || true
    [[ "$configs" == *"CONFIG_LIBDRM 1"* && "$configs" != *"CONFIG_LIBDRM 0"* ]]
}
if ! libdrm_confirmed; then
    echo "==> No cached FFmpeg with libdrm; building it from scratch..."
    cargo clean --release -p ffmpeg-sys-next
fi
cargo build --release --locked --features ffmpeg-vendor --bin anchor
if ! libdrm_confirmed; then
    echo "FFmpeg was built without libdrm; zero-copy capture would not work." >&2
    ffmpeg_configs >&2
    exit 1
fi

# -- Prepare AppDir -------------------------------------------------------
echo "==> Preparing AppDir..."
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin"
mkdir -p "$APPDIR/usr/lib"
mkdir -p "$APPDIR/usr/share/icons/hicolor/256x256/apps"
mkdir -p "$APPDIR/usr/share/applications"

cp "$BUILD_TARGET_DIR/release/anchor" "$APPDIR/usr/bin/anchor"

# A portable AppImage must never contain a Nix store interpreter or runtime
# dependency. This catches accidental direct builds from a devenv shell before
# producing an artifact that only starts on the build machine.
if readelf -l "$APPDIR/usr/bin/anchor" | grep -q '/nix/store'; then
    echo "Refusing to package a Nix-linked executable." >&2
    echo "Use 'build-image', which builds inside the Ubuntu 22.04 builder." >&2
    exit 1
fi
if ldd "$APPDIR/usr/bin/anchor" | grep -q '/nix/store'; then
    echo "Refusing to package an executable with Nix runtime dependencies." >&2
    echo "Use 'build-image', which builds inside the Ubuntu 22.04 builder." >&2
    exit 1
fi

# FFmpeg is static, but libx264, libva/libva-drm, and GPUI's X11/XKB helpers
# are dynamically linked and absent on minimal Wayland installs (e.g. Ubuntu 26.04).
# Bundle their exact SONAMEs so the AppImage launches cleanly across distros.
# libva goes in a separate directory: it must be at least as new as the host's
# GPU driver, so AppRun only uses the bundled copy when the host has none.
bundle_lib() {
    local lib_path
    lib_path="$(ldd "$APPDIR/usr/bin/anchor" | awk -v pat="$1" '$1 ~ pat { print $3; exit }')"
    if [ -n "$lib_path" ] && [ -f "$lib_path" ]; then
        cp -L "$lib_path" "$2/$(basename "$lib_path")"
    fi
}
for lib_pattern in '^libx264\.so' '^libxkbcommon-x11\.so\.' '^libxcb-xkb\.so\.'; do
    bundle_lib "$lib_pattern" "$APPDIR/usr/lib"
done
mkdir -p "$APPDIR/usr/lib/libva-fallback"
for lib_pattern in '^libva\.so\.' '^libva-drm\.so\.'; do
    bundle_lib "$lib_pattern" "$APPDIR/usr/lib/libva-fallback"
done

# Desktop entry
cat > "$APPDIR/usr/share/applications/anchor.desktop" << 'EOF'
[Desktop Entry]
Type=Application
Name=Anchor
Comment=Phone companion - screen mirroring, SMS, notifications, media control
Exec=anchor
Icon=anchor
StartupWMClass=io.anchor.desktop
Categories=Utility;
Terminal=false
EOF

# Icon (resize to 256x256 for AppImage compliance)
ICON_SRC="$ASSETS_DIR/anchor_logo_transparent.png"
ICON_DST="$APPDIR/usr/share/icons/hicolor/256x256/apps/anchor.png"

if command -v magick &>/dev/null; then
    magick "$ICON_SRC" -resize 256x256 "$ICON_DST"
elif command -v convert &>/dev/null; then
    convert "$ICON_SRC" -resize 256x256 "$ICON_DST"
elif command -v ffmpeg &>/dev/null; then
    ffmpeg -y -i "$ICON_SRC" -vf scale=256:256 "$ICON_DST" 2>/dev/null
else
    echo "Warning: no imagemagick/ffmpeg found, copying icon as-is (may fail validation)"
    cp "$ICON_SRC" "$ICON_DST"
fi

# Symlinks at AppDir root (AppImage convention)
ln -sf usr/share/applications/anchor.desktop "$APPDIR/anchor.desktop"
ln -sf usr/share/icons/hicolor/256x256/apps/anchor.png "$APPDIR/anchor.png"

cat > "$APPDIR/AppRun" << 'EOF'
#!/usr/bin/env bash
set -euo pipefail
APPDIR="$(cd -- "$(dirname -- "$0")" && pwd -P)"

# AppImages are normally launched directly from a file, so GNOME never sees
# the embedded desktop entry. Add it to the user's app menu so the Wayland app
# ID can be matched to Anchor's icon. Entries without our marker are left alone.
add_to_app_menu() {
    local data="${XDG_DATA_HOME:-$HOME/.local/share}"
    local source="$APPDIR/usr/share/applications/anchor.desktop"
    local icon="icons/hicolor/256x256/apps/anchor.png"
    local entry="$data/applications/io.anchor.desktop.desktop"
    local old_entry="$data/applications/com.anchor.desktop.desktop"
    local marker="X-Anchor-AppImage=true"

    # Up to 2.2.0 the entry had the wrong app ID. Remove it if it's unchanged.
    if [[ -f "$old_entry" ]] && cmp -s \
        <(sed '/^Exec=/d; s/^StartupWMClass=.*/StartupWMClass=com.anchor.desktop/' "$source") \
        <(sed '/^Exec=/d' "$old_entry"); then
        rm -f "$old_entry"
    fi

    if [[ -e "$entry" ]] && ! grep -qxF "$marker" "$entry"; then
        return
    fi
    mkdir -p "$data/applications" "$data/${icon%/*}" &&
        cp "$APPDIR/usr/share/$icon" "$data/$icon" &&
        awk -v appimage="$APPIMAGE" -v marker="$marker" \
            '$0 == "Exec=anchor" { print "Exec=\"" appimage "\""; next } { print } END { print marker }' \
            "$source" > "$entry"
}
# With arguments, Anchor runs a command instead of opening its window.
if [[ -n "${APPIMAGE:-}" && $# -eq 0 ]]; then
    add_to_app_menu || echo "[anchor] warning: couldn't add Anchor to the app menu" >&2
fi

export PATH="$APPDIR/usr/bin${PATH:+:$PATH}"
export LD_LIBRARY_PATH="$APPDIR/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

# Prefer the host's libva: an older bundled copy cannot load newer GPU drivers,
# which silently disables hardware encoding. Fall back if the host lacks it.
if ! LINKED_LIBS="$(ldd "$APPDIR/usr/bin/anchor" 2>/dev/null)" \
    || [[ "$LINKED_LIBS" =~ libva(-drm)?\.so\.2\ =\>\ not\ found ]]; then
    export LD_LIBRARY_PATH="$APPDIR/usr/lib/libva-fallback:$LD_LIBRARY_PATH"
fi
exec "$APPDIR/usr/bin/anchor" "$@"
EOF
chmod +x "$APPDIR/AppRun"

LD_LIBRARY_PATH="$APPDIR/usr/lib" ldd "$APPDIR/usr/bin/anchor" \
    | grep "libx264.*$APPDIR/usr/lib"

fi

cd "$APPIMAGE_DIR"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" run_appimage_tool "$APPIMAGETOOL" \
    AppDir "Anchor-$ARCH.AppImage"

# Verify the image actually works: extract it (no FUSE needed), confirm the
# packaged binary resolves every library with the bundled lib dir on the path.
echo "==> Verifying AppImage contents..."
VERIFY_DIR="$APPIMAGE_DIR/verify"
rm -rf "$VERIFY_DIR"
mkdir -p "$VERIFY_DIR"
(cd "$VERIFY_DIR" && APPIMAGE_EXTRACT_AND_RUN=1 run_appimage_tool \
    "$APPIMAGE_DIR/Anchor-$ARCH.AppImage" --appimage-extract >/dev/null)
SQFS="$VERIFY_DIR/squashfs-root"

for required in "$SQFS/AppRun" "$SQFS/usr/bin/anchor" \
    "$SQFS/usr/lib/libva-fallback/libva.so.2" \
    "$SQFS/usr/lib/libva-fallback/libva-drm.so.2" \
    "$SQFS/usr/share/applications/anchor.desktop" \
    "$SQFS/usr/share/icons/hicolor/256x256/apps/anchor.png"; do
    if [ ! -e "$required" ]; then
        echo "AppImage verification failed: missing $required" >&2
        exit 1
    fi
done

if LD_LIBRARY_PATH="$SQFS/usr/lib" ldd "$SQFS/usr/bin/anchor" | grep "not found"; then
    echo "AppImage verification failed: anchor has unresolved libraries" >&2
    exit 1
fi

rm -rf "$VERIFY_DIR"
echo "==> Done: $(ls -lh "Anchor-$ARCH.AppImage") (verified: extracts cleanly, all libraries resolve)"
