//! The roles people hold on an incident (`IncidentMember`, #14763) and on an incident episode
//! (`IncidentEpisodeRoleMember`, #14522), written through the service every write of the Dashboard
//! and the API runs through, by a project owner, over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it).
//!
//! On an incident: each change is an entry in its feed in Node's words, by whoever made it; a
//! Reassign or a move is refused as Node refused it; and whoever holds the role now is told of it
//! and invited to the incident's channels. On an episode: a role given, handed on, moved or taken
//! off is the same on each of its incidents, and the roles a grouping rule gives on the episode it
//! opens are given the same way. On each of them a role goes only to somebody who has joined the
//! project, and one that takes one person has one at a time.

use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspaceMessagingRelay, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel,
};
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, ALREADY_HOLDS_EPISODE_ROLE_MESSAGE,
    ALREADY_HOLDS_INCIDENT_ROLE_MESSAGE, ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE,
    ALREADY_HOLDS_TARGET_ROLE_MESSAGE, EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE,
    MOVE_ONE_ROLE_AT_A_TIME_MESSAGE, NOT_A_PROJECT_MEMBER_EPISODE_ROLE_MESSAGE,
    NOT_A_PROJECT_MEMBER_ROLE_MESSAGE, REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE,
    REASSIGN_ONE_ROLE_AT_A_TIME_MESSAGE, ROLE_HOLDER_REQUIRED_MESSAGE, ROLE_REQUIRED_MESSAGE,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stack these tests run on: 2 MiB, a quarter of a server thread's (8 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
const BO: &str = "a0000000-0000-4000-8000-000000000002";
/// Cy and Dee are in no project until a test adds them.
const CY: &str = "a0000000-0000-4000-8000-000000000003";
const DEE: &str = "a0000000-0000-4000-8000-000000000004";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
const RESPONDER: &str = "44444444-4444-4444-8444-444444444441";
const COMMANDER: &str = "44444444-4444-4444-8444-444444444442";
/// The project's primary role, which takes one person. Only the tests that need it make it.
const LEAD: &str = "44444444-4444-4444-8444-444444444443";
const STATE: &str = "55555555-5555-4555-8555-555555555551";
const SEVERITY: &str = "55555555-5555-4555-8555-555555555552";
const EPISODE: &str = "66666666-6666-4666-8666-666666666666";
const FIRST: &str = "77777777-7777-4777-8777-777777777771";
const SECOND: &str = "77777777-7777-4777-8777-777777777772";

/// What the hooks asked of the workspaces: about which kind of record, and which.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    InviteUsers(
        WorkspaceEventType,
        String,
        Vec<String>,
        WorkspaceInviteReason,
    ),
    RefreshTopic(WorkspaceEventType, String),
}

impl Asked {
    fn kind(&self) -> WorkspaceEventType {
        match self {
            Self::InviteUsers(kind, ..) | Self::RefreshTopic(kind, _) => *kind,
        }
    }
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
    async fn post_messages_together(&self, _m: &WorkspaceMessagesOfMany) {}
    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.asked.lock().push(Asked::InviteUsers(
            record.event_type,
            record.id.clone(),
            user_ids.to_vec(),
            reason,
        ));
    }
    async fn invite_teams(&self, _r: &WorkspaceRecord, _t: &[String]) {}
    async fn archive_record_channels(&self, _r: &WorkspaceRecord, _m: &str) {}
    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.asked
            .lock()
            .push(Asked::RefreshTopic(record.event_type, record.id.clone()));
    }
    async fn refresh_announcement_card(&self, _r: &WorkspaceRecord) {}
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

/// Makes `name` a user, who is in no project yet.
async fn add_user(pool: &PgPool, user: &str, name: &str) -> TestResult {
    execute(
        pool,
        &format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{user}', 1, '{name}', '{name}@example.com', '{name}')"),
    )
    .await
}

/// Puts `user` in the project's team, of which they are a member once they `joined`.
async fn add_to_project(pool: &PgPool, user: &str, joined: bool) -> TestResult {
    execute(
        pool,
        &format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{user}', {joined})"),
    )
    .await
}

