//! What stopped and is then deleted or switched off is over: each destination closes what it has
//! open about it, in words that say what happened, and nobody is told that it works again.

use super::projects::Project;
use super::*;
use chrono::DateTime;

/// What each destination is sent when something stops, and when that is over.
const OPENED: [&str; 4] = [
    "webhook: server-alert.opened",
    "PagerDuty: trigger",
    "Opsgenie: create",
    "project: opened",
];
const CLOSED: [&str; 4] = [
    "webhook: server-alert.cleared",
    "PagerDuty: resolve",
    "Opsgenie: close",
    "project: resolved",
];
const NOTHING: [&str; 0] = [];

fn destinations_at(base: &str) -> [Value; 4] {
    [
        json!({"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}),
        json!({"id": "pd", "kind": "pagerDuty", "name": "PD", "key": "routing-key"}),
        json!({"id": "og", "kind": "opsgenie", "name": "OG", "key": "genie-key"}),
        json!({"id": "project", "kind": "remoteOneUptime", "name": "Cloud", "url": base, "key": "project-api-key", "onCallPolicyId": "the-policy"}),
    ]
}

/// Which destination a request went to and what it did there; none for one that only asks.
fn told_by(received: &Received) -> Option<String> {
    let path = received.path.as_str();
    if path == "/hooks/in" {
        return Some(format!("webhook: {}", received.header("x-oneuptime-event")));
    }
    if path.starts_with("/pagerduty/") {
        let action = received.body["event_action"].as_str().unwrap_or_default();
        return Some(format!("PagerDuty: {action}"));
    }
    if path.starts_with("/opsgenie/") {
        let is_closed = path.contains("/close?");
        return Some(format!(
            "Opsgenie: {}",
            if is_closed { "close" } else { "create" }
        ));
    }
    match path {
        "/api/alert" => Some("project: opened".to_string()),
        "/api/alert-state-timeline" => Some("project: resolved".to_string()),
        _ => None,
    }
}

/// What one look of the job told.
#[derive(Debug, Default, PartialEq, Eq)]
struct Look {
    /// To the destinations.
    destinations: Vec<String>,
    /// The title and the sentence the webhook was sent, one pair for each thing told.
    words: Vec<(String, String)>,
    /// To the devices of master admins.
    pushes: Vec<String>,
}

/// A server whose outage notifications go to a webhook, PagerDuty, Opsgenie, a project of another
/// OneUptime and the devices of its master admin.
struct Server {
    pool: PgPool,
    deps: ExecutorDeps,
    sender: ServerAlertDestinationSender,
    senders: KeptSenders,
    receiver: StandIn,
    /// What PagerDuty answers.
    pagerduty: Arc<Mutex<StatusCode>>,
    began: DateTime<Utc>,
}

impl Server {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_project(pool, Project::default()).await
    }

    async fn with_project(
        pool: &PgPool,
        mut project: Project,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (receiver, base) = stand_in().await?;
        let pagerduty = Arc::new(Mutex::new(StatusCode::ACCEPTED));
        let its_answer = Arc::clone(&pagerduty);
        receiver.answer_with(move |received| {
            if received.path.starts_with("/api/") {
                project.answer(received)
            } else if received.path.starts_with("/pagerduty/") {
                (*its_answer.lock(), json!({}))
            } else {
                (StatusCode::OK, json!({}))
            }
        });
        create_master_admin(pool, "admin@example.com").await?;
        server_email(pool).await?;
        let deps = server(pool, &Arc::new(Mailbox::default()));
        let server = Self {
            pool: pool.clone(),
            sender: sender(&deps, &base),
            deps,
            senders: KeptSenders::default(),
            receiver,
            pagerduty,
            began: Utc::now(),
        };
        server
            .change_to(
                r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $1"#,
                &json!(destinations_at(&base)).to_string(),
            )
            .await?;
        Ok(server)
    }

    async fn change(&self, sql: &'static str) -> TestResult {
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }

    /// [`Self::change`], with `value` for its `$1`.
    async fn change_to(&self, sql: &'static str, value: &str) -> TestResult {
        sqlx::query(sql).bind(value).execute(&self.pool).await?;
        Ok(())
    }

    /// The server's look at itself `minute` minutes in, everything read as it reads it: but not the
    /// connections of PostgreSQL and the jobs, which hang on where the tests run.
    async fn looks(&self, minute: i64) -> Result<Look, Box<dyn std::error::Error>> {
        self.looks_as(minute, &EveryFeature, |signals| signals)
            .await
    }

    async fn looks_as(
        &self,
        minute: i64,
        features: &dyn EnterpriseFeatures,
        changed: fn(SubjectSignals) -> SubjectSignals,
    ) -> Result<Look, Box<dyn std::error::Error>> {
        let read = read_subject_signals(
            &self.pool,
            None,
            &LocalCacheBackend::new(10),
            None,
            &EnvSource::new(),
            features,
            ServerSendingStates::default(),
            Utc::now(),
        )
        .await;
        let read = changed(read);
        let signals = move |sending: ServerSendingStates| SubjectSignals {
            sending,
            background_work: None,
            postgres_connections: None,
            ..read.clone()
        };
        let now = self.began + Duration::minutes(minute);
        finding_alerts::tell_master_admins_as(
            &self.deps,
            &self.senders,
            &self.sender,
            Some(&signals),
            now,
        )
        .await?;
        let received = self.receiver.take();
        // A push says it to them: never their own email too.
        assert_eq!(*self.senders.emails.lock(), Vec::<String>::new());
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        Ok(Look {
            destinations: received.iter().filter_map(told_by).collect(),
            words: received
                .iter()
                .filter(|one| one.path == "/hooks/in")
                .map(|one| (text(&one.body["title"]), text(&one.body["words"])))
                .collect(),
            pushes: std::mem::take(&mut *self.senders.pushes.lock()),
        })
    }

    /// The keys of what the destination has open.
    async fn has_open(&self, destination: &str) -> Result<Vec<String>, sqlx::Error> {
        let state = server_alert_state(&self.pool).await?;
        let open = state["destinations"][destination].as_object();
        Ok(open
            .into_iter()
            .flat_map(|open| open.keys().cloned())
            .collect())
    }

    /// Looks, and holds that `subject` is closed at every destination, in these words, and that
    /// nobody hears that it works again.
    async fn finds_it_gone(&self, minute: i64, subject: &str, words: [&str; 2]) -> TestResult {
        let look = self.looks(minute).await?;
        self.was_gone(&look, subject, words).await
    }

    async fn was_gone(&self, look: &Look, subject: &str, words: [&str; 2]) -> TestResult {
        assert_eq!(look.destinations, CLOSED, "{subject}");
        let [title, sentence] = words.map(str::to_string);
        // Then where to see it, as every message says.
        let (said_title, said_sentence) = &look.words[0];
        assert_eq!(*said_title, title);
        assert!(said_sentence.starts_with(&sentence), "{said_sentence}");
        assert!(look.pushes.is_empty(), "{:?}", look.pushes);
        let state = server_alert_state(&self.pool).await?;
        assert_eq!(state[subject]["told"], "working", "{state}");
        assert!(state[subject]["toldAt"].is_string(), "{state}");
        for destination in ["pd", "og", "project"] {
            assert!(self.has_open(destination).await?.is_empty(), "{state}");
        }
        Ok(())
    }
}

/// A global probe that has not reported for `silent_minutes`.
async fn stops_reporting(pool: &PgPool, probe: Uuid, silent_minutes: i64) -> TestResult {
    sqlx::query(
        r#"UPDATE "Probe" SET "connectionStatus" = 'disconnected', "lastAlive" = $2 WHERE "_id" = $1"#,
    )
    .bind(probe)
    .bind(Utc::now() - Duration::minutes(silent_minutes))
    .execute(pool)
    .await?;
    Ok(())
}

/// Deletes the record of a table.
async fn delete(pool: &PgPool, sql: &'static str, id: Uuid) -> TestResult {
    let deleted = sqlx::query(sql).bind(id).execute(pool).await?;
    assert_eq!(deleted.rows_affected(), 1, "{sql}");
    Ok(())
}

const DELETE_PROBE: &str = r#"DELETE FROM "Probe" WHERE "_id" = $1"#;
const DELETE_CHANNEL: &str = r#"DELETE FROM "CustomNotificationChannel" WHERE "_id" = $1"#;

/// A custom channel that is on, its deliveries standing at `health`.
async fn custom_channel(pool: &PgPool, name: &str, health: Value) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "CustomNotificationChannel"
             ("_id", "version", "name", "webhookUrl", "secret", "isEnabled", "pageEveryoneByDefault",
              "deliveryHealth")
           VALUES ($1, 1, $2, 'https://hooks.example.com/page', 's', TRUE, TRUE, $3)
           RETURNING "_id""#,
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(health)
    .fetch_one(pool)
    .await
}

