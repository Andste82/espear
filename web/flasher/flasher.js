import { ESPLoader, Transport } from "./esptool.js";
import { Device, DeviceError, HIDDEN_PROMPT, Terminal } from "./device.js";

const $ = (selector) => document.querySelector(selector);
const terminal = new Terminal($("#terminal"));

/** USB port that is part of the chip. The console of ESPear is not there. */
const USB_OF_THE_CHIP = { vendor: 0x303a, product: 0x1001 };
const FLASH_BAUD = 460800;
const WIFI_TIMEOUT = 45_000;
const REMARKS = { esp32s3: "Not tested on real hardware yet." };

let firmware = {};
/** Connected console, `null` without one */
let device = null;
/** Settings as they are on the device */
let current = {};
let busy = false;
let levelRunning = false;

// ---- Choosing the firmware

const chosen = (name) => $(`input[name=${name}]:checked`)?.value;
const channel = () => firmware[chosen("channel")];
const board = () => channel()?.boards.find((board) => board.board === $("#board").value);

function boardTitle({ board, chip, flash_mb, psram_mb }) {
  const own = board === chip.toLowerCase().replace("-", "") ? "" : ` "${board}"`;
  return `${chip}${own} – ${flash_mb} MB flash, ${psram_mb ? `${psram_mb} MB PSRAM` : "no PSRAM"}`;
}

function showBoards() {
  const before = $("#board").value;
  $("#board").replaceChildren(
    ...channel().boards.map((board) => new Option(boardTitle(board), board.board)),
  );
  if (channel().boards.some((board) => board.board === before)) $("#board").value = before;
  showBoard();
}

function showBoard() {
  const { mics, board: name } = board();
  $("#remark").textContent = REMARKS[name] ?? "";
  const wires = (mic) => [
    ["SCK (bit clock)", `GPIO ${mic.bclk}`],
    ["WS (word select)", `GPIO ${mic.ws}`],
    ["SD (data)", `GPIO ${mic.data}`],
    ["VDD", "3.3 V"],
    ["GND", "GND"],
    ["L/R", mic.channel === "left" ? "GND" : "3.3 V"],
  ];
  $("#pins").replaceChildren(
    ...mics.flatMap(wires).map((cells) => {
      const row = document.createElement("tr");
      row.append(...cells.map((text) => Object.assign(document.createElement("td"), { textContent: text })));
      return row;
    }),
  );
}

async function loadFirmwareList() {
  const response = await fetch("firmware.json", { cache: "no-cache" });
  if (!response.ok) throw new Error(`The list of firmware versions is missing (${response.status}).`);
  firmware = await response.json();
  for (const name of ["release", "nightly"]) {
    const input = $(`input[name=channel][value=${name}]`);
    input.disabled = !firmware[name];
    $(`#${name}-name`).textContent = firmware[name]?.name ?? "none yet";
  }
  $(`input[name=channel][value=${firmware.release ? "release" : "nightly"}]`).checked = true;
  showBoards();
}

// ---- State of the page

function update() {
  const connected = device !== null;
  const locked = busy || levelRunning;
  $("#choice").disabled = locked;
  $("#flash").disabled = locked || !board();
  $("#connect").disabled = locked;
  $("#connect").textContent = connected ? "Disconnect" : "Connect without flashing";
  $("#setup").disabled = !connected || locked;
  $("#setup-hint").hidden = connected;
  $("#level").disabled = !connected || busy;
  $("#level").textContent = levelRunning ? "Stop" : "Show level";
  $("#command").disabled = !connected || locked;
}

function progress(text, value) {
  $("#progress").hidden = false;
  $("#phase").textContent = text;
  const bar = $("#bar");
  // Without a value, the bar only shows that something is going on.
  if (value === undefined) bar.removeAttribute("value");
  else bar.value = value;
  $("#percent").textContent = value === undefined ? "" : `${Math.floor(value * 100)} %`;
}

