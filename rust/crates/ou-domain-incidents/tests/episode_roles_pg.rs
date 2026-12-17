//! The roles people hold on an incident episode (`IncidentEpisodeRoleMember`, #14522), written
//! through the service every write of the Dashboard and the API runs through, by a project owner,
//! over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without
//! it): a role given, handed on, moved or taken off on the episode is the same on each of its
//! incidents; a Reassign or a move to a role the episode has already is refused in Node's words;
//! whoever holds the role now is invited to the episode's channels; and the roles a grouping rule
//! gives on the episode it opens are given the same way.

use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageOfMany,
    WorkspaceMessaging, WorkspaceMessagingRelay, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel,
};
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, ALREADY_HOLDS_EPISODE_ROLE_MESSAGE,
    ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE, EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE,
    REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE,
};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
const BO: &str = "a0000000-0000-4000-8000-000000000002";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
const RESPONDER: &str = "44444444-4444-4444-8444-444444444441";
const COMMANDER: &str = "44444444-4444-4444-8444-444444444442";
const STATE: &str = "55555555-5555-4555-8555-555555555551";
const SEVERITY: &str = "55555555-5555-4555-8555-555555555552";
const EPISODE: &str = "66666666-6666-4666-8666-666666666666";
const FIRST: &str = "77777777-7777-4777-8777-777777777771";
const SECOND: &str = "77777777-7777-4777-8777-777777777772";

/// What the hooks asked of the workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    InviteUsers(String, Vec<String>, WorkspaceInviteReason),
    RefreshTopic(String),
}

#[derive(Debug, Default)]
struct Recorder {
    asked: Mutex<Vec<Asked>>,
}

#[async_trait]
impl WorkspaceMessaging for Recorder {
    async fn open_record_channels(
        &self,
        _r: &WorkspaceRecord,
        _n: &WorkspaceChannelNameSource,
        _p: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }
    async fn open_channels_for_rules_that_now_match(
        &self,
        _r: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }
    async fn note_members_not_added(&self, _r: &WorkspaceRecord, _m: &[ChannelMembersNotAdded]) {}
    async fn post_message(&self, _m: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        Vec::new()
    }
    async fn post_messages_together(&self, _m: &[WorkspaceMessageOfMany]) {}
    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        assert_eq!(record.event_type, WorkspaceEventType::IncidentEpisode);
        self.asked.lock().push(Asked::InviteUsers(
            record.id.clone(),
            user_ids.to_vec(),
            reason,
        ));
    }
    async fn invite_teams(&self, _r: &WorkspaceRecord, _t: &[String]) {}
    async fn archive_record_channels(&self, _r: &WorkspaceRecord, _m: &str) {}
    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        assert_eq!(record.event_type, WorkspaceEventType::IncidentEpisode);
        self.asked
            .lock()
            .push(Asked::RefreshTopic(record.id.clone()));
    }
    async fn refresh_announcement_card(&self, _r: &WorkspaceRecord) {}
    fn refresh_on_call_policy_run_message(&self, _id: &str) {}
    async fn post_playbook_approval(&self, _a: &PlaybookApproval) -> usize {
        0
    }
    async fn refresh_playbook_approvals(&self, _p: &str, _r: &str) {}
}

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("missing table {name}").into())
}

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn execute(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// The project, its members Ada and Bo, its roles, and an episode of two incidents.
async fn seed(pool: &PgPool) -> TestResult {
    let mut statements = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"IncidentRole\" (_id, version, \"projectId\", name, slug, color) VALUES ('{RESPONDER}', 1, '{PROJECT}', 'Responder', 'responder', '#000000')"),
        format!("INSERT INTO \"IncidentRole\" (_id, version, \"projectId\", name, slug, color, \"canAssignMultipleUsers\") VALUES ('{COMMANDER}', 1, '{PROJECT}', 'Scribe', 'scribe', '#000000', true)"),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\", \"isCreatedState\") VALUES ('{STATE}', 1, '{PROJECT}', 'Created', 'created', '#ff0000', 1, true)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Sev 1', 'sev-1', '#ff0000', 1)"),
        format!("INSERT INTO \"IncidentEpisode\" (_id, version, \"projectId\", title, \"currentIncidentStateId\") VALUES ('{EPISODE}', 1, '{PROJECT}', 'Checkout down', '{STATE}')"),
    ];
    for (user, name) in [(ADA, "Ada"), (BO, "Bo")] {
        statements.push(format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{user}', 1, '{name}', '{name}@example.com', '{name}')"));
        statements.push(format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{user}', true)"));
    }
    for (incident, slug) in [(FIRST, "first"), (SECOND, "second")] {
        statements.push(format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\") VALUES ('{incident}', 1, '{PROJECT}', 'Checkout {slug}', '{slug}', '{STATE}', '{SEVERITY}')"));
        statements.push(format!("INSERT INTO \"IncidentEpisodeMember\" (version, \"projectId\", \"incidentEpisodeId\", \"incidentId\") VALUES (1, '{PROJECT}', '{EPISODE}', '{incident}')"));
    }
    for sql in statements {
        execute(pool, &sql).await?;
    }
    Ok(())
}

