//! Which cloud account a Cloud AI agent connects, and with which key, against a real PostgreSQL
//! (Node's `ResourceAiAgentService.resolveCloudAccountId` and `takeCloudAiAgentKey`); and that
//! the agents of every other kind keep to the same two rules: where an agent runs decides what
//! it serves, and a cloud account's key connects nothing but that account. And what is kept of
//! the key an agent registered with, and what a feed says of a new one.

use super::in_cluster_runner_registration_pg_tests::{Project, Server};
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use ou_config::EnvSource;
use ou_model_hooks::feed::user_link;
use ou_model_hooks::DashboardUrl;
use ou_runbook::sha256_hex;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const REGISTER: &str = "/resource-ai-agent-ingest/register";
const KEY_REQUIRED: &str = "This cloud account's Cloud AI agent connects with a key of its own, so the project's telemetry ingestion key no longer connects it. Run the agent's setup command again: Change on the account's AI agent page in OneUptime shows it, with its key.";
const KEY_REFUSED: &str = "This Cloud AI agent key is not the cloud account's: it was replaced by a newer one, revoked by Reset agent, never connected within a day of being made, or its account was removed. Run the agent's setup command again: Change on the account's AI agent page in OneUptime shows it.";

/// A cloud: the kind its agent registers as, what it calls an account, and the ids of some.
struct Cloud {
    provider: &'static str,
    kind: &'static str,
    noun: &'static str,
    ids: [&'static str; 3],
}

const CLOUDS: [Cloud; 3] = [
    Cloud {
        provider: "aws",
        kind: "AwsAccount",
        noun: "AWS account",
        ids: ["123456789012", "210987654321", "333333333333"],
    },
    Cloud {
        provider: "azure",
        kind: "AzureSubscription",
        noun: "Azure subscription",
        ids: [
            "3f1c9a52-7b0e-4c1d-9a65-0d2f8e7b4c11",
            "4a2d0b63-8c1f-4d2e-8b76-1e3a9f8c5d22",
            "5b3e1c74-9d20-4e3f-9c87-2f4b0a9d6e33",
        ],
    },
    Cloud {
        provider: "gcp",
        kind: "GoogleCloudProject",
        noun: "Google Cloud project",
        ids: ["shop-prod-1", "shop-stage-1", "shop-test-1"],
    },
];

struct Scene {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    server: Server,
    project: Project,
}

/// What an account keeps of its agent.
#[derive(Debug, PartialEq)]
struct Kept {
    keys: Value,
    error: Option<String>,
    /// Its feed, the oldest line first, with what is folded away under each.
    feed: Vec<(String, String)>,
}

impl Scene {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let server = Server::new(&pool);
        let project = server.project().await?;
        Ok(Some(Self {
            _db: db,
            pool,
            server,
            project,
        }))
    }

