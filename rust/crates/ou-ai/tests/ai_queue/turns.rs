//! Whose run a free worker takes next (#18700): projects take turns, each kind of work for itself,
//! investigations come before background work, and a run that waits only for a worker is not given
//! up.

use std::collections::VecDeque;
use std::time::Duration;

use ou_ai::run_queue::{begin_elsewhere, move_up, send_to_workers};
use ou_ai::{process_queued_runs, settle_stale_runs, QueuedAiRun};
use ou_jobs::PgJobQueue;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::support::{fixture, minutes_ago, seed_project, Failure, Fixture, TestResult};

/// What a run works on.
#[derive(Debug, Clone, Copy)]
enum Work {
    Incident,
    Alert,
    InsightTriage,
    RunbookPick,
    CommandRound,
    CaseTriage,
    LookAtACase,
}

impl Work {
    /// Its run type, and the column that names what it is about.
    fn stored(self) -> (&'static str, &'static str) {
        match self {
            Self::Incident => ("Investigation", "triggeredByIncidentId"),
            Self::Alert => ("Investigation", "triggeredByAlertId"),
            Self::InsightTriage => ("Investigation", "triggeredByAiInsightId"),
            Self::RunbookPick => ("RemediationPlan", "triggeredByIncidentId"),
            Self::CommandRound => ("RemediationExecution", "triggeredByAlertId"),
            Self::CaseTriage => ("Investigation", "triggeredBySecurityCaseId"),
            Self::LookAtACase => ("SecurityCaseResponse", "triggeredBySecurityCaseId"),
        }
    }
}