function message(selector, text, kind = "") {
  const node = $(selector);
  node.textContent = text;
  node.className = `message ${kind}`;
}

/** Runs one action at a time and shows its error at `selector`. */
async function action(selector, work) {
  if (busy) return;
  busy = true;
  update();
  message(selector, "");
  try {
    await work();
  } catch (error) {
    // Closing the list of ports is not an error.
    if (error.name !== "NotFoundError") {
      console.error(error);
      const text = explain(error);
      message(selector, text, "error");
      terminal.note(text, "error");
    }
  } finally {
    busy = false;
    update();
  }
}

function explain(error) {
  if (error.name === "InvalidStateError" || /failed to open/i.test(error.message)) {
    return "The serial port cannot be opened. Close other programs that use it, for example PuTTY or picocom.";
  }
  return error.message;
}

// ---- Flashing

async function download(board, name) {
  const total = board.parts.reduce((sum, part) => sum + part.size, 0);
  let loaded = 0;
  return Promise.all(
    board.parts.map(async (part) => {
      // The checksum in the address avoids old files from the cache.
      const response = await fetch(`firmware/${name}/${part.file}?${part.sha256.slice(0, 16)}`);
      if (!response.ok) throw new Error(`${part.file} cannot be downloaded (${response.status}).`);
      const data = new Uint8Array(await response.arrayBuffer());
      const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
      const text = [...hash].map((byte) => byte.toString(16).padStart(2, "0")).join("");
      if (text !== part.sha256) throw new Error(`${part.file} is damaged, reload the page.`);
      loaded += data.length;
      progress("Downloading", loaded / total);
      return { data, address: part.offset };
    }),
  );
}

/** Stops before anything is written if the firmware does not fit the chip. */
async function checkChip(loader, board) {
  const found = loader.chip.CHIP_NAME;
  if (found !== board.chip) {
    const match = channel().boards.find((other) => other.chip === found);
    if (!match) throw new Error(`This is an ${found}, which ESPear does not support. Nothing was changed.`);
    $("#board").value = match.board;
    showBoard();
    throw new Error(
      `This is an ${found}, not an ${board.chip}. Nothing was changed. ` +
        `The model is now set to ${found}, check it and flash again.`,
    );
  }
  const size = parseInt(await loader.detectFlashSize(), 10);
  if (size < board.flash_mb) {
    throw new Error(
      `This board has only ${size} MB of flash, the firmware needs ${board.flash_mb} MB. Nothing was changed.`,
    );
  }
}

async function flash() {
  const target = board();
  const erase = chosen("mode") === "erase";
  const name = chosen("channel");
  await disconnect();
  const port = await navigator.serial.requestPort();

  $("#done").hidden = true;
  terminal.clear();
  terminal.note(`ESPear ${channel().name} for ${boardTitle(target)}`);
  progress("Downloading", 0);
  const fileArray = await download(target, name);

  progress("Connecting to the chip");
  const transport = new Transport(port);
  const loader = new ESPLoader({
    transport,
    baudrate: FLASH_BAUD,
    terminal: {
      clean() {},
      writeLine: (text) => terminal.write(`${text}\n`),
      write: (text) => terminal.write(text),
    },
  });
  try {
    try {
      await loader.main();
    } catch (error) {
      throw new Error(
        `${explain(error)} If the chip does not answer, hold the BOOT button while it connects, and try another USB cable.`,
      );
    }
    await checkChip(loader, target);
    if (erase) {
      progress("Erasing everything, this takes up to a minute");
      await loader.eraseFlash();
    }
    const total = fileArray.reduce((sum, file) => sum + file.data.length, 0);
    progress("Writing", 0);
    await loader.writeFlash({
      fileArray,
      flashSize: "keep",
      flashMode: "keep",
      flashFreq: "keep",
      eraseAll: false,
      compress: true,
      reportProgress(index, written) {
        const before = fileArray.slice(0, index).reduce((sum, file) => sum + file.data.length, 0);
        progress("Writing", Math.min(1, (before + written) / total));
      },
    });
  } catch (error) {
    progress("Failed", 0);
    // Back to the firmware that is on the chip
    await loader.after().catch(() => {});
    throw error;
  } finally {
    await transport.disconnect().catch(() => {});
  }

  progress("Flashed and verified", 1);
  terminal.note("Flashed and verified, restarting …");
  if (isUsbOfTheChip(port)) {
    await openDevice(port, true);
    await disconnect();
    message(
      "#flash-message",
      "Flashed. This is the USB port of the chip, the console of ESPear is on the other port, " +
        "often labelled UART. Plug the cable in there and click “Connect without flashing”.",
      "good",
    );
    return;
  }
  await openDevice(port, true);
  if (!(await device.waitForStart(20_000))) {
    throw new Error("Flashed, but ESPear does not start. The terminal shows why.");
  }
  await readSettings();
  message("#flash-message", "Flashed. ESPear is running, continue with the setup.", "good");
}

