//! The installation's own ways to page people - a webhook or an MQTT broker of its own - as an
//! admin saves them (`CustomNotificationChannelService`), on PostgreSQL. A channel is stored
//! with everything its pages are sent with; how its pages went stays known until they are sent
//! another way; and one that starts paging everyone is added to everybody's on-call rules.

use super::leaving_a_project_pg::TestResult;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::custom_channels::ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB;
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::ModelHookDeps;
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The channels of an installation, written as its server writes them for an admin.
struct Channels {
    service: PgService,
    pool: PgPool,
}

impl Channels {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        Ok(Self {
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig {
                    hooks,
                    encryption_secret: "the installation's own secret".to_string(),
                    ..PgServiceConfig::default()
                },
            ),
            pool,
        })
    }

    async fn create(&self, channel: Value) -> Result<Uuid, DbError> {
        let made = self
            .service
            .create(
                table()?,
                row(channel),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        made.record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database("the new channel has no id".to_string()))
    }

    async fn save(&self, channel: Uuid, change: Value) -> Result<u64, DbError> {
        self.service
            .update_by(
                table()?,
                UpdateBy::by_id(channel, row(change), InteractionProps::root()),
            )
            .await
    }

    /// `columns` of a channel, as its form is filled in with them.
    async fn read(&self, channel: Uuid, columns: &[&str]) -> TestResult<Value> {
        let select = columns
            .iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let found = self
            .service
            .find_one_by_id(table()?, channel, Some(&select), &InteractionProps::root())
            .await?
            .ok_or("the channel is gone")?;
        Ok(columns
            .iter()
            .map(|column| {
                let value = found.get(*column).cloned().unwrap_or_default();
                (column.to_string(), value)
            })
            .collect())
    }

    /// Its last pages were sent, and one failed.
    async fn learn_how_pages_went(&self, channel: Uuid) -> TestResult {
        sqlx::query(
            r#"UPDATE "CustomNotificationChannel" SET "deliveryHealth" = $2 WHERE "_id" = $1"#,
        )
        .bind(channel)
        .bind(json!({ "failingSince": "2026-12-01T08:00:00.000Z" }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn knows_how_pages_went(&self, channel: Uuid) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT "deliveryHealth" IS NOT NULL FROM "CustomNotificationChannel"
               WHERE "_id" = $1"#,
        )
        .bind(channel)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Everybody's rules have been given every channel there is.
    async fn finish_adding_to_rules(&self) -> TestResult {
        sqlx::query(r#"UPDATE "CustomNotificationChannel" SET "addedToEveryonesRulesAt" = now()"#)
            .execute(&self.pool)
            .await?;
        self.forget_jobs().await
    }

    async fn forget_jobs(&self) -> TestResult {
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The channels that wait to be added to everybody's rules: those the job finds, and those
    /// it has been asked to add now.
    async fn waiting_for_rules(&self) -> TestResult<(Vec<Uuid>, Vec<String>)> {
        let found = sqlx::query_scalar(
            r#"SELECT "_id" FROM "CustomNotificationChannel"
               WHERE "addedToEveryonesRulesAt" IS NULL ORDER BY "_id""#,
        )
        .fetch_all(&self.pool)
        .await?;
        let asked = sqlx::query_scalar(
            r#"SELECT "payload"->'data'->>'customNotificationChannelId' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 ORDER BY "id""#,
        )
        .bind(ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB)
        .fetch_all(&self.pool)
        .await?;
        Ok((found, asked))
    }
}

fn table() -> Result<&'static PgTableDescriptor, DbError> {
    find_table("CustomNotificationChannel")
        .ok_or_else(|| DbError::Database("no table of custom channels".to_string()))
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Why something was not saved.
fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> TestResult<String> {
    match result {
        Err(DbError::BadData(why)) => Ok(why),
        other => Err(format!("it was not refused: {other:?}").into()),
    }
}

fn broker(name: &str) -> Value {
    json!({
        "name": name,
        "transport": "mqtt",
        "mqttBrokerUrl": "mqtts://broker.example.com:8883"
    })
}

fn webhook(name: &str) -> Value {
    json!({ "name": name, "webhookUrl": "https://pager.example.com/hook" })
}

/// Every column the admin form sends, whatever was changed in it.
const FORM: [&str; 16] = [
    "name",
    "isEnabled",
    "pageEveryoneByDefault",
    "transport",
    "webhookUrl",
    "secret",
    "mqttBrokerUrl",
    "mqttTopicTemplate",
    "mqttQos",
    "mqttRetain",
    "mqttClientIdPrefix",
    "mqttUsername",
    "mqttPassword",
    "mqttClientCertPem",
    "mqttClientKeyPem",
    "mqttCaCertPem",
];

#[tokio::test]
async fn a_form_saved_unchanged_keeps_what_is_known_of_a_channels_pages() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let channels = Channels::on(pool).await?;
    let channel = channels
        .create(json!({
            "name": "The ward's pagers",
            "transport": "mqtt",
            "webhookUrl": "https://pager.example.com/hook",
            "secret": "sign with this",
            "mqttBrokerUrl": "mqtts://broker.example.com:8883",
            "mqttTopicTemplate": "ward/{{user.id}}",
            "mqttClientIdPrefix": "ward",
            "mqttUsername": "oneuptime",
            "mqttPassword": "a password",
            "mqttClientCertPem": "a certificate",
            "mqttClientKeyPem": "a key",
            "mqttCaCertPem": "an authority"
        }))
        .await?;
    channels.learn_how_pages_went(channel).await?;

    let mut form = channels.read(channel, &FORM).await?;
    assert_eq!(form["mqttQos"], 1, "{form}");
    form["name"] = json!("The night ward's pagers");
    form["isEnabled"] = json!(false);
    assert_eq!(channels.save(channel, form.clone()).await?, 1);
    assert!(channels.knows_how_pages_went(channel).await?);
    assert_eq!(channels.read(channel, &FORM).await?, form);

    // Each of these sends the pages another way: how they went before says nothing of it.
    for (column, value) in [
        ("webhookUrl", json!("https://pager.example.com/other")),
        ("secret", json!("sign with that")),
        ("mqttBrokerUrl", json!("mqtts://broker.example.com:8884")),
        ("mqttTopicTemplate", json!("ward/{{user.email}}")),
        ("mqttQos", json!(2)),
        ("mqttRetain", json!(true)),
        ("mqttClientIdPrefix", json!("night-ward")),
        ("mqttUsername", json!("the-night-ward")),
        ("mqttPassword", json!("another password")),
        ("mqttClientCertPem", json!("another certificate")),
        ("mqttClientKeyPem", json!("another key")),
        ("mqttCaCertPem", json!("another authority")),
        ("transport", json!("http")),
    ] {
        channels.learn_how_pages_went(channel).await?;
        form[column] = value;
        assert_eq!(channels.save(channel, form.clone()).await?, 1);
        assert!(!channels.knows_how_pages_went(channel).await?, "{column}");
        assert_eq!(channels.read(channel, &FORM).await?, form);
    }
    Ok(())
}

#[tokio::test]
async fn an_mqtt_channel_is_stored_with_the_topic_and_level_it_pages_with() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let channels = Channels::on(pool).await?;
    let sent_with = ["transport", "mqttTopicTemplate", "mqttQos", "mqttRetain"];
    let defaults = json!({
        "transport": "mqtt",
        "mqttTopicTemplate": "oneuptime/pages/{{user.email}}",
        "mqttQos": 1,
        "mqttRetain": false
    });
    let new = channels.create(broker("From the start")).await?;
    assert_eq!(channels.read(new, &sent_with).await?, defaults);

    let was_a_webhook = channels.create(webhook("A webhook first")).await?;
    assert_eq!(
        channels.read(was_a_webhook, &sent_with[..2]).await?,
        json!({ "transport": "http", "mqttTopicTemplate": null })
    );
    let mut change = broker("A webhook first");
    change["mqttRetain"] = json!(false);
    channels.save(was_a_webhook, change).await?;
    assert_eq!(channels.read(was_a_webhook, &sent_with).await?, defaults);
    Ok(())
}

#[tokio::test]
async fn a_channel_no_page_would_reach_is_not_written() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let channels = Channels::on(pool.clone()).await?;
    let kept = channels.create(broker("The ward's pagers")).await?;
    let before = channels.read(kept, &FORM).await?;
    for (column, value, why) in [
        (
            "mqttBrokerUrl",
            json!("mqtt://127.0.0.1:1883"),
            "MQTT broker URL points to a private, loopback, or link-local address and is not allowed.",
        ),
        (
            "mqttTopicTemplate",
            json!("ward/#"),
            "MQTT topic templates cannot contain wildcards (+, #) or control characters.",
        ),
        ("mqttQos", json!(3), "MQTT QoS must be 0, 1, or 2."),
        (
            "mqttClientIdPrefix",
            json!("the ward"),
            "MQTT client ID prefix must be 1 to 40 letters, digits, dots, underscores, or hyphens.",
        ),
        (
            "mqttClientKeyPem",
            json!("a key"),
            "Both a client certificate and a client private key are required for mTLS.",
        ),
    ] {
        let mut new = broker("Another one");
        new[column] = value.clone();
        assert_eq!(refusal(channels.create(new).await)?, why);
        let mut change = Map::new();
        change.insert(column.to_string(), value);
        change.insert("name".to_string(), json!("Renamed"));
        assert_eq!(
            refusal(channels.save(kept, Value::Object(change)).await)?,
            why
        );
    }
    assert_eq!(channels.read(kept, &FORM).await?, before);
    let stored: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "CustomNotificationChannel""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(stored, 1);
    Ok(())
}