fn failing_delivery() -> Value {
    json!({"failingSince": "2026-12-16T09:30:00.000Z", "failure": "http-status", "statusCode": 503})
}

#[tokio::test]
async fn a_global_probe_deleted_while_it_is_stopped_is_over_and_the_next_one_that_stops_pages(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    global_probe(&pool, "us-east", "connected", Some(1)).await?;
    let eu = global_probe(&pool, "eu-west", "connected", Some(1)).await?;
    let ap = global_probe(&pool, "ap-south", "connected", Some(1)).await?;
    assert_eq!(server.looks(0).await?, Look::default());

    stops_reporting(&pool, eu, 10).await?;
    let look = server.looks(5).await?;
    assert_eq!(look.destinations, OPENED);
    assert_eq!(
        look.pushes,
        ["Global probe eu-west of status.example.com stopped reporting"]
    );

    delete(&pool, DELETE_PROBE, eu).await?;
    server
        .finds_it_gone(
            30,
            "globalProbesDisconnected",
            [
                "The global probe of status.example.com that stopped reporting is no longer in use",
                "It was deleted, or it has not reported for a month and no monitor uses it. No other global probe has stopped.",
            ],
        )
        .await?;

    // The next one opens a new alert, an hour after the last one was told of: the deletion, of
    // which master admins heard nothing, does not hold it back.
    stops_reporting(&pool, ap, 10).await?;
    assert_eq!(server.looks(40).await?.destinations, NOTHING);
    let look = server.looks(66).await?;
    assert_eq!(look.destinations, OPENED);
    assert_eq!(
        look.pushes,
        ["Global probe ap-south of status.example.com stopped reporting"]
    );
    Ok(())
}

