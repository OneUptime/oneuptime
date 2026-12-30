//! A server whose work is split over several processes - the Helm chart's and Docker Compose's
//! web, worker, critical worker, ingest and telemetry writer containers - holds in each of them
//! what the one process that does everything holds (#16891): what the models' hooks reach out
//! with, what OneUptime AI's tools read and write with, the inventories' settings, and the rule
//! for the installation's own name in what it sends.
//!
//! Each test composes one role. What a process installs once stays for its life, so a test sees
//! only what its own role put in place: nextest runs every test in a process of its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_app::database::AppDatabase;
use ou_app::enterprise::{EnterpriseContext, EnterpriseModule};
use ou_app::features::{Composition, Started};
use ou_app::licensing::EnterpriseLicensing;
use ou_app::{edition, AppFiles, Datastores};
use ou_db_pg::{find_table, InteractionProps};
use ou_frontend_host::spa::ProductBranding;
use ou_notifications::email_store::{EmailStore, PgEmailStore};
use ou_notifications::{installation_brand, InstallationBrand};
use ou_runtime::StartupGate;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

use crate::hooks_and_backends::StaticLic;
use crate::support::{config, image, on_a_stack_of_its_own, Services, TestResult, LIMIT};

/// What every process holds, by the names its start-up log gives them.
const SHARED_PARTS: &[&str] = &[
    "asks_project_ai_from_hooks",
    "tells_schedule_changes",
    "works_out_schedule_rosters",
    "tells_on_call_runs",
    "starts_on_call_runs",
    "answers_keypads",
    "knows_who_is_on_call",
    "takes_back_call_transcripts",
    "invites_private_users",
    "messages_new_subscribers",
    "reads_clouds_live",
    "reads_code_host_commits",
    "reads_repositories",
    "tells_investigations",
    "tells_record_feeds",
    "reads_setup_health",
    "reads_docs",
    "writes_code",
    "presses_data_security_buttons",
    "shares_mcp_reads",
];

/// An Enterprise module whose license lets the installation show its own name while it is on.
#[derive(Debug, Default)]
struct License {
    lets_own_branding: AtomicBool,
}

#[async_trait]
impl EnterpriseModule for License {
    fn name(&self) -> &str {
        "license"
    }

    fn version(&self) -> &str {
        "0.0.1"
    }

    fn may_show_own_branding(&self) -> bool {
        self.lets_own_branding.load(Ordering::SeqCst)
    }

    fn held_product_branding(&self) -> Option<ProductBranding> {
        self.may_show_own_branding().then(|| ProductBranding {
            product_name: Some("Acme Ops".to_owned()),
            logo_url: Some("/api/branding/logo".to_owned()),
            favicon_url: Some("/api/branding/favicon".to_owned()),
            ..ProductBranding::default()
        })
    }

    fn licensing(&self, _: &EnterpriseContext<'_>) -> Option<Arc<dyn EnterpriseLicensing>> {
        Some(Arc::new(StaticLic(None)))
    }
}

/// One process of `role`, on the test's datastores, not mounted yet.
struct RoleProcess {
    services: Services,
    composition: Composition,
    license: Arc<License>,
    _files: TempDir,
}