/// A new channel that pages everyone is added to everybody's rules, and one that starts to do so
/// is added again. Saving one that pages everyone already does not ask for that, and neither does
/// a save that leaves it off.
#[tokio::test]
async fn a_channel_that_starts_paging_everyone_is_added_to_everybodys_rules() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let channels = Channels::on(pool).await?;
    let nobody = (Vec::<Uuid>::new(), Vec::<String>::new());

    let paging = channels.create(webhook("Pages everyone")).await?;
    let mut off = webhook("Turned off");
    off["isEnabled"] = json!(false);
    let off = channels.create(off).await?;
    let mut by_choice = webhook("Only for those who pick it");
    by_choice["pageEveryoneByDefault"] = json!(false);
    // When it was last added to everybody's rules is the server's to say.
    by_choice["addedToEveryonesRulesAt"] = json!("2026-12-01T08:00:00.000Z");
    let by_choice = channels.create(by_choice).await?;
    let mut new = vec![paging, off, by_choice];
    new.sort();
    assert_eq!(
        channels.waiting_for_rules().await?,
        (new, vec![paging.to_string()])
    );

    channels.finish_adding_to_rules().await?;
    for channel in [paging, off, by_choice] {
        let mut form = channels.read(channel, &FORM).await?;
        form["secret"] = json!("a new secret");
        channels.save(channel, form).await?;
    }
    channels
        .save(off, json!({ "isEnabled": false, "name": "Still off" }))
        .await?;
    assert_eq!(channels.waiting_for_rules().await?, nobody);

    let pages_everyone = json!({ "pageEveryoneByDefault": true });
    channels.save(by_choice, pages_everyone.clone()).await?;
    assert_eq!(
        channels.waiting_for_rules().await?,
        (vec![by_choice], vec![by_choice.to_string()])
    );
    channels.finish_adding_to_rules().await?;
    // Once: it pages everyone now.
    channels.save(by_choice, pages_everyone.clone()).await?;
    assert_eq!(channels.waiting_for_rules().await?, nobody);

    // Asked for while the channel is off, everybody gets it as soon as it is on.
    channels
        .save(
            by_choice,
            json!({ "isEnabled": false, "pageEveryoneByDefault": false }),
        )
        .await?;
    channels.save(by_choice, pages_everyone).await?;
    assert_eq!(
        channels.waiting_for_rules().await?,
        (vec![by_choice], Vec::new())
    );
    channels
        .save(by_choice, json!({ "isEnabled": true }))
        .await?;
    assert_eq!(
        channels.waiting_for_rules().await?,
        (vec![by_choice], vec![by_choice.to_string()])
    );
    Ok(())
}

