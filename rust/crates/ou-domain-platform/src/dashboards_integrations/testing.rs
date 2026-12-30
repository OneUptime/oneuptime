//! A project for the live tests of whose the open work is: the bell's counts and Home's rows.

use ou_db_pg::whose_record::Responder;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::responders::Responders;
use ou_domain_incidents::state::DomainError;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Whoever is asked about answers for one team, or for nothing the server can tell.
pub(super) struct InTeam(pub(super) Option<Uuid>);

#[async_trait::async_trait]
impl Responders for InTeam {
    async fn responder(&self, person: Uuid, projects: &[Uuid]) -> Result<Responder, DomainError> {
        let team = self
            .0
            .filter(|_| !projects.is_empty())
            .ok_or_else(|| DomainError::Internal("no connection".to_string()))?;
        Ok(Responder {
            user_id: person,
            team_ids: vec![team],
            on_duty_policy_ids: Vec::new(),
        })
    }
}

/// A project, the reader in one of its teams and somebody in another.
pub(super) struct TestProject {
    pub(super) id: Uuid,
    pub(super) person: Uuid,
    /// The reader's own team, "Checkout".
    pub(super) team: Uuid,
    /// "Search", which the reader is not in.
    pub(super) another_team: Uuid,
    severity: Uuid,
    pub(super) created: Uuid,
    pub(super) acknowledged: Uuid,
    pool: PgPool,
}

impl TestProject {
    pub(super) async fn new(pool: &PgPool) -> TestResult<Self> {
        let slug = || ("slug", Uuid::new_v4().to_string());
        let named = |name: &str| ("name", name.to_string());
        let id = insert(pool, "Project", &[named("Acme"), slug()]).await?;
        let of_project = ("projectId", id.to_string());
        let email = ("email", "ana@example.test".to_string());
        let color = ("color", "#ef4444".to_string());
        let order = |place: u8| ("order", place.to_string());
        let team = |name| [of_project.clone(), named(name), slug()];
        let state = |name, place, flag| {
            [
                of_project.clone(),
                named(name),
                color.clone(),
                order(place),
                (flag, true.to_string()),
            ]
        };
        let severity = [
            of_project.clone(),
            named("High"),
            slug(),
            color.clone(),
            order(1),
        ];
        let project = Self {
            id,
            person: insert(pool, "User", &[email, slug()]).await?,
            team: insert(pool, "Team", &team("Checkout")).await?,
            another_team: insert(pool, "Team", &team("Search")).await?,
            severity: insert(pool, "AlertSeverity", &severity).await?,
            created: insert(pool, "AlertState", &state("Created", 1, "isCreatedState")).await?,
            acknowledged: insert(
                pool,
                "AlertState",
                &state("Acknowledged", 2, "isAcknowledgedState"),
            )
            .await?,
            pool: pool.clone(),
        };
        let mut incident_state = state("Created", 1, "isCreatedState").to_vec();
        incident_state.push(slug());
        insert(pool, "IncidentState", &incident_state).await?;
        Ok(project)
    }

    /// An alert in `state`, or a grouping of alerts, that `team` owns if anybody does.
    pub(super) async fn alert(
        &self,
        table: &str,
        state: Uuid,
        team: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let mut values = vec![
            ("title", "Checkout is slow".to_string()),
            ("currentAlertStateId", state.to_string()),
        ];
        if table == "Alert" {
            values.push(("alertSeverityId", self.severity.to_string()));
        }
        let alert = self.add(table, &values).await?;
        if let Some(team) = team {
            let key = if table == "Alert" {
                "alertId"
            } else {
                "alertEpisodeId"
            };
            let owned = [(key, alert.to_string()), ("teamId", team.to_string())];
            self.add(&format!("{table}OwnerTeam"), &owned).await?;
        }
        Ok(alert)
    }

    /// A record of this project.
    pub(super) async fn add(&self, table: &str, values: &[(&str, String)]) -> TestResult<Uuid> {
        let of_project = ("projectId", self.id.to_string());
        insert(&self.pool, table, &[&[of_project], values].concat()).await
    }

    pub(super) fn service(&self) -> PgService {
        PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        )
    }

    /// The reader, across their projects, holding `permission` in this one.
    pub(super) fn reader(&self, permission: &str) -> InteractionProps {
        InteractionProps {
            user_type: UserType::User,
            user_id: Some(self.person.to_string()),
            is_multi_tenant_request: true,
            user_global_access_permission: Some(UserGlobalAccessPermission {
                project_ids: vec![self.id.to_string()],
                global_permissions: Vec::new(),
            }),
            user_tenant_access_permission: HashMap::from([(
                self.id.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow(permission)],
                    is_sso_sign_in_awaited: false,
                },
            )]),
            ..InteractionProps::default()
        }
    }

    /// The reader in this project alone, as a page of it asks.
    pub(super) fn reader_here(&self, permission: &str) -> InteractionProps {
        InteractionProps {
            tenant_id: Some(self.id.to_string()),
            is_multi_tenant_request: false,
            ..self.reader(permission)
        }
    }
}

async fn insert(pool: &PgPool, table: &str, values: &[(&str, String)]) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let columns: Vec<String> = values
        .iter()
        .map(|(name, _)| format!("\"{name}\""))
        .collect();
    let given: Vec<String> = values
        .iter()
        .map(|(_, value)| format!("'{value}'"))
        .collect();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", {}) VALUES ($1, 1, {})"#,
        columns.join(", "),
        given.join(", "),
    )))
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}