/// Of two that stopped, one is deleted and the other reports again: that one is told by name.
#[tokio::test]
async fn one_that_works_again_is_told_beside_one_that_was_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    global_probe(&pool, "us-east", "connected", Some(1)).await?;
    let eu = global_probe(&pool, "eu-west", "connected", Some(1)).await?;
    let ap = global_probe(&pool, "ap-south", "connected", Some(1)).await?;
    server.looks(0).await?;
    stops_reporting(&pool, eu, 10).await?;
    stops_reporting(&pool, ap, 10).await?;
    assert_eq!(server.looks(5).await?.destinations, OPENED);

    // The other one is still away: its alert stays.
    delete(&pool, DELETE_PROBE, eu).await?;
    assert_eq!(server.looks(10).await?, Look::default());
    assert_eq!(
        server.has_open("pd").await?,
        ["outage:globalProbesDisconnected"]
    );

    server
        .change_to(
            r#"UPDATE "Probe" SET "connectionStatus" = 'connected', "lastAlive" = now() WHERE "name" = $1"#,
            "ap-south",
        )
        .await?;
    let look = server.looks(15).await?;
    assert_eq!(look.destinations, CLOSED);
    assert_eq!(
        look.pushes,
        ["Global probe ap-south of status.example.com reports again"]
    );
    Ok(())
}

#[tokio::test]
async fn a_global_probe_nobody_has_seen_for_a_month_is_over_and_so_is_the_last_one_deleted(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    let us = global_probe(&pool, "us-east", "connected", Some(1)).await?;
    let eu = global_probe(&pool, "eu-west", "connected", Some(1)).await?;
    server.looks(0).await?;
    stops_reporting(&pool, eu, 10).await?;
    assert_eq!(server.looks(5).await?.destinations, OPENED);
    stops_reporting(&pool, eu, 60 * 24 * 40).await?;
    server
        .finds_it_gone(
            10,
            "globalProbesDisconnected",
            [
                "The global probe of status.example.com that stopped reporting is no longer in use",
                "It was deleted, or it has not reported for a month and no monitor uses it.",
            ],
        )
        .await?;

    // The last one stops, and then there is none.
    delete(&pool, DELETE_PROBE, eu).await?;
    stops_reporting(&pool, us, 10).await?;
    let look = server.looks(15).await?;
    assert_eq!(look.destinations, OPENED);
    assert_eq!(server.has_open("pd").await?, ["outage:globalProbes"]);
    delete(&pool, DELETE_PROBE, us).await?;
    server
        .finds_it_gone(
            20,
            "globalProbes",
            [
                "status.example.com has no global probe any more",
                "The global probes of status.example.com were deleted. A monitor that only they checked is not checked any more.",
            ],
        )
        .await
}

