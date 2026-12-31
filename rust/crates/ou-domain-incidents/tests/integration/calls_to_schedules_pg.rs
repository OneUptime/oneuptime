//! A phone call to an on-call schedule rings whom a page to it reaches: the notification routes
//! ask this crate who is on call, over a schedule as the product stores one, at a time the test
//! sets.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, DurationRound, Utc};
use http_body_util::BodyExt;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::on_call_duty::DomainOnCallDuty;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::state::ManualClock;
use ou_notifications::provider_webhooks::compute_twilio_signature;
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PUBLIC_BASE: &str = "https://oneuptime.example.com";
const TWILIO_TOKEN: &str = "calls-to-schedules-token";
const SUPPORT_LINE: &str = "+15557770001";
const DAY_PERSON: &str = "+15551110001";
const NIGHT_PERSON: &str = "+15551110002";
const COVER: &str = "+15551110003";

/// A project whose support line rings the "Office" schedule: its only person is on call from
/// 08:00 to 16:00 UTC.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    clock: Arc<ManualClock>,
    project: Uuid,
    line: Uuid,
    /// The schedule "Office".
    office: Uuid,
    day_person: Uuid,
    night_person: Uuid,
    cover: Uuid,
    /// 12:00 UTC of the day the test runs.
    noon: DateTime<Utc>,
}

/// What an override is for.
#[derive(Clone, Copy)]
enum On {
    Everywhere,
    Policy(Uuid),
    Schedule(Uuid),
}