function isUsbOfTheChip(port) {
  const { usbVendorId, usbProductId } = port.getInfo();
  return usbVendorId === USB_OF_THE_CHIP.vendor && usbProductId === USB_OF_THE_CHIP.product;
}

// ---- Connection to the console

async function openDevice(port, restart) {
  const opened = new Device(port, terminal, () => {
    if (device !== opened) return;
    device = null;
    levelRunning = false;
    terminal.note("Connection lost", "error");
    port.close().catch(() => {});
    update();
  });
  await opened.open();
  device = opened;
  // Only now, so the terminal shows the start from the first line.
  if (restart) await device.reset();
}

async function disconnect() {
  const closing = device;
  device = null;
  await closing?.close();
}

async function connect() {
  if (device) {
    await disconnect();
    terminal.note("Disconnected");
    return;
  }
  const port = await navigator.serial.requestPort();
  terminal.note("Connecting …");
  await openDevice(port, false);
  // Opening the port restarts some boards.
  if (!(await device.findPrompt()) && !(await device.waitForStart(10_000))) {
    await disconnect();
    throw new Error(
      isUsbOfTheChip(port)
        ? "This is the USB port of the chip. The console of ESPear is on the other port, often labelled UART."
        : "ESPear does not answer. Is it flashed on this board?",
    );
  }
  await readSettings();
  message("#flash-message", "Connected, continue with the setup.", "good");
}

// ---- Setup

const fields = () => [...document.querySelectorAll("#setup [name]")];

async function readSettings() {
  current = await device.settings();
  for (const field of fields()) {
    const value = current[field.name];
    if (field.type !== "password") {
      field.value = value ?? "";
    } else {
      field.value = "";
      field.placeholder = value ? "set, leave empty to keep it" : "none";
    }
  }
}

/**
 * Sends what differs from the device. Returns whether the Wi-Fi changed.
 * `current` stays as it is, so another attempt after an error sends everything again.
 */
async function sendSettings() {
  let wifi = false;
  const ssid = $("[name='wifi.ssid']").value;
  const otherNetwork = ssid !== current["wifi.ssid"];
  for (const field of fields()) {
    const { name, value } = field;
    const secret = field.type === "password";
    // A new network without a password is an open one, the old password must go.
    const clear = name === "wifi.password" && otherNetwork && current[name] !== "";
    if (secret ? value === "" && !clear : value === current[name]) continue;
    try {
      await (secret ? device.setSecret(name, value) : device.set(name, value));
    } catch (error) {
      throw new DeviceError(error.message.replace(name, `“${field.labels[0].textContent}”`));
    }
    wifi ||= name.startsWith("wifi.");
  }
  return wifi;
}

