//! Adding or removing one of a monitor's owners (`ou_model_hooks::monitor_owner_feeds`, #14522),
//! written through the service every write of the Dashboard and the API runs through, over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): the entry the monitor's feed gets, in Node's words; what is
//! posted to the monitor's Slack and Microsoft Teams channels, opening with who did it; and who is
//! invited to them.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::testing::{owed_notices, until_a_statement_waits, Outage};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspaceMessagingRelay, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel,
};
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::owed_lines::RECORD_LINE_OWED_JOB;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MONITOR: &str = "22222222-2222-4222-8222-222222222222";
const STATUS: &str = "23232323-2323-4232-8232-232323232323";
/// The member made an owner.
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
/// The project's owner, who adds and removes owners.
const BO: &str = "a0000000-0000-4000-8000-000000000002";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
const UNNAMED_TEAM: &str = "44444444-4444-4444-8444-444444444444";
const DASHBOARD: &str = "http://localhost/dashboard";
/// 👨🏻‍💻.
const PERSON: &str = "\u{1F468}\u{1F3FB}\u{200D}\u{1F4BB}";
/// 👨🏻‍👩🏻‍👦🏻.
const TEAM_EMOJI: &str = "\u{1F468}\u{1F3FB}\u{200D}\u{1F469}\u{1F3FB}\u{200D}\u{1F466}\u{1F3FB}";

/// What the hooks asked of the workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// A message posted about the record, opening with its author.
    Post {
        record: (String, WorkspaceEventType, String),
        markdown: String,
        author: Option<String>,
    },
    /// People invited to the record's channels.
    InviteUsers {
        record: (String, WorkspaceEventType, String),
        user_ids: Vec<String>,
        reason: WorkspaceInviteReason,
    },
    /// Teams' members invited to the record's channels.
    InviteTeams {
        record: (String, WorkspaceEventType, String),
        team_ids: Vec<String>,
    },
}

fn record_of(record: &WorkspaceRecord) -> (String, WorkspaceEventType, String) {
    (
        record.project_id.clone(),
        record.event_type,
        record.id.clone(),
    )
}

/// A workspace engine that keeps what it is asked.
#[derive(Debug, Default)]
struct Recorder {
    asked: Mutex<Vec<Asked>>,
}

impl Recorder {
    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl WorkspaceMessaging for Recorder {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.asked.lock().push(Asked::Post {
            record: record_of(&message.record),
            markdown: message.markdown.clone(),
            author: message.author_user_id.clone(),
        });
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.asked.lock().push(Asked::InviteUsers {
            record: record_of(record),
            user_ids: user_ids.to_vec(),
            reason,
        });
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.asked.lock().push(Asked::InviteTeams {
            record: record_of(record),
            team_ids: team_ids.to_vec(),
        });
    }

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("no table is named {name}").into())
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn execute(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// A database copied from Node's baseline, holding the project, its monitor "API [eu]", its
/// two members and its teams.
async fn database() -> TestResult<Option<(TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{ADA}', 1, 'Ada Lovelace', 'ada@example.com', 'ada')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{BO}', 1, 'Bo Owner', 'bo@example.com', 'bo')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{UNNAMED_TEAM}', 1, '{PROJECT}', '', 'unnamed')"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{ADA}', true)"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{BO}', true)"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{STATUS}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1)"),
        format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") VALUES ('{MONITOR}', 1, '{PROJECT}', 'API [eu]', 'api-eu', 'Manual', '{STATUS}')"),
    ] {
        execute(&pool, &sql).await?;
    }
    Ok(Some((database, pool)))
}

/// A `PgService` on `pool` running this crate's hooks, posting through `recorder`.
fn service(pool: &PgPool, recorder: &Arc<Recorder>) -> TestResult<PgService> {
    let relay = WorkspaceMessagingRelay::new();
    relay.fill(Arc::clone(recorder) as Arc<dyn WorkspaceMessaging>);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default()
            .with_postgres(pool.clone())
            .with_workspace_messaging(relay),
    )?;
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

async fn add_owner(
    service: &PgService,
    owner_table: &str,
    column: &str,
    owner: &str,
    props: &InteractionProps,
) -> TestResult<Uuid> {
    let created = service
        .create(
            table(owner_table)?,
            row(json!({"monitorId": MONITOR, column: owner, "projectId": PROJECT})),
            props,
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the owner row has no id")?;
    Ok(Uuid::parse_str(id)?)
}

async fn remove_owner(service: &PgService, owner_table: &str, id: Uuid) -> TestResult<u64> {
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(id.to_string()));
    Ok(service
        .delete_by(table(owner_table)?, DeleteBy::new(query, bo()))
        .await?)
}

