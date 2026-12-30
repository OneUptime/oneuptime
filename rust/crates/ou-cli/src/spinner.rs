//! The spinner `login`, `doctor` and `list --all` show on standard error while they wait for
//! the server (`packages/CLI/Utils/Spinner.ts`). It shows only on a terminal, with colour
//! not turned off and JSON not asked for, and it clears its line when it stops, so nothing
//! of it is left in what the command prints.

use crate::commands::LiveStderr;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The frames the spinner turns through (`SPINNER_FRAMES`).
pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// How long each frame shows (`SPINNER_INTERVAL_MS`).
pub const SPINNER_INTERVAL: Duration = Duration::from_millis(80);

/// What clears the spinner's line: back to its start, and the line erased.
const CLEAR_LINE: &str = "\r\x1b[2K";

#[derive(Debug)]
struct SpinnerLine {
    message: String,
    frame_index: usize,
    active: bool,
    out: LiveStderr,
}

impl SpinnerLine {
    /// The next frame, with the message (`render`).
    fn render(&mut self) {
        if !self.active {
            return;
        }
        let frame = SPINNER_FRAMES[self.frame_index % SPINNER_FRAMES.len()];
        self.frame_index = (self.frame_index + 1) % SPINNER_FRAMES.len();
        self.out
            .write(&format!("{CLEAR_LINE}{frame} {}", self.message));
    }
}

/// A spinner on standard error, or nothing where it does not show. It stops when dropped, as
/// Node's stops in a `finally`.
#[derive(Debug)]
pub struct Spinner {
    line: Option<Arc<Mutex<SpinnerLine>>>,
    stop: Option<Sender<()>>,
    ticker: Option<JoinHandle<()>>,
}

impl Spinner {
    /// Starts a spinner saying `message` on `out` when `enabled`, turning a frame every
    /// [`SPINNER_INTERVAL`]; else one that shows nothing.
    pub fn start(message: &str, enabled: bool, out: &LiveStderr) -> Self {
        if !enabled {
            return Self {
                line: None,
                stop: None,
                ticker: None,
            };
        }
        let line = Arc::new(Mutex::new(SpinnerLine {
            message: message.to_string(),
            frame_index: 0,
            active: true,
            out: out.clone(),
        }));
        lock(&line).render();
        let (stop, stopped) = mpsc::channel::<()>();
        let ticking = Arc::clone(&line);
        let ticker = std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(SPINNER_INTERVAL) {
                lock(&ticking).render();
            }
        });
        Self {
            line: Some(line),
            stop: Some(stop),
            ticker: Some(ticker),
        }
    }

    /// Says `message` from now on, at once, with the frame last shown (`update`).
    pub fn update(&self, message: &str) {
        let Some(line) = &self.line else {
            return;
        };
        let mut line = lock(line);
        line.message = message.to_string();
        if line.active {
            let shown = line.frame_index.saturating_sub(1);
            let frame = SPINNER_FRAMES[shown % SPINNER_FRAMES.len()];
            line.out
                .write(&format!("{CLEAR_LINE}{frame} {}", line.message));
        }
    }

    /// Stops turning and clears the line (`stop`).
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        if let Some(stop) = self.stop.take() {
            // The ticker stops when told, or when the sender is gone.
            let _ = stop.send(());
        }
        if let Some(ticker) = self.ticker.take() {
            let _ = ticker.join();
        }
        if let Some(line) = self.line.take() {
            let mut line = lock(&line);
            if line.active {
                line.active = false;
                line.out.write(CLEAR_LINE);
            }
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.halt();
    }
}

/// The line, even when a writer panicked while holding it: it holds only text to show.
fn lock(line: &Mutex<SpinnerLine>) -> std::sync::MutexGuard<'_, SpinnerLine> {
    line.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Spinner {
        /// Whether it shows (`enabled`).
        fn enabled(&self) -> bool {
            self.line.is_some()
        }
    }

    #[test]
    fn a_spinner_turns_on_standard_error_and_clears_its_line_when_it_stops() {
        let (out, written) = LiveStderr::kept();
        let spinner = Spinner::start("Verifying...", true, &out);
        assert!(spinner.enabled());
        spinner.update("Fetching incidents... (100 fetched)");
        spinner.stop();
        let written = written.lock().map(|w| w.clone()).unwrap_or_default();
        // The first frame at once, frames as it turns, the update, and the line cleared last.
        assert_eq!(
            written.first().map(String::as_str),
            Some("\r\x1b[2K⠋ Verifying...")
        );
        assert!(written
            .iter()
            .any(|w| w.ends_with(" Fetching incidents... (100 fetched)")));
        assert_eq!(written.last().map(String::as_str), Some("\r\x1b[2K"));
        assert_eq!(written.iter().filter(|w| *w == "\r\x1b[2K").count(), 1);
    }

    #[test]
    fn a_spinner_turns_a_frame_each_interval() {
        let (out, written) = LiveStderr::kept();
        let spinner = Spinner::start("Loading...", true, &out);
        std::thread::sleep(SPINNER_INTERVAL * 3);
        drop(spinner);
        let written = written.lock().map(|w| w.clone()).unwrap_or_default();
        let frames: Vec<&str> = written
            .iter()
            .filter_map(|w| w.strip_prefix("\r\x1b[2K"))
            .filter_map(|w| w.strip_suffix(" Loading..."))
            .collect();
        assert!(frames.len() >= 2, "{written:?}");
        assert_eq!(&frames[..2], &SPINNER_FRAMES[..2]);
        // Dropped, it stopped and cleared its line.
        assert_eq!(written.last().map(String::as_str), Some("\r\x1b[2K"));
    }

    #[test]
    fn a_spinner_that_does_not_show_writes_nothing() {
        let (out, written) = LiveStderr::kept();
        let spinner = Spinner::start("Loading...", false, &out);
        assert!(!spinner.enabled());
        spinner.update("Still loading...");
        spinner.stop();
        assert!(written.lock().map(|w| w.is_empty()).unwrap_or(false));
    }

    #[test]
    fn an_update_shows_the_frame_last_shown() {
        let (out, written) = LiveStderr::kept();
        let spinner = Spinner::start("One", true, &out);
        // Shown: frame 0, so the next is 1 and the update shows 0 again.
        spinner.update("Two");
        spinner.stop();
        let written = written.lock().map(|w| w.clone()).unwrap_or_default();
        let update = written
            .iter()
            .find(|w| w.ends_with(" Two"))
            .cloned()
            .unwrap_or_default();
        // Whichever frame the ticker reached, the update repeats the one last shown.
        let shown_before: Vec<&String> = written
            .iter()
            .take_while(|w| !w.ends_with(" Two"))
            .collect();
        let last_frame = shown_before
            .last()
            .and_then(|w| w.strip_prefix("\r\x1b[2K"))
            .and_then(|w| w.strip_suffix(" One"))
            .unwrap_or_default();
        assert_eq!(update, format!("\r\x1b[2K{last_frame} Two"));

        let (inactive_out, inactive_written) = LiveStderr::kept();
        let mut line = SpinnerLine {
            message: "Idle".to_string(),
            frame_index: 0,
            active: false,
            out: inactive_out,
        };
        line.render();
        assert!(inactive_written
            .lock()
            .map(|w| w.is_empty())
            .unwrap_or(false));
    }
}