impl Fixture {
    /// A run of `project` that nobody sent yet, created `minutes` ago.
    async fn unsent(
        &self,
        project: Uuid,
        work: Work,
        minutes: i64,
    ) -> Result<QueuedAiRun, Failure> {
        let (run_type, about) = work.stored();
        let run: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "{about}",
                   "attemptCount", "createdAt")
               VALUES (1, $1, $2, 'Queued', gen_random_uuid(), 0, $3) RETURNING "_id""#
        )))
        .bind(project)
        .bind(run_type)
        .bind(minutes_ago(minutes))
        .fetch_one(&self.pool)
        .await?;
        self.as_queued(run).await
    }

    async fn as_queued(&self, run: Uuid) -> Result<QueuedAiRun, Failure> {
        let run = QueuedAiRun::load(&self.pool, run).await?;
        Ok(run.ok_or("there is no such run")?)
    }

    /// A new run of `project`, sent to the workers.
    async fn send(&self, project: Uuid, work: Work) -> Result<Uuid, Failure> {
        let run = self.unsent(project, work, 0).await?;
        send_to_workers(&self.pool, &run).await?;
        Ok(run.id)
    }

    async fn send_all(
        &self,
        project: Uuid,
        work: Work,
        count: usize,
    ) -> Result<Vec<Uuid>, Failure> {
        let mut runs = Vec::new();
        for _ in 0..count {
            runs.push(self.send(project, work).await?);
        }
        Ok(runs)
    }

    /// The run a worker takes that is free now, if one waits. It is at work from then on.
    async fn taken(&self) -> Result<Option<Uuid>, Failure> {
        let job = PgJobQueue::new(self.pool.clone())
            .claim_next("AIInvestigation", "a-worker", Duration::from_secs(600))
            .await?;
        let Some(job) = job else {
            return Ok(None);
        };
        let run = job.payload["runId"].as_str().ok_or("a job names no run")?;
        let run = Uuid::parse_str(run)?;
        sqlx::query(
            r#"UPDATE "AIRun" SET status = 'Running', "attemptCount" = "attemptCount" + 1,
                   "lastHeartbeatAt" = now() WHERE "_id" = $1"#,
        )
        .bind(run)
        .execute(&self.pool)
        .await?;
        Ok(Some(run))
    }

    /// The next `count` runs that free workers take, all of which stay at work.
    async fn next(&self, count: usize) -> Result<Vec<Uuid>, Failure> {
        let mut runs = Vec::new();
        while runs.len() < count {
            runs.push(self.taken().await?.ok_or("nothing waits")?);
        }
        Ok(runs)
    }

    /// The run `run` of `project` is over, and the worker that had it says so.
    async fn over(&self, project: Uuid, run: Uuid) -> TestResult {
        sqlx::query(r#"UPDATE "AIRun" SET status = 'Completed' WHERE "_id" = $1"#)
            .bind(run)
            .execute(&self.pool)
            .await?;
        move_up(&self.pool, Some(project)).await;
        Ok(())
    }

    /// The job of `run` was worked, and left the run waiting: its project is at a cap, say.
    async fn held_back(&self, run: Uuid) -> TestResult {
        sqlx::query(r#"UPDATE "ou_jobs" SET status = 'completed' WHERE payload->>'runId' = $1"#)
            .bind(run.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_storm_of_alerts_holds_back_no_other_project_and_no_incident_of_its_own() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let other = seed_project(&f.pool).await?;
    let storm = f.send_all(f.project, Work::Alert, 20).await?;
    assert_eq!(f.next(3).await?, storm[..3]);

    let their_incident = f.send(other, Work::Incident).await?;
    let own_incident = f.send(f.project, Work::Incident).await?;
    let their_alerts = f.send_all(other, Work::Alert, 2).await?;

    // The first of each line, as they came; their second alert, which has one ahead of it, comes
    // before the storm's fourth, which has three.
    let first = [their_incident, own_incident, their_alerts[0]];
    assert_eq!(f.next(3).await?, first);
    assert_eq!(f.next(2).await?, [their_alerts[1], storm[3]]);
    Ok(())
}

#[tokio::test]
async fn projects_with_as_much_to_do_take_turns() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let other = seed_project(&f.pool).await?;
    let ours = f.send_all(f.project, Work::Incident, 6).await?;
    let theirs = f.send_all(other, Work::Incident, 6).await?;
    let mut expected = Vec::new();
    for (our_run, their_run) in ours.iter().zip(&theirs) {
        expected.extend([(f.project, *our_run), (other, *their_run)]);
    }
    // Two workers, each of which takes the next run once it is through with one.
    let mut at_work = VecDeque::new();
    let mut taken = Vec::new();
    while let Some(run) = f.taken().await? {
        let project = if ours.contains(&run) {
            f.project
        } else {
            other
        };
        taken.push((project, run));
        at_work.push_back((project, run));
        if at_work.len() == 2 {
            if let Some((project, run)) = at_work.pop_front() {
                f.over(project, run).await?;
            }
        }
    }
    assert_eq!(taken, expected);
    Ok(())
}

#[tokio::test]
async fn every_investigation_starts_before_background_work() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let background = [
        Work::InsightTriage,
        Work::RunbookPick,
        Work::CommandRound,
        Work::CaseTriage,
        Work::LookAtACase,
    ];
    let mut waiting = Vec::new();
    for work in background {
        waiting.extend(f.send_all(f.project, work, 4).await?);
    }
    let alerts = f.send_all(f.project, Work::Alert, 12).await?;
    let incident = f.send(f.project, Work::Incident).await?;

    let mut investigations = vec![alerts[0], incident];
    investigations.extend(&alerts[1..]);
    assert_eq!(f.next(13).await?, investigations);

    let mut rest = f.next(waiting.len()).await?;
    assert_eq!(f.taken().await?, None);
    rest.sort();
    waiting.sort();
    assert_eq!(rest, waiting);
    Ok(())
}

/// Runs that wait move up as those ahead of them end, so that one that comes later has them all
/// ahead of it still.
#[tokio::test]
async fn the_runs_of_a_project_start_in_the_order_they_came() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let other = seed_project(&f.pool).await?;
    let mut ours = f.send_all(f.project, Work::Alert, 6).await?;
    for run in f.next(4).await? {
        f.over(f.project, run).await?;
    }
    // Two still wait, with nothing ahead of the first by now.
    let theirs = f.send_all(other, Work::Alert, 2).await?;
    ours.extend(f.send_all(f.project, Work::Alert, 2).await?);

    let expected = [ours[4], theirs[0], ours[5], theirs[1], ours[6], ours[7]];
    assert_eq!(f.next(6).await?, expected);
    Ok(())
}

