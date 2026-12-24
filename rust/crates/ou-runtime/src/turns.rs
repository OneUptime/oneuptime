//! Long work on a thread that it shares with others.
//!
//! A task has its thread until it waits for something, and what reads a large request waits for
//! nothing meanwhile. So such work divides itself: the pages, the health checks and the renewal of
//! a job's lease that wait for the same thread have their turn between two of its parts.

use std::time::{Duration, Instant};

/// How long work goes on before others have their turn.
const TURN: Duration = Duration::from_millis(10);

/// The turns of work that has many parts.
#[derive(Debug, Clone, Copy)]
pub struct Turns {
    since: Instant,
}

impl Turns {
    /// Of work that begins now.
    pub fn start() -> Self {
        Self {
            since: Instant::now(),
        }
    }

    /// Between two parts of the work: lets others have their turn, once this one was long enough.
    pub async fn next(&mut self) {
        if self.since.elapsed() >= TURN {
            tokio::task::yield_now().await;
            self.since = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn others_have_their_turn_between_the_parts_of_long_work() {
        let had_a_turn = Arc::new(AtomicBool::new(false));
        let other = Arc::clone(&had_a_turn);
        tokio::spawn(async move { other.store(true, Ordering::Relaxed) });

        // Nothing is waited for between the parts of short work.
        let mut turns = Turns::start();
        turns.since += TURN;
        turns.next().await;
        assert!(!had_a_turn.load(Ordering::Relaxed));

        turns.since = Instant::now();
        while !had_a_turn.load(Ordering::Relaxed) {
            assert!(turns.since.elapsed() < 100 * TURN, "no other had its turn");
            turns.next().await;
        }
    }
}
