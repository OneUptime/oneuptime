//! `oneuptime recover-admin` (#13401): lets a master admin back in who lost what they sign in
//! with and has no other to ask. It runs on the server's own settings and datastores, so what it
//! changes holds on every server of the installation at once and stands in the audit log, as a
//! change made in the Admin Dashboard does.

use std::sync::Arc;
use std::time::Duration;

use ou_config::{AppConfig, EnvSource};
use ou_domain_core::users::recover_master_admin;

use crate::database::AppDatabase;
use crate::enterprise::{self, EnterpriseContext, EnterpriseModule};
use crate::{auth, core_domain, edition, keys, Datastores};

/// How long Valkey has to answer: through it the other servers hear that sessions ended.
const VALKEY_HAS: Duration = Duration::from_secs(5);

/// Lets the master admin with this `email` back in on the server that `config` and `env`
/// describe: what the command prints.
///
/// # Errors
///
/// Why nobody was let in, in words for whoever ran the command.
pub async fn recover_admin(
    config: &AppConfig,
    env: &EnvSource,
    module: Option<Arc<dyn EnterpriseModule>>,
    email: &str,
) -> Result<String, String> {
    let edition = edition::decide(env, module).map_err(|refusal| refusal.to_string())?;
    let datastores = Datastores::connect(env, VALKEY_HAS)
        .await
        .map_err(|error| error.to_string())?;
    let database = AppDatabase::with_enterprise_env(env, &[], &datastores, edition.module())
        .map_err(|error| error.to_string())?;
    let signing_key = keys::token_signing_key(&datastores.postgres, env).await?;
    let resolver = auth::resolver(
        auth::auth_settings(env, &[], &edition),
        datastores.postgres.clone(),
        Some(datastores.app_cache()),
        &signing_key,
        None,
    )
    .await?;
    database.access_changes().relay_to(resolver.clone());
    // The audit log takes nothing before the module knows its license.
    let context = EnterpriseContext {
        config,
        env,
        datastores: &datastores,
        signing_key: &signing_key,
        database: &database,
        auth: Some(&resolver),
        identity: None,
    };
    enterprise::init(edition.module(), &context).await.ok();
    let state = core_domain::state(
        config,
        env,
        &datastores,
        &database,
        &edition,
        resolver,
        datastores.app_cache(),
    );
    recover_master_admin(&state, email)
        .await
        .map_err(|error| error.to_string())
}
