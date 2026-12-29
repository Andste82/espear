# Development image for ESPear: ESP-IDF and Rust for all four target chips
# (ESP32, ESP32-S3, ESP32-C5, ESP32-C6), flashing tools and the emulator.
# Nothing is copied from the repository, versions are pinned below.
FROM ubuntu:26.04

ENV DEBIAN_FRONTEND=noninteractive
ENV RUSTUP_HOME=/usr/local/rustup
ENV CARGO_HOME=/usr/local/cargo
ENV PATH=/usr/local/cargo/bin:$PATH

# Base tools, what ESP-IDF needs (cmake to libusb), libclang for bindgen,
# picocom for the serial console, ffmpeg for testing the RTSP stream, Node.js
# for the web interface and the coding assistant CLI, GitHub CLI.
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    git \
    openssh-client \
    sudo \
    xz-utils \
    unzip \
    ripgrep \
    fd-find \
    jq \
    less \
    nano \
    build-essential \
    pkg-config \
    libssl-dev \
    cmake \
    ninja-build \
    ccache \
    flex \
    bison \
    gperf \
    python3 \
    python3-venv \
    python3-pip \
    libffi-dev \
    libusb-1.0-0 \
    libudev-dev \
    clang \
    libclang-dev \
    picocom \
    ffmpeg \
    nodejs \
    npm \
    gh \
    && rm -rf /var/lib/apt/lists/*

# ESP-IDF with the compilers for all four chips.
ARG IDF_VERSION=v6.1.1
ENV IDF_PATH=/opt/esp-idf
ENV IDF_TOOLS_PATH=/opt/espressif
RUN git clone --depth 1 --recursive --shallow-submodules --branch $IDF_VERSION \
       https://github.com/espressif/esp-idf.git $IDF_PATH \
    && $IDF_PATH/install.sh esp32,esp32s3,esp32c5,esp32c6 \
    && rm -rf $IDF_TOOLS_PATH/dist

# Rust: stable for the host (core, xtask), nightly with rust-src for the RISC-V
# chips, whose std is built from source (build-std). Newer nightlies cannot build
# std for ESP-IDF yet, see rust-lang/rust#164555.
ARG RUSTUP_VERSION=1.29.4
ARG RUSTUP_SHA256_X86_64=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13
ARG RUSTUP_SHA256_AARCH64=62688ed6e38d7331725d3d7d6029811188350be85d74f07f6edf22929a8a9125
ARG RUST_VERSION=1.101.0
ARG RUST_NIGHTLY=nightly-2026-10-19
RUN arch="$(uname -m)" \
    && case "$arch" in \
         x86_64) sha="$RUSTUP_SHA256_X86_64" ;; \
         aarch64) sha="$RUSTUP_SHA256_AARCH64" ;; \
         *) echo "unsupported host: $arch" >&2; exit 1 ;; \
       esac \
    && curl -sSfL -o /tmp/rustup-init \
       https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/$arch-unknown-linux-gnu/rustup-init \
    && echo "$sha  /tmp/rustup-init" | sha256sum -c - \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --no-modify-path --profile minimal \
       --default-toolchain $RUST_VERSION --component rustfmt --component clippy \
    && rustup toolchain install $RUST_NIGHTLY --profile minimal \
       --component rust-src --component rustfmt --component clippy \
    && rm /tmp/rustup-init

# Cargo tools: espup installs the Xtensa toolchain, espflash flashes,
# ldproxy links Rust programs for ESP-IDF.
ARG ESPUP_VERSION=0.19.0
ARG ESPFLASH_VERSION=4.7.0
ARG LDPROXY_VERSION=0.3.5
RUN cargo install --locked espup --version $ESPUP_VERSION \
    && cargo install --locked espflash --version $ESPFLASH_VERSION \
    && cargo install --locked ldproxy --version $LDPROXY_VERSION \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git

# Rust for the Xtensa chips (ESP32, ESP32-S3), selected with `cargo +esp`.
# `--std` leaves out a second GCC, the one of ESP-IDF is used.
# `--skip-version-parse` avoids the GitHub API and its rate limit.
ARG ESP_RUST_VERSION=1.100.0.0
RUN espup install --std --targets esp32,esp32s3 \
       --toolchain-version $ESP_RUST_VERSION --skip-version-parse --export-file /opt/export-esp.sh

# esp-emu: Espressif's emulator, runs the firmware without a board.
ARG ESP_EMU_VERSION=1.6.0
ARG ESP_EMU_SHA256_X86_64=702c6b3e10eeca2634c4a760cb7f03997a47cbf30c58fc155c95f7b610402dec
ARG ESP_EMU_SHA256_AARCH64=c13ae18cf8733aa95242a3c232b281b597ab5bc36b80d0fdf0bdf66149217f3f
RUN arch="$(uname -m)" \
    && case "$arch" in \
         x86_64) sha="$ESP_EMU_SHA256_X86_64" ;; \
         aarch64) sha="$ESP_EMU_SHA256_AARCH64" ;; \
         *) echo "unsupported host: $arch" >&2; exit 1 ;; \
       esac \
    && name="esp-emu-$ESP_EMU_VERSION-$arch-unknown-linux-gnu" \
    && curl -sSfL -o /tmp/esp-emu.tar.gz \
       https://github.com/espressif/esp-emulator/releases/download/v$ESP_EMU_VERSION/$name.tar.gz \
    && echo "$sha  /tmp/esp-emu.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/esp-emu.tar.gz -C /opt \
    && ln -s /opt/$name/esp-emu /usr/local/bin/esp-emu \
    && rm /tmp/esp-emu.tar.gz

# Coding assistant CLI
RUN npm install -g @anthropic-ai/claude-code

# Private Cargo dependencies: cargo fetches with git, and git gets the
# GITHUB_TOKEN of .devcontainer/.env through the GitHub CLI.
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true
RUN git config --system credential.https://github.com.helper '!gh auth git-credential' \
    && git config --system --add safe.directory /workspace

# esp-idf-sys uses the ESP-IDF above instead of downloading its own. Every
# shell activates it together with the libclang of the Xtensa toolchain.
ENV ESP_IDF_TOOLS_INSTALL_DIR=fromenv
RUN printf '%s\n' \
       '. /opt/esp-idf/export.sh >/dev/null' \
       '. /opt/export-esp.sh' \
       | tee -a /root/.bashrc >> /root/.profile

WORKDIR /workspace

CMD ["/bin/bash"]
