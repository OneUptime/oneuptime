//! Runs a test over each pair of stores (feature `testing`): the in-memory ones, and the
//! ones over Node's PostgreSQL tables, in a database of the test's own copied from the
//! baseline `oneuptime migrate` applies.
//!
//! A test is an `async fn name() -> Result<(), _>` named in
//! [`twin_tests!`](crate::twin_tests), which makes `name::in_memory` and `name::postgres` of
//! it. Its domain asks [`bundle`] for the stores of the run it is in.
//!
//! Node's tables require each row a row names to be there: an incident's project, state and
//! severity, a page's incident, a rule's people and schedules. A test names them without
//! making them, as the in-memory stores let it; the test's database makes each one, with
//! what its columns need, as a row first names it - deleted, so that nothing reads it, until
//! the test writes it itself. A project gets a monitor status and severities, as Node gives
//! every new project: a monitor starts in the status, a person's rules are per severity.

use crate::paging_feed::PagingFeed;
use crate::pg::{PgIncidentsStore, PgOnCallStore};
use crate::state::{
    DomainError, InMemoryIncidentsStore, InMemoryOnCallStore, IncidentRecord, IncidentsDomainState,
    IncidentsSharedParts, IncidentsStore, ManualClock, OnCallStore, PrivacyScope,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    StateDefinition, StateTimelineRecordKind, StatusPageSummary,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_base_api::AuthResolver;
use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::DashboardUrl;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

pub(crate) mod schedules;

/// What a test run over a pair of stores ends with.
pub type TwinResult = Result<(), Box<dyn std::error::Error>>;

tokio::task_local! {
    static POSTGRES: Option<PgPool>;
}

/// A database copied from the baseline, that makes the rows its rows name.
async fn database() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let made = ou_db_pg::testing::fresh_pool().await?;
    for (_, pool) in made.iter() {
        sqlx::raw_sql(PARENT_ROWS).execute(pool).await?;
    }
    Ok(made)
}

/// Runs `test` over the in-memory stores.
pub async fn in_memory<E: Into<Box<dyn std::error::Error>>>(
    test: impl Future<Output = Result<(), E>>,
) -> TwinResult {
    POSTGRES.scope(None, test).await.map_err(Into::into)
}

/// Runs `test` over Node's tables, in a database made for it and removed after it; skipped
/// where no PostgreSQL is set up for tests.
pub async fn postgres<E: Into<Box<dyn std::error::Error>>>(
    test: impl Future<Output = Result<(), E>>,
) -> TwinResult {
    let (database, pool) = ou_testkit::or_skip!(database().await?);
    let outcome = POSTGRES.scope(Some(pool.clone()), test).await;
    pool.close().await;
    drop(database);
    outcome.map_err(Into::into)
}

/// The database of the run this is called in: none in memory.
pub fn pool() -> Option<PgPool> {
    POSTGRES.try_with(Clone::clone).ok().flatten()
}

/// Gives a status page the subscribers its summary counts, as Node keeps them
/// (`StatusPageSubscriber`, confirmed and not unsubscribed): its email, SMS and webhook
/// subscribers, one row each. The in-memory store keeps the counts themselves.
pub async fn add_subscribers(page: &StatusPageSummary) -> Result<(), sqlx::Error> {
    let Some(pool) = pool() else {
        return Ok(());
    };
    let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "projectId", "statusPageId",
               "subscriberEmail", "subscriberPhone", "subscriberWebhook",
               "isSubscriptionConfirmed", "version", "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $1::uuid, $2::uuid,
               CASE WHEN n <= $3 THEN 'subscriber-' || n || '@example.com' END,
               CASE WHEN n > $3 AND n <= $3 + $4 THEN '+1415555' || lpad(n::text, 4, '0') END,
               CASE WHEN n > $3 + $4 THEN 'https://hooks.example.com/' || n END,
               true, 1, 'System', now(), now()
           FROM generate_series(1, $3 + $4 + $5) n"#,
    )
    .bind(&page.project_id)
    .bind(&page.id)
    .bind(count(page.email_subscriber_count))
    .bind(count(page.sms_subscriber_count))
    .bind(count(page.webhook_subscriber_count))
    .execute(&pool)
    .await
    .map(drop)
}

