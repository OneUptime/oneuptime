//! A record says who created it and who last changed it (Node's `RecordActor`, #10290), in the
//! words the dashboard reads: a person, an API key, a workflow, an assistant for the person it
//! acts for, a server admin or OneUptime itself - over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//!
//! `PgService` writes that. A statement of its own that writes a record says it too, or is listed
//! here with why it does not (#19095).

use super::encrypted_columns::{is_here, items_of, sources};
use chrono::{DateTime, Utc};
use ou_db_pg::{
    InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "22222222-2222-4222-8222-222222222222";
const ADMIN: &str = "33333333-3333-4333-8333-333333333333";
const KEY: &str = "44444444-4444-4444-8444-444444444444";
const CONNECTION: &str = "55555555-5555-4555-8555-555555555555";
const WORKFLOW: &str = "66666666-6666-4666-8666-666666666666";

/// Whom a record names: what kind of caller, the key's, the workflow's or the connection's ID, and
/// the person.
type By = (Option<String>, Option<Uuid>, Option<Uuid>);

const NOBODY: By = (None, None, None);

fn by(kind: &str, actor: Option<&str>, person: Option<&str>) -> Result<By, uuid::Error> {
    let id = |id: Option<&str>| id.map(Uuid::parse_str).transpose();
    Ok((Some(kind.to_string()), id(actor)?, id(person)?))
}

/// `props`, allowed everything in the project.
fn allowed(mut props: InteractionProps) -> InteractionProps {
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Everybody who writes a record, and whom Node's record then names.
fn callers() -> Result<Vec<(InteractionProps, By)>, uuid::Error> {
    let person = allowed(InteractionProps::for_user(PERSON, Some(PROJECT)));
    let assistant = InteractionProps {
        mcp_oauth_grant_id: Some(CONNECTION.to_string()),
        mcp_client_name: Some("Claude".to_string()),
        ..person.clone()
    };
    let workflow = allowed(InteractionProps {
        user_type: UserType::Workflow,
        workflow_id: Some(WORKFLOW.to_string()),
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::public()
    });
    let admin = InteractionProps {
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::master_admin(Some(ADMIN))
    };
    let assistant_said = by("McpClient", Some(CONNECTION), Some(PERSON))?;
    Ok(vec![
        (person, by("User", None, Some(PERSON))?),
        (
            allowed(InteractionProps::for_api_key(PROJECT, KEY, Some("CI"))),
            by("ApiKey", Some(KEY), None)?,
        ),
        (assistant.clone(), assistant_said.clone()),
        (workflow, by("Workflow", Some(WORKFLOW), None)?),
        (admin, by("MasterAdmin", None, Some(ADMIN))?),
        // What OneUptime writes because an assistant asked for it is the assistant's.
        (assistant.on_behalf_of(), assistant_said),
        // A note posted from Slack, say, is the person's who posted it.
        (
            InteractionProps {
                user_id: Some(PERSON.to_string()),
                ..InteractionProps::root()
            },
            by("User", None, Some(PERSON))?,
        ),
    ])
}

/// What a label says of who made it and who last changed it.
#[derive(Debug, Clone, PartialEq)]
struct Said {
    created: By,
    changed: By,
    changed_at: Option<DateTime<Utc>>,
}

struct Labels {
    pool: PgPool,
    service: PgService,
}

impl Labels {
    async fn seed(pool: PgPool) -> TestResult<Self> {
        for sql in [
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{PERSON}', 1, 'person@example.com', 'person')"),
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{ADMIN}', 1, 'admin@example.com', 'admin')"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&pool)
                .await?;
        }
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::default());
        Ok(Self { pool, service })
    }

    async fn create(
        &self,
        name: &str,
        more: &[(&str, &str)],
        by: &InteractionProps,
    ) -> TestResult<Uuid> {
        let table = find_pg_table("Label").ok_or("no labels")?;
        let mut data = PgRow::from_iter([
            ("projectId".to_string(), json!(PROJECT)),
            ("name".to_string(), json!(name)),
            ("color".to_string(), json!("#000000")),
        ]);
        for (column, value) in more {
            data.insert((*column).to_string(), json!(value));
        }
        let created = self.service.create(table, data, by, Vec::new()).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("no id")?)?)
    }

    /// `by` gives the label another description, and it says so.
    async fn describe(&self, label: Uuid, words: &str, by: &InteractionProps) -> TestResult<Said> {
        let table = find_pg_table("Label").ok_or("no labels")?;
        let data = PgRow::from_iter([("description".to_string(), json!(words))]);
        self.service
            .update_one_by_id(table, label, data, None, by)
            .await?;
        self.said(label).await
    }

    async fn said(&self, label: Uuid) -> TestResult<Said> {
        type Row = (Option<String>, Option<Uuid>, Option<Uuid>);
        let created: Row = sqlx::query_as(
            r#"SELECT "createdByActorType", "createdByActorId", "createdByUserId"
               FROM "Label" WHERE _id = $1"#,
        )
        .bind(label)
        .fetch_one(&self.pool)
        .await?;
        let changed: Row = sqlx::query_as(
            r#"SELECT "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId"
               FROM "Label" WHERE _id = $1"#,
        )
        .bind(label)
        .fetch_one(&self.pool)
        .await?;
        let changed_at =
            sqlx::query_scalar(r#"SELECT "lastModifiedAt" FROM "Label" WHERE _id = $1"#)
                .bind(label)
                .fetch_one(&self.pool)
                .await?;
        Ok(Said {
            created,
            changed,
            changed_at,
        })
    }
}

