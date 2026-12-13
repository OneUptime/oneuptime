//! The live updates' socket: served only when it hears the other servers.

use std::sync::Arc;

use ou_app::realtime;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_realtime::RealtimeBus;

use crate::support::{composition, signing_key, Deaf, Services, TestResult};

#[tokio::test]
async fn a_socket_that_cannot_hear_the_other_servers_is_not_served() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let key = signing_key();
    let auth = Arc::new(PgAuthResolver::with_signing_key(
        composition.datastores.postgres.clone(),
        PgAuthSettings::default(),
        key.active_key().to_string(),
    ));
    let deaf = RealtimeBus::with_pubsub(Arc::new(Deaf));
    let Err(refused) = realtime::router(&composition, &key, &auth, deaf).await else {
        return Err("a socket that cannot hear the other servers was served".into());
    };
    assert!(
        refused.starts_with("the live updates other servers send cannot be heard: "),
        "{refused}"
    );
    Ok(())
}