/// The project, its members Ada and Bo, its roles, and an episode of two incidents.
async fn seed(pool: &PgPool) -> TestResult {
    let mut statements = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"IncidentRole\" (_id, version, \"projectId\", name, slug, color, \"canAssignMultipleUsers\") VALUES ('{RESPONDER}', 1, '{PROJECT}', 'Responder', 'responder', '#000000', true)"),
        format!("INSERT INTO \"IncidentRole\" (_id, version, \"projectId\", name, slug, color, \"canAssignMultipleUsers\") VALUES ('{COMMANDER}', 1, '{PROJECT}', 'Scribe', 'scribe', '#000000', true)"),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\", \"isCreatedState\") VALUES ('{STATE}', 1, '{PROJECT}', 'Created', 'created', '#ff0000', 1, true)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Sev 1', 'sev-1', '#ff0000', 1)"),
        format!("INSERT INTO \"IncidentEpisode\" (_id, version, \"projectId\", title, \"currentIncidentStateId\") VALUES ('{EPISODE}', 1, '{PROJECT}', 'Checkout down', '{STATE}')"),
    ];
    for (incident, slug, number) in [(FIRST, "first", 1), (SECOND, "second", 2)] {
        statements.push(format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\", \"incidentNumber\") VALUES ('{incident}', 1, '{PROJECT}', 'Checkout {slug}', '{slug}', '{STATE}', '{SEVERITY}', {number})"));
        statements.push(format!("INSERT INTO \"IncidentEpisodeMember\" (version, \"projectId\", \"incidentEpisodeId\", \"incidentId\") VALUES (1, '{PROJECT}', '{EPISODE}', '{incident}')"));
    }
    for sql in statements {
        execute(pool, &sql).await?;
    }
    for (user, name) in [(ADA, "Ada"), (BO, "Bo")] {
        add_user(pool, user, name).await?;
        add_to_project(pool, user, true).await?;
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
        .with_dashboard_url(DashboardUrl::new(true, "oneuptime.test"))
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
    owner(BO)
}

