//! Whom a run sends the collected emails to, and what it leaves out (#17628).

use super::subscribed::TestResult;
use super::*;
use crate::test_helpers::CapturedEmails;

const CREATED: &str = "Send incident created notification when I am the owner of the incident";
const RESOLVED: &str =
    "Send incident state changed notification when I am the owner of the incident";

/// Owners in one project of whom notifications are held back, and a job whose minutes are the
/// test's.
struct Storm {
    pool: PgPool,
    deps: ExecutorDeps,
    emails: CapturedEmails,
    project: String,
    team: String,
    started: DateTime<Utc>,
}

impl Storm {
    async fn begins(pool: &PgPool) -> TestResult<Self> {
        let project = seed_row(pool, "", "Project", json!({ "name": "Shop" })).await?;
        let team = seed_row(pool, &project, "Team", json!({ "name": "Owners" })).await?;
        let (mail, emails) = capture_mail_service(pool, false);
        Ok(Self {
            pool: pool.clone(),
            deps: test_deps(pool.clone()).with_mail_service(mail),
            emails,
            project,
            team,
            started: Utc
                .with_ymd_and_hms(2026, 9, 3, 12, 0, 0)
                .single()
                .ok_or("a time")?,
        })
    }

    /// Somebody whose emails of both kinds are on; their address is `person-3@example.com`.
    async fn owner(&self, number: i64) -> TestResult<String> {
        let address = format!("person-{number}@example.com");
        let user = json!({ "name": "Owner", "email": address });
        let user = seed_row(&self.pool, "", "User", user).await?;
        for (table, mut row) in [
            (
                "TeamMember",
                json!({ "teamId": self.team, "hasAcceptedInvitation": true }),
            ),
            (
                "UserEmail",
                json!({ "email": address, "verificationCode": "1", "isVerified": true }),
            ),
            (
                "UserNotificationSetting",
                json!({ "eventType": CREATED, "alertByEmail": true }),
            ),
            (
                "UserNotificationSetting",
                json!({ "eventType": RESOLVED, "alertByEmail": true }),
            ),
        ] {
            row["userId"] = json!(user);
            seed_row(&self.pool, &self.project, table, row).await?;
        }
        Ok(user)
    }

    /// `seconds` after the storm began, a notification to an owner is held back.
    async fn held_back(&self, seconds: i64, event: &str, number: i64, user: &str) -> TestResult {
        let row = json!({
            "userId": user,
            "toEmail": format!("person-{number}@example.com"),
            "eventType": event,
            "rollupCategory": "incidents",
            "subject": event,
            "createdAt": self.started + ChronoDuration::seconds(seconds),
        });
        let table = "UserNotificationEmailRollupItem";
        seed_row(&self.pool, &self.project, table, row).await?;
        Ok(())
    }

    /// The run of a minute of the storm: to whom it sent what, and why it failed.
    async fn run(&self, minute: i64) -> TestResult<(Vec<(String, String)>, Option<String>)> {
        let report = CronRunReport::new();
        let now = self.started + ChronoDuration::minutes(minute);
        flush_rollups_due_at(&self.deps, &JobDeadline::none(), &report, now).await?;
        let sent = std::mem::take(&mut *self.emails.lock().await);
        let sent = sent.into_iter().map(|(to, subject, _)| (to, subject));
        let failure = report.into_failure().map(|failure| failure.to_string());
        Ok((sent.collect(), failure))
    }

    async fn still_held_back(&self) -> TestResult<i64> {
        let count =
            r#"SELECT COUNT(*) FROM "UserNotificationEmailRollupItem" WHERE "sentAt" IS NULL"#;
        Ok(sqlx::query_scalar(count).fetch_one(&self.pool).await?)
    }
}

