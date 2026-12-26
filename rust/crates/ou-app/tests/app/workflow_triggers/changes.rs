//! The workflows that wait for a change of a record (#18843), where the server that makes it may
//! stop before they start: an incident is resolved, a monitor goes down, an incident is deleted,
//! and a public note that waited for approval is published.

use super::*;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::public_note_approvals::{NoteDecision, PublicNoteAsks};
use ou_notifications::public_note_approval::PublicNoteKind;
use ou_workers::ExecutorDeps;

/// What happens to a record.
#[derive(Debug, Clone, Copy)]
enum Change {
    Resolved,
    Down,
    Deleted,
    Published,
}

/// A project, and what its records need.
#[derive(Debug, Clone, Copy)]
struct Place {
    project: Uuid,
    severity: Uuid,
    operational: Uuid,
    offline: Uuid,
    /// Who approves the public notes of its incidents.
    approver: Uuid,
}

impl Place {
    async fn seed(pool: &PgPool) -> TestResult<Self> {
        let project = seed_project(pool).await?;
        let severity = seed_states_and_severity(pool, project).await?;
        let [operational, offline, approver, team, step] = [(); 5].map(|()| Uuid::new_v4());
        execute(
            pool,
            format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
                   VALUES ('{operational}', 1, '{project}', 'Operational', 'operational', '#22c55e', true, false, 1),
                          ('{offline}', 1, '{project}', 'Offline', 'offline', '#ef4444', false, true, 2);
                   UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = true WHERE "_id" = '{project}';
                   INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{approver}', 1, 'ana@example.com', 'Ana', 'ana');
                   INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team}', 1, '{project}', 'Owners', 'owners');
                   INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, '{project}', '{team}', '{approver}', true);
                   INSERT INTO "PublicNoteApprovalStep" ("_id", "version", "projectId", "eventType", "name", "order")
                   VALUES ('{step}', 1, '{project}', 'Incident', 'Communications', 1);
                   INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId")
                   VALUES ('{step}', '{approver}')"##
            ),
        )
        .await?;
        Ok(Self {
            project,
            severity,
            operational,
            offline,
            approver,
        })
    }

    /// An incident as it is declared.
    async fn incident(self, pool: &PgPool) -> TestResult<Uuid> {
        let (incident, project, severity) = (Uuid::new_v4(), self.project, self.severity);
        execute(
            pool,
            format!(
                r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
                   SELECT '{incident}', 1, '{project}', 'Checkout is down', 'incident-{incident}', "_id", '{severity}'
                     FROM "IncidentState" WHERE "projectId" = '{project}' AND "isCreatedState";
                   INSERT INTO "IncidentStateTimeline" ("version", "projectId", "incidentId", "incidentStateId", "startsAt")
                   SELECT 1, '{project}', '{incident}', "currentIncidentStateId", NOW() - INTERVAL '1 hour'
                     FROM "Incident" WHERE "_id" = '{incident}'"#
            ),
        )
        .await?;
        Ok(incident)
    }

    /// A monitor that is up.
    async fn monitor(self, pool: &PgPool) -> TestResult<Uuid> {
        let (monitor, project, operational) = (Uuid::new_v4(), self.project, self.operational);
        execute(
            pool,
            format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
                   VALUES ('{monitor}', 1, '{project}', 'Checkout API', 'monitor-{monitor}', 'Website', '{operational}');
                   INSERT INTO "MonitorStatusTimeline" ("version", "projectId", "monitorId", "monitorStatusId", "startsAt")
                   VALUES (1, '{project}', '{monitor}', '{operational}', NOW() - INTERVAL '1 hour')"#
            ),
        )
        .await?;
        Ok(monitor)
    }

    /// A public note of an incident that waits for approval.
    async fn note(self, pool: &PgPool) -> TestResult<Uuid> {
        let (note, project, incident) = (Uuid::new_v4(), self.project, self.incident(pool).await?);
        execute(
            pool,
            format!(
                r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId", "note", "isPublished", "approvalStatus")
                   VALUES ('{note}', 1, '{project}', '{incident}', 'We are looking into it.', false, 'WaitingForApproval')"#
            ),
        )
        .await?;
        Ok(note)
    }

    /// Who approves its public notes, signed in.
    fn as_approver(&self) -> InteractionProps {
        let project = self.project.to_string();
        let mut props = InteractionProps::for_user(self.approver.to_string(), Some(&project));
        let owner = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        props.user_tenant_access_permission.insert(project, owner);
        props
    }
}

