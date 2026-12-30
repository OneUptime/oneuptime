//! The hooks of what is kept on a security case and what a project says of its entities, through
//! `PgService` on the test PostgreSQL as the Dashboard writes them: a case's tasks and evidence,
//! how much an entity matters, what is protected, and when a block was last confirmed. Node's
//! `SecurityCaseTaskService`, `SecurityCaseEvidenceService`, `SecurityEntityCriticalityService`,
//! `SecurityProtectedEntityService` and `SecurityBlockEnforcementService` are the reference.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    CreateResult, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A project with an open case, worked by Ana and Bo.
struct Project {
    pool: PgPool,
    service: PgService,
    id: Uuid,
    case: Uuid,
    ana: Uuid,
    bo: Uuid,
}

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(ou_db_pg::metadata::find_table(name).ok_or_else(|| format!("no table {name}"))?)
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn id_of(created: &CreateResult) -> TestResult<Uuid> {
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no id")?)?)
}

/// What a write was refused with.
fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

impl Project {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let [id, case, ana, bo, team] = [(); 5].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{id}', 'Records', 'records-{s}', 1, 'System', NOW(), NOW());
               INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ('{ana}', 1, 'ana-{s}@example.com', 'Ana', 'ana-{s}', NOW(), NOW()),
                      ('{bo}', 1, 'bo-{s}@example.com', 'Bo', 'bo-{s}', NOW(), NOW());
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ('{team}', '{id}', 'Security', 'security-{s}', NOW(), NOW(), 1);
               INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES (gen_random_uuid(), '{id}', '{team}', '{ana}', TRUE, NOW(), NOW(), 1),
                      (gen_random_uuid(), '{id}', '{team}', '{bo}', TRUE, NOW(), NOW(), 1);
               INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{id}', 'New', 'new-{s}', '#ef4444', 1, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{id}', 'Medium', 'medium-{s}', '#eab308', 3, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCase" ("_id", "projectId", "title", "source", "securityCaseStatusId", "securityCasePriorityId", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT '{case}', '{id}', 'Odd sign-ins', 'Manual', status."_id", priority."_id", 1, 'System', NOW(), NOW()
               FROM "SecurityCaseStatus" status, "SecurityCasePriority" priority
               WHERE status."projectId" = '{id}' AND priority."projectId" = '{id}';"#,
            s = id.simple()
        )))
        .execute(&pool)
        .await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        let deps = SecurityDataHookDeps::new(Some(pool.clone()), None);
        register_model_hooks(&mut hooks, &deps)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        Ok(Self {
            pool,
            service,
            id,
            case,
            ana,
            bo,
        })
    }

    /// OneUptime, writing for Ana.
    fn as_ana(&self) -> InteractionProps {
        InteractionProps {
            user_id: Some(self.ana.to_string()),
            ..InteractionProps::root()
        }
    }

    async fn create(&self, name: &str, data: Value) -> Result<CreateResult, DbError> {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(self.id));
        let table = table(name).map_err(|error| DbError::Database(error.to_string()))?;
        self.service
            .create(table, data, &self.as_ana(), Vec::new())
            .await
    }

    async fn update(&self, name: &str, id: Uuid, data: Value) -> Result<(), DbError> {
        let table = table(name).map_err(|error| DbError::Database(error.to_string()))?;
        self.service
            .update_one_by_id(table, id, record(data), None, &self.as_ana())
            .await
            .map(|_| ())
    }

    async fn delete(&self, name: &str, id: Uuid) -> TestResult {
        self.service
            .delete_one_by_id(table(name)?, id, false, &self.as_ana())
            .await?;
        Ok(())
    }

    async fn protect(&self, entity_type: &str, value: &str) -> Result<CreateResult, DbError> {
        self.create(
            "SecurityProtectedEntity",
            json!({ "entityType": entity_type, "value": value }),
        )
        .await
    }

    /// The case's timeline lines of a kind, with who each is credited to.
    async fn lines(&self, kind: &str) -> TestResult<Vec<(String, Option<Uuid>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "userId" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = $2
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .bind(kind)
        .fetch_all(&self.pool)
        .await?)
    }

    /// What is queued for the job `name`.
    async fn queued(&self, name: &str) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "payload"->'data' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'projectId' = $2 ORDER BY "id""#,
        )
        .bind(name)
        .bind(self.id.to_string())
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn a_task_is_handed_over_finished_and_reopened_on_the_case_s_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let on_case = |data: Value| {
        let mut data = record(data);
        data.insert("securityCaseId".to_string(), json!(project.case));
        Value::Object(data)
    };
    for (title, says) in [
        (json!("  "), "A task needs a title: what has to be done."),
        (
            json!("t".repeat(501)),
            "A task's title can be at most 500 characters. Keep it to a line, and put the details in a note.",
        ),
    ] {
        let refused = project
            .create("SecurityCaseTask", on_case(json!({ "title": title })))
            .await;
        assert_eq!(refusal(refused), says);
    }

    let step = json!({
        "title": " Rotate the key ",
        "assignedToUserId": project.bo,
        "responseStepKey": "rotate-key",
    });
    let task = id_of(
        &project
            .create("SecurityCaseTask", on_case(step.clone()))
            .await?,
    )?;
    let again = project.create("SecurityCaseTask", on_case(step)).await;
    assert_eq!(
        refusal(again),
        "This step of the response plan is a task on this case already. Tick it off on the case's Tasks page."
    );
    // Bo is told of it; Ana, who takes a task of her own, is not.
    project
        .create(
            "SecurityCaseTask",
            on_case(json!({ "title": "Call the bank", "assignedToUserId": project.ana })),
        )
        .await?;
    let told = project.queued("SecurityCases:SendNotification").await?;
    assert_eq!(
        told,
        [json!({
            "kind": "TaskAssigned",
            "projectId": project.id,
            "securityCaseId": project.case,
            "taskId": task,
            "userId": project.bo,
            "actorUserId": project.ana,
        })]
    );
    let checks = project
        .queued("SecurityCases:CheckResponseStepsNow")
        .await?;
    assert_eq!(checks.len(), 1, "a step of the plan is checked: {checks:?}");

    let done = || async {
        sqlx::query_as::<_, (Option<DateTime<Utc>>, Option<Uuid>)>(
            r#"SELECT "doneAt", "doneByUserId" FROM "SecurityCaseTask" WHERE "_id" = $1"#,
        )
        .bind(task)
        .fetch_one(&project.pool)
        .await
    };
    project
        .update("SecurityCaseTask", task, json!({ "isDone": true }))
        .await?;
    let (done_at, done_by) = done().await?;
    assert!(done_at.is_some());
    assert_eq!(done_by, Some(project.ana));
    // Ticking what is ticked says nothing more.
    project
        .update("SecurityCaseTask", task, json!({ "isDone": true }))
        .await?;
    project
        .update(
            "SecurityCaseTask",
            task,
            json!({ "isDone": false, "assignedToUser": null, "title": "Rotate both keys" }),
        )
        .await?;
    assert_eq!(done().await?, (None, None));
    project.delete("SecurityCaseTask", task).await?;
    let lines = project.lines("Task").await?;
    let said: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
    assert_eq!(
        said,
        [
            "📋 Added the task **Rotate the key** and assigned it to **Bo**.",
            "📋 Added the task **Call the bank** and assigned it to **Ana**.",
            "☑️ Completed the task **Rotate the key**.",
            "↩️ Reopened the task **Rotate both keys**.",
            "👤 Unassigned the task **Rotate both keys**.",
            "🗑️ Deleted the task **Rotate both keys**.",
        ]
    );
    assert!(lines.iter().all(|(_, by)| *by == Some(project.ana)));
    Ok(())
}

