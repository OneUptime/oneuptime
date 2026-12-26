//! The server's settings are one row that several master admins change. Each action of the Admin
//! Dashboard on them changes them as they stand then, and writes what it changed and nothing
//! else, on PostgreSQL (#18909).

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult, SECRET};
use axum::http::{Method, StatusCode};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{GlobalConfigState, GlobalConfigStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;

const CHOICE: &str = "setup-checklist/choice";
const HIDE: &str = "setup-checklist/hide";
const DESTINATIONS: &str = "server-alerts/destinations";
const REMOVE_DESTINATION: &str = "server-alerts/destinations/remove";
const PRODUCTS: &str = "server-products";
const MASTER_API_KEY: &str = "master-api-key";

/// A server with one alert destination, whose id this answers, and a master admin who just signed
/// in with a link, which confirms it is them.
async fn start(pool: PgPool) -> TestResult<(Scene, Person, Value)> {
    let scene = Scene::start_on(pool, Server::default()).await?;
    let (admin, _) = scene.person(true, &[]).await?;
    sqlx::query(r#"UPDATE "UserSession" SET "additionalInfo" = $2 WHERE "userId" = $1"#)
        .bind(admin.id)
        .bind(json!({ "signInMethod": "Sign-in link" }))
        .execute(&scene.pool)
        .await?;
    let answer = done(&scene, &admin, DESTINATIONS, webhook("First")).await?;
    let first = answer["destinations"][0]["id"].clone();
    assert!(first.is_string(), "{answer}");
    Ok((scene, admin, first))
}

/// What the server answers `admin`, whose action it takes.
async fn done(scene: &Scene, admin: &Person, action: &str, body: Value) -> TestResult<Value> {
    let uri = format!("/api/global-config/{action}");
    let (status, answer) = scene.ask(admin, Method::POST, &uri, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{action}: {answer}");
    Ok(answer)
}

fn webhook(name: &str) -> Value {
    let (url, secret) = ("https://hooks.example.com/outages", "a-made-up-secret");
    json!({ "destination": { "kind": "webhook", "name": name, "url": url, "secret": secret } })
}

fn switched_off(product: &str) -> Value {
    json!({ "product": product, "isOn": false })
}

fn chosen(check: &str, choice: &str) -> Value {
    json!({ "check": check, "choice": choice })
}

/// The settings, as the server reads them.
async fn settings(scene: &Scene) -> TestResult<GlobalConfigState> {
    let store = PgCoreStore::new(scene.pool.clone()).with_encryption_secret(SECRET);
    Ok(store.get_global_config().await?)
}

/// What `column` of the settings' row holds, as text.
async fn column(scene: &Scene, column: &str) -> TestResult<Option<String>> {
    let sql = format!(r#"SELECT "{column}"::text FROM "GlobalConfig""#);
    let text = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql));
    Ok(text.fetch_one(&scene.pool).await?)
}

/// Waits until `count` requests wait for the row that this test holds.
async fn until_waiting(pool: &PgPool, count: i64) -> TestResult {
    let sql = r#"SELECT count(*) FROM pg_stat_activity
                 WHERE "datname" = current_database() AND "wait_event_type" = 'Lock'"#;
    for _ in 0..250 {
        let waiting = sqlx::query_scalar::<_, i64>(sql).fetch_one(pool).await?;
        if waiting >= count {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err("nobody waited for the settings".into())
}

/// Another admin replaces the master API key and sets how long alerts are kept while an action is
/// on its way: both stay as they saved them, and the action is done as well.
#[tokio::test]
async fn an_action_never_puts_back_what_is_saved_in_the_same_moment() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (scene, admin, first) = start(pool).await?;
    let actions = [
        (CHOICE, chosen("backups", "confirmed"), "serverSetupChoices"),
        (HIDE, json!({ "hidden": true }), "serverSetupChoices"),
        (DESTINATIONS, webhook("Second"), "serverAlertDestinations"),
        (
            REMOVE_DESTINATION,
            json!({ "id": first }),
            "serverAlertDestinations",
        ),
        (PRODUCTS, switched_off("logs"), "serverProducts"),
        (MASTER_API_KEY, json!({}), "masterApiKeyHint"),
    ];
    for (days, (action, body, changed)) in (30..).zip(actions) {
        let before = column(&scene, changed).await?;
        let key = format!("the-key-of-day-{days}");
        let mut other = scene.pool.begin().await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "masterApiKey" = $1, "maxAlertRetentionInDays" = $2"#,
        )
        .bind(&key)
        .bind(days)
        .execute(&mut *other)
        .await?;
        let saves = async {
            until_waiting(&scene.pool, 1).await?;
            other.commit().await?;
            TestResult::Ok(())
        };
        let (answer, saved) = tokio::join!(done(&scene, &admin, action, body), saves);
        saved?;
        answer?;

        let settings = settings(&scene).await?;
        assert_eq!(settings.max_alert_retention_in_days, Some(days), "{action}");
        // The action that makes a new key is the later of the two.
        assert_eq!(
            settings.master_api_key_hash == Some(key),
            action != MASTER_API_KEY,
            "{action}: {:?}",
            settings.master_api_key_hash
        );
        assert_ne!(column(&scene, changed).await?, before, "{action}");
    }
    Ok(())
}

/// Two admins who act in the same moment, and have both read the settings before either writes
/// them, both have what they did.
#[tokio::test]
async fn what_two_admins_do_in_the_same_moment_is_both_kept() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (scene, admin, _) = start(pool).await?;
    for (action, one, another) in [
        (DESTINATIONS, webhook("Second"), webhook("Third")),
        (PRODUCTS, switched_off("logs"), switched_off("traces")),
        (
            CHOICE,
            chosen("backups", "confirmed"),
            chosen("probes", "skipped"),
        ),
    ] {
        let mut held = scene.pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "GlobalConfig" FOR UPDATE"#)
            .execute(&mut *held)
            .await?;
        let lets_go = async {
            until_waiting(&scene.pool, 2).await?;
            held.rollback().await?;
            TestResult::Ok(())
        };
        let (one, another, let_go) = tokio::join!(
            done(&scene, &admin, action, one),
            done(&scene, &admin, action, another),
            lets_go
        );
        let_go?;
        one?;
        another?;
    }

    let settings = settings(&scene).await?;
    let mut names: Vec<&str> = settings
        .server_alert_destinations
        .iter()
        .map(|destination| destination.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["First", "Second", "Third"]);
    let is_off = |product: &str| settings.server_products.get(product) == Some(&false);
    assert!(is_off("logs") && is_off("traces") && !is_off("monitors"));
    let choice = |check: &str| settings.setup_checklist_choices.get(check).cloned();
    assert_eq!(choice("backups").as_deref(), Some("confirmed"));
    assert_eq!(choice("probes").as_deref(), Some("skipped"));
    Ok(())
}

/// Alert destinations that this server cannot decrypt, as it was started with another
/// `ENCRYPTION_SECRET`, stay as they are when something else is changed: the right secret reads
/// them again. And one that is gone already is not removed again.
#[tokio::test]
async fn alert_destinations_that_cannot_be_read_stay_as_they_are() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (scene, admin, first) = start(pool).await?;
    let kept = ou_crypto::encrypt(
        &json!([{ "id": "1", "kind": "webhook", "name": "Ops", "url": "https://ops.example.com" }])
            .to_string(),
        "the-secret-it-was-saved-with",
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $1"#)
        .bind(&kept)
        .execute(&scene.pool)
        .await?;
    assert!(settings(&scene).await?.server_alert_destinations.is_empty());

    for (action, body) in [
        (CHOICE, chosen("backups", "confirmed")),
        (HIDE, json!({ "hidden": true })),
        (PRODUCTS, switched_off("logs")),
        (MASTER_API_KEY, json!({})),
    ] {
        done(&scene, &admin, action, body).await?;
        let stands = column(&scene, "serverAlertDestinations").await?;
        assert_eq!(stands.as_deref(), Some(kept.as_str()), "{action}");
    }

    let version = column(&scene, "version").await?;
    let answer = done(&scene, &admin, REMOVE_DESTINATION, json!({ "id": first })).await?;
    assert_eq!(answer["removed"], json!(false), "{answer}");
    let stands = column(&scene, "serverAlertDestinations").await?;
    assert_eq!(stands.as_deref(), Some(kept.as_str()));
    assert_eq!(column(&scene, "version").await?, version);
    Ok(())
}
