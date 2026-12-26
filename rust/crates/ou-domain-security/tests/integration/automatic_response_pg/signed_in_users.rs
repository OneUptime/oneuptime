//! Whose use of an address keeps a policy from blocking it: that of a signed-in user, under every
//! name their requests hold it by (#18760), and for guessed passwords only what came before the
//! failed sign-ins (#18761).

use super::*;
use chrono::DateTime;
use ou_domain_platform::security_signals::matched_events::{read_matched_events, MatchedEvents};
use ou_security::log_parsers::client_address_trust::span_address_attributes;

impl World {
    /// A sign-in from `address` as the identity provider stored it, and as a detection of it
    /// keeps it.
    async fn sign_in(
        &self,
        address: &str,
        user: &str,
        status: &str,
        at: DateTime<Utc>,
    ) -> TestResult<Value> {
        let event = json!({
            "projectId": self.project,
            "time": format_clickhouse_datetime64(at),
            "eventUid": Uuid::new_v4(),
            "classUid": 3002,
            "className": "Authentication",
            "statusName": status,
            "principalUser": user,
            "principalIp": address,
            "retentionDate": format_clickhouse_datetime(at + ChronoDuration::days(60)),
            "createdAt": format_clickhouse_datetime(at),
        });
        self.ch
            .insert_json_each_row_bytes("SecurityEventItemV1", event.to_string().as_bytes())
            .await?;
        Ok(json!({
            "eventUid": event["eventUid"],
            "time": at.to_rfc3339(),
            "className": "Authentication",
            "statusName": status,
            "principalUser": user,
            "principalIp": address,
            "attributes": { "oneuptime.request.client_address_trust": "peer" },
        }))
    }

    /// `failed` sign-ins of different people from `address`, `minutes_ago`, and then one of `user`
    /// that works, if any; as a detection of them keeps them.
    async fn guesses(
        &self,
        address: &str,
        (failed, user): (i64, Option<&str>),
        minutes_ago: i64,
    ) -> TestResult<Value> {
        let began = Utc::now() - ChronoDuration::minutes(minutes_ago);
        let mut kept = Vec::new();
        for index in 0..failed {
            let at = began + ChronoDuration::seconds(index);
            let account = format!("account-{index}@example.com");
            kept.push(self.sign_in(address, &account, "Failure", at).await?);
        }
        if let Some(user) = user {
            let at = began + ChronoDuration::seconds(failed);
            kept.push(self.sign_in(address, user, "Success", at).await?);
        }
        Ok(Value::Array(kept))
    }

    /// A request of `user`, `minutes_ago`, and what it records of where it came from.
    async fn request_of(&self, user: &str, recorded: Value, minutes_ago: i64) -> TestResult {
        let time = Utc::now() - ChronoDuration::minutes(minutes_ago);
        let mut attributes = recorded;
        attributes["enduser.id"] = json!(user);
        let row = json!({
            "projectId": self.project,
            "primaryEntityId": self.project,
            "startTime": format_clickhouse_datetime64(time),
            "endTime": format_clickhouse_datetime64(time),
            "traceId": Uuid::new_v4().simple().to_string(),
            "kind": "SPAN_KIND_SERVER",
            "attributes": attributes,
            "_id": Uuid::now_v7(),
            "createdAt": format_clickhouse_datetime(time),
            "retentionDate": format_clickhouse_datetime(time + ChronoDuration::days(60)),
        });
        self.ch
            .insert_json_each_row_bytes("SpanItemV3", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }

    /// The policy decides about guessed passwords, as `kept` tells of them, and what it recorded.
    async fn decide_about(&self, policy: Uuid, address: &str, kept: Value) -> TestResult<Action> {
        let detection = self.detection(address, &["T1110"], kept).await?;
        self.decide(policy, detection, address).await?;
        let actions = self.actions(policy).await?;
        let last = actions.into_iter().rfind(|action| action.value == address);
        Ok(last.ok_or("the policy recorded what it did")?)
    }
}

const WEEK: i64 = 7 * 24 * 60;

/// A sign-in that ends failed ones from an address nobody used before is not one of a signed-in
/// user: the address is blocked for an hour, whatever the session did since, and a trial run
/// counts it. An address somebody signed in from or worked from last week is left alone, and the
/// case says who.
#[tokio::test]
async fn a_guessed_password_blocks_its_address_unless_somebody_used_it_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let on = w.policy("PasswordGuessing", "On").await?;
    let trial = w.policy("Custom", "TrialRun").await?;
    let session = |address: &str| json!({ "network.peer.address": address });

    let new = "198.51.100.90";
    let guessed = (5, Some("victor@example.com"));
    let kept = w.guesses(new, guessed, 6).await?;
    w.request_of("victor@example.com", session(new), 3).await?;
    // The trial run decides first: what is blocked already is not decided about again.
    let would = w.decide_about(trial, new, kept.clone()).await?;
    let live = w.decide_about(on, new, kept).await?;
    for action in [&live, &would] {
        assert_eq!(action.outcome, "Blocked", "{action:?}");
        assert_eq!(action.duration.as_deref(), Some("OneHour"));
        assert_eq!(action.detail, None);
    }
    assert!(live.run.is_some() && would.is_trial_run);

