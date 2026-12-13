//! The live updates (`ou_realtime`, #14123): Node's socket.io server at
//! `/realtime/socket`, which `Realtime.init` starts whatever the role. The
//! dashboard's pages hear the model events the database layer publishes on
//! the same bus ([`crate::database::AppDatabase::realtime_bus`]), and edit
//! the postmortems' shared documents, kept in Node's tables. Every replica
//! hears every other through Valkey.
//!
//! Not there yet: the Enterprise Edition's session lengths, which need an
//! adapter from ou-auth's `SessionLengthSource` once an Enterprise build
//! hands one over.

use std::sync::Arc;

use axum::Router;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::pg_store::PgIdentityStore;
use ou_base_api::PgAuthResolver;
use ou_cache::CacheError;
use ou_db_pg::SqlxPgExecutor;
use ou_realtime::{
    PgPostmortemDocumentStore, PgRealtimeAuthProvider, RealtimeAuthSources, RealtimeBus,
    RealtimeServerBuilder,
};

use crate::features::Composition;
use crate::identity;

/// The socket's routes for `composition`'s server, on `bus`: who a socket
/// is, as the API tells callers apart (its sessions, `auth`, the shared
/// database layer), and the postmortems' documents in PostgreSQL. The
/// server listens to the bus before the routes are handed back.
pub async fn router(
    composition: &Composition,
    signing_key: &TokenSigningKey,
    auth: &Arc<PgAuthResolver>,
    bus: RealtimeBus,
) -> Result<Router, String> {
    let pool = composition.datastores.postgres.clone();
    let identity = identity::auth_config(&composition.config, &composition.env, signing_key);
    let provider = PgRealtimeAuthProvider::new(RealtimeAuthSources {
        signing_key: signing_key.clone(),
        identities: Arc::new(PgIdentityStore::new(pool.clone(), &identity)),
        resolver: auth.clone(),
        service: composition.database.service(),
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
    });
    let server = RealtimeServerBuilder::new(
        Arc::new(provider),
        Arc::new(PgPostmortemDocumentStore::new(pool)),
        bus,
    )
    .start()
    .await
    .map_err(unheard)?;
    Ok(server.router())
}

/// Why a server whose socket cannot hear the other servers does not start
/// its routes: the boot step is tried again.
fn unheard(error: CacheError) -> String {
    format!("the live updates other servers send cannot be heard: {error}")
}
