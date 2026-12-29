//! UART0, shared by the console and all log messages.
//!
//! A log message takes the place of the line somebody is typing. The line
//! then appears again below the message.

use std::{
    ffi::{c_char, c_int, CStr},
    fmt, ptr,
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    time::Duration,
};

use anyhow::Result;
use esp_idf_svc::{
    hal::delay::TickType,
    sys::{self, esp},
};
use espear_core::line_editor::{Input, LineEditor, CLEAR_LINE};
use log::{Level, LevelFilter, Log, Metadata, Record};

const UART: sys::uart_port_t = 0;
/// Has to hold what arrives while a command runs.
const RECEIVE_BUFFER: c_int = 256;

/// `vprintf` of C, which the Rust bindings lack
static PRINT_FROM_C: OnceLock<sys::vprintf_like_t> = OnceLock::new();
static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);

#[derive(Default)]
struct Screen {
    editor: LineEditor,
    /// Line that `show_live` keeps up to date
    live: String,
    /// The last message had no line end yet.
    unfinished: bool,
}

/// Starts logging. Call this once, before everything else.
pub fn start() -> Result<()> {
    lock();
    // SAFETY: nobody else uses UART0. `log_from_c` has the required signature.
    unsafe {
        esp!(sys::uart_driver_install(
            UART,
            RECEIVE_BUFFER,
            0,
            0,
            ptr::null_mut(),
            0
        ))?;
        // Output then waits for the UART without blocking other threads.
        sys::uart_vfs_dev_use_driver(UART as c_int);
        let print = sys::esp_log_set_vprintf(Some(log_from_c));
        PRINT_FROM_C.get_or_init(|| print);
    }
    log::set_logger(&Logger).expect("logging is started only once");
    log::set_max_level(LevelFilter::Info);
    Ok(())
}

/// Applies to the firmware and to ESP-IDF, which has no messages below `Info`.
pub fn set_log_level(level: LevelFilter) {
    log::set_max_level(level);
    let level = match level {
        LevelFilter::Off => sys::esp_log_level_t_ESP_LOG_NONE,
        LevelFilter::Error => sys::esp_log_level_t_ESP_LOG_ERROR,
        LevelFilter::Warn => sys::esp_log_level_t_ESP_LOG_WARN,
        LevelFilter::Info => sys::esp_log_level_t_ESP_LOG_INFO,
        LevelFilter::Debug => sys::esp_log_level_t_ESP_LOG_DEBUG,
        LevelFilter::Trace => sys::esp_log_level_t_ESP_LOG_VERBOSE,
    };
    // SAFETY: the tag is a valid string.
    unsafe { sys::esp_log_level_set(c"*".as_ptr(), level) };
}

/// Prints the answer to a command.
pub fn print(text: fmt::Arguments<'_>) {
    lock().message(&text.to_string());
}

/// Like `println!`, but keeps the order with log messages.
#[macro_export]
macro_rules! say {
    ($($text:tt)*) => {
        $crate::terminal::print(format_args!("{}\n", format_args!($($text)*)))
    };
}

/// Waits until somebody has entered a line. `None` after Ctrl+C.
pub fn read_line(prompt: &'static str, hidden: bool) -> Option<String> {
    {
        let mut screen = lock();
        write(screen.editor.start(prompt, hidden));
        flush();
    }
    let mut echo = String::new();
    loop {
        // Without the lock, so log messages can appear meanwhile.
        let Some(byte) = receive(sys::TickType_t::MAX) else {
            continue;
        };
        echo.clear();
        let mut screen = lock();
        let input = screen.editor.push(byte, &mut echo);
        if !echo.is_empty() {
            write(&echo);
            flush();
        }
        match input {
            None => {}
            Some(Input::Line(line)) => return Some(line),
            Some(Input::Cancelled) => return None,
        }
    }
}

