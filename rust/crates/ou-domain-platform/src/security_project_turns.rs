//! How a pipeline of the security product shares its time among the projects (Node's
//! `SecurityProjectWork`). Once a minute a round gives each project with work due a turn: the
//! one that has waited longest first, several at once. A turn that takes longer than
//! [`LONGEST_TURN`] makes room for those that wait and goes on behind them, and while turns run,
//! the round looks for projects with new work as often as a new round would. So neither a
//! project with thousands of rules nor one whose SIEM is slow to answer holds up the others, and
//! nothing but its time ends a round while a project waits.

use futures::future::Either;
use futures::stream::{FuturesUnordered, StreamExt as _};
use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// How long a project works before it makes room for one that waits.
const LONGEST_TURN: Duration = Duration::from_secs(30);
/// How often a round looks for projects with new work: as often as rounds begin.
const TIME_BETWEEN_LOOKS: Duration = Duration::from_secs(60);

/// A project's turn.
#[derive(Debug, Default)]
pub(crate) struct Turn<Done> {
    pub(crate) done: Done,
    /// Whether its time was over before its work was: the project gets in line again.
    pub(crate) has_more: bool,
}

/// What the round waits for.
enum Step<Done> {
    Turn(Uuid, Turn<Done>),
    Look(Result<Vec<Uuid>, String>),
}

/// One round of the pipeline `name`, over at `deadline`: turns of the projects `waiting` reads,
/// which names the one that has waited longest first, `at_once` of them at a time. `turn` works
/// for a project until the moment it is given, and at least does one thing. Returns what each
/// turn did.
///
/// # Errors
///
/// When the projects cannot be read as the round begins.
pub(crate) async fn give_turns<Done, Reading, Working>(
    name: &str,
    at_once: usize,
    deadline: Instant,
    waiting: impl Fn() -> Reading,
    turn: impl Fn(Uuid, Instant) -> Working,
) -> Result<Vec<Done>, String>
where
    Reading: Future<Output = Result<Vec<Uuid>, String>>,
    Working: Future<Output = Turn<Done>>,
{
    give_turns_every(name, at_once, deadline, TIME_BETWEEN_LOOKS, waiting, turn).await
}

