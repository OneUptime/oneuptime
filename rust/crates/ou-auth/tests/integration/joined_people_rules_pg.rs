//! The notification rules somebody has after joining a project, and what the migration of #17130
//! makes of the rules an earlier server gave them.

use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_auth::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method_with_options, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MIGRATION: &str = include_str!(
    "../../../ou-db-pg/migrations/1809355000000-NotificationRulesNameTheirSeverity.sql"
);

const NOTES_WHO_JOINED: &str =
    include_str!("../../../ou-db-pg/migrations/1809358590000-NoteWhoJoinedWhileAChannelWasOff.sql");

const INCIDENT: &str = "When incident on-call policy is executed";
const INCIDENT_EPISODE: &str = "When incident episode on-call policy is executed";
const ALERT: &str = "When alert on-call policy is executed";
const ALERT_EPISODE: &str = "When alert episode on-call policy is executed";
const ON_CALL: &str = "When user goes on call";
const OFF_CALL: &str = "When user goes off call";
const NO_SEVERITY: &str = "no severity";
const SWITCHED_OFF: &str = "switched off";

/// A rule as the person sees it: its type, its severity, the way it reaches them, its wait, and
/// for a push how loud it is and how often it repeats.
pub(super) type Rule = (String, String, String, i32, String, i32);

fn rule(kind: &str, severity: &str, way: &str, wait: i32) -> Rule {
    let (kind, severity, way) = (kind.to_string(), severity.to_string(), way.to_string());
    (kind, severity, way, wait, "Critical".to_string(), 0)
}

/// `way` after `wait` minutes in every severity [`Project::new`] makes.
pub(super) fn in_every_severity(way: &str, wait: i32) -> Vec<Rule> {
    let mut rules = Vec::new();
    for (kinds, severities) in [
        ([INCIDENT, INCIDENT_EPISODE], ["Critical", "Minor"]),
        ([ALERT, ALERT_EPISODE], ["High", "Low"]),
    ] {
        for kind in kinds {
            rules.extend(severities.map(|severity| rule(kind, severity, way, wait)));
        }
    }
    rules
}

pub(super) fn shifts(way: &str) -> Vec<Rule> {
    [ON_CALL, OFF_CALL]
        .map(|kind| rule(kind, NO_SEVERITY, way, 0))
        .to_vec()
}

pub(super) fn all(rules: impl IntoIterator<Item = Vec<Rule>>) -> Vec<Rule> {
    let mut rules = rules.into_iter().flatten().collect::<Vec<_>>();
    rules.sort();
    rules
}

pub(super) struct Project {
    pool: PgPool,
    pub(super) id: Uuid,
}

