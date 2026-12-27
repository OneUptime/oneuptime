//! Incidents' hooks.

use crate::common::{member, row, service, TestResult, PROJECT, USER_A, USER_B};
use chrono::{DateTime, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, DeleteBy, HookContext, InteractionProps, PgHookRegistry};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, NOT_A_PROJECT_MEMBER_ROLE_MESSAGE,
    PRIMARY_ROLE_TAKES_ONE_MESSAGE,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const STATE: &str = "a1a1a1a1-1111-4111-8111-111111111111";
const SEVERITY: &str = "a2a2a2a2-2222-4222-8222-222222222222";
const INCIDENT: &str = "a3a3a3a3-3333-4333-8333-333333333333";
const ROLE: &str = "a4a4a4a4-4444-4444-8444-444444444444";
/// A role that takes notes, which the project may delete.
const SCRIBE: &str = "a5a5a5a5-5555-4555-8555-555555555555";
/// A role incident management requires.
const RESPONDER: &str = "a6a6a6a6-6666-4666-8666-666666666666";

/// An incident of the project, a role on its incidents, and its people: Ada, who accepted
/// her invitation, and Bo, who has not yet.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version") VALUES ('{STATE}', '{PROJECT}', 'Identified', 'identified', '#FF0000', 1, true, 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version") VALUES ('{SEVERITY}', '{PROJECT}', 'Sev 1', 'sev-1', '#FF0000', 1, 1)"#
        ),
        format!(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "version") VALUES ('{INCIDENT}', '{PROJECT}', 'Checkout is down', 'checkout-is-down', '{STATE}', '{SEVERITY}', 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentRole" ("_id", "projectId", "name", "slug", "color", "isPrimaryRole", "version") VALUES ('{ROLE}', '{PROJECT}', 'Commander', 'commander', '#0000FF', true, 1)"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" ("projectId", "userId", "hasAcceptedInvitation", "version") VALUES ('{PROJECT}', '{USER_A}', true, 1), ('{PROJECT}', '{USER_B}', false, 1)"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// `IncidentInternalNoteService.onBeforeCreate`: a note is filed at the time it is written,
/// unless the create says when it was posted. `IncidentMemberService.onBeforeCreate`: a role
/// is held by a member of the project who accepted their invitation, once.
#[tokio::test]
async fn notes_are_filed_when_written_and_roles_go_to_members_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = service(&pool)?;
    let refused = |message: &str| Err::<(), _>(DbError::BadData(message.to_string()));

    // A note without a time is filed when it is written; one with a time keeps it.
    let notes = find_table("IncidentInternalNote").ok_or("no table")?;
    let posted_at = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, DateTime<Utc>>(
                r#"SELECT "postedAt" FROM "IncidentInternalNote" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let id_of = |record: &serde_json::Map<String, serde_json::Value>| {
        Uuid::parse_str(record["_id"].as_str().unwrap_or_default())
    };
    let before = Utc::now();
    let written = service
        .create(
            notes,
            row(json!({"incidentId": INCIDENT, "note": "Looking"})),
            &member(USER_A),
            vec![],
        )
        .await?;
    let filed = posted_at(id_of(&written.record)?).await?;
    assert!(before <= filed && filed <= Utc::now(), "{filed}");
    let chosen = service
        .create(
            notes,
            row(json!({"incidentId": INCIDENT, "note": "Saved from Slack", "postedAt": "2026-01-05T10:00:00.000Z"})),
            &member(USER_A),
            vec![],
        )
        .await?;
    assert_eq!(
        posted_at(id_of(&chosen.record)?).await?.to_rfc3339(),
        "2026-01-05T10:00:00+00:00"
    );

    // A role names its incident, its person and itself.
    let members = find_table("IncidentMember").ok_or("no table")?;
    let mut root_in_project = InteractionProps::root();
    root_in_project.tenant_id = Some(PROJECT.to_string());
    let full = json!({"incidentId": INCIDENT, "userId": USER_A, "incidentRoleId": ROLE});
    for (column, title) in [
        ("incidentId", "Incident ID"),
        ("userId", "User ID"),
        ("incidentRoleId", "Incident Role ID"),
    ] {
        let mut data = row(full.clone());
        data.remove(column);
        assert_eq!(
            service
                .create(members, data, &root_in_project, vec![])
                .await
                .map(drop),
            refused(&format!(
                "{column} is required. Fill in {title}, then try again."
            ))
        );
    }

    // Only somebody who accepted their invitation to the project holds a role on its
    // incidents.
    assert_eq!(
        service
            .create(
                members,
                row(json!({"incidentId": INCIDENT, "userId": USER_B, "incidentRoleId": ROLE})),
                &member(USER_A),
                vec![],
            )
            .await
            .map(drop),
        refused(NOT_A_PROJECT_MEMBER_ROLE_MESSAGE)
    );

    // And holds it once.
    service
        .create(members, row(full.clone()), &member(USER_A), vec![])
        .await?;
    assert_eq!(
        service
            .create(members, row(full), &member(USER_A), vec![])
            .await
            .map(drop),
        refused("This user is already assigned to this role for this incident")
    );

    // `IncidentRoleService.onBeforeCreate`: a primary role takes one person.
    let roles = find_table("IncidentRole").ok_or("no table")?;
    let role = |name: &str, many: bool| {
        row(
            json!({"projectId": PROJECT, "name": name, "color": "#00FF00", "isPrimaryRole": true, "canAssignMultipleUsers": many}),
        )
    };
    let root = InteractionProps::root();
    assert_eq!(
        service
            .create(roles, role("Leads", true), &root, vec![])
            .await
            .map(drop),
        refused(PRIMARY_ROLE_TAKES_ONE_MESSAGE)
    );
    service
        .create(roles, role("Lead", false), &root, vec![])
        .await?;
    Ok(())
}

