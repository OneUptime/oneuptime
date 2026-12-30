//! Live PostgreSQL tests covering `code_task/reads.rs`.

use chrono::{Duration, Utc};
use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn non_root_reader(project_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[tokio::test]
async fn covers_all_code_task_reads_queries_on_live_postgres() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Alice', $3, $5), ($2, 1, NULL, $4, $6)"#,
    )
    .bind(user1)
    .bind(user2)
    .bind(format!("alice-{user1}@example.com"))
    .bind(format!("bob-{user2}@example.com"))
    .bind(format!("alice-{user1}"))
    .bind(format!("bob-{user2}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $2, 'app', $3, 'GitHub', 'acme', 'app', 'main')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("app-{repo_id}"))
    .execute(&pool)
    .await?;

    let base = Utc::now() - Duration::hours(3);
    let task_id = Uuid::new_v4();
    let reply1_id = Uuid::new_v4();
    let reply2_id = Uuid::new_v4();
    let reply3_id = Uuid::new_v4();
    let no_repo_task_id = Uuid::new_v4();
    let review_task_id = Uuid::new_v4();

    // Task 1: root turn + 3 replies + 2 PRs (1 merged older, 1 open newer) + events.
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeFixTaskType", "taskNumber", "title", "userId",
               "taskOutcome", "createdAt", "completedAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, 'CodeRequest', 12, 'Fix checkout 50%', $4,
               $5, $6, $7)"#,
    )
    .bind(task_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(user1)
    .bind(json!({
        "summary": "Initial fix",
        "filesChanged": [{"path": "src/a.rs", "additions": 10, "deletions": 2}]
    }))
    .bind(base)
    .bind(base + Duration::minutes(5))
    .execute(&pool)
    .await?;

    for (rid, offset, status, needs_input, summary) in [
        (reply1_id, 10, "Completed", false, "First reply"),
        (reply2_id, 20, "Completed", false, "Second reply"),
        (reply3_id, 30, "Completed", true, "Third reply"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "codeRepositoryId", "codeTaskId", "codeFixTaskType", "needsUserInput",
                   "taskOutcome", "createdAt", "completedAt")
               VALUES ($1, 1, $2, 'CodeFix', $3, $4, $5, 'CodeRequest', $6, $7, $8, $9)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(status)
        .bind(repo_id)
        .bind(task_id)
        .bind(needs_input)
        .bind(json!({
            "summary": summary,
            "filesChanged": [{"path": "src/b.rs", "additions": 4, "deletions": 1}]
        }))
        .bind(base + Duration::minutes(offset))
        .bind(base + Duration::minutes(offset + 2))
        .execute(&pool)
        .await?;
    }

    // Task without repository (inProgress) + production review task (linked to repo).
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeFixTaskType", "title", "createdAt")
           VALUES ($1, 1, $3, 'CodeFix', 'Running', NULL, 'CodeRequest', 'Unassigned task', $5),
                  ($2, 1, $3, 'CodeFix', 'Completed', $4, 'GitHubPullRequestProductionReview', 'PR review', $6)"#,
    )
    .bind(no_repo_task_id)
    .bind(review_task_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(base + Duration::minutes(40))
    .bind(base + Duration::minutes(50))
    .execute(&pool)
    .await?;

    // PRs on task 1.
    let open_pr_id = Uuid::new_v4();
    let merged_pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "aiRunId", "title", "pullRequestUrl", "pullRequestNumber", "pullRequestState", "createdAt")
           VALUES ($1, 1, $3, $4, $5, 'Old merged PR', 'https://github.com/a/b/pull/1', 1, 'merged', $7),
                  ($2, 1, $3, $4, $6, 'New open PR', 'https://github.com/a/b/pull/2', 2, 'open', $8)"#,
    )
    .bind(merged_pr_id)
    .bind(open_pr_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(task_id)
    .bind(reply2_id)
    .bind(base + Duration::minutes(6))
    .bind(base + Duration::minutes(25))
    .execute(&pool)
    .await?;

    // Events on reply1.
    for seq in [1_i64, 2, 3] {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" ("_id", "version", "projectId", "aiRunId", "sequence",
                   "eventType", "toolName", "resultSummary", "createdAt")
               VALUES ($1, 1, $2, $3, $4, 'ProgressLog', 'read_file', $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(reply1_id)
        .bind(seq)
        .bind(json!({ "message": format!("step {seq}") }))
        .bind(base + Duration::minutes(10 + seq))
        .execute(&pool)
        .await?;
    }

    let runs = Runs {
        pool: &pool,
        project_id,
    };
    let root = InteractionProps::root();
    let reader = non_root_reader(project_id);

    // Empty-slice short circuits.
    assert!(runs.tasks_in_order(&[], None, false).await?.is_empty());
    assert!(runs.pull_requests(&[]).await?.is_empty());
    assert!(runs.replies_read(&[]).await?.is_empty());
    assert!(runs.outcomes_read(&[]).await?.is_empty());
    assert!(runs.shown_pull_requests(&[]).await?.is_empty());
    assert!(runs.events(&[]).await?.is_empty());
    assert!(runs.repository_stats(&[], &root).await?.is_empty());
    assert!(runs.last_activity(&[], &root).await?.is_empty());
    assert!(runs.outcomes_of(&[]).await?.is_empty());
    assert!(runs.people(&[]).await?.is_empty());

    // find_task (by task_id and by reply_id) + readable_ids.
    let task = runs
        .find_task(reply2_id, Some(&reader), true)
        .await?
        .ok_or("task missing")?;
    assert_eq!(task.id, task_id);
    assert!(runs.readable_ids(&[task_id, reply1_id], &root).await?.len() == 2);
    assert!(runs
        .readable_ids(&[task_id], &reader)
        .await?
        .contains(&task_id));

    // turns_created_before, run_ids, turns_left_out, find_reply, replies_before.
    let (before_r3, left_out) = runs
        .turns_created_before(&task, Some(base + Duration::minutes(25)), true)
        .await?;
    assert_eq!(left_out, 0);
    assert_eq!(before_r3.len(), 3); // task + reply1 + reply2
    assert_eq!(runs.run_ids(task_id).await?.len(), 4);

    assert!(runs.turns_left_out(task_id, &[]).await?.is_empty());
    let (r3, r3_num) = runs
        .find_reply(task_id, reply3_id)
        .await?
        .ok_or("reply3 missing")?;
    assert_eq!(r3_num, 4);
    assert!(runs.find_reply(task_id, task_id).await?.is_none());
    assert!(runs.find_reply(task_id, Uuid::new_v4()).await?.is_none());

    let omitted_before_r3 = runs.turns_left_out(task_id, &[r3]).await?;
    assert_eq!(omitted_before_r3.len(), 2);
    assert_eq!(omitted_before_r3[0].id, reply1_id);
    assert_eq!(omitted_before_r3[1].id, reply2_id);

    assert!(runs.replies_before(task_id, task_id, 5).await?.is_none());
    assert!(runs
        .replies_before(task_id, Uuid::new_v4(), 5)
        .await?
        .is_none());
    let (prev, first_num) = runs
        .replies_before(task_id, reply3_id, 1)
        .await?
        .ok_or("prev missing")?;
    assert_eq!(prev.len(), 1);
    assert_eq!(prev[0].id, reply2_id);
    assert_eq!(first_num, 3);

    // pull_requests, replies_read, outcomes_read, shown_pull_requests.
    let prs = runs.pull_requests(&[task_id, reply2_id]).await?;
    assert_eq!(prs.len(), 2);
    assert!(prs[0].is_open());
    assert!(!prs[1].is_open());

    let replies = runs.replies_read(&[task_id]).await?;
    assert_eq!(replies[&task_id].count, 3);
    assert_eq!(
        replies[&task_id].newest.as_ref().map(|t| t.id),
        Some(reply3_id)
    );

    let outcomes = runs.outcomes_read(&[task_id]).await?;
    assert_eq!(
        outcomes[&task_id].last_reply.as_deref(),
        Some("Third reply")
    );
    assert_eq!(
        outcomes[&task_id].changes.as_ref().map(|c| c.files),
        Some(2)
    );

    let shown = runs.shown_pull_requests(&[task_id]).await?;
    assert_eq!(shown[&task_id].id, open_pr_id);

    // events & events_from: the model calls of a long turn, which only its Log shows, leave its
    // steps in view.
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" ("_id", "version", "projectId", "aiRunId", "sequence",
               "eventType", "createdAt")
           SELECT gen_random_uuid(), 1, $1, $2, "number", 'LlmCallCompleted', $3
           FROM generate_series(4, 3 + $4::int) AS "number""#,
    )
    .bind(project_id)
    .bind(reply1_id)
    .bind(base + Duration::minutes(14))
    .bind(i32::try_from(MAX_STEPS_PER_TURN)?)
    .execute(&pool)
    .await?;
    let by_run = runs.events(&[reply1_id]).await?;
    assert_eq!(by_run[&reply1_id].len(), 3);
    let tail_events = runs.events_from(reply1_id, 2, 10).await?;
    assert_eq!(tail_events.len(), 2);
    assert_eq!(tail_events[0].sequence, 2);

    // repository_stats, last_activity, count_tasks_without_repository, outcomes_of, is_readable_run, people.
    let stats = runs.repository_stats(&[repo_id], &reader).await?;
    assert_eq!(stats[&repo_id].task_count, 1);
    assert_eq!(stats[&repo_id].waiting_for_you, 1);
    assert_eq!(stats[&repo_id].open_pull_requests, 1);
    assert!(stats[&repo_id].last_activity_at.is_some());

    let last = runs.last_activity(&[repo_id], &reader).await?;
    assert!(last.contains_key(&repo_id));
    assert_eq!(runs.count_tasks_without_repository(&reader).await?, 1);

    let out_map = runs.outcomes_of(&[task_id]).await?;
    assert!(out_map.contains_key(&task_id));
    assert!(runs.is_readable_run(task_id, &reader).await?);
    assert!(!runs.is_readable_run(Uuid::new_v4(), &reader).await?);

    let ppl = runs.people(&[user1, user2, user1]).await?;
    assert_eq!(ppl[&user1], "Alice");
    assert!(ppl[&user2].starts_with("bob-"));

    // list_counts, list_page, list_unfiltered: normal scope, search "#12", search "50%", production reviews, empty repos.
    let scope_all = ListScope {
        reader: &reader,
        repository_ids: vec![repo_id],
        include_without_repository: true,
        is_production_reviews: false,
        search: String::new(),
    };
    let counts = runs.list_counts(&scope_all).await?;
    assert_eq!(counts["all"], 2);
    assert_eq!(counts["waitingForYou"], 1);
    assert_eq!(counts["inProgress"], 1);
    assert_eq!(runs.list_page(&scope_all, "all", 10, 0).await?.len(), 2);
    assert_eq!(
        runs.list_page(&scope_all, "waitingForYou", 10, 0).await?,
        vec![task_id]
    );
    let (unfiltered, total) = runs.list_unfiltered(&scope_all, 10, 0).await?;
    assert_eq!(total, 2);
    assert_eq!(unfiltered.len(), 2);

    let scope_num = ListScope {
        reader: &reader,
        repository_ids: vec![repo_id],
        include_without_repository: false,
        is_production_reviews: false,
        search: "#12".to_string(),
    };
    assert_eq!(
        runs.list_page(&scope_num, "all", 10, 0).await?,
        vec![task_id]
    );

    let scope_text = ListScope {
        reader: &reader,
        repository_ids: vec![repo_id],
        include_without_repository: false,
        is_production_reviews: false,
        search: "50%".to_string(),
    };
    assert_eq!(
        runs.list_page(&scope_text, "all", 10, 0).await?,
        vec![task_id]
    );

    let scope_reviews = ListScope {
        reader: &reader,
        repository_ids: vec![repo_id],
        include_without_repository: false,
        is_production_reviews: true,
        search: String::new(),
    };
    let (rev_rows, rev_total) = runs.list_unfiltered(&scope_reviews, 10, 0).await?;
    assert_eq!(rev_total, 1);
    assert_eq!(rev_rows[0].id, review_task_id);
    assert_eq!(
        runs.list_page(&scope_reviews, "done", 10, 0).await?,
        vec![review_task_id]
    );

    let scope_empty = ListScope {
        reader: &root,
        repository_ids: Vec::new(),
        include_without_repository: false,
        is_production_reviews: false,
        search: String::new(),
    };
    assert_eq!(runs.list_counts(&scope_empty).await?["all"], 0);
    assert_eq!(runs.list_unfiltered(&scope_empty, 10, 0).await?.1, 0);

    Ok(())
}
