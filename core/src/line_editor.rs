//! Line input for a serial terminal: backspace, history and hidden input.

use std::{collections::VecDeque, mem};

/// In bytes, enough for every command and password.
const LONGEST_LINE: usize = 160;
const HISTORY: usize = 8;

/// Removes the current line of the terminal.
pub const CLEAR_LINE: &str = "\r\x1b[K";

#[derive(Debug, Default)]
pub struct LineEditor {
    prompt: &'static str,
    hidden: bool,
    reading: bool,
    line: String,
    /// Oldest first
    history: VecDeque<String>,
    /// How many lines back the arrow keys have gone, 0 is the new line
    back: usize,
    escape: Escape,
    /// Beginning of a character of several bytes
    partial: Vec<u8>,
    after_cr: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Escape {
    #[default]
    None,
    /// After the ESC character
    Started,
    /// Inside a sequence such as `ESC [ A`
    Sequence,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    Line(String),
    /// Ctrl+C
    Cancelled,
}

impl LineEditor {
    /// Starts a new line and returns what to print.
    pub fn start(&mut self, prompt: &'static str, hidden: bool) -> &'static str {
        self.prompt = prompt;
        self.hidden = hidden;
        self.reading = true;
        self.back = 0;
        self.line.clear();
        prompt
    }

    /// What has to be printed again after something else took the line.
    /// `None` if nobody is typing.
    pub fn visible(&self) -> Option<(&str, &str)> {
        let line = if self.hidden { "" } else { &self.line };
        self.reading.then_some((self.prompt, line))
    }

    pub fn remember(&mut self, line: &str) {
        if line.is_empty() || self.history.back().is_some_and(|last| last == line) {
            return;
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(line.to_owned());
    }

    /// Handles one received byte. `echo` gets what to print.
    pub fn push(&mut self, byte: u8, echo: &mut String) -> Option<Input> {
        let after_cr = mem::replace(&mut self.after_cr, byte == b'\r');
        match self.escape {
            Escape::None => {}
            Escape::Started => {
                self.escape = match byte {
                    b'[' | b'O' => Escape::Sequence,
                    _ => Escape::None,
                };
                return None;
            }
            Escape::Sequence => {
                if (0x40..=0x7e).contains(&byte) {
                    self.escape = Escape::None;
                    match byte {
                        b'A' => self.browse(self.back + 1, echo),
                        b'B' if self.back > 0 => self.browse(self.back - 1, echo),
                        _ => {}
                    }
                }
                return None;
            }
        }
        if byte.is_ascii() {
            self.partial.clear();
        }
        match byte {
            // Second half of a line end
            b'\n' if after_cr => None,
            b'\r' | b'\n' => {
                echo.push('\n');
                self.reading = false;
                Some(Input::Line(mem::take(&mut self.line)))
            }
            0x03 => {
                echo.push('\n');
                self.reading = false;
                self.line.clear();
                Some(Input::Cancelled)
            }
            0x1b => {
                self.escape = Escape::Started;
                None
            }
            0x08 | 0x7f => {
                if self.line.pop().is_some() && !self.hidden {
                    echo.push_str("\x08 \x08");
                }
                None
            }
            0x00..=0x1f => None,
            _ => {
                self.partial.push(byte);
                match str::from_utf8(&self.partial) {
                    Ok(text) => {
                        if self.line.len() + text.len() <= LONGEST_LINE {
                            self.line.push_str(text);
                            if !self.hidden {
                                echo.push_str(text);
                            }
                        }
                        self.partial.clear();
                    }
                    // Invalid, not just incomplete
                    Err(error) if error.error_len().is_some() => self.partial.clear(),
                    Err(_) => {}
                }
                None
            }
        }
    }

    fn browse(&mut self, back: usize, echo: &mut String) {
        if self.hidden || back > self.history.len() {
            return;
        }
        self.back = back;
        self.line.clear();
        if back > 0 {
            self.line.push_str(&self.history[self.history.len() - back]);
        }
        echo.push_str(CLEAR_LINE);
        echo.push_str(self.prompt);
        echo.push_str(&self.line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> LineEditor {
        let mut editor = LineEditor::default();
        assert_eq!(editor.start("> ", false), "> ");
        editor
    }

    /// Types until the first finished line.
    fn type_in(editor: &mut LineEditor, keys: &[u8]) -> (Option<Input>, String) {
        let mut echo = String::new();
        for &key in keys {
            let input = editor.push(key, &mut echo);
            if input.is_some() {
                return (input, echo);
            }
        }
        (None, echo)
    }

    fn line(text: &str) -> Option<Input> {
        Some(Input::Line(text.to_owned()))
    }

    #[test]
    fn line_is_echoed_and_returned() {
        let (input, echo) = type_in(&mut editor(), "set Küche\r".as_bytes());
        assert_eq!(input, line("set Küche"));
        assert_eq!(echo, "set Küche\n");
    }

    #[test]
    fn all_line_ends_count_once() {
        let mut editor = editor();
        for end in ["\r\n", "\r", "\n"] {
            let mut lines = 0;
            for &key in format!("a{end}").as_bytes() {
                if editor.push(key, &mut String::new()).is_some() {
                    lines += 1;
                    editor.start("> ", false);
                }
            }
            assert_eq!(lines, 1, "{end:?}");
        }
    }

    #[test]
    fn backspace_removes_whole_characters() {
        let mut editor = editor();
        let (input, _) = type_in(&mut editor, "aü\x7fb\x08\x08\x08c\r".as_bytes());
        assert_eq!(input, line("c"));
    }

    #[test]
    fn hidden_input_is_never_shown() {
        let mut editor = LineEditor::default();
        editor.start("Password: ", true);
        let (input, echo) = type_in(&mut editor, b"secret");
        assert_eq!((input, &*echo), (None, ""));
        assert_eq!(editor.visible(), Some(("Password: ", "")));
        assert_eq!(type_in(&mut editor, b"\r"), (line("secret"), "\n".into()));
        assert_eq!(editor.visible(), None);
    }

    #[test]
    fn arrow_keys_browse_the_history() {
        let mut editor = editor();
        for text in ["one", "two", "two"] {
            editor.remember(text);
        }
        let (_, echo) = type_in(&mut editor, b"x\x1b[A");
        assert_eq!(echo, "x\r\x1b[K> two");
        // Stays at the oldest line
        type_in(&mut editor, b"\x1b[A\x1b[A\x1b[A");
        assert_eq!(editor.visible(), Some(("> ", "one")));
        type_in(&mut editor, b"\x1b[B\x1b[B\x1b[B");
        assert_eq!(editor.visible(), Some(("> ", "")));
    }

    #[test]
    fn history_is_limited() {
        let mut editor = editor();
        for number in 0..100 {
            editor.remember(&number.to_string());
        }
        assert_eq!(editor.history.len(), HISTORY);
        assert_eq!(editor.history.back().unwrap(), "99");
    }

    #[test]
    fn strange_input_is_ignored() {
        let mut editor = editor();
        // Delete and cursor keys, invalid bytes, tab
        type_in(&mut editor, b"a\x1b[3~\x1b[D\x1bOP\xff\xc3b\x09c");
        assert_eq!(editor.visible(), Some(("> ", "abc")));
        type_in(&mut editor, &[b'x'; 1000]);
        assert_eq!(editor.line.len(), LONGEST_LINE);
        assert_eq!(type_in(&mut editor, b"\x03").0, Some(Input::Cancelled));
        assert_eq!(editor.visible(), None);
    }
}