impl RoleProcess {
    async fn start(role: &str) -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let files = image()?;
        let env = services.env(&[
            ("APP_ROLE", role),
            ("HOST", "oneuptime.example.com"),
            ("ONEUPTIME_SECRET", concat!("role-test-", "cluster-key")),
            ("ENCRYPTION_SECRET", concat!("role-test-", "secret")),
            ("CLOUD_RESOURCE_AUTO_CREATE_BUDGET", "7"),
        ]);
        let license = Arc::new(License::default());
        let module: Arc<dyn EnterpriseModule> = license.clone();
        let edition = edition::decide(&env, Some(module))?;
        let datastores = Datastores::connect(&env, LIMIT).await?;
        let database = AppDatabase::with_enterprise(&env, &datastores, edition.module())?;
        let gate = StartupGate::new("OneUptime", "the routes");
        gate.open();
        Ok(Some(Self {
            services,
            composition: Composition {
                config: config(&env)?,
                env,
                env_names: Vec::new(),
                files: AppFiles {
                    root: files.path().to_path_buf(),
                },
                datastores,
                database,
                edition,
                gate,
                started: Started::default(),
                migrations: None,
            },
            license,
            _files: files,
        }))
    }

    /// Mounts what the role serves, and checks that every shared part is there.
    async fn is_wired_in_full(&self, role: &str) -> TestResult {
        assert_eq!(self.composition.config.role.as_str(), role);
        let database = &self.composition.database;
        // The hooks' relays wait for their parts, so what follows can fail.
        assert!(!unfilled_relays(database).is_empty());

        let (_, mounts) = self.composition.mount().await?;
        let wired = mounts
            .wiring
            .iter()
            .find(|wired| wired.router.starts_with("ou_app::features::shared_wiring"))
            .ok_or("the shared parts are not in the report")?;
        let missing: Vec<&str> = SHARED_PARTS
            .iter()
            .copied()
            .chain(wired.parts.iter().map(|(name, _)| *name))
            .filter(|part| wired.has(part) != Some(true))
            .collect();
        assert_eq!(missing, Vec::<&str>::new(), "{role}");
        // A relay added to the database layer and filled in no role, or in some, is named here.
        assert_eq!(unfilled_relays(database), Vec::<String>::new(), "{role}");

        // The inventories go by the installation's settings, in the process that reads a
        // connected cloud account as in the one that takes telemetry.
        assert_eq!(
            ou_telemetry::inventory::settings::current().cloud_resource_auto_create_budget,
            7,
            "{role}"
        );

        // Any role sends messages: each asks the license before it shows the installation's name.
        let emails = PgEmailStore::new(database.service());
        let of_its_own = InstallationBrand {
            product_name: Some("Acme Ops".to_owned()),
            logo_url: Some("/api/branding/logo".to_owned()),
            icon_url: Some("/api/branding/favicon".to_owned()),
        };
        for (is_allowed, brand) in [
            (false, InstallationBrand::default()),
            (true, of_its_own),
            (false, InstallationBrand::default()),
        ] {
            self.license
                .lets_own_branding
                .store(is_allowed, Ordering::SeqCst);
            assert_eq!(emails.is_own_branding_active(), is_allowed, "{role}");
            assert_eq!(installation_brand(), brand, "{role}");
        }
        Ok(())
    }

    async fn stop(&self) {
        self.composition.gate.begin_shutdown();
        self.composition
            .drain_background_tasks(Duration::from_secs(5))
            .await;
    }
}

/// The relays of `database` nothing was put in, as its debug form names them: some show the
/// place they keep the part in, the others say whether they are filled.
fn unfilled_relays(database: &AppDatabase) -> Vec<String> {
    let shown = format!("{database:?}");
    ["OnceLock(<uninit>)", "filled: false"]
        .into_iter()
        .flat_map(|empty| shown.match_indices(empty))
        .map(|(at, _)| {
            let before: Vec<char> = shown[..at].chars().rev().take(80).collect();
            before.into_iter().rev().collect()
        })
        .collect()
}

fn a_process_of(role: &'static str) -> TestResult {
    on_a_stack_of_its_own(move || async move {
        let Some(process) = RoleProcess::start(role).await? else {
            return Ok(());
        };
        process.is_wired_in_full(role).await?;
        process.stop().await;
        Ok(())
    })
}

#[test]
fn the_process_that_does_everything_holds_every_shared_part() -> TestResult {
    a_process_of("all")
}

#[test]
fn a_web_server_holds_every_shared_part() -> TestResult {
    a_process_of("api")
}

#[test]
fn a_status_page_server_holds_every_shared_part() -> TestResult {
    a_process_of("status-page")
}

#[test]
fn a_critical_worker_holds_every_shared_part() -> TestResult {
    a_process_of("critical-worker")
}

#[test]
fn an_ingest_server_holds_every_shared_part() -> TestResult {
    a_process_of("ingest")
}

#[test]
fn a_telemetry_writer_holds_every_shared_part() -> TestResult {
    a_process_of("telemetry-writer")
}

/// Runs `sql`, which seeds a row of `ids`.
async fn seed(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut row = sqlx::query(sql);
    for id in ids {
        row = row.bind(*id);
    }
    row.execute(pool).await?;
    Ok(())
}

