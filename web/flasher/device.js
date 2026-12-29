// Serial console of the device: shows its output and enters commands.

const PROMPT = "> ";
export const HIDDEN_PROMPT = "New value, input is hidden: ";
const LONGEST_LOG = 3000;
const LOG_MESSAGE = /^[EWIDV] \(\d+\) /;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Shows text in `node` and understands the control characters that ESPear sends. */
export class Terminal {
  constructor(node) {
    this.node = node;
    this.lines = document.createElement("div");
    this.last = document.createElement("div");
    node.append(this.lines, this.last);
    this.clear();
  }

  clear() {
    this.lines.replaceChildren();
    this.current = "";
    this.column = 0;
    this.escape = null;
    this.onLine = null;
    this.last.textContent = "";
  }

  /** Own message of the page. The unfinished line stays, it may be the prompt. */
  note(text, kind = "note") {
    this.#keepEnd(() => this.#add(text, kind));
  }

  write(text) {
    this.#keepEnd(() => {
      for (const char of text) this.#put(char);
      this.last.textContent = this.current;
    });
  }

  text() {
    return [...this.lines.children, this.last].map((line) => line.textContent).join("\n");
  }

  #put(char) {
    if (this.escape !== null) {
      this.escape += char;
      // Complete, only "clear the rest of the line" matters here.
      if (this.escape.length > 1 && /[@-~]/.test(char)) {
        if (this.escape === "[K") this.current = this.current.slice(0, this.column);
        this.escape = null;
      } else if (this.escape.length === 1 && char !== "[") {
        this.escape = null;
      }
    } else if (char === "\x1b") {
      this.escape = "";
    } else if (char === "\n") {
      this.#finishLine();
    } else if (char === "\r") {
      this.column = 0;
    } else if (char === "\b") {
      this.column = Math.max(0, this.column - 1);
    } else if (char >= " ") {
      this.current =
        this.current.slice(0, this.column) + char + this.current.slice(this.column + 1);
      this.column += 1;
    }
  }

  #finishLine() {
    const line = this.current;
    const kind = { E: "error", W: "warn" }[LOG_MESSAGE.test(line) ? line[0] : ""];
    this.#add(line, kind ?? (line.startsWith("Error: ") ? "error" : ""));
    this.current = "";
    this.column = 0;
    this.last.textContent = "";
    this.onLine?.(line);
  }

  #add(text, kind) {
    const line = document.createElement("div");
    line.textContent = text;
    line.className = kind;
    this.lines.append(line);
    if (this.lines.childElementCount > LONGEST_LOG) this.lines.firstChild.remove();
  }

  /** Follows new text, unless somebody has scrolled up. */
  #keepEnd(change) {
    const { node } = this;
    const atEnd = node.scrollHeight - node.scrollTop - node.clientHeight < 40;
    change();
    if (atEnd) node.scrollTop = node.scrollHeight;
  }
}

export class DeviceError extends Error {}

export class Device {
  #reader;
  #loop;
  #closing = false;

  /** `onLost` is called when the connection ends without `close`. */
  constructor(port, terminal, onLost) {
    this.port = port;
    this.terminal = terminal;
    this.onLost = onLost;
    this.lost = false;
  }

  async open() {
    await this.port.open({ baudRate: 115200, bufferSize: 16384 });
    this.#loop = this.#read();
  }

  async close() {
    this.#closing = true;
    await this.#reader?.cancel().catch(() => {});
    await this.#loop;
    await this.port.close().catch(() => {});
  }