/// A new record names who made it, and nobody who changed it.
#[tokio::test]
async fn a_new_record_names_who_made_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let labels = Labels::seed(pool).await?;
    let mut cases = callers()?;
    cases.push((InteractionProps::root(), by("System", None, None)?));
    for (index, (props, created)) in cases.into_iter().enumerate() {
        let label = labels
            .create(&format!("Label {index}"), &[], &props)
            .await?;
        let said = Said {
            created,
            changed: NOBODY,
            changed_at: None,
        };
        assert_eq!(labels.said(label).await?, said);
    }

    // OneUptime's own write may name the person it acts for in the record, and the kind of caller.
    let root = InteractionProps::root();
    let named = [("createdByUserId", PERSON)];
    let label = labels.create("From Slack", &named, &root).await?;
    let said = labels.said(label).await?;
    assert_eq!(said.created, by("User", None, Some(PERSON))?);
    let named = [("createdByActorType", "ApiKey"), ("createdByActorId", KEY)];
    let label = labels.create("From a key", &named, &root).await?;
    let said = labels.said(label).await?;
    assert_eq!(said.created, by("ApiKey", Some(KEY), None)?);
    Ok(())
}

/// A record names the last who changed it, whole: nothing of who changed it before stays. What
/// OneUptime writes on its own - a status, a last report - and a write that leaves the record as
/// it is are no one's change.
#[tokio::test]
async fn a_change_names_whoever_made_it_and_nobody_before() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let labels = Labels::seed(pool).await?;
    let callers = callers()?;
    let (person, created) = &callers[0];
    let label = labels.create("Payments", &[], person).await?;
    let mut last = labels.said(label).await?.changed_at;
    for (index, (props, changed)) in callers.iter().chain([&callers[0]]).enumerate() {
        let words = format!("Words {index}");
        let said = labels.describe(label, &words, props).await?;
        assert_eq!((&said.created, &said.changed), (created, changed));
        assert!(said.changed_at > last, "{said:?} after {last:?}");
        last = said.changed_at;

        // The same again, by somebody else.
        let (other, _) = &callers[(index + 1) % callers.len()];
        assert_eq!(labels.describe(label, &words, other).await?, said);
        let own = format!("Words {index}, and OneUptime's");
        let root = InteractionProps::root();
        assert_eq!(labels.describe(label, &own, &root).await?, said);
    }
    Ok(())
}