async fn exec(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = Uuid::new_v4();
        let team = Uuid::new_v4();
        exec(
            &pool,
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'Acme', 'acme', 1, NOW(), NOW())"#,
            &[project],
        )
        .await?;
        exec(
            &pool,
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Responders', 'responders', 1, NOW(), NOW())"#,
            &[team, project],
        )
        .await?;
        let mut people = Vec::new();
        for (name, phone) in [
            ("Dana Day", DAY_PERSON),
            ("Nils Night", NIGHT_PERSON),
            ("Cora Cover", COVER),
        ] {
            let person = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $1::text || '@example.com', $1::text, 1, NOW(), NOW())"#,
            )
            .bind(person)
            .bind(name)
            .execute(&pool)
            .await?;
            exec(
                &pool,
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
                   VALUES (gen_random_uuid(), $1, $2, $3, TRUE, 1, NOW(), NOW())"#,
                &[project, team, person],
            )
            .await?;
            sqlx::query(
                r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
                   VALUES (gen_random_uuid(), $1, $2, $3, '123456', TRUE, 1, NOW(), NOW())"#,
            )
            .bind(project)
            .bind(person)
            .bind(phone)
            .execute(&pool)
            .await?;
            people.push(person);
        }
        let config = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "providerType",
                   "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Twilio', 'twilio', 'Twilio', 'AC1', $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(config)
        .bind(project)
        .bind(TWILIO_TOKEN)
        .bind(SUPPORT_LINE)
        .execute(&pool)
        .await?;
        let line = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicy" ("_id", "projectId", "name", "slug", "routingPhoneNumber",
                   "projectCallSMSConfigId", "isEnabled", "repeatPolicyIfNoOneAnswers",
                   "repeatPolicyIfNoOneAnswersTimes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Support', 'support', $3, $4, TRUE, FALSE, 0, 1, NOW(), NOW())"#,
        )
        .bind(line)
        .bind(project)
        .bind(SUPPORT_LINE)
        .bind(config)
        .execute(&pool)
        .await?;

        let noon = Utc::now().duration_trunc(Duration::days(1))? + Duration::hours(12);
        let office = Uuid::new_v4();
        exec(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
                   "currentUserIdOnRoster", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Office', 'office', 'UTC', $3, 1, NOW(), NOW())"#,
            // The roster the last hand-off wrote still names the person of the day.
            &[office, project, people[0]],
        )
        .await?;
        let layer = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'Layer 1', 1, $4, $4, $5, $6, 1, NOW(), NOW())"#,
        )
        .bind(layer)
        .bind(project)
        .bind(office)
        .bind(noon - Duration::days(7))
        .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
        .bind(json!({"_type": "RestrictionTimes", "value": {
            "restictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": {"_type": "DateTime", "value": "2026-01-01T08:00:00.000Z"},
                "endTime": {"_type": "DateTime", "value": "2026-01-01T16:00:00.000Z"}
            },
            "weeklyRestrictionTimes": []
        }}))
        .execute(&pool)
        .await?;
        exec(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), $1, $2, $3, $4, 1, 1, NOW(), NOW())"#,
            &[project, office, layer, people[0]],
        )
        .await?;
        exec(
            &pool,
            r#"INSERT INTO "IncomingCallPolicyEscalationRule" ("_id", "projectId", "incomingCallPolicyId",
                   "name", "order", "escalateAfterSeconds", "onCallDutyPolicyScheduleId", "version", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), $1, $2, 'Office hours', 1, 30, $3, 1, NOW(), NOW())"#,
            &[project, line, office],
        )
        .await?;

        // The routes and the domain as the server puts them together.
        let clock = Arc::new(ManualClock::new(noon));
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None);
        assert!(state.on_call_duty.fill(Arc::new(DomainOnCallDuty::new(
            Arc::new(PgOnCallStore::new(pool.clone(), "calls-secret", None)),
            Arc::clone(&clock) as Arc<_>,
        ))));
        Ok(Some(Self {
            _db: db,
            app: notification_router(Arc::new(state)),
            pool,
            clock,
            project,
            line,
            office,
            day_person: people[0],
            night_person: people[1],
            cover: people[2],
            noon,
        }))
    }

    /// Who covers for the person of the day, from an hour before noon until `ends_at`: everywhere,
    /// on a policy or on a schedule.
    async fn cover(&self, by: Option<Uuid>, on: On, ends_at: DateTime<Utc>) -> TestResult<Uuid> {
        let (policy, schedule) = match on {
            On::Everywhere => (None, None),
            On::Policy(policy) => (Some(policy), None),
            On::Schedule(schedule) => (None, Some(schedule)),
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "overrideUserId", "routeAlertsToUserId",
                   "onCallDutyPolicyId", "onCallDutyPolicyScheduleId", "startsAt", "endsAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.day_person)
        .bind(by)
        .bind(policy)
        .bind(schedule)
        .bind(self.noon - Duration::hours(1))
        .bind(ends_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn end_cover(&self, id: Uuid) -> TestResult {
        exec(
            &self.pool,
            r#"DELETE FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1"#,
            &[id],
        )
        .await
    }

    /// What the provider is told to do with a call to the support line at `at`: the numbers it
    /// rings are in it.
    async fn call(&self, at: DateTime<Utc>) -> TestResult<String> {
        self.clock.set(at);
        let path = "/incoming-call/voice";
        let params = BTreeMap::from([
            ("To".to_owned(), vec![SUPPORT_LINE.to_owned()]),
            ("From".to_owned(), vec!["+15559990000".to_owned()]),
            (
                "CallSid".to_owned(),
                vec![format!("CA{}", Uuid::new_v4().simple())],
            ),
        ]);
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (name, values) in &params {
            for value in values {
                form.append_pair(name, value);
            }
        }
        let signature =
            compute_twilio_signature(TWILIO_TOKEN, &format!("{PUBLIC_BASE}{path}"), &params);
        let answer = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .header("x-twilio-signature", signature)
                    .body(Body::from(form.finish()))?,
            )
            .await?;
        let status = answer.status();
        let body = answer.into_body().collect().await?.to_bytes();
        let body = String::from_utf8(body.to_vec())?;
        if status != StatusCode::OK {
            return Err(format!("{status}: {body}").into());
        }
        Ok(body)
    }
}

/// The people an answer rings.
fn rung(answer: &str) -> Vec<&'static str> {
    [DAY_PERSON, NIGHT_PERSON, COVER]
        .into_iter()
        .filter(|phone| answer.contains(phone))
        .collect()
}

#[tokio::test]
async fn a_call_outside_a_schedule_s_hours_goes_to_the_next_rule() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    assert_eq!(rung(&world.call(world.noon).await?), [DAY_PERSON]);

    // At 20:00 nobody of the schedule is on call, though its roster still names them. With no
    // other rule the caller hears that nobody is available.
    let evening = world.noon + Duration::hours(8);
    let answer = world.call(evening).await?;
    assert!(rung(&answer).is_empty(), "{answer}");
    assert!(answer.contains("<Hangup/>"), "{answer}");
    let status: String = sqlx::query_scalar(
        r#"SELECT "statusMessage" FROM "IncomingCallLog" ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(status, "No on-call user available in any escalation rule");

    exec(
        &world.pool,
        r#"INSERT INTO "IncomingCallPolicyEscalationRule" ("_id", "projectId", "incomingCallPolicyId",
               "name", "order", "escalateAfterSeconds", "userId", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1, $2, 'Night', 2, 30, $3, 1, NOW(), NOW())"#,
        &[world.project, world.line, world.night_person],
    )
    .await?;
    assert_eq!(rung(&world.call(evening).await?), [NIGHT_PERSON]);
    assert_eq!(rung(&world.call(world.noon).await?), [DAY_PERSON]);
    Ok(())
}