/// More people than one run serves, and all of them busy: those a run left out come first in the
/// next one.
#[tokio::test]
async fn whoever_a_run_leaves_out_comes_first_in_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let left_out = 5;
    let people = EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK + left_out;
    let mut users = Vec::new();
    for number in 0..people {
        let user = storm.owner(number).await?;
        storm.held_back(number, CREATED, number, &user).await?;
        users.push(user);
    }
    let address = |number: i64| format!("person-{number}@example.com");
    let to = |sent: Vec<(String, String)>| -> Vec<String> {
        sent.into_iter().map(|(to, _)| to).collect()
    };

    let (sent, _) = storm.run(10).await?;
    let first: Vec<String> = (0..EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK)
        .map(address)
        .collect();
    assert_eq!(to(sent), first);

    // Everybody who had an email has more waiting than went into it, from before the others'.
    for (number, user) in (0..EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK).zip(&users) {
        storm.held_back(-60, RESOLVED, number, user).await?;
    }
    let (sent, _) = storm.run(11).await?;
    let second: Vec<String> = (EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK..people)
        .map(address)
        .collect();
    assert_eq!(to(sent), second, "one email in five minutes to anybody");

    // And in the next five minutes they are the first again.
    let (sent, failure) = storm.run(15).await?;
    let mut again = to(sent);
    again.sort();
    let mut expected = first;
    expected.sort();
    assert_eq!((again, failure), (expected, None));
    assert_eq!(storm.still_held_back().await?, 0);
    Ok(())
}

/// The emails of an event that were turned off while they were held back are left out, also when
/// they were the last ones that were on.
#[tokio::test]
async fn what_was_turned_off_meanwhile_is_left_out() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    let turn_off = |event: &'static str| {
        sqlx::query(
            r#"UPDATE "UserNotificationSetting" SET "alertByEmail" = FALSE WHERE "eventType" = $1"#,
        )
        .bind(event)
        .execute(&pool)
    };

    storm.held_back(0, CREATED, 1, &user).await?;
    storm.held_back(1, RESOLVED, 1, &user).await?;
    turn_off(RESOLVED).await?;
    let (sent, _) = storm.run(6).await?;
    let only_created = format!("[Shop] 1 notification: {CREATED}");
    assert_eq!(sent, [("person-1@example.com".to_owned(), only_created)]);

    storm.held_back(400, CREATED, 1, &user).await?;
    turn_off(CREATED).await?;
    let (sent, failure) = storm.run(12).await?;
    assert_eq!((sent, failure), (Vec::new(), None));
    assert_eq!(storm.still_held_back().await?, 0, "it is not sent later");
    let ended: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserNotificationEmailRollupBatch"
           ORDER BY "claimEpochStartsAt""#,
    )
    .fetch_all(&pool)
    .await?;
    let ended: Vec<(&str, &str)> = ended
        .iter()
        .map(|(status, message)| (status.as_str(), message.as_str()))
        .collect();
    assert_eq!(
        ended,
        [
            ("Sent", "Rollup digest email sent."),
            (
                "Skipped",
                "The user has turned the emails of these notifications off."
            ),
        ]
    );
    Ok(())
}

/// When the database cannot say whether somebody still gets their emails, these wait for the
/// next run.
#[tokio::test]
async fn nothing_is_lost_when_a_read_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    let asked_of = [
        "TeamMember",
        "UserEmail",
        "UserNotificationSetting",
        "Project",
    ];
    for (table, minute) in asked_of.into_iter().zip((0..).step_by(10)) {
        storm.held_back(minute * 60, CREATED, 1, &user).await?;
        let rename = |from: &str, to: &str| {
            sqlx::AssertSqlSafe(format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#))
        };
        sqlx::query(rename(table, "NotReadable"))
            .execute(&pool)
            .await?;
        let (sent, failure) = storm.run(minute + 6).await?;
        assert!(sent.is_empty(), "{table}: {sent:?}");
        let failure = failure.ok_or("the run says that it failed")?;
        assert!(failure.contains("1 of 1 recipients failed"), "{failure}");
        assert_eq!(storm.still_held_back().await?, 1, "{table}");

        sqlx::query(rename("NotReadable", table))
            .execute(&pool)
            .await?;
        let (sent, failure) = storm.run(minute + 7).await?;
        assert_eq!((sent.len(), failure), (1, None), "{table}");
        assert_eq!(storm.still_held_back().await?, 0, "{table}");
    }
    Ok(())
}