impl Change {
    /// The table it is written to, and the trigger and the columns of the workflow that waits for
    /// it.
    fn waited_for(self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Self::Resolved => (
                "Incident",
                "incident-on-update",
                &["currentIncidentStateId"],
            ),
            Self::Down => ("Monitor", "monitor-on-update", &["currentMonitorStatusId"]),
            Self::Deleted => ("Incident", "incident-on-delete", &[]),
            Self::Published => ("IncidentPublicNote", "incident-public-note-on-create", &[]),
        }
    }

    /// Makes it, to a record of its own, on a server of `comp` whose database layer is `service`.
    async fn make(self, comp: &Composition, service: PgService, place: Place) -> TestResult {
        let (pool, project) = (&comp.datastores.postgres, place.project);
        match self {
            Self::Resolved => {
                let resolved: Uuid = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "isResolvedState""#,
                )
                .bind(project)
                .fetch_one(pool)
                .await?;
                let line = json!({
                    "projectId": project,
                    "incidentId": place.incident(pool).await?,
                    "incidentStateId": resolved,
                });
                create(&service, "IncidentStateTimeline", line).await?;
            }
            Self::Down => {
                let line = json!({
                    "projectId": project,
                    "monitorId": place.monitor(pool).await?,
                    "monitorStatusId": place.offline,
                });
                create(&service, "MonitorStatusTimeline", line).await?;
            }
            Self::Deleted => {
                let incidents = find_table("Incident").ok_or("the incidents")?;
                let incident = place.incident(pool).await?;
                let root = InteractionProps::root();
                service
                    .delete_one_by_id(incidents, incident, false, &root)
                    .await?;
            }
            Self::Published => {
                let note = place.note(pool).await?;
                let cache = comp.datastores.cache_backend();
                let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache);
                let approval = NoteDecision::Approve { comment: "" };
                PublicNoteAsks::from_executor_deps(&deps)
                    .decide(
                        PublicNoteKind::Incident,
                        note,
                        approval,
                        &place.as_approver(),
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

/// Each change starts the workflow that waits for it once: when it ends as usual, when its server
/// stops before or right after the workflow started, and when it could not be started for a
/// moment. The server that is left makes up for it.
#[test]
fn a_change_starts_its_workflow_once_whatever_it_meets() -> TestResult {
    on_a_stack_of_its_own(|| async {
        logged();
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let comp = composition(&services, &[]).await?;
        let pool = comp.datastores.postgres.clone();
        workers::ensure_queue(&pool).await?;
        let place = Place::seed(&pool).await?;
        let jobs = workers::start(&comp).await?;
        for change in [
            Change::Resolved,
            Change::Down,
            Change::Deleted,
            Change::Published,
        ] {
            let (table, trigger, columns) = change.waited_for();
            let workflow = listen(&pool, place.project, trigger, columns).await?;
            for (made_before, trouble) in TROUBLES.into_iter().enumerate() {
                in_trouble(&comp, (table, trouble), async |service| {
                    change.make(&comp, service, place).await
                })
                .await?;
                follow_up(&pool).await?;
                assert_eq!(
                    runs_of(&pool, workflow).await?,
                    i64::try_from(made_before)? + 1,
                    "{change:?}, {trouble:?}"
                );
            }
        }
        comp.gate.begin_shutdown();
        let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
        Ok(())
    })
}