async fn upload(pool: &PgPool, project: Uuid, name: &str, bytes: &[u8]) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "file", "fileType", "name", "slug", "isPublic", "projectId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'application/vnd.tcpdump.pcap', $3, $4, false, $5, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(bytes)
    .bind(name)
    .bind(id.to_string())
    .bind(project)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn evidence_is_a_file_of_the_project_stamped_as_it_is_or_a_link() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let other = Project::new(pool.clone()).await?;
    let project = Project::new(pool.clone()).await?;
    let file = upload(&pool, project.id, "dump.pcap", b"captured packets").await?;
    let theirs = upload(&pool, other.id, "secret.txt", b"another project's").await?;
    let on_case = |data: Value| {
        let mut data = record(data);
        data.insert("securityCaseId".to_string(), json!(project.case));
        Value::Object(data)
    };
    for (evidence, says) in [
        (
            json!({ "kind": "Note" }),
            "Evidence is a File, uploaded to OneUptime, or a Link to where it is kept.",
        ),
        (
            json!({ "kind": "File", "fileId": theirs }),
            "The evidence's file was not found. Upload it to this project, then add it.",
        ),
        (
            json!({ "kind": "File", "fileId": file, "url": "https://tickets.example/7" }),
            "File evidence has a file, not a link. Add the link as Link evidence.",
        ),
        (
            json!({ "kind": "Link", "url": "ftp://files.example/7" }),
            "A link needs an http or https address of where the evidence is kept.",
        ),
    ] {
        let refused = project
            .create("SecurityCaseEvidence", on_case(evidence))
            .await;
        assert_eq!(refusal(refused), says);
    }

    let added = project
        .create(
            "SecurityCaseEvidence",
            on_case(json!({
                "kind": "File", "fileId": file,
                // What the person says of the file is not believed.
                "sha256": "0000", "fileSizeInBytes": 1,
            })),
        )
        .await?;
    let added = id_of(&added)?;
    let kept = sqlx::query(
        r#"SELECT "name", "fileName", "fileType", "fileSizeInBytes"::bigint AS "size", "sha256" FROM "SecurityCaseEvidence" WHERE "_id" = $1"#,
    )
    .bind(added)
    .fetch_one(&pool)
    .await?;
    let hash: String = sqlx::query_scalar("SELECT encode(sha256($1), 'hex')")
        .bind(&b"captured packets"[..])
        .fetch_one(&pool)
        .await?;
    assert_eq!(kept.try_get::<String, _>("sha256")?, hash);
    assert_eq!(kept.try_get::<i64, _>("size")?, 16);
    assert_eq!(kept.try_get::<String, _>("name")?, "dump.pcap");
    assert_eq!(kept.try_get::<String, _>("fileName")?, "dump.pcap");
    assert_eq!(
        kept.try_get::<String, _>("fileType")?,
        "application/vnd.tcpdump.pcap"
    );
    let link = project
        .create(
            "SecurityCaseEvidence",
            on_case(
                json!({ "kind": "Link", "name": "Ticket", "url": "https://tickets.example/7" }),
            ),
        )
        .await?;
    let link = id_of(&link)?;
    assert_eq!(
        refusal(
            project
                .update("SecurityCaseEvidence", link, json!({ "name": " " }))
                .await
        ),
        "Evidence needs a name."
    );
    project.delete("SecurityCaseEvidence", link).await?;
    let lines = project.lines("Evidence").await?;
    assert_eq!(
        lines,
        [
            format!("🗄️ Added the file **dump.pcap** as evidence. SHA-256 `{hash}`."),
            "🔗 Added the link **Ticket** as evidence: `https://tickets.example/7`.".to_string(),
            "🗑️ Removed **Ticket** from the evidence.".to_string(),
        ]
        .map(|line| (line, Some(project.ana)))
    );
    Ok(())
}