/// What `sql` finds of `id`, once it finds something.
async fn once_found(pool: &PgPool, sql: &'static str, id: Uuid) -> TestResult<Vec<String>> {
    tokio::time::timeout(LIMIT, async {
        loop {
            let found: Vec<String> = sqlx::query_scalar(sql).bind(id).fetch_all(pool).await?;
            if !found.is_empty() {
                return Ok(found);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

/// Creates a row of `table` as OneUptime itself does, through the process's own service.
async fn create(process: &RoleProcess, table: &str, row: Value) -> TestResult {
    let table = find_table(table).ok_or("no such table")?;
    let row: Map<String, Value> = row.as_object().cloned().unwrap_or_default();
    process
        .composition
        .database
        .service()
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

/// A worker holds them too, and what it writes does what the same write over the API does: a
/// workflow it runs adds a subscriber to a status page, who is asked to confirm by email.
#[test]
fn a_worker_holds_every_shared_part_and_its_writes_reach_people() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(worker) = RoleProcess::start("worker").await? else {
            return Ok(());
        };
        worker.is_wired_in_full("worker").await?;
        let pool = worker.services.db.connect().await?;
        let (project, page) = (Uuid::new_v4(), Uuid::new_v4());
        seed(
            &pool,
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', 'acme-' || $1::text)"#,
            &[project],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
                   "isPublicStatusPage", "enableEmailSubscribers")
               VALUES ($1, 1, $2, 'Status', 'status-' || $1::text, true, true)"#,
            &[page, project],
        )
        .await?;
        create(
            &worker,
            "StatusPageSubscriber",
            json!({
                "projectId": project,
                "statusPageId": page,
                "subscriberEmail": "reader@example.com",
            }),
        )
        .await?;

        let asked = once_found(
            &pool,
            r#"SELECT "subject" FROM "EmailLog"
               WHERE "toEmail" = 'reader@example.com' AND "statusPageId" = $1"#,
            page,
        )
        .await?;
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].contains("Confirm"), "{asked:?}");
        worker.stop().await;
        Ok(())
    })
}