impl Project {
    /// A project with two severities of each kind and one of each that was deleted.
    pub(super) async fn new(pool: &PgPool, ladder: Option<Value>) -> TestResult<Self> {
        let project = Self::without_severities(pool, ladder).await?;
        for (table, names) in [
            ("IncidentSeverity", ["Critical", "Minor", "Deleted"]),
            ("AlertSeverity", ["High", "Low", "Deleted"]),
        ] {
            for name in names {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "color", "order", "deletedAt")
                       VALUES (1, $1, $2, $3, '#dc2626', 1, CASE WHEN $2 = 'Deleted' THEN now() END)"#
                )))
                .bind(project.id)
                .bind(name)
                .bind(format!("{name}-{}", Uuid::new_v4()))
                .execute(pool)
                .await?;
            }
        }
        Ok(project)
    }

    async fn without_severities(pool: &PgPool, ladder: Option<Value>) -> TestResult<Self> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "defaultPagingLadder")
               VALUES ($1, 1, 'Acme', $2, $3)"#,
        )
        .bind(id)
        .bind(format!("acme-{id}"))
        .bind(ladder)
        .execute(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            id,
        })
    }

    pub(super) async fn account(&self, email: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "User" ("version", "name", "email", "slug", "isEmailVerified")
               VALUES (1, 'Somebody', $1, $2, true) RETURNING "_id""#,
        )
        .bind(email)
        .bind(format!("person-{}", Uuid::new_v4()))
        .fetch_one(&self.pool)
        .await?)
    }

    async fn joined(&self, email: &str) -> TestResult<Uuid> {
        let person = self.account(email).await?;
        seed_default_notification_settings_for_user(&self.pool, self.id, person).await?;
        Ok(person)
    }

    async fn address(&self, person: Uuid, email: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "isVerified", "verificationCode")
               VALUES (1, $1, $2, $3, true, '') RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(person)
        .bind(email)
        .fetch_one(&self.pool)
        .await?)
    }

    pub(super) async fn phone(
        &self,
        person: Uuid,
        token: &str,
        name: Option<&str>,
    ) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
               VALUES (1, $1, $2, $3, 'iOS', $4, true) RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(person)
        .bind(token)
        .bind(name)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Somebody who joined on an earlier server: the account's address and four rules of it that
    /// name no severity.
    async fn joined_earlier(&self, email: &str) -> TestResult<(Uuid, Uuid)> {
        let person = self.account(email).await?;
        let address = self.address(person, email).await?;
        for kind in [INCIDENT, INCIDENT_EPISODE, ALERT, ALERT_EPISODE] {
            self.give(
                person,
                (kind, NO_SEVERITY),
                ("userEmailId", address),
                0,
                "System",
            )
            .await?;
        }
        Ok((person, address))
    }

    /// One rule in a transaction of its own, `(column, id)` being the way it reaches the person.
    async fn give(
        &self,
        person: Uuid,
        (kind, severity): (&str, &str),
        way: (&str, Uuid),
        wait: i32,
        by: &str,
    ) -> TestResult {
        let mut conn = self.pool.acquire().await?;
        give(&mut conn, self.id, person, (kind, severity), way, wait, by).await
    }

    pub(super) async fn rules(&self, person: Uuid) -> TestResult<Vec<Rule>> {
        let mut rules: Vec<Rule> = sqlx::query_as(
            r#"SELECT rule."ruleType"::text, COALESCE(incident."name", alert."name", $3)::text,
                      CASE WHEN rule."isOptOut" THEN $4
                           ELSE COALESCE(email."email", phone."deviceToken", channel."name") END::text,
                      rule."notifyAfterMinutes", rule."pushNotificationLevel"::text,
                      rule."repeatEveryMinutes"
               FROM "UserNotificationRule" AS rule
               LEFT JOIN "IncidentSeverity" AS incident ON incident."_id" = rule."incidentSeverityId"
               LEFT JOIN "AlertSeverity" AS alert ON alert."_id" = rule."alertSeverityId"
               LEFT JOIN "UserEmail" AS email ON email."_id" = rule."userEmailId"
               LEFT JOIN "UserPush" AS phone ON phone."_id" = rule."userPushId"
               LEFT JOIN "CustomNotificationChannel" AS channel
                      ON channel."_id" = rule."customNotificationChannelId"
               WHERE rule."projectId" = $1 AND rule."userId" = $2 AND rule."deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .bind(person)
        .bind(NO_SEVERITY)
        .bind(SWITCHED_OFF)
        .fetch_all(&self.pool)
        .await?;
        rules.sort();
        Ok(rules)
    }
}

async fn give(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    person: Uuid,
    (kind, severity): (&str, &str),
    (column, way): (&str, Uuid),
    wait: i32,
    by: &str,
) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
               "incidentSeverityId", "alertSeverityId", "{column}", "notifyAfterMinutes",
               "createdByActorType")
           VALUES (1, $1, $2, $3,
                   (SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 AND "name" = $4),
                   (SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $1 AND "name" = $4),
                   $5, $6, $7)"#
    )))
    .bind(project)
    .bind(person)
    .bind(kind)
    .bind(severity)
    .bind(way)
    .bind(wait)
    .bind(by)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn channel_paging_everyone(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "CustomNotificationChannel" ("version", "name", "secret", "isEnabled", "pageEveryoneByDefault", "addedToEveryonesRulesAt")
           VALUES (1, $1, 'secret', true, true, now()) RETURNING "_id""#,
    )
    .bind(name)
    .fetch_one(pool)
    .await?)
}