#[tokio::test]
async fn what_matters_and_what_is_protected_is_listed_once_however_it_is_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;

    let entry =
        json!({ "value": " Payroll-DB ", "entityType": "Data Store", "criticality": "Extreme" });
    let payroll = id_of(&project.create("SecurityEntityCriticality", entry).await?)?;
    for (data, says) in [
        (
            json!({ "value": "payroll-db", "entityType": "Data Store", "criticality": "Low" }),
            "\"payroll-db\" is already in the list.",
        ),
        (
            json!({ "value": "x", "entityType": "Process", "criticality": "Low" }),
            "An entry is for a User, a Host, an IP Address or a Data Store, or for any of them.",
        ),
        (
            json!({ "value": "x", "criticality": "Medium" }),
            "Choose how much it matters: Low, High or Extreme.",
        ),
    ] {
        let refused = project.create("SecurityEntityCriticality", data).await;
        assert_eq!(refusal(refused), says);
    }
    // The same name of any kind is an entry of its own.
    project
        .create(
            "SecurityEntityCriticality",
            json!({ "value": "payroll-db", "criticality": "Low" }),
        )
        .await?;
    let recompute = "SecurityEntityRisk:RecomputeProject";
    assert_eq!(
        project.queued(recompute).await?,
        [json!({ "projectId": project.id })],
        "one waits for the project, however often its list changes"
    );
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&project.pool)
        .await?;
    project
        .update(
            "SecurityEntityCriticality",
            payroll,
            json!({ "criticality": "High" }),
        )
        .await?;
    assert_eq!(project.queued(recompute).await?.len(), 1);

    let office = project.protect("IP Address", "203.0.113.9/24").await?;
    assert_eq!(office.record.get("value"), Some(&json!("203.0.113.0/24")));
    let office = id_of(&office)?;
    for (entity_type, value, says) in [
        (
            "IP Address",
            "203.0.113.77/24",
            "IP Address \"203.0.113.0/24\" is already protected.",
        ),
        (
            "Process",
            "sshd",
            "Choose what to protect: a User, a Host, a Container, an IP Address, a Domain or a File Hash. Containment acts on nothing else.",
        ),
        (
            "Host",
            " ",
            "Enter the user's sign-in name or the host's name to protect.",
        ),
    ] {
        assert_eq!(refusal(project.protect(entity_type, value).await), says);
    }
    // Its kind changed, an address has to be read as the new one is.
    let as_host = project
        .update(
            "SecurityProtectedEntity",
            office,
            json!({ "entityType": "Domain" }),
        )
        .await;
    assert!(refusal(as_host).starts_with("Enter a domain to protect"));
    project
        .update(
            "SecurityProtectedEntity",
            office,
            json!({ "entityType": "Domain", "value": "*.Example.COM" }),
        )
        .await?;
    let kept: (String, String) = sqlx::query_as(
        r#"SELECT "entityType", "value" FROM "SecurityProtectedEntity" WHERE "_id" = $1"#,
    )
    .bind(office)
    .fetch_one(&project.pool)
    .await?;
    assert_eq!(kept, ("Domain".to_string(), "*.example.com".to_string()));
    Ok(())
}