/// Somebody a worker puts in a team or in an on-call schedule - for a workflow it runs - is the
/// one OneUptime counts on from then on, as after the same change in the Dashboard: they are
/// asked to approve the public notes waiting for their team, and are on call and told so at once.
#[test]
fn somebody_a_worker_puts_in_a_team_and_a_schedule_is_asked_and_told_at_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(worker) = RoleProcess::start("worker").await? else {
            return Ok(());
        };
        let _served = worker.composition.mount().await?;
        let pool = worker.services.db.connect().await?;
        let [project, ana, owen, team] = [(); 4].map(|()| Uuid::new_v4());
        seed(
            &pool,
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', 'acme-' || $1::text)"#,
            &[project],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
               VALUES ($1, 1, 'ana@acme.example', 'Ana', 'ana-' || $1::text, true),
                      ($2, 1, 'owen@acme.example', 'Owen', 'owen-' || $2::text, true)"#,
            &[ana, owen],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Communications', 'communications-' || $1::text)"#,
            &[team, project],
        )
        .await?;
        // Its people may read public notes: nobody is asked to approve one they may not read.
        seed(
            &pool,
            r#"INSERT INTO "TeamPermission"
                   ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
               VALUES ($1, 1, $2, $3, 'ProjectMember', false)"#,
            &[Uuid::new_v4(), project, team],
        )
        .await?;

        // Owen's public note waits for the Communications team, which has nobody in it yet.
        let [step, state, severity, incident, note] = [(); 5].map(|()| Uuid::new_v4());
        seed(
            &pool,
            r#"INSERT INTO "PublicNoteApprovalStep"
                   ("_id", "version", "projectId", "eventType", "name", "order")
               VALUES ($1, 1, $2, 'Incident', 'Communications', 1)"#,
            &[step, project],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "PublicNoteApprovalStepTeam" ("publicNoteApprovalStepId", "teamId")
               VALUES ($1, $2)"#,
            &[step, team],
        )
        .await?;
        seed(
            &pool,
            r##"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                   "color", "order", "isCreatedState", "isArchived")
               VALUES ($1, 1, $2, 'Investigating', 'investigating-' || $1::text, '#dc2626', 1,
                   true, false)"##,
            &[state, project],
        )
        .await?;
        seed(
            &pool,
            r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order", "isArchived")
               VALUES ($1, 1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, false)"##,
            &[severity, project],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "declaredAt")
               VALUES ($1, 1, $2, 'Checkout is slow', 'incident-' || $1::text, $3, $4, NOW())"#,
            &[incident, project, state, severity],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId",
                   "note", "isPublished", "approvalStatus", "createdByUserId", "postedAt",
                   "approval")
               VALUES ($1, 1, $2, $3, 'We are looking into it.', false, 'WaitingForApproval', $4,
                   NOW(), jsonb_build_object('submittedAt', '2026-04-01T00:00:00.000Z',
                       'submittedByUserId', $4::text, 'approvals', '[]'::jsonb))"#,
            &[note, project, incident, owen],
        )
        .await?;
        create(
            &worker,
            "TeamMember",
            json!({
                "projectId": project,
                "teamId": team,
                "userId": ana,
                "hasAcceptedInvitation": true,
            }),
        )
        .await?;
        let asked = once_found(
            &pool,
            r#"SELECT DISTINCT "userId"::text FROM "PublicNoteApprovalRequest"
               WHERE "noteId" = $1"#,
            note,
        )
        .await?;
        assert_eq!(asked, [ana.to_string()]);

        // Schedule Primary, which policy Payments pages, has a layer with nobody in it.
        let [schedule, layer, policy, rule] = [(); 4].map(|()| Uuid::new_v4());
        seed(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicySchedule"
                   ("_id", "version", "projectId", "name", "slug", "timezone")
               VALUES ($1, 1, $2, 'Primary', 'primary-' || $1::text, 'UTC')"#,
            &[schedule, project],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId",
                   "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
                   "rotation")
               VALUES ($1, 1, $2, $3, 'Layer 1', 1, NOW() - INTERVAL '1 hour',
                   NOW() - INTERVAL '1 hour',
                   '{"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount":
                       {"_type": "PositiveNumber", "value": 1}}}'::jsonb)"#,
            &[layer, project, schedule],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Payments', 'payments-' || $1::text)"#,
            &[policy, project],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
                   "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
               VALUES ($1, 1, $2, $3, 'First line', 1, 10)"#,
            &[rule, project, policy],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version",
                   "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "pageNextInRotation")
               VALUES ($1, 1, $2, $3, $4, $5, false)"#,
            &[Uuid::new_v4(), project, policy, rule, schedule],
        )
        .await?;
        // Ana hears of coming on call by an email of its own.
        for table in [
            r#"DELETE FROM "UserEmail" WHERE "userId" = $1"#,
            r#"DELETE FROM "UserNotificationSetting" WHERE "userId" = $1"#,
            r#"DELETE FROM "UserNotificationEmailRollupSetting" WHERE "userId" = $1"#,
        ] {
            seed(&pool, table, &[ana]).await?;
        }
        seed(
            &pool,
            r#"INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "isVerified",
                   "verificationCode")
               VALUES (1, $1, $2, 'ana@acme.example', true, '000000')"#,
            &[project, ana],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId",
                   "eventType", "alertByEmail")
               VALUES (1, $1, $2, 'When user is on-call roster', true)"#,
            &[project, ana],
        )
        .await?;
        seed(
            &pool,
            r#"INSERT INTO "UserNotificationEmailRollupSetting"
                   ("version", "projectId", "userId", "isEnabled")
               VALUES (1, $1, $2, false)"#,
            &[project, ana],
        )
        .await?;
        create(
            &worker,
            "OnCallDutyPolicyScheduleLayerUser",
            json!({
                "projectId": project,
                "onCallDutyPolicyScheduleId": schedule,
                "onCallDutyPolicyScheduleLayerId": layer,
                "userId": ana,
                "order": 1,
            }),
        )
        .await?;
        let told = once_found(
            &pool,
            r#"SELECT "subject" FROM "EmailLog"
               WHERE "projectId" = $1 AND "toEmail" = 'ana@acme.example'
                 AND "subject" LIKE '%on-call%'"#,
            project,
        )
        .await?;
        assert_eq!(told, ["You are now on-call for Payments"]);
        let on_call = once_found(
            &pool,
            r#"SELECT "currentUserIdOnRoster"::text FROM "OnCallDutyPolicySchedule"
               WHERE "_id" = $1 AND "currentUserIdOnRoster" IS NOT NULL"#,
            schedule,
        )
        .await?;
        assert_eq!(on_call, [ana.to_string()]);
        worker.stop().await;
        Ok(())
    })
}
