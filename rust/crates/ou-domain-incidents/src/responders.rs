//! Who a person is to the open work around them: the teams they are in, and the on-call policies
//! they are on duty for now. The bell and the lists it opens weigh every open incident, alert and
//! episode against it (`ou_db_pg::whose_record`, #16262).

use crate::oncall_api::project_on_duty_for_user;
use crate::state::{DomainError, IncidentsDomainState};
use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt};
use ou_db_pg::whose_record::Responder;
use ou_db_pg::{InteractionProps, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use uuid::Uuid;

/// How many projects' on-call duty is worked out at a time. What is worked out is kept for a
/// minute (`project_on_duty_for_user`), so most requests ask the database nothing.
const DUTY_LOOKUPS_AT_ONCE: usize = 4;

/// Tells who a person is to the open work of some projects.
#[async_trait]
pub trait Responders: Send + Sync {
    /// What `person` answers for now in `projects`: their teams there, and the policies they are
    /// on duty for.
    async fn responder(&self, person: Uuid, projects: &[Uuid]) -> Result<Responder, DomainError>;
}

#[async_trait]
impl Responders for IncidentsDomainState {
    async fn responder(&self, person: Uuid, projects: &[Uuid]) -> Result<Responder, DomainError> {
        let (team_ids, on_duty_policy_ids) = tokio::try_join!(
            teams_in(self, person, projects),
            on_duty_policies_in(self, person, projects),
        )?;
        Ok(Responder {
            user_id: person,
            team_ids,
            on_duty_policy_ids,
        })
    }
}

/// The projects with a row of `table` that `query` finds for `props`: where it is worth asking
/// what a person answers for.
pub async fn projects_with(
    service: &PgService,
    table: &'static PgTableDescriptor,
    query: Map<String, Value>,
    props: &InteractionProps,
) -> Result<Vec<Uuid>, DomainError> {
    let by_project = ["projectId".to_string()];
    let found = service
        .count_by_group(table, query, &by_project, props, false)
        .await?;
    Ok(found
        .groups
        .iter()
        .filter_map(|group| group.values.get("projectId"))
        .filter_map(|id| Uuid::parse_str(crate::incidents_api::id_text(id)?).ok())
        .collect())
}

/// The teams of `projects` the person is a member of, once they accepted the invitation.
async fn teams_in(
    state: &IncidentsDomainState,
    person: Uuid,
    projects: &[Uuid],
) -> Result<Vec<Uuid>, DomainError> {
    let pool = state.incidents_store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    sqlx::query_scalar(
        r#"SELECT DISTINCT tm."teamId" FROM "TeamMember" tm
           JOIN "Team" t ON t."_id" = tm."teamId" AND t."deletedAt" IS NULL
           WHERE tm."userId" = $1 AND tm."projectId" = ANY($2)
             AND tm."hasAcceptedInvitation" AND tm."deletedAt" IS NULL
           ORDER BY tm."teamId""#,
    )
    .bind(person)
    .bind(projects)
    .fetch_all(pool)
    .await
    .map_err(|error| crate::pg::pg_failed("a person's teams", error))
}

/// The on-call policies of `projects` that would page the person now.
async fn on_duty_policies_in(
    state: &IncidentsDomainState,
    person: Uuid,
    projects: &[Uuid],
) -> Result<Vec<Uuid>, DomainError> {
    let (now, person) = (state.clock.now(), person.to_string());
    let projects: Vec<String> = projects.iter().map(Uuid::to_string).collect();
    let on_duty: Vec<Vec<Value>> = futures::stream::iter(projects)
        .map(|project| {
            let person = person.as_str();
            async move {
                let duty = project_on_duty_for_user(state, &project, person, now).await?;
                Ok::<_, DomainError>(duty.policies)
            }
        })
        .buffer_unordered(DUTY_LOOKUPS_AT_ONCE)
        .try_collect()
        .await?;
    let mut policies: Vec<Uuid> = on_duty
        .iter()
        .flatten()
        .filter_map(|policy| Uuid::parse_str(policy.get("policyId")?.as_str()?).ok())
        .collect();
    policies.sort_unstable();
    Ok(policies)
}