/// Turning a channel off and on again asks for nobody's rules but of those who joined meanwhile,
/// whom the job finds: everybody else was given it, and may have taken it out. One that everybody
/// was still to get when it was turned off, they get.
#[tokio::test]
async fn a_channel_that_is_on_again_is_not_added_to_everybodys_rules_again() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let channels = Channels::on(pool).await?;
    let added = channels.create(webhook("Added to everybody's")).await?;
    channels.finish_adding_to_rules().await?;
    let not_yet = channels
        .create(webhook("Its first run was stopped"))
        .await?;
    let mut made_off = webhook("Made while it was off");
    made_off["isEnabled"] = json!(false);
    let made_off = channels.create(made_off).await?;
    for channel in [added, not_yet] {
        channels
            .save(channel, json!({ "isEnabled": false }))
            .await?;
    }
    let mut to_everybody = vec![not_yet, made_off];
    to_everybody.sort();
    assert_eq!(
        channels.waiting_for_rules().await?,
        (to_everybody.clone(), vec![not_yet.to_string()])
    );

    channels.forget_jobs().await?;
    for channel in [added, not_yet, made_off] {
        channels.save(channel, json!({ "isEnabled": true })).await?;
    }
    assert_eq!(
        channels.waiting_for_rules().await?,
        (
            to_everybody,
            [added, not_yet, made_off].map(|id| id.to_string()).to_vec()
        )
    );
    Ok(())
}

/// The rules that page through a channel go with it, and only those.
#[tokio::test]
async fn a_deleted_channel_leaves_no_rule_behind() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let channels = Channels::on(pool.clone()).await?;
    let deleted = channels.create(webhook("Deleted")).await?;
    let kept = channels.create(webhook("Kept")).await?;
    let mut connection = pool.acquire().await?;
    // The person and the project of the rules are not what is tested.
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    for channel in [deleted, kept] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId",
                   "customNotificationChannelId", "ruleType")
               VALUES ($1, 1, $2, $3, $4, 'When on-call policy executes for an incident')"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(channel)
        .execute(&mut *connection)
        .await?;
    }
    sqlx::query("SET session_replication_role = DEFAULT")
        .execute(&mut *connection)
        .await?;
    drop(connection);

    channels
        .service
        .delete_by(table()?, DeleteBy::by_id(deleted, InteractionProps::root()))
        .await?;
    let left: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "customNotificationChannelId" FROM "UserNotificationRule""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(left, [kept]);
    Ok(())
}