const OF_A_PERSON: &str = "keeps what a person chose or answered, and names them";
const OF_AN_ASSISTANT: &str = "keeps what an assistant asked for and a person gave it";
const AS_GIVEN: &str = "writes a record as it is handed over; PgService makes the new ones";
const A_COPY: &str = "writes a whole row, which says who made it";
const BEFORE_MIGRATIONS: &str =
    "also runs before the migrations of an update, where a table may not have the column yet";

/// The functions and constants with a statement that writes a record and does not say who made it:
/// the file, the name, and why.
const LEFT_OUT: [(&str, &str, &str); 28] = [
    (
        "../ee/Rust/ou-ee/src/backup_recorder.rs",
        "reattach",
        A_COPY,
    ),
    (
        "../ee/Rust/ou-ee/src/restore_runner.rs",
        "write_backup_setting",
        A_COPY,
    ),
    (
        "crates/ou-ai/src/auto_remediation/command_tools/test_round.rs",
        "with_agent",
        "is built for tests alone",
    ),
    ("crates/ou-db-pg/src/baseline.rs", "seed", A_COPY),
    (
        "crates/ou-db-pg/src/bridge_custom.rs",
        "backfill_monitor_network_device",
        "moves what a monitor named before to a row of its own",
    ),
    (
        "crates/ou-domain-core/src/guided_setup_run.rs",
        "change_run",
        OF_A_PERSON,
    ),
    (
        "crates/ou-domain-core/src/pg_store/projects/mod.rs",
        "upsert_project",
        AS_GIVEN,
    ),
    (
        "crates/ou-domain-core/src/pg_store/projects/mod.rs",
        "set_member_onboarding",
        OF_A_PERSON,
    ),
    (
        "crates/ou-domain-core/src/pg_store/projects/mod.rs",
        "upsert_team_member",
        AS_GIVEN,
    ),
    (
        "crates/ou-domain-core/src/pg_store/users.rs",
        "upsert_api_key",
        AS_GIVEN,
    ),
    (
        "crates/ou-domain-core/src/projects/companion.rs",
        "update_project_products_pins",
        OF_A_PERSON,
    ),
    (
        "crates/ou-domain-core/src/projects/companion.rs",
        "update_member_onboarding_user_timestamp",
        OF_A_PERSON,
    ),
    (
        "crates/ou-domain-platform/src/security_automatic_response/decide.rs",
        "write",
        A_COPY,
    ),
    (
        "crates/ou-domain-platform/src/security_case_ingest.rs",
        "insert",
        A_COPY,
    ),
    (
        "crates/ou-mcp/src/pg_store/oauth_and_audit.rs",
        "insert_client",
        OF_AN_ASSISTANT,
    ),
    (
        "crates/ou-mcp/src/pg_store/oauth_and_audit.rs",
        "create_grant_with_code",
        OF_AN_ASSISTANT,
    ),
    (
        "crates/ou-mcp/src/pg_store/oauth_and_audit.rs",
        "issue_token_pair",
        OF_AN_ASSISTANT,
    ),
    (
        "crates/ou-notifications/src/chat_project.rs",
        "remember_chosen_project",
        OF_A_PERSON,
    ),
    (
        "crates/ou-ops/src/encryption_secret.rs",
        "record_rotation_start",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-ops/src/encryption_secret.rs",
        "rotate_database",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-ops/src/encryption_secret.rs",
        "adopt_encryption_secret",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-ops/src/update_parity.rs",
        "queue_run_sql",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-runbook/src/pg_store/agents_and_secrets.rs",
        "upsert_runbook_variable",
        AS_GIVEN,
    ),
    (
        "crates/ou-runbook/src/pg_store/mod.rs",
        "upsert_runbook",
        AS_GIVEN,
    ),
    (
        "crates/ou-setup/src/failure_log.rs",
        "record_migration_failure",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-setup/src/key_check.rs",
        "write_check_unless_stored",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-setup/src/pre_upgrade_backup.rs",
        "QUEUE_RUN",
        BEFORE_MIGRATIONS,
    ),
    (
        "crates/ou-setup/src/run_record.rs",
        "UPSERT_RUN",
        BEFORE_MIGRATIONS,
    ),
];

