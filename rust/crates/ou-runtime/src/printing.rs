//! What a process prints on its standard output and its standard error.
//!
//! In a container both are pipes, and a pipe takes 64 KiB before somebody has to read it. On a
//! node whose disk is busy that can take many seconds, and whoever prints waits as long. A
//! program that runs on must not wait there: the threads that log are those that answer its
//! requests and its health checks, and Kubernetes ends a pod that does not answer (#18362). So it
//! starts a thread that does nothing but print ([`start_thread`]), and every line is handed to
//! that thread. Only so much may wait for it ([`MOST_WAITING_BYTES`]): the lines after that are
//! dropped and counted (`oneuptime.log.dropped.count`), and the log says how many it lacks as soon
//! as it is read again.
//!
//! A command that somebody runs starts no such thread. It prints each line itself, in its order
//! and however long that takes: no request waits for it, and none of its lines may be missing.

use crate::app_metrics::health;
use crate::LogStream;
use parking_lot::{const_mutex, Condvar, Mutex, MutexGuard};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::OnceLock;
use std::time::Duration;

/// How many bytes may wait to be printed: some 40,000 lines.
const MOST_WAITING_BYTES: usize = 8 * 1024 * 1024;

/// How long a process that ends waits until all it said is printed.
const PRINTED_WITHIN: Duration = Duration::from_secs(2);

/// What waits for the thread of this process.
static WAITING: Queue = Queue::new(MOST_WAITING_BYTES);

/// Whether this process has that thread, once it asked for one.
static HAS_THREAD: OnceLock<bool> = OnceLock::new();

/// Has a thread of its own print what this process says from now on: for a program that runs on,
/// before it sets up its log. Such a program ends with [`print_last`], [`finish`] or [`exit`].
pub fn start_thread() {
    HAS_THREAD.get_or_init(|| {
        let thread = std::thread::Builder::new().name("printer".to_string());
        // Without the thread, each line is printed where it is said.
        thread
            .spawn(|| WAITING.print_on(print_here, say_dropped))
            .is_ok()
    });
}

/// Whether [`start_thread`] started one.
pub(crate) fn has_thread() -> bool {
    HAS_THREAD.get().copied().unwrap_or_default()
}

/// Prints `text` and a line break. A program that runs on drops it when too much waits already.
pub fn print(stream: LogStream, text: &str) {
    say(stream, format!("{text}\n").as_bytes());
}

/// Prints `text` and a line break as the last of this process, after all it said before, and
/// waits for that as [`finish`] does. In a command it is the answer: it panics when that cannot
/// be printed.
pub fn print_last(stream: LogStream, text: &str) {
    if has_thread() {
        WAITING.add(stream, format!("{text}\n").as_bytes(), true);
        finish();
        return;
    }
    match stream {
        LogStream::Stdout => println!("{text}"),
        LogStream::Stderr => eprintln!("{text}"),
    }
}

/// Waits until all that this process said is printed, before it ends: for 2 seconds at most, as
/// an output that nobody reads must not hold up the end either.
pub fn finish() {
    if has_thread() {
        WAITING.wait_until_printed(PRINTED_WITHIN);
    }
}

/// Ends this process with `code`, after [`finish`].
pub fn exit(code: i32) -> ! {
    finish();
    std::process::exit(code)
}

/// What a `tracing` log is written with: its lines are printed as [`print`] prints them.
#[derive(Debug, Clone, Copy)]
pub struct Printer(pub LogStream);

