//! A server that stops in the middle of creating a record (#17010), over a real PostgreSQL. The
//! create runs on a server of its own, which is stopped while the statement a step begins with
//! waits. The record's follow-up job, which another server then takes, does what was left: the
//! project holds what it holds after a create that came to its end, and the same job run once more
//! adds nothing.

use super::failed_starts_pg::looking_away_first;
use super::quiet_alerts_pg::{on_a_deep_stack, worker_with, TestResult, DEEP_HOOKS_STACK_BYTES};
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::{find_column, find_table};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission, WorkflowTriggerEmitter,
};
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::run_starter::RunStarterRelay;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_testkit::TestPgDatabase;
use ou_workers::bullmq_cutover::finish_node_work;
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, JobProcessOutcome, PgQueueBackend, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

/// What the server that is stopped calls itself to PostgreSQL.
const STOPPED_SERVER: &str = "a server that stops";

/// Behind the name of a table that a server gets to while the rest of a create goes on. It stops
/// there once that is all it does, so always at the same place.
const BEHIND_THE_CREATE: &str = " behind the create";

/// What every record is called.
const TITLE: &str = "Checkout is slow";

/// The lists of a record kept in tables that do not name the project: the table, the record's
/// table and the column that names the record.
const LISTS: [(&str, &str, &str); 14] = [
    ("IncidentLabel", "Incident", "incidentId"),
    ("IncidentMonitor", "Incident", "incidentId"),
    ("IncidentOnCallDutyPolicy", "Incident", "incidentId"),
    ("AlertLabel", "Alert", "alertId"),
    ("AlertOnCallDutyPolicy", "Alert", "alertId"),
    (
        "IncidentEpisodeLabel",
        "IncidentEpisode",
        "incidentEpisodeId",
    ),
    (
        "IncidentEpisodeOnCallDutyPolicy",
        "IncidentEpisode",
        "incidentEpisodeId",
    ),
    ("AlertEpisodeLabel", "AlertEpisode", "alertEpisodeId"),
    (
        "AlertEpisodeOnCallDutyPolicy",
        "AlertEpisode",
        "alertEpisodeId",
    ),
    (
        "ScheduledMaintenanceLabel",
        "ScheduledMaintenance",
        "scheduledMaintenanceId",
    ),
    (
        "ScheduledMaintenanceMonitor",
        "ScheduledMaintenance",
        "scheduledMaintenanceId",
    ),
    ("MonitorLabel", "Monitor", "monitorId"),
    (
        "ServiceLevelObjectiveMonitor",
        "ServiceLevelObjective",
        "serviceLevelObjectiveId",
    ),
    (
        "ServiceLevelObjectiveAutoAddedMonitor",
        "ServiceLevelObjective",
        "serviceLevelObjectiveId",
    ),
];

/// How many tables one statement reads, each of which it locks with its indexes.
const TABLES_READ_AT_ONCE: usize = 16;

#[derive(Debug, Clone, Copy)]
pub(super) enum Create {
    /// From the Dashboard, linked to an alert.
    IncidentByAPerson,
    /// By a monitor, which hands over owners and roles.
    IncidentByAMonitor,
    /// By a monitor of a data store, which hands over owners, and what the alert is about and what
    /// caused it.
    AlertByAMonitor,
    /// By a monitor, in a project with no rule that declares an incident from it.
    AlertWithoutIncident,
    /// From the Dashboard, with the incident it is about.
    IncidentEpisode,
    /// From the Dashboard, with the alert it is about.
    AlertEpisode,
    MaintenanceEvent,
}

impl Create {
    pub(super) const fn table(self) -> &'static str {
        match self {
            Self::IncidentByAPerson | Self::IncidentByAMonitor => "Incident",
            Self::AlertByAMonitor | Self::AlertWithoutIncident => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
            Self::MaintenanceEvent => "ScheduledMaintenance",
        }
    }

    /// A project to create it in, whose rules make it private where `is_private`.
    pub(super) async fn project(self, pool: &PgPool, is_private: bool) -> TestResult<Acme> {
        let acme = Acme::seed(pool, is_private).await?;
        if matches!(self, Self::AlertWithoutIncident) {
            sqlx::query(
                r#"UPDATE "AlertIncidentRule" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
            )
            .bind(acme.project)
            .execute(pool)
            .await?;
        }
        Ok(acme)
    }

    /// The create, as the Dashboard or a monitor asks for it.
    pub(super) fn in_project(self, acme: &Acme) -> CreateBy {
        let (props, data, misc) = match self {
            Self::IncidentByAPerson => (
                acme.maya(),
                json!({
                    "incidentSeverityId": acme.id_of("Major"),
                    "monitors": [acme.id_of("Checkout")],
                    "changeMonitorStatusToId": acme.id_of("Offline"),
                    "onCallDutyPolicies": [acme.id_of("Record policy")],
                }),
                json!({
                    "alertIdsToLink": [acme.id_of("Payments fail")],
                    "acknowledgeAlertsToLink": true,
                }),
            ),
            Self::IncidentByAMonitor => (
                InteractionProps::root(),
                json!({
                    "incidentSeverityId": acme.id_of("Major"),
                    "monitors": [acme.id_of("Checkout")],
                    "onCallDutyPolicies": [acme.id_of("Record policy")],
                    "rootCause": "The check failed.",
                    "isCreatedAutomatically": true,
                }),
                json!({
                    "notifyOwners": true,
                    "monitorCreateAdditions": {
                        "monitorName": "Checkout",
                        "memberRoles": [{
                            "userId": acme.id_of("Lena"),
                            "roleId": acme.id_of("Commander"),
                        }],
                    },
                }),
            ),
            Self::AlertByAMonitor | Self::AlertWithoutIncident => (
                InteractionProps::root(),
                json!({
                    "alertSeverityId": acme.id_of("High"),
                    "monitorId": acme.id_of("Checkout"),
                    "onCallDutyPolicies": [acme.id_of("Record policy")],
                    "rootCause": "The check failed.",
                    "isCreatedAutomatically": true,
                }),
                json!({
                    "notifyOwners": true,
                    "monitorCreateAdditions": {
                        "dataAlert": {
                            "dataStoreId": acme.id_of("Warehouse"),
                            "causeAlertId": acme.id_of("Payments fail"),
                            "isPagedItself": true,
                        },
                    },
                }),
            ),
            Self::IncidentEpisode => (
                acme.maya(),
                json!({ "onCallDutyPolicies": [acme.id_of("Record policy")] }),
                json!({ "incidentIdsToAdd": [acme.id_of("Login is down")] }),
            ),
            Self::AlertEpisode => (
                acme.maya(),
                json!({ "onCallDutyPolicies": [acme.id_of("Record policy")] }),
                json!({ "alertIdsToAdd": [acme.id_of("Payments fail")] }),
            ),
            Self::MaintenanceEvent => (
                acme.maya(),
                json!({
                    "monitors": [acme.id_of("Checkout")],
                    "startsAt": "2030-01-05T10:00:00.000Z",
                    "endsAt": "2030-01-05T12:00:00.000Z",
                }),
                json!({}),
            ),
        };
        let data = merged(
            json!({
                "projectId": acme.project,
                "title": TITLE,
                "description": "Payments take a minute.",
            }),
            data,
        );
        let mut create_by = CreateBy::new(data, props);
        create_by.misc_data_props = merged(
            json!({
                "ownerUsers": [acme.id_of("Lena")],
                "ownerTeams": [acme.id_of("Payments")],
            }),
            misc,
        );
        create_by
    }

    /// The same create with nothing asked for that its row does not say, nor what its creator may
    /// do: they may change a monitor's status only where that is known.
    fn told_by_its_row(self, acme: &Acme) -> CreateBy {
        let mut create_by = self.in_project(acme);
        create_by.misc_data_props.clear();
        create_by.data.remove("changeMonitorStatusToId");
        create_by
    }
}

