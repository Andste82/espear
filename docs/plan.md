# ESPear: plan for the ESP32 microphone firmware

As of 2026-12-29

## Summary

ESPear is a Rust firmware that turns an ESP32, S3, C5 or C6 into a Wi-Fi microphone with an RTSP stream, a UART console and a web interface. It also fits the classic ESP32 without PSRAM, with one microphone: a test setup leaves at least 51 KB of RAM free.

The main decisions:

- **Base:** Rust with `std` on ESP-IDF, as before. The RTSP server is a separate library, [`rtsp-server-rs`](https://github.com/Andste82/rtsp-server-rs).
- **One microphone, many listeners:** One thread reads the microphone exactly once and passes the audio to RTSP and the web server.
- **Waterfall in the browser:** The browser computes the spectrum from the live audio. This costs the chip no extra RAM.
- **One list for all settings:** Console and web server use the same list. A new setting appears in both automatically.
- **Measure RAM first:** Milestone 1 checks the tightest chip before any features are built.
- **Repo:** ESPear has its [own private repo](https://github.com/Andste82/espear). Parts of the filters, the Wi-Fi code and the INMP441 driver come from `esp-rtsp-rs`.

## Chips and build

Chip and PSRAM are chosen before building. Most other settings can be changed at runtime.

| Chip | Processor | Internal RAM | PSRAM | I²S units |
| --- | --- | --- | --- | --- |
| ESP32 (classic) | Xtensa, 2 cores | [520 KB, of which 320 KB for data](https://docs.espressif.com/projects/esp-idf/en/v5.5/esp32/api-guides/memory-types.html) | optional, [4 MB directly usable](https://docs.espressif.com/projects/esp-faq/en/latest/software-framework/storage/psram.html) | [2](https://docs.espressif.com/projects/esp-idf/en/v5.5.7/esp32/api-reference/peripherals/i2s.html) |
| ESP32-S3 | Xtensa, 2 cores | [512 KB](https://products.espressif.com/api/user/file/Espressif_SoC_Product_Portfolio.pdf) | optional, [up to 32 MB addressable](https://docs.espressif.com/projects/esp-idf/en/v5.3.6/esp32s3/api-guides/external-ram.html) | 2 |
| ESP32-C5 | RISC-V, 1 core | [384 KB](https://documentation.espressif.com/esp32-c5_datasheet_en.html) | optional | 1 |
| ESP32-C6 | RISC-V, 1 core | 512 KB | [not possible](https://docs.espressif.com/projects/esp-faq/en/latest/software-framework/storage/psram.html) | 1 |

### Choosing the hardware

One file per board defines everything that belongs to the circuit board:

```toml
# boards/my-s3.toml
chip   = "esp32s3"   # esp32 | esp32s3 | esp32c5 | esp32c6
flash  = "8MB"
psram  = "8MB"       # "none" or a size
psram_mode = "octal" # quad | octal

[[mic]]
name = "mic0"
type = "inmp441"
bclk = 4
ws   = 5
data = 6
```

One command builds, one flashes. Both run in the dev container, on Windows through WSL 2:

```text
cargo xtask build --board my-s3
cargo xtask flash --board my-s3 --port /dev/ttyUSB0
```

- **What the command does:** It selects the Rust toolchain, target and ESP-IDF settings for the chip. Xtensa chips need their own Rust toolchain, which `espup` installs.
- **Check at build time:** Impossible combinations such as C6 with PSRAM stop with a clear message.
- **Check at startup:** The firmware compares the PSRAM it finds with the board file and warns if they differ.
- **Ready-made profiles:** one per chip. Your own boards are additional files.
- **Pinned versions:** Rust, ESP-IDF and all packages are pinned. `esp-rtsp-rs` follows moving development versions, and its CI is failing.
- **Starting point:** [`esp-idf-svc` 0.54.2](https://crates.io/crates/esp-idf-svc) and `esp-idf-hal` 0.48.0 with ESP-IDF 6.1.1. `libc` must be pinned to 0.2.191, because `esp-idf-sys` 0.39.0 does not build with 0.2.192. RISC-V needs a nightly no newer than the one in the dev container ([rust-lang/rust#164555](https://github.com/rust-lang/rust/issues/164555)). Milestone 1 has to confirm this combination on real boards.

## Architecture

The microphone is read in only one place. If the Wi-Fi stalls, at most the affected listener loses audio while recording continues.

```mermaid
flowchart LR
    mics["Microphones<br/>INMP441 and others over I²S"] --> audio["Audio thread<br/>reads exactly once, filters and amplifies,<br/>converts to 16 bits"]
    audio --> rtsp["RTSP server (library)<br/>buffers, packets and clients, for example /mic0"]
    audio --> web["Web server<br/>live audio over WebSocket,<br/>interface, status, changing settings"]
    web --> browser["Browser<br/>plays the audio,<br/>computes spectrum and waterfall"]
    console["Console<br/>UART0, for example with PuTTY"] --> settings["Settings<br/>one list for all, stored in flash"]
    web --> settings
    settings --> audio
```

The project has four parts:

| Part | Contents | Testable on a PC |
| --- | --- | --- |
| `core` | Settings, commands, filters, audio distribution | Yes |
| `firmware` | I²S, Wi-Fi, UART, web server, startup | In the emulator |
| `web` | HTML and JavaScript interface, compressed in flash | Yes, in a browser |
| `xtask` | Building, flashing, checking board files | Yes |

### Microphones

A new microphone only needs a small driver. Filters, levels, RTSP and the web server then work without further changes.

```rust
pub trait MicDriver: Send {
    /// In Hz
    fn sample_rate(&self) -> u32;
    /// Waits for samples in full resolution
    fn read(&mut self, samples: &mut [i32]) -> Result<usize, MicError>;
}
```

- **Connection to RTSP:** The audio thread writes finished samples into the library's input, for example for `/mic0`. This input is part of the [RTSP server plan](https://github.com/Andste82/rtsp-server-rs/blob/main/docs/plan.md).
- **Full resolution:** Filter and amplify first, then reduce to 16 bits. `esp-rtsp-rs` does it the other way round, which loses quiet sounds.
- **Sample rate:** configurable per microphone, 48 kHz by default. The chip supplies the microphone clock directly, so version 1 needs no resampler. Two microphones on the same I²S unit share the clock and therefore the rate. A new rate takes effect after a restart of the device, which takes about 5 seconds.
- **Computing load:** C5 and C6 have no floating-point unit. The filters use integer math there.
- **Filters:** 8th-order Butterworth, 48 dB per octave. A high-pass at 150 Hz takes about 28 dB off a hum at 100 Hz. On the classic ESP32, one filter takes 12 % of one core at 48 kHz, both take 21 %. The single core of C5 and C6 also copes with both, see [the load test](#load-test-on-s3-c5-and-c6).
- **Noise from the Wi-Fi:** Measured on 2026-12-29 with a classic ESP32 in a quiet room, sending disturbs the microphone. Between 300 and 1000 Hz, the noise is at -73 dB with the Wi-Fi off, at -45 dB while streaming, and at -57 dB while streaming with 5 dBm of sending power. The hum at exactly 100 Hz comes from the audio packets, one every 10 ms. Whether it gets in through the 3.3 V supply or through the air is open. Next test: capacitors at the microphone, 100 nF and 10 to 100 µF.

| Microphone type | ESP32 | S3 | C5 and C6 |
| --- | --- | --- | --- |
| Standard I²S such as INMP441, 2 per unit (left and right) | up to 4 | up to 4 | up to 2 |
| TDM, several microphones on one line | no | yes | yes, [C5 up to 16 channels](https://docs.espressif.com/projects/esp-idf/en/v6.1.1/esp32c5/api-reference/peripherals/i2s.html) |
| PDM with [conversion in the chip](https://docs.espressif.com/projects/esp-idf/en/v5.5.7/esp32/api-reference/peripherals/i2s.html) | yes | yes | no, only in software |

These are the hardware limits. RAM may run out earlier. Version 1 includes the INMP441 and the ICS-43434, which sends [the same format](https://cdn.sparkfun.com/assets/a/9/c/9/1/DS-000069-ICS-43434-v1.2.pdf). The ICS-43434 is not tested on hardware yet. TDM and PDM follow as additional drivers.

## Operation

### Console

The console runs on UART0 at 115200 baud. In PuTTY, the "Serial" connection type is all you need.

| Command | Effect |
| --- | --- |
| `help` | Show all commands |
| `show`, `get <name>`, `set <name> <value>` | Read and change settings |
| `wifi scan`, `wifi status` | Find networks, show connection and IP |
| `wifi connect` | Connect with the current settings, without a restart |
| `mic list`, `mic level` | Show microphones and live levels |
| `rtsp status` | Show streams, clients and lost packets |
| `mem` | Show free RAM, largest block and stack reserves |
| `log <level>` | Make logging quieter or more verbose |
| `reboot`, `factory-reset` | Restart, reset everything to factory settings |

- **First start:** `set wifi.ssid MyNetwork`, `set wifi.password`, then `wifi connect`. The password prompt hides the input.
- **Convenience:** Backspace and history work. Log lines do not break up what you are typing.
- **Boards with two USB ports:** The console is on the UART port. Support for the chip's second port can be added later.

### Settings

| Group | Examples | Takes effect |
| --- | --- | --- |
| `wifi` | Name, password, device name, static IP | After `wifi connect` or a restart |
| `mic0`, `mic1` | On or off, microphone or test tone, gain, high-pass and low-pass | Immediately |
| `audio` | Sample rate, buffer in ms | After a restart |
| `rtsp` | Port, password, maximum clients | Password immediately, the rest after a restart |
| `web` | Password, port, live audio on or off | Immediately, port after a restart |

Pins belong in the board file because they depend on the circuit board.

### Web server

- **Status:** Wi-Fi strength, RAM, uptime, levels, RTSP address to copy
- **Settings:** the same list as in the console, passwords are never shown
- **Live audio:** uncompressed 16-bit audio over a WebSocket, about 96 KB/s for 48 kHz mono
- **Spectrum and waterfall:**
    - 2048 points give a resolution of about 23 Hz at 48 kHz
    - Linear or logarithmic frequency axis, selectable color scale and sensitivity
    - Pause, frequency under the mouse pointer, display also works with sound off
- **Without HTTPS:** The browsers' modern audio component, [AudioWorklet, requires HTTPS](https://developer.mozilla.org/docs/Web/API/AudioWorklet). The plan therefore uses the older Web Audio playback with a small buffer. Sound only starts after a click, as browsers require.

### Passwords

Both passwords are built in from version 1 but optional. Empty means open, and the web interface points this out.

| Access | Method | Protection on the Wi-Fi |
| --- | --- | --- |
| RTSP | Digest from the library | Password never crosses the network in plain text |
| Web server | Login page with session, also covers live audio | Password can be read during login because there is no HTTPS |
| Console | None | Anyone with the cable has access and can reset passwords |

In flash, both passwords are stored only as hashes, while the Wi-Fi password is readable. The audio itself is unencrypted on both paths. HTTPS is left out for now because it would probably need too much RAM on the classic ESP32. The firmware therefore belongs on your own network only, not on the open internet.

## RAM on the classic ESP32 without PSRAM

**Measured on 2026-12-29: at least 51 KB stay free**, the largest block never fell below 64 KB in the reports. This is a classic ESP32 (revision 1.0) with one microphone input, 48 kHz, two RTSP listeners and one browser listener on a real Wi-Fi, measured five times for about a minute. The target of 40 KB is met.

- **Test setup:** `cargo xtask flash --board esp32 --ram-check` together with `tools/ram-check-load.py`. All buffers and stacks have the sizes of the table below.
- **What is real:** Wi-Fi, web server, I²S without a microphone, and the RTSP server `rtsp-server-rs` with its listeners over TCP. Console and settings only occupy their memory.
- **Processor speed matters:** At the default of 160 MHz, all three listeners together lost audio in every run. At 240 MHz, RTSP lost nothing in two runs of 45 seconds. The browser still had one gap of 70 ms, because its buffer holds only 100 ms. The firmware therefore runs the ESP32 and S3 at 240 MHz. C6 only reaches 160 MHz and has to be checked on a real board.
- **Found on the way:** Sending live audio needs its own thread with a 4 KB stack, which the table does not contain.

The estimate from before the measurement was 54 KB:

| Item | Assumption | KB |
| --- | --- | --- |
| **Available** | [Espressif's measurement with default Wi-Fi settings](https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-guides/wifi-driver/wifi-performance-and-power-save.html) | **144** |
| RTSP packet buffer | 200 ms of audio | 20 |
| TCP send buffers | 3 connections at 6 KB each | 18 |
| Live audio buffer | 100 ms of audio | 10 |
| I²S buffer | 40 ms at 32 bits | 8 |
| RTSP threads | Stack | 8 |
| Web server | Stack | 8 |
| Console | Stack and line buffer | 5 |
| Settings and status | Tables and text | 5 |
| RTSP clients | 2 at 2 KB each | 4 |
| Audio thread | Stack | 4 |
| **Total used** | | **90** |
| **Remaining** | | **54** |

Static data of the Rust firmware still has to be subtracted. Espressif measured with its own test program.

- **Target:** at least 40 KB free at all times, largest block at least 16 KB
- **Second microphone:** costs roughly another 30 KB. By the measurement this misses the target. One microphone is guaranteed on this chip.
- **Limits on this chip:** 2 RTSP clients and 1 live browser listener to begin with. Further ones get a clear refusal instead of dropouts.

**If it is not enough**, in this order:

1. Shrink the Wi-Fi buffers. Espressif measures 185 instead of 144 KB free this way, still with sufficient throughput.
2. Cut the RTSP buffer from 200 to 100 ms, which saves 10 KB.
3. Lower the sample rate to 32 kHz, which saves a third of all audio buffers.

**With PSRAM**, the large audio buffers move to external memory. This allows several seconds of buffering, more clients and more microphones. I²S buffers and thread stacks stay in internal RAM.

### Load test on S3, C5 and C6

Measured on real boards without a microphone, C5 and C6 on 2026-12-29, S3 on 2026-12-31, both filters on, 30 seconds each. RAM is the lowest value of the internal RAM.

| Board | 2 RTSP and 1 browser | 4 RTSP and 1 browser |
| --- | --- | --- |
| S3 with PSRAM | nothing lost, 126 KB free | nothing lost, 81 KB free |
| C5 with PSRAM | nothing lost, 39 KB free | nothing lost, 17 KB free |
| C5 without PSRAM | nothing lost, 30 KB free | overloaded, 4 KB free, but no restart |
| C6 | 1 packet lost, 153 KB free | 52 packets lost, 114 KB free |

- **S3:** Over UDP, two listeners in one minute and four in half a minute lost nothing either. The board is close to the access point (-44 dBm), and has 16 MB of flash and 8 MB of octal PSRAM.
- **C6:** The filters do not cause the lost packets. In three more runs with and three without filters, only runs without filters lost some.
- **Wi-Fi:** After a restart, the C5 needs about 13 seconds to get online, the C6 about 6. The C5 probably takes longer because it searches 2.4 and 5 GHz.

## Tests

Most tests run without a board. Real hardware is still needed for Wi-Fi, sound and final RAM figures.

| Level | What is tested | When |
| --- | --- | --- |
| PC | Commands, settings, filters, distribution to several listeners | On every change |
| Browser | Waterfall with known tones, playback without gaps | When the interface changes |
| Emulator | Startup, console, web server, RTSP and RAM on all four chips | On every change |
| Real chip | Wi-Fi, sound, final RAM figures | Before every release |

- **RTSP in the emulator:** The same test then plays the stream and checks the tone in it.
- **Emulator:** According to its documentation, [Espressif's esp-emu](https://github.com/espressif/esp-emulator) supports all four chips including Wi-Fi, also the S3. The 5 GHz band is missing for the C5.
- **Microphone in the emulator:** According to the [release notes](https://github.com/espressif/esp-emulator/releases), a WAV file can replace the I²S microphone. The project documentation even lists a virtual INMP441. This allows automatic tests of the whole path from microphone to RTSP stream.
- **Limitation:** Throughput and timing are not meaningful there.
- **In use since milestone 2:** `cargo xtask emulator-test` feeds a test tone to the microphone and checks its level, types the Wi-Fi credentials on the console, restarts the device and waits until it is online. CI runs it for all four chips.

## Milestones

Each milestone ends with something you can try out.

1. **Foundation and RAM check:** All four chips build in CI and start in the emulator. A test setup on the classic ESP32 measures Wi-Fi, web server and audio buffers together.
    - If less than 40 KB stay free, the budget is adjusted before milestone 2.
2. **Console, settings, Wi-Fi:** Enter credentials via PuTTY. After a restart, the device connects on its own.
    - After every interruption it connects again without a restart and never gives up. The delay between attempts doubles from 1 second up to 2 minutes and starts over once the device has an IP address.
    - RTSP and web server keep running meanwhile, listeners simply connect again.
    - Tested on a classic ESP32 on 2026-12-29: online about 5 seconds after a restart, also with a static IP.
    - Router switched off and on again on 2026-12-29 with ESP32, C5 and C6 at the same time: all three reconnected on their own after about 2.5 minutes without a restart, and RTSP delivered data again afterwards. The delay grew up to 64 seconds, the maximum of 2 minutes was not reached.
3. **Microphone and distribution:** The INMP441 runs with filters, and `mic level` shows the level.
    - The distribution to RTSP and browser follows with these listeners in milestones 4 and 6.
4. **RTSP:** VLC and ffmpeg play `/mic0`, also with two listeners at once and with a password. This requires the first version of the RTSP library.
    - Tested on a classic ESP32 on 2026-12-29 with ffmpeg over TCP: two listeners without lost packets, a third one is refused, wrong passwords are refused, and the stream works again after an interrupted Wi-Fi. At least 111 KB of RAM stay free with two listeners, still without the web server.
    - UDP tested on C5 and C6 on 2026-12-29 with the test tone: VLC on Windows records it without gaps, and one or two listeners on the C5 lose nothing.
    - With two UDP listeners, the C6 lost 69 packets in one minute. About every 30 seconds its Wi-Fi hardly accepts packets for about 0.3 seconds, and the RTSP library dropped them at once. Since it sends them again, 22 were lost in about 7 minutes, and none in 2 minutes with `audio.buffer` at 400 ms.
    - Over TCP, the C6 loses packets too: 23 to 262 per minute with two listeners and a browser. With `audio.buffer` at 400 ms, it lost nothing in four runs over TCP and four over UDP, each about one minute at a signal of -60 dBm, and at least 126 KB of RAM stayed free. 400 ms is therefore the default on the C6, the other chips keep 200 ms.
    - Open: why the Wi-Fi of the C6 pauses, and whether 400 ms are enough with a weak signal.
5. **Web server:** Status, settings and login in the browser.
    - Done on 2026-12-29, tested in Chromium with a classic ESP32. With two RTSP listeners and an open page, at least 84 KB of RAM stay free and no packet is lost.
6. **Live audio and waterfall:** Listen and watch in the browser while RTSP keeps running.
    - Done on 2026-12-29, tested in Chromium with a classic ESP32: 28 seconds without a gap, known tones appear at the right frequency and level.
    - With two RTSP listeners and one browser for 45 seconds, at least 50 KB of RAM stayed free. RTSP lost one packet in one of two runs.
    - With a weak Wi-Fi signal (-72 to -78 dBm), the same load lost several hundred packets in some runs, and only 40 KB of RAM stayed free. That is exactly the target, without any reserve.
    - The buffer holds 200 instead of 100 ms and only takes RAM while somebody listens.
7. **Several microphones and PSRAM:** Two INMP441 as a pair, longer buffers with PSRAM.
    - Not needed at the moment, and there is no hardware to test it. Board files, drivers and stream paths already allow for several microphones.
8. **Acceptance:** Wi-Fi, sound and RAM on real hardware with all four chips.
    - ESP32 done. S3, C5 and C6: Wi-Fi, RAM and the test tone done, sound with a microphone is missing.

**Deliberately later:** updates over Wi-Fi, HTTPS, TDM and PDM microphones, a resampler for several rates from one microphone, setup through the device's own Wi-Fi hotspot, LED control.

## Risks

| Risk | Countermeasure |
| --- | --- |
| Not enough RAM on the classic ESP32 | Measurement in milestone 1, three savings steps are ready |
| Rust packages do not match the ESP-IDF version, as they are [maintained by the community](https://crates.io/crates/esp-idf-sys) | Pin versions, upgrade only after CI passes on all chips |
| Weak Wi-Fi causes dropouts | Buffer adjustable in ms, lost packets visible in console and web interface |
| Emulator behaves differently from the chip | Final RAM figures only from real hardware |

## Open questions

- [ ] Which boards are available, with how much PSRAM and which pins? The first board files are based on this.