/// `text` from its next word on. A string that goes on in the next line has a backslash there.
fn from_next_word(text: &str) -> &str {
    text.trim_start_matches([' ', '\\'])
}

/// The table that `statement`, as it goes on after `INSERT INTO`, writes a record to without who
/// made it. A table that is filled in when it runs counts where the statement writes the version
/// that every record has.
fn written_by_nobody(statement: &str) -> Option<&str> {
    let statement = from_next_word(statement);
    let statement = statement.strip_prefix("public.").unwrap_or(statement);
    let (table, rest) = match statement.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => statement.split_once(' ')?,
    };
    let is_filled_in = table.contains('{');
    if !is_filled_in && find_pg_table(table).is_none() {
        return None;
    }
    let mut rest = from_next_word(rest);
    if let Some(named) = rest.strip_prefix("AS ") {
        rest = named.split_once(' ')?.1;
    }
    let columns = rest
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .map_or("", |(columns, _)| columns);
    let writes = |column: &str| columns.contains(column);
    let says_it = writes("createdByActorType") || writes("createdByUserId");
    (!says_it && (!is_filled_in || writes("version"))).then_some(table)
}

/// The functions and constants of a source file that write a record without who made it, and where.
fn of_nobody(source: &str) -> Vec<(&str, String)> {
    let mut found = Vec::new();
    for (name, code) in items_of(source) {
        let statements = code.split("INSERT INTO ").skip(1);
        found.extend(
            statements
                .filter_map(written_by_nobody)
                .map(|table| (name, table.to_string())),
        );
    }
    found
}

#[test]
fn every_statement_that_writes_a_record_says_who_made_it_or_is_listed() -> TestResult {
    let mut found = Vec::new();
    for (place, source) in sources()? {
        for (name, table) in of_nobody(&source) {
            found.push((place.clone(), name.to_string(), table));
        }
    }
    let unlisted: Vec<_> = found
        .iter()
        .filter(|(place, name, _)| !LEFT_OUT.iter().any(|(at, of, _)| at == place && of == name))
        .collect();
    assert!(
        unlisted.is_empty(),
        "records written without who made them: {unlisted:#?}. Write them through PgService, or \
         write \"createdByActorType\" ('System' for what OneUptime makes by itself), or list the \
         function above with why it does not."
    );
    let for_nothing: Vec<_> = LEFT_OUT
        .iter()
        .filter(|(at, ..)| is_here(at))
        .filter(|(at, of, _)| {
            !found
                .iter()
                .any(|(place, name, _)| at == place && of == name)
        })
        .collect();
    assert!(
        for_nothing.is_empty(),
        "listed for nothing: {for_nothing:#?}"
    );
    Ok(())
}

#[test]
fn a_statement_that_does_not_say_who_made_the_record_is_found() {
    let source = r##"
const ADD: &str = "INSERT INTO \"Incident\" \
    (\"_id\", \"version\") VALUES ($1, 1)";
fn of_any_table() {
    format!(r#"INSERT INTO "{table}" AS r ("_id", "version") VALUES ($1, 1)"#);
}
async fn whole() {
    r#"INSERT INTO "Incident"
       SELECT * FROM jsonb_populate_record(NULL::"Incident", $1)"#;
}
fn that_say_it() {
    r#"INSERT INTO "Incident" ("_id", "version", "createdByActorType"{columns})"#;
    r#"INSERT INTO "Incident" ("_id", "version", "createdByUserId")"#;
}
fn of_no_record() {
    r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#;
    r#"INSERT INTO "{join}" ("{one}", "{other}") VALUES ($1, $2)"#;
    r#"INSERT INTO "ou_jobs" ("queue") VALUES ($1)"#;
}
#[cfg(test)]
mod tests {
    fn seed() {
        r#"INSERT INTO "Incident" ("_id", "version") VALUES ($1, 1)"#;
    }
}
"##;
    let found = |name, table: &str| (name, table.to_string());
    assert_eq!(
        of_nobody(source),
        [
            found("ADD", "Incident"),
            found("of_any_table", "{table}"),
            found("whole", "Incident"),
        ]
    );
}
