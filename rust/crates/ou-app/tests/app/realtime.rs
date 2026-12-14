//! The live updates' socket: served only when it hears the other servers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ou_app::realtime::{self, AuthSessionLengthsAdapter};
use ou_auth::session_length::{
    SessionLengthRule as AuthSessionLengthRule, SessionLengthSource as AuthSessionLengthSource,
    SessionLengths as AuthSessionLengths,
};
use ou_auth::AuthError;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_realtime::{RealtimeBus, SessionLengthRule, SessionLengths, SessionLengthsSource};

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

#[derive(Debug)]
struct StubAuthLengths {
    answer: Result<Option<AuthSessionLengths>, String>,
    forgotten: AtomicUsize,
}

#[async_trait]
impl AuthSessionLengthSource for StubAuthLengths {
    async fn user_session_lengths(&self) -> Result<Option<AuthSessionLengths>, AuthError> {
        self.answer.clone().map_err(AuthError::Internal)
    }

    fn forget_user_session_lengths(&self) {
        self.forgotten.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn auth_session_lengths_adapter_converts_minutes_to_ms_and_forwards_forgets() -> TestResult {
    let source = Arc::new(StubAuthLengths {
        answer: Ok(Some(AuthSessionLengths {
            standard: AuthSessionLengthRule {
                length_in_minutes: Some(60),
                idle_timeout_in_minutes: Some(15),
            },
            sso: AuthSessionLengthRule {
                length_in_minutes: Some(120),
                idle_timeout_in_minutes: None,
            },
        })),
        forgotten: AtomicUsize::new(0),
    });
    let adapter =
        AuthSessionLengthsAdapter(Arc::clone(&source) as Arc<dyn AuthSessionLengthSource>);
    assert_eq!(
        adapter.session_lengths().await?,
        Some(SessionLengths {
            standard: SessionLengthRule {
                length_ms: Some(60 * 60_000),
                idle_timeout_ms: Some(15 * 60_000),
            },
            sso: SessionLengthRule {
                length_ms: Some(120 * 60_000),
                idle_timeout_ms: None,
            },
        })
    );
    adapter.forget_session_lengths();
    assert_eq!(source.forgotten.load(Ordering::SeqCst), 1);

    // Out-of-range values sanitize away to None.
    let unset = AuthSessionLengthsAdapter(Arc::new(StubAuthLengths {
        answer: Ok(Some(AuthSessionLengths {
            standard: AuthSessionLengthRule {
                length_in_minutes: Some(1),
                idle_timeout_in_minutes: None,
            },
            sso: AuthSessionLengthRule::default(),
        })),
        forgotten: AtomicUsize::new(0),
    }));
    assert_eq!(unset.session_lengths().await?, None);

    // Errors propagate as AuthProviderError.
    let failing = AuthSessionLengthsAdapter(Arc::new(StubAuthLengths {
        answer: Err("db down".into()),
        forgotten: AtomicUsize::new(0),
    }));
    assert!(failing.session_lengths().await.is_err());
    Ok(())
}
