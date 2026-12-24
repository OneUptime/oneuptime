//! A function that awaits itself for what is nested in its input, without a step of the thread's
//! stack for each level: only the innermost call is polled, and its answer goes to the one that
//! waits for it.

use futures::future::BoxFuture;
use parking_lot::Mutex;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;

/// Between the innermost call and the one that runs them all.
struct Exchange<'a, T> {
    /// The call the innermost one waits for from now on.
    asked: Option<BoxFuture<'a, T>>,
    /// The answer to the call it waited for.
    answer: Option<T>,
}

/// The calls under way, each but the innermost waiting for the next.
pub(super) struct Levels<'a, T>(Arc<Mutex<Exchange<'a, T>>>);

impl<T> Clone for Levels<'_, T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<'a, T> Levels<'a, T> {
    pub(super) fn new() -> Self {
        Self(Arc::new(Mutex::new(Exchange {
            asked: None,
            answer: None,
        })))
    }

    /// The answer of `outermost`, which asks for those of its nested calls with
    /// [`Self::answer_of`], as they do for theirs.
    pub(super) async fn run(&self, outermost: BoxFuture<'a, T>) -> T {
        let mut under_way = vec![outermost];
        poll_fn(|task| loop {
            let Some(innermost) = under_way.last_mut() else {
                return Poll::Pending;
            };
            match innermost.as_mut().poll(task) {
                Poll::Ready(answer) => {
                    under_way.pop();
                    if under_way.is_empty() {
                        return Poll::Ready(answer);
                    }
                    self.0.lock().answer = Some(answer);
                }
                Poll::Pending => match self.0.lock().asked.take() {
                    Some(call) => under_way.push(call),
                    None => return Poll::Pending,
                },
            }
        })
        .await
    }

    /// The answer of a nested call. A call waits for one at a time.
    pub(super) async fn answer_of(&self, call: BoxFuture<'a, T>) -> T {
        self.0.lock().asked = Some(call);
        poll_fn(|_| match self.0.lock().answer.take() {
            Some(answer) => Poll::Ready(answer),
            None => Poll::Pending,
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many calls it takes to count from `left` to none, each of which waits for the next and
    /// then a turn of the runtime's.
    fn count(levels: Levels<'static, u32>, left: u32) -> BoxFuture<'static, u32> {
        Box::pin(async move {
            if left == 0 {
                return 0;
            }
            let below = levels.answer_of(count(levels.clone(), left - 1)).await;
            tokio::task::yield_now().await;
            below + 1
        })
    }

    #[test]
    fn a_hundred_thousand_calls_in_each_other_take_the_stack_of_one() -> std::io::Result<()> {
        let counted = ou_testkit::block_on_a_server_thread(|| async {
            let levels = Levels::new();
            let outermost = count(levels.clone(), 100_000);
            levels.run(outermost).await
        })?;
        assert_eq!(counted, 100_000);
        Ok(())
    }
}
