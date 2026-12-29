FROM ubuntu:22.04

ARG DEBIAN_FRONTEND=noninteractive
ARG RUST_VERSION=1.100.1

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        clang \
        cmake \
        curl \
        file \
        git \
        imagemagick \
        libasound2 \
        libavcodec-dev \
        libavdevice-dev \
        libavfilter-dev \
        libavformat-dev \
        libavutil-dev \
        libclang-dev \
        libdbus-1-dev \
        libdrm-dev \
        libfontconfig1-dev \
        libfreetype-dev \
        libfuse2 \
        libgbm-dev \
        libjack-jackd2-0 \
        libssl-dev \
        libswresample-dev \
        libswscale-dev \
        libva-dev \
        libvulkan-dev \
        libwayland-dev \
        libx264-dev \
        libxcb1-dev \
        libxkbcommon-dev \
        libxkbcommon-x11-dev \
        lld \
        llvm-dev \
        nasm \
        pkg-config \
        protobuf-compiler \
        xz-utils \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup
ENV CARGO_HOME=/opt/cargo
ENV PATH=/opt/cargo/bin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
ENV RUSTUP_NO_UPDATE_CHECK=1

RUN curl --proto '=https' --tlsv1.2 -fsS https://sh.rustup.rs -o /tmp/rustup-init.sh \
    && sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain "${RUST_VERSION}" \
    && rm /tmp/rustup-init.sh \
    && chmod -R a+rX /opt/cargo /opt/rustup \
    && rustc --version \
    && cargo --version

WORKDIR /workspace
