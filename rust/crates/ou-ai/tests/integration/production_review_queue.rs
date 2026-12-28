//! The production review queue over live PostgreSQL (Node's `ProductionReviewQueue.test.ts`):
//! a pull request's asks are one task, reviewed again in place; a review is due a minute after
//! its latest ask, claimed once, finished or queued again for a newer ask, and tried again a
//! little later when it fails - checked by the rows it writes.

use chrono::{DateTime, Duration, Utc};
use ou_ai::production_review::queue::{
    FinishOutcome, ProductionReviewQueue, ProductionReviewRequest, ReviewRun, ReviewedHost,
    NO_PULL_REQUEST_TO_REVIEW_MESSAGE,
};
use ou_ai::production_review::report::{ProductionReviewPosting, ProductionReviewTrigger};
use ou_ai::production_review::task_context::ProductionReviewContextUpdate;
use ou_cache::redis_semaphore::Semaphore;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    project_id: Uuid,
    repository_id: Uuid,
    queue: ProductionReviewQueue,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Review Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("review-{project_id}"))
    .execute(&pool)
    .await?;
    let repository_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
             "repositoryHostedAt", "organizationName", "repositoryName")
           VALUES ($1, 1, $2, 'shop', $3, 'GitHub', 'acme', 'shop')"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("shop-{repository_id}"))
    .execute(&pool)
    .await?;
    Ok(Some(Harness {
        _db: db,
        queue: ProductionReviewQueue::new(pool.clone(), Semaphore::in_process()),
        pool,
        project_id,
        repository_id,
    }))
}

impl Harness {
    fn github_ask(&self, number: u64, head: &str, is_immediate: bool) -> ProductionReviewRequest {
        ProductionReviewRequest {
            project_id: self.project_id,
            code_repository_id: self.repository_id,
            pull_request_number: number,
            pull_request_title: "Speed up the\ncheckout".to_string(),
            head_sha: head.to_string(),
            is_from_fork: false,
            trigger: ProductionReviewTrigger::PullRequestChanged,
            is_author_trusted: true,
            requested_by_login: Some("octocat".to_string()),
            requested_by_user_id: None,
            is_immediate,
            host: ReviewedHost::GitHub {
                installation_id: "42".to_string(),
                organization_name: "acme".to_string(),
                repository_name: "shop".to_string(),
            },
        }
    }

