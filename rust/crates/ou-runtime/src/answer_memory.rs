//! What the answers to requests hold in the server's memory together.
//!
//! The records of an answer are read whole, and then written as one text. Each request holds a
//! little at once, which is all that most answers need. What one holds beyond that it takes from
//! what all requests share, until its answer has been sent. A request does not wait for it, as
//! that would keep its connection to the database from others: it is told to come again.

use crate::requests::Asked;
use crate::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use axum::body::{Body, Bytes, HttpBody as _};
use axum::http::header::CONTENT_LENGTH;
use axum::http::HeaderValue;
use axum::response::Response;
use http_body_util::BodyExt as _;
use parking_lot::Mutex;
use std::sync::Arc;

/// What each request holds at once, and what all of this process share beyond that.
static OF_ALL_ANSWERS: SharedMemory = SharedMemory::of_megabytes(4, 1024);

/// Sees to it that the request this task answers has memory for `bytes` in all. What is read for
/// no request is not counted.
///
/// # Errors
/// When other requests hold what is missing.
pub fn hold(bytes: usize) -> Result<(), AllHeld> {
    Asked::now().map_or(Ok(()), |asked| asked.memory.hold(bytes))
}

/// What one request holds of the memory of all answers.
#[derive(Debug, Clone)]
pub(crate) struct AnswerMemory(Arc<Mutex<MemoryShare>>);

impl Default for AnswerMemory {
    fn default() -> Self {
        Self::of(&OF_ALL_ANSWERS)
    }
}

impl AnswerMemory {
    fn of(all: &'static SharedMemory) -> Self {
        Self(Arc::new(Mutex::new(all.share())))
    }

    fn hold(&self, bytes: usize) -> Result<(), AllHeld> {
        self.0.lock().hold_at_least(bytes)
    }

    /// `answer`, which is all that its request holds from now on, until it has been sent.
    pub(crate) fn keep(&self, answer: Response) -> Response {
        // One without a size is made while it is sent, and never held whole.
        let size = answer.body().size_hint().exact().unwrap_or_default();
        {
            let mut held = self.0.lock();
            held.give_back_to(usize::try_from(size).unwrap_or(usize::MAX));
            if !held.has_more_than_its_own() {
                return answer;
            }
        }
        let until_sent = Arc::new(UntilSent(self.clone()));
        let (mut parts, body) = answer.into_parts();
        // A body that is looked at part by part does not say its size any more.
        let headers = &mut parts.headers;
        headers
            .entry(CONTENT_LENGTH)
            .or_insert(HeaderValue::from(size));
        let body = body.map_frame(move |frame| {
            frame.map_data(|bytes| {
                Bytes::from_owner(SentPart {
                    bytes,
                    _until_sent: Arc::clone(&until_sent),
                })
            })
        });
        Response::from_parts(parts, Body::new(body))
    }
}

/// Gives back what an answer holds once nothing of it is left to be sent.
struct UntilSent(AnswerMemory);

impl Drop for UntilSent {
    fn drop(&mut self) {
        self.0 .0.lock().give_back_to(0);
    }
}

/// A part of an answer's body, for as long as the connection has it.
struct SentPart {
    bytes: Bytes,
    _until_sent: Arc<UntilSent>,
}

impl AsRef<[u8]> for SentPart {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const MIB: usize = 1024 * 1024;

    /// `1 MiB` for each at once, and `16 MiB` more for all of the test's own requests.
    fn memory() -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::of_megabytes(1, 16)))
    }

    #[tokio::test]
    async fn an_answer_holds_its_memory_until_it_has_been_sent() -> TestResult {
        let all = memory();
        let (one, beyond) = (AnswerMemory::of(all), AnswerMemory::of(all));
        assert_eq!(one.hold(17 * MIB), Ok(()));
        assert_eq!(beyond.hold(5 * MIB), Ok(()));
        let has_room = |bytes| AnswerMemory::of(all).hold(bytes).is_ok();
        assert!(!has_room(2 * MIB));

        // From here on it holds what it answers, which is 7 MiB.
        let mut answer = one.keep(vec![b'x'; 7 * MIB].into_response());
        let length = answer.headers().get(CONTENT_LENGTH);
        assert_eq!(length, Some(&HeaderValue::from(7 * MIB)));
        assert!(has_room(9 * MIB));
        assert!(!has_room(10 * MIB));
        let part = answer.body_mut().frame().await.transpose()?;
        let part = part.and_then(|frame| frame.into_data().ok());
        assert_eq!(part.as_ref().map(Bytes::len), Some(7 * MIB));
        // The connection has it all, and has not sent it yet.
        drop(answer);
        assert!(!has_room(10 * MIB));
        drop(part);
        assert!(has_room(17 * MIB));
        Ok(())
    }

    #[tokio::test]
    async fn a_small_answer_and_one_that_is_made_while_it_is_sent_hold_nothing() -> TestResult {
        let all = memory();
        let without_a_size = Body::from("made while it is sent").map_frame(|frame| frame);
        let made_while_it_is_sent = Body::new(without_a_size).into_response();
        for answer in [vec![b'x'; MIB].into_response(), made_while_it_is_sent] {
            let one = AnswerMemory::of(all);
            one.hold(17 * MIB)?;
            let answer = one.keep(answer);
            AnswerMemory::of(all).hold(17 * MIB)?;
            assert!(!answer.into_body().collect().await?.to_bytes().is_empty());
        }
        Ok(())
    }
}