#[tokio::test]
async fn a_run_that_is_sent_again_takes_its_turn_by_the_same_rule() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let other = seed_project(&f.pool).await?;
    // One a server hands back, and one whose server fell silent.
    let handed_back = f.send(f.project, Work::Incident).await?;
    let silent = f.send(other, Work::Incident).await?;
    assert_eq!(f.next(2).await?, [handed_back, silent]);
    let waiting = f.send_all(f.project, Work::Incident, 3).await?;
    let theirs = f.send_all(other, Work::Incident, 3).await?;
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Queued', "retryAt" = now() WHERE "_id" = $1"#)
        .bind(handed_back)
        .execute(&f.pool)
        .await?;
    begin_elsewhere(&f.pool, &f.as_queued(handed_back).await?).await;
    sqlx::query(r#"UPDATE "AIRun" SET "lastHeartbeatAt" = $2 WHERE "_id" = $1"#)
        .bind(silent)
        .bind(minutes_ago(20))
        .execute(&f.pool)
        .await?;
    assert_eq!(settle_stale_runs(&f.pool).await?, 1);
    // And two that were never sent: the workers' queue could not be reached then.
    let of_alerts = f.unsent(f.project, Work::Alert, 3).await?;
    let of_later_alerts = f.unsent(f.project, Work::Alert, 2).await?;
    process_queued_runs(&f.pool).await?;

    let next = f.next(4).await?;
    assert_eq!(next[0], handed_back, "it waits longest of the first");
    for run in [silent, of_alerts.id] {
        assert!(next[1..3].contains(&run), "{next:?}");
    }
    assert_eq!(next[3], waiting[0]);
    let rest = [theirs[0], of_later_alerts.id, waiting[1], theirs[1]];
    assert_eq!(f.next(4).await?, rest);
    Ok(())
}

#[tokio::test]
async fn a_run_whose_turn_cannot_be_counted_is_sent_as_the_first_of_its_kind() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    f.send_all(f.project, Work::Alert, 2).await?;
    let alert = f.unsent(f.project, Work::Alert, 0).await?;
    let triage = f.unsent(f.project, Work::InsightTriage, 0).await?;
    sqlx::query(r#"ALTER TABLE "AIRun" RENAME COLUMN "createdAt" TO "madeAt""#)
        .execute(&f.pool)
        .await?;
    for run in [&triage, &alert] {
        send_to_workers(&f.pool, run).await?;
    }
    let sent: Vec<(String, i32)> = sqlx::query_as(
        r#"SELECT payload->>'runId', priority FROM "ou_jobs" ORDER BY priority DESC, id"#,
    )
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(sent[1], (alert.id.to_string(), 0), "{sent:?}");
    assert_eq!(sent[3], (triage.id.to_string(), -1000), "{sent:?}");
    Ok(())
}

/// Only what a worker took up and had to leave waits for its project: for a cap, or a limit. That is
/// what expires. A run whose turn did not come yet waits for the server.
#[tokio::test]
async fn a_run_whose_turn_has_not_come_is_not_given_up_for_its_age() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let mut waiting = Vec::new();
    for (work, minutes) in [
        (Work::Incident, 300),
        (Work::Alert, 45),
        (Work::CommandRound, 40),
    ] {
        let run = f.unsent(f.project, work, minutes).await?;
        send_to_workers(&f.pool, &run).await?;
        waiting.push(run.id);
    }
    let held_back = f.unsent(f.project, Work::Alert, 35).await?;
    let held_back_lately = f.unsent(f.project, Work::Alert, 10).await?;
    for run in [&held_back, &held_back_lately] {
        send_to_workers(&f.pool, run).await?;
        f.held_back(run.id).await?;
    }

    process_queued_runs(&f.pool).await?;

    for run in waiting.iter().chain([&held_back_lately.id]) {
        assert_eq!(f.status(*run).await?.0, "Queued");
    }
    let (status, why) = f.status(held_back.id).await?;
    assert_eq!(status, "Cancelled");
    assert!(why.contains("a concurrency cap or daily token limit it set"));
    let next = [waiting[0], waiting[1], held_back_lately.id, waiting[2]];
    assert_eq!(f.next(4).await?, next);

    // Held back at its turn, it is late all the same.
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Queued', "attemptCount" = 0 WHERE "_id" = $1"#)
        .bind(waiting[1])
        .execute(&f.pool)
        .await?;
    f.held_back(waiting[1]).await?;
    process_queued_runs(&f.pool).await?;
    assert_eq!(f.status(waiting[1]).await?.0, "Cancelled");
    Ok(())
}