/// Writes the incident `id`, called `title`, as an open one of `project_id`, and the states its
/// project moves it through. Nobody is paged about an incident that only a run names: the test's
/// database makes that one deleted.
pub async fn open_incident(
    store: &dyn IncidentsStore,
    (project_id, id): (&str, &str),
    title: &str,
    at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let state_id = |order: i32| format!("a5a5a5a5-0000-4000-8000-{order:012}");
    for (order, name) in [(1, "Identified"), (2, "Acknowledged"), (3, "Resolved")] {
        let state = StateDefinition {
            id: state_id(order),
            project_id: project_id.to_string(),
            name: name.to_string(),
            order: Some(order),
            is_created_state: order == 1,
            is_acknowledged_state: order == 2,
            is_resolved_state: order == 3,
        };
        store
            .upsert_state(StateTimelineRecordKind::Incident, state)
            .await?;
    }
    let (severities, _) = store.list_project_severities(project_id).await?;
    store
        .upsert_incident(IncidentRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            title: title.to_string(),
            description: String::new(),
            current_incident_state_id: state_id(1),
            incident_severity_id: severities.into_iter().next().map(|(id, _)| id),
            incident_number: 1,
            incident_number_with_prefix: "INC-1".to_string(),
            declared_at: Some(at),
            created_at: at,
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope::default(),
            is_visible_on_status_page: false,
        })
        .await
}

/// What an acknowledged page writes its record's next state through. It has no hooks: what
/// follows from that state is tested over the server's own service, and is not what these tests
/// compare the stores by.
fn records_service(pool: &PgPool) -> PagingFeed {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
    PagingFeed::new(pool.clone(), Arc::new(service), dashboard)
}

/// Makes `name::in_memory` and `name::postgres` of each test `name`: the test run over each
/// pair of stores.
#[macro_export]
macro_rules! twin_tests {
    ($($name:ident),+ $(,)?) => {$(
        mod $name {
            #[tokio::test]
            async fn in_memory() -> $crate::testing::TwinResult {
                $crate::testing::in_memory(super::$name()).await
            }

            #[tokio::test]
            async fn postgres() -> $crate::testing::TwinResult {
                $crate::testing::postgres(super::$name()).await
            }
        }
    )+};
}

/// Who is a member of a project, and how they may be paged, as a test makes them: in memory,
/// what the in-memory store is told; over Node's tables, a `TeamMember` row of a team of the
/// project's, and their own verified numbers and addresses.
#[derive(Debug, Clone)]
pub enum ProjectMembers {
    /// The in-memory store's members.
    Memory(Arc<InMemoryOnCallStore>),
    /// Node's `TeamMember` rows.
    Postgres(PgPool),
}

