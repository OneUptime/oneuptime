//! The appends that wait for the write-ahead log's next write.
//!
//! A sync of the disk takes as long for one batch as for a hundred. So one thread writes the
//! log: everything that waits goes to the disk together, with one sync, and what arrives
//! meanwhile waits for the next. No thread of the async runtime waits for the disk.
//!
//! After each write the thread rests, so that under load the log does not sync one time after
//! the other: in Kubernetes its disk is often the one the node itself needs (#18363).

use crate::wal::{LogFiles, WalRecord};
use crate::wal_segment::Frame;
use crate::ClickHouseError;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// The longest rest after a write.
const LONGEST_REST: Duration = Duration::from_millis(50);

/// How an append went.
pub(crate) type Written = Result<(), ClickHouseError>;

/// The rows of an append, which count as waiting ([`LogFiles::waiting_bytes`]) until this is
/// dropped: they are in memory until the disk has them.
pub(crate) struct WaitingRows {
    files: Arc<LogFiles>,
    bytes: u64,
}

impl WaitingRows {
    pub(crate) fn count(files: &Arc<LogFiles>, records: &[WalRecord]) -> Self {
        let bytes: u64 = records
            .iter()
            .map(|record| record.payload.len() as u64)
            .sum();
        files.waiting_bytes.fetch_add(bytes, Ordering::Relaxed);
        Self {
            files: Arc::clone(files),
            bytes,
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for WaitingRows {
    fn drop(&mut self) {
        self.files
            .waiting_bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// The frames of one append, and who waits to hear that they are on the disk.
pub(crate) struct WaitingAppend {
    pub(crate) frames: Vec<Frame>,
    pub(crate) rows: WaitingRows,
    pub(crate) written: oneshot::Sender<Written>,
}

impl WaitingAppend {
    fn unpacked_bytes(&self) -> u64 {
        self.frames.iter().map(|frame| frame.unpacked_bytes).sum()
    }
}

/// The appends that wait, in the order they came.
#[derive(Default)]
pub(crate) struct Line {
    waiting: VecDeque<WaitingAppend>,
    /// Whether a thread writes what waits: it goes on until nothing does.
    has_writer: bool,
}

impl Line {
    /// Whoever joins a line without a writer has to start one: `true`.
    fn join(&mut self, append: WaitingAppend) -> bool {
        self.waiting.push_back(append);
        !std::mem::replace(&mut self.has_writer, true)
    }

    /// What to write next: all that waits, as far as it fits in `max_bytes`, and at least one
    /// append. `None` when nothing waits, and the line has no writer from then on.
    fn next_group(&mut self, max_bytes: u64) -> Option<Vec<WaitingAppend>> {
        let Some(first) = self.waiting.pop_front() else {
            self.has_writer = false;
            return None;
        };
        let mut bytes = first.unpacked_bytes();
        let mut group = vec![first];
        while let Some(append) = self
            .waiting
            .pop_front_if(|append| bytes.saturating_add(append.unpacked_bytes()) <= max_bytes)
        {
            bytes = bytes.saturating_add(append.unpacked_bytes());
            group.push(append);
        }
        Some(group)
    }
}

/// Writes `frames` to the log with whatever else waits, and returns once they are synced.
pub(crate) async fn append(
    files: &Arc<LogFiles>,
    frames: Vec<Frame>,
    rows: WaitingRows,
) -> Written {
    let (written, answer) = oneshot::channel();
    let needs_writer = files.line.lock().join(WaitingAppend {
        frames,
        rows,
        written,
    });
    if needs_writer {
        let writer = LineWriter {
            files: Arc::clone(files),
            group: Vec::new(),
            finished: false,
        };
        tokio::task::spawn_blocking(move || writer.run());
    }
    answer.await.unwrap_or_else(|_| {
        Err(ClickHouseError::Io(std::io::Error::other(
            "the write-ahead log stopped before it wrote this batch",
        )))
    })
}

/// The one thread that writes what waits.
struct LineWriter {
    files: Arc<LogFiles>,
    /// What it writes just now. A panic lets go of it last, when the line has no writer any more:
    /// whoever hears of it and appends again at once starts another.
    group: Vec<WaitingAppend>,
    finished: bool,
}

impl LineWriter {
    fn run(mut self) {
        let max_bytes = self.files.max_segment_bytes();
        loop {
            let group = self.files.line.lock().next_group(max_bytes);
            let Some(group) = group else {
                break;
            };
            self.group = group;
            let begun = Instant::now();
            let answers = self.files.write_group(&mut self.group);
            let took = begun.elapsed();
            for (append, answer) in self.group.drain(..).zip(answers) {
                // Before the answer, so that whoever has it finds nothing of it still waiting.
                drop(append.rows);
                // Whoever stopped waiting needs no answer.
                let _ = append.written.send(answer);
            }
            // Four times as long as the write took: on a fast disk nobody waits for that.
            std::thread::sleep(took.saturating_mul(4).min(LONGEST_REST));
        }
        self.finished = true;
    }
}

impl Drop for LineWriter {
    /// Stopped by a panic or with its runtime: those who wait hear of it instead of waiting for
    /// ever, and the next append starts another writer.
    fn drop(&mut self) {
        if !self.finished {
            *self.files.line.lock() = Line::default();
        }
    }
}
