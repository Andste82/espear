# ESPear

ESP32 firmware in Rust: a Wi-Fi microphone with an RTSP stream, a UART console and a web interface.

**Status:** milestone 6. The device streams the microphone over RTSP and into the browser, stays connected to the Wi-Fi and is set up on its console or in the browser. A separate test setup measures the RAM under load.

Target chips: ESP32 (classic, also without PSRAM), ESP32-S3, ESP32-C5 and ESP32-C6. All four are tested on real boards, so far with a microphone only on the ESP32 and with the test tone on the others.

See the [project plan](docs/plan.md) for architecture, RAM budget and milestones.

## Installing in the browser

**[andste82.github.io/espear](https://andste82.github.io/espear/)** flashes a board and sets it up, without any tools. It needs Chrome or Edge on a computer.

1. Connect the board by USB. If it has two ports, use the one labelled UART.
2. Choose model and version, and whether to keep or erase the settings. Click "Flash".
3. Enter Wi-Fi and passwords. They go to the device by USB only.

The microphone has to be wired as in [this table](#connecting-the-microphone). For other pins, build the firmware yourself.

## Development container

The [dev container](.devcontainer/Dockerfile) has everything needed for all four chips: ESP-IDF, the Rust toolchains, `espflash` and the emulator `esp-emu`. It needs Docker on Linux, or on Windows through WSL 2.

1. Optional: copy `.devcontainer/.env.example` to `.devcontainer/.env` and enter a GitHub token. Only `gh` and pushing from inside the container need it.
2. Run `.devcontainer/start.sh`. The first start builds the image and takes a while. In VS Code, use "Reopen in Container" instead.
3. Run `.devcontainer/start.sh rebuild` after changing the Dockerfile.

- **Serial ports:** Boards appear as `/dev/ttyUSB0` or `/dev/ttyACM0`, also when plugged in later. Open the console with `picocom -b 115200 /dev/ttyUSB0`. On Windows, the board first has to be passed to WSL 2 with [usbipd-win](https://learn.microsoft.com/windows/wsl/connect-usb).
- **Toolchains:** `cargo +esp` builds for ESP32 and ESP32-S3, the pinned nightly builds for ESP32-C5 and ESP32-C6.

## Building

Run these commands inside the dev container:

```sh
cargo xtask check                                # check all board files
cargo xtask build --board esp32s3                # build the firmware
cargo xtask flash --board esp32s3 --port /dev/ttyUSB0   # build, flash, open the console
cargo xtask emulate --board esp32s3              # build and run without a board
cargo xtask emulator-test --board esp32s3        # set up the Wi-Fi, restart, check stream and web interface
cargo test                                       # tests of core and xtask, no chip needed
```

Each file in [`boards/`](boards) describes one circuit board. For your own board, copy the profile of the chip, for example to `boards/my-s3.toml`, and build with `--board my-s3`. The microphone pins in the profiles are only suggestions.

- **First build:** It also compiles ESP-IDF and takes several minutes. Each board has its own directory under `target/boards`, so switching between boards stays fast.
- **Layout:** `core` holds everything that runs without hardware, `firmware` the part for the chips, `web` the pages for the browser, `xtask` the commands above.

### The page for flashing

[`web/flasher`](web/flasher) is the page above. To try it with your own build:

```sh
cargo xtask flasher-image --board esp32          # repeat for more boards
tools/flasher-site.py target/flasher-site --nightly target/flasher "my build"
python3 -m http.server --directory target/flasher-site   # then open http://localhost:8000
```

- **Nightly:** Every push to `main` updates the page, as soon as CI has passed.
- **Release:** Set `version` in `Cargo.toml`, then push the tag: `git tag v0.1.0 && git push origin v0.1.0`. CI creates the release on GitHub, and the page offers the latest one.

### Measuring RAM

`--ram-check` builds a test setup instead of the firmware. It runs Wi-Fi, web server, I²S and all audio buffers at once. It has no password, so use it on a test network only.

1. Create `wifi-credentials.json`, which git ignores: `{"SSID": "...", "Password": "..."}`
2. Run `cargo xtask flash --board esp32 --ram-check`. The console shows the address of the device.
3. Run `tools/ram-check-load.py <address>`. It plays two RTSP listeners and one browser, `--rtsp` and `--browser` change that. After one minute the console shows whether the target is met.

## First start

Open the console on the UART port of the board with 115200 baud, for example with PuTTY ("Serial") or `picocom`. Then enter the Wi-Fi:

```text
> set wifi.ssid MyNetwork
> set wifi.password
New value, input is hidden:
> wifi connect
```

The device stores this and connects on its own after every restart. `help` shows all commands, `show` all settings.

### Connecting the microphone

One INMP441 or ICS-43434, on these GPIOs:

| Microphone | ESP32 | ESP32-S3 | ESP32-C5 | ESP32-C6 |
| --- | --- | --- | --- | --- |
| SCK (bit clock) | 26 | 4 | 8 | 18 |
| WS (word select) | 25 | 5 | 9 | 19 |
| SD (data) | 33 | 6 | 10 | 20 |
| VDD | 3.3 V | 3.3 V | 3.3 V | 3.3 V |
| GND | GND | GND | GND | GND |
| L/R | GND | GND | GND | GND |

- **ICS-43434:** Set `type = "ics43434"` in the file of your board under `boards/`, then build and flash again. Not tested on hardware yet.
- **Other pins:** Change `bclk`, `ws` and `data` in the same file. `mic list` shows the pins in use.
- **L/R:** GND selects the left channel, which the board files expect. An open L/R pin causes gaps.
- **Test:** `mic level` shows whether the microphone works.
- **Without a microphone:** `set mic0.source tone` plays a test tone of 1 kHz instead, through filters, gain, RTSP and browser. `set mic0.source mic` switches back.

### Listening

`rtsp status` shows the address, for example `rtsp://192.168.1.50:8554/mic0`. Open it in VLC under "Open Network Stream", or run:

```sh
ffplay -rtsp_transport tcp rtsp://192.168.1.50:8554/mic0
```

- **Little delay:** VLC buffers about a second. `tools/listen.py <address>` plays with much less, on Linux and in WSL 2.
- **Password:** Without one, everybody in the network can listen. After `set rtsp.password`, the address is `rtsp://espear:<password>@192.168.1.50:8554/mic0`.
- **Too quiet or too loud:** `set mic0.gain 20` changes the gain at once, `mic level` shows the result.
- **Hum:** `set mic0.highpass 150` removes low hum, `set mic0.lowpass 8000` removes hiss.

### Web interface

Open `http://<address of the device>` in a browser. The page shows level, stream address and status, and changes all settings. `wifi status` on the console shows the address.

"Listen" plays the microphone and shows spectrum and waterfall, one browser at a time. `set web.live off` switches this off.

Without `web.password`, everybody in the network can listen and change the settings. The login is not encrypted, so use the device in your own network only. Forgotten passwords can be replaced on the console.

## License

[MIT](LICENSE)