/// `user`, an owner of the project, as a request of theirs is made.
fn owner(user: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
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

/// An entry of an incident's feed: who made the change, its colour, and what it says.
type Said = (Option<String>, String, String);

fn said(by: &str, color: &str, markdown: String) -> Said {
    (Some(by.to_string()), color.to_string(), markdown)
}

fn person_link(user: &str, name: &str) -> String {
    format!("**[{name}](https://oneuptime.test/dashboard/{PROJECT}/users/{user})**")
}

fn incident_link(incident: &str, number: &str) -> String {
    format!("[Incident {number}](https://oneuptime.test/dashboard/{PROJECT}/incidents/{incident})")
}

/// The entries about an incident's roles in its feed, in order.
async fn role_feed(pool: &PgPool, incident: &str) -> TestResult<Vec<Said>> {
    Ok(sqlx::query_as(
        r#"SELECT "userId"::text, "displayColor", "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1::uuid
             AND "incidentFeedEventType" IN ('IncidentMemberAdded', 'IncidentMemberRemoved')
           ORDER BY "createdAt", "_id""#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await?)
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

/// What the hooks asked about records of `kind`, sorted, waiting up to ten seconds for `count`.
async fn wait_for(recorder: &Recorder, kind: WorkspaceEventType, count: usize) -> Vec<Asked> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let mut asked: Vec<Asked> = recorder
            .asked
            .lock()
            .iter()
            .filter(|asked| asked.kind() == kind)
            .cloned()
            .collect();
        if asked.len() >= count || tokio::time::Instant::now() >= deadline {
            asked.sort_by_key(|asked| format!("{asked:?}"));
            return asked;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
    let episodes = WorkspaceEventType::IncidentEpisode;
    assert_eq!(
        wait_for(&recorder, episodes, 2).await,
        vec![
            Asked::InviteUsers(
                episodes,
                EPISODE.to_string(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles
            ),
            Asked::RefreshTopic(episodes, EPISODE.to_string()),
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
    let feed = role_feed(&pool, FIRST).await?;
    assert_eq!(
        feed.last(),
        Some(&said(
            BO,
            "#6b7280",
            format!(
                "👤 Took over the **Responder** role on {} from {}.",
                incident_link(FIRST, "#1"),
                person_link(ADA, "Ada")
            )
        )),
        "an episode's change reads in its incidents as their own, by who made it"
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
    // Ada invited to the episode's channels and to each incident's, and each topic set again.
    wait_for(&recorder, WorkspaceEventType::IncidentEpisode, 2).await;
    wait_for(&recorder, WorkspaceEventType::Incident, 4).await;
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
        "__incidentRoleChange": {
            "memberId": first,
            "recordId": EPISODE,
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
    // Nobody is invited for the notes-only update: flush the background invite queue with a real
    // sentinel role move and verify only the sentinel's episode/incident invites fire (never Bo).
    assert_eq!(
        change_role(
            &service,
            json!({"_id": &first}),
            json!({"incidentRoleId": COMMANDER})
        )
        .await?,
        1
    );
    let episode_asks = wait_for(&recorder, WorkspaceEventType::IncidentEpisode, 2).await;
    assert_eq!(
        episode_asks,
        vec![
            Asked::InviteUsers(
                WorkspaceEventType::IncidentEpisode,
                EPISODE.to_string(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles,
            ),
            Asked::RefreshTopic(WorkspaceEventType::IncidentEpisode, EPISODE.to_string()),
        ]
    );
    Ok(())
}

/// New Episode in the Dashboard sends whom it picked along with the episode, and then gives the
/// roles itself: to whoever was picked, and a primary role nobody was picked for to the person at
/// the form. The create gives none, or the role for one person had two.
#[tokio::test]
async fn a_new_episode_has_the_commander_its_form_names_and_no_other() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    execute(
        &pool,
        &format!(r#"UPDATE "IncidentRole" SET "isPrimaryRole" = TRUE WHERE _id = '{COMMANDER}'"#),
    )
    .await?;
    let service = service(&pool, &Arc::new(Recorder::default()))?;
    let roles_of = async |episode: &str| -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentEpisodeRoleMember"
               WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(episode)
        .fetch_all(&pool)
        .await?)
    };
    // Bo is at the form, and picks Ada, then nobody.
    for (commander, picked) in [
        (ADA, json!([{"roleId": COMMANDER, "userIds": [ADA]}])),
        (BO, json!([])),
    ] {
        let mut form = ou_db_pg::CreateBy::new(
            obj(json!({"projectId": PROJECT, "title": "Checkout is down"})),
            bo(),
        );
        form.misc_data_props = obj(json!({ "episodeRoles": picked }));
        let created = service.create_with(table("IncidentEpisode")?, form).await?;
        let episode = created.record.get("_id").and_then(Value::as_str);
        let episode = episode.ok_or("no id")?;
        assert!(roles_of(episode).await?.is_empty());
        service
            .create(
                table("IncidentEpisodeRoleMember")?,
                obj(json!({"projectId": PROJECT, "incidentEpisodeId": episode, "incidentRoleId": COMMANDER, "userId": commander})),
                &bo(),
                Vec::new(),
            )
            .await?;
        assert_eq!(
            roles_of(episode).await?,
            [(commander.to_string(), COMMANDER.to_string())]
        );
    }
    Ok(())
}

#[test]
fn a_grouping_rule_s_roles_reach_the_episode_it_opens_and_its_incident() -> TestResult {
    on_a_deep_stack(a_grouping_rule_s_roles_reaching_its_episode)
}

async fn a_grouping_rule_s_roles_reaching_its_episode() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    // The rule names Cy, who has left the project, and Dee, who has not accepted the invitation.
    add_user(&pool, CY, "Cy").await?;
    add_user(&pool, DEE, "Dee").await?;
    add_to_project(&pool, DEE, false).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled", "episodeMemberRoleAssignments")
           VALUES ('88888888-8888-4888-8888-888888888888', 1, $1::uuid, 'Everything', 1, TRUE, $2)"#,
    )
    .bind(PROJECT)
    .bind(json!([
        {"userId": CY, "incidentRoleId": RESPONDER},
        {"userId": DEE, "incidentRoleId": RESPONDER},
        {"userId": ADA, "incidentRoleId": RESPONDER},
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
    let episodes = WorkspaceEventType::IncidentEpisode;
    assert_eq!(
        wait_for(&recorder, episodes, 2).await,
        vec![
            Asked::InviteUsers(
                episodes,
                episode.clone(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles
            ),
            Asked::RefreshTopic(episodes, episode),
        ]
    );
    Ok(())
}

/// `user` given `role` on the first incident, as `props`.
async fn give_on_incident(
    service: &PgService,
    user: &str,
    role: &str,
    props: &InteractionProps,
) -> TestResult<String> {
    let created = service
        .create(
            table("IncidentMember")?,
            obj(json!({"incidentId": FIRST, "userId": user, "incidentRoleId": role, "projectId": PROJECT})),
            props,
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

async fn change_on_incident(
    service: &PgService,
    query: Value,
    data: Value,
    props: InteractionProps,
) -> Result<u64, DbError> {
    let table =
        find_table("IncidentMember").ok_or_else(|| DbError::Database("no table".to_string()))?;
    service
        .update_by(table, UpdateBy::new(obj(query), obj(data), props))
        .await
}

/// Whether the person `row` gives a role to was told of it.
async fn is_told(pool: &PgPool, row: &str) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT "isMemberNotified" FROM "IncidentMember" WHERE "_id" = $1::uuid"#,
    )
    .bind(row)
    .fetch_one(pool)
    .await?)
}

async fn mark_told(pool: &PgPool) -> TestResult {
    execute(
        pool,
        r#"UPDATE "IncidentMember" SET "isMemberNotified" = TRUE"#,
    )
    .await
}

#[tokio::test]
async fn an_incident_s_roles_are_said_in_its_feed_as_node_said_them() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let on = incident_link(FIRST, "#1");
    let (ada, bo_link) = (person_link(ADA, "Ada"), person_link(BO, "Bo"));
    let (gray, red) = ("#6b7280", "#ef4444");

    // Bo gives Ada a role: said by him, and Ada invited to the incident's channels.
    let row = give_on_incident(&service, ADA, RESPONDER, &bo()).await?;
    let incidents = WorkspaceEventType::Incident;
    assert_eq!(
        wait_for(&recorder, incidents, 2).await,
        vec![
            Asked::InviteUsers(
                incidents,
                FIRST.to_string(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles
            ),
            Asked::RefreshTopic(incidents, FIRST.to_string()),
        ]
    );
    mark_told(&pool).await?;
    recorder.asked.lock().clear();

    // Handed to himself, then back to Ada by him, then on by Ada: each is one entry, and whoever
    // holds the role now is told of it and invited.
    let to = |user: &str| json!({ "userId": user });
    change_on_incident(&service, json!({"_id": row}), to(BO), bo()).await?;
    assert!(!is_told(&pool, &row).await?, "Bo is to be told of it");
    assert!(wait_for(&recorder, incidents, 2)
        .await
        .contains(&Asked::InviteUsers(
            incidents,
            FIRST.to_string(),
            vec![BO.to_string()],
            WorkspaceInviteReason::Roles
        )));
    change_on_incident(&service, json!({"_id": row}), to(ADA), bo()).await?;
    change_on_incident(&service, json!({"_id": row}), to(BO), owner(ADA)).await?;
    // By the API: the role is said to be reassigned, by the key.
    let mut by_key = InteractionProps::root();
    by_key.api_key_id = Some("99999999-9999-4999-8999-999999999999".to_string());
    by_key.api_key_name = Some("Jira Automation".to_string());
    change_on_incident(&service, json!({"_id": row}), to(ADA), by_key).await?;

    // Moved to another role, then handed on and moved at once.
    let role = |role: &str| json!({ "incidentRoleId": role });
    change_on_incident(&service, json!({"_id": row}), role(COMMANDER), bo()).await?;
    mark_told(&pool).await?;
    change_on_incident(
        &service,
        json!({"_id": row}),
        json!({"userId": BO, "incidentRoleId": RESPONDER}),
        bo(),
    )
    .await?;
    assert!(!is_told(&pool, &row).await?);

    // An update of the row that names the same person and role changes, and says, nothing.
    mark_told(&pool).await?;
    change_on_incident(&service, json!({"_id": row}), to(BO), bo()).await?;
    assert!(is_told(&pool, &row).await?);

    // Taken off by a workflow; given to Ada by a monitor's criteria, and she leaves it.
    let mut by_workflow = InteractionProps::root();
    by_workflow.workflow_id = Some("99999999-9999-4999-8999-999999999998".to_string());
    by_workflow.workflow_name = Some("Stand down".to_string());
    let members = table("IncidentMember")?;
    service
        .delete_by(
            members,
            DeleteBy::new(obj(json!({"_id": row})), by_workflow),
        )
        .await?;
    let mut given = ou_db_pg::CreateBy::new(
        obj(
            json!({"incidentId": FIRST, "userId": ADA, "incidentRoleId": RESPONDER, "projectId": PROJECT}),
        ),
        InteractionProps::root(),
    );
    given.misc_data_props = obj(json!({
        "incidentRoleAssignmentCause": {"kind": "monitor", "monitorName": "API *health*"},
    }));
    service.create_with(members, given).await?;
    service
        .delete_by(
            members,
            DeleteBy::new(obj(json!({"incidentId": FIRST, "userId": ADA})), owner(ADA)),
        )
        .await?;

    let nobody = |color: &str, markdown: String| (None, color.to_string(), markdown);
    assert_eq!(
        role_feed(&pool, FIRST).await?,
        vec![
            said(
                BO,
                gray,
                format!("👤 Added {ada} as **Responder** to {on}.")
            ),
            said(
                BO,
                gray,
                format!("👤 Took over the **Responder** role on {on} from {ada}.")
            ),
            said(
                BO,
                gray,
                format!("👤 Handed the **Responder** role on {on} to {ada}.")
            ),
            said(
                ADA,
                gray,
                format!("👤 Handed the **Responder** role on {on} to {bo_link}.")
            ),
            nobody(
                gray,
                format!("👤 Reassigned **Responder** on {on} from {bo_link} to {ada}.")
            ),
            said(
                BO,
                gray,
                format!("👤 Moved {ada} from **Responder** to **Scribe** on {on}.")
            ),
            said(
                BO,
                red,
                format!("👤 Removed {ada} as **Scribe** from {on}.")
            ),
            said(BO, gray, format!("👤 Took the **Responder** role on {on}.")),
            nobody(
                red,
                format!("👤 Workflow **Stand down** removed {bo_link} as **Responder** from {on}.")
            ),
            nobody(
                gray,
                format!("👤 Monitor **API \\*health\\*** added {ada} as **Responder** to {on}.")
            ),
            said(ADA, red, format!("👤 Left the **Responder** role on {on}.")),
        ]
    );
    let key: Option<String> = sqlx::query_scalar(
        r#"SELECT "apiKeyName" FROM "IncidentFeed" WHERE "apiKeyId" IS NOT NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(key.as_deref(), Some("Jira Automation"));
    Ok(())
}

#[tokio::test]
async fn a_change_of_an_incident_s_role_is_refused_as_node_refused_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let adas = give_on_incident(&service, ADA, RESPONDER, &bo()).await?;
    give_on_incident(&service, BO, RESPONDER, &bo()).await?;
    give_on_incident(&service, ADA, COMMANDER, &bo()).await?;
    let before = role_feed(&pool, FIRST).await?;

    let its = json!({ "_id": adas });
    let all = json!({ "incidentId": FIRST });
    for (query, data, refusal) in [
        (&its, json!({"userId": null}), ROLE_HOLDER_REQUIRED_MESSAGE),
        (&its, json!({"incidentRoleId": null}), ROLE_REQUIRED_MESSAGE),
        (
            &its,
            json!({"userId": BO}),
            ALREADY_HOLDS_INCIDENT_ROLE_MESSAGE,
        ),
        (
            &its,
            json!({"incidentRoleId": COMMANDER}),
            ALREADY_HOLDS_TARGET_ROLE_MESSAGE,
        ),
        (
            &all,
            json!({"userId": BO}),
            REASSIGN_ONE_ROLE_AT_A_TIME_MESSAGE,
        ),
        (
            &all,
            json!({"incidentRoleId": COMMANDER}),
            MOVE_ONE_ROLE_AT_A_TIME_MESSAGE,
        ),
    ] {
        assert_eq!(
            change_on_incident(&service, query.clone(), data.clone(), bo()).await,
            Err(DbError::BadData(refusal.to_string())),
            "{data}"
        );
    }
    assert_eq!(
        role_feed(&pool, FIRST).await?,
        before,
        "what is refused says nothing"
    );
    Ok(())
}

#[tokio::test]
async fn only_the_hook_says_what_an_update_of_an_incident_s_role_changes() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let adas = give_on_incident(&service, ADA, RESPONDER, &bo()).await?;
    wait_for(&recorder, WorkspaceEventType::Incident, 2).await;
    recorder.asked.lock().clear();
    mark_told(&pool).await?;
    let said_on_first = role_feed(&pool, FIRST).await?;

    // An edit of the row's notes, whose request also carries the change a Reassign to Bo on the
    // other incident would make, where the hook keeps it between the checks and the write: only
    // the notes change.
    let mut update_by = UpdateBy::new(
        obj(json!({"_id": adas})),
        obj(json!({"notes": "Paged at 09:00"})),
        bo(),
    );
    update_by.misc_data_props = obj(json!({
        "__incidentRoleChange": {
            "memberId": adas,
            "recordId": SECOND,
            "projectId": PROJECT,
            "fromUserId": ADA,
            "toUserId": BO,
            "fromRoleId": RESPONDER,
            "toRoleId": RESPONDER,
        }
    }));
    assert_eq!(
        service
            .update_by(table("IncidentMember")?, update_by)
            .await?,
        1
    );
    let notes: Option<String> =
        sqlx::query_scalar(r#"SELECT notes FROM "IncidentMember" WHERE _id = $1::uuid"#)
            .bind(&adas)
            .fetch_one(&pool)
            .await?;
    assert_eq!(notes.as_deref(), Some("Paged at 09:00"));
    // Nothing is said, nobody is told again, and nobody is invited for the notes-only update:
    // flush the background invite queue with a real sentinel role move and verify only Ada's
    // sentinel invite fires (never Bo).
    assert_eq!(role_feed(&pool, FIRST).await?, said_on_first);
    assert_eq!(role_feed(&pool, SECOND).await?, Vec::new());
    assert!(is_told(&pool, &adas).await?);
    assert_eq!(
        service
            .update_by(
                table("IncidentMember")?,
                UpdateBy::new(
                    obj(json!({"_id": &adas})),
                    obj(json!({"incidentRoleId": COMMANDER})),
                    bo()
                ),
            )
            .await?,
        1
    );
    let asks = wait_for(&recorder, WorkspaceEventType::Incident, 2).await;
    assert_eq!(
        asks,
        vec![
            Asked::InviteUsers(
                WorkspaceEventType::Incident,
                FIRST.to_string(),
                vec![ADA.to_string()],
                WorkspaceInviteReason::Roles,
            ),
            Asked::RefreshTopic(WorkspaceEventType::Incident, FIRST.to_string()),
        ]
    );
    Ok(())
}

/// Makes the project's Incident Commander, and Cy a member of it.
async fn add_lead_and_cy(pool: &PgPool) -> TestResult {
    execute(
        pool,
        &format!("INSERT INTO \"IncidentRole\" (_id, version, \"projectId\", name, slug, color, \"isPrimaryRole\") VALUES ('{LEAD}', 1, '{PROJECT}', 'Incident Commander', 'incident-commander', '#000000', true)"),
    )
    .await?;
    add_user(pool, CY, "Cy").await?;
    add_to_project(pool, CY, true).await
}

/// Who holds which role on which incident, as rows are compared.
fn held<const N: usize>(rows: [(&str, &str, &str); N]) -> Vec<(String, String, String)> {
    rows.map(|(incident, person, role)| {
        (incident.to_string(), person.to_string(), role.to_string())
    })
    .to_vec()
}

/// An incident with an Incident Commander of its own keeps them whatever becomes of the episode's;
/// the other incident has the episode's.
#[tokio::test]
async fn an_incident_keeps_its_commander_when_its_episode_is_given_one() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    add_lead_and_cy(&pool).await?;
    let service = service(&pool, &Arc::new(Recorder::default()))?;
    give_on_incident(&service, BO, LEAD, &bo()).await?;
    let said_of_first = role_feed(&pool, FIRST).await?;

    // Given on the episode.
    let lead = give_role(&service, ADA, LEAD).await?;
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        held([(FIRST, BO, LEAD), (SECOND, ADA, LEAD)])
    );
    // Handed on there: the first incident has none from the episode, and gets none now.
    change_role(&service, json!({"_id": lead}), json!({"userId": CY})).await?;
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        held([(FIRST, BO, LEAD), (SECOND, CY, LEAD)])
    );
    assert_eq!(role_feed(&pool, FIRST).await?, said_of_first);

    // Taken off there, and Ada, a responder of the episode, moved to it. In the first incident she
    // is no responder either then, and Bo leads it.
    service
        .delete_by(
            table("IncidentEpisodeRoleMember")?,
            DeleteBy::new(obj(json!({"_id": lead})), bo()),
        )
        .await?;
    let adas = give_role(&service, ADA, RESPONDER).await?;
    change_role(
        &service,
        json!({"_id": adas}),
        json!({"incidentRoleId": LEAD}),
    )
    .await?;
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        held([(FIRST, BO, LEAD), (SECOND, ADA, LEAD)])
    );
    Ok(())
}

/// A second person on a role for one is refused with who holds it, on an incident and on an
/// episode, whether they are added, or moved there from another role. The role can be handed on,
/// also by each of two who have shared it since before it took one person.
#[tokio::test]
async fn a_second_person_on_a_role_for_one_is_told_who_holds_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    add_lead_and_cy(&pool).await?;
    // The switch of a primary role counts for nothing.
    execute(
        &pool,
        &format!(
            r#"UPDATE "IncidentRole" SET "canAssignMultipleUsers" = TRUE WHERE _id = '{LEAD}'"#
        ),
    )
    .await?;
    let service = service(&pool, &Arc::new(Recorder::default()))?;
    for (table_name, column, record, called) in [
        ("IncidentMember", "incidentId", FIRST, "incident"),
        (
            "IncidentEpisodeRoleMember",
            "incidentEpisodeId",
            EPISODE,
            "episode",
        ),
    ] {
        let members = table(table_name)?;
        let add = async |user: &str, role: &str| -> Result<String, DbError> {
            let row = json!({column: record, "userId": user, "incidentRoleId": role, "projectId": PROJECT});
            let created = service
                .create(members, obj(row), &bo(), Vec::new())
                .await?
                .record;
            Ok(created["_id"].as_str().unwrap_or_default().to_string())
        };
        let change = async |row: &str, data: Value| -> Result<u64, DbError> {
            let query = obj(json!({ "_id": row }));
            let update_by = UpdateBy::new(query, obj(data), bo());
            service.update_by(members, update_by).await
        };
        let taken = |role: &str, holders: &str| {
            DbError::BadData(format!(
                "{role} takes one person, and is held by {holders} on this {called}. To give it to someone else, reassign it instead of adding a second person."
            ))
        };

        let lead = add(BO, LEAD).await?;
        let by_bo = taken("Incident Commander", "Bo");
        assert_eq!(add(ADA, LEAD).await, Err(by_bo.clone()), "{called}");
        let adas = add(ADA, RESPONDER).await?;
        for data in [
            json!({"incidentRoleId": LEAD}),
            json!({"userId": CY, "incidentRoleId": LEAD}),
        ] {
            assert_eq!(change(&adas, data).await, Err(by_bo.clone()), "{called}");
        }
        assert_eq!(
            add(BO, LEAD).await,
            Err(DbError::BadData(format!(
                "This user is already assigned to this role for this {called}"
            )))
        );
        // Handed on, it is Cy's; and a role for several takes as many as there are.
        assert_eq!(change(&lead, json!({"userId": CY})).await, Ok(1));
        add(BO, RESPONDER).await?;
        add(CY, RESPONDER).await?;

        // Ada and Bo have shared Scribe since before it took one person.
        let scribe = add(ADA, COMMANDER).await?;
        add(BO, COMMANDER).await?;
        let switch = |is_on: bool| {
            format!(
                r#"UPDATE "IncidentRole" SET "canAssignMultipleUsers" = {is_on} WHERE _id = '{COMMANDER}'"#
            )
        };
        execute(&pool, &switch(false)).await?;
        assert_eq!(
            add(CY, COMMANDER).await,
            Err(taken("Scribe", "Ada and Bo")),
            "{called}"
        );
        assert_eq!(change(&scribe, json!({"userId": CY})).await, Ok(1));
        execute(&pool, &switch(true)).await?;
    }
    Ok(())
}

/// Many who are given one role at the same moment: one of them has it.
#[tokio::test]
async fn a_role_for_one_person_has_one_when_many_are_given_it_at_once() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    add_lead_and_cy(&pool).await?;
    let service = service(&pool, &Arc::new(Recorder::default()))?;
    let props = bo();
    let given =
        [ADA, BO, CY, ADA, BO, CY].map(|user| give_on_incident(&service, user, LEAD, &props));
    let given = futures::future::join_all(given).await;
    assert_eq!(given.iter().filter(|given| given.is_ok()).count(), 1);
    let holders = incident_roles(&pool).await?;
    assert_eq!(holders.len(), 1, "{holders:?}");
    Ok(())
}

#[test]
fn a_monitor_and_a_grouping_rule_give_a_role_for_one_person_to_the_first_member() -> TestResult {
    on_a_deep_stack(roles_for_one_person_from_a_monitor_and_a_grouping_rule)
}

async fn roles_for_one_person_from_a_monitor_and_a_grouping_rule() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    add_lead_and_cy(&pool).await?;
    let service = service(&pool, &Arc::new(Recorder::default()))?;
    let open = async |misc: Value| -> TestResult<String> {
        let mut create_by = ou_db_pg::CreateBy::new(
            obj(
                json!({"projectId": PROJECT, "title": "Checkout down again", "incidentSeverityId": SEVERITY}),
            ),
            InteractionProps::root(),
        );
        create_by.misc_data_props = obj(misc);
        let created = service.create_with(table("Incident")?, create_by).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(id.ok_or("no id")?.to_string())
    };
    // Dee, whom both name first, has not accepted her invitation.
    add_user(&pool, DEE, "Dee").await?;
    add_to_project(&pool, DEE, false).await?;
    let shared =
        |role: &str, key: &str| [DEE, ADA, BO].map(|user| json!({"userId": user, key: role}));

    let of_monitor = |key: &str| [shared(LEAD, key), shared(RESPONDER, key)].concat();
    let incident = open(json!({
        "monitorCreateAdditions": {"monitorName": "Checkout", "memberRoles": of_monitor("roleId")}
    }))
    .await?;
    let incident = incident.as_str();
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        held([
            (incident, ADA, RESPONDER),
            (incident, ADA, LEAD),
            (incident, BO, RESPONDER)
        ])
    );

    execute(&pool, r#"DELETE FROM "IncidentMember""#).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled", "episodeMemberRoleAssignments")
           VALUES ('88888888-8888-4888-8888-888888888888', 1, $1::uuid, 'Everything', 1, TRUE, $2)"#,
    )
    .bind(PROJECT)
    .bind(Value::from(of_monitor("incidentRoleId")))
    .execute(&pool)
    .await?;
    let incident = open(json!({})).await?;
    let incident = incident.as_str();
    let on_episode: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentEpisodeRoleMember"
           WHERE "deletedAt" IS NULL ORDER BY 1, 2"#,
    )
    .fetch_all(&pool)
    .await?;
    let expected = [(ADA, RESPONDER), (ADA, LEAD), (BO, RESPONDER)];
    assert_eq!(
        on_episode,
        expected.map(|(person, role)| (person.to_string(), role.to_string()))
    );
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        held(expected.map(|(person, role)| (incident, person, role)))
    );
    Ok(())
}

