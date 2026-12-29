#!/usr/bin/env bash
# Adds Rust and the tools to the container espressif/idf, for CI only.
# All versions come from the dev container, so both stay the same.
set -euo pipefail

dockerfile="$(dirname "$0")/../.devcontainer/Dockerfile"
arg() { sed -n "s/^ARG $1=//p" "$dockerfile"; }

[[ "$(git -C "$IDF_PATH" describe --tags)" == "$(arg IDF_VERSION)" ]] || {
  echo "ESP-IDF of this container differs from the dev container" >&2
  exit 1
}

export RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH="/opt/cargo/bin:$PATH"
target=x86_64-unknown-linux-gnu
tmp="$(mktemp -d)"
download() { curl -sSfL --retry 3 -o "$tmp/$1" "$2"; }

download rustup-init "https://static.rust-lang.org/rustup/archive/$(arg RUSTUP_VERSION)/$target/rustup-init"
echo "$(arg RUSTUP_SHA256_X86_64)  $tmp/rustup-init" | sha256sum -c -
chmod +x "$tmp/rustup-init"
"$tmp/rustup-init" -y --no-modify-path --profile minimal --default-toolchain "$(arg RUST_VERSION)"
rustup toolchain install "$(arg RUST_NIGHTLY)" --profile minimal --component rust-src --component rustfmt --component clippy

esp_rs=https://github.com/esp-rs
download espup "$esp_rs/espup/releases/download/v$(arg ESPUP_VERSION)/espup-$target"
download espflash.zip "$esp_rs/espflash/releases/download/v$(arg ESPFLASH_VERSION)/espflash-$target.zip"
install -m 755 "$tmp/espup" /opt/cargo/bin/espup
unzip -q "$tmp/espflash.zip" espflash -d /opt/cargo/bin
cargo install --locked ldproxy --version "$(arg LDPROXY_VERSION)"
espup install --std --targets esp32,esp32s3 --toolchain-version "$(arg ESP_RUST_VERSION)" \
  --skip-version-parse --export-file /opt/export-esp.sh

emu="esp-emu-$(arg ESP_EMU_VERSION)-$target"
download esp-emu.tar.gz "https://github.com/espressif/esp-emulator/releases/download/v$(arg ESP_EMU_VERSION)/$emu.tar.gz"
echo "$(arg ESP_EMU_SHA256_X86_64)  $tmp/esp-emu.tar.gz" | sha256sum -c -
tar -xzf "$tmp/esp-emu.tar.gz" -C /opt
ln -s "/opt/$emu/esp-emu" /opt/cargo/bin/esp-emu
rm -r "$tmp"

cat > /opt/ci-env.sh <<ENV
export RUSTUP_HOME=$RUSTUP_HOME CARGO_HOME=$CARGO_HOME PATH="/opt/cargo/bin:\$PATH"
. $IDF_PATH/export.sh >/dev/null
. /opt/export-esp.sh
ENV
