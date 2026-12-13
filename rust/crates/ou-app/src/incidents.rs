//! The incidents, alerts and on-call routes Node adds to their models' CRUD
//! (`IncidentAPI`, `AlertAPI`, the on-call and who-is-told APIs and the
//! rest, `ou_domain_incidents`), on Node's tables, under `/api` as Node's
//! BaseAPI mounts them.
//!
//! What they send and generate is not ported yet, and is named where the
//! feature sets report what they lack: the pages, setup reminders and
//! holiday refreshes (#14048), the AI drafts and the calls' transcripts
//! (#14087), and the products a server admin switched off (#14090).

use std::sync::Arc;

use axum::Router;
use ou_base_api::AuthResolver;
use ou_domain_incidents::pg::{
    PgIncidentsStore, PgOnCallStore, PgTwilioAccounts, ServerTwilioEnvironment,
};
use ou_domain_incidents::state::{
    DomainError, IncidentsDomainState, RecordingNotificationDispatcher, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock,
};

use crate::features::Context;
use crate::keys;

/// The routes on `context`'s PostgreSQL, telling callers apart with `auth`
/// and signing their links with the installation's key: Twilio's requests
/// are checked against the projects' Twilio accounts and the server's own
/// (`GLOBAL_TWILIO_`), at the address the server is reached at.
pub fn router(context: &Context<'_>, auth: Arc<dyn AuthResolver>) -> Result<Router, DomainError> {
    let pool = context.datastores.postgres.clone();
    let secret = keys::encryption_secret(context.env);
    let previous = context.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let state = IncidentsDomainState::new(
        auth,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(
            pool.clone(),
            secret.clone(),
            previous.clone(),
        )),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        secret.clone(),
        Arc::new(SystemClock),
    );
    state.set_token_signing_key(context.signing_key.active_key())?;
    let server_twilio =
        ServerTwilioEnvironment::from_vars(crate::env_vars(context.env, context.env_names));
    state.set_twilio_accounts(Arc::new(PgTwilioAccounts::new(
        pool,
        secret,
        previous,
        server_twilio,
    )));
    state.set_public_base_url(&context.config.base_url());
    Ok(Router::new().nest("/api", ou_domain_incidents::build_router(state)))
}