impl ProjectMembers {
    /// Makes `user_id` a member of `project_id`.
    pub async fn add(&self, project_id: &str, user_id: &str) -> Result<(), sqlx::Error> {
        match self {
            Self::Memory(store) => {
                store.add_project_member(project_id, user_id);
                Ok(())
            }
            Self::Postgres(pool) => sqlx::query(
                r#"WITH team AS (INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version",
                       "createdByActorType", "createdAt", "updatedAt", "deletedAt")
                       VALUES (gen_random_uuid(), $1::uuid, 'Members', gen_random_uuid()::text, 1,
                       'System', now(), now(), now()) RETURNING "_id")
                   INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                       "hasAcceptedInvitation", "version", "createdByActorType", "createdAt", "updatedAt")
                   SELECT gen_random_uuid(), team."_id", $1::uuid, $2::uuid, true, 1, 'System', now(), now()
                   FROM team"#,
            )
            .bind(project_id)
            .bind(user_id)
            .execute(pool)
            .await
            .map(drop),
        }
    }

    /// Gives `user_id` a verified contact method in `project_id` for each of `channels`
    /// (`"SMS"`, `"Call"`, `"WhatsApp"`, `"Email"`, or `"Push"`), which a ladder's steps page.
    /// The in-memory store keeps a ladder without them.
    pub async fn add_methods(
        &self,
        project_id: &str,
        user_id: &str,
        channels: &[&str],
    ) -> Result<(), sqlx::Error> {
        let Self::Postgres(pool) = self else {
            return Ok(());
        };
        for channel in channels {
            match *channel {
                "Email" => {
                    let email = format!("{user_id}@example.com");
                    sqlx::query(
                        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email",
                               "verificationCode", "isVerified", "version", "createdByActorType",
                               "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1::uuid, $2::uuid, $3, 'x', true, 1,
                               'System', now(), now())"#,
                    )
                    .bind(project_id)
                    .bind(user_id)
                    .bind(&email)
                    .execute(pool)
                    .await?;
                }
                "Push" => {
                    sqlx::query(
                        r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken",
                               "deviceType", "deviceName", "isVerified", "version",
                               "createdByActorType", "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1::uuid, $2::uuid, gen_random_uuid()::text,
                               'iOS', 'Test Phone', true, 1, 'System', now(), now())"#,
                    )
                    .bind(project_id)
                    .bind(user_id)
                    .execute(pool)
                    .await?;
                }
                _ => {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "User{channel}" ("_id", "projectId", "userId", "phone",
                               "verificationCode", "isVerified", "version", "createdByActorType",
                               "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1::uuid, $2::uuid, '+14155550100', 'x', true, 1,
                               'System', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .execute(pool)
                    .await?;
                }
            }
        }
        Ok(())
    }
}

/// A domain over the stores of the run this is called in, as
/// [`IncidentsDomainState::in_memory`] makes one: with its stores, who the notifications went
/// to, the transcripts, its clock, and how a test makes people members of a project.
pub type TwinBundle = (
    Arc<IncidentsDomainState>,
    Arc<dyn IncidentsStore>,
    Arc<dyn OnCallStore>,
    Arc<RecordingNotificationDispatcher>,
    Arc<ReferenceTranscriptProvider>,
    Arc<ManualClock>,
    ProjectMembers,
);

/// The domain of the run this is called in, encrypting with `encryption_secret`.
pub fn bundle(
    auth_resolver: Arc<dyn AuthResolver>,
    encryption_secret: impl Into<String>,
) -> TwinBundle {
    let encryption_secret = encryption_secret.into();
    let (incidents, oncall, members): (Arc<dyn IncidentsStore>, Arc<dyn OnCallStore>, _) =
        match pool() {
            Some(pool) => (
                Arc::new(PgIncidentsStore::new(pool.clone())),
                Arc::new(
                    PgOnCallStore::new(pool.clone(), encryption_secret.clone(), None)
                        .with_paging_feed(records_service(&pool)),
                ),
                ProjectMembers::Postgres(pool),
            ),
            None => {
                let oncall = Arc::new(InMemoryOnCallStore::new());
                (
                    Arc::new(InMemoryIncidentsStore::new()),
                    oncall.clone(),
                    ProjectMembers::Memory(oncall),
                )
            }
        };
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(
        oncall.clone(),
    ));
    let transcripts = Arc::new(ReferenceTranscriptProvider::default());
    let clock = Arc::new(ManualClock::new(Utc::now()));
    let state = IncidentsDomainState::new(
        auth_resolver,
        incidents.clone(),
        oncall.clone(),
        Arc::new(ReferenceAiDraftProvider),
        transcripts.clone(),
        dispatcher.clone(),
        encryption_secret,
        clock.clone(),
        IncidentsSharedParts::in_process(),
    );
    (
        state,
        incidents,
        oncall,
        dispatcher,
        transcripts,
        clock,
        members,
    )
}