/// Same as [`give_turns`], polling for newly due projects every `look_every`.
pub(crate) async fn give_turns_every<Done, Reading, Working>(
    name: &str,
    at_once: usize,
    deadline: Instant,
    look_every: Duration,
    waiting: impl Fn() -> Reading,
    turn: impl Fn(Uuid, Instant) -> Working,
) -> Result<Vec<Done>, String>
where
    Reading: Future<Output = Result<Vec<Uuid>, String>>,
    Working: Future<Output = Turn<Done>>,
{
    let look_later = || async {
        tokio::time::sleep(look_every).await;
        Step::Look(waiting().await)
    };
    let mut line = VecDeque::from(waiting().await?);
    // Those in line and those at work: each project once.
    let mut in_the_round: HashSet<Uuid> = line.iter().copied().collect();
    let mut at_work = 0;
    let mut steps = FuturesUnordered::from_iter([Either::Left(look_later())]);
    let mut done = Vec::new();
    loop {
        while at_work < at_once && Instant::now() < deadline {
            let Some(project_id) = line.pop_front() else {
                break;
            };
            let works = turn(project_id, deadline.min(Instant::now() + LONGEST_TURN));
            steps.push(Either::Right(
                async move { Step::Turn(project_id, works.await) },
            ));
            at_work += 1;
        }
        if at_work == 0 {
            return Ok(done);
        }
        match steps.next().await {
            Some(Step::Turn(project_id, turn)) => {
                at_work -= 1;
                done.push(turn.done);
                if turn.has_more {
                    line.push_back(project_id);
                } else {
                    in_the_round.remove(&project_id);
                }
            }
            Some(Step::Look(Ok(projects))) => {
                line.extend(projects.into_iter().filter(|id| in_the_round.insert(*id)));
                steps.push(Either::Left(look_later()));
            }
            Some(Step::Look(Err(error))) => {
                tracing::warn!(%error, "{name}: the projects with new work could not be read; they are read again in a minute");
                steps.push(Either::Left(look_later()));
            }
            None => return Ok(done),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::cell::Cell;

    /// Turns as they begin: which project's, and how many seconds after the round.
    #[derive(Default)]
    struct Begun(Mutex<Vec<(u128, u64)>>);

    impl Begun {
        fn note(&self, project: Uuid, round: Instant) {
            let entry = (project.as_u128(), round.elapsed().as_secs());
            self.0.lock().push(entry);
        }
    }

    fn projects(numbers: impl IntoIterator<Item = u128>) -> Vec<Uuid> {
        numbers.into_iter().map(Uuid::from_u128).collect()
    }

    async fn work_for(seconds: u64) -> Turn<()> {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        Turn {
            done: (),
            has_more: false,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn those_that_wait_longest_go_first_and_as_many_at_once_as_there_are_places() {
        let round = Instant::now();
        let begun = Begun::default();
        let (now_at_work, most_at_work) = (Cell::new(0), Cell::new(0));
        let line = || async { Ok(projects([5, 1, 4, 2, 3])) };
        let turns = give_turns(
            "Test",
            2,
            round + Duration::from_secs(600),
            line,
            |id, _| {
                begun.note(id, round);
                now_at_work.set(now_at_work.get() + 1);
                most_at_work.set(most_at_work.get().max(now_at_work.get()));
                let now_at_work = &now_at_work;
                async move {
                    let turn = work_for(1).await;
                    now_at_work.set(now_at_work.get() - 1);
                    turn
                }
            },
        )
        .await;
        assert_eq!(turns.map(|turns| turns.len()), Ok(5));
        assert_eq!(*begun.0.lock(), [(5, 0), (1, 0), (4, 1), (2, 1), (3, 2)]);
        assert_eq!(most_at_work.get(), 2);
    }

    /// Project 1 works five minutes on one thing. The other one, which has new work every minute,
    /// has its turn every minute meanwhile.
    #[tokio::test(start_paused = true)]
    async fn a_slow_project_holds_up_nobody_else() {
        let round = Instant::now();
        let begun = Begun::default();
        let line = || async { Ok(projects([1, 2])) };
        let turns = give_turns(
            "Test",
            2,
            round + Duration::from_secs(600),
            line,
            |id, _| {
                begun.note(id, round);
                work_for(if id.as_u128() == 1 { 299 } else { 1 })
            },
        )
        .await;
        assert_eq!(turns.map(|turns| turns.len()), Ok(6));
        assert_eq!(
            *begun.0.lock(),
            [(1, 0), (2, 0), (2, 60), (2, 120), (2, 180), (2, 240)]
        );
    }

    /// Projects 1 and 2 have work without end. With as many places, project 3 still has its
    /// turn after half a minute, and the round ends with its time.
    #[tokio::test(start_paused = true)]
    async fn a_project_with_much_to_do_makes_room_for_those_that_wait() {
        let round = Instant::now();
        let begun = Begun::default();
        let read = Cell::new(false);
        let line = || {
            let first = !read.replace(true);
            async move { Ok(projects(if first { 1..=3 } else { 1..=2 })) }
        };
        let turns = give_turns(
            "Test",
            2,
            round + Duration::from_secs(100),
            line,
            |id, until| {
                begun.note(id, round);
                async move {
                    if id.as_u128() == 3 {
                        return work_for(1).await;
                    }
                    tokio::time::sleep_until(until).await;
                    Turn {
                        done: (),
                        has_more: true,
                    }
                }
            },
        )
        .await;
        let begun = begun.0.lock();
        let turns_of = |project| begun.iter().filter(move |(id, _)| *id == project);
        assert_eq!(turns_of(3).collect::<Vec<_>>(), [&(3, 30)]);
        assert!(turns_of(1).count() >= 3, "{begun:?}");
        assert!(turns_of(2).count() >= 3, "{begun:?}");
        assert_eq!(turns.map(|turns| turns.len()), Ok(begun.len()));
        assert_eq!(round.elapsed().as_secs(), 100);
    }

    #[tokio::test(start_paused = true)]
    async fn a_round_that_cannot_read_the_projects_fails_and_a_later_look_is_tried_again() {
        let round = Instant::now();
        let end = round + Duration::from_secs(600);
        let away = || async { Err("PostgreSQL is away".to_string()) };
        let failed = give_turns("Test", 2, end, away, |_, _| work_for(1)).await;
        assert_eq!(
            failed.map(|turns| turns.len()),
            Err("PostgreSQL is away".to_string())
        );

        let looks = Cell::new(0);
        let line = || {
            looks.set(looks.get() + 1);
            let look = looks.get();
            async move {
                match look {
                    1 => Ok(projects([1])),
                    2 => Err("PostgreSQL is away".to_string()),
                    _ => Ok(projects([1, 2])),
                }
            }
        };
        let begun = Begun::default();
        let turns = give_turns("Test", 2, end, line, |id, _| {
            begun.note(id, round);
            work_for(if id.as_u128() == 1 { 170 } else { 1 })
        })
        .await;
        assert_eq!(turns.map(|turns| turns.len()), Ok(2));
        assert_eq!(*begun.0.lock(), [(1, 0), (2, 120)]);
    }
}