impl Write for Printer {
    fn write(&mut self, lines: &[u8]) -> io::Result<usize> {
        say(self.0, lines);
        Ok(lines.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Has the thread print `text`, or prints it here in a process without one.
fn say(stream: LogStream, text: &[u8]) {
    if has_thread() {
        WAITING.add(stream, text, false);
    } else {
        print_here(stream, text);
    }
}

/// Prints `text` on the thread it is called on, which waits while the output is full.
fn print_here(stream: LogStream, text: &[u8]) {
    // An output that cannot be written has nowhere to say so.
    let _ = match stream {
        LogStream::Stdout => {
            let mut output = io::stdout().lock();
            output.write_all(text).and_then(|()| output.flush())
        }
        LogStream::Stderr => io::stderr().write_all(text),
    };
}

/// Says in the log that `lines` lines are missing from it.
fn say_dropped(lines: u64) {
    tracing::warn!(
        missing_lines = lines,
        "Lines are missing here from what this process prints: it was read more slowly than the \
         process logs, and the process does not wait for it. Docker and Kubernetes read it slowly \
         while the disk they keep it on is busy, and at LOG_LEVEL=DEBUG there is far more to read."
    );
}

/// The lines on their way to the thread that prints them.
struct Queue {
    most_bytes: usize,
    waiting: Mutex<Waiting>,
    /// Notified when there is something to do for the thread.
    asked: Condvar,
    /// Notified when all is printed.
    printed: Condvar,
}

struct Waiting {
    lines: VecDeque<(LogStream, Vec<u8>)>,
    /// The bytes of `lines`, and those of what is being printed.
    bytes: usize,
    /// Whether lines are dropped: from the first that found no room until half the room is free,
    /// so that the log says once how many it lacks, and not after every other line.
    is_full: bool,
    /// How many were dropped since the log said so.
    dropped: u64,
}

impl Queue {
    const fn new(most_bytes: usize) -> Self {
        Self {
            most_bytes,
            waiting: const_mutex(Waiting {
                lines: VecDeque::new(),
                bytes: 0,
                is_full: false,
                dropped: 0,
            }),
            asked: Condvar::new(),
            printed: Condvar::new(),
        }
    }

    /// Hands `text` to the thread, or drops it when there is no room. What `is_needed` is always
    /// taken, and so is a text when no other waits, however long it is.
    fn add(&self, stream: LogStream, text: &[u8], is_needed: bool) {
        let mut waiting = self.waiting.lock();
        let has_room = waiting.bytes == 0 || waiting.bytes + text.len() <= self.most_bytes;
        let is_taken = is_needed || (has_room && !waiting.is_full);
        if is_taken {
            waiting.bytes += text.len();
            waiting.lines.push_back((stream, text.to_vec()));
        } else {
            waiting.is_full = true;
            waiting.dropped += 1;
        }
        drop(waiting);
        self.asked.notify_one();
        if !is_taken {
            health::record_dropped_log_line();
        }
    }

    /// Prints with `print` what is handed over, and has `say_dropped` say how many lines were
    /// dropped once there is room again, for as long as the process runs.
    fn print_on(&self, print: impl Fn(LogStream, &[u8]), say_dropped: impl Fn(u64)) {
        let mut waiting = self.waiting.lock();
        loop {
            if waiting.is_full && waiting.bytes <= self.most_bytes / 2 {
                waiting.is_full = false;
                let dropped = waiting.dropped;
                MutexGuard::unlocked(&mut waiting, || say_dropped(dropped));
                waiting.dropped -= dropped;
            } else if let Some((stream, text)) = waiting.lines.pop_front() {
                MutexGuard::unlocked(&mut waiting, || print(stream, &text));
                waiting.bytes -= text.len();
            } else {
                self.printed.notify_all();
                self.asked.wait(&mut waiting);
            }
        }
    }

    /// Waits until all that was handed over is printed, `within` that time at most. Returns
    /// whether it is.
    fn wait_until_printed(&self, within: Duration) -> bool {
        let mut waiting = self.waiting.lock();
        let is_left = |waiting: &mut Waiting| waiting.bytes > 0 || waiting.dropped > 0;
        let waited = self.printed.wait_while_for(&mut waiting, is_left, within);
        !waited.timed_out()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Longer than anything here takes.
    const LIMIT: Duration = Duration::from_secs(30);

    /// A queue with room for 100 bytes, and its thread, which prints a text each time somebody
    /// reads it.
    struct Output {
        queue: Arc<Queue>,
        reads: mpsc::Sender<()>,
        texts: mpsc::Receiver<String>,
    }

    impl Output {
        fn new() -> Self {
            let queue = Arc::new(Queue::new(100));
            let (reads, read) = mpsc::channel::<()>();
            let (prints, texts) = mpsc::channel();
            let printing = Arc::clone(&queue);
            std::thread::spawn(move || {
                let print = |_, text: &[u8]| {
                    let _ = read.recv();
                    let _ = prints.send(String::from_utf8_lossy(text).into_owned());
                };
                let say_dropped = |lines| {
                    let said = format!("{lines} dropped");
                    printing.add(LogStream::Stdout, said.as_bytes(), false);
                };
                printing.print_on(print, say_dropped);
            });
            Self {
                queue,
                reads,
                texts,
            }
        }

        /// Says `text`, made as long as `bytes`.
        fn say(&self, text: &str, bytes: usize) {
            let text = format!("{text:<bytes$}");
            self.queue.add(LogStream::Stdout, text.as_bytes(), false);
        }

        /// Reads the next text.
        fn next(&self) -> Result<String, Box<dyn std::error::Error>> {
            self.reads.send(())?;
            Ok(self.texts.recv_timeout(LIMIT)?.trim_end().to_string())
        }
    }

    #[test]
    fn what_finds_no_room_is_dropped_and_its_place_says_how_much_it_was() -> TestResult {
        let output = Output::new();
        let counted = health::LOG_DROPPED.sum_of(&[]);
        output.say("first", 40);
        output.say("second", 40);
        output.say("too long", 40);
        // Not even a short one, until half the room is free.
        output.say("short", 10);
        assert_eq!(output.next()?, "first");
        assert_eq!(output.next()?, "second");
        assert_eq!(output.next()?, "2 dropped");
        output.say("third", 40);
        assert_eq!(output.next()?, "third");
        // Other tests of this process may count some too.
        assert!(health::LOG_DROPPED.sum_of(&[]) >= counted + 2.0);
        Ok(())
    }

    #[test]
    fn what_is_needed_is_taken_when_there_is_no_room_and_so_is_a_long_text_alone() -> TestResult {
        let output = Output::new();
        output.say("long", 1000);
        output.say("dropped", 1);
        output.queue.add(LogStream::Stderr, b"why it ends", true);
        assert_eq!(output.next()?, "long");
        assert_eq!(output.next()?, "why it ends");
        assert_eq!(output.next()?, "1 dropped");
        Ok(())
    }

    #[test]
    fn the_end_waits_until_all_is_printed_and_no_longer_than_it_may() -> TestResult {
        let output = Output::new();
        assert!(output.queue.wait_until_printed(Duration::ZERO));
        output.say("last", 10);
        assert!(!output.queue.wait_until_printed(Duration::from_millis(50)));
        output.reads.send(())?;
        assert!(output.queue.wait_until_printed(LIMIT));
        assert_eq!(output.texts.recv_timeout(LIMIT)?.trim_end(), "last");
        Ok(())
    }
}