/// What happens at a step of a create.
#[derive(Debug, Clone, Copy)]
pub(super) enum Trouble {
    /// Its server stops.
    Stop,
    /// The step fails, and the server goes on with the others.
    Failure,
}

fn merged(base: Value, more: Value) -> Map<String, Value> {
    let mut merged = Map::new();
    for part in [base, more] {
        merged.extend(part.as_object().cloned().unwrap_or_default());
    }
    merged
}

/// A project with a rule of each kind a new record goes through, whose rows are known by name.
pub(super) struct Acme {
    pub(super) project: Uuid,
    ids: HashMap<String, Uuid>,
}

impl Acme {
    pub(super) fn id_of(&self, name: &str) -> Uuid {
        self.ids[name]
    }

    /// Maya, who may do everything in the project.
    pub(super) fn maya(&self) -> InteractionProps {
        let project = self.project.to_string();
        let mut props =
            InteractionProps::for_user(self.id_of("Maya").to_string(), Some(project.clone()));
        props.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectOwner")],
            },
        );
        props
    }

    /// Writes the row `name` of `table`, whose name and slug are filled in where it has them.
    pub(super) async fn add(
        &mut self,
        pool: &PgPool,
        table: &str,
        name: &str,
        row: Value,
    ) -> TestResult<Uuid> {
        let descriptor = find_table(table).ok_or_else(|| format!("no table {table}"))?;
        let has = |column: &str| find_column(descriptor, column).is_some();
        let id = Uuid::new_v4();
        let mut row = merged(json!({ "_id": id, "version": 1 }), row);
        for (column, value) in [
            ("projectId", json!(self.project)),
            ("name", json!(name)),
            ("slug", json!(format!("slug-{id}"))),
        ] {
            if has(column) {
                row.entry(column).or_insert(value);
            }
        }
        let columns: Vec<String> = row.keys().map(|column| format!(r#""{column}""#)).collect();
        let columns = columns.join(", ");
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        )))
        .bind(Value::Object(row))
        .execute(pool)
        .await
        .map_err(|error| format!("{table} {name}: {error}"))?;
        self.ids.insert(name.to_string(), id);
        Ok(id)
    }

    /// Puts the row `name` on a list of the rule `rule`.
    pub(super) async fn put_on(
        &self,
        pool: &PgPool,
        list: &str,
        rule: Uuid,
        name: &str,
    ) -> TestResult {
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{list}" VALUES ($1, $2)"#
        )))
        .bind(rule)
        .bind(self.id_of(name))
        .execute(pool)
        .await
        .map_err(|error| format!("{list} {name}: {error}"))?;
        Ok(())
    }

    /// The project, whose rules make every incident, alert and episode private where `is_private`.
    pub(super) async fn seed(pool: &PgPool, is_private: bool) -> TestResult<Self> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi",
                   "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation",
                   "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation")
               VALUES ($1, 1, 'Acme', 'acme-' || $1::text, TRUE, TRUE, TRUE, TRUE, TRUE)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        let mut acme = Self {
            project,
            ids: HashMap::new(),
        };
        acme.seed_people_and_lists(pool).await?;
        acme.seed_rules(pool, is_private).await?;
        Ok(acme)
    }

    async fn seed_people_and_lists(&mut self, pool: &PgPool) -> TestResult {
        for team in ["Payments", "Platform"] {
            self.add(pool, "Team", team, json!({})).await?;
        }
        for person in ["Maya", "Lena", "Omar", "Ines"] {
            let email = format!("{person}-{}@example.com", self.project.simple());
            let user = self
                .add(pool, "User", person, json!({ "email": email }))
                .await?;
            let member = json!({
                "teamId": self.id_of("Payments"),
                "userId": user,
                "hasAcceptedInvitation": true,
            });
            self.add(
                pool,
                "TeamMember",
                &format!("{person}'s membership"),
                member,
            )
            .await?;
        }
        let state =
            |order: i16, flag: &str| json!({ "color": "#ef4444", "order": order, flag: true });
        for table in ["IncidentState", "AlertState"] {
            for (order, name, flag) in [
                (1, "Created", "isCreatedState"),
                (2, "Acknowledged", "isAcknowledgedState"),
                (3, "Resolved", "isResolvedState"),
            ] {
                let known_as = format!("{table} {name}");
                self.add(pool, table, &known_as, state(order, flag)).await?;
            }
        }
        for (order, name, flag) in [
            (1, "Scheduled", "isScheduledState"),
            (2, "Ongoing", "isOngoingState"),
            (3, "Ended", "isEndedState"),
            (4, "Completed", "isResolvedState"),
        ] {
            self.add(pool, "ScheduledMaintenanceState", name, state(order, flag))
                .await?;
        }
        let first = json!({ "color": "#ef4444", "order": 1 });
        self.add(pool, "IncidentSeverity", "Major", first.clone())
            .await?;
        self.add(pool, "AlertSeverity", "High", first).await?;
        for (name, priority, flag) in [
            ("Operational", 1, "isOperationalState"),
            ("Offline", 2, "isOfflineState"),
        ] {
            let status = json!({ "color": "#22c55e", "priority": priority, flag: true });
            self.add(pool, "MonitorStatus", name, status).await?;
        }
        let monitor = json!({
            "monitorType": "Website",
            "currentMonitorStatusId": self.id_of("Operational"),
        });
        self.add(pool, "Monitor", "Checkout", monitor).await?;
        let store = json!({ "storeKey": "warehouse", "kind": "PostgreSQL" });
        self.add(pool, "DataStore", "Warehouse", store).await?;
        let color = json!({ "color": "#0ea5e9" });
        self.add(pool, "Label", "payments", color.clone()).await?;
        self.add(pool, "IncidentRole", "Commander", color).await?;
        for policy in ["Record policy", "Rule policy", "Episode policy"] {
            self.add(pool, "OnCallDutyPolicy", policy, json!({}))
                .await?;
        }
        let step = json!({
            "id": "restart", "type": "Manual", "title": "Restart the service", "order": 1,
        });
        let runbook = json!({ "isEnabled": true, "steps": [step] });
        self.add(pool, "Runbook", "Restart", runbook).await?;
        let provider = json!({ "llmType": "OpenAI", "modelName": "gpt-4o", "isDefault": true });
        self.add(pool, "LlmProvider", "A provider", provider)
            .await?;

        // Both are of last week: a server that looks for the creates of the last day that came to no
        // end leaves them alone, however long a test takes.
        let last_week = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
        let alert = json!({
            "title": "Payments fail",
            "createdAt": last_week,
            "currentAlertStateId": self.id_of("AlertState Created"),
            "alertSeverityId": self.id_of("High"),
        });
        let alert = self.add(pool, "Alert", "Payments fail", alert).await?;
        let owner = json!({ "alertId": alert, "userId": self.id_of("Ines") });
        self.add(pool, "AlertOwnerUser", "Ines's alert", owner)
            .await?;
        let incident = json!({
            "title": "Login is down",
            "createdAt": last_week,
            "currentIncidentStateId": self.id_of("IncidentState Created"),
            "incidentSeverityId": self.id_of("Major"),
        });
        self.add(pool, "Incident", "Login is down", incident)
            .await?;
        // Every record has the line of its first state. A change after it has a job of its own.
        for (kind, title) in [("Alert", "Payments fail"), ("Incident", "Login is down")] {
            let column = kind.to_lowercase();
            let first = json!({
                format!("{column}Id"): self.id_of(title),
                format!("{column}StateId"): self.id_of(&format!("{kind}State Created")),
                "startsAt": last_week,
                "createdAt": last_week,
                "isOwnerNotified": true,
            });
            let table = format!("{kind}StateTimeline");
            self.add(pool, &table, &format!("First state of {title}"), first)
                .await?;
        }
        Ok(())
    }

    /// One rule of each kind, which every record matches.
    async fn seed_rules(&mut self, pool: &PgPool, is_private: bool) -> TestResult {
        for kind in [
            "Incident",
            "Alert",
            "IncidentEpisode",
            "AlertEpisode",
            "ScheduledMaintenance",
        ] {
            let table = format!("{kind}LabelRule");
            let rule = self.add(pool, &table, &table, json!({})).await?;
            self.put_on(pool, &format!("{table}LabelToAdd"), rule, "payments")
                .await?;
            let table = format!("{kind}OwnerRule");
            let rule = self.add(pool, &table, &table, json!({})).await?;
            self.put_on(pool, &format!("{table}OwnerUser"), rule, "Omar")
                .await?;
            self.put_on(pool, &format!("{table}OwnerTeam"), rule, "Platform")
                .await?;
            if !kind.ends_with("Episode") {
                let table = format!("{kind}ReminderRule");
                let every = json!({ "reminderIntervalInMinutes": 30 });
                self.add(pool, &table, &table, every).await?;
            }
            if kind == "ScheduledMaintenance" {
                continue;
            }
            let table = format!("{kind}OnCallRule");
            let rule = self.add(pool, &table, &table, json!({})).await?;
            self.put_on(
                pool,
                &format!("{table}OnCallDutyPolicy"),
                rule,
                "Rule policy",
            )
            .await?;
            if is_private {
                let table = format!("{kind}PrivacyRule");
                self.add(pool, &table, &table, json!({})).await?;
            }
        }
        for kind in ["Incident", "Alert"] {
            let table = format!("{kind}GroupingRule");
            let window = json!({ "enableTimeWindow": true, "timeWindowMinutes": 30 });
            let rule = self.add(pool, &table, &table, window).await?;
            for (list, name) in [
                ("OnCallDutyPolicy", "Episode policy"),
                ("EpisodeOwnerUser", "Ines"),
                ("EpisodeLabel", "payments"),
            ] {
                self.put_on(pool, &format!("{table}{list}"), rule, name)
                    .await?;
            }
            let on = json!({ "triggerEntityType": kind });
            let known_as = format!("{kind} RunbookRule");
            let rule = self.add(pool, "RunbookRule", &known_as, on).await?;
            self.put_on(pool, "RunbookRuleRunbook", rule, "Restart")
                .await?;
        }
        let within = json!({ "responseTimeInMinutes": 15, "resolutionTimeInMinutes": 60 });
        self.add(pool, "IncidentSlaRule", "IncidentSlaRule", within)
            .await?;
        let declares = json!({ "incidentSeverityId": self.id_of("Major") });
        self.add(pool, "AlertIncidentRule", "AlertIncidentRule", declares)
            .await?;
        Ok(())
    }
}