  async #read() {
    const decoder = new TextDecoder();
    while (this.port.readable && !this.#closing) {
      this.#reader = this.port.readable.getReader();
      try {
        for (;;) {
          const { value, done } = await this.#reader.read();
          if (done) break;
          this.terminal.write(decoder.decode(value, { stream: true }));
        }
      } catch {
        // Noise on the line, `readable` is then a new stream. It is null
        // after the cable was pulled out.
      } finally {
        this.#reader.releaseLock();
      }
    }
    if (!this.#closing) {
      this.lost = true;
      this.onLost();
    }
  }

  /** Restarts the chip with the reset line of the USB adapter. */
  async reset() {
    await this.port.setSignals({ dataTerminalReady: false, requestToSend: true });
    await sleep(100);
    await this.port.setSignals({ dataTerminalReady: false, requestToSend: false });
  }

  async send(text) {
    if (!this.port.writable) throw new DeviceError("The connection is lost.");
    const writer = this.port.writable.getWriter();
    try {
      await writer.write(new TextEncoder().encode(text));
    } finally {
      writer.releaseLock();
    }
  }

  async #until(reached, timeout) {
    const end = Date.now() + timeout;
    while (!reached()) {
      if (this.lost) throw new DeviceError("The connection is lost.");
      if (Date.now() > end) return false;
      await sleep(20);
    }
    return true;
  }

  atPrompt() {
    return this.terminal.current === PROMPT;
  }

  waitForPrompt(timeout) {
    return this.#until(() => this.atPrompt(), timeout);
  }

  /** Finds out whether ESPear answers. Ctrl+C ends whatever is running. */
  async findPrompt() {
    this.terminal.write("\n");
    await this.send("\x03");
    return this.waitForPrompt(2000);
  }

  /** Waits until ESPear has started. */
  async waitForStart(timeout) {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      if ((await this.waitForPrompt(4000)) || (await this.findPrompt())) return true;
    }
    return false;
  }

  /**
   * Enters a command and returns the lines of its answer without log messages.
   * `secret` is entered when the device asks for hidden input.
   *
   * Some messages of the Wi-Fi library arrive in pieces and tear the typed line
   * or the prompt apart. All commands used here can simply be entered again.
   */
  async run(command, options = {}) {
    if (!this.atPrompt()) await this.findPrompt();
    const lines =
      (await this.#enter(command, options)) ??
      ((await this.findPrompt()) && (await this.#enter(command, options)));
    if (!lines) throw new DeviceError(`The device did not answer “${command}”.`);
    const error = lines.find((line) => line.startsWith("Error: "));
    if (error) throw new DeviceError(error.slice("Error: ".length));
    return lines;
  }

  /** Returns the answer, or `null` without one. */
  async #enter(command, { secret, timeout = 5000 }) {
    const { terminal } = this;
    const lines = [];
    let entered = false;
    terminal.onLine = (line) => {
      if (entered) {
        if (line !== PROMPT && !LOG_MESSAGE.test(line)) lines.push(line);
      } else {
        entered = isEcho(line, command);
      }
    };
    try {
      await this.send(command + "\r");
      if (secret !== undefined) {
        const asked = () => entered && terminal.current === HIDDEN_PROMPT;
        if (!(await this.#until(asked, timeout))) return null;
        await this.send(secret + "\r");
      }
      const end = Date.now() + timeout;
      while (Date.now() < end) {
        if (await this.#until(() => entered && this.atPrompt(), 2000)) return lines;
        // An empty line brings back a prompt that got lost.
        if (entered) await this.send("\r");
      }
      return null;
    } finally {
      terminal.onLine = null;
    }
  }

  /** Quotes keep spaces at the ends and allow empty values. */
  set(name, value) {
    return this.run(`set ${name} "${value}"`);
  }

  /** Never shows the value in the terminal. */
  setSecret(name, value) {
    return value === "" ? this.set(name, "") : this.run(`set ${name}`, { secret: value });
  }

  /** Current settings by name. Passwords are only "(hidden)" or empty. */
  async settings() {
    const settings = {};
    for (const line of await this.run("show")) {
      const [, name, rest] = line.match(/^(\S+)\s+(.*)$/) ?? [];
      if (!name) continue;
      // Only the network name can contain spaces, so its description has to go.
      const value =
        name === "wifi.ssid"
          ? rest.replace(/\s+Name of the Wi-Fi network$/, "")
          : rest.split(/\s/)[0];
      settings[name] = value === "(empty)" ? "" : value;
    }
    return settings;
  }

  /** Names of the networks, strongest first */
  async networks() {
    const names = (await this.run("wifi scan", { timeout: 30_000 }))
      .map((line) => line.match(/^ *(-?\d+) dBm  channel +\d+  (?:open  |secure)  (.*)$/))
      .filter((found) => found && !/^\((hidden|unprintable) name\)$/.test(found[2]))
      .sort((a, b) => b[1] - a[1])
      .map((found) => found[2]);
    return [...new Set(names)];
  }

  /** Waits for the Wi-Fi. Returns the IP address, or `null` if it does not work. */
  async waitForAddress(timeout) {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      const status = await this.run("wifi status");
      const address = status.find((line) => line.startsWith("Address: "));
      if (address) return address.slice("Address: ".length);
      await sleep(1500);
    }
    return null;
  }

  async stream() {
    const lines = await this.run("rtsp status");
    return lines.find((line) => line.startsWith("rtsp://"))?.split(" ")[0];
  }
}

/** Also recognizes the rest of a command that a log message has interrupted. */
function isEcho(line, command) {
  if (line.endsWith(command)) return true;
  const typed = line.startsWith(PROMPT) ? line.slice(PROMPT.length) : line;
  return typed !== "" && command.endsWith(typed);
}
