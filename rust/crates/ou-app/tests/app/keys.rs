//! The token signing key, loaded as Node loads it at boot.

use ou_app::keys::{
    encryption_secret, token_signing_key, DEFAULT_ENCRYPTION_SECRET, MALFORMED_STORED_KEY,
};
use ou_config::EnvSource;

use crate::support::{unreachable_pool, TestResult};

#[test]
fn the_encryption_secret_is_node_s() {
    assert_eq!(
        encryption_secret(&EnvSource::new()),
        DEFAULT_ENCRYPTION_SECRET
    );
    let own = concat!("an-operator-", "chosen-secret");
    assert_eq!(
        encryption_secret(&EnvSource::from_pairs([("ENCRYPTION_SECRET", own)])),
        own
    );
}

#[tokio::test]
async fn an_operator_s_secret_is_signed_with_as_it_is() -> TestResult {
    let own = concat!("an-operator-", "chosen-secret");
    let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", own)]);
    let key = token_signing_key(&unreachable_pool()?, &env).await?;
    assert!(key.is_encryption_secret_used());
    assert_eq!(key.active_key(), own);
    Ok(())
}

#[tokio::test]
async fn a_placeholder_secret_signs_with_the_installation_s_own_key() -> TestResult {
    crate::support::logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", "please-change-this-to-random-value")]);
    let first = token_signing_key(&pool, &env).await?;
    assert!(first.is_installation_key_loaded());
    let again = token_signing_key(&pool, &EnvSource::new()).await?;
    assert_eq!(again.active_key(), first.active_key());
    let stored: String =
        sqlx::query_scalar(r#"SELECT "signingKey" FROM "InstanceTokenSigningKey""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, first.active_key());

    sqlx::query(r#"UPDATE "InstanceTokenSigningKey" SET "signingKey" = 'not-a-key'"#)
        .execute(&pool)
        .await?;
    let refused = token_signing_key(&pool, &env).await.err();
    assert_eq!(refused.as_deref(), Some(MALFORMED_STORED_KEY));

    let unreachable = token_signing_key(&unreachable_pool()?, &env).await.err();
    assert!(unreachable.is_some_and(|error| error.contains("could not be read")));
    Ok(())
}
