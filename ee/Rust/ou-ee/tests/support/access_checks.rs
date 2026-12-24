//! What the access checks of a server with billing on go by: a project's standing, read at its
//! first request and remembered for a minute.

use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings};
use ou_db_pg::DbError;
use ou_ee::plan_change_notices::RememberedPlans;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

pub struct AccessChecks(pub Arc<PgAuthResolver>);

impl AccessChecks {
    /// Those of a server on `pool`, and what they remember, for whoever changes it.
    pub fn over(pool: &PgPool) -> (Self, RememberedPlans) {
        let settings = PgAuthSettings {
            billing_enabled: true,
            ..PgAuthSettings::default()
        };
        let auth = Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            "secret".to_string(),
        ));
        let plans = RememberedPlans::default();
        plans.kept_by(auth.clone());
        (Self(auth), plans)
    }

    /// Whether a request of the project is refused now because nobody pays for it.
    pub async fn are_unpaid(&self, project: Uuid) -> Result<bool, DbError> {
        let project = self.0.get_project(&project.to_string()).await?;
        Ok(project.is_some_and(|project| project.is_subscription_unpaid))
    }
}