async function setUp() {
  $("#done").hidden = true;
  const ssid = $("[name='wifi.ssid']").value;
  message("#setup-message", "Saving …");
  const changed = await sendSettings();
  await readSettings();
  if (!ssid) {
    message("#setup-message", "Saved. Without a Wi-Fi, ESPear cannot be reached.", "good");
    return;
  }
  message("#setup-message", `Saved. Waiting for the network ${ssid} …`);
  if (changed) await device.run("wifi connect", { timeout: 30_000 });
  const address = await device.waitForAddress(WIFI_TIMEOUT);
  if (!address) {
    throw new DeviceError(
      `Saved, but ${ssid} cannot be reached. Check name and password. ` +
        "ESP32, S3 and C6 only work with 2.4 GHz. The terminal shows the reason.",
    );
  }
  message("#setup-message", "Saved and connected.", "good");
  await showAddresses(address);
}

async function showAddresses(address) {
  const port = current["web.port"];
  const web = `http://${address}${port === "80" ? "" : `:${port}`}/`;
  Object.assign($("#web"), { href: web, textContent: web });
  $("#rtsp").value = (await device.stream()) ?? "";
  $("#rtsp-user").hidden = !current["rtsp.password"];
  $("#open-hint").hidden = Boolean(current["rtsp.password"] && current["web.password"]);
  $("#done").hidden = false;
  $("#done").scrollIntoView({ behavior: "smooth", block: "nearest" });
}

async function findNetworks() {
  message("#setup-message", "Searching for networks …");
  const names = await device.networks();
  $("#networks").replaceChildren(...names.map((name) => new Option(name, name)));
  message("#setup-message", names.length ? `Found: ${names.join(", ")}` : "No network found.");
}

async function toggleLevel() {
  if (!device || busy) return;
  if (levelRunning) {
    // Any key ends the display.
    await device.send(" ");
    await device.waitForPrompt(2000);
    levelRunning = false;
  } else {
    levelRunning = true;
    await device.send("mic level\r");
  }
  update();
}

// ---- Events

$("#board").addEventListener("change", showBoard);
for (const input of document.querySelectorAll("input[name=channel]")) {
  input.addEventListener("change", showBoards);
}
$("#flash").addEventListener("click", () => action("#flash-message", flash));
$("#connect").addEventListener("click", () => action("#flash-message", connect));
$("#scan").addEventListener("click", () => action("#setup-message", findNetworks));
$("#setup-form").addEventListener("submit", (event) => {
  event.preventDefault();
  action("#setup-message", setUp);
});
$("#level").addEventListener("click", () => {
  toggleLevel().catch((error) => message("#setup-message", explain(error), "error"));
});

$("#command-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const input = $("#command");
  const text = input.value;
  input.value = "";
  try {
    await device?.send(`${text}\r`);
  } catch (error) {
    terminal.note(explain(error), "error");
  }
});
// Passwords stay hidden while they are typed.
new MutationObserver(() => {
  $("#command").type = terminal.current === HIDDEN_PROMPT ? "password" : "text";
}).observe($("#terminal"), { childList: true, characterData: true, subtree: true });

$("#clear").addEventListener("click", () => {
  terminal.lines.replaceChildren();
});
async function copy(button, text) {
  await navigator.clipboard.writeText(text);
  const label = button.textContent;
  button.textContent = "Copied";
  setTimeout(() => (button.textContent = label), 1500);
}
$("#copy-log").addEventListener("click", (event) => copy(event.currentTarget, terminal.text()));
$("#copy-rtsp").addEventListener("click", (event) => copy(event.currentTarget, $("#rtsp").value));

addEventListener("beforeunload", (event) => {
  if (busy) event.preventDefault();
});

update();
if ("serial" in navigator) {
  action("#flash-message", loadFirmwareList);
} else {
  $("#unsupported").hidden = false;
  loadFirmwareList().catch(() => {}).finally(() => {
    $("#flash").disabled = true;
    $("#connect").disabled = true;
  });
}