#[tokio::test]
async fn a_custom_channel_turned_off_or_deleted_while_it_fails_is_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    let gone = [
        "The custom channel of status.example.com that stopped delivering pages is no longer in use",
        "It was turned off or deleted. No other custom channel fails.",
    ];
    let failing = custom_channel(&pool, "Company app", failing_delivery()).await?;
    assert_eq!(server.looks(0).await?.destinations, OPENED);
    server
        .change(r#"UPDATE "CustomNotificationChannel" SET "isEnabled" = FALSE"#)
        .await?;
    server.finds_it_gone(5, "customChannels", gone).await?;

    // Beside another one that delivers: that does not make it work again.
    custom_channel(
        &pool,
        "Pager app",
        json!({"lastSucceededAt": "2026-12-16T09:00:00.000Z"}),
    )
    .await?;
    server
        .change(r#"UPDATE "CustomNotificationChannel" SET "isEnabled" = TRUE"#)
        .await?;
    let look = server.looks(70).await?;
    assert_eq!(look.destinations, OPENED);
    assert_eq!(
        look.pushes,
        ["Custom channel Company app of status.example.com stopped delivering pages"]
    );
    delete(&pool, DELETE_CHANNEL, failing).await?;
    server.finds_it_gone(75, "customChannels", gone).await?;

    // Once no page goes through custom channels any more, as the license does not cover them.
    custom_channel(&pool, "Company app", failing_delivery()).await?;
    assert_eq!(server.looks(140).await?.destinations, OPENED);
    let look = server
        .looks_as(145, &CommunityEditionFeatures, |signals| signals)
        .await?;
    let words = [
        "Custom channels are not active on status.example.com any more",
        "Custom channels are not active on status.example.com any more: no page goes through them.",
    ];
    server.was_gone(&look, "customChannels", words).await
}

#[tokio::test]
async fn a_channel_of_the_server_whose_settings_are_taken_out_is_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    server
        .change(
            r#"UPDATE "GlobalConfig"
               SET "metaWhatsAppAccessToken" = 'meta-token', "metaWhatsAppPhoneNumberId" = '1'"#,
        )
        .await?;
    let stand = |working: bool| {
        let since = if working {
            "lastSucceededAt"
        } else {
            "failingSince"
        };
        let entry = json!({ since: "2026-12-16T09:00:00.000Z" });
        json!({"whatsapp": entry, "email": entry})
    };
    set_email_health(&pool, stand(true)).await?;
    assert_eq!(server.looks(0).await?, Look::default());
    set_email_health(&pool, stand(false)).await?;
    let look = server.looks(5).await?;
    assert_eq!(look.destinations, [OPENED, OPENED].concat());
    assert_eq!(
        look.pushes,
        [
            "Email from status.example.com stopped working",
            "WhatsApp messages from status.example.com stopped working"
        ]
    );

    server
        .change(r#"UPDATE "GlobalConfig" SET "metaWhatsAppAccessToken" = NULL"#)
        .await?;
    // The email fails on: its alert stays.
    let look = server.looks(10).await?;
    assert_eq!(look.destinations, CLOSED);
    assert_eq!(
        look.words[0].0,
        "WhatsApp messages from status.example.com are no longer set up"
    );
    assert!(look.pushes.is_empty());
    assert_eq!(server.has_open("project").await?, ["outage:email"]);

    server
        .change(r#"UPDATE "GlobalConfig" SET "smtpHost" = NULL"#)
        .await?;
    server
        .finds_it_gone(
            15,
            "email",
            [
                "Email from status.example.com is no longer set up",
                "Email from status.example.com is no longer set up.",
            ],
        )
        .await
}

#[tokio::test]
async fn a_global_runner_deleted_while_it_is_offline_is_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    let gone = global_runner(&pool, "runner-1", Some(30), true).await?;
    global_runner(&pool, "runner-2", Some(0), false).await?;
    assert_eq!(server.looks(0).await?.destinations, OPENED);
    delete(&pool, r#"DELETE FROM "Runner" WHERE "_id" = $1"#, gone).await?;
    server
        .finds_it_gone(
            5,
            "globalRunners",
            [
                "The global Runner of status.example.com that was offline is no longer in use",
                "It was deleted, or the products whose work it runs were switched off. No other global Runner is offline.",
            ],
        )
        .await
}

/// What is not known is not over.
#[tokio::test]
async fn what_could_not_be_read_keeps_its_alert() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    global_probe(&pool, "us-east", "connected", Some(1)).await?;
    let eu = global_probe(&pool, "eu-west", "connected", Some(1)).await?;
    custom_channel(&pool, "Company app", failing_delivery()).await?;
    server.looks(0).await?;
    stops_reporting(&pool, eu, 10).await?;
    server.looks(5).await?;
    let open = ["outage:customChannels", "outage:globalProbesDisconnected"];
    assert_eq!(server.has_open("pd").await?, open);

    delete(&pool, DELETE_PROBE, eu).await?;
    server
        .change(r#"DELETE FROM "CustomNotificationChannel""#)
        .await?;
    let look = server
        .looks_as(10, &EveryFeature, |read| {
            SubjectSignals::of_sending(read.sending)
        })
        .await?;
    assert_eq!(look, Look::default());
    assert_eq!(server.has_open("pd").await?, open);

    // Read again, both are.
    let look = server.looks(15).await?;
    assert_eq!(look.destinations, [CLOSED, CLOSED].concat());
    assert!(look.pushes.is_empty());
    assert!(server.has_open("pd").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_destination_that_does_not_take_that_it_is_over_is_asked_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    let failing = custom_channel(&pool, "Company app", failing_delivery()).await?;
    server.looks(0).await?;
    delete(&pool, DELETE_CHANNEL, failing).await?;
    *server.pagerduty.lock() = StatusCode::BAD_REQUEST;
    assert_eq!(server.looks(5).await?.destinations, CLOSED);
    assert_eq!(server.has_open("pd").await?, ["outage:customChannels"]);
    assert!(server.has_open("og").await?.is_empty());

    *server.pagerduty.lock() = StatusCode::ACCEPTED;
    assert_eq!(server.looks(10).await?.destinations, ["PagerDuty: resolve"]);
    assert!(server.has_open("pd").await?.is_empty());
    assert_eq!(server.looks(15).await?, Look::default());
    Ok(())
}

/// Earlier versions left an alert open once what it was about was deleted, or worked again without
/// a word of theirs. What they count as failing, or know nothing of, stays.
#[tokio::test]
async fn what_an_earlier_version_left_open_is_closed_at_the_first_look() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool).await?;
    global_probe(&pool, "us-east", "connected", Some(1)).await?;
    set_email_health(
        &pool,
        json!({"email": {"failingSince": "2026-12-16T09:00:00.000Z"}}),
    )
    .await?;
    let told = |told: &str| {
        let at = (server.began - Duration::hours(3)).to_rfc3339();
        json!({"told": told, "toldAt": at, "triedAt": at})
    };
    let open = json!({"openedAt": "2026-12-16T09:00:00.000Z"});
    let state = json!({
        "email": told("failing"),
        "globalProbesDisconnected": {"told": "working"},
        "destinations": {"pd": {
            "outage:email": open,
            // Its probe was deleted, and the version before forgot of it.
            "outage:globalProbesDisconnected": open,
            // The last channel of it was deleted.
            "outage:customChannels": open,
            // Of a version after this one.
            "outage:somethingNew": open,
            // A finding of OneUptime Health that closed long ago.
            "self-heartbeat-not-taken": open,
        }},
    });
    server
        .change_to(
            r#"UPDATE "GlobalConfig" SET "serverAlertState" = $1::jsonb"#,
            &state.to_string(),
        )
        .await?;

    // The custom channels are read as active, and there is none.
    let look = server.looks(0).await?;
    assert_eq!(look.destinations, ["PagerDuty: resolve"; 3]);
    assert!(look.pushes.is_empty());
    assert_eq!(
        server.has_open("pd").await?,
        ["outage:email", "outage:somethingNew"]
    );
    assert_eq!(server.looks(5).await?, Look::default());
    Ok(())
}

/// An alert that opened without the on-call policy it should start does not count as told, so no
/// message says that it is over either: it is closed all the same, and not while the thing fails.
#[tokio::test]
async fn an_alert_that_opened_without_all_it_needs_is_closed_once_it_is_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::with_project(&pool, Project::without_its_policy()).await?;
    // Nobody else hears of it: no other destination, no push and no email.
    server
        .change(
            r#"UPDATE "GlobalConfig"
               SET "serverAlertDestinations" = jsonb_build_array("serverAlertDestinations"::jsonb -> 3)::text,
                   "disablePushNotifications" = TRUE, "smtpHost" = NULL"#,
        )
        .await?;
    let failing = custom_channel(&pool, "Company app", failing_delivery()).await?;
    assert_eq!(server.looks(0).await?.destinations, ["project: opened"]);
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["customChannels"]["told"], "working", "{state}");
    assert_eq!(server.looks(5).await?, Look::default());
    assert_eq!(server.has_open("project").await?, ["outage:customChannels"]);

    delete(&pool, DELETE_CHANNEL, failing).await?;
    assert_eq!(server.looks(10).await?.destinations, ["project: resolved"]);
    assert!(server.has_open("project").await?.is_empty());
    Ok(())
}
