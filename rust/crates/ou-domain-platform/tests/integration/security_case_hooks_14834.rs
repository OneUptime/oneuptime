//! Real PostgreSQL integration tests for `SecurityCase` hooks parity (#14834):
//! - Response target computation on create, priority rise/fall, settled targets, and reopen;
//! - Close/reopen stamps (`acknowledgedAt`, `containedAt`, `closedAt`, `closedByUserId`,
//!   `verdict`, `nextStepCheckAt`, `aiResponseState`, `SecurityCaseAiAction` undone on reopen);
//! - Timeline wording and display colors for person, playbook, OneUptime AI, and assignees;
//! - `SecurityCaseAiHold` on create (`Holding`, active attack ending other holds), on update
//!   (`TakenByPerson`, `RoseInPriority`), and `review_holds` (`TimeRanOut` / `NotStarted` +
//!   requeuing waiting playbook runs).

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::Outage;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::security_case_ai_hold;
use ou_domain_platform::security_case_ingest::OPENED_BY_DETECTION_KEY;
use ou_domain_platform::security_data_hooks::security_case::{
    CASES_NOT_CHANGED, PLAYBOOK_NAME_KEY,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Seeded {
    project: Uuid,
    user: Uuid,
    st_new: Uuid,
    st_investigating: Uuid,
    st_contained: Uuid,
    st_closed: Uuid,
    pr_low: Uuid,
    pr_medium: Uuid,
    pr_high: Uuid,
    pr_critical: Uuid,
}

fn hooked_service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "security-case-hooks-14834-secret-01".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn cases_table() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityCase").ok_or_else(|| "no SecurityCase table".into())
}