    let office = "198.51.100.91";
    w.guesses(office, (0, Some("mia@example.com")), WEEK)
        .await?;
    let home = "198.51.100.92";
    w.request_of("noor@example.com", session(home), WEEK)
        .await?;
    for (address, who) in [
        (
            office,
            "mia@example.com signing in through your identity provider",
        ),
        (home, "noor@example.com on your app's requests"),
    ] {
        let kept = w.guesses(address, guessed, 6).await?;
        let spared = w.decide_about(on, address, kept).await?;
        assert_eq!(spared.outcome, "SparedSignedIn", "{spared:?}");
        let detail = spared.detail.unwrap_or_default();
        assert!(detail.contains(who), "{detail}");
        assert!(!detail.contains("victor"), "{detail}");
        let lines = w.lines().await?;
        assert!(lines.iter().any(|line| line.contains(who)), "{lines:?}");
    }
    Ok(())
}

/// Of somebody seen from an address only since the failed sign-ins from it began, OneUptime cannot
/// tell whether they work there: the address is left for a person, who hears of whom. Once a
/// password was guessed, the address is blocked all the same, and the case says so.
#[tokio::test]
async fn what_cannot_be_told_keeps_no_guessed_password_from_blocking() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let on = w.policy("PasswordGuessing", "On").await?;

    // Three failed, so whoever signed in then may as well be at home there.
    let few = "198.51.100.93";
    let kept = w.guesses(few, (3, Some("omar@example.com")), 6).await?;
    let spared = w.decide_about(on, few, kept).await?;
    assert_eq!(spared.outcome, "SparedCannotTell", "{spared:?}");
    assert_eq!(
        spared.detail.as_deref(),
        Some("A signed-in user was seen from 198.51.100.93 only after the failed sign-ins from it began (omar@example.com), so OneUptime cannot tell whether they work from there. It is left for a person.")
    );

    // The app records whose its requests are, and not where they came from.
    w.request_of("jane@example.com", json!({ "url.path": "/" }), 90)
        .await?;
    let silent = "198.51.100.94";
    let kept = w.guesses(silent, (6, None), 6).await?;
    let spared = w.decide_about(on, silent, kept).await?;
    assert_eq!(spared.outcome, "SparedCannotTell", "{spared:?}");
    let detail = spared.detail.unwrap_or_default();
    assert!(
        detail.starts_with(
            "The requests of your app's signed-in users hold no client address, so OneUptime cannot tell whether one of them used 198.51.100.94."
        ),
        "{detail}"
    );
    let guessed = "198.51.100.95";
    let kept = w
        .guesses(guessed, (6, Some("victor@example.com")), 6)
        .await?;
    let blocked = w.decide_about(on, guessed, kept).await?;
    assert_eq!(blocked.outcome, "Blocked", "{blocked:?}");
    assert!(blocked.run.is_some());
    assert_eq!(
        blocked.detail.as_deref(),
        Some("A sign-in from 198.51.100.95 worked after failed ones (victor@example.com), so the policy blocks it, though OneUptime could not tell whether a signed-in user used it before.")
    );
    let lines = w.lines().await?;
    assert!(
        lines.iter().any(|line| line.starts_with(
            "⚠️ A sign-in from `198.51.100.95` worked after failed ones: victor@example.com."
        )),
        "{lines:?}"
    );
    Ok(())
}

/// An address a password was guessed from before, which a policy acted on, is blocked when it
/// comes again: that sign-in and what followed it are of the guessing. When a person lifted the
/// block or a signed-in user was seen, they are of somebody who works there.
#[tokio::test]
async fn an_address_that_guessed_before_is_blocked_again_unless_its_block_was_lifted() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let on = w.policy("PasswordGuessing", "On").await?;
    let days_ago = 3 * 24 * 60;
    for (address, was_lifted) in [("198.51.100.96", false), ("198.51.100.97", true)] {
        let guessed = (5, Some("victor@example.com"));
        w.guesses(address, guessed, days_ago).await?;
        let block = w.block(address, days_ago).await?;
        sqlx::query(
            r#"UPDATE "SecurityBlock" SET "state" = $2, "expiresAt" = "createdAt" + INTERVAL '1 day'
               WHERE "_id" = $1"#,
        )
        .bind(block)
        .bind(if was_lifted { "Lifted" } else { "Expired" })
        .execute(&w.pool)
        .await?;
        let made = ("Blocked", false, days_ago);
        w.action(on, address, made, (Some(block), None)).await?;
        // The session it opened, and once the block ended the same account from there again.
        let from = |address: &str| json!({ "client.address": address });
        w.request_of("victor@example.com", from(address), days_ago - 1)
            .await?;
        w.request_of("victor@example.com", from(address), 24 * 60)
            .await?;

        let kept = w.guesses(address, guessed, 6).await?;
        let action = w.decide_about(on, address, kept).await?;
        if was_lifted {
            assert_eq!(action.outcome, "SparedSignedIn", "{action:?}");
            let detail = action.detail.unwrap_or_default();
            assert!(detail.contains("victor@example.com"), "{detail}");
        } else {
            assert_eq!(action.outcome, "Blocked", "{action:?}");
            assert_eq!(action.prior_block_count, Some(1));
        }
    }
    Ok(())
}

