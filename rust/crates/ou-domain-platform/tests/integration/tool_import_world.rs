//! A project that somebody brings another tool over to, for the tests of an
//! import: the preview and the report as the person gets them, and what the
//! worker makes in between, with the server's own hooks.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Utc;
use ou_base_api::SubscriptionPlan;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_platform::data_observability::watched_tables::PaysAsItGoes;
use ou_domain_platform::tool_import::http::{CatalogTransport, RealPacer};
use ou_domain_platform::tool_import::runs::{self, ExecuteDeps, ExecuteOutcome, RunSettings};
use ou_domain_platform::tool_import::types::{
    item_key, ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedRotation,
    ImportedSchedule, NoteCode, ToolImportNote, ToolImportPlan, ToolImportReport,
    ToolImportReportItem, ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The people of the project: the first one imports, all of them are found by their address.
pub(crate) const PEOPLE: [&str; 4] = ["Ann", "Bob", "Cat", "Dan"];

pub(crate) struct ImportWorld {
    _database: TestPgDatabase,
    pub(crate) pool: PgPool,
    pub(crate) deps: ExecuteDeps,
    pub(crate) project_id: Uuid,
    pub(crate) user_id: Uuid,
}

impl ImportWorld {
    /// A project with [`PEOPLE`] in it and nothing else; none without a database.
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_incident_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
        )?;
        let settings = RunSettings {
            encryption_secret: "tool-import-world-secret".to_string(),
            ..RunSettings::default()
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: settings.encryption_secret.clone(),
                ..PgServiceConfig::default()
            },
        );
        let (project_id, team_id) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', 'acme')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Owners', 'owners')"#,
        )
        .bind(team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId",
                   "permission", "isBlockPermission", "scope")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, 'All')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;
        let mut user_id = None;
        for name in PEOPLE {
            let id = Uuid::new_v4();
            user_id = user_id.or(Some(id));
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(id)
            .bind(name)
            .bind(address_of(name))
            .bind(name.to_lowercase())
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                       "hasAcceptedInvitation")
                   VALUES ($1, 1, $2, $3, $4, TRUE)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(team_id)
            .bind(id)
            .execute(&pool)
            .await?;
        }
        Ok(Some(Self {
            _database: database,
            deps: ExecuteDeps {
                pool: pool.clone(),
                service: Arc::new(service),
                settings,
                transport: Arc::new(CatalogTransport::new(Vec::new())),
                guards_given_addresses: true,
                pacer: Arc::new(RealPacer),
            },
            pool,
            project_id,
            user_id: user_id.ok_or("somebody who imports")?,
        }))
    }

    /// Keeps what was read of the other tool, as a read does: the run that
    /// waits for the person, and its preview.
    pub(crate) async fn read(
        &self,
        snapshot: &ToolImportSnapshot,
    ) -> TestResult<(String, ToolImportPlan)> {
        let run_id = runs::keep_upload(
            &self.pool,
            &self.project_id.to_string(),
            &self.user_id.to_string(),
            snapshot.source,
            snapshot,
            Utc::now(),
        )
        .await?;
        let plan = serde_json::from_value(self.view(&run_id).await?["plan"].take())?;
        Ok((run_id, plan))
    }

    /// The run as its page shows it.
    async fn view(&self, run_id: &str) -> TestResult<Value> {
        let (project_id, user_id) = (self.project_id.to_string(), self.user_id.to_string());
        let props = runs::member_props(&self.pool, &self.deps.settings, &project_id, &user_id)
            .await?
            .ok_or("the importer is a member")?;
        Ok(runs::get_run(
            &self.pool,
            &RbacEngine::new().with_billing_enabled(self.deps.settings.billing_enabled),
            &self.deps.settings,
            &props,
            &project_id,
            &user_id,
            true,
            run_id,
            Utc::now(),
        )
        .await?)
    }

    /// Starts the import of `ticked` (keys such as `OnCallPolicy:p1`).
    pub(crate) async fn start(&self, run_id: &str, ticked: &[String]) -> TestResult {
        runs::start_import(
            &self.pool,
            &self.project_id.to_string(),
            &self.user_id.to_string(),
            run_id,
            &json!({ "selectedKeys": ticked, "subscribersConsent": true }),
            Utc::now(),
        )
        .await?;
        Ok(())
    }

    /// What the worker does with a started import; the report.
    pub(crate) async fn work(&self, run_id: &str) -> TestResult<ToolImportReport> {
        let outcome = runs::execute_run(&self.deps, run_id).await?;
        if outcome != ExecuteOutcome::Imported {
            return Err(format!("the import ended as {outcome:?}").into());
        }
        Ok(serde_json::from_value(
            self.view(run_id).await?["report"].take(),
        )?)
    }

    /// Brings over all that the preview has ticked: the preview and the report.
    pub(crate) async fn import(
        &self,
        snapshot: &ToolImportSnapshot,
    ) -> TestResult<(ToolImportPlan, ToolImportReport)> {
        let (run_id, plan) = self.read(snapshot).await?;
        let ticked: Vec<String> = plan
            .items
            .iter()
            .filter(|item| item.is_selected_by_default)
            .map(|item| item.key.clone())
            .collect();
        self.start(&run_id, &ticked).await?;
        Ok((plan, self.work(&run_id).await?))
    }

    /// The keys of what the preview of `snapshot` has to bring over.
    pub(crate) async fn offered_items(
        &self,
        snapshot: &ToolImportSnapshot,
    ) -> TestResult<Vec<String>> {
        let (_, plan) = self.read(snapshot).await?;
        let offered = plan.items.into_iter().filter(|item| item.is_selectable);
        Ok(offered.map(|item| item.key).collect())
    }

    /// Has the server bill its projects from now on: this one is on the Free plan, and `pays`
    /// says whether it has a way to pay.
    pub(crate) async fn bills(&mut self, pays: Arc<dyn PaysAsItGoes>) -> TestResult {
        let settings = &mut self.deps.settings;
        settings.billing_enabled = true;
        settings.free_plan_active_monitor_limit = 10;
        settings.subscription_plans = vec![SubscriptionPlan {
            name: "Free".to_string(),
            monthly_plan_id: "free-monthly".to_string(),
            yearly_plan_id: "free-yearly".to_string(),
        }];
        settings.pays_as_it_goes = Some(pays);
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderPlanId" = 'free-monthly' WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Gives the project the statuses and severities that its monitors need.
    pub(crate) async fn can_have_monitors(&self) -> TestResult {
        for statement in [
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
                    "color", "isOperationalState", "isOfflineState", "priority")
                VALUES (gen_random_uuid(), 1, $1, 'Operational', 'operational', '#00ff00', TRUE, FALSE, 1),
                       (gen_random_uuid(), 1, $1, 'Offline', 'offline', '#ff0000', FALSE, TRUE, 2)"##,
            r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                    "color", "order")
                VALUES (gen_random_uuid(), 1, $1, 'Critical', 'critical', '#ff0000', 1)"##,
            r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug",
                    "color", "order")
                VALUES (gen_random_uuid(), 1, $1, 'High', 'high', '#ff0000', 1)"##,
        ] {
            sqlx::query(statement)
                .bind(self.project_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// The on-call schedules by name, each with its layers in their order, such as `Day: Ann, Bob`.
    pub(crate) async fn schedules(&self) -> TestResult<Vec<(String, Vec<String>)>> {
        let schedules = sqlx::query_as(
            r#"SELECT s."name"::text,
                      ARRAY(SELECT l."name" || ': ' || COALESCE(
                                     (SELECT string_agg(u."name", ', ' ORDER BY p."order")
                                        FROM "OnCallDutyPolicyScheduleLayerUser" p
                                        JOIN "User" u ON u."_id" = p."userId"
                                       WHERE p."onCallDutyPolicyScheduleLayerId" = l."_id"
                                         AND p."deletedAt" IS NULL), 'nobody')
                              FROM "OnCallDutyPolicyScheduleLayer" l
                             WHERE l."onCallDutyPolicyScheduleId" = s."_id"
                               AND l."deletedAt" IS NULL ORDER BY l."order")
                 FROM "OnCallDutyPolicySchedule" s
                WHERE s."projectId" = $1 AND s."deletedAt" IS NULL ORDER BY s."name""#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(schedules)
    }

    /// Has the database refuse each new row of `table` that `condition` is true of, until
    /// [`Self::refuse_nothing`].
    pub(crate) async fn refuse(&self, table: &str, condition: &str) -> TestResult {
        sqlx::raw_sql(
            r#"CREATE OR REPLACE FUNCTION import_world_refuses() RETURNS trigger
               LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'not now'; END $$"#,
        )
        .execute(&self.pool)
        .await?;
        let trigger = format!(
            r#"CREATE TRIGGER import_world_refusal BEFORE INSERT ON "{table}"
               FOR EACH ROW WHEN ({condition}) EXECUTE FUNCTION import_world_refuses()"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(trigger))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn refuse_nothing(&self) -> TestResult {
        sqlx::raw_sql("DROP FUNCTION import_world_refuses() CASCADE")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The escalation rules of the policy `name`, in their order.
    pub(crate) async fn rules(&self, name: &str) -> TestResult<Vec<Rule>> {
        let rows: Vec<(Option<i32>, Vec<String>, Vec<String>)> = sqlx::query_as(
            r#"SELECT r."escalateAfterInMinutes",
                      ARRAY(SELECT u."name"::text FROM "OnCallDutyPolicyEscalationRuleUser" l
                              JOIN "User" u ON u."_id" = l."userId"
                             WHERE l."onCallDutyPolicyEscalationRuleId" = r."_id"
                               AND l."deletedAt" IS NULL ORDER BY u."name"),
                      ARRAY(SELECT s."name"::text FROM "OnCallDutyPolicyEscalationRuleSchedule" l
                              JOIN "OnCallDutyPolicySchedule" s
                                ON s."_id" = l."onCallDutyPolicyScheduleId"
                             WHERE l."onCallDutyPolicyEscalationRuleId" = r."_id"
                               AND l."deletedAt" IS NULL ORDER BY s."name")
                 FROM "OnCallDutyPolicyEscalationRule" r
                 JOIN "OnCallDutyPolicy" p ON p."_id" = r."onCallDutyPolicyId"
                WHERE p."projectId" = $1 AND p."name" = $2 AND r."deletedAt" IS NULL
                ORDER BY r."order""#,
        )
        .bind(self.project_id)
        .bind(name)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(minutes, people, schedules)| Rule {
                minutes: minutes.unwrap_or_default(),
                people,
                schedules,
            })
            .collect())
    }
}

/// An escalation rule: how long it waits, and whom it pages, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    pub(crate) minutes: i32,
    pub(crate) people: Vec<String>,
    pub(crate) schedules: Vec<String>,
}

/// A rule as a test expects it.
pub(crate) fn rule(minutes: i32, people: &[&str], schedules: &[&str]) -> Rule {
    Rule {
        minutes,
        people: strings(people),
        schedules: strings(schedules),
    }
}

pub(crate) fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn address_of(name: &str) -> String {
    format!("{}@example.com", name.to_lowercase())
}

/// What was read of incident.io so far: [`PEOPLE`], each with the name as id.
pub(crate) fn people_only() -> ToolImportSnapshot {
    let mut snapshot =
        ToolImportSnapshot::empty(ToolImportSource::IncidentIo, Utc::now().to_rfc3339());
    snapshot.people = PEOPLE
        .iter()
        .map(|name| ImportedPerson {
            source_id: (*name).to_string(),
            name: (*name).to_string(),
            email: Some(address_of(name)),
            is_active: true,
            notes: Vec::new(),
        })
        .collect();
    snapshot
}

/// A rotation of `people`, a week each, on call round the clock.
pub(crate) fn rotation(name: &str, people: &[&str]) -> ImportedRotation {
    ImportedRotation {
        key: format!("r-{}", name.to_lowercase()),
        name: name.to_string(),
        starts_at: "2026-01-05T09:00:00.000Z".to_string(),
        first_hand_off_at: None,
        interval_type: "Week".to_string(),
        interval_count: 1,
        restriction: None,
        participant_source_ids: strings(people),
        precedence: None,
        notes: Vec::new(),
    }
}

/// A schedule whose id is `s-<name>`.
pub(crate) fn schedule(name: &str, rotations: Vec<ImportedRotation>) -> ImportedSchedule {
    ImportedSchedule {
        source_id: format!("s-{}", name.to_lowercase()),
        name: name.to_string(),
        description: None,
        timezone: "UTC".to_string(),
        is_enabled: true,
        owner_team_source_ids: Vec::new(),
        rotations,
        notes: Vec::new(),
    }
}

/// A policy whose id is `p-<name>`.
pub(crate) fn policy(name: &str, levels: Vec<ImportedPolicyLevel>) -> ImportedPolicy {
    ImportedPolicy {
        source_id: format!("p-{}", name.to_lowercase()),
        name: name.to_string(),
        description: None,
        owner_team_source_ids: Vec::new(),
        levels,
        repeat_times: 0,
        is_unreadable: None,
        notes: Vec::new(),
    }
}

/// A level that pages `people` and `schedules` (by id) and waits `minutes`.
pub(crate) fn level(minutes: f64, people: &[&str], schedules: &[&str]) -> ImportedPolicyLevel {
    ImportedPolicyLevel {
        escalate_after_minutes: minutes,
        person_source_ids: strings(people),
        team_source_ids: Vec::new(),
        schedule_source_ids: strings(schedules),
        rotation_keys_by_schedule: BTreeMap::new(),
    }
}

/// What the report says of one item.
pub(crate) fn reported_item<'r>(
    report: &'r ToolImportReport,
    kind: Kind,
    source_id: &str,
) -> Result<&'r ToolImportReportItem, String> {
    let wanted = key(kind, source_id);
    (report.items.iter())
        .find(|item| item.key == wanted)
        .ok_or(format!("the report says nothing of {wanted}"))
}

pub(crate) fn has_note_code(notes: &[ToolImportNote], code: NoteCode) -> bool {
    notes.iter().any(|note| note.code == code)
}

/// The key of an item in a preview and a report.
pub(crate) fn key(kind: Kind, source_id: &str) -> String {
    item_key(kind, source_id)
}
