//! What an entry of the audit log calls the record it is about, and which record that one belongs
//! to (Node's `AuditLogRecorder.resolveResourceName`, `getResourceType` and `getRootResource`,
//! and its `AuditLogResourceNames`).
//!
//! An entry is read by people who may not read the record, and leaves OneUptime with an export:
//! a column nobody may read names nothing, and a name made of what a record holds has whatever
//! looks like a secret taken out.

use super::audited_fields::is_personal;
use crate::audit_export::infer_root_resource_column;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::insight_scan::exception_text::{build_exception_label, sanitize_exception_message};
use ou_ai::redaction::{RedactionOptions, ToolResultSerializer};
use ou_analytics_api::audit_log_access::get_kept_singular_name;
use ou_db_pg::pending_invitee_profiles::{
    resolve_withheld_profiles, MembershipRecord, USER_TABLE_NAME,
};
use ou_schema_ir::{PgRelationDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The columns that hold a record's own name, the first that holds one first.
const OWN_NAMES: [&str; 3] = ["name", "title", "displayName"];

/// The columns that name a record without a name of its own (`AUDIT_LOG_RESOURCE_NAME_COLUMNS`,
/// and what a model says of itself).
const NAMED_BY_COLUMNS: &[(&str, &[&str])] = &[
    ("DataPipeline", &["jobNamespace", "jobName"]),
    (
        "DataSecurityComplianceSetting",
        &[
            "framework",
            "requirement",
            "namespace",
            "objectKind",
            "objectName",
        ],
    ),
    (PHONE_NUMBER_TABLE, &["phoneNumber"]),
    ("RunbookExecution", &["runbookNameSnapshot"]),
    ("SecurityBlock", &["value"]),
    ("SecurityUserErasureRequest", &["reference"]),
    ("ServiceAINote", &["note"]),
];

/// The columns that name a record of any other table without a name of its own: a template's, a
/// domain's (`NAME_LIKE_COLUMNS`).
const NAME_LIKE_COLUMNS: [&str; 2] = ["templateName", "fullDomain"];

const EXCEPTION_TABLE: &str = "TelemetryException";

/// The numbers a project bought for its calls.
const PHONE_NUMBER_TABLE: &str = "IncomingCallPolicyPhoneNumber";

/// The longest name made of what a record holds, in characters (`AUDIT_LOG_RESOURCE_NAME_LIMIT`).
const NAME_LIMIT: usize = 120;

/// How much of a column is read for a name, in characters: it can hold megabytes of telemetry.
const READ_OF_A_COLUMN: usize = 2_000;

/// How much of an exception's message its name keeps.
const EXCEPTION_MESSAGE_LIMIT: usize = 80;

/// The kind of a record, and the record it belongs to by its kind and id.
pub(super) type KindAndRoot = (String, Option<(String, String)>);

/// Someone's place in a team: whether they took it, the name and the address they were invited by,
/// and since when it is.
type Membership = (bool, Option<String>, Option<String>, DateTime<Utc>);

/// The kind of the record `record_id`, `row` of `table`, and the record it belongs to: itself,
/// unless its table is about another's. One that does not say whose it is belongs to none, and
/// its entry is on no record's own page.
///
/// A kind that was given another name on the screens keeps the name it had (`apiSingularName`):
/// a rule in the customer's SIEM goes on finding it.
pub(super) fn kind_and_root(
    table: Option<&PgTableDescriptor>,
    table_name: &str,
    record_id: &str,
    row: Option<&Map<String, Value>>,
) -> KindAndRoot {
    let kind = table.map_or(table_name, |it| get_kept_singular_name(it.singular_name));
    let root = match table.and_then(infer_root_resource_column) {
        None => Some((kind, record_id)),
        Some((root_kind, column)) => row
            .and_then(|row| row.get(column)?.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| (get_kept_singular_name(root_kind), id)),
    };
    let root = root.map(|(kind, id)| (kind.to_string(), id.to_string()));
    (kind.to_string(), root)
}

/// Whether `table` has `column`, and somebody may read it.
fn has_readable(table: &PgTableDescriptor, column: &str) -> bool {
    table
        .find_column(column)
        .is_some_and(|it| !it.has_declared_access_control() || !it.read_permissions().is_empty())
}

fn own_name(table: &PgTableDescriptor, row: &Map<String, Value>) -> Option<String> {
    OWN_NAMES
        .iter()
        .filter(|column| has_readable(table, column))
        .filter_map(|column| row.get(*column)?.as_str())
        .find(|name| !name.trim().is_empty())
        .map(str::to_string)
}

/// The columns that name a record of `table`, none where it has a name of its own
/// (`inferResourceNameColumns`).
fn name_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    if OWN_NAMES.iter().any(|it| table.find_column(it).is_some()) {
        return Vec::new();
    }
    let mut listed = NAMED_BY_COLUMNS.iter();
    match listed.find(|(name, _)| *name == table.table_name) {
        Some((_, columns)) => columns.to_vec(),
        None => {
            let mut name_like = NAME_LIKE_COLUMNS.into_iter();
            let found = name_like.find(|column| table.find_column(column).is_some());
            found.into_iter().collect()
        }
    }
}