/// Shows changing text in one line until somebody presses a key.
pub fn show_live(interval: Duration, mut text: impl FnMut() -> String) {
    let ticks = TickType::from(interval).0;
    while receive(ticks).is_none() {
        let text = text();
        let mut screen = lock();
        write(CLEAR_LINE);
        write(&text);
        flush();
        screen.live = text;
    }
    lock().live.clear();
    say!("");
}

/// One byte, `None` if nothing arrives in time
fn receive(ticks: sys::TickType_t) -> Option<u8> {
    let mut byte = 0_u8;
    // SAFETY: the driver is installed, the buffer holds one byte.
    let count = unsafe { sys::uart_read_bytes(UART, (&raw mut byte).cast(), 1, ticks) };
    (count == 1).then_some(byte)
}

/// Lets the arrow keys bring the line back.
pub fn remember(line: &str) {
    lock().editor.remember(line);
}

struct ScreenGuard(MutexGuard<'static, Option<Screen>>);

impl std::ops::Deref for ScreenGuard {
    type Target = Screen;

    fn deref(&self) -> &Screen {
        self.0.as_ref().expect("set by lock")
    }
}

impl std::ops::DerefMut for ScreenGuard {
    fn deref_mut(&mut self) -> &mut Screen {
        self.0.as_mut().expect("set by lock")
    }
}

fn lock() -> ScreenGuard {
    let mut screen = SCREEN.lock().unwrap_or_else(PoisonError::into_inner);
    screen.get_or_insert_default();
    ScreenGuard(screen)
}

impl Screen {
    fn message(&mut self, text: &str) {
        self.interrupt(text.ends_with('\n'), || write(text));
    }

    /// Removes the typed line, prints and brings the line back.
    fn interrupt(&mut self, finished: bool, print: impl FnOnce()) {
        let typed = match self.editor.visible() {
            None if !self.live.is_empty() => Some(("", &*self.live)),
            typed => typed,
        };
        if typed.is_some() && !self.unfinished {
            write(CLEAR_LINE);
        }
        print();
        self.unfinished = !finished;
        if let (Some((prompt, line)), true) = (typed, finished) {
            write(prompt);
            write(line);
        }
        flush();
    }
}

/// Uses the output of C, because the messages of ESP-IDF go there as well.
fn write(text: &str) {
    // SAFETY: the pointer and length belong to `text`, `stdout` is always open.
    unsafe { sys::fwrite(text.as_ptr().cast(), 1, text.len() as _, sys::stdout) };
}

fn flush() {
    // SAFETY: `stdout` is always open.
    unsafe { sys::fflush(sys::stdout) };
}

/// Prints the messages of ESP-IDF.
unsafe extern "C" fn log_from_c(format: *const c_char, arguments: sys::va_list) -> c_int {
    // SAFETY: ESP-IDF passes a valid format with matching arguments.
    let finished = unsafe { CStr::from_ptr(format) }
        .to_bytes()
        .ends_with(b"\n");
    let mut printed = 0;
    lock().interrupt(finished, || {
        if let Some(Some(print)) = PRINT_FROM_C.get() {
            // SAFETY: as above, the arguments are used only once.
            printed = unsafe { print(format, arguments) };
        }
    });
    printed
}

struct Logger;

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // The library warns about harmless network events at every connection.
        let level = if metadata.target() == "esp_idf_svc::netif" {
            metadata.level().max(Level::Debug)
        } else {
            metadata.level()
        };
        level <= log::max_level()
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = match record.level() {
            Level::Error => 'E',
            Level::Warn => 'W',
            Level::Info => 'I',
            Level::Debug => 'D',
            Level::Trace => 'V',
        };
        // Same format as ESP-IDF. Built before the lock is taken, because
        // the arguments could log something themselves.
        let text = format!(
            "{level} ({}) {}: {}\n",
            // SAFETY: plain query.
            unsafe { sys::esp_log_timestamp() },
            record.target(),
            record.args()
        );
        lock().message(&text);
    }

    fn flush(&self) {}
}