/// The person of the night is on call around the clock, below the person of the day. A call in
/// the last second before the day begins rings one of the two.
#[tokio::test]
async fn a_call_in_the_second_before_a_layer_takes_over_rings_somebody() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let below = Uuid::new_v4();
    exec(
        &world.pool,
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "version", "createdAt", "updatedAt")
           SELECT $1, "projectId", "onCallDutyPolicyScheduleId", 'Layer 2', 2, "startsAt", "handOffTime", "rotation",
               '{"_type": "RestrictionTimes", "value": {"restictionType": "None", "dayRestrictionTimes": null, "weeklyRestrictionTimes": []}}',
               1, NOW(), NOW()
           FROM "OnCallDutyPolicyScheduleLayer" WHERE "projectId" = $2"#,
        &[below, world.project],
    )
    .await?;
    exec(
        &world.pool,
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), "projectId", "onCallDutyPolicyScheduleId", "_id", $1, 1, 1, NOW(), NOW()
           FROM "OnCallDutyPolicyScheduleLayer" WHERE "_id" = $2"#,
        &[world.night_person, below],
    )
    .await?;
    let eight = world.noon - Duration::hours(4);
    for (before, person) in [(1001, NIGHT_PERSON), (500, DAY_PERSON), (0, DAY_PERSON)] {
        let at = eight - Duration::milliseconds(before);
        assert_eq!(rung(&world.call(at).await?), [person], "{before}");
    }
    Ok(())
}

#[tokio::test]
async fn a_cover_takes_the_calls_a_page_to_the_schedule_would_give_them() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let policy = Uuid::new_v4();
    exec(
        &world.pool,
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Payments', 'payments', 1, NOW(), NOW())"#,
        &[policy, world.project],
    )
    .await?;
    let later = world.noon + Duration::hours(1);

    // A cover for the pages of one on-call policy moves no calls.
    let of_a_policy = world
        .cover(Some(world.cover), On::Policy(policy), later)
        .await?;
    assert_eq!(rung(&world.call(world.noon).await?), [DAY_PERSON]);
    world.end_cover(of_a_policy).await?;

    // One for every policy does, until it ends.
    let of_all = world
        .cover(Some(world.cover), On::Everywhere, later)
        .await?;
    assert_eq!(rung(&world.call(world.noon).await?), [COVER]);
    assert_eq!(rung(&world.call(later).await?), [DAY_PERSON]);

    // Whoever covers left the project: the person they cover for is rung.
    exec(
        &world.pool,
        r#"UPDATE "TeamMember" SET "deletedAt" = NOW() WHERE "userId" = $1"#,
        &[world.cover],
    )
    .await?;
    assert_eq!(rung(&world.call(world.noon).await?), [DAY_PERSON]);
    world.end_cover(of_all).await?;

    // Away with nobody covering: nobody of the schedule is on call.
    world.cover(None, On::Everywhere, later).await?;
    let answer = world.call(world.noon).await?;
    assert!(rung(&answer).is_empty(), "{answer}");
    Ok(())
}

/// A call names a schedule and no policy, so what is on the schedule itself counts for it, and
/// before what is for everything (#16273).
#[tokio::test]
async fn a_cover_on_the_schedule_takes_its_calls_and_no_other_schedule_s() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let later = world.noon + Duration::hours(1);
    let shop = Uuid::new_v4();
    exec(
        &world.pool,
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Shop', 'shop', 'UTC', 1, NOW(), NOW())"#,
        &[shop, world.project],
    )
    .await?;
    let on_another = world
        .cover(Some(world.cover), On::Schedule(shop), later)
        .await?;
    assert_eq!(rung(&world.call(world.noon).await?), [DAY_PERSON]);
    world.end_cover(on_another).await?;

    let everywhere = world
        .cover(Some(world.night_person), On::Everywhere, later)
        .await?;
    assert_eq!(rung(&world.call(world.noon).await?), [NIGHT_PERSON]);
    let on_the_office = world
        .cover(Some(world.cover), On::Schedule(world.office), later)
        .await?;
    assert_eq!(rung(&world.call(world.noon).await?), [COVER]);
    // It ends at the second, as every override does.
    let a_moment_before = later - Duration::milliseconds(1);
    assert_eq!(rung(&world.call(a_moment_before).await?), [COVER]);
    assert_eq!(rung(&world.call(later).await?), [DAY_PERSON]);
    world.end_cover(on_the_office).await?;
    assert_eq!(rung(&world.call(world.noon).await?), [NIGHT_PERSON]);
    world.end_cover(everywhere).await?;

    // Away from this schedule with nobody covering: it has nobody else, so nobody is rung.
    world.cover(None, On::Schedule(world.office), later).await?;
    let answer = world.call(world.noon).await?;
    assert!(rung(&answer).is_empty(), "{answer}");
    Ok(())
}