/// The first line of what a column holds, of as much of it as is read.
fn first_line(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).unwrap_or_default();
    let line = text
        .chars()
        .take(READ_OF_A_COLUMN)
        .take_while(|it| !matches!(it, '\n' | '\r'));
    line.collect::<String>().trim().to_string()
}

/// The name made of what a record without one of its own holds (`getAuditLogResourceName`), one
/// line of at most [`NAME_LIMIT`] characters: an exception by its type and the start of its
/// message, anything else by the first line of each column it is named by.
fn name_from_columns(table: &PgTableDescriptor, row: &Map<String, Value>) -> Option<String> {
    let text = |column: &str| {
        let line = first_line(row.get(column));
        (!line.is_empty() && has_readable(table, column)).then_some(line)
    };
    let name = if table.table_name == EXCEPTION_TABLE {
        exception_name(text("exceptionType"), text("message"))
    } else {
        let texts: Vec<String> = name_columns(table).into_iter().filter_map(text).collect();
        texts.join(": ")
    };
    // The number a project bought for its calls is all that its record is known by.
    let shown = RedactionOptions {
        keep_security_observables: table.table_name == PHONE_NUMBER_TABLE,
    };
    let name = ToolResultSerializer::redact_with_options(&name, shown).text;
    let name = name.trim();
    if name.chars().count() > NAME_LIMIT {
        let start: String = name.chars().take(NAME_LIMIT - 1).collect();
        return Some(format!("{start}\u{2026}"));
    }
    (!name.is_empty()).then(|| name.to_string())
}

/// An exception as OneUptime AI's insights name it: with the ids, addresses and times of one
/// occurrence folded, and secrets hidden. Nothing where it has neither a type nor a message.
fn exception_name(kind: Option<String>, message: Option<String>) -> String {
    if kind.is_none() && message.is_none() {
        return String::new();
    }
    let kind = kind.map(|kind| ToolResultSerializer::redact(&kind).text);
    let message = message.map(|message| sanitize_exception_message(&message));
    build_exception_label(kind.as_deref(), message.as_deref(), EXCEPTION_MESSAGE_LIMIT)
}

/// The relation to the record that names one without a name of its own (`resourceNameRelation`):
/// the one its model says, else the person, else the team, it is about. An entry of a table without
/// an audit log, which says how a member is paged, has the member's id and no name.
fn name_relation(table: &PgTableDescriptor) -> Option<&PgRelationDescriptor> {
    let candidates: &[&str] = match table.table_name {
        "ApiKeyCustomRole" | "TeamCustomRole" => &["customRole"],
        "SecurityPlaybookRun" => &["securityPlaybook"],
        _ if !table.enable_audit_log => &[],
        _ if OWN_NAMES.iter().any(|it| table.find_column(it).is_some()) => &[],
        _ => &["user", "team"],
    };
    candidates.iter().find_map(|name| {
        let mut relations = table.relations().iter();
        relations.find(|it| it.property_name == *name && it.join_column.is_some())
    })
}