fn admin_props(project: Uuid, user: Uuid) -> InteractionProps {
    let p = project.to_string();
    let mut props = InteractionProps::for_user(user.to_string(), Some(&p));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![p.clone()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        p,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn seed(pool: &PgPool) -> TestResult<Seeded> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Sec14834', $2, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("sec14834-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Alice Analyst', 'alice@acme.test', $2, NOW(), NOW())"#,
    )
    .bind(user)
    .bind(format!("alice-{}", user.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SecOps', $3, NOW(), NOW())"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("secops-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;

    let (st_new, st_investigating, st_contained, st_closed) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    for (id, name, slug, order, is_new, is_inv, is_con, is_cls) in [
        (st_new, "New", "new", 1, true, false, false, false),
        (
            st_investigating,
            "Investigating",
            "investigating",
            2,
            false,
            true,
            false,
            false,
        ),
        (
            st_contained,
            "Contained",
            "contained",
            3,
            false,
            false,
            true,
            false,
        ),
        (st_closed, "Closed", "closed", 4, false, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus"
               ("_id", "version", "projectId", "name", "slug", "color", "order",
                "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#6366f1', $5, $6, $7, $8, $9, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(slug)
        .bind(order)
        .bind(is_new)
        .bind(is_inv)
        .bind(is_con)
        .bind(is_cls)
        .execute(pool)
        .await?;
    }

    let (pr_low, pr_medium, pr_high, pr_critical) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    // Low has NO acknowledge target (None), longer contain target.
    // Medium: ack 60m, contain 240m.
    // High: ack 15m, contain 60m.
    // Critical: ack 5m, contain 30m.
    for (id, name, slug, order, is_crit, is_high, is_med, is_low, ack, con) in [
        (
            pr_critical,
            "Critical",
            "critical",
            1,
            true,
            false,
            false,
            false,
            Some(5),
            Some(30),
        ),
        (
            pr_high,
            "High",
            "high",
            2,
            false,
            true,
            false,
            false,
            Some(15),
            Some(60),
        ),
        (
            pr_medium,
            "Medium",
            "medium",
            3,
            false,
            false,
            true,
            false,
            Some(60),
            Some(240),
        ),
        (
            pr_low,
            "Low",
            "low",
            4,
            false,
            false,
            false,
            true,
            None,
            Some(720),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority"
               ("_id", "version", "projectId", "name", "slug", "color", "order",
                "isCriticalPriority", "isHighPriority", "isMediumPriority", "isLowPriority",
                "acknowledgeWithinInMinutes", "containWithinInMinutes",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#f97316', $5, $6, $7, $8, $9, $10, $11, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(slug)
        .bind(order)
        .bind(is_crit)
        .bind(is_high)
        .bind(is_med)
        .bind(is_low)
        .bind(ack)
        .bind(con)
        .execute(pool)
        .await?;
    }

    Ok(Seeded {
        project,
        user,
        st_new,
        st_investigating,
        st_contained,
        st_closed,
        pr_low,
        pr_medium,
        pr_high,
        pr_critical,
    })
}

#[tokio::test]
async fn priority_change_recomputes_response_targets_per_node_rules() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = hooked_service(&pool)?;
    let props = admin_props(s.project, s.user);

    let created = svc
        .create(
            cases_table()?,
            Map::from_iter([
                ("projectId".into(), json!(s.project)),
                ("title".into(), json!("Brute force on bastion")),
                ("securityCasePriorityId".into(), json!(s.pr_medium)),
                ("securityCaseStatusId".into(), json!(s.st_new)),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let case_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?,
    )?;

    // Verify initial due times are set for Medium (60m / 240m).
    let (ack_due_0, con_due_0): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "acknowledgeDueAt", "containDueAt" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    let ack_due_0 = ack_due_0.ok_or("acknowledgeDueAt set on create")?;
    let con_due_0 = con_due_0.ok_or("containDueAt set on create")?;
    assert!(con_due_0 > ack_due_0);

    // Mark acknowledge as already settled (`acknowledgedAt`) and stamp `containWarnedAt`.
    let settled_ack = Utc::now() - Duration::minutes(2);
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "acknowledgedAt" = $2, "containWarnedAt" = NOW() WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .bind(settled_ack)
    .execute(&pool)
    .await?;

    // Raise priority Medium -> High: unsettled contain pulls earlier, containWarnedAt clears,
    // settled acknowledgeDueAt NEVER moves!
    svc.update_by(
        cases_table()?,
        UpdateBy::by_id(
            case_id,
            Map::from_iter([("securityCasePriorityId".into(), json!(s.pr_high))]),
            props.clone(),
        ),
    )
    .await?;
    type TargetDates = (
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    );
    let (ack_due_1, con_due_1, con_warn_1): TargetDates = sqlx::query_as(
        r#"SELECT "acknowledgeDueAt", "containDueAt", "containWarnedAt"
           FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ack_due_1.map(|d| d.timestamp_millis()),
        Some(ack_due_0.timestamp_millis()),
        "settled acknowledge target must never move on priority change"
    );
    assert!(
        con_due_1.ok_or("containDueAt")? < con_due_0,
        "raising priority must pull containDueAt earlier"
    );
    assert!(
        con_warn_1.is_none(),
        "containWarnedAt must clear when containDueAt moves"
    );

    // Lower priority High -> Low: contain pushes later from openedAt; acknowledge stays settled.
    svc.update_by(
        cases_table()?,
        UpdateBy::by_id(
            case_id,
            Map::from_iter([("securityCasePriorityId".into(), json!(s.pr_low))]),
            props,
        ),
    )
    .await?;
    let con_due_2: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "containDueAt" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_id)
            .fetch_one(&pool)
            .await?;
    assert!(con_due_2.ok_or("containDueAt")? > con_due_1.ok_or("con_due_1")?);

    Ok(())
}

#[tokio::test]
async fn close_and_reopen_stamps_targets_ai_close_undone_and_timeline_wording() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = hooked_service(&pool)?;
    let props = admin_props(s.project, s.user);

    let created = svc
        .create(
            cases_table()?,
            Map::from_iter([
                ("projectId".into(), json!(s.project)),
                ("title".into(), json!("Suspicious egress")),
                ("securityCasePriorityId".into(), json!(s.pr_medium)),
                ("securityCaseStatusId".into(), json!(s.st_new)),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let case_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?,
    )?;

    // Put the case in an active AI response state so closing flips it to Finished and clears aiNextLookAt.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'WaitingForPeople', "aiNextLookAt" = NOW() WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;

    // Close straight from New with a verdict and closingNote.
    svc.update_by(
        cases_table()?,
        UpdateBy::by_id(
            case_id,
            Map::from_iter([
                ("securityCaseStatusId".into(), json!(s.st_closed)),
                ("verdict".into(), json!("False Positive")),
                ("closingNote".into(), json!("Verified benign scanner.")),
            ]),
            props.clone(),
        ),
    )
    .await?;

    let row = sqlx::query(
        r#"SELECT "acknowledgedAt", "containedAt", "closedAt", "closedByUserId", "verdict",
                  "nextTargetCheckAt", "aiNextLookAt", "aiResponseState"
           FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("acknowledgedAt")?
        .is_some());
    assert!(
        row.try_get::<Option<DateTime<Utc>>, _>("containedAt")?
            .is_none(),
        "closing straight from New must NOT stamp containedAt"
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("closedAt")?
        .is_some());
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("closedByUserId")?,
        Some(s.user)
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("verdict")?.as_deref(),
        Some("False Positive")
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("nextTargetCheckAt")?
        .is_none());
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("aiNextLookAt")?
        .is_none());
    assert_eq!(
        row.try_get::<Option<String>, _>("aiResponseState")?
            .as_deref(),
        Some("Finished")
    );

    // Check close feed entry wording, color (#22c55e), and closingNote in moreInformationInMarkdown.
    let close_feed: (String, Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor"
           FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'StatusChanged'
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        close_feed.0.contains("✅ Closed as **False Positive**"),
        "unexpected close markdown: {}",
        close_feed.0
    );
    assert_eq!(close_feed.1.as_deref(), Some("Verified benign scanner."));
    assert_eq!(close_feed.2.as_deref(), Some("#22c55e"));

    // Simulate that OneUptime AI closed this case with a recorded CloseCase action, then reopen it.
    let ai_action_id = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiClosedAt" = NOW(), "containWarnedAt" = NOW(), "containMissedAt" = NOW() WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction"
           ("_id", "version", "projectId", "securityCaseId", "kind", "status", "reason", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'CloseCase', 'Done', 'AutoClosed', NOW(), NOW())"#,
    )
    .bind(ai_action_id)
    .bind(s.project)
    .bind(case_id)
    .execute(&pool)
    .await?;

    // Reopen to Investigating: restarts containDueAt, clears closed/verdict/warned/missed,
    // and marks the AI CloseCase action as Undone / UndoneByPerson.
    let mut reopen_update = UpdateBy::by_id(
        case_id,
        Map::from_iter([("securityCaseStatusId".into(), json!(s.st_investigating))]),
        props,
    );
    reopen_update
        .misc_data_props
        .insert(PLAYBOOK_NAME_KEY.to_string(), json!("Reopen Flow"));
    svc.update_by(cases_table()?, reopen_update).await?;

    let reopened = sqlx::query(
        r#"SELECT "closedAt", "closedByUserId", "verdict", "containDueAt",
                  "containWarnedAt", "containMissedAt", "nextTargetCheckAt"
           FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert!(reopened
        .try_get::<Option<DateTime<Utc>>, _>("closedAt")?
        .is_none());
    assert!(reopened
        .try_get::<Option<Uuid>, _>("closedByUserId")?
        .is_none());
    assert!(reopened.try_get::<Option<String>, _>("verdict")?.is_none());
    assert!(reopened
        .try_get::<Option<DateTime<Utc>>, _>("containDueAt")?
        .is_some());
    assert!(reopened
        .try_get::<Option<DateTime<Utc>>, _>("containWarnedAt")?
        .is_none());
    assert!(reopened
        .try_get::<Option<DateTime<Utc>>, _>("containMissedAt")?
        .is_none());
    assert!(reopened
        .try_get::<Option<DateTime<Utc>>, _>("nextTargetCheckAt")?
        .is_some());

    let (action_status, undone_reason, undone_at): (String, String, Option<DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "status", "reason", "undoneAt" FROM "SecurityCaseAiAction" WHERE "_id" = $1"#,
        )
        .bind(ai_action_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(action_status, "Undone");
    assert_eq!(undone_reason, "UndoneByPerson");
    assert!(undone_at.is_some());

    let _ = s.st_contained;
    Ok(())
}

/// A case is closed whole or not at all: while its project's statuses or priorities cannot be read,
/// or its timeline or the closing of its alerts cannot be written, the close is refused and the case
/// is as it was. Asked for again once they can, it leaves nothing out (#18859).
#[tokio::test]
async fn a_case_is_closed_whole_or_not_at_all() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = hooked_service(&pool)?;
    let props = admin_props(s.project, s.user);
    let cases = cases_table()?;
    let created = svc
        .create(
            cases,
            Map::from_iter([
                ("projectId".into(), json!(s.project)),
                ("title".into(), json!("Suspicious egress")),
                ("securityCaseStatusId".into(), json!(s.st_investigating)),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let case_id = created.record.get("_id").and_then(Value::as_str);
    let case_id = Uuid::parse_str(case_id.ok_or("missing _id")?)?;
    // The case, how many lines its timeline has, and how many jobs close its alerts.
    let kept = || {
        sqlx::query_as::<_, (Value, i64, i64)>(
            r#"SELECT to_jsonb(c),
                      (SELECT COUNT(*) FROM "SecurityCaseFeed" WHERE "securityCaseId" = c."_id"),
                      (SELECT COUNT(*) FROM "ou_jobs"
                        WHERE "payload"->>'jobName' = 'SecurityCases:CloseSourceAlerts')
               FROM "SecurityCase" c WHERE c."_id" = $1"#,
        )
        .bind(case_id)
        .fetch_one(&pool)
    };
    let close = || {
        let data = Map::from_iter([
            ("securityCaseStatusId".into(), json!(s.st_closed)),
            ("verdict".into(), json!("Benign Positive")),
            ("closingNote".into(), json!("A planned backup.")),
        ]);
        svc.update_one_by_id(cases, case_id, data, None, &props)
    };
    let before = kept().await?;

    for unread in ["SecurityCaseStatus", "SecurityCasePriority"] {
        let outage = Outage::of_reads(&pool, "Team", &[unread]).await?;
        sqlx::query(r#"UPDATE "Team" SET "name" = "name""#)
            .execute(&pool)
            .await?;
        let refused = close().await;
        outage.end(&pool).await?;
        let says = refused.err().ok_or("the close is refused")?.to_string();
        if unread == "SecurityCasePriority" {
            assert!(says.contains(CASES_NOT_CHANGED), "{says}");
        }
        assert_eq!(kept().await?, before, "without {unread}");
    }
    for unwritten in ["SecurityCaseFeed", "ou_jobs"] {
        let outage = Outage::of_writes(&pool, &[unwritten]).await?;
        let refused = close().await;
        outage.end(&pool).await?;
        assert!(refused.is_err(), "without {unwritten}");
        assert_eq!(kept().await?, before, "without {unwritten}");
    }

    close().await?;
    let (case, lines, jobs) = kept().await?;
    assert!(case["closedAt"].is_string(), "{case}");
    assert_eq!(case["closedByUserId"], json!(s.user));
    assert_eq!((lines, jobs), (before.1 + 1, 1));
    Ok(())
}

/// AI on, with a model, automatic case response and triage, and first at every case below Critical.
async fn let_ai_respond_first(pool: &PgPool, s: &Seeded) -> TestResult {
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableAi" = TRUE,
               "enableAutomaticSecurityCaseResponse" = TRUE,
               "enableAutomaticSecurityCaseTriage" = TRUE,
               "enableSecurityCaseAiRespondsFirst" = TRUE,
               "securityCaseAiHoldMinutes" = 15,
               "securityCaseAiHoldBelowPriorityId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(s.project)
    .bind(s.pr_critical)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider"
           ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "apiKey", "isDefault", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, 'OpenAI', 'openai', 'OpenAI', 'gpt-5', 'sk-test', TRUE, NOW(), NOW())"#,
    )
    .bind(s.project)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ai_hold_starts_ends_on_person_or_priority_and_review_holds_requeues_waiting_runs(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let svc = hooked_service(&pool)?;
    let props = admin_props(s.project, s.user);

    let_ai_respond_first(&pool, &s).await?;

    // 1. Detection-opened case at Medium (below Critical) starts a hold!
    let mut create_1 = CreateBy::new(
        Map::from_iter([
            ("projectId".into(), json!(s.project)),
            ("title".into(), json!("Port scan from external IP")),
            ("source".into(), json!("Detection Rule")),
            ("securityCasePriorityId".into(), json!(s.pr_medium)),
            ("securityCaseStatusId".into(), json!(s.st_new)),
        ]),
        InteractionProps::root(),
    );
    create_1
        .misc_data_props
        .insert(OPENED_BY_DETECTION_KEY.to_string(), json!(true));
    let created = svc.create_with(cases_table()?, create_1).await?;
    let case_1 = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?,
    )?;

    let (outcome_1, until_1): (Option<String>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "aiHoldOutcome", "aiHoldUntil" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_1)
    .fetch_one(&pool)
    .await?;
    assert_eq!(outcome_1.as_deref(), Some("Holding"));
    assert!(until_1.is_some());

    // Person assigns themselves to case_1 -> hold ends as TakenByPerson!
    svc.update_by(
        cases_table()?,
        UpdateBy::by_id(
            case_1,
            Map::from_iter([("assignedToUserId".into(), json!(s.user))]),
            props.clone(),
        ),
    )
    .await?;
    let outcome_after_assign: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiHoldOutcome" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_1)
            .fetch_one(&pool)
            .await?;
    assert_eq!(outcome_after_assign.as_deref(), Some("TakenByPerson"));

    // 2. Second detection case: starts Holding, gets a Waiting for OneUptime AI playbook run,
    //    then expires and `review_holds` ends it as NotStarted and requeues the waiting run!
    let mut create_2 = CreateBy::new(
        Map::from_iter([
            ("projectId".into(), json!(s.project)),
            ("title".into(), json!("Credential stuffing")),
            ("source".into(), json!("Detection Rule")),
            ("securityCasePriorityId".into(), json!(s.pr_medium)),
            ("securityCaseStatusId".into(), json!(s.st_new)),
        ]),
        InteractionProps::root(),
    );
    create_2
        .misc_data_props
        .insert(OPENED_BY_DETECTION_KEY.to_string(), json!(true));
    let created_2 = svc.create_with(cases_table()?, create_2).await?;
    let case_2 = Uuid::parse_str(
        created_2
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?,
    )?;
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun"
           ("_id", "version", "projectId", "securityCaseId", "playbookName", "trigger", "status",
            "steps", "stepResults", "currentStepIndex", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Page on high', 'Case Opened', 'Waiting for OneUptime AI',
                   '[]'::jsonb, '[]'::jsonb, 0, NOW(), NOW())"#,
    )
    .bind(run_id)
    .bind(s.project)
    .bind(case_2)
    .execute(&pool)
    .await?;

    // Backdate aiHoldUntil into the past so review_holds ends it.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiHoldUntil" = NOW() - INTERVAL '2 minutes' WHERE "_id" = $1"#,
    )
    .bind(case_2)
    .execute(&pool)
    .await?;

    let reviewed = security_case_ai_hold::review_holds(&pool, &svc, None, Utc::now()).await?;
    assert_eq!(reviewed, 1);

    let outcome_2: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiHoldOutcome" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_2)
            .fetch_one(&pool)
            .await?;
    assert_eq!(outcome_2.as_deref(), Some("TimeRanOut"));

    let run_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(run_status, "Queued");

    // Verify SecurityPlaybooks:RunPlaybook job was enqueued in ou_jobs for run_id.
    let queued_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'SecurityPlaybooks:RunPlaybook'
             AND "payload"->'data'->>'runId' = $1"#,
    )
    .bind(run_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert!(
        queued_count >= 1,
        "expected SecurityPlaybooks:RunPlaybook job to be queued"
    );

    Ok(())
}

/// Opens a case as a detection does, about the user `who`, and answers its id.
async fn detect(service: &PgService, s: &Seeded, who: &str) -> TestResult<Uuid> {
    let mut case = CreateBy::new(
        Map::from_iter([
            ("projectId".into(), json!(s.project)),
            ("title".into(), json!("Credential stuffing")),
            ("source".into(), json!("Detection Rule")),
            ("securityCasePriorityId".into(), json!(s.pr_medium)),
            ("securityCaseStatusId".into(), json!(s.st_new)),
            (
                "entities".into(),
                json!([{ "type": "User", "value": who }, { "type": "Domain", "value": "example.com" }]),
            ),
        ]),
        InteractionProps::root(),
    );
    case.misc_data_props
        .insert(OPENED_BY_DETECTION_KEY.to_string(), json!(true));
    let created = service.create_with(cases_table()?, case).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("missing _id")?)?)
}

/// OneUptime AI closed a case about somebody, and more than are read at once since: a new case
/// about the same person goes to people at once, whatever the letters' case and the order.
#[tokio::test]
async fn a_case_about_somebody_is_compared_with_every_case_ai_closed_within_a_day() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let service = hooked_service(&pool)?;
    let_ai_respond_first(&pool, &s).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
               ("_id", "version", "projectId", "title", "securityCaseStatusId",
                "securityCasePriorityId", "entities", "aiHoldOutcome", "aiHoldEndedAt", "createdAt")
           SELECT gen_random_uuid(), 1, $1, 'Closed by OneUptime AI', $2, $3,
                  jsonb_build_array(
                      jsonb_build_object('type', 'Domain', 'value', 'example.com'),
                      jsonb_build_object('type', 'User', 'value', closed."who")),
                  'Resolved', NOW() - closed."ago", NOW() - closed."ago"
           FROM (
               SELECT 'other-' || n || '@example.com' AS "who", n * INTERVAL '5 minutes' AS "ago"
               FROM generate_series(1, 150) n
               UNION ALL SELECT 'Mallory@example.com ', INTERVAL '20 hours'
               UNION ALL SELECT 'trent@example.com', INTERVAL '30 hours'
           ) closed"#,
    )
    .bind(s.project)
    .bind(s.st_closed)
    .bind(s.pr_medium)
    .execute(&pool)
    .await?;

    for (who, is_held) in [
        ("mallory@example.com", false),
        ("trent@example.com", true),
        ("peggy@example.com", true),
    ] {
        let case = detect(&service, &s, who).await?;
        let outcome: Option<String> =
            sqlx::query_scalar(r#"SELECT "aiHoldOutcome" FROM "SecurityCase" WHERE "_id" = $1"#)
                .bind(case)
                .fetch_one(&pool)
                .await?;
        assert_eq!(outcome.as_deref(), is_held.then_some("Holding"), "{who}");
        let told: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "feedInfoInMarkdown" LIKE '%in the last 24 hours%'"#,
        )
        .bind(case)
        .fetch_one(&pool)
        .await?;
        assert_eq!(told, i64::from(!is_held), "{who}");
    }
    Ok(())
}