fn service(pool: &PgPool, recorder: &Arc<Recorder>) -> TestResult<PgService> {
    let relay = WorkspaceMessagingRelay::new();
    relay.fill(Arc::clone(recorder) as Arc<dyn WorkspaceMessaging>);
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_workspace_messaging(relay);
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Bo, the project's owner, as a request of theirs is made.
fn bo() -> InteractionProps {
    let mut props = InteractionProps::for_user(BO, Some(PROJECT));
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

async fn give_role(service: &PgService, user: &str, role: &str) -> TestResult<String> {
    let created = service
        .create(
            table("IncidentEpisodeRoleMember")?,
            obj(json!({"incidentEpisodeId": EPISODE, "userId": user, "incidentRoleId": role, "projectId": PROJECT})),
            &bo(),
            Vec::new(),
        )
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string())
}

async fn change_role(service: &PgService, query: Value, data: Value) -> Result<u64, DbError> {
    let table = find_table("IncidentEpisodeRoleMember")
        .ok_or_else(|| DbError::Database("no table".to_string()))?;
    service
        .update_by(table, UpdateBy::new(obj(query), obj(data), bo()))
        .await
}

/// Each incident's roles, as (incident, person, role), sorted, with who gave each.
async fn incident_roles(
    pool: &PgPool,
) -> TestResult<Vec<(String, String, String, Option<String>)>> {
    let rows = sqlx::query(
        r#"SELECT "incidentId"::text AS incident, "userId"::text AS person, "incidentRoleId"::text AS role, "createdByUserId"::text AS by FROM "IncidentMember" WHERE "deletedAt" IS NULL ORDER BY 1, 2, 3"#,
    )
    .fetch_all(pool)
    .await?;
    let mut found = Vec::new();
    for row in rows {
        found.push((
            row.try_get("incident")?,
            row.try_get("person")?,
            row.try_get("role")?,
            row.try_get("by")?,
        ));
    }
    Ok(found)
}

fn on_both(person: &str, role: &str) -> Vec<(String, String, String)> {
    vec![
        (FIRST.to_string(), person.to_string(), role.to_string()),
        (SECOND.to_string(), person.to_string(), role.to_string()),
    ]
}

fn without_by(
    rows: Vec<(String, String, String, Option<String>)>,
) -> Vec<(String, String, String)> {
    rows.into_iter().map(|(i, p, r, _)| (i, p, r)).collect()
}

async fn wait_for(recorder: &Recorder, count: usize) -> Vec<Asked> {
    for _ in 0..100 {
        let asked = recorder.asked.lock().clone();
        if asked.len() >= count {
            return asked;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    recorder.asked.lock().clone()
}

#[tokio::test]
async fn an_episode_s_roles_are_its_incidents_roles_as_node_kept_them() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;

    // Given on the episode: given on each incident, by Bo; Ada invited, the topic set again.
    let first = give_role(&service, ADA, RESPONDER).await?;
    let given = incident_roles(&pool).await?;
    assert_eq!(without_by(given.clone()), on_both(ADA, RESPONDER));
    assert!(
        given.iter().all(|(_, _, _, by)| by.as_deref() == Some(BO)),
        "{given:?}"
    );
    let mut asked = wait_for(&recorder, 2).await;
    asked.sort_by_key(|asked| format!("{asked:?}"));
    assert_eq!(
        asked,
        vec![
            Asked::InviteUsers(
                EPISODE.to_string(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles
            ),
            Asked::RefreshTopic(EPISODE.to_string()),
        ]
    );

    // Handed to Bo (Reassign): handed on in each incident.
    assert_eq!(
        change_role(&service, json!({"_id": first}), json!({"userId": BO})).await?,
        1
    );
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        on_both(BO, RESPONDER)
    );

    // Ada given it again; handing hers to Bo, who holds it, is refused.
    let second = give_role(&service, ADA, RESPONDER).await?;
    let refused = change_role(&service, json!({"_id": second}), json!({"userId": BO})).await;
    assert_eq!(
        refused,
        Err(DbError::BadData(
            ALREADY_HOLDS_EPISODE_ROLE_MESSAGE.to_string()
        ))
    );
    // So is a Reassign to nobody, and one of many rows.
    let refused = change_role(&service, json!({"_id": second}), json!({"userId": null})).await;
    assert_eq!(
        refused,
        Err(DbError::BadData(
            EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE.to_string()
        ))
    );
    let refused = change_role(
        &service,
        json!({"incidentEpisodeId": EPISODE}),
        json!({"userId": ADA}),
    )
    .await;
    assert_eq!(
        refused,
        Err(DbError::BadData(
            REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE.to_string()
        ))
    );

    // Ada moved to the other role: moved in each incident.
    assert_eq!(
        change_role(
            &service,
            json!({"_id": second}),
            json!({"incidentRoleId": COMMANDER})
        )
        .await?,
        1
    );
    let mut expected = on_both(ADA, COMMANDER);
    expected.extend(on_both(BO, RESPONDER));
    expected.sort();
    assert_eq!(without_by(incident_roles(&pool).await?), expected);
    // Moving Bo to the role he would then hold twice is refused.
    let third = give_role(&service, BO, COMMANDER).await?;
    let refused = change_role(
        &service,
        json!({"_id": first}),
        json!({"incidentRoleId": COMMANDER}),
    )
    .await;
    assert_eq!(
        refused,
        Err(DbError::BadData(
            ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE.to_string()
        ))
    );

    // Taken off the episode: taken off each incident.
    let episode_roles = find_table("IncidentEpisodeRoleMember").ok_or("no table")?;
    for id in [&first, &third] {
        let query = obj(json!({"_id": id}));
        assert_eq!(
            service
                .delete_by(episode_roles, DeleteBy::new(query, bo()))
                .await?,
            1
        );
    }
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        on_both(ADA, COMMANDER)
    );
    Ok(())
}

#[tokio::test]
async fn only_the_hook_says_what_an_update_changes_never_the_request() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let first = give_role(&service, ADA, RESPONDER).await?;
    wait_for(&recorder, 2).await;
    recorder.asked.lock().clear();

    // An edit of the row's notes, whose request also carries the change a Reassign to Bo would
    // make, where the hook keeps it between the checks and the write: only the notes change.
    let table = find_table("IncidentEpisodeRoleMember").ok_or("no table")?;
    let mut update_by = UpdateBy::new(
        obj(json!({"_id": first})),
        obj(json!({"notes": "Paged at 09:00"})),
        bo(),
    );
    update_by.misc_data_props = obj(json!({
        "__incidentEpisodeRoleChange": {
            "memberId": first,
            "episodeId": EPISODE,
            "projectId": PROJECT,
            "fromUserId": ADA,
            "toUserId": BO,
            "fromRoleId": RESPONDER,
            "toRoleId": RESPONDER,
        }
    }));
    assert_eq!(service.update_by(table, update_by).await?, 1);
    let notes: Option<String> =
        sqlx::query_scalar(r#"SELECT notes FROM "IncidentEpisodeRoleMember" WHERE _id = $1::uuid"#)
            .bind(&first)
            .fetch_one(&pool)
            .await?;
    assert_eq!(notes.as_deref(), Some("Paged at 09:00"));
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        on_both(ADA, RESPONDER)
    );
    // Nobody is invited for it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(recorder.asked.lock().clone(), Vec::new());
    Ok(())
}