    async fn row(&self, id: Uuid) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
        sqlx::query(
            r#"SELECT "status", "title", "taskContext", "taskOutcome", "errorMessage",
                      "attemptCount", "taskNumber", "completedAt", "codeFixTaskType", "runType"
               FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// The next review that is due at `now`, claimed.
    async fn claim(&self, now: DateTime<Utc>) -> Result<ReviewRun, Box<dyn std::error::Error>> {
        Ok(self
            .queue
            .claim_due(now, &[])
            .await?
            .ok_or("no review is due")?)
    }

    async fn status(&self, id: Uuid) -> Result<String, sqlx::Error> {
        self.row(id).await?.try_get("status")
    }

    async fn review(&self, id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
        let context: Value = self.row(id).await?.try_get("taskContext")?;
        Ok(context["productionReview"].clone())
    }
}

fn later(minutes: i64) -> DateTime<Utc> {
    Utc::now() + Duration::minutes(minutes)
}

#[tokio::test]
async fn a_pull_requests_asks_are_one_task_reviewed_a_minute_after_the_latest() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let first = h.queue.request(&h.github_ask(7, "aaa", false)).await?;
    let row = h.row(first.id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Queued");
    assert_eq!(row.try_get::<String, _>("runType")?, "CodeFix");
    assert_eq!(
        row.try_get::<String, _>("codeFixTaskType")?,
        "GitHubPullRequestProductionReview"
    );
    assert_eq!(row.try_get::<String, _>("title")?, "Speed up the checkout");
    assert!(row.try_get::<Option<i32>, _>("taskNumber")?.is_some());
    let context: Value = row.try_get("taskContext")?;
    assert_eq!(
        context["github"],
        json!({
            "codeRepositoryId": h.repository_id.to_string(),
            "installationId": "42",
            "organizationName": "acme",
            "repositoryName": "shop",
            "commandType": "ProductionReview",
            "instruction": "",
            "pullRequestNumber": 7,
            "isPullRequestFromFork": false,
            "triggeredByLogin": "octocat"
        })
    );
    assert_eq!(context["productionReview"]["requestNumber"], json!(1));
    assert_eq!(context["productionReview"]["headSha"], json!("aaa"));
    assert_eq!(
        context["productionReview"]["trigger"],
        json!("PullRequestChanged")
    );
    assert_eq!(context["productionReview"]["isAuthorTrusted"], json!(true));
    assert_eq!(
        context["productionReview"]["requestedByLogin"],
        json!("octocat")
    );

    // A push a moment later is the same task, asked again.
    let again = h.queue.request(&h.github_ask(7, "bbb", false)).await?;
    assert_eq!(again.id, first.id);
    let review = h.review(first.id).await?;
    assert_eq!(review["requestNumber"], json!(2));
    assert_eq!(review["headSha"], json!("bbb"));
    let count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1"#)
        .bind(h.project_id)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(count, 1);
    // Another pull request of the repository is a task of its own.
    let other = h.queue.request(&h.github_ask(8, "ccc", false)).await?;
    assert_ne!(other.id, first.id);

    // Not due before the wait after the latest ask; due after it, each claimed once, as its turn
    // comes.
    assert!(h.queue.claim_due(Utc::now(), &[]).await?.is_none());
    assert_eq!(h.claim(later(2)).await?.id, first.id);
    assert_eq!(h.status(other.id).await?, "Queued");
    assert_eq!(h.claim(later(2)).await?.id, other.id);
    assert!(h.queue.claim_due(later(2), &[]).await?.is_none());
    let row = h.row(first.id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Running");
    assert_eq!(row.try_get::<i32, _>("attemptCount")?, 1);
    Ok(())
}

#[tokio::test]
async fn a_person_who_asks_is_reviewed_at_once_and_a_newer_ask_queues_it_again() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let mut ask = h.github_ask(9, "aaa", true);
    ask.trigger = ProductionReviewTrigger::OneUptime;
    ask.requested_by_login = None;
    let task = h.queue.request(&ask).await?;
    let run = h.claim(Utc::now()).await?;
    assert_eq!(run.id, task.id);

    // Asked again while it runs: the review it was doing ends queued for the newer ask.
    h.queue.request(&h.github_ask(9, "bbb", false)).await?;
    let update = ProductionReviewContextUpdate {
        comment_id: Some(1234),
        comment_posting: Some(ProductionReviewPosting::Review),
        reviewed_head_sha: Some("aaa".to_string()),
        ..ProductionReviewContextUpdate::default()
    };
    let outcome =
        json!({ "summary": "Nothing in production runs through this pull request's changes." });
    let finished = h
        .queue
        .finish(&run, 1, Some(&outcome), &update, None)
        .await?;
    assert_eq!(finished, FinishOutcome::QueuedAgain);
    let row = h.row(task.id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        row.try_get::<Option<Value>, _>("taskOutcome")?,
        Some(outcome.clone())
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("completedAt")?
        .is_none());
    let review = h.review(task.id).await?;
    assert_eq!(review["commentId"], json!(1234));
    assert_eq!(review["commentPosting"], json!("Review"));
    assert_eq!(review["requestNumber"], json!(2));
    assert_eq!(review["failedAttempts"], json!(0));

    // The newer ask's review completes, keeping the comment for the next.
    let claimed = h.claim(later(2)).await?;
    let finished = h
        .queue
        .finish(
            &claimed,
            2,
            None,
            &ProductionReviewContextUpdate {
                reviewed_head_sha: Some("bbb".to_string()),
                ..ProductionReviewContextUpdate::default()
            },
            Some("The pull request is closed, so it was not reviewed."),
        )
        .await?;
    assert_eq!(finished, FinishOutcome::Completed);
    let row = h.row(task.id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Completed");
    assert_eq!(
        row.try_get::<String, _>("errorMessage")?,
        "The pull request is closed, so it was not reviewed."
    );
    // No outcome given: the last one stays.
    assert_eq!(
        row.try_get::<Option<Value>, _>("taskOutcome")?,
        Some(outcome)
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("completedAt")?
        .is_some());
    assert_eq!(h.review(task.id).await?["commentId"], json!(1234));

    // A review finished twice, or after it was stopped, is gone.
    assert_eq!(
        h.queue
            .finish(
                &claimed,
                2,
                None,
                &ProductionReviewContextUpdate::default(),
                None
            )
            .await?,
        FinishOutcome::Gone
    );

    // Done, and asked again: queued again, with its error cleared.
    h.queue.request(&h.github_ask(9, "ccc", true)).await?;
    let row = h.row(task.id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Queued");
    assert_eq!(row.try_get::<String, _>("errorMessage")?, "");
    assert_eq!(h.review(task.id).await?["requestNumber"], json!(3));
    Ok(())
}

#[tokio::test]
async fn a_failed_review_is_tried_again_a_little_later_then_ends_with_why() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let task = h.queue.request(&h.github_ask(11, "aaa", true)).await?;
    let in_two_minutes = Some(Duration::minutes(2));
    let claimed = h.claim(Utc::now()).await?;
    h.queue
        .fail(&claimed, 1, "GitHub could not be reached.", in_two_minutes)
        .await?;
    assert_eq!(h.status(task.id).await?, "Queued");
    assert_eq!(h.review(task.id).await?["failedAttempts"], json!(1));
    // Due two minutes after the failure, not before.
    assert!(h.queue.claim_due(Utc::now(), &[]).await?.is_none());
    let claimed = h.claim(later(3)).await?;
    h.queue
        .fail(
            &claimed,
            1,
            &"GitHub could not be reached. ".repeat(40),
            in_two_minutes,
        )
        .await?;
    let row = h.row(task.id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Error");
    assert_eq!(
        row.try_get::<String, _>("errorMessage")?.chars().count(),
        500
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("completedAt")?
        .is_some());

    // One that cannot be tried again ends at once.
    let other = h.queue.request(&h.github_ask(12, "aaa", true)).await?;
    let claimed = h.claim(Utc::now()).await?;
    h.queue
        .fail(&claimed, 1, "This review cannot be done.", None)
        .await?;
    assert_eq!(h.status(other.id).await?, "Error");

    // One whose server went away is due again at once, and is the next server's then: the first
    // one says nothing of it any more.
    let third = h.queue.request(&h.github_ask(13, "aaa", true)).await?;
    let left = h.claim(Utc::now()).await?;
    let at_once = Some(Duration::zero());
    h.queue.fail(&left, 1, "It went away.", at_once).await?;
    assert_eq!(h.status(third.id).await?, "Queued");
    let again = h.claim(Utc::now()).await?;
    assert_eq!((again.id, again.attempt_count), (third.id, 2));
    h.queue.fail(&left, 1, "It went away.", at_once).await?;
    let nothing = ProductionReviewContextUpdate::default();
    let finished = h.queue.finish(&left, 1, None, &nothing, None).await?;
    assert_eq!(finished, FinishOutcome::Gone);
    assert_eq!(h.status(third.id).await?, "Running");
    Ok(())
}

#[tokio::test]
async fn a_merge_request_is_named_under_its_own_key_and_keeps_its_page() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let mut ask = h.github_ask(5, "aaa", false);
    ask.host = ReviewedHost::CodeHost {
        provider: CodeRepositoryType::GitLab,
        pull_request_url: Some(
            "https://gitlab.example.com/acme/shop/-/merge_requests/5".to_string(),
        ),
    };
    let task = h.queue.request(&ask).await?;
    let context: Value = h.row(task.id).await?.try_get("taskContext")?;
    assert_eq!(context.get("github"), None);
    assert_eq!(
        context["codeHostPullRequest"],
        json!({
            "codeRepositoryId": h.repository_id.to_string(),
            "provider": "GitLab",
            "pullRequestNumber": 5,
            "isPullRequestFromFork": false,
            "pullRequestUrl": "https://gitlab.example.com/acme/shop/-/merge_requests/5",
            "triggeredByLogin": "octocat"
        })
    );
    // GitHub's pull request 5 is another task; GitLab's merge request 5 is found by its key.
    assert!(h
        .queue
        .find_task(h.project_id, h.repository_id, 5, CodeRepositoryType::GitHub)
        .await?
        .is_none());
    let found = h
        .queue
        .find_task(h.project_id, h.repository_id, 5, CodeRepositoryType::GitLab)
        .await?;
    assert_eq!(found.map(|run| run.id), Some(task.id));

    // An ask that does not say its page keeps the one known.
    ask.host = ReviewedHost::CodeHost {
        provider: CodeRepositoryType::GitLab,
        pull_request_url: None,
    };
    ask.requested_by_login = None;
    h.queue.request(&ask).await?;
    let context: Value = h.row(task.id).await?.try_get("taskContext")?;
    assert_eq!(
        context["codeHostPullRequest"]["pullRequestUrl"],
        json!("https://gitlab.example.com/acme/shop/-/merge_requests/5")
    );
    assert_eq!(context["codeHostPullRequest"].get("triggeredByLogin"), None);
    assert_eq!(context["productionReview"].get("requestedByLogin"), None);
    Ok(())
}

/// A server that has no room for more of a project leaves its reviews in the queue, and they hide
/// no other project's, however many they are.
#[tokio::test]
async fn the_reviews_of_a_project_with_no_room_hide_no_others() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let task = h.queue.request(&h.github_ask(7, "aaa", true)).await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("version", "projectId", "runType", "codeFixTaskType", "status",
             "codeRepositoryId", "taskContext", "createdAt", "updatedAt")
           SELECT 1, "projectId", "runType", "codeFixTaskType", "status", "codeRepositoryId",
                  "taskContext", now() - interval '1 hour', now()
           FROM "AIRun", generate_series(1, 100) WHERE "_id" = $1"#,
    )
    .bind(task.id)
    .execute(&h.pool)
    .await?;
    let other: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Other Co', $1)
           RETURNING "_id""#,
    )
    .bind(format!("other-{}", Uuid::new_v4()))
    .fetch_one(&h.pool)
    .await?;
    let its_review: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" ("version", "projectId", "runType", "codeFixTaskType", "status",
             "codeRepositoryId", "taskContext", "createdAt", "updatedAt")
           SELECT 1, $2, "runType", "codeFixTaskType", "status", "codeRepositoryId",
                  "taskContext", now(), now()
           FROM "AIRun" WHERE "_id" = $1
           RETURNING "_id""#,
    )
    .bind(task.id)
    .bind(other)
    .fetch_one(&h.pool)
    .await?;

    let full = [h.project_id.to_string()];
    let claimed = h.queue.claim_due(Utc::now(), &full).await?;
    assert_eq!(claimed.map(|run| run.id), Some(its_review));
    assert!(h.queue.claim_due(Utc::now(), &full).await?.is_none());
    // Once it has room again, the oldest comes first.
    assert_eq!(h.claim(Utc::now()).await?.project_id, h.project_id);
    Ok(())
}

#[tokio::test]
async fn a_queued_review_that_names_no_pull_request_ends_in_error() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType",
             "status", "codeRepositoryId", "taskContext", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'CodeFix', 'GitHubPullRequestProductionReview', 'Queued', $3,
             '{"productionReview": {"requestNumber": 1}}', now(), now())"#,
    )
    .bind(id)
    .bind(h.project_id)
    .bind(h.repository_id)
    .execute(&h.pool)
    .await?;
    assert!(h.queue.claim_due(later(2), &[]).await?.is_none());
    let row = h.row(id).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Error");
    assert_eq!(
        row.try_get::<String, _>("errorMessage")?,
        NO_PULL_REQUEST_TO_REVIEW_MESSAGE
    );
    Ok(())
}