/// What finds, with a caller's permissions, the on-call time logs of `project_id` and the people
/// on them that Node's tables would answer them with: where the stores are in memory, which keep
/// no such rows, a service over rows made of what they hold. `None` over Node's tables.
pub(crate) async fn service_over_time_logs(
    state: &IncidentsDomainState,
    project_id: &str,
) -> Result<Option<Arc<PgService>>, DomainError> {
    if state.incidents_store.pg_pool().is_some() {
        return Ok(None);
    }
    let store = &state.oncall_store;
    let logs = store.list_time_logs(project_id).await?;
    let people: BTreeSet<&String> = logs.iter().map(|log| &log.user_id).collect();
    let people: Vec<String> = people.into_iter().cloned().collect();
    let named = store.resolve_user_profiles(project_id, &people).await?;
    let rows = InMemoryPgExecutor::new();
    let add = |table: &str, row: Value| {
        if let Value::Object(row) = row {
            rows.seed_row(table, row);
        }
    };
    for id in &people {
        let person = named.get(id);
        let row = json!({
            "_id": id,
            "name": person.and_then(|person| person.name.as_deref()),
            "email": person.and_then(|person| person.email.as_deref()),
            "profilePictureId": person.and_then(|person| person.profile_picture_id.as_deref()),
        });
        add("User", row);
    }
    let moment = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    for log in logs {
        let row = json!({
            "_id": log.id,
            "projectId": log.project_id,
            "userId": log.user_id,
            "onCallDutyPolicyId": log.on_call_duty_policy_id,
            "startsAt": moment(log.starts_at),
            "endsAt": log.ends_at.map(moment),
        });
        add("OnCallDutyPolicyTimeLog", row);
    }
    let config = PgServiceConfig::without_key();
    Ok(Some(Arc::new(PgService::new(Arc::new(rows), config))))
}

/// What a test's database is given before the test: the rows a row of this crate names
/// that this crate does not write are made as they are named, and each new project gets
/// the monitor status Node gives it.
const PARENT_ROWS: &str = r#"
CREATE FUNCTION ou_test_parent(parent regclass, id uuid, project uuid) RETURNS void
LANGUAGE plpgsql AS $fn$
DECLARE
    names text := '"_id"';
    vals text := format('%L::uuid', id);
    col record;
    child uuid;
    ref regclass;
    there uuid;
