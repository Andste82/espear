# ESPear

ESP32 firmware in Rust: a Wi-Fi microphone with an RTSP stream, a UART console and a web interface.

**Status:** planning, there is no firmware code yet.

Target chips: ESP32 (classic, also without PSRAM), ESP32-S3, ESP32-C5 and ESP32-C6.

See the [project plan](docs/plan.md) for architecture, RAM budget and milestones.

## Development container

The [dev container](.devcontainer/Dockerfile) has everything needed for all four chips: ESP-IDF, the Rust toolchains, `espflash` and the emulator `esp-emu`. It needs Docker on Linux, or on Windows through WSL 2.

1. Copy `.devcontainer/.env.example` to `.devcontainer/.env` and enter a GitHub token. It gives access to the private `rtsp-server-rs` dependency.
2. Run `.devcontainer/start.sh`. The first start builds the image and takes a while. In VS Code, use "Reopen in Container" instead.
3. Run `.devcontainer/start.sh rebuild` after changing the Dockerfile.

- **Serial ports:** Boards appear as `/dev/ttyUSB0` or `/dev/ttyACM0`, also when plugged in later. Open the console with `picocom -b 115200 /dev/ttyUSB0`. On Windows, the board first has to be passed to WSL 2 with [usbipd-win](https://learn.microsoft.com/windows/wsl/connect-usb).
- **Toolchains:** `cargo +esp` builds for ESP32 and ESP32-S3, the pinned nightly builds for ESP32-C5 and ESP32-C6.