/// The name of the record `id` of a project, a person's as the project knows them; none where it
/// is another project's.
async fn name_in_project(
    pool: &PgPool,
    table_name: &str,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    if table_name == USER_TABLE_NAME {
        return person_in_project(pool, id, project_id).await;
    }
    let sql = format!(
        r#"SELECT "name" FROM "{table_name}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
}

/// A person by their name, else their address. Someone only invited to the project is named as
/// the project knows them, by the name typed for them or the address they were invited at, and
/// never by their account (`PendingInviteeProfiles`).
async fn person_in_project(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let account: Option<(Option<String>, String)> = sqlx::query_as(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let (name, email) = account.map_or((None, None), |(name, email)| (name, Some(email)));
    let memberships: Vec<Membership> = sqlx::query_as(
        r#"SELECT "hasAcceptedInvitation", "inviteeName", "inviteeEmail", "createdAt"
           FROM "TeamMember" WHERE "userId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let memberships: Vec<MembershipRecord> = memberships
        .into_iter()
        .map(
            |(accepted, invitee_name, invitee_email, at)| MembershipRecord {
                user_id: id,
                project_id,
                has_accepted_invitation: accepted,
                invitee_name,
                invitee_email,
                created_at: Some(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            },
        )
        .collect();
    let name = match resolve_withheld_profiles(&memberships, None, Some(project_id)).remove(&id) {
        Some(invited) => invited.invitee_name.or(invited.invitee_email),
        None => name.filter(|name| !name.trim().is_empty()),
    };
    Ok(name.or(email))
}

/// What the entries of `project_id` call `row`, a record of `table`: its own name, else one made
/// of what it holds, else the name of the person, the team or the other record it is about. An
/// entry is never lost for want of a name.
pub(super) async fn name_of(
    pool: &PgPool,
    table: &PgTableDescriptor,
    row: &Map<String, Value>,
    project_id: Uuid,
) -> Option<String> {
    if is_personal(table) {
        return None;
    }
    if let Some(name) = own_name(table, row).or_else(|| name_from_columns(table, row)) {
        return Some(name);
    }
    let relation = name_relation(table)?;
    // A deleted record comes with the names of the records it was about.
    let told = row
        .get(relation.property_name)
        .and_then(|record| record.get("name")?.as_str());
    if let Some(name) = told {
        return Some(name.to_string());
    }
    let id = row.get(relation.join_column?)?.as_str()?;
    let id = Uuid::parse_str(id).ok()?;
    let name = name_in_project(pool, relation.target_table, id, project_id).await;
    name.unwrap_or_else(|error| {
        let kind = table.singular_name;
        tracing::warn!(
            "The audit log entry of a {kind} has no name, it could not be read: {error}"
        );
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_table;
    use ou_schema_ir::pg_tables;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What an entry calls `row` of `table`, by what the row holds.
    fn named(table: &str, row: &Value) -> Result<Option<String>, String> {
        let table = find_table(table).ok_or(table)?;
        let row = row.as_object().ok_or("no row")?;
        Ok(own_name(table, row).or_else(|| name_from_columns(table, row)))
    }

    #[test]
    fn a_record_is_named_by_its_own_name_first() -> TestResult {
        let whole = json!({ "title": "Checkout is down", "description": "Since noon" });
        assert_eq!(
            named("Incident", &whole)?.as_deref(),
            Some("Checkout is down")
        );
        let blank = json!({ "name": " ", "description": "A label" });
        assert_eq!(named("Label", &blank)?, None);
        // Nobody may read who a license was sold to, so it names nothing.
        let sold = json!({ "companyName": "Hidden" });
        assert_eq!(named("EnterpriseLicense", &sold)?, None);
        Ok(())
    }

    /// Read by people who may not read exceptions, and exported: without the ids, addresses and
    /// keys a message can hold (#17388).
    #[test]
    fn an_exception_is_named_by_its_type_and_the_start_of_its_message() -> TestResult {
        let exception = |kind: Value, message: Value| {
            named(
                "TelemetryException",
                &json!({ "exceptionType": kind, "message": message }),
            )
        };
        let undefined = "Cannot read properties of undefined (reading 'map')";
        let long = "the order was not saved, ".repeat(20);
        for (kind, message, name) in [
            (
                json!("TypeError"),
                json!(undefined),
                format!("TypeError: {undefined}"),
            ),
            (
                json!("ValueError"),
                json!("ValueError: invalid literal"),
                "ValueError: invalid literal".to_string(),
            ),
            (json!("TimeoutError"), json!(""), "TimeoutError".to_string()),
            (
                Value::Null,
                json!("connect ECONNREFUSED\n    at handler (/srv/app.js:1:1)"),
                "connect ECONNREFUSED".to_string(),
            ),
            (
                json!("Error"),
                json!(long),
                format!("Error: {}\u{2026}", &long[..80]),
            ),
        ] {
            assert_eq!(exception(kind, message)?, Some(name));
        }
        assert_eq!(exception(json!("   "), json!("\n\n"))?, None);

        let told = "order 550e8400-e29b-41d4-a716-446655440000 by ada@example.com from 203.0.113.7 sent Bearer abcdefghijklmnop1234567890";
        for (kind, start) in [
            (json!("AuthError"), "AuthError: order "),
            (Value::Null, "order "),
        ] {
            let name = exception(kind, json!(told))?.ok_or("no name")?;
            assert!(name.starts_with(start), "{name}");
            for hidden in ["550e8400", "ada@", "203.0.113.7", "abcdefghijkl"] {
                assert!(!name.contains(hidden), "{name}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_record_without_a_name_is_named_by_what_it_holds() -> TestResult {
        let cut = format!("{}\u{2026}", "word ".repeat(23) + "word");
        for (table, row, name) in [
            (
                "DataPipeline",
                json!({ "jobNamespace": "airflow", "jobName": "daily_etl\nsecond line" }),
                "airflow: daily_etl",
            ),
            (
                "DataPipeline",
                json!({ "jobNamespace": "airflow", "jobName": "hourly_etl" }),
                "airflow: hourly_etl",
            ),
            (
                "DataSecurityComplianceSetting",
                json!({ "framework": "GDPR", "requirement": "Retention", "namespace": null, "objectKind": "table", "objectName": "orders" }),
                "GDPR: Retention: table: orders",
            ),
            (
                "SecurityUserErasureRequest",
                json!({ "reference": "ER-2041" }),
                "ER-2041",
            ),
            (
                "ServiceAINote",
                json!({ "note": "Restart it at night\nOnly then" }),
                "Restart it at night",
            ),
            ("SecurityBlock", json!({ "value": "AS64500" }), "AS64500"),
            (
                "RunbookExecution",
                json!({ "runbookNameSnapshot": "Restart the API" }),
                "Restart the API",
            ),
            (
                "IncidentNoteTemplate",
                json!({ "templateName": "Handover" }),
                "Handover",
            ),
            (
                "StatusPageDomain",
                json!({ "fullDomain": "status.example.com" }),
                "status.example.com",
            ),
            // The number itself, and still no secret beside it.
            (
                "IncomingCallPolicyPhoneNumber",
                json!({ "phoneNumber": "+14155550102 password=hunter2-secret-value" }),
                "+14155550102 password=[redacted]",
            ),
            (
                "RunbookExecution",
                json!({ "runbookNameSnapshot": "Call +44 20 7946 0958" }),
                "Call [redacted-phone]",
            ),
            ("ServiceAINote", json!({ "note": "word ".repeat(60) }), &cut),
        ] {
            assert_eq!(named(table, &row)?.as_deref(), Some(name), "{table}");
        }
        assert_eq!(cut.chars().count(), NAME_LIMIT);
        assert_eq!(named("RunbookExecution", &json!({}))?, None);
        Ok(())
    }

    /// A kind that was renamed on the screens is stored under the name it had, so that a rule in
    /// the customer's SIEM goes on finding it (#17388).
    #[test]
    fn a_renamed_kind_keeps_its_name_in_the_log() -> TestResult {
        let mut renamed = Vec::new();
        let audited = pg_tables().iter().filter(|table| table.enable_audit_log);
        for table in audited {
            let kept = get_kept_singular_name(table.singular_name);
            let column = infer_root_resource_column(table).map(|(_, column)| column);
            let row = column.map(|column| (column.to_string(), json!("parent")));
            let row = Map::from_iter(row);
            let (kind, root) = kind_and_root(Some(table), table.table_name, "record", Some(&row));
            assert_eq!(kind, kept);
            let (root_kind, root_id) = root.ok_or(table.table_name)?;
            let root_table = pg_tables().iter().find(|it| {
                it.enable_audit_log && get_kept_singular_name(it.singular_name) == root_kind
            });
            assert!(root_table.is_some(), "{}: {root_kind}", table.table_name);
            let belongs_to_itself = (kind, "record".to_string());
            if column.is_none() {
                assert_eq!((root_kind, root_id), belongs_to_itself);
            } else {
                assert_eq!(root_id, "parent");
            }
            if kept != table.singular_name {
                renamed.push((table.table_name, kept));
            }
        }
        for kind in [
            ("DockerSwarmCluster", "DockerSwarm Cluster"),
            (
                "DockerSwarmClusterLabelRule",
                "DockerSwarm Cluster Label Rule",
            ),
            (
                "DockerSwarmClusterOwnerRule",
                "DockerSwarm Cluster Owner Rule",
            ),
            (
                "DockerSwarmClusterOwnerTeam",
                "DockerSwarm Cluster Team Owner",
            ),
            (
                "DockerSwarmClusterOwnerUser",
                "DockerSwarm Cluster User Owner",
            ),
            (
                "OnCallDutyPolicyEscalationRuleSchedule",
                "Schedule's On-Call Duty Escalation Rule",
            ),
            (
                "OnCallDutyPolicyEscalationRuleTeam",
                "Team On-Call Duty Escalation Rule",
            ),
            (
                "OnCallDutyPolicyEscalationRuleUser",
                "User's On-Call Duty Escalation Rule",
            ),
            ("OnCallDutyPolicyOwnerTeam", "OnCallDutyPolicy Team Owner"),
            ("OnCallDutyPolicyOwnerUser", "OnCallDutyPolicy User Owner"),
            ("OnCallDutyPolicySchedule", "On-Call Policy Schedule"),
            ("ScheduledMaintenance", "Scheduled Maintenance Event"),
            (
                "ScheduledMaintenanceInternalNote",
                "Scheduled Event Internal Note",
            ),
            (
                "ScheduledMaintenancePublicNote",
                "Scheduled Event Public Note",
            ),
            ("TelemetryIngestionKey", "Telemetry Ingestion Key"),
        ] {
            assert!(renamed.contains(&kind), "{kind:?} is not in {renamed:?}");
        }
        Ok(())
    }

    /// Its entry is in the project's log, and on no record's own page.
    #[test]
    fn a_child_that_does_not_say_whose_it_is_belongs_to_nothing() {
        let table = find_table("MonitorStatusTimeline");
        let of = |row: Option<Value>| {
            let row = row.and_then(|row| row.as_object().cloned());
            kind_and_root(table, "MonitorStatusTimeline", "t1", row.as_ref()).1
        };
        let monitor = Some(("Monitor".to_string(), "m1".to_string()));
        assert_eq!(of(Some(json!({ "monitorId": "m1" }))), monitor);
        assert_eq!(of(Some(json!({ "monitorId": "" }))), None);
        assert_eq!(of(None), None);
        // A table no model describes is called by its name.
        let unknown = kind_and_root(None, "Unknown", "u1", None);
        let itself = Some(("Unknown".to_string(), "u1".to_string()));
        assert_eq!(unknown, ("Unknown".to_string(), itself));
    }

    /// Whom the entries of a project are about: the ids a record names them by.
    struct Project {
        id: Uuid,
        alice: Uuid,
        invited: Uuid,
        team: Uuid,
        role: Uuid,
        playbook: Uuid,
    }

    /// A project with Alice in it, somebody it only invited, a team, a role and a playbook.
    async fn project(pool: &PgPool) -> Result<Project, sqlx::Error> {
        let [id, alice, invited, team, role, playbook] = [(); 6].map(|()| Uuid::new_v4());
        for (sql, ids) in [
            (
                r#"INSERT INTO "Project" (_id, version, name, slug)
                   VALUES ($1, 1, 'Shop', $1::text)"#,
                vec![id],
            ),
            (
                r#"INSERT INTO "User" (_id, version, name, email, slug)
                   VALUES ($1, 1, 'Alice', $1 || '@example.com', $1::text),
                          ($2, 1, 'Known Elsewhere', $2 || '@example.com', $2::text)"#,
                vec![alice, invited],
            ),
            (
                r#"INSERT INTO "TeamMember"
                       (_id, version, "projectId", "userId", "hasAcceptedInvitation", "inviteeEmail")
                   VALUES (gen_random_uuid(), 1, $1, $2, true, NULL),
                          (gen_random_uuid(), 1, $1, $3, false, 'invited@example.com')"#,
                vec![id, alice, invited],
            ),
            (
                r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
                   VALUES ($2, 1, $1, 'Night', $2::text)"#,
                vec![id, team],
            ),
            (
                r#"INSERT INTO "CustomRole" (_id, version, "projectId", name, slug)
                   VALUES ($2, 1, $1, 'Auditor', $2::text)"#,
                vec![id, role],
            ),
            (
                r#"INSERT INTO "SecurityPlaybook" (_id, version, "projectId", name)
                   VALUES ($2, 1, $1, 'Contain the host')"#,
                vec![id, playbook],
            ),
        ] {
            let mut query = sqlx::query(sql);
            for id in ids {
                query = query.bind(id);
            }
            query.execute(pool).await?;
        }
        Ok(Project {
            id,
            alice,
            invited,
            team,
            role,
            playbook,
        })
    }

    /// 107 kinds of records have no name, and are called by the person, the team or the other
    /// record they are about: who was invited, who may do what, who owns a monitor (#17004).
    #[tokio::test]
    async fn a_record_about_somebody_is_called_by_their_name() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let shop = project(&pool).await?;
        let of = |user: Uuid| {
            let ids = [
                ("userId", user),
                ("teamId", shop.team),
                ("customRoleId", shop.role),
                ("securityPlaybookId", shop.playbook),
            ];
            Map::from_iter(ids.map(|(column, id)| (column.to_string(), json!(id.to_string()))))
        };
        let row = of(shop.alice);
        let mut called = Vec::new();
        for table in pg_tables().iter().filter(|table| table.enable_audit_log) {
            let has_a_name = OWN_NAMES.iter().any(|it| table.find_column(it).is_some());
            let name = match table.table_name {
                "ApiKeyCustomRole" | "TeamCustomRole" => "Auditor",
                "SecurityPlaybookRun" => "Contain the host",
                "OnCallDutyPolicyEscalationRuleTeam"
                | "TeamComplianceSetting"
                | "TeamPermission"
                | "TelemetryIngestionTeamLabelBudget" => "Night",
                "IncidentEpisodeRoleMember"
                | "IncidentMember"
                | "OnCallDutyPolicyEscalationRuleUser"
                | "OnCallDutyPolicyScheduleLayerUser"
                | "ProjectUserProfile"
                | "TeamMember" => "Alice",
                name if name.ends_with("OwnerUser") => "Alice",
                name if name.ends_with("OwnerTeam") || name.ends_with("OwningTeam") => "Night",
                _ if has_a_name => "",
                _ => continue,
            };
            let named = name_of(&pool, table, &row, shop.id).await;
            assert_eq!(named.unwrap_or_default(), name, "{}", table.table_name);
            called.extend((!name.is_empty()).then_some(table.table_name));
        }
        assert!(called.len() >= 107, "only {called:?}");

        // Somebody the project only invited is called what it knows of them.
        let member = find_table("TeamMember").ok_or("no such table")?;
        let invited = name_of(&pool, member, &of(shop.invited), shop.id).await;
        assert_eq!(invited.as_deref(), Some("invited@example.com"));
        // Another project's team, and one that is gone, have no name here.
        let permission = find_table("TeamPermission").ok_or("no such table")?;
        let elsewhere = project(&pool).await?;
        assert_eq!(name_of(&pool, permission, &row, elsewhere.id).await, None);
        sqlx::query(r#"UPDATE "Team" SET "deletedAt" = now() WHERE _id = $1"#)
            .bind(shop.team)
            .execute(&pool)
            .await?;
        assert_eq!(name_of(&pool, permission, &row, shop.id).await, None);
        // What came with a deleted record needs no reading, and nothing is lost where the database
        // does not answer.
        let mut told = row.clone();
        told.insert("team".to_string(), json!({ "name": "Night" }));
        pool.close().await;
        let name = name_of(&pool, permission, &told, shop.id).await;
        assert_eq!(name.as_deref(), Some("Night"));
        assert_eq!(name_of(&pool, permission, &row, shop.id).await, None);
        Ok(())
    }
}
