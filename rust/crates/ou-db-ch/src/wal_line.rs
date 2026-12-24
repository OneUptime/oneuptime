//! The appends that wait for the write-ahead log's next write.
//!
//! A sync of the disk takes as long for one batch as for a hundred. So one thread writes the
//! log: everything that waits goes to the disk together, with one sync, and what arrives
//! meanwhile waits for the next. No thread of the async runtime waits for the disk.

use crate::wal::LogFiles;
use crate::ClickHouseError;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::oneshot;

/// How an append went.
type Written = Result<(), ClickHouseError>;

/// Who waits for an append, and what to tell them.
pub(crate) type Answer = (oneshot::Sender<Written>, Written);

/// The frames of one append, and who waits to hear that they are on the disk.
pub(crate) struct WaitingAppend {
    pub(crate) frames: Vec<Vec<u8>>,
    pub(crate) bytes: u64,
    pub(crate) written: oneshot::Sender<Written>,
}

/// The appends that wait, in the order they came.
#[derive(Default)]
pub(crate) struct Line {
    waiting: VecDeque<WaitingAppend>,
    /// The bytes that wait or are being written.
    bytes: u64,
    /// Whether a thread writes what waits: it goes on until nothing does.
    has_writer: bool,
}

impl Line {
    /// Whoever joins a line without a writer has to start one: `true`.
    fn join(&mut self, append: WaitingAppend) -> bool {
        self.bytes = self.bytes.saturating_add(append.bytes);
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
        let mut bytes = first.bytes;
        let mut group = vec![first];
        while let Some(append) = self
            .waiting
            .pop_front_if(|append| bytes.saturating_add(append.bytes) <= max_bytes)
        {
            bytes = bytes.saturating_add(append.bytes);
            group.push(append);
        }
        Some(group)
    }

    /// The bytes that wait or are being written.
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// Writes `frames` to the log with whatever else waits, and returns once they are synced.
pub(crate) async fn append(files: &Arc<LogFiles>, frames: Vec<Vec<u8>>, bytes: u64) -> Written {
    let (written, answer) = oneshot::channel();
    let needs_writer = files.line.lock().join(WaitingAppend {
        frames,
        bytes,
        written,
    });
    if needs_writer {
        let writer = LineWriter {
            files: Arc::clone(files),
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
            let bytes = group.iter().map(|append| append.bytes).sum::<u64>();
            let answers = self.files.write_group(group);
            // Before the answers, so that whoever has one finds nothing of it still waiting.
            {
                let mut line = self.files.line.lock();
                line.bytes = line.bytes.saturating_sub(bytes);
            }
            for (waiting, answer) in answers {
                // Whoever stopped waiting needs no answer.
                let _ = waiting.send(answer);
            }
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