/// A role on an incident or an episode goes only to somebody who has joined the project. One whose
/// invitation still waits is neither given one nor handed one, and nor is a stranger, whoever asks
/// for it and by whichever name of the person. Whoever accepts is given it, and an episode's
/// incidents have it then too.
#[tokio::test]
async fn a_role_goes_only_to_somebody_who_has_joined_the_project() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    // Cy was invited. Dee is nobody the project knows.
    add_user(&pool, CY, "Cy").await?;
    add_to_project(&pool, CY, false).await?;
    add_user(&pool, DEE, "Dee").await?;
    let service = service(&pool, &Arc::new(Recorder::default()))?;
    let api_key = InteractionProps {
        user_type: UserType::Api,
        user_id: None,
        api_key_id: Some(TEAM.to_string()),
        ..bo()
    };
    let workflow = InteractionProps {
        user_type: UserType::Workflow,
        user_id: None,
        workflow_id: Some(TEAM.to_string()),
        ..bo()
    };
    let callers = [
        ("Bo", bo()),
        ("an API key", api_key),
        ("a workflow", workflow),
        ("OneUptime", InteractionProps::root()),
    ];
    for (table_name, column, record, refusal) in [
        (
            "IncidentMember",
            "incidentId",
            FIRST,
            NOT_A_PROJECT_MEMBER_ROLE_MESSAGE,
        ),
        (
            "IncidentEpisodeRoleMember",
            "incidentEpisodeId",
            EPISODE,
            NOT_A_PROJECT_MEMBER_EPISODE_ROLE_MESSAGE,
        ),
    ] {
        let members = table(table_name)?;
        let role_of = |person: Value| {
            let mut row = obj(person);
            row.extend(obj(
                json!({"projectId": PROJECT, column: record, "incidentRoleId": RESPONDER}),
            ));
            row
        };
        let adas = role_of(json!({"userId": ADA}));
        let adas = service.create(members, adas, &bo(), Vec::new()).await?;
        let refused = DbError::BadData(refusal.to_string());
        for (caller, props) in &callers {
            for named in [
                json!({"userId": CY}),
                json!({"user": {"_id": CY}}),
                json!({"userId": DEE}),
                json!({"user": {"_id": DEE}}),
            ] {
                let row = role_of(named.clone());
                let given = service.create(members, row, props, Vec::new()).await;
                let said = format!("{table_name}, {named}, asked by {caller}");
                assert_eq!(given.map(drop), Err(refused.clone()), "given: {said}");
                let its = obj(json!({"_id": adas.record["_id"]}));
                let change = UpdateBy::new(its, obj(named), props.clone());
                let handed_on = service.update_by(members, change).await;
                assert_eq!(handed_on, Err(refused.clone()), "handed on: {said}");
            }
        }
    }
    let on_episode = async || -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentEpisodeRoleMember"
               WHERE "deletedAt" IS NULL ORDER BY 1, 2"#,
        )
        .fetch_all(&pool)
        .await?)
    };
    let responder = |person: &str| (person.to_string(), RESPONDER.to_string());
    assert_eq!(on_episode().await?, [responder(ADA)]);
    assert_eq!(
        without_by(incident_roles(&pool).await?),
        on_both(ADA, RESPONDER)
    );

    execute(
        &pool,
        &format!(
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = TRUE WHERE "userId" = '{CY}'"#
        ),
    )
    .await?;
    give_role(&service, CY, RESPONDER).await?;
    assert_eq!(on_episode().await?, [responder(ADA), responder(CY)]);
    let mut both = [on_both(ADA, RESPONDER), on_both(CY, RESPONDER)].concat();
    both.sort();
    assert_eq!(without_by(incident_roles(&pool).await?), both);
    Ok(())
}
