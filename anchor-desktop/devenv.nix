{ pkgs, ... }:

{
  languages.rust = {
    enable = true;

    # The devenv lock file pins the nixpkgs Rust toolchain used here.
    channel = "nixpkgs";
  };

  packages = with pkgs; [
    # Project and native build tooling.
    git
    pkg-config
    cmake
    gnumake
    protobuf
    clang
    llvmPackages.libclang

    # GPUI (Vulkan + Wayland + font rendering) dependencies.
    vulkan-loader
    fontconfig
    freetype
    ibm-plex
    noto-fonts-color-emoji
    wayland
    wl-clipboard
    playerctl
    xorg.libxcb
    libxkbcommon
    libdrm
    mesa
    libgbm
    libva
    intel-media-driver
    ffmpeg
    openssl
    dbus
    sqlite
    zlib
  ];

  # Used by Rust crates that generate bindings with bindgen.
  env.LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
  env.ANCHOR_FONT_DIR = "${pkgs.ibm-plex}/share/fonts/opentype";
  env.ANCHOR_EMOJI_FONT = "${pkgs.noto-fonts-color-emoji}/share/fonts/noto/NotoColorEmoji.ttf";

  env.LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [
    pkgs.vulkan-loader
    pkgs.fontconfig
    pkgs.freetype
    pkgs.wayland
    pkgs.xorg.libxcb
    pkgs.libxkbcommon
    pkgs.libdrm
    pkgs.mesa
    pkgs.libgbm
    pkgs.libva
    pkgs.ffmpeg
    pkgs.openssl
    pkgs.dbus
    pkgs.pipewire
    pkgs.sqlite
    pkgs.zlib
  ];

  # NixOS normally exposes these through /run/opengl-driver. On this non-NixOS
  # host, point GLVND, GBM and VA-API at matching Nix driver sets.
  env.GBM_BACKENDS_PATH = "${pkgs.mesa}/lib/gbm";
  env.LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
  env.LIBVA_DRIVERS_PATH = "${pkgs.intel-media-driver}/lib/dri:${pkgs.mesa}/lib/dri";
  env.__EGL_VENDOR_LIBRARY_DIRS = "${pkgs.mesa}/share/glvnd/egl_vendor.d";

  scripts.dev.exec = ''
    exec cargo run "$@"
  '';

  scripts.check-all.exec = ''
    cargo test --manifest-path "$DEVENV_ROOT/../anchor-sdk/rust/Cargo.toml" --lib --tests
    cargo test --manifest-path "$DEVENV_ROOT/../anchor-core/Cargo.toml"
    cargo test --manifest-path "$DEVENV_ROOT/Cargo.toml" --lib --bins
  '';

  # Run a CI job exactly as GitHub runs it (../scripts/ci.sh job list).
  scripts.ci.exec = ''
    exec "$DEVENV_ROOT/../scripts/ci.sh" "$@"
  '';

  enterShell = ''
    echo "Anchor v2 GPUI development environment"
    rustc --version
    cargo --version
  '';
}
