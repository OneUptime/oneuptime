//! `DetectionRuleException` through `PgService` and its hooks on the test PostgreSQL, as the
//! Dashboard's form creates and edits one: a rule required, each kind checked in Node's words,
//! the saved row tidied with the other kinds' fields cleared, and a rule held to 100 exceptions.
//! Node's `DetectionRuleExceptionService` is the reference.

use chrono::{Duration, Utc};
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::detection_rule_exceptions::load_exceptions_for_project;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

fn exceptions() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("DetectionRuleException")
        .ok_or_else(|| "no DetectionRuleException table".into())
}

async fn seed_rule(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project = Uuid::new_v4();
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Exceptions', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("exceptions-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Failed sign-in', 'title: x', true, 'System', NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(project)
    .execute(pool)
    .await?;
    Ok((project, rule))
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

#[tokio::test]
async fn an_exception_is_checked_tidied_and_held_to_a_hundred_a_rule() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, rule) = seed_rule(&pool).await?;
    let service = service(&pool)?;
    let root = InteractionProps::root();
    let table = exceptions()?;

    // No rule, no kind, a value of only *, a past expiry: refused in Node's words.
    let no_rule = service
        .create(
            table,
            record(json!({ "projectId": project.to_string(), "kind": "Entity", "entityType": "User", "value": "svc", "reason": "x" })),
            &root,
            Vec::new(),
        )
        .await;
    assert_eq!(refusal(no_rule), "Choose the detection rule that skips it.");
    let base = json!({ "projectId": project.to_string(), "detectionRuleId": rule.to_string(), "reason": "Our own scanner" });
    let with = |extra: Value| {
        let mut data = record(base.clone());
        data.extend(record(extra));
        data
    };
    for (extra, expected) in [
        (json!({}), "Choose what the rule skips: an entity, a value or a time window."),
        (
            json!({ "kind": "Entity", "entityType": "User", "value": "**" }),
            "A value of only * would skip everything. To stop the rule, turn it off.",
        ),
        (
            json!({ "kind": "Value", "fieldName": "http user agent", "value": "curl" }),
            "A field name has no spaces: principalUser, processName or an attribute key such as http.user_agent.",
        ),
        (
            json!({ "kind": "Entity", "entityType": "User", "value": "svc", "expiresAt": (Utc::now() - Duration::hours(1)).to_rfc3339() }),
            "An exception expires in the future. To stop one now, delete it.",
        ),
    ] {
        let refused = service.create(table, with(extra), &root, Vec::new()).await;
        assert_eq!(refusal(refused), expected);
    }

    // A valid one is saved tidied, the other kinds' fields cleared.
    let saved = service
        .create(
            table,
            with(json!({
                "kind": "Entity",
                "entityType": "User",
                "value": "  svc-** ",
                "fieldName": "processName",
                "startsAt": Utc::now().to_rfc3339(),
                "reason": "  Our own scanner  ",
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let id = saved
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("no id")?;
    let row = sqlx::query(
        r#"SELECT "value", "fieldName", "startsAt", "reason" FROM "DetectionRuleException" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("value")?.as_deref(),
        Some("svc-*")
    );
    assert!(row.try_get::<Option<String>, _>("fieldName")?.is_none());
    assert!(row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("startsAt")?
        .is_none());
    assert_eq!(
        row.try_get::<Option<String>, _>("reason")?.as_deref(),
        Some("Our own scanner")
    );

    // An edit that makes it a time window clears its entity and value; one whose window ends
    // before it starts is refused.
    let starts = Utc::now() + Duration::hours(1);
    service
        .update_one_by_id(
            table,
            id,
            record(json!({
                "kind": "Time Window",
                "startsAt": starts.to_rfc3339(),
                "endsAt": (starts + Duration::hours(2)).to_rfc3339(),
            })),
            None,
            &root,
        )
        .await?;
    let row = sqlx::query(
        r#"SELECT "kind", "entityType", "value" FROM "DetectionRuleException" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("kind")?.as_deref(),
        Some("Time Window")
    );
    assert!(row.try_get::<Option<String>, _>("entityType")?.is_none());
    assert!(row.try_get::<Option<String>, _>("value")?.is_none());
    let backwards = service
        .update_one_by_id(
            table,
            id,
            record(json!({ "endsAt": (starts - Duration::hours(1)).to_rfc3339() })),
            None,
            &root,
        )
        .await;
    match backwards {
        Err(DbError::BadData(message)) => {
            assert_eq!(message, "The window must end after it starts.")
        }
        other => return Err(format!("the backwards window was not refused: {other:?}").into()),
    }

    // A rule keeps at most 100 exceptions.
    for _ in 0..99 {
        sqlx::query(
            r#"INSERT INTO "DetectionRuleException" ("_id", "version", "projectId", "detectionRuleId",
                   "kind", "entityType", "value", "reason", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Entity', 'Host', 'web-01', 'x', 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(rule)
        .execute(&pool)
        .await?;
    }
    let full = service
        .create(
            table,
            with(json!({ "kind": "Entity", "entityType": "Host", "value": "web-02" })),
            &root,
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(full),
        "A rule keeps at most 100 exceptions. Remove the ones it no longer needs, or change the rule itself."
    );
    Ok(())
}

/// A security source's `cursor` and `lastError`, as `table` holds them.
async fn place_of(
    pool: &PgPool,
    table: &PgTableDescriptor,
    id: Uuid,
) -> TestResult<(String, Option<String>)> {
    let read = format!(
        r#"SELECT "cursor", "lastError" FROM "{}" WHERE "_id" = $1"#,
        table.table_name
    );
    let read = sqlx::query_as(sqlx::AssertSqlSafe(read)).bind(id);
    Ok(read.fetch_one(pool).await?)
}

/// A source that failed and was turned off reads from when it is turned on again, and its error is
/// gone. One that is saved while it is on goes on where it was (#20569).
async fn reads_from_when_it_is_turned_on(
    pool: &PgPool,
    service: &PgService,
    table: &'static PgTableDescriptor,
    id: Uuid,
) -> TestResult {
    let root = InteractionProps::root();
    let save =
        || service.update_one_by_id(table, id, record(json!({ "isEnabled": true })), None, &root);
    let failed = |is_on: bool| {
        let failed = format!(
            r#"UPDATE "{}" SET "isEnabled" = $2, "cursor" = '2020-01-01T00:00:00.000Z',
                   "lastError" = 'ClickHouse could not be read' WHERE "_id" = $1"#,
            table.table_name
        );
        sqlx::query(sqlx::AssertSqlSafe(failed))
            .bind(id)
            .bind(is_on)
            .execute(pool)
    };
    failed(false).await?;
    let turned_on = Utc::now() - Duration::seconds(1);
    save().await?;
    let (cursor, error) = place_of(pool, table, id).await?;
    assert!(chrono::DateTime::parse_from_rfc3339(&cursor)?.with_timezone(&Utc) >= turned_on);
    assert_eq!(error, None);

    failed(true).await?;
    save().await?;
    let (cursor, error) = place_of(pool, table, id).await?;
    assert_eq!(cursor, "2020-01-01T00:00:00.000Z");
    assert_eq!(error.as_deref(), Some("ClickHouse could not be read"));
    Ok(())
}

/// `SecurityLogSource` (`SecurityLogSourceService`): one "Your logs" source a project, reading
/// from the moment it is made and from each time it is turned back on, its error then cleared.
#[tokio::test]
async fn your_logs_is_one_source_a_project_and_reads_from_when_it_is_turned_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, _rule) = seed_rule(&pool).await?;
    let service = service(&pool)?;
    let root = InteractionProps::root();
    let table =
        ou_db_pg::metadata::find_table("SecurityLogSource").ok_or("no SecurityLogSource")?;
    let before = Utc::now() - Duration::seconds(1);
    let made = service
        .create(
            table,
            record(
                json!({ "projectId": project.to_string(), "cursor": "2020-01-01T00:00:00.000Z" }),
            ),
            &root,
            Vec::new(),
        )
        .await?;
    let id = made
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("no id")?;
    let read = |pool: PgPool| async move {
        sqlx::query(r#"SELECT "cursor", "isEnabled", "lastError" FROM "SecurityLogSource" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await
    };
    let row = read(pool.clone()).await?;
    let cursor: String = row.try_get("cursor")?;
    let cursor = chrono::DateTime::parse_from_rfc3339(&cursor)?.with_timezone(&Utc);
    assert!(
        cursor >= before,
        "a new source reads from now, never the logs of before"
    );
    assert!(row.try_get::<bool, _>("isEnabled")?);

    let second = service
        .create(
            table,
            record(json!({ "projectId": project.to_string() })),
            &root,
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(second),
        "Your logs are already a security source in this project. Turn the existing one on or off instead."
    );

    reads_from_when_it_is_turned_on(&pool, &service, table, id).await
}

/// The severity from which a threat in the logs opens a case was any text, and one OneUptime does
/// not know opened none (#20552).
#[tokio::test]
async fn threats_in_the_logs_open_cases_from_one_of_four_severities_or_from_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, _rule) = seed_rule(&pool).await?;
    let service = service(&pool)?;
    let root = InteractionProps::root();
    let table =
        ou_db_pg::metadata::find_table("SecurityLogSource").ok_or("no SecurityLogSource")?;
    let refused =
        "Open Cases From Severity must be Low, Medium, High or Critical. Leave it empty to open no cases.";
    let made = |severity: Value| {
        let source = json!({ "projectId": project.to_string(), "caseMinimumSeverity": severity });
        service.create(table, record(source), &root, Vec::new())
    };
    for unknown in ["P1", "Unknown"] {
        assert_eq!(refusal(made(json!(unknown)).await), refused, "{unknown}");
    }
    made(json!("low")).await?;
    let opens_from = || {
        sqlx::query_as::<_, (Uuid, Option<String>)>(
            r#"SELECT "_id", "caseMinimumSeverity" FROM "SecurityLogSource" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .fetch_one(&pool)
    };
    let (id, severity) = opens_from().await?;
    assert_eq!(severity.as_deref(), Some("Low"));

    let update = |severity: Value| {
        let change = record(json!({ "caseMinimumSeverity": severity }));
        service.update_one_by_id(table, id, change, None, &root)
    };
    assert_eq!(refusal(update(json!("Major")).await), refused);
    assert_eq!(opens_from().await?.1.as_deref(), Some("Low"));
    for (given, saved) in [(json!("hIGH"), json!("High")), (json!(""), json!(""))] {
        update(given).await?;
        assert_eq!(json!(opens_from().await?.1), saved);
    }
    Ok(())
}

/// `SecurityTelemetrySource` (`SecurityTelemetrySourceService`): one source of each kind a
/// project, a kind the scan reads, reading from when it is turned on.
#[tokio::test]
async fn telemetry_is_one_source_of_each_kind_and_reads_from_when_it_is_turned_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, _rule) = seed_rule(&pool).await?;
    let service = service(&pool)?;
    let root = InteractionProps::root();
    let table = ou_db_pg::metadata::find_table("SecurityTelemetrySource")
        .ok_or("no SecurityTelemetrySource")?;
    let unknown = service
        .create(
            table,
            record(json!({ "projectId": project.to_string(), "kind": "metrics" })),
            &root,
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(unknown),
        "Say which telemetry to read: traces, network-flows, audit-log, rum-sessions or cloud-audit."
    );
    let before = Utc::now() - Duration::seconds(1);
    let made = service
        .create(
            table,
            record(json!({ "projectId": project.to_string(), "kind": "traces" })),
            &root,
            Vec::new(),
        )
        .await?;
    assert_eq!(made.record.get("isEnabled"), Some(&json!(true)));
    let cursor = made
        .record
        .get("cursor")
        .and_then(Value::as_str)
        .ok_or("no cursor")?;
    assert!(chrono::DateTime::parse_from_rfc3339(cursor)?.with_timezone(&Utc) >= before);
    let again = service
        .create(
            table,
            record(json!({ "projectId": project.to_string(), "kind": "traces" })),
            &root,
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(again),
        "This telemetry is already a security source in this project. Turn the existing one on or off instead."
    );
    // Another kind is a source of its own.
    service
        .create(
            table,
            record(json!({ "projectId": project.to_string(), "kind": "network-flows" })),
            &root,
            Vec::new(),
        )
        .await?;
    let id = made
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("no id")?;
    reads_from_when_it_is_turned_on(&pool, &service, table, id).await
}