/// A signed-in user's address is left alone under each name an app's spans hold it by, alone or
/// before the balancers a header names, and the case says who used it.
#[tokio::test]
async fn an_address_is_left_alone_under_each_name_a_signed_in_users_request_holds_it_by(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let names = span_address_attributes();
    let mut asked = Vec::new();
    for (index, name) in names.all().into_iter().enumerate() {
        let address = format!("198.51.100.{}", 100 + index);
        let user = format!("user-{index}@example.com");
        let value = if names.forwarded.contains(&name) {
            format!("for={address};proto=https, for=10.0.0.9")
        } else if names.forwarded_for.contains(&name) {
            format!("{address}, 10.0.0.9")
        } else {
            address.clone()
        };
        w.request_of(&user, json!({ name: value }), 3 * 24 * 60)
            .await?;
        asked.push((name, address, user));
    }
    for (name, address, user) in asked {
        let spared = w
            .decide_about(policy, &address, kept_from(&address))
            .await?;
        assert_eq!(spared.outcome, "SparedSignedIn", "{name}: {spared:?}");
        let detail = spared.detail.unwrap_or_default();
        assert!(detail.contains(&user), "{name}: {detail}");
        let lines = w.lines().await?;
        assert!(
            lines
                .iter()
                .any(|line| line.contains(&address) && line.contains(&user)),
            "{name}: {lines:?}"
        );
    }
    assert!(w.runs().await?.is_empty());
    Ok(())
}

/// What whoever guessed a password does from a blocked address lifts no block. A sign-in of
/// somebody else, that no failed ones came before, does.
#[tokio::test]
async fn a_guessed_password_lifts_no_block_and_somebody_elses_sign_in_does() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let on = w.policy("PasswordGuessing", "On").await?;
    let address = "198.51.100.98";
    w.guesses(address, (5, Some("victor@example.com")), 65)
        .await?;
    let block = w.block(address, 60).await?;
    w.action(on, address, ("Blocked", false, 60), (Some(block), None))
        .await?;
    let session = json!({ "http.request.header.x-forwarded-for": format!("{address}, 10.0.0.9") });
    w.request_of("victor@example.com", session, 20).await?;
    w.guesses(address, (0, Some("victor@example.com")), 15)
        .await?;
    let state = || {
        let sql = r#"SELECT "state" FROM "SecurityBlock" WHERE "_id" = $1"#;
        sqlx::query_scalar::<_, String>(sql)
            .bind(block)
            .fetch_one(&w.pool)
    };
    let lift = "SecurityAutomaticResponse:LiftOnDoubt";
    w.run(lift, json!({})).await?;
    assert_eq!(state().await?, "Active");

    w.guesses(address, (0, Some("mia@example.com")), 5).await?;
    w.run(lift, json!({})).await?;
    assert_eq!(state().await?, "Lifted");
    let doubt: Option<String> = sqlx::query_scalar(
        r#"SELECT "doubtDetail" FROM "SecurityAutomaticResponseAction" WHERE "value" = $1"#,
    )
    .bind(address)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(
        doubt.as_deref(),
        Some("A signed-in user was seen from 198.51.100.98 after the policy acted on it: mia@example.com.")
    );
    Ok(())
}

/// A decision takes along when the first event of its own firing happened: a detection that is
/// made again keeps the events of its first.
#[tokio::test]
async fn a_decision_knows_when_the_events_of_its_firing_began() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    w.policy("PasswordGuessing", "TrialRun").await?;
    for minutes_ago in [90, 6] {
        let kept = w
            .guesses(ATTACKER, (5, Some("victor@example.com")), minutes_ago)
            .await?;
        let matched: Option<MatchedEvents> =
            read_matched_events(Some(&json!({ "events": kept, "outcomes": {} })));
        let signal = SecurityDetectionSignal {
            project_id: w.project,
            source: "Detection Rule".to_string(),
            fingerprint: format!("rule:guessing:{ATTACKER}"),
            title: "Password guessing".to_string(),
            severity: "High".to_string(),
            event_count: 6,
            group_value: Some(ATTACKER.to_string()),
            mitre_techniques: vec!["T1110.001".to_string()],
            matched_events: matched,
            seen_at: Utc::now(),
            ..SecurityDetectionSignal::default()
        };
        record_detections(&w.deps, vec![signal]).await;
        let decisions = w.queued(DECIDE_JOB).await?;
        assert_eq!(decisions.len(), 1, "{decisions:?}");
        let job = DecideJob::read(&decisions[0]["data"]).ok_or("a decision")?;
        let began = job.first_event_at.ok_or("when it began")?;
        let expected = Utc::now() - ChronoDuration::minutes(minutes_ago);
        assert!(
            (expected - began).num_seconds().abs() < 60,
            "{began} for {expected}"
        );
    }
    Ok(())
}