/// Turns a channel off, and has people pick it themselves unless `pages_everyone`.
async fn turn_off(pool: &PgPool, channel: Uuid, pages_everyone: bool) -> TestResult {
    sqlx::query(
        r#"UPDATE "CustomNotificationChannel"
           SET "isEnabled" = false, "pageEveryoneByDefault" = $2, "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(channel)
    .bind(pages_everyone)
    .execute(pool)
    .await?;
    Ok(())
}

/// Who waits for which channel to be on again: the channel, the project and the person.
async fn waiting_for_channels(pool: &PgPool) -> TestResult<Vec<(Uuid, Uuid, Uuid)>> {
    Ok(sqlx::query_as(
        r#"SELECT "channel_id", "project_id", "user_id" FROM "ou_joined_while_channel_off""#,
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn somebody_who_joins_has_a_rule_in_every_severity() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let acme = Project::new(&pool, None).await?;
    let ann = acme.joined("ann@example.com").await?;
    let expected = all([
        in_every_severity("ann@example.com", 0),
        shifts("ann@example.com"),
    ]);
    assert_eq!(acme.rules(ann).await?, expected);

    // She joins a second team while a sign-in finds her invitation accepted: no rule comes twice.
    let (first, second) = tokio::join!(
        seed_default_notification_settings_for_user(&pool, acme.id, ann),
        seed_default_notification_settings_for_user(&pool, acme.id, ann)
    );
    assert_eq!((first?, second?), (0, 0));
    assert_eq!(acme.rules(ann).await?, expected);
    let ben = acme.account("ben@example.com").await?;
    let (first, second) = tokio::join!(
        seed_default_notification_settings_for_user(&pool, acme.id, ben),
        seed_default_notification_settings_for_user(&pool, acme.id, ben)
    );
    assert_eq!(first? + second?, 55);
    assert_eq!(acme.rules(ben).await?.len(), expected.len());

    // The project's default ladder says when an address is emailed, or that it is not.
    let later = Project::new(
        &pool,
        Some(json!([
            { "channel": "Push", "notifyAfterMinutes": 0 },
            { "channel": "Email", "notifyAfterMinutes": 5 },
            { "channel": "Email", "notifyAfterMinutes": 30 },
        ])),
    )
    .await?;
    let cem = later.joined("cem@example.com").await?;
    assert_eq!(
        later.rules(cem).await?,
        all([
            in_every_severity("cem@example.com", 5),
            in_every_severity("cem@example.com", 30),
            shifts("cem@example.com"),
        ])
    );
    let by_phone = Project::new(
        &pool,
        Some(json!([{ "channel": "Push", "notifyAfterMinutes": 0 }])),
    )
    .await?;
    let dan = by_phone.joined("dan@example.com").await?;
    assert_eq!(by_phone.rules(dan).await?, all([shifts("dan@example.com")]));

    // A custom channel that pages everyone pages who joins after it was added as well.
    channel_paging_everyone(&pool, "Pager bridge").await?;
    let eve = acme.joined("eve@example.com").await?;
    assert_eq!(
        acme.rules(eve).await?,
        all([
            in_every_severity("eve@example.com", 0),
            shifts("eve@example.com"),
            in_every_severity("Pager bridge", 0),
            shifts("Pager bridge"),
        ])
    );
    Ok(())
}

#[tokio::test]
async fn the_rules_of_an_earlier_server_get_one_for_each_severity() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Project::new(&pool, None).await?;
    let mut expected = Vec::new();

    // Added a second address, which was given a rule in every severity, one after the other.
    let (ann, _) = acme.joined_earlier("ann@example.com").await?;
    let second = acme.address(ann, "ann.second@example.com").await?;
    for (kind, severity, ..) in in_every_severity("", 0) {
        let way = ("userEmailId", second);
        acme.give(ann, (&kind, &severity), way, 0, "System").await?;
    }
    expected.push((
        &acme,
        ann,
        all([
            in_every_severity("ann@example.com", 0),
            in_every_severity("ann.second@example.com", 0),
        ]),
    ));

    // Switched minor incidents off.
    let (ben, address) = acme.joined_earlier("ben@example.com").await?;
    acme.give(
        ben,
        (INCIDENT, "Minor"),
        ("userEmailId", address),
        0,
        "User",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "UserNotificationRule" SET "isOptOut" = true, "userEmailId" = NULL
           WHERE "userId" = $1 AND "createdByActorType" = 'User'"#,
    )
    .bind(ben)
    .execute(&pool)
    .await?;
    let mut kept = in_every_severity("ben@example.com", 0);
    kept.retain(|(kind, severity, ..)| (kind.as_str(), severity.as_str()) != (INCIDENT, "Minor"));
    kept.push(rule(INCIDENT, "Minor", SWITCHED_OFF, 0));
    expected.push((&acme, ben, all([kept])));

    // Added only the later step of critical incidents, and one at once for high alerts.
    let (cem, address) = acme.joined_earlier("cem@example.com").await?;
    let way = ("userEmailId", address);
    acme.give(cem, (INCIDENT, "Critical"), way, 30, "User")
        .await?;
    acme.give(cem, (ALERT, "High"), way, 0, "User").await?;
    expected.push((
        &acme,
        cem,
        all([
            in_every_severity("cem@example.com", 0),
            vec![rule(INCIDENT, "Critical", "cem@example.com", 30)],
        ]),
    ));

    // Saved "How to reach me", which writes every step at one moment.
    let (dan, address) = acme.joined_earlier("dan@example.com").await?;
    let mut saving = pool.begin().await?;
    for (kind, severity, ..) in in_every_severity("", 0) {
        let way = ("userEmailId", address);
        give(
            &mut saving,
            acme.id,
            dan,
            (&kind, &severity),
            way,
            15,
            "System",
        )
        .await?;
    }
    saving.commit().await?;
    expected.push((&acme, dan, all([in_every_severity("dan@example.com", 15)])));

    // Had an assistant save steps, which names the person it did so for.
    let (eli, address) = acme.joined_earlier("eli@example.com").await?;
    acme.give(eli, (ALERT, "Low"), ("userEmailId", address), 10, "System")
        .await?;
    sqlx::query(
        r#"UPDATE "UserNotificationRule" SET "createdByUserId" = "userId"
           WHERE "userId" = $1 AND "alertSeverityId" IS NOT NULL"#,
    )
    .bind(eli)
    .execute(&pool)
    .await?;
    let saved = rule(ALERT, "Low", "eli@example.com", 10);
    expected.push((&acme, eli, vec![saved]));

    // Registered a phone there, which has no name and got no rule.
    let (fay, _) = acme.joined_earlier("fay@example.com").await?;
    acme.phone(fay, "fay-phone", None).await?;
    expected.push((
        &acme,
        fay,
        all([
            in_every_severity("fay@example.com", 0),
            in_every_severity("fay-phone", 0),
        ]),
    ));

    // Has a phone from a server that gave rules, and took them away.
    let gil = acme.account("gil@example.com").await?;
    acme.phone(gil, "gil-phone", Some("Gil's phone")).await?;
    expected.push((&acme, gil, Vec::new()));

    // Wrote a rule without a severity through the API.
    let ida = acme.account("ida@example.com").await?;
    let address = acme.address(ida, "ida@example.com").await?;
    acme.give(
        ida,
        (ALERT, NO_SEVERITY),
        ("userEmailId", address),
        0,
        "User",
    )
    .await?;
    let own = rule(ALERT, NO_SEVERITY, "ida@example.com", 0);
    expected.push((&acme, ida, vec![own]));

    // The project's default ladder has steps for both ways.
    let ladder = json!([
        { "channel": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "Standard", "repeatEveryMinutes": 5 },
        { "channel": "Email", "notifyAfterMinutes": 5 },
        { "channel": "Push", "notifyAfterMinutes": 10 },
    ]);
    let with_default = Project::new(&pool, Some(ladder)).await?;
    let (jo, _) = with_default.joined_earlier("jo@example.com").await?;
    with_default.phone(jo, "jo-phone", None).await?;
    let mut quiet = in_every_severity("jo-phone", 0);
    for rule in &mut quiet {
        (rule.4, rule.5) = ("Standard".to_string(), 5);
    }
    expected.push((
        &with_default,
        jo,
        all([
            in_every_severity("jo@example.com", 5),
            quiet,
            in_every_severity("jo-phone", 10),
        ]),
    ));

    // No severity to page by yet: the rules wait for one.
    let empty = Project::without_severities(&pool, None).await?;
    let (kim, _) = empty.joined_earlier("kim@example.com").await?;
    let waiting = empty.rules(kim).await?;
    assert_eq!(waiting.len(), 4);
    expected.push((&empty, kim, waiting));

    // Run twice, as an interrupted upgrade may: nothing more changes.
    for run in ["first", "second"] {
        sqlx::raw_sql(MIGRATION).execute(&pool).await?;
        for (project, person, rules) in &expected {
            assert_eq!(&project.rules(*person).await?, rules, "after the {run} run");
        }
    }

    // Joined after a custom channel was added to everybody's rules, and was not added to it.
    channel_paging_everyone(&pool, "Pager bridge").await?;
    let (lea, _) = acme.joined_earlier("lea@example.com").await?;
    sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    assert_eq!(
        acme.rules(lea).await?,
        all([
            in_every_severity("lea@example.com", 0),
            in_every_severity("Pager bridge", 0),
        ])
    );
    assert_eq!(acme.rules(ann).await?, expected[0].2);
    Ok(())
}

/// Somebody turned minor incidents and low alerts off, on all four tabs. They stay off when a phone,
/// an address or a channel that pages everyone is added, and when they join a second time. A
/// severity on which a rule pages them beside the opt-out gets the rules of every new way.
#[tokio::test]
async fn a_severity_turned_off_on_purpose_stays_off() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Project::new(&pool, None).await?;
    let ann = acme.joined("ann@example.com").await?;
    for sql in [
        r#"UPDATE "UserNotificationRule" SET "isOptOut" = true, "userEmailId" = NULL
           WHERE "userId" = $1
             AND ("incidentSeverityId" IN (SELECT "_id" FROM "IncidentSeverity" WHERE "name" = 'Minor')
               OR "alertSeverityId" IN (SELECT "_id" FROM "AlertSeverity" WHERE "name" = 'Low'))"#,
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "notifyAfterMinutes", "isOptOut")
           SELECT 1, "projectId", "userId", "ruleType", "incidentSeverityId", 0, true
           FROM "UserNotificationRule"
           WHERE "userId" = $1 AND "ruleType" = 'When incident on-call policy is executed'
             AND "incidentSeverityId" IN (SELECT "_id" FROM "IncidentSeverity" WHERE "name" = 'Critical')"#,
    ] {
        sqlx::query(sql).bind(ann).execute(&pool).await?;
    }
    let of_severities = |way: &str, are_off: bool| {
        let mut rules = in_every_severity(way, 0);
        rules.retain(|(_, severity, ..)| ["Minor", "Low"].contains(&severity.as_str()) == are_off);
        rules
    };
    let mut expected = all([
        of_severities("ann@example.com", false),
        shifts("ann@example.com"),
        of_severities(SWITCHED_OFF, true),
        vec![rule(INCIDENT, "Critical", SWITCHED_OFF, 0)],
    ]);
    assert_eq!(acme.rules(ann).await?, expected);

    let phone = acme.phone(ann, "ann-phone", Some("Ann's phone")).await?;
    let second = acme.address(ann, "ann.second@example.com").await?;
    for (way, method) in [
        ("ann-phone", VerifiedNotificationMethod::Push(phone)),
        (
            "ann.second@example.com",
            VerifiedNotificationMethod::Email(second),
        ),
    ] {
        let added = add_default_notification_rules_for_verified_method_with_options(
            &pool,
            None,
            acme.id,
            ann,
            method,
            DefaultLadderSource::ReadFromProject,
        )
        .await?;
        let rules = all([of_severities(way, false), shifts(way)]);
        assert_eq!(usize::try_from(added)?, rules.len(), "{way}");
        expected = all([expected, rules]);
        assert_eq!(acme.rules(ann).await?, expected, "{way}");
    }

    let added = seed_default_notification_settings_for_user(&pool, acme.id, ann).await?;
    assert_eq!(added, 0);
    assert_eq!(acme.rules(ann).await?, expected);

    // She joins again after a channel that pages everyone was turned on.
    channel_paging_everyone(&pool, "Pager bridge").await?;
    seed_default_notification_settings_for_user(&pool, acme.id, ann).await?;
    let of_channel = [of_severities("Pager bridge", false), shifts("Pager bridge")];
    expected = all([expected, all(of_channel)]);
    assert_eq!(acme.rules(ann).await?, expected);
    Ok(())
}