/// `SecurityCaseNote` (`SecurityCaseNoteService`): a note is a line on its case's timeline,
/// credited to its author.
#[tokio::test]
async fn a_note_on_a_case_is_a_line_on_its_timeline_credited_to_its_author() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, _rule) = seed_rule(&pool).await?;
    let author = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ('{author}', 1, 'ana-{a}@example.com', 'Ana', 'ana-{a}', NOW(), NOW());
           INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{project}', 'New', 'new-{a}', '#ef4444', 1, true, 1, 'System', NOW(), NOW());
           INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{project}', 'Medium', 'medium-{a}', '#eab308', 3, true, 1, 'System', NOW(), NOW());"#,
        a = author.simple()
    )))
    .execute(&pool)
    .await?;
    let service = service(&pool)?;
    let root = InteractionProps::root();
    let case = service
        .create(
            ou_db_pg::metadata::find_table("SecurityCase").ok_or("no SecurityCase")?,
            record(json!({ "projectId": project.to_string(), "title": "Odd sign-ins" })),
            &root,
            Vec::new(),
        )
        .await?;
    let case_id = case
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no case id")?
        .to_string();
    service
        .create(
            ou_db_pg::metadata::find_table("SecurityCaseNote").ok_or("no SecurityCaseNote")?,
            record(json!({
                "projectId": project.to_string(),
                "securityCaseId": case_id,
                "note": "Watching **web-01** for now.",
                "createdByUserId": author.to_string(),
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let line = sqlx::query(
        r#"SELECT "feedInfoInMarkdown", "userId" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'PrivateNote'"#,
    )
    .bind(Uuid::parse_str(&case_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        line.try_get::<String, _>("feedInfoInMarkdown")?,
        "📝 Added a note:\n\nWatching **web-01** for now."
    );
    assert_eq!(line.try_get::<Option<Uuid>, _>("userId")?, Some(author));
    Ok(())
}

/// The API keys an exception names are found by their names, however many keys the project has
/// (#17565): typed in another case, with spaces around the name, by a pattern, and with characters
/// that mean something to a database.
#[tokio::test]
async fn an_exception_finds_the_api_keys_it_names_among_hundreds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, rule) = seed_rule(&pool).await?;
    // The keys an exception names come after 300 others, in the order of their ids too.
    let key = |number: u128| Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0000 + number);
    let mut names: Vec<String> = (0..300).map(|number| format!("Service {number}")).collect();
    names.extend(
        [
            "Nightly export",
            " Weekly export ",
            "ÉTÉ_1 100%",
            "ÉTÉx1 100%",
            "ci-build",
            "ci-deploy",
        ]
        .map(str::to_string),
    );
    let ids: Vec<Uuid> = (0..).map(key).take(names.len()).collect();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt",
               "apiKey", "createdAt", "updatedAt")
           SELECT k."id", 1, $1, k."name", k."id"::text, NOW() + INTERVAL '1 year', k."id"::text,
                  NOW(), NOW()
           FROM UNNEST($2::uuid[], $3::text[]) AS k("id", "name")"#,
    )
    .bind(project)
    .bind(&ids)
    .bind(&names)
    .execute(&pool)
    .await?;
    let named = [
        ("Nightly export", vec![300]),
        ("weekly EXPORT", vec![301]),
        ("été_1 100%", vec![302]),
        ("CI-*", vec![304, 305]),
        ("Service 299", vec![299]),
        ("nobody", vec![]),
    ];
    for (value, _) in &named {
        sqlx::query(
            r#"INSERT INTO "DetectionRuleException" ("_id", "version", "projectId",
                   "detectionRuleId", "kind", "entityType", "value", "reason", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Entity', 'User', $4, 'Expected', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(rule)
        .bind(*value)
        .execute(&pool)
        .await?;
    }

    let now = Utc::now();
    let from = now - Duration::minutes(5);
    let loaded = load_exceptions_for_project(&pool, project, &[rule], from, now, now).await?;
    let loaded = loaded.get(&rule).ok_or("the rule has exceptions")?;
    assert_eq!(loaded.len(), named.len());
    for (value, keys) in named {
        let exception = loaded
            .iter()
            .find(|exception| exception.value.as_deref() == Some(value))
            .ok_or("an exception was left out")?;
        let principals: Vec<String> = keys
            .into_iter()
            .map(|number| format!("api-key:{}", key(number)))
            .collect();
        assert_eq!(exception.api_key_principals, principals, "{value}");
    }
    Ok(())
}