/// The monitor's feed: event type, Markdown, colour and who did it, oldest first.
async fn feed(pool: &PgPool) -> TestResult<Vec<(String, String, String, Option<String>)>> {
    let rows = sqlx::query(
        r#"SELECT "monitorFeedEventType" AS kind, "feedInfoInMarkdown" AS markdown, "displayColor" AS color, "userId"::text AS user_id FROM "MonitorFeed" WHERE "monitorId" = $1::uuid ORDER BY "postedAt", "createdAt""#,
    )
    .bind(MONITOR)
    .fetch_all(pool)
    .await?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push((
            row.try_get("kind")?,
            row.try_get("markdown")?,
            row.try_get("color")?,
            row.try_get("user_id")?,
        ));
    }
    Ok(entries)
}

/// Waits for the background invitations the recorder is to hear of, up to ten seconds.
async fn wait_for(recorder: &Recorder, count: usize) -> Vec<Asked> {
    for _ in 0..100 {
        let asked = recorder.asked();
        if asked.len() >= count {
            return asked;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    recorder.asked()
}

fn monitor() -> (String, WorkspaceEventType, String) {
    (
        PROJECT.to_string(),
        WorkspaceEventType::Monitor,
        MONITOR.to_string(),
    )
}

#[tokio::test]
async fn adding_and_removing_a_monitor_s_owners_is_written_posted_and_invited_as_in_node(
) -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let link = format!("[Monitor API \\[eu\\]]({DASHBOARD}/{PROJECT}/monitors/{MONITOR})");
    let ada = format!("[Ada Lovelace]({DASHBOARD}/{PROJECT}/users/{ADA})");
    let added_ada = format!("{PERSON} Added **{ada}** to the {link} as the owner.");
    let removed_ada = format!("{PERSON} Removed **{ada}** from the {link} as the owner.");
    let added_team = format!("{TEAM_EMOJI} Added team **SRE** to the {link} as the owner.");
    let removed_team = format!("{TEAM_EMOJI} Removed team **SRE** from the {link} as the owner.");

    let user = add_owner(&service, "MonitorOwnerUser", "userId", ADA, &bo()).await?;
    let asked = wait_for(&recorder, 2).await;
    assert_eq!(
        asked,
        vec![
            Asked::Post {
                record: monitor(),
                markdown: added_ada.clone(),
                author: Some(BO.to_string()),
            },
            Asked::InviteUsers {
                record: monitor(),
                user_ids: vec![ADA.to_string()],
                reason: WorkspaceInviteReason::Owners,
            },
        ]
    );
    let team = add_owner(&service, "MonitorOwnerTeam", "teamId", TEAM, &bo()).await?;
    let asked = wait_for(&recorder, 4).await;
    assert_eq!(
        asked[2..],
        [
            Asked::Post {
                record: monitor(),
                markdown: added_team.clone(),
                author: Some(BO.to_string()),
            },
            Asked::InviteTeams {
                record: monitor(),
                team_ids: vec![TEAM.to_string()],
            },
        ]
    );
    assert_eq!(remove_owner(&service, "MonitorOwnerUser", user).await?, 1);
    assert_eq!(remove_owner(&service, "MonitorOwnerTeam", team).await?, 1);
    let asked = recorder.asked();
    assert_eq!(
        asked[4..],
        [
            Asked::Post {
                record: monitor(),
                markdown: removed_ada.clone(),
                author: Some(BO.to_string()),
            },
            Asked::Post {
                record: monitor(),
                markdown: removed_team.clone(),
                author: Some(BO.to_string()),
            },
        ]
    );
    let gray = "#6b7280".to_string();
    let red = "#ef4444".to_string();
    let by_bo = Some(BO.to_string());
    assert_eq!(
        feed(&pool).await?,
        vec![
            (
                "OwnerUserAdded".to_string(),
                added_ada,
                gray.clone(),
                by_bo.clone()
            ),
            (
                "OwnerTeamAdded".to_string(),
                added_team,
                gray,
                by_bo.clone()
            ),
            (
                "OwnerUserRemoved".to_string(),
                removed_ada,
                red.clone(),
                by_bo.clone()
            ),
            ("OwnerTeamRemoved".to_string(), removed_team, red, by_bo),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_team_without_a_name_is_invited_but_not_written_about() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    // An owner rule adds its owners as OneUptime: nobody is credited, nobody leads the post.
    let team = add_owner(
        &service,
        "MonitorOwnerTeam",
        "teamId",
        UNNAMED_TEAM,
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(
        wait_for(&recorder, 1).await,
        vec![Asked::InviteTeams {
            record: monitor(),
            team_ids: vec![UNNAMED_TEAM.to_string()],
        }]
    );
    assert_eq!(remove_owner(&service, "MonitorOwnerTeam", team).await?, 1);
    assert_eq!(feed(&pool).await?, Vec::new());
    assert_eq!(recorder.asked().len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_owner_rule_s_entry_names_nobody_and_a_monitor_that_is_gone_loses_its_owners(
) -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    add_owner(
        &service,
        "MonitorOwnerUser",
        "userId",
        ADA,
        &InteractionProps::root(),
    )
    .await?;
    let entries = feed(&pool).await?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].3, None);
    let asked = wait_for(&recorder, 2).await;
    assert!(
        matches!(&asked[0], Asked::Post { author: None, .. }),
        "{asked:?}"
    );

    // Node answered that the monitor is not found, though the owner was removed.
    let team = add_owner(
        &service,
        "MonitorOwnerTeam",
        "teamId",
        TEAM,
        &InteractionProps::root(),
    )
    .await?;
    execute(
        &pool,
        &format!("UPDATE \"Monitor\" SET \"deletedAt\" = now() WHERE _id = '{MONITOR}'"),
    )
    .await?;
    assert_eq!(remove_owner(&service, "MonitorOwnerTeam", team).await?, 1);
    let entries = feed(&pool).await?;
    let events: Vec<&str> = entries.iter().map(|(event, ..)| event.as_str()).collect();
    let expected = ["OwnerUserAdded", "OwnerTeamAdded", "OwnerTeamRemoved"];
    assert_eq!(events, expected);
    Ok(())
}

/// Two people remove an owner at the same moment, one of them together with another owner: each
/// removal is told by who made it, and by nobody else.
#[tokio::test]
async fn an_owner_whom_somebody_else_removed_meanwhile_is_not_told_of_twice() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let ada = add_owner(&service, "MonitorOwnerUser", "userId", ADA, &bo()).await?;
    let himself = add_owner(&service, "MonitorOwnerUser", "userId", BO, &bo()).await?;
    let mut somebody_else = pool.begin().await?;
    sqlx::query(r#"DELETE FROM "MonitorOwnerUser" WHERE "_id" = $1"#)
        .bind(ada)
        .execute(&mut *somebody_else)
        .await?;
    let both = row(json!({"_id": {"_type": "Includes", "value": [ada, himself]}}));
    let delete = service.delete_by(table("MonitorOwnerUser")?, DeleteBy::new(both, bo()));
    let (removed, committed) = tokio::join!(delete, async {
        until_a_statement_waits(&pool).await?;
        somebody_else.commit().await?;
        TestResult::Ok(())
    });
    committed?;
    assert_eq!(removed?, 1);
    let mut told = feed(&pool).await?;
    told.retain(|(event, ..)| event == "OwnerUserRemoved");
    let [(_, markdown, ..)] = told.as_slice() else {
        return Err(format!("{told:?}").into());
    };
    assert!(markdown.contains("Bo Owner"), "{markdown}");
    // Nor by the job of its line, later.
    let owed = owed_notices(&pool, RECORD_LINE_OWED_JOB).await?;
    assert!(owed.is_empty(), "{owed:?}");
    Ok(())
}

/// #19147: a new owner of a monitor is told of once in its feed, dated at the change, and in its
/// channels, also where the feed could not be written right after it.
#[tokio::test]
async fn an_owner_whose_line_could_not_be_written_is_told_of_later() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let recorder = Arc::new(Recorder::default());
    let service = service(&pool, &recorder)?;
    let outage = Outage::of_writes(&pool, &["MonitorFeed"]).await?;
    add_owner(&service, "MonitorOwnerUser", "userId", ADA, &bo()).await?;
    let changed_by = Utc::now();
    outage.end(&pool).await?;
    assert_eq!(feed(&pool).await?, Vec::new());
    let is_invitation = |asked: &Asked| matches!(asked, Asked::InviteUsers { .. });
    let asked = wait_for(&recorder, 1).await;
    assert!(asked.iter().all(is_invitation), "{asked:?}");
    let owed = owed_notices(&pool, RECORD_LINE_OWED_JOB).await?;
    assert_eq!(owed.len(), 1, "{owed:?}");

    let messaging = Arc::clone(&recorder) as Arc<dyn WorkspaceMessaging>;
    let feeds = RecordFeeds::new(DashboardUrl::default(), messaging);
    feeds.write_owed_line(&service, &owed[0]).await?;
    let asked = wait_for(&recorder, 2).await;
    let posted: Vec<&Asked> = asked.iter().filter(|asked| !is_invitation(asked)).collect();
    let [Asked::Post { record, author, .. }] = posted.as_slice() else {
        return Err(format!("{asked:?}").into());
    };
    assert_eq!((record, author), (&monitor(), &Some(BO.to_string())));

    // A server that stopped before it was done with the job leaves it to another.
    feeds.write_owed_line(&service, &owed[0]).await?;
    let entries = feed(&pool).await?;
    let [(kind, .., by)] = entries.as_slice() else {
        return Err(format!("{entries:?}").into());
    };
    assert_eq!((kind.as_str(), by.as_deref()), ("OwnerUserAdded", Some(BO)));
    let at: DateTime<Utc> = sqlx::query_scalar(r#"SELECT "postedAt" FROM "MonitorFeed""#)
        .fetch_one(&pool)
        .await?;
    assert!(at < changed_by, "{at}, before {changed_by}");
    Ok(())
}