/// Who joins while a channel that pages everyone is off starts without a step that pages nowhere,
/// and is noted for it once. A channel that people pick themselves waits for nobody.
#[tokio::test]
async fn who_joins_while_a_channel_is_off_waits_for_it() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Project::new(&pool, None).await?;
    let off = channel_paging_everyone(&pool, "Pager bridge").await?;
    turn_off(&pool, off, true).await?;
    let picked = channel_paging_everyone(&pool, "Only for those who pick it").await?;
    turn_off(&pool, picked, false).await?;
    channel_paging_everyone(&pool, "Company app").await?;

    let ann = acme.joined("ann@example.com").await?;
    let expected = all([
        in_every_severity("ann@example.com", 0),
        shifts("ann@example.com"),
        in_every_severity("Company app", 0),
        shifts("Company app"),
    ]);
    // Her invitation to a second team is accepted at the same time, say.
    for _ in 0..2 {
        assert_eq!(acme.rules(ann).await?, expected);
        assert_eq!(waiting_for_channels(&pool).await?, [(off, acme.id, ann)]);
        seed_default_notification_settings_for_user(&pool, acme.id, ann).await?;
    }
    Ok(())
}

/// The release before noted nobody. Of a channel that is off as the server is upgraded, whoever
/// joined after it was last saved is known to have joined while it was off.
#[tokio::test]
async fn an_upgrade_notes_who_joined_while_a_channel_was_off() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Project::new(&pool, None).await?;
    let off = channel_paging_everyone(&pool, "Pager bridge").await?;
    let picked = channel_paging_everyone(&pool, "Only for those who pick it").await?;
    channel_paging_everyone(&pool, "Company app").await?;
    acme.joined("ann@example.com").await?;
    turn_off(&pool, off, true).await?;
    turn_off(&pool, picked, false).await?;
    let ben = acme.joined("ben@example.com").await?;
    sqlx::query(r#"DELETE FROM "ou_joined_while_channel_off""#)
        .execute(&pool)
        .await?;

    for _ in 0..2 {
        sqlx::raw_sql(NOTES_WHO_JOINED).execute(&pool).await?;
        assert_eq!(waiting_for_channels(&pool).await?, [(off, acme.id, ben)]);
    }
    Ok(())
}