/// `OnCallDutyPolicyService.onBeforeCreate` hands on when the policy's feed starts, and the
/// policy is written.
#[tokio::test]
async fn a_policy_is_written_with_its_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let service = service(&pool)?;
    let policies = find_table("OnCallDutyPolicy").ok_or("no table")?;
    let created = service
        .create(
            policies,
            row(json!({"name": "Primary"})),
            &member(USER_A),
            vec![],
        )
        .await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    let name: String =
        sqlx::query_scalar(r#"SELECT "name" FROM "OnCallDutyPolicy" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(name, "Primary");
    Ok(())
}

const ACKNOWLEDGED: &str = "a5a5a5a5-5555-4555-8555-555555555555";
const RESOLVED: &str = "a6a6a6a6-6666-4666-8666-666666666666";
const RULE: &str = "a7a7a7a7-7777-4777-8777-777777777777";

/// `IncidentSlaService.onBeforeCreate`: an SLA added to an incident without its start starts
/// as the rule and the incident's timeline so far have it - when the incident was declared,
/// its deadlines from the rule's minutes, when it was answered, and how it stands now; one
/// that names its start keeps it, and nothing else is filled in.
#[tokio::test]
async fn an_sla_added_by_hand_starts_from_its_rule_and_the_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let statements = [
        format!(
            r#"UPDATE "Incident" SET "declaredAt" = '2026-01-05T10:00:00Z' WHERE "_id" = '{INCIDENT}'"#
        ),
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isAcknowledgedState", "version") VALUES ('{ACKNOWLEDGED}', '{PROJECT}', 'Acknowledged', 'acknowledged', '#FFFF00', 2, true, 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isResolvedState", "version") VALUES ('{RESOLVED}', '{PROJECT}', 'Resolved', 'resolved', '#00FF00', 3, true, 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentStateTimeline" ("projectId", "incidentId", "incidentStateId", "startsAt", "version") VALUES ('{PROJECT}', '{INCIDENT}', '{STATE}', '2026-01-05T10:00:00Z', 1), ('{PROJECT}', '{INCIDENT}', '{ACKNOWLEDGED}', '2026-01-05T10:10:00Z', 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSlaRule" ("_id", "projectId", "name", "responseTimeInMinutes", "resolutionTimeInMinutes", "version") VALUES ('{RULE}', '{PROJECT}', 'Sev 1 SLA', 15, 60, 1)"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = service(&pool)?;
    let slas = find_table("IncidentSla").ok_or("no table")?;
    type Sla = (
        DateTime<Utc>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<String>,
    );
    let stored = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, Sla>(
                r#"SELECT "slaStartedAt", "responseDeadline", "resolutionDeadline", "respondedAt", "status" FROM "IncidentSla" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc));

    let created = service
        .create(
            slas,
            row(
                json!({"incidentId": INCIDENT, "incident": {"_id": INCIDENT}, "incidentSlaRule": {"_id": RULE}, "incidentSlaRuleId": RULE}),
            ),
            &member(USER_A),
            vec![],
        )
        .await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    assert_eq!(
        stored(id).await?,
        (
            at("2026-01-05T10:00:00Z")?,
            Some(at("2026-01-05T10:15:00Z")?),
            Some(at("2026-01-05T11:00:00Z")?),
            Some(at("2026-01-05T10:10:00Z")?),
            Some("Resolution Breached".to_string())
        )
    );

    // The start is OneUptime's to write: a person's create that names one has it worked out
    // all the same, and OneUptime's own SLA (createSlaForIncident) keeps the one it names.
    let named = row(
        json!({"incidentId": INCIDENT, "incidentSlaRuleId": RULE, "slaStartedAt": "2026-01-06T00:00:00Z"}),
    );
    let by_person = service
        .create(slas, named.clone(), &member(USER_A), vec![])
        .await?;
    let id = Uuid::parse_str(by_person.record["_id"].as_str().ok_or("no _id")?)?;
    assert_eq!(stored(id).await?.0, at("2026-01-05T10:00:00Z")?);
    let mut own = named;
    own.insert("projectId".to_string(), json!(PROJECT));
    let named = service
        .create(slas, own, &InteractionProps::root(), vec![])
        .await?;
    let id = Uuid::parse_str(named.record["_id"].as_str().ok_or("no _id")?)?;
    let (started, response, resolution, responded, _) = stored(id).await?;
    assert_eq!(
        (started, response, resolution, responded),
        (at("2026-01-06T00:00:00Z")?, None, None, None)
    );

    // The incident's two names must agree.
    assert_eq!(
        service
            .create(
                slas,
                row(json!({"incidentId": INCIDENT, "incident": null, "incidentSlaRuleId": RULE})),
                &member(USER_A),
                vec![],
            )
            .await
            .map(drop),
        Err(DbError::BadData("Conflicting incident references were provided. incidentId and incident are names for the same field and must hold the same value: send only one of them, or the same id in each.".to_string()))
    );

    // A rule that is not the project's is refused before the hook reads it, by the check of
    // the records a write names (ProjectReferencesService).
    let unknown_rule = Uuid::new_v4().to_string();
    assert!(service
        .create(
            slas,
            row(json!({"incidentId": INCIDENT, "incidentSlaRuleId": unknown_rule})),
            &member(USER_A),
            vec![],
        )
        .await
        .is_err());
    let count: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "IncidentSla""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 3);

    // One gone by the time the hook reads it fills nothing in, as Node's fillInFromRule
    // leaves it: the create goes on to fail, or not, on what it lacks.
    let mut registry = PgHookRegistry::new();
    register_model_hooks(&mut registry, &IncidentsHookDeps::default())?;
    let hooks = registry.get("IncidentSla").ok_or("no SLA hooks")?;
    let data = row(json!({"incidentId": INCIDENT, "incidentSlaRuleId": unknown_rule}));
    let on_create = hooks
        .on_before_create(
            HookContext {
                service: &service,
                table: slas,
            },
            CreateBy::new(data.clone(), member(USER_A)),
        )
        .await?;
    assert_eq!(on_create.create_by.data, data);
    Ok(())
}

/// `IncidentRoleService.onBeforeUpdate` and `onBeforeDelete`: the primary role never takes
/// several people and is never archived, and a role incident management requires is never
/// deleted.
#[tokio::test]
async fn a_role_is_changed_and_deleted_only_as_node_lets_it_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentRole" ("_id", "projectId", "name", "slug", "color", "isPrimaryRole", "isDeleteable", "version") VALUES
        ('{SCRIBE}', '{PROJECT}', 'Scribe', 'scribe', '#0000FF', false, true, 1),
        ('{RESPONDER}', '{PROJECT}', 'Responder', 'responder', '#0000FF', false, false, 1)"#
    )))
    .execute(&pool)
    .await?;
    let service = service(&pool)?;
    let roles = find_table("IncidentRole").ok_or("no table")?;
    let ada = member(USER_A);
    let refused = |message: &str| Err(DbError::BadData(message.to_string()));
    let id = |text: &str| Uuid::parse_str(text);

    let many = row(json!({"canAssignMultipleUsers": true}));
    assert_eq!(
        service
            .update_one_by_id(roles, id(ROLE)?, many.clone(), None, &ada)
            .await
            .map(drop),
        refused(PRIMARY_ROLE_TAKES_ONE_MESSAGE)
    );
    service
        .update_one_by_id(roles, id(SCRIBE)?, many, None, &ada)
        .await?;

    let archive = row(json!({"isArchived": true}));
    assert_eq!(
        service
            .update_one_by_id(roles, id(ROLE)?, archive, None, &ada)
            .await
            .map(drop),
        refused("\"Commander\": Every incident needs someone in charge, so this role can't be archived.")
    );
    let archived_lead = row(
        json!({"projectId": PROJECT, "name": "Lead", "color": "#00FF00", "isPrimaryRole": true, "isArchived": true}),
    );
    assert_eq!(
        service
            .create(roles, archived_lead, &ada, vec![])
            .await
            .map(drop),
        refused(
            "\"Lead\": Every incident needs someone in charge, so this role can't be archived."
        )
    );

    let delete = |role: &str| DeleteBy::new(row(json!({"_id": role})), ada.clone());
    assert_eq!(
        service.delete_by(roles, delete(RESPONDER)).await.map(drop),
        refused("Responder role cannot be deleted because it is a required role for incident management.")
    );
    assert_eq!(service.delete_by(roles, delete(SCRIBE)).await, Ok(1));
    Ok(())
}