    /// The account `account_id` of `cloud`, called "Production", with the keys `keys`.
    async fn account(&self, cloud: &Cloud, account_id: &str, keys: Value) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "CloudAccount"
                 ("_id", version, "projectId", name, provider, "accountId", "aiAgentKeys")
               VALUES ($1, 1, $2, 'Production', $3, $4, $5) RETURNING "_id""#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project.id)
        .bind(cloud.provider)
        .bind(account_id)
        .bind(Some(keys).filter(|keys| !keys.is_null()))
        .fetch_one(&self.pool)
        .await?)
    }

    async fn sets_keys(&self, account: Uuid, keys: Value) -> TestResult {
        sqlx::query(r#"UPDATE "CloudAccount" SET "aiAgentKeys" = $2 WHERE "_id" = $1"#)
            .bind(account)
            .bind(keys)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The agent of `cloud` that runs in `runs_in` registers with `key`, or with the project's
    /// ingestion key.
    async fn registers(
        &self,
        cloud: &Cloud,
        runs_in: &str,
        key: Option<&str>,
        more: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let mut body = json!({
            "resourceType": cloud.kind,
            "resourceIdentifier": runs_in,
            "agentVersion": "18.9.0",
        });
        for (field, value) in more.as_object().into_iter().flatten() {
            body[field] = value.clone();
        }
        let key = key.unwrap_or(&self.project.key).to_string();
        let id = self.project.id;
        let (status, _, answer) = self
            .server
            .post(REGISTER, &Project { id, key }, &body)
            .await?;
        Ok((status, answer))
    }

    async fn kept(&self, account: Uuid) -> TestResult<Kept> {
        let (keys, error): (Option<Value>, Option<String>) = sqlx::query_as(
            r#"SELECT "aiAgentKeys", "aiAccessLastError" FROM "CloudAccount" WHERE "_id" = $1"#,
        )
        .bind(account)
        .fetch_one(&self.pool)
        .await?;
        let feed = sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", COALESCE("moreInformationInMarkdown", '')
               FROM "CloudAccountFeed" WHERE "cloudAccountId" = $1 ORDER BY "createdAt""#,
        )
        .bind(account)
        .fetch_all(&self.pool)
        .await?;
        Ok(Kept {
            keys: keys.unwrap_or_default(),
            error,
            feed,
        })
    }

    /// The hash of the key of the account's agent, and whether it is connected.
    async fn agent(&self, account: Uuid) -> TestResult<Option<(Option<String>, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "keyHash", "connectionStatus" FROM "ResourceAiAgent" WHERE "resourceId" = $1"#,
        )
        .bind(account)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// An ingestion key of `project` that PostgreSQL holds: its id, and the key itself.
    async fn ingestion_key(&self, project: Uuid, name: &str) -> TestResult<(Uuid, String)> {
        let key = Uuid::new_v4().to_string();
        let id = sqlx::query_scalar(
            r#"INSERT INTO "TelemetryIngestionKey"
                 ("_id", version, "projectId", name, "secretKey", "keyType", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, 'Server', true) RETURNING "_id""#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(name)
        .bind(&key)
        .fetch_one(&self.pool)
        .await?;
        Ok((id, key))
    }

    /// The agent of the account signs off, and registers with `key`: the ingestion key its row
    /// keeps, and what the account's feed says of its keys.
    async fn connects_with(
        &self,
        account: Uuid,
        key: &str,
    ) -> TestResult<(Option<Uuid>, Vec<(String, String)>)> {
        sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'disconnected'
               WHERE "resourceId" = $1"#,
        )
        .bind(account)
        .execute(&self.pool)
        .await?;
        let runs_in: String =
            sqlx::query_scalar(r#"SELECT "accountId" FROM "CloudAccount" WHERE "_id" = $1"#)
                .bind(account)
                .fetch_one(&self.pool)
                .await?;
        let (status, answer) = self
            .registers(&CLOUDS[0], &runs_in, Some(key), json!({}))
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let came_with = sqlx::query_scalar(
            r#"SELECT "registeredWithIngestionKeyId" FROM "ResourceAiAgent"
               WHERE "resourceId" = $1"#,
        )
        .bind(account)
        .fetch_one(&self.pool)
        .await?;
        let mut feed = self.kept(account).await?.feed;
        feed.retain(|(says, _)| says.contains("🔑"));
        Ok((came_with, feed))
    }
}

/// A key of the account's agent, one for each `digit`.
fn key(account: Uuid, digit: char) -> String {
    format!("ouca_{account}_{}", digit.to_string().repeat(64))
}

fn made(key: &str, hours_ago: i64) -> Value {
    json!({ "hash": sha256_hex(key), "madeAt": (Utc::now() - Duration::hours(hours_ago)).to_rfc3339() })
}

fn connected_with(key: &str) -> Value {
    json!({ "current": made(key, 100), "pending": [], "isOwnKeyRequired": true })
}

fn only_made(key: &str) -> Value {
    json!({ "current": null, "pending": [made(key, 1)], "isOwnKeyRequired": false })
}

fn reset() -> Value {
    json!({ "current": null, "pending": [], "isOwnKeyRequired": true, "revokedAt": "2026-12-24T10:00:00.000Z" })
}

fn refused(reason: &str, message: &str) -> (StatusCode, Value) {
    let body = json!({ "message": message, "reason": reason });
    (StatusCode::FORBIDDEN, body)
}

#[tokio::test]
async fn an_account_whose_agent_has_a_key_of_its_own_is_connected_with_that_key_alone() -> TestResult
{
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    for cloud in &CLOUDS {
        let [here, ..] = cloud.ids;
        let account = scene.account(cloud, here, Value::Null).await?;
        let (first, second) = (key(account, '1'), key(account, '2'));
        for (keys, connects) in [
            (Value::Null, true),
            (only_made(&first), true),
            (connected_with(&first), false),
            (reset(), false),
            (json!("no keys"), false),
        ] {
            scene.sets_keys(account, keys.clone()).await?;
            sqlx::query(r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'disconnected'"#)
                .execute(&scene.pool)
                .await?;
            let before = scene.agent(account).await?;
            // Where its command was written for does not matter.
            for more in [json!({}), json!({ "resourceId": account })] {
                let (status, answer) = scene.registers(cloud, here, None, more).await?;
                if connects {
                    assert_eq!(status, StatusCode::OK, "{} {keys}: {answer}", cloud.kind);
                    assert_eq!(answer["resourceId"], json!(account));
                    break;
                }
                let wanted = refused("agent_key_required", KEY_REQUIRED);
                assert_eq!((status, answer), wanted, "{} {keys}", cloud.kind);
                assert_eq!(scene.agent(account).await?, before, "{keys}");
            }
            assert_eq!(scene.kept(account).await?.keys, keys, "the keys changed");
        }

        // After a reset, a key made since connects the agent; from then on no other does.
        let mut keys = reset();
        keys["pending"] = json!([made(&second, 1)]);
        scene.sets_keys(account, keys).await?;
        let (status, answer) = scene
            .registers(cloud, here, Some(&first), json!({}))
            .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");
        assert_eq!(answer["message"], KEY_REFUSED);
        let (status, answer) = scene
            .registers(cloud, here, Some(&second), json!({}))
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let kept = scene.kept(account).await?;
        assert_eq!(kept.keys["current"]["hash"], sha256_hex(&second));
        assert_eq!(kept.keys.get("revokedAt"), None);
        assert_eq!(kept.error, None);
        let (status, answer) = scene.registers(cloud, here, None, json!({})).await?;
        let wanted = refused("agent_key_required", KEY_REQUIRED);
        assert_eq!((status, answer), wanted);
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_connects_the_account_it_runs_in_when_its_command_was_written_for_it() -> TestResult
{
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    for (index, cloud) in CLOUDS.iter().enumerate() {
        let (noun, [here, there, unknown]) = (cloud.noun, cloud.ids);
        let account = scene.account(cloud, here, Value::Null).await?;
        let own = key(account, '1');
        scene.sets_keys(account, only_made(&own)).await?;
        let other = scene.account(cloud, there, Value::Null).await?;
        let next = &CLOUDS[(index + 1) % CLOUDS.len()];
        let mut told = 0;
        for (of, runs_in, is_connected) in [
            (cloud, there, true),
            (cloud, unknown, false),
            (next, next.ids[2], false),
        ] {
            let ran_in = of.noun;
            let elsewhere = format!("This Cloud AI agent runs in {ran_in} {runs_in}, but its command was written for {noun} {here} (\"Production\"). Deploy it in {noun} {here}, or run the command shown on {ran_in} {runs_in}'s own page.");
            let wanted = refused("resource_not_found", &elsewhere);
            let named = json!({ "resourceId": account });
            // The account of its key decides, whatever else it names.
            for (key, more) in [
                (None, &named),
                (Some(&*own), &json!({})),
                (Some(&*own), &json!({ "resourceId": other })),
            ] {
                let answer = scene.registers(of, runs_in, key, more.clone()).await?;
                assert_eq!(answer, wanted, "{key:?} {more}");
            }
            let kept = scene.kept(account).await?;
            assert_eq!(kept.keys, only_made_of(&kept.keys, &own), "a key was taken");
            let error = format!("The Cloud AI agent could not connect: {elsewhere}");
            assert_eq!(kept.error, Some(error));
            told += 1;
            assert_eq!(kept.feed.len(), told, "{:?}", kept.feed);
            let answer = scene.registers(of, runs_in, None, json!({})).await?;
            if is_connected {
                assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
                assert_eq!(answer.1["resourceId"], json!(other));
            } else {
                let unconnected = format!("{ran_in} {runs_in} is not connected to this OneUptime project, and a Cloud AI agent never adds one. Connect it under Cloud → Connect, then restart the agent.");
                assert_eq!(answer, refused("resource_not_found", &unconnected));
            }
        }
        assert_eq!(scene.agent(account).await?, None);
        assert_eq!(scene.kept(other).await?.error, None);

        // One whose account was removed since, one that does not know where it runs, and one that
        // says what no account is called.
        let gone = format!("The cloud account this Cloud AI agent was set up for is no longer in this OneUptime project. Open the {noun}'s page under Cloud → Accounts and run the command its \"Let AI fix problems\" shows.");
        let named = json!({ "resourceId": Uuid::new_v4() });
        let answer = scene.registers(cloud, here, None, named).await?;
        assert_eq!(answer, refused("resource_not_found", &gone));
        for runs_in in ["", "Worker-7.example.com"] {
            let (status, answer) = scene
                .registers(cloud, runs_in, Some(&own), json!({}))
                .await?;
            assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
            assert_eq!(answer["reason"], "resource_identifier_invalid");
        }
        // What is no id names no account, and an account is found in any case.
        let more = json!({ "resourceId": "the shop" });
        let (status, answer) = scene
            .registers(cloud, &here.to_uppercase(), Some(&own), more)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["resourceId"], json!(account));
    }
    Ok(())
}

/// `keys` as they are while `own` never connected.
fn only_made_of(keys: &Value, own: &str) -> Value {
    let made_at = &keys["pending"][0]["madeAt"];
    json!({
        "current": null,
        "pending": [{ "hash": sha256_hex(own), "madeAt": made_at }],
        "isOwnKeyRequired": false,
    })
}

#[tokio::test]
async fn an_account_tells_once_why_its_agent_was_refused_and_forgets_it_when_it_connects(
) -> TestResult {
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    let cloud = &CLOUDS[0];
    let [here, there, unknown] = cloud.ids;
    let account = scene.account(cloud, here, Value::Null).await?;
    let own = key(account, '1');
    scene.sets_keys(account, connected_with(&own)).await?;
    // Two agents take turns, each refused for its own reason, again and again.
    for _ in 0..3 {
        for runs_in in [there, unknown] {
            let (status, _) = scene
                .registers(cloud, runs_in, Some(&own), json!({}))
                .await?;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    let (status, _) = scene.registers(cloud, here, None, json!({})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let kept = scene.kept(account).await?;
    assert_eq!(kept.feed.len(), 3, "{:?}", kept.feed);
    let (says, details) = &kept.feed[0];
    assert!(
        says.starts_with(&format!("⚠️ OneUptime refused a Cloud AI agent that tried to connect as this account's agent: This Cloud AI agent runs in AWS account {there}, but")),
        "{says}"
    );
    assert_eq!(*details, format!("**Where it says it runs**: AWS account {there}\n\n**Connected with**: a key made for this account's agent\n\n**Agent version**: 18.9.0"));
    let (_, details) = &kept.feed[2];
    assert!(details.contains("**Connected with**: the project's telemetry ingestion key"));
    let hash = sha256_hex(&own);
    for (says, details) in &kept.feed {
        for secret in [own.as_str(), &hash, &scene.project.key] {
            assert!(!says.contains(secret) && !details.contains(secret));
        }
    }

    // Its agent connects, and a refusal after that is news again.
    let (status, answer) = scene.registers(cloud, here, Some(&own), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let connected = scene.kept(account).await?;
    assert_eq!(connected.error, None);
    scene.registers(cloud, there, Some(&own), json!({})).await?;
    let again = scene.kept(account).await?;
    assert_eq!(again.error, kept.feed_error(0));
    assert_eq!(again.feed.len(), connected.feed.len() + 1);

    // What else went wrong there is not the agent's to clear.
    sqlx::query(r#"UPDATE "CloudAccount" SET "aiAccessLastError" = 'The test failed.'"#)
        .execute(&scene.pool)
        .await?;
    let more = json!({ "previousAgentKey": answer["agentKey"] });
    let (status, answer) = scene.registers(cloud, here, Some(&own), more).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let error = scene.kept(account).await?.error;
    assert_eq!(error.as_deref(), Some("The test failed."));
    Ok(())
}

impl Kept {
    /// What the account keeps once it told the line `line` of its feed.
    fn feed_error(&self, line: usize) -> Option<String> {
        let (_, reason) = self.feed.get(line)?.0.split_once("account's agent: ")?;
        Some(format!(
            "The Cloud AI agent could not connect: {}",
            reason.replace('\\', "")
        ))
    }
}

#[tokio::test]
async fn a_new_key_is_the_agents_only_once_its_registration_is_let_in() -> TestResult {
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    let cloud = &CLOUDS[0];
    let [here, ..] = cloud.ids;
    let account = scene.account(cloud, here, Value::Null).await?;
    let (first, second) = (key(account, '1'), key(account, '2'));
    scene.sets_keys(account, only_made(&first)).await?;
    let (status, first_answer) = scene
        .registers(cloud, here, Some(&first), json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{first_answer}");

    // A second agent, while the first one is online.
    let mut keys = scene.kept(account).await?.keys;
    keys["pending"] = json!([made(&second, 1)]);
    scene.sets_keys(account, keys.clone()).await?;
    let (status, answer) = scene
        .registers(cloud, here, Some(&second), json!({}))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(answer["reason"], "previous_instance_online");
    assert_eq!(scene.kept(account).await?.keys, keys);

    // The one that takes the first one's place brings the new key, and the old one ends.
    let more = json!({ "previousAgentKey": first_answer["agentKey"] });
    let (status, answer) = scene
        .registers(cloud, here, Some(&second), more.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let keys = scene.kept(account).await?.keys;
    assert_eq!(keys["current"]["hash"], sha256_hex(&second));
    assert_eq!(keys["pending"], json!([]));
    let (status, _) = scene.registers(cloud, here, Some(&first), more).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A reset on its way while the agent registers: the key it was let in with is gone.
    let before = scene.agent(account).await?;
    let mut resets = scene.pool.begin().await?;
    sqlx::query(r#"UPDATE "CloudAccount" SET "aiAgentKeys" = $2 WHERE "_id" = $1"#)
        .bind(account)
        .bind(reset())
        .execute(&mut *resets)
        .await?;
    let commits = async {
        let waits = r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                       WHERE datname = current_database() AND wait_event_type = 'Lock')"#;
        while !sqlx::query_scalar::<_, bool>(waits)
            .fetch_one(&scene.pool)
            .await?
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        resets.commit().await?;
        TestResult::Ok(())
    };
    let more = json!({ "previousAgentKey": answer["agentKey"] });
    let registers = scene.registers(cloud, here, Some(&second), more);
    let (answer, committed) = tokio::join!(registers, commits);
    committed?;
    let (status, answer) = answer?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");
    assert_eq!(answer["message"], KEY_REFUSED);
    assert_eq!(scene.agent(account).await?, before);
    assert_eq!(scene.kept(account).await?.keys, reset());
    Ok(())
}

#[tokio::test]
async fn an_accounts_key_registers_its_agent_thirty_times_a_minute_at_most() -> TestResult {
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    let cloud = &CLOUDS[2];
    let account = scene.account(cloud, cloud.ids[0], Value::Null).await?;
    let own = key(account, '1');
    scene.sets_keys(account, connected_with(&own)).await?;
    let body = json!({ "resourceType": cloud.kind, "resourceIdentifier": cloud.ids[1] });
    let id = scene.project.id;
    let agent = Project { id, key: own };
    let mut statuses = Vec::new();
    for _ in 0..31 {
        let (status, headers, _) = scene.server.post(REGISTER, &agent, &body).await?;
        statuses.push((status, headers.contains_key("retry-after")));
    }
    let (last, others) = statuses.split_last().ok_or("nothing was asked")?;
    let answered = (StatusCode::FORBIDDEN, false);
    assert!(others.iter().all(|one| *one == answered), "{others:?}");
    assert_eq!(*last, (StatusCode::TOO_MANY_REQUESTS, true));
    Ok(())
}

#[tokio::test]
async fn an_accounts_feed_says_when_its_agent_connects_with_a_new_key_and_who_made_it() -> TestResult
{
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    let project = scene.project.id;
    let maya = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, name, slug, email)
           VALUES ($1, 1, 'Maya Chen', 'maya-chen', 'maya@example.com')"#,
    )
    .bind(maya)
    .execute(&scene.pool)
    .await?;
    let dashboard = DashboardUrl::from_env(&EnvSource::from_process_env()?);
    let link = user_link(&dashboard, &project.to_string(), &maya.to_string());
    let made_by_maya = |key: &str| {
        let mut key = made(key, 1);
        key["madeByUserId"] = json!(maya);
        key
    };
    let [first, second, third] = CLOUDS[0].ids;
    let of_its_own = format!("🔑 The Cloud AI agent now connects with a key of its own, made by **[Maya Chen]({link})**, which connects this agent and nothing else. The project's telemetry ingestion key no longer connects it.");
    let left_behind = "**Ingestion key it connected with before**: Agents\n\nThat key still sends telemetry for the whole project. If nothing else uses it, delete it under Project Settings → Telemetry & APM → Ingestion Keys.";

    // An agent set up before these keys moves to one of its own.
    let account = scene.account(&CLOUDS[0], first, Value::Null).await?;
    let (id, ingestion_key) = scene.ingestion_key(project, "Agents").await?;
    let connected = scene.connects_with(account, &ingestion_key).await?;
    assert_eq!(connected, (Some(id), vec![]));
    let own = ['1', '2', '3'].map(|digit| key(account, digit));
    let mut keys = json!({ "pending": [made_by_maya(&own[0])], "isOwnKeyRequired": false });
    scene.sets_keys(account, keys.clone()).await?;
    let mut told = vec![(of_its_own.clone(), left_behind.to_string())];
    let connected = scene.connects_with(account, &own[0]).await?;
    assert_eq!(connected, (None, told.clone()));
    // The same key again is no news, and each newer one is.
    let connected = scene.connects_with(account, &own[0]).await?;
    assert_eq!(connected, (None, told.clone()));
    keys = scene.kept(account).await?.keys;
    keys["pending"] = json!([made(&own[1], 1)]);
    scene.sets_keys(account, keys).await?;
    told.push(("🔑 The Cloud AI agent connected with a new key. The key it connected with before no longer works.".to_string(), String::new()));
    let connected = scene.connects_with(account, &own[1]).await?;
    assert_eq!(connected, (None, told.clone()));
    keys = reset();
    keys["pending"] = json!([made_by_maya(&own[2])]);
    scene.sets_keys(account, keys).await?;
    told.push((format!("🔑 The Cloud AI agent connected with a new key, made by **[Maya Chen]({link})**. The key it connected with before no longer works."), String::new()));
    let connected = scene.connects_with(account, &own[2]).await?;
    assert_eq!(connected, (None, told));

    // One that was reset first, and whose ingestion key was deleted since.
    let account = scene.account(&CLOUDS[0], second, Value::Null).await?;
    scene.connects_with(account, &ingestion_key).await?;
    sqlx::query(r#"DELETE FROM "TelemetryIngestionKey" WHERE "_id" = $1"#)
        .bind(id)
        .execute(&scene.pool)
        .await?;
    let own = key(account, '1');
    keys = reset();
    keys["pending"] = json!([made_by_maya(&own)]);
    scene.sets_keys(account, keys).await?;
    let connected = scene.connects_with(account, &own).await?;
    assert_eq!(connected, (None, vec![(of_its_own, String::new())]));

    // An account's first agent only says that it connected.
    let account = scene.account(&CLOUDS[0], third, Value::Null).await?;
    let own = key(account, '1');
    scene.sets_keys(account, only_made(&own)).await?;
    let connected = scene.connects_with(account, &own).await?;
    assert_eq!(connected, (None, vec![]));
    let feed = scene.kept(account).await?.feed;
    assert!(
        feed[0].0.starts_with("🤖 The Cloud AI agent connected"),
        "{feed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_keeps_the_ingestion_key_it_registered_with_last() -> TestResult {
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    let id = scene.project.id;
    let (one, its_key) = scene.ingestion_key(id, "One").await?;
    let (other, others_key) = scene.ingestion_key(id, "Other").await?;
    for (uri, agents) in [
        ("/kubernetes-ai-agent-ingest/register", "KubernetesAiAgent"),
        (REGISTER, "ResourceAiAgent"),
    ] {
        let mut body = json!({
            "clusterName": "prod_1",
            "resourceType": "Host",
            "resourceIdentifier": "prod_1",
        });
        for (key, wanted) in [
            (&its_key, Some(one)),
            (&others_key, Some(other)),
            // One that PostgreSQL does not hold.
            (&scene.project.key, None),
        ] {
            let project = Project {
                id,
                key: key.clone(),
            };
            let (status, _, answer) = scene.server.post(uri, &project, &body).await?;
            assert_eq!(status, StatusCode::OK, "{agents}: {answer}");
            body["previousAgentKey"] = answer["agentKey"].clone();
            let kept: Vec<Option<Uuid>> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT "registeredWithIngestionKeyId" FROM "{agents}""#
            )))
            .fetch_all(&scene.pool)
            .await?;
            assert_eq!(kept, [wanted], "{agents}");
        }
    }
    Ok(())
}

/// Two places of a kind: what each is called, and the columns by which OneUptime knows it.
type TwoPlaces = [(&'static str, Value); 2];

/// The kinds of places an agent serves, each with its table and two of them.
fn places() -> Vec<(&'static str, &'static str, TwoPlaces)> {
    let named =
        |column: &str, names: [&'static str; 2]| names.map(|name| (name, json!({ column: name })));
    let hosts = || named("hostIdentifier", ["prod_1", "prod_2"]);
    let clusters = || named("name", ["prod_1", "prod_2"]);
    let pools = [CLOUDS[1].ids[0], CLOUDS[1].ids[1]];
    let mut places = vec![
        (
            "KubernetesCluster",
            "KubernetesCluster",
            named("clusterIdentifier", ["prod_1", "prod_2"]),
        ),
        ("Host", "Host", hosts()),
        ("DockerHost", "DockerHost", hosts()),
        ("PodmanHost", "PodmanHost", hosts()),
        ("DockerSwarmCluster", "DockerSwarmCluster", clusters()),
        ("ProxmoxCluster", "ProxmoxCluster", clusters()),
        ("VMwareVCenter", "VMwareVCenter", clusters()),
        ("CephCluster", "CephCluster", clusters()),
        ("OpenStackCloud", "OpenStackCloud", clusters()),
        ("XcpNgPool", "XcpNgPool", named("poolIdentifier", pools)),
        (
            "DatabaseServer",
            "DatabaseServer",
            ["prod_1", "prod_2"].map(|name| {
                let row = json!({ "databaseIdentifier": name, "dbSystem": "postgresql" });
                (name, row)
            }),
        ),
    ];
    places.extend(CLOUDS.iter().map(|cloud| {
        let accounts = [cloud.ids[0], cloud.ids[1]]
            .map(|id| (id, json!({ "provider": cloud.provider, "accountId": id })));
        (cloud.kind, "CloudAccount", accounts)
    }));
    places
}

#[tokio::test]
async fn where_an_agent_runs_decides_what_it_serves_whatever_its_kind() -> TestResult {
    let scene = ou_testkit::or_skip!(Scene::new().await?);
    let account = scene
        .account(&CLOUDS[0], "999999999999", Value::Null)
        .await?;
    let accounts_key = key(account, '1');
    scene.sets_keys(account, only_made(&accounts_key)).await?;
    let of_the_account = Project {
        id: scene.project.id,
        key: accounts_key,
    };
    let kinds: Vec<&str> = places().iter().map(|(kind, ..)| *kind).collect();
    for kind in ou_resource_policy::types::AiResourceType::ALL {
        let name = kind.info().wire_name;
        assert!(kinds.contains(&name), "{name} is not among the places");
    }
    for (kind, table, rows) in places() {
        let project = scene.server.project().await?;
        let mut ids = Vec::new();
        for (name, mut row) in rows.clone() {
            let id = Uuid::new_v4();
            row["_id"] = json!(id);
            row["version"] = json!(1);
            row["projectId"] = json!(project.id);
            row["name"] = json!(name);
            if table != "CloudAccount" {
                row["slug"] = json!(id.simple().to_string());
            }
            let columns: Vec<String> = row
                .as_object()
                .into_iter()
                .flat_map(|row| row.keys().map(|column| format!("\"{column}\"")))
                .collect();
            let columns = columns.join(", ");
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ({columns})
                   SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
            )))
            .bind(row)
            .execute(&scene.pool)
            .await?;
            ids.push(id);
        }
        let is_cluster = kind == "KubernetesCluster";
        let (uri, agents, place) = if is_cluster {
            let uri = "/kubernetes-ai-agent-ingest/register";
            (uri, "KubernetesAiAgent", "kubernetesClusterId")
        } else {
            (REGISTER, "ResourceAiAgent", "resourceId")
        };
        // It runs in the first one, and names the second.
        let body = json!({
            "clusterName": rows[0].0,
            "resourceType": kind,
            "resourceIdentifier": rows[0].0,
            "resourceId": ids[1],
        });
        let is_cloud = table == "CloudAccount";
        let (status, _, answer) = scene.server.post(uri, &of_the_account, &body).await?;
        let wanted = if is_cluster {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(status, wanted, "{kind} with an account's key: {answer}");
        let (status, _, answer) = scene.server.post(uri, &project, &body).await?;
        let wanted = if is_cloud {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::OK
        };
        assert_eq!(status, wanted, "{kind}: {answer}");

        let mut body = body;
        if is_cloud {
            body["resourceId"] = json!(ids[0]);
            let (status, _, answer) = scene.server.post(uri, &project, &body).await?;
            assert_eq!(status, StatusCode::OK, "{kind}: {answer}");
        }
        // Only a database is served by its id, which its agent is given for it.
        let served = if kind == "DatabaseServer" {
            ids[1]
        } else {
            ids[0]
        };
        let agent: Vec<(Uuid, Uuid)> = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "_id", "{place}" FROM "{agents}" WHERE "{place}" = ANY($1)"#
        )))
        .bind(&ids)
        .fetch_all(&scene.pool)
        .await?;
        let [(agent, of)] = agent[..] else {
            return Err(format!("{kind}: {agent:?}").into());
        };
        assert_eq!(of, served, "{kind}");

        // Once it was reset, it connects again on its own with the key of its collector, but for
        // a cloud account's, which needs a new one.
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{agents}" SET "keyHash" = NULL, "connectionStatus" = 'disconnected'
               WHERE "_id" = $1"#
        )))
        .bind(agent)
        .execute(&scene.pool)
        .await?;
        if is_cloud {
            scene.sets_keys(ids[0], reset()).await?;
        }
        let (status, _, answer) = scene.server.post(uri, &project, &body).await?;
        assert_eq!(status, wanted, "{kind} after a reset: {answer}");
    }
    Ok(())
}
