# Builds and screenshots the Linux Rust app under Xvfb. See docs/rust-port.md.
#
# GPUI paints through Vulkan, and Xvfb has no GPU, so the app renders with
# Mesa's software driver. Mesa 22.3 (Debian 12) creates the window but never
# paints it; Ubuntu 24.04's Mesa paints correctly. Keep this image on a Mesa
# release that renders, and let `shot` in capture.sh catch a blank frame.

# Multi-architecture index, so arm64 and x86_64 hosts build the same release.
ARG UBUNTU_BASE=ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
FROM ${UBUNTU_BASE}

# Must be no older than the base image, or its packages are ahead of the archive.
ARG APT_SNAPSHOT=20261201T000000Z
ARG RUST_TOOLCHAIN
ARG UV_VERSION=0.13.12

# The base image has no CA certificates yet. apt still checks the snapshot's
# signed Release files, so only TLS peer checks are skipped, as in
# tools/ssh_fixture/Dockerfile.
RUN set -eux; \
    printf '%s\n' \
      "APT::Snapshot \"$APT_SNAPSHOT\";" \
      'Acquire::Snapshots::URI::Host::archive.ubuntu.com "https://snapshot.ubuntu.com/ubuntu/@SNAPSHOTID@/";' \
      'Acquire::Snapshots::URI::Host::security.ubuntu.com "https://snapshot.ubuntu.com/ubuntu/@SNAPSHOTID@/";' \
      'Acquire::Snapshots::URI::Host::ports.ubuntu.com "https://snapshot.ubuntu.com/ubuntu/@SNAPSHOTID@/";' \
      'Acquire::https::snapshot.ubuntu.com::Verify-Peer "false";' \
      > /etc/apt/apt.conf.d/99ghosthub-snapshot; \
    export DEBIAN_FRONTEND=noninteractive; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      build-essential ca-certificates clang cmake curl ffmpeg fonts-dejavu-core \
      git imagemagick libfontconfig-dev libvulkan1 libwayland-dev libx11-xcb-dev \
      libxkbcommon-x11-dev lld llvm mesa-vulkan-drivers pkg-config tmux x11-utils \
      xdotool xvfb; \
    rm -f /etc/apt/apt.conf.d/99ghosthub-snapshot; \
    rm -rf /var/lib/apt/lists/*

# The toolchain lives in the image, readable by the uid that runs captures.
ENV RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:$PATH
RUN set -eux; \
    test -n "$RUST_TOOLCHAIN"; \
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | \
      CARGO_HOME=/usr/local/cargo sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain "$RUST_TOOLCHAIN" --component clippy,rustfmt; \
    curl -LsSf "https://astral.sh/uv/$UV_VERSION/install.sh" | \
      env UV_INSTALL_DIR=/usr/local/bin UV_NO_MODIFY_PATH=1 sh; \
    chmod -R a+rX /usr/local/rustup /usr/local/cargo

# A new cache volume copies this directory's mode, so the uid that runs
# captures can write to it.
RUN mkdir -m 1777 /cache

USER 1000:1000
