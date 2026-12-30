//! Where a command says what it does and reads the operator's answers, with
//! the marks `npm start`, the doctor and the installer print
//! (Scripts/Install/StartOutput.js).

use std::fmt;
use std::io::{BufRead, Write};

/// What is fine.
pub const OK: &str = "\u{2713}";
/// What is worth a look.
pub const WARN: &str = "!";
/// What stops, or has to be fixed.
pub const STOP: &str = "\u{2717}";
/// A note (DoctorOutput.js's NOTE_MARK).
pub const NOTE: &str = "\u{2022}";

/// A line under a heading: two spaces, the mark, the text (StartOutput.js `line`).
pub fn line(mark: &str, text: &str) -> String {
    format!("  {mark} {text}")
}

/// "a", "a and b", "a, b and c" (StartOutput.js `listed`).
pub fn listed<S: AsRef<str>>(items: &[S]) -> String {
    match items {
        [] => String::new(),
        [one] => one.as_ref().to_string(),
        [rest @ .., last] => {
            let head: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", head.join(", "), last.as_ref())
        }
    }
}

/// The streams a command prints to and reads from.
pub struct Console<'a> {
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    input: &'a mut dyn BufRead,
}

impl fmt::Debug for Console<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Console").finish_non_exhaustive()
    }
}

impl<'a> Console<'a> {
    /// A console over these streams.
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write, input: &'a mut dyn BufRead) -> Self {
        Self { out, err, input }
    }

    /// Says a line on standard output, as `console.log` and `echo` do. A
    /// stream that cannot be written stops nothing, as in Node.
    pub fn say(&mut self, text: &str) {
        let _ = writeln!(self.out, "{text}");
        let _ = self.out.flush();
    }

    /// Says a line on standard error, as `console.error` and `>&2` do.
    pub fn warn(&mut self, text: &str) {
        let _ = writeln!(self.err, "{text}");
        let _ = self.err.flush();
    }

    /// Passes on what a command said on its standard error, as a terminal
    /// shows it, when it said anything.
    pub fn relay(&mut self, said: &str) {
        let said = said.trim_end();
        if !said.is_empty() {
            self.warn(said);
        }
    }

    /// Prints `prompt`, with no line break, and reads one line of answer
    /// without its line ending; `None` at the end of the input.
    pub fn ask(&mut self, prompt: &str) -> Option<String> {
        let _ = write!(self.out, "{prompt}");
        let _ = self.out.flush();
        let mut answer = String::new();
        match self.input.read_line(&mut answer) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(answer.trim_end_matches(['\n', '\r']).to_string()),
        }
    }
}