#[tokio::test]
async fn a_grouping_rule_s_roles_reach_the_episode_it_opens_and_its_incident() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    // Cy has left the project, and the rule names them still.
    let cy = "a0000000-0000-4000-8000-000000000003";
    execute(
        &pool,
        &format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{cy}', 1, 'Cy', 'cy@example.com', 'cy')"),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled", "episodeMemberRoleAssignments")
           VALUES ('88888888-8888-4888-8888-888888888888', 1, $1::uuid, 'Everything', 1, TRUE, $2)"#,
    )
    .bind(PROJECT)
    .bind(json!([
        {"userId": ADA, "incidentRoleId": RESPONDER},
        {"userId": cy, "incidentRoleId": RESPONDER},
        {"userId": BO},
    ]))
    .execute(&pool)
    .await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;

    let incident = service
        .create(
            table("Incident")?,
            obj(json!({"projectId": PROJECT, "title": "Checkout down again", "incidentSeverityId": SEVERITY})),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let incident = incident
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string();

    // The rule opened an episode of the incident, with Ada in the role it names.
    let episode: String = sqlx::query_scalar(
        r#"SELECT "incidentEpisodeId"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&pool)
    .await?;
    let on_episode: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentEpisodeRoleMember" WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&episode)
    .fetch_all(&pool)
    .await?;
    assert_eq!(on_episode, vec![(ADA.to_string(), RESPONDER.to_string())]);
    // The incident gives Ada the role too, and Ada is invited to the episode's channels.
    let on_incident: Vec<(String, String, String)> = without_by(incident_roles(&pool).await?);
    assert_eq!(
        on_incident,
        vec![(incident, ADA.to_string(), RESPONDER.to_string())]
    );
    let mut asked = wait_for(&recorder, 2).await;
    asked.sort_by_key(|asked| format!("{asked:?}"));
    assert_eq!(
        asked,
        vec![
            Asked::InviteUsers(
                episode.clone(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles
            ),
            Asked::RefreshTopic(episode),
        ]
    );
    Ok(())
}