/// The service every record is created through, with the hooks the server gives it.
pub(super) fn service_on(pool: &PgPool) -> TestResult<Arc<PgService>> {
    service_telling(pool, None)
}

/// [`service_on`], whose writes tell `workflows`.
pub(super) fn service_telling(
    pool: &PgPool,
    workflows: Option<Arc<dyn WorkflowTriggerEmitter>>,
) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        DashboardUrl::new(false, "localhost"),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            workflow_emitter: workflows,
            ..PgServiceConfig::default()
        },
    )))
}

/// The server that goes on where others stop.
pub(super) struct Server {
    _db: TestPgDatabase,
    pub(super) pool: PgPool,
    pub(super) service: Arc<PgService>,
    worker: WorkerRuntime,
    /// What its worker posts in the project's chat channels.
    pub(super) channels: Arc<RecordedChannels>,
    /// The connections and the service of another server, for which every statement that names a
    /// column of a table hidden from it ([`Server::hide`]) fails.
    pub(super) failing_pool: PgPool,
    pub(super) failing: Arc<PgService>,
    /// Reads every row that belongs to a project, some tables at a time.
    reads: Vec<String>,
}

impl Server {
    pub(super) async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let queue = Arc::new(PgQueueBackend::new(pool.clone()));
        queue.ensure_schema().await?;
        let service = service_on(&pool)?;
        let channels = Arc::new(RecordedChannels::default());
        let told = Arc::clone(&channels);
        let run_starter = RunStarterRelay::default();
        let worker = worker_with(&pool, &service, queue, run_starter, |deps| {
            deps.with_workspace_messaging(told)
        })
        .await?;
        sqlx::query("CREATE SCHEMA away").execute(&pool).await?;
        let failing_pool = looking_away_first(&pool);
        let failing = service_on(&failing_pool)?;
        // What a project did for the first time is noted behind the create: a stop may take that
        // along, and it is noted when it is done again.
        let tables: Vec<String> = sqlx::query_scalar(
            r#"SELECT "table_name"::text
               FROM information_schema.columns JOIN information_schema.tables
                   USING ("table_schema", "table_name")
               WHERE "table_schema" = 'public' AND "column_name" = 'projectId'
                   AND "table_type" = 'BASE TABLE' AND "table_name" <> 'ProjectMilestone'
               ORDER BY 1"#,
        )
        .fetch_all(&pool)
        .await?;
        let of_project = tables.iter().map(|table| {
            format!(
                r#"SELECT '{table}'::text, to_jsonb(r) FROM "{table}" r WHERE r."projectId"::text = $1"#
            )
        });
        let lists = LISTS.iter().map(|(list, record, column)| {
            format!(
                r#"SELECT '{list}'::text, to_jsonb(l) FROM "{list}" l
                   JOIN "{record}" r ON r."_id" = l."{column}" WHERE r."projectId"::text = $1"#
            )
        });
        let each: Vec<String> = of_project.chain(lists).collect();
        let reads = each
            .chunks(TABLES_READ_AT_ONCE)
            .map(|tables| tables.join(" UNION ALL "))
            .collect();
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            worker,
            channels,
            failing_pool,
            failing,
            reads,
        }))
    }

    /// Everything the project holds, a line for each row: one it was given is named, and of other
    /// rows' ids and of times the line only says that they are there.
    pub(super) async fn contents(&self, acme: &Acme) -> TestResult<Vec<String>> {
        let mut names: HashMap<Uuid, &str> = HashMap::from([(acme.project, "Acme")]);
        names.extend(acme.ids.iter().map(|(name, id)| (*id, name.as_str())));
        let mut contents = Vec::new();
        for read in &self.reads {
            let rows: Vec<(String, Value)> = sqlx::query_as(AssertSqlSafe(read.as_str()))
                .bind(acme.project.to_string())
                .fetch_all(&self.pool)
                .await?;
            contents.extend(
                rows.iter()
                    .map(|(table, row)| format!("{table} {}", told(row, &names))),
            );
        }
        contents.sort();
        Ok(contents)
    }

    /// Runs the follow-up jobs until none waits.
    pub(super) async fn follow_up(&self) -> TestResult {
        loop {
            // The server that queued it is gone, or done with it and with what it does behind it.
            on_their_way::finish().await;
            sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "status" = 'queued'"#)
                .execute(&self.pool)
                .await?;
            let outcome = self
                .worker
                .process_next_job(QueueName::RecordCreatedFollowUp)
                .await
                .map_err(|error| error.to_string())?;
            match outcome {
                None => return Ok(()),
                Some(JobProcessOutcome::OneOff {
                    succeeded: true, ..
                }) => {}
                Some(failed) => {
                    let errors: Vec<Option<String>> = sqlx::query_scalar(
                        r#"SELECT "last_error" FROM "ou_jobs" WHERE "status" = 'queued'"#,
                    )
                    .fetch_all(&self.pool)
                    .await?;
                    return Err(format!("{failed:?}: {errors:?}").into());
                }
            }
        }
    }

    /// What the follow-up jobs of the new records that wait were told.
    pub(super) async fn waiting_jobs(&self) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "status" = 'queued' AND "payload"->>'jobName' = 'RecordCreatedFollowUp'
               ORDER BY "id""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Queues jobs told `payloads`, as if the server that ran the last ones had stopped once it had
    /// done what they ask for.
    pub(super) async fn queue_again(&self, payloads: &[Value]) -> TestResult {
        for payload in payloads {
            sqlx::query(
                r#"INSERT INTO "ou_jobs" ("queue", "payload", "status")
                   VALUES ('RecordCreatedFollowUp', $1, 'queued')"#,
            )
            .bind(payload)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Whether the record that a create wrote in `table` is private.
    pub(super) async fn is_private(&self, acme: &Acme, table: &str) -> TestResult<bool> {
        let sql =
            format!(r#"SELECT "isPrivate" FROM "{table}" WHERE "projectId" = $1 AND "title" = $2"#);
        Ok(sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(acme.project)
            .bind(TITLE)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Whether the server that stops has a connection, one that waits for a lock where
    /// `is_waiting`.
    async fn is_connected(&self, is_waiting: bool) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "pg_stat_activity"
                   WHERE "datname" = current_database() AND "application_name" = $1
                       AND (NOT $2 OR "wait_event_type" = 'Lock')
               )"#,
        )
        .bind(STOPPED_SERVER)
        .bind(is_waiting)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Creates a record on a server that stops at `step`: where it first reads or writes the table
    /// of that name or, for `table: name`, where it writes that row or, for `table = name`, where
    /// it writes another row that names that one. See [`BEHIND_THE_CREATE`] too.
    async fn create_and_stop(&self, acme: &Acme, create: Create, step: &str) -> TestResult {
        self.stop_over(acme, create.table(), create.in_project(acme), step)
            .await
    }

    pub(super) async fn stop_over(
        &self,
        acme: &Acme,
        table: &str,
        create_by: CreateBy,
        step: &str,
    ) -> TestResult {
        let (step, is_behind) = match step.strip_suffix(BEHIND_THE_CREATE) {
            Some(table) => (table, true),
            None => (step, false),
        };
        let mut holder = self.pool.begin().await?;
        let row = |(table, name): (&str, &str), lock: &str| {
            let id = acme.id_of(name);
            format!(r#"SELECT 1 FROM "{table}" WHERE "_id" = '{id}' FOR {lock}"#)
        };
        let hold = match (step.split_once(": "), step.split_once(" = ")) {
            (Some(written), _) => row(written, "NO KEY UPDATE"),
            (None, Some(named)) => row(named, "UPDATE"),
            (None, None) => format!(r#"LOCK TABLE "{step}" IN ACCESS EXCLUSIVE MODE"#),
        };
        sqlx::query(AssertSqlSafe(hold))
            .execute(&mut *holder)
            .await?;

        let table = find_table(table).ok_or("no table")?;
        let options = self.pool.connect_options().as_ref().clone();
        let options = options.application_name(STOPPED_SERVER);
        let (stop, stopped) = oneshot::channel::<()>();
        let (make, is_made) = oneshot::channel::<()>();
        let server = std::thread::Builder::new()
            .stack_size(DEEP_HOOKS_STACK_BYTES)
            .spawn(move || -> TestResult {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let ran: TestResult = runtime.block_on(async {
                    let pool = PgPoolOptions::new()
                        .max_connections(4)
                        .connect_with(options)
                        .await?;
                    let service = service_on(&pool)?;
                    let creating = async {
                        let created = service.create_with(table, create_by).await;
                        let _ = make.send(());
                        on_their_way::finish().await;
                        created
                    };
                    tokio::select! {
                        created = creating => {
                            created?;
                            Err("the create came to its end before it got there".into())
                        }
                        _ = stopped => Ok(()),
                    }
                });
                // Nothing the server had begun goes on.
                runtime.shutdown_background();
                ran
            })?;
        if is_behind {
            let _ = is_made.await;
            while !server.is_finished() && on_their_way::left() > 1 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        while !server.is_finished() && !self.is_connected(true).await? {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = stop.send(());
        let ran = server.join().map_err(|_| "the server's thread panicked")?;
        // Nor does what it had asked PostgreSQL for.
        while self.is_connected(false).await? {
            sqlx::query(
                r#"SELECT pg_terminate_backend("pid") FROM "pg_stat_activity"
                   WHERE "datname" = current_database() AND "application_name" = $1"#,
            )
            .bind(STOPPED_SERVER)
            .execute(&self.pool)
            .await?;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        holder.rollback().await?;
        ran
    }

    /// Has every statement of the failing server that names a column of `table` fail, until
    /// [`Server::show`].
    pub(super) async fn hide(&self, table: &str) -> TestResult {
        let sql = format!(r#"CREATE TABLE away."{table}" ()"#);
        sqlx::query(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(())
    }

    pub(super) async fn show(&self, table: &str) -> TestResult {
        let sql = format!(r#"DROP TABLE away."{table}""#);
        sqlx::query(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(())
    }

    /// Creates a record on the failing server, for which each statement that needs the table `step`
    /// fails, and whose follow-up jobs run within a few seconds.
    async fn create_and_fail(&self, acme: &Acme, create: Create, step: &str) -> TestResult {
        let table = find_table(create.table()).ok_or("no table")?;
        self.hide(step).await?;
        let created = self
            .failing
            .create_with(table, create.in_project(acme))
            .await;
        on_their_way::finish().await;
        self.show(step).await?;
        created?;
        let are_due: Option<bool> = sqlx::query_scalar(
            r#"SELECT bool_and("available_at" < NOW() + INTERVAL '10 seconds') FROM "ou_jobs"
               WHERE "status" = 'queued' AND "payload"->>'jobName' = 'RecordCreatedFollowUp'"#,
        )
        .fetch_one(&self.pool)
        .await?;
        if are_due == Some(true) {
            Ok(())
        } else {
            Err(format!("its follow-up job is due within a few seconds: {are_due:?}").into())
        }
    }

    /// What a project holds after a create that came to its end.
    pub(super) async fn after_a_whole(
        &self,
        create: Create,
        is_private: bool,
    ) -> TestResult<Vec<String>> {
        let whole = create.project(&self.pool, is_private).await?;
        let table = find_table(create.table()).ok_or("no table")?;
        self.service
            .create_with(table, create.in_project(&whole))
            .await?;
        self.follow_up().await?;
        self.contents(&whole).await
    }

    async fn stop_at(
        &self,
        create: Create,
        is_private: bool,
        steps: &[&str],
    ) -> TestResult<Vec<String>> {
        self.with(Trouble::Stop, create, is_private, steps).await
    }

    /// Creates a record with `trouble` at each of `steps`, and says where the project does not hold
    /// then what it holds after a create that came to its end.
    pub(super) async fn with(
        &self,
        trouble: Trouble,
        create: Create,
        is_private: bool,
        steps: &[&str],
    ) -> TestResult<Vec<String>> {
        let expected = self.after_a_whole(create, is_private).await?;
        let mut wrong = Vec::new();
        for step in steps {
            let acme = create.project(&self.pool, is_private).await?;
            let had = match trouble {
                Trouble::Stop => self.create_and_stop(&acme, create, step).await,
                Trouble::Failure => self.create_and_fail(&acme, create, step).await,
            };
            if let Err(error) = had {
                wrong.push(format!("{create:?}, {trouble:?} at {step}: {error}"));
                continue;
            }
            let jobs = self.waiting_jobs().await?;
            for (jobs, when) in [(&[][..], "taken over"), (&jobs[..], "taken over twice")] {
                self.queue_again(jobs).await?;
                if let Err(error) = self.follow_up().await {
                    let what = format!("{create:?}, {trouble:?} at {step}, {when}");
                    wrong.push(format!("{what}: {error}"));
                    sqlx::query(r#"DELETE FROM "ou_jobs""#)
                        .execute(&self.pool)
                        .await?;
                    break;
                }
                let differences = differences(&expected, &self.contents(&acme).await?);
                if !differences.is_empty() {
                    let what = format!("{create:?}, {trouble:?} at {step}, {when}");
                    wrong.push(format!("{what}:\n{differences}"));
                    break;
                }
            }
        }
        Ok(wrong)
    }
}

/// What a Node.js release left of a create it was stopped at, with no job of ours: the row, and
/// what its first steps wrote.
async fn left_by_node(server: &Server, create: Create, step: &str) -> TestResult<Acme> {
    let acme = Acme::seed(&server.pool, false).await?;
    let create_by = create.told_by_its_row(&acme);
    server
        .stop_over(&acme, create.table(), create_by, step)
        .await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&server.pool)
        .await?;
    let sql = format!(
        r#"UPDATE "{}" SET "createdAt" = NOW() - INTERVAL '5 minutes'
           WHERE "projectId" = $1 AND "title" = $2"#,
        create.table()
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(acme.project)
        .bind(TITLE)
        .execute(&server.pool)
        .await?;
    Ok(acme)
}

/// Makes the database one that a Node.js release used until now.
async fn node_used_until_now(pool: &PgPool) -> TestResult {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "createdAt" = NOW() - INTERVAL '1 year'"#)
        .execute(pool)
        .await?;
    sqlx::query(r#"INSERT INTO "ou_schema_migrations" ("name", "timestamp") VALUES ('First1', 1)"#)
        .execute(pool)
        .await?;
    Ok(())
}

/// Starts another server, which has no Valkey, until it has queued `jobs` follow-up jobs.
async fn start_another(server: &Server, jobs: usize) -> TestResult {
    let deps = ExecutorDeps::new(
        server.pool.clone(),
        Arc::clone(&server.service),
        Arc::new(LocalCacheBackend::new(1_000)),
    );
    let queue = Arc::new(PgQueueBackend::new(server.pool.clone()));
    let queued = async {
        while !matches!(server.waiting_jobs().await, Ok(waiting) if waiting.len() >= jobs) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    finish_node_work(deps, queue, None, queued).await;
    assert_eq!(server.waiting_jobs().await?.len(), jobs);
    Ok(())
}

/// A row as the same step writes it in another project.
fn told(value: &Value, names: &HashMap<Uuid, &str>) -> Value {
    match value {
        Value::String(text) if DateTime::parse_from_rfc3339(text).is_ok() => json!("a time"),
        Value::String(text) => json!(told_text(text, names)),
        Value::Array(items) => items.iter().map(|item| told(item, names)).collect(),
        Value::Object(entries) => entries
            .iter()
            // How often a row was written, and a random address, say nothing about a step.
            .filter(|(column, _)| !["version", "slug"].contains(&column.as_str()))
            .map(|(column, value)| (column.clone(), told(value, names)))
            .collect::<Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}

fn told_text(text: &str, names: &HashMap<Uuid, &str>) -> String {
    let mut told = String::new();
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        match rest.get(..36).and_then(|id| Uuid::parse_str(id).ok()) {
            Some(id) => {
                told.push_str(names.get(&id).copied().unwrap_or("an id"));
                rest = &rest[36..];
            }
            None => {
                told.push(next);
                rest = &rest[next.len_utf8()..];
            }
        }
    }
    told
}

/// The lines only one of two sorted lists has, or has more often.
pub(super) fn differences(expected: &[String], got: &[String]) -> String {
    let mut left_over = got.to_vec();
    let mut lines = Vec::new();
    for line in expected {
        match left_over.iter().position(|other| other == line) {
            Some(at) => {
                left_over.remove(at);
            }
            None => lines.push(format!("  missing: {line}")),
        }
    }
    lines.extend(left_over.iter().map(|line| format!("  extra: {line}")));
    lines.join("\n")
}

pub(super) fn assert_none(wrong: &[String]) {
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn no_record_is_there_without_the_job_that_finishes_it() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let acme = Acme::seed(&server.pool, false).await?;
        for create in [
            Create::IncidentByAPerson,
            Create::AlertByAMonitor,
            Create::IncidentEpisode,
            Create::AlertEpisode,
            Create::MaintenanceEvent,
        ] {
            server.create_and_stop(&acme, create, "ou_jobs").await?;
            let records: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT COUNT(*) FROM "{}" WHERE "projectId" = $1 AND "title" = $2"#,
                create.table()
            )))
            .bind(acme.project)
            .bind(TITLE)
            .fetch_one(&server.pool)
            .await?;
            assert_eq!(records, 0, "{create:?}");
        }
        Ok(())
    })
}

/// The rules are asked before the record is written: nobody they keep it from reads it before.
#[test]
fn a_record_its_projects_rules_make_private_is_private_as_soon_as_it_is_there() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        for create in [
            Create::IncidentByAPerson,
            Create::AlertByAMonitor,
            Create::IncidentEpisode,
            Create::AlertEpisode,
        ] {
            let table = create.table();
            for is_private in [true, false] {
                let acme = Acme::seed(&server.pool, is_private).await?;
                let first = if is_private { "Feed" } else { "StateTimeline" };
                let first = format!("{table}{first}");
                server.create_and_stop(&acme, create, &first).await?;
                let is_read_private = server.is_private(&acme, table).await?;
                assert_eq!(is_read_private, is_private, "{create:?}");
            }
        }
        Ok(())
    })
}

/// Two tests share the steps of a declared incident, and two those of an alert: a test is stopped
/// after five minutes, and on a busy machine all of an alert's took longer (#22185).
#[test]
fn an_incident_a_person_declared_is_finished_wherever_its_server_stopped_until_it_has_owners(
) -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let create = Create::IncidentByAPerson;
        // Its feed says first which rule made it private.
        let private = ["IncidentFeed", "IncidentStateTimeline"];
        let mut wrong = server.stop_at(create, true, &private).await?;
        let steps = [
            "IncidentStateTimeline",
            "IncidentAlert",
            // The alert's feed says that it was linked.
            "AlertFeed",
            "AlertStateTimeline behind the create",
            "IncidentOwnerTeam",
            "IncidentLabelRule",
            "IncidentOwnerRule",
            // The rule has added its teams by then, and not its people.
            "User = Omar",
        ];
        wrong.extend(server.stop_at(create, false, &steps).await?);
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn an_incident_a_person_declared_is_finished_wherever_its_server_stopped_once_it_has_owners(
) -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "MonitorStatusTimeline",
            "IncidentSlaRule",
            "IncidentReminderRule",
            "IncidentOnCallRule",
            "IncidentGroupingRule",
            "IncidentEpisodeLabelRule",
            "RunbookRule",
            "AIRun",
            "AutoRemediationDecision",
        ];
        let wrong = server
            .stop_at(Create::IncidentByAPerson, false, &steps)
            .await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn an_incident_a_monitor_opened_is_finished_wherever_its_server_stopped() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "IncidentStateTimeline",
            "IncidentMember",
            "IncidentOwnerTeam",
            "IncidentOwnerRule",
            "IncidentFeed",
            "OnCallDutyPolicyExecutionLog",
            "IncidentEpisodeStateTimeline",
        ];
        let wrong = server
            .stop_at(Create::IncidentByAMonitor, false, &steps)
            .await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn an_alert_is_finished_wherever_its_server_stopped_until_it_is_grouped() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let create = Create::AlertByAMonitor;
        let private = ["AlertFeed", "AlertStateTimeline"];
        let mut wrong = server.stop_at(create, true, &private).await?;
        let steps = [
            "AlertStateTimeline",
            "DataAlert",
            "AlertOwnerTeam",
            "AlertLabelRule",
            "AlertOwnerRule",
            // The rule has added its teams by then, and not its people.
            "User = Omar",
            "AlertReminderRule",
            "AlertGroupingRule",
        ];
        wrong.extend(server.stop_at(create, false, &steps).await?);
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn an_alert_is_finished_wherever_its_server_stopped_once_it_is_grouped() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            // The first the server does once the episode is written.
            "AlertEpisodeStateTimeline",
            "AlertEpisodeLabelRule",
            "AlertOnCallRule",
            "AlertIncidentRule",
            // The incident a rule declares from it is a record of its own.
            "IncidentStateTimeline",
            "IncidentOwnerRule",
            "RunbookRule",
            "AIRun",
            "AutoRemediationDecision",
        ];
        let wrong = server
            .stop_at(Create::AlertByAMonitor, false, &steps)
            .await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn an_incident_episode_is_finished_wherever_its_server_stopped() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let create = Create::IncidentEpisode;
        let private = ["IncidentEpisodeFeed", "IncidentEpisodeStateTimeline"];
        let mut wrong = server.stop_at(create, true, &private).await?;
        let steps = [
            "Incident: Login is down",
            "IncidentEpisodeStateTimeline",
            "IncidentEpisodeOwnerTeam",
            "IncidentEpisodeLabelRule",
            "IncidentEpisodeOwnerRule",
            // The rule has added its teams by then, and not its people.
            "User = Omar",
            "IncidentEpisodeFeed",
            "IncidentEpisodeOnCallRule",
            "OnCallDutyPolicyExecutionLog",
        ];
        wrong.extend(server.stop_at(create, false, &steps).await?);
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn an_alert_episode_is_finished_wherever_its_server_stopped() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let create = Create::AlertEpisode;
        let private = ["AlertEpisodeFeed", "AlertEpisodeStateTimeline"];
        let mut wrong = server.stop_at(create, true, &private).await?;
        let steps = [
            "Alert: Payments fail",
            "AlertEpisodeStateTimeline",
            "AlertEpisodeOwnerTeam",
            "AlertEpisodeLabelRule",
            "AlertEpisodeOwnerRule",
            // The rule has added its teams by then, and not its people.
            "User = Omar",
            "AlertEpisodeFeed",
            "AlertEpisodeOnCallRule",
            "OnCallDutyPolicyExecutionLog",
        ];
        wrong.extend(server.stop_at(create, false, &steps).await?);
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_maintenance_event_is_finished_wherever_its_server_stopped() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "ScheduledMaintenanceStateTimeline",
            "ScheduledMaintenanceOwnerTeam",
            "ScheduledMaintenanceLabelRule",
            "ScheduledMaintenanceOwnerRule",
            // The rule has added its teams by then, and not its people.
            "User = Omar",
            "ScheduledMaintenanceReminderRule",
            "ScheduledMaintenanceFeed",
        ];
        let wrong = server
            .stop_at(Create::MaintenanceEvent, false, &steps)
            .await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn what_a_node_release_did_not_finish_is_finished_once() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        node_used_until_now(&server.pool).await?;
        let stopped_at = [
            (Create::IncidentByAPerson, "IncidentStateTimeline"),
            (Create::IncidentByAMonitor, "IncidentOwnerRule"),
            (Create::AlertByAMonitor, "AlertStateTimeline"),
            (Create::IncidentEpisode, "IncidentEpisodeStateTimeline"),
            (Create::AlertEpisode, "AlertEpisodeStateTimeline"),
            (
                Create::MaintenanceEvent,
                "ScheduledMaintenanceStateTimeline",
            ),
        ];
        let mut left = Vec::new();
        for (create, step) in stopped_at {
            let whole = Acme::seed(&server.pool, false).await?;
            let table = find_table(create.table()).ok_or("no table")?;
            server
                .service
                .create_with(table, create.told_by_its_row(&whole))
                .await?;
            server.follow_up().await?;
            let expected = server.contents(&whole).await?;
            let acme = left_by_node(&server, create, step).await?;
            left.push((create, acme, expected));
        }
        let step = "IncidentStateTimeline";
        let mut puts_offline = left_by_node(&server, Create::IncidentByAPerson, step).await?;
        sqlx::query(
            r#"UPDATE "Incident" SET "changeMonitorStatusToId" = $2
               WHERE "projectId" = $1 AND "title" = $3"#,
        )
        .bind(puts_offline.project)
        .bind(puts_offline.id_of("Offline"))
        .bind(TITLE)
        .execute(&server.pool)
        .await?;
        // A Node.js release asked the privacy rules once the record was there.
        let rule = "Checkout is private";
        puts_offline
            .add(&server.pool, "IncidentPrivacyRule", rule, json!({}))
            .await?;
        let step = "AlertOwnerRule";
        let mut of_a_check = left_by_node(&server, Create::AlertByAMonitor, step).await?;
        of_a_check
            .add(&server.pool, "AlertPrivacyRule", rule, json!({}))
            .await?;
        let table = json!({ "assetKey": "orders", "dataStoreId": of_a_check.id_of("Warehouse") });
        let table = (of_a_check.add(&server.pool, "DataAsset", "orders", table)).await?;
        let check = json!({
            "dataAssetId": table,
            "monitorId": of_a_check.id_of("Checkout"),
            "checkType": "Failing Rows",
            "lastRunAt": Utc::now(),
            "lastRunStatus": "Ran",
            "health": "Failing",
            "healthRank": 0,
        });
        let check = (of_a_check.add(&server.pool, "DataCheck", "On time", check)).await?;

        start_another(&server, stopped_at.len() + 2).await?;
        server.follow_up().await?;
        // Its row does not say what the person who declared it may do: OneUptime itself puts the
        // monitor in the status of the incident.
        let status: Uuid = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(puts_offline.id_of("Checkout"))
        .fetch_one(&server.pool)
        .await?;
        assert_eq!(status, puts_offline.id_of("Offline"));
        assert!(server.is_private(&puts_offline, "Incident").await?);
        let is_shown: bool = sqlx::query_scalar(
            r#"SELECT "isVisibleOnStatusPage" FROM "Incident"
               WHERE "projectId" = $1 AND "title" = $2"#,
        )
        .bind(puts_offline.project)
        .bind(TITLE)
        .fetch_one(&server.pool)
        .await?;
        assert!(!is_shown, "also once somebody makes it public");
        // Whoever may read the check may not read of its alert any more.
        assert!(server.is_private(&of_a_check, "Alert").await?);
        let health: String =
            sqlx::query_scalar(r#"SELECT "health" FROM "DataCheck" WHERE "_id" = $1"#)
                .bind(check)
                .fetch_one(&server.pool)
                .await?;
        assert_eq!(health, "Passing");
        // The next start finds what is new, and nothing of what the first one finished.
        left_by_node(&server, Create::AlertByAMonitor, "AlertStateTimeline").await?;
        start_another(&server, 1).await?;
        server.follow_up().await?;

        let mut wrong = Vec::new();
        for (create, acme, expected) in &left {
            let differences = differences(expected, &server.contents(acme).await?);
            if !differences.is_empty() {
                wrong.push(format!("{create:?}:\n{differences}"));
            }
        }
        assert_none(&wrong);
        Ok(())
    })
}
