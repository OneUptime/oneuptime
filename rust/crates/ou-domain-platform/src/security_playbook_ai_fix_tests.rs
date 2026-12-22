use super::*;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn make_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

#[test]
fn read_tags_map_handles_strings_numbers_bools_and_ignored_types() {
    let val = json!({
        " str ": "  value  ",
        "num": 42,
        "flag": true,
        "empty": "   ",
        "null": null,
        "arr": [1, 2],
        "": "ignored"
    });
    let tags = read_tags_map(Some(&val));
    assert_eq!(tags.get("str").map(String::as_str), Some("value"));
    assert_eq!(tags.get("num").map(String::as_str), Some("42"));
    assert_eq!(tags.get("flag").map(String::as_str), Some("true"));
    assert!(!tags.contains_key("empty"));
    assert!(!tags.contains_key("null"));
    assert!(!tags.contains_key("arr"));
    assert!(read_tags_map(None).is_empty());
    assert!(read_tags_map(Some(&json!("not-obj"))).is_empty());
}

#[tokio::test]
async fn data_security_case_covers_missing_group_console_no_repo_ai_off_and_unready_paths(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = make_service(&pool);
    let env = EnvSource::from_pairs(Vec::<(&str, &str)>::new());

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "enableAi", "createdAt", "updatedAt")
           VALUES ($1, 'Playbook Fix Edges', $2, 1, TRUE, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("pbf-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let status_id = Uuid::new_v4();
    let prio_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("st-{}", status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', $3, '#ea580c', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(prio_id)
    .bind(project_id)
    .bind(format!("pr-{}", prio_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'DS Edges Case', $3, $4, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(prio_id)
    .execute(&pool)
    .await?;

    // Seed stores:
    //  - console_store (in group -> waiting "made in the console")
    //  - iac_group_store (in group -> declared as code)
    //  - archived_store (standalone -> "the store is gone from its source")
    //  - iac_standalone_store (standalone -> declared as code)
    //  - leak_store (standalone telemetry leak)
    let console_store = Uuid::new_v4();
    let iac_group_store = Uuid::new_v4();
    let archived_store = Uuid::new_v4();
    let iac_standalone_store = Uuid::new_v4();
    let leak_store = Uuid::new_v4();
    let deleted_leak_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "cloudTags", "isArchived", "deletedAt", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $7, 'Console Grouped Store', 's3://c-grp', 'AWS S3 Bucket', 'AWS', '{}'::jsonb, FALSE, NULL, NOW(), NOW()),
           ($2, 1, $7, 'IaC Grouped Store', 's3://iac-grp', 'AWS S3 Bucket', 'AWS', '{"terraform":"true"}'::jsonb, FALSE, NULL, NOW(), NOW()),
           ($3, 1, $7, 'Gone Store', 's3://gone', 'AWS S3 Bucket', 'AWS', '{"terraform":"true"}'::jsonb, TRUE, NULL, NOW(), NOW()),
           ($4, 1, $7, 'IaC Standalone Store', 's3://iac-solo', 'AWS S3 Bucket', 'AWS', '{"terraform":"true"}'::jsonb, FALSE, NULL, NOW(), NOW()),
           ($5, 1, $7, 'Leak Service Store', 'otel:leak-svc', 'Telemetry', 'OneUptime', '{}'::jsonb, FALSE, NULL, NOW(), NOW()),
           ($6, 1, $7, 'Deleted Leak Store', 'otel:deleted-svc', 'Telemetry', 'OneUptime', '{}'::jsonb, FALSE, NOW(), NOW(), NOW())"#,
    )
    .bind(console_store)
    .bind(iac_group_store)
    .bind(archived_store)
    .bind(iac_standalone_store)
    .bind(leak_store)
    .bind(deleted_leak_store)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed 2 Issue Groups:
    //  - deleted_grp (soft-deleted -> hits group_row == None "This group of issues could not be found")
    //  - live_grp (holds BOTH console_store & iac_group_store -> hits waiting + no-repo/ai-off/unready!)
    let deleted_grp = Uuid::new_v4();
    let live_grp = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup"
           ("_id", "version", "projectId", "groupKey", "checkId", "cause", "name", "facts", "issueCount", "openIssueCount", "deletedAt", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $3, 'grp-deleted', 'public-access-not-blocked', 'Tags', 'Deleted Group', '{}'::jsonb, 1, 1, NOW(), NOW(), NOW()),
           ($2, 1, $3, 'grp-live', 'public-access-not-blocked', 'Tags', 'Live Group', '{"checkId":"public-access-not-blocked","cause":"Tags","tagKey":"env","tagValue":"prod"}'::jsonb, 2, 2, NULL, NOW(), NOW())"#,
    )
    .bind(deleted_grp)
    .bind(live_grp)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed DataSecurityIssues covering every branch:
    //  1) deleted group issue
    //  2) live group console store issue
    //  3) live group IaC store issue
    //  4) standalone telemetry leak with NO dataStoreId (missing store branch!)
    //  5) standalone telemetry leak with leak_store
    //  6) standalone archived store issue
    //  7) standalone IaC store issue
    for (store_opt, grp_opt, check_id, key, title) in [
        (
            Some(iac_group_store),
            Some(deleted_grp),
            "public-access-not-blocked",
            "k-delgrp",
            "Del grp",
        ),
        (
            Some(console_store),
            Some(live_grp),
            "public-access-not-blocked",
            "k-cgrp",
            "Console grp",
        ),
        (
            Some(iac_group_store),
            Some(live_grp),
            "public-access-not-blocked",
            "k-iacgrp",
            "IaC grp",
        ),
        (
            Some(deleted_leak_store),
            None,
            "sensitive-data-in-telemetry",
            "k-leak-nostore",
            "Leak without store",
        ),
        (
            Some(leak_store),
            None,
            "sensitive-data-in-telemetry",
            "k-leak-store",
            "Leak with store",
        ),
        (
            Some(archived_store),
            None,
            "public-access-not-blocked",
            "k-archived",
            "Archived store",
        ),
        (
            Some(iac_standalone_store),
            None,
            "public-access-not-blocked",
            "k-iac-solo",
            "Standalone IaC",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "securityCaseId", "dataSecurityIssueGroupId", "checkId", "issueKey", "title", "severity", "status", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'High', 'Open', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(store_opt)
        .bind(case_id)
        .bind(grp_opt)
        .bind(check_id)
        .bind(key)
        .bind(title)
        .execute(&pool)
        .await?;
    }

    // Pass 1: NO CodeRepository connected -> hits missing-group, console-made waiting,
    // no-repo for group, missing-store for telemetry leak, no-repo for telemetry leak,
    // archived-store, and no-repo for standalone IaC store!
    let pass1 = fix_data_security_case(
        &pool,
        &service,
        &env,
        project_id,
        case_id,
        DATA_SECURITY_SOURCE,
    )
    .await?
    .ok_or("expected pass1 outcome")?;
    assert!(!pass1.is_succeeded);
    let details1 = pass1.details.as_ref().map(|d| d.as_str()).unwrap_or("");
    assert!(details1.contains("could not be found"));
    assert!(details1.contains("made in the console"));
    assert!(details1.contains("could not find the code"));
    assert!(details1.contains("writes no sensitive data"));
    assert!(details1.contains("could not tell which repository"));
    assert!(details1.contains("gone from its source"));
    assert!(details1.contains("no repository OneUptime AI can work in"));

    // Pass 2: Connect ONE CodeRepository WITHOUT any Runner / LLM provider -> hits readiness failure
    // across ALL THREE fixers (grouped, standalone telemetry leak, standalone IaC store)!
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl", "gitHubAppInstallationId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'single-repo', $3, 'GitHub', 'acme', 'single-repo', 'https://github.com/acme/single-repo', 'inst-123', NOW(), NOW())"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{}", repo_id.simple()))
    .execute(&pool)
    .await?;

    let pass2 = fix_data_security_case(
        &pool,
        &service,
        &env,
        project_id,
        case_id,
        DATA_SECURITY_SOURCE,
    )
    .await?
    .ok_or("expected pass2 outcome")?;
    assert!(!pass2.is_succeeded);
    let details2 = pass2.details.as_ref().map(|d| d.as_str()).unwrap_or("");
    assert!(details2.contains("missing "));

    // Pass 3: Turn Project.enableAi = FALSE with repo still connected -> hits `!ctx.ai_enabled`
    // across ALL THREE fixers (grouped, standalone telemetry leak, standalone IaC store)!
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let pass3 = fix_data_security_case(
        &pool,
        &service,
        &env,
        project_id,
        case_id,
        DATA_SECURITY_SOURCE,
    )
    .await?
    .ok_or("expected pass3 outcome")?;
    assert!(!pass3.is_succeeded);
    let details3 = pass3.details.as_ref().map(|d| d.as_str()).unwrap_or("");
    assert!(details3.contains("turned off for this project"));

    Ok(())
}