#[tokio::test]
async fn a_block_was_last_confirmed_when_its_destination_was_if_that_was_later() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let block = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "projectId", "value", "indicatorType", "action", "reach", "state", "source", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, '203.0.113.9', 'IP Address', 'Block', 'Edge', 'Active', 'Person', 1, 'System', NOW(), NOW())"#,
    )
    .bind(block)
    .bind(project.id)
    .execute(&pool)
    .await?;
    let now = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("no time")?;
    let (own, destination) = (now - Duration::hours(2), now - Duration::minutes(5));
    for (key, state) in [
        ("cloudflare", "Applied"),
        ("aws-waf", "Applied"),
        ("crowdsec", "Failed"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockEnforcement" ("_id", "projectId", "securityBlockId", "destinationKey", "destinationName", "provider", "state", "lastConfirmedAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $4, $4, $5, $6, 1, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project.id)
        .bind(block)
        .bind(key)
        .bind(state)
        .bind(own)
        .execute(&pool)
        .await?;
    }
    for key in ["cloudflare", "crowdsec"] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockDestinationConfirmation" ("projectId", "destinationKey", "confirmedAt", "version")
               VALUES ($1, $2, $3, 1)"#,
        )
        .bind(project.id)
        .bind(key)
        .bind(destination)
        .execute(&pool)
        .await?;
    }
    let read = project
        .service
        .find_by(
            table("SecurityBlockEnforcement")?,
            record(json!({ "projectId": project.id })),
            Some(&record(
                json!({ "_id": true, "destinationKey": true, "lastConfirmedAt": true }),
            )),
            Some(&record(json!({ "destinationKey": "ASC" }))),
            0,
            10,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let confirmed: Vec<(String, DateTime<Utc>)> = read
        .rows
        .iter()
        .map(|row| {
            let text = |column: &str| row.get(column).and_then(Value::as_str).unwrap_or("");
            let at = DateTime::parse_from_rfc3339(text("lastConfirmedAt"))?;
            Ok((text("destinationKey").to_string(), at.with_timezone(&Utc)))
        })
        .collect::<TestResult<_>>()?;
    assert_eq!(
        confirmed,
        [
            ("aws-waf".to_string(), own),
            ("cloudflare".to_string(), destination),
            // One that does not hold the block is not confirmed by the destination.
            ("crowdsec".to_string(), own),
        ]
    );
    Ok(())
}