BEGIN
    EXECUTE format('SELECT "_id" FROM %s WHERE "_id" = $1', parent) INTO there USING id;
    IF there IS NOT NULL THEN
        RETURN;
    END IF;
    FOR col IN
        SELECT a.attnum, a.attname, format_type(a.atttypid, a.atttypmod) AS typ, a.atttypmod
        FROM pg_attribute a
        WHERE a.attrelid = parent AND a.attnum > 0 AND NOT a.attisdropped AND a.attnotnull
            AND NOT a.atthasdef AND a.attname <> '_id'
        ORDER BY a.attnum
    LOOP
        names := names || ', ' || quote_ident(col.attname);
        IF col.attname = 'projectId' THEN
            -- The project first, which the row names.
            PERFORM ou_test_parent('"Project"'::regclass, project, project);
            vals := vals || format(', %L::uuid', project);
        ELSIF col.typ = 'uuid' THEN
            child := gen_random_uuid();
            ref := NULL;
            SELECT c.confrelid::regclass INTO ref FROM pg_constraint c
                WHERE c.conrelid = parent AND c.contype = 'f' AND c.conkey = ARRAY[col.attnum];
            IF ref IS NOT NULL THEN
                PERFORM ou_test_parent(ref, child, project);
            END IF;
            vals := vals || format(', %L::uuid', child);
        ELSIF col.typ LIKE 'character varying(%' THEN
            vals := vals || format(', %L', left(id::text, col.atttypmod - 4));
        ELSIF col.typ LIKE 'character varying%' OR col.typ = 'text' THEN
            vals := vals || format(', %L', id::text);
        ELSIF col.typ = 'boolean' THEN
            vals := vals || ', false';
        ELSIF col.typ LIKE 'timestamp%' THEN
            vals := vals || ', now()';
        ELSIF col.typ IN ('jsonb', 'json') THEN
            vals := vals || ', ''{}''';
        ELSIF col.typ = 'bytea' THEN
            vals := vals || ', ''''::bytea';
        ELSE
            vals := vals || ', 1';
        END IF;
    END LOOP;
    IF EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = parent
            AND a.attname = 'deletedAt' AND NOT a.attisdropped) THEN
        names := names || ', "deletedAt"';
        vals := vals || ', ''epoch''::timestamptz';
    END IF;
    EXECUTE format('INSERT INTO %s (%s) VALUES (%s) ON CONFLICT DO NOTHING', parent, names, vals);
END
$fn$;

CREATE FUNCTION ou_test_parents() RETURNS trigger
LANGUAGE plpgsql AS $fn$
DECLARE
    fk record;
    stored jsonb := to_jsonb(NEW);
    project uuid := (stored ->> 'projectId')::uuid;
BEGIN
    -- A link row (`IncidentMonitor`...) has no project of its own: it is the project of the
    -- row it links from.
    IF project IS NULL THEN
        FOR fk IN
            SELECT a.attname, c.confrelid::regclass AS parent
            FROM pg_constraint c
            JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
            JOIN pg_attribute p ON p.attrelid = c.confrelid AND p.attname = 'projectId'
            WHERE c.conrelid = TG_RELID AND c.contype = 'f'
            ORDER BY a.attnum
        LOOP
            IF project IS NULL AND stored ->> fk.attname IS NOT NULL THEN
                EXECUTE format('SELECT "projectId" FROM %s WHERE "_id" = $1', fk.parent)
                    INTO project USING (stored ->> fk.attname)::uuid;
            END IF;
        END LOOP;
    END IF;
    project := COALESCE(project, (stored ->> '_id')::uuid);
    FOR fk IN
        SELECT a.attname, c.confrelid::regclass AS parent
        FROM pg_constraint c
        JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
        WHERE c.conrelid = TG_RELID AND c.contype = 'f'
    LOOP
        IF stored ->> fk.attname IS NOT NULL THEN
            PERFORM ou_test_parent(fk.parent, (stored ->> fk.attname)::uuid, project);
        END IF;
    END LOOP;
    -- A row made because another named it is the test's own once the test writes it.
    IF TG_OP = 'UPDATE' AND (to_jsonb(OLD) ->> 'deletedAt')::timestamptz = 'epoch'::timestamptz THEN
        NEW := jsonb_populate_record(NEW, '{"deletedAt": null}'::jsonb);
    END IF;
    RETURN NEW;
END
$fn$;

CREATE FUNCTION ou_test_project_statuses() RETURNS trigger
LANGUAGE plpgsql AS $fn$
BEGIN
    INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority",
        "isOperationalState", "version", "createdAt", "updatedAt")
    VALUES (gen_random_uuid(), NEW."_id", 'Operational', 'operational-' || NEW."_id", '#16a34a', 1,
        true, 1, now(), now());
    INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order",
        "version", "createdAt", "updatedAt")
    VALUES (gen_random_uuid(), NEW."_id", 'Critical', 'critical-' || NEW."_id", '#dc2626', 1, 1,
        now(), now());
    INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order",
        "version", "createdAt", "updatedAt")
    VALUES (gen_random_uuid(), NEW."_id", 'Critical', 'critical-' || NEW."_id", '#dc2626', 1, 1,
        now(), now());
    RETURN NEW;
END
$fn$;

CREATE TRIGGER ou_test_project_statuses AFTER INSERT ON "Project"
    FOR EACH ROW EXECUTE FUNCTION ou_test_project_statuses();

DO $do$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'AIAgentTaskPullRequest', 'AIRun', 'Alert', 'AlertEpisode', 'AlertEpisodeFeed',
        'AlertEpisodeMember', 'AlertEpisodeOwnerTeam', 'AlertEpisodeOwnerUser',
        'AlertEpisodeStateTimeline', 'AlertFeed', 'AlertInternalNote', 'AlertInternalNoteFile',
        'AlertLabel', 'AlertOwnerTeam', 'AlertOwnerUser', 'AlertService', 'AlertSeverity',
        'AlertState', 'AlertStateTimeline', 'AutoRemediationSuggestion', 'CallLog', 'CephCluster',
        'CloudResource', 'CodeRepository', 'CustomNotificationChannel', 'DatabaseServer',
        'DockerHost', 'DockerSwarmCluster', 'EmailLog', 'File', 'Holiday', 'HolidayCalendar',
        'Host', 'Incident', 'IncidentEpisode', 'IncidentEpisodeFeed', 'IncidentEpisodeMember',
        'IncidentEpisodeOwnerTeam', 'IncidentEpisodeOwnerUser', 'IncidentEpisodePublicNote',
        'IncidentEpisodePublicNoteFile', 'IncidentEpisodeStateTimeline', 'IncidentFeed',
        'IncidentInternalNote', 'IncidentInternalNoteFile', 'IncidentLabel', 'IncidentMonitor',
        'IncidentOwnerTeam', 'IncidentOwnerUser', 'IncidentPostmortemActionItem',
        'IncidentPostmortemAttachmentFile', 'IncidentPublicNote', 'IncidentPublicNoteFile',
        'IncidentService', 'IncidentSeverity', 'IncidentState', 'IncidentStateTimeline',
        'IncidentStatusPage', 'IncidentVideoCall', 'IoTFleet', 'KubernetesCluster', 'Monitor',
        'MonitorGroupResource', 'NetworkDevice', 'NetworkSite', 'OnCallDutyPolicy',
        'OnCallDutyPolicyEscalationRule', 'OnCallDutyPolicyEscalationRuleSchedule',
        'OnCallDutyPolicyEscalationRuleTeam', 'OnCallDutyPolicyEscalationRuleUser',
        'OnCallDutyPolicyExecutionLog', 'OnCallDutyPolicyExecutionLogTimeline',
        'OnCallDutyPolicyOwnerTeam', 'OnCallDutyPolicySchedule', 'OnCallDutyPolicyScheduleLabel',
        'OnCallDutyPolicyScheduleLayer', 'OnCallDutyPolicyScheduleLayerUser',
        'OnCallDutyPolicyScheduleOwnerTeam', 'OnCallDutyPolicyScheduleOwnerUser',
        'OnCallDutyPolicyTimeLog', 'OnCallDutyPolicyUserOverride', 'OpenStackCloud', 'PodmanHost',
        'Project', 'ProxmoxCluster', 'PublicNoteApprovalStep', 'PublicNoteApprovalStepTeam',
        'PublicNoteApprovalStepUser', 'PushNotificationLog', 'RunnerJob',
        'ScheduledMaintenanceFeed', 'ScheduledMaintenancePublicNote',
        'ScheduledMaintenancePublicNoteFile', 'ScheduledMaintenanceState',
        'ScheduledMaintenanceStateTimeline', 'Service', 'SmsLog', 'StatusPage',
        'StatusPageResource', 'StatusPageSubscriber', 'StorageArray', 'Team', 'TeamMember',
        'TelegramLog', 'User', 'UserCall', 'UserEmail', 'UserMattermost', 'UserMicrosoftTeams',
        'UserNotificationRule', 'UserOnCallLog', 'UserOnCallLogTimeline', 'UserPush', 'UserSMS',
        'UserSlack', 'UserTelegram', 'UserWebhook', 'UserWhatsApp', 'VMwareVCenter', 'WebhookLog',
        'WhatsAppLog', 'WorkspaceNotificationLog', 'XcpNgPool']
    LOOP
        EXECUTE format('CREATE TRIGGER ou_test_parents BEFORE INSERT OR UPDATE ON %I
            FOR EACH ROW EXECUTE FUNCTION ou_test_parents()', t);
    END LOOP;
END
$do$;
"#;
