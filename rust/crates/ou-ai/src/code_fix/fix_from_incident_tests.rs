use std::sync::Arc;

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn automatic_code_fix_blocker_strings_and_error_helpers_cover_all_variants() {
    for (blocker, expected) in [
        (AutomaticCodeFixBlocker::AiOff, "AiOff"),
        (AutomaticCodeFixBlocker::FixOff, "FixOff"),
        (AutomaticCodeFixBlocker::RulesUnreadable, "RulesUnreadable"),
        (AutomaticCodeFixBlocker::NoMatchingRule, "NoMatchingRule"),
        (AutomaticCodeFixBlocker::PullRequestOff, "PullRequestOff"),
        (AutomaticCodeFixBlocker::NoRepository, "NoRepository"),
        (AutomaticCodeFixBlocker::HeldAtManual, "HeldAtManual"),
        (AutomaticCodeFixBlocker::DailyLimit, "DailyLimit"),
        (AutomaticCodeFixBlocker::ChangedSince, "ChangedSince"),
    ] {
        assert_eq!(blocker.as_str(), expected);
    }

    let db_err = failed(sqlx::Error::RowNotFound);
    assert!(db_err.to_string().contains("decided"));
    assert!(bad("bad input").to_string().contains("bad input"));
}

#[tokio::test]
async fn automatic_blocker_covers_ai_off_fix_off_no_rule_and_no_repository() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'FixIncProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("fi-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Checkout outage', 'checkout-outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let subject = FixSubject {
        kind: SubjectKind::Incident,
        id: inc_id,
    };

    // 1. AI off
    let b1 = automatic_blocker(
        &db,
        &pool,
        project_id,
        subject,
        ProjectSwitches {
            is_ai_on: false,
            is_fixing_on: true,
        },
    )
    .await?;
    assert_eq!(b1, AutomaticCodeFixBlocker::AiOff);

    // 2. Fix off
    let b2 = automatic_blocker(
        &db,
        &pool,
        project_id,
        subject,
        ProjectSwitches {
            is_ai_on: true,
            is_fixing_on: false,
        },
    )
    .await?;
    assert_eq!(b2, AutomaticCodeFixBlocker::FixOff);

    // 3. Enabled but no rule yet -> NoMatchingRule or PullRequestOff
    let b3 = automatic_blocker(
        &db,
        &pool,
        project_id,
        subject,
        ProjectSwitches {
            is_ai_on: true,
            is_fixing_on: true,
        },
    )
    .await?;
    assert!(matches!(
        b3,
        AutomaticCodeFixBlocker::NoMatchingRule
            | AutomaticCodeFixBlocker::PullRequestOff
            | AutomaticCodeFixBlocker::NoRepository
    ));

    // 4. Add an enabled AutoRemediationRule that opens PRs -> hits NoRepository!
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (
               "_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "fixes", "openCodeFixPullRequests"
           ) VALUES ($1, 1, $2, 'Open PR Rule', 'Incident', TRUE, TRUE, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let b4 = automatic_blocker(
        &db,
        &pool,
        project_id,
        subject,
        ProjectSwitches {
            is_ai_on: true,
            is_fixing_on: true,
        },
    )
    .await?;
    assert_eq!(b4, AutomaticCodeFixBlocker::NoRepository);

    Ok(())
}
