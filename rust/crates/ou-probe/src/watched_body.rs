//! A request's body that knows whether its connection took all of it, so that a request which was
//! never written in full can be told from one that waits for its answer.

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

/// How much of it the connection takes at a time.
const PIECE_BYTES: usize = 4 * 1024;

/// How much of it the connection takes before it has written any: hyper queues sixteen pieces. Of
/// a body that is no longer there is nothing to watch.
pub(crate) const QUEUED_BYTES: usize = 16 * PIECE_BYTES;

#[derive(Debug)]
pub(crate) struct WatchedBody {
    left: Bytes,
    is_taken: Arc<AtomicBool>,
}

impl WatchedBody {
    /// The body, and what turns true once the connection took all of it.
    pub(crate) fn new(body: Bytes) -> (Self, Arc<AtomicBool>) {
        let is_taken = Arc::new(AtomicBool::new(body.is_empty()));
        let watched = Self {
            left: body,
            is_taken: Arc::clone(&is_taken),
        };
        (watched, is_taken)
    }
}

impl Body for WatchedBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let length = self.left.len().min(PIECE_BYTES);
        let piece = self.left.split_to(length);
        if self.left.is_empty() {
            self.is_taken.store(true, Ordering::Release);
        }
        Poll::Ready((!piece.is_empty()).then(|| Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.left.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left.len() as u64)
    }
}
