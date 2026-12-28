//! What the end of a scan leaves of the insights that belong together.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{let_ask, those_that_ask, SetApart};

type Failure = Box<dyn std::error::Error>;

/// How long most of the services are known, in minutes.
const A_MONTH: i64 = 30 * 24 * 60;

/// An insight's status and severity, and the place in the list of the one it waits behind.
type Stands = (String, String, Option<usize>);

fn stands(status: &str, severity: &str, behind: Option<usize>) -> Stands {
    (status.to_string(), severity.to_string(), behind)
}

/// A project with services.
struct Shop {
    pool: PgPool,
    project: Uuid,
}

impl Shop {
    async fn open(pool: PgPool) -> Result<Self, Failure> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'S', $2)"#,
        )
        .bind(project)
        .bind(project.to_string())
        .execute(&pool)
        .await?;
        Ok(Self { pool, project })
    }

    /// A service on the Service Map that is known for this long.
    async fn service(&self, name: &str, minutes: i64) -> Result<Uuid, Failure> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "createdAt", "version", "projectId", "name", "slug")
               VALUES ($1, $2, 1, $3, $4, $4)"#,
        )
        .bind(id)
        .bind(Utc::now() - Duration::minutes(minutes))
        .bind(self.project)
        .bind(name)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityKey",
                   "entityType", "resourceType", "resourceId")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Service', 'Service', $3)"#,
        )
        .bind(self.project)
        .bind(id.to_string())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn calls(&self, caller: Uuid, called: Uuid) -> Result<(), Failure> {
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId",
                   "fromEntityKey", "toEntityKey", "relationshipType")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, 'depends-on')"#,
        )
        .bind(self.project)
        .bind(caller.to_string())
        .bind(called.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Files an insight that was first found this many minutes ago, and is found still.
    async fn file(
        &self,
        insight_type: &str,
        severity: &str,
        service: Uuid,
        minutes: i64,
        evidence: Value,
    ) -> Result<Uuid, Failure> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "telemetryServiceId",
                   "firstSeenAt", "lastSeenAt", "evidence")
               VALUES ($1, 1, $2, $3, 'Detected', $4, $5, 'x', 'x', $6, $7, $8, $9)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(insight_type)
        .bind(severity)
        .bind(id.to_string())
        .bind(service)
        .bind(now - Duration::minutes(minutes))
        .bind(now)
        .bind((!evidence.is_null()).then_some(evidence))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn write(&self, insight: Uuid, change: &str) -> Result<(), Failure> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "AIInsight" SET {change} WHERE "_id" = $1"#
        )))
        .bind(insight)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The end of a scan, with these services set apart from somebody: what asks from now on.
    async fn scan(&self, set_apart: &[Uuid]) -> Result<Vec<Uuid>, Failure> {
        let set_apart = SetApart::of(set_apart.iter().map(Uuid::to_string));
        let asking = those_that_ask(&self.pool, self.project, &set_apart).await?;
        for insight in &asking {
            assert!(let_ask(&self.pool, *insight).await?);
        }
        Ok(asking)
    }

    /// How each of these insights stands now.
    async fn stand(&self, insights: &[Uuid]) -> Result<Vec<Stands>, Failure> {
        let mut found = Vec::new();
        for insight in insights {
            let (status, severity, behind): (String, String, Option<String>) = sqlx::query_as(
                r#"SELECT "status", "severity", "evidence" ->> 'relatedTo' FROM "AIInsight"
                    WHERE "_id" = $1"#,
            )
            .bind(insight)
            .fetch_one(&self.pool)
            .await?;
            let place = |behind: String| {
                insights
                    .iter()
                    .position(|other| other.to_string() == behind)
                    .ok_or(format!("{behind} is none of these"))
            };
            found.push((status, severity, behind.map(place).transpose()?));
        }
        Ok(found)
    }

    /// When each insight of the project was last written.
    async fn written(&self) -> Result<Vec<(Uuid, DateTime<Utc>)>, Failure> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "updatedAt" FROM "AIInsight" WHERE "projectId" = $1 ORDER BY "_id""#,
        )
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn error() -> Value {
    json!({
        "exceptionType": "TypeError",
        "exceptionMessage": "Cannot read properties of undefined (reading 'total')",
    })
}

/// The evidence of an exception that was first raised this many minutes ago.
fn raised(minutes: i64) -> Value {
    let mut exception = error();
    exception["firstSeenAt"] = json!(minutes_ago(minutes));
    json!({ "exception": exception })
}

fn minutes_ago(minutes: i64) -> String {
    (Utc::now() - Duration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[tokio::test]
async fn one_cause_asks_once_as_severe_as_the_worst_that_it_shows_as() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let orders = shop.service("orders", A_MONTH).await?;
    let failed = json!({ "trace": { "error": error() } });
    let found = [
        shop.file("ErrorLogSpike", "Medium", orders, 95, Value::Null)
            .await?,
        shop.file("NewException", "Medium", orders, 100, raised(100))
            .await?,
        shop.file("TraceFailingOperation", "High", orders, 80, failed)
            .await?,
    ];
    assert_eq!(shop.scan(&[]).await?, [found[1]]);
    let as_it_is = [
        stands("Detected", "Medium", Some(1)),
        stands("ActionRequired", "High", None),
        stands("Detected", "High", Some(1)),
    ];
    assert_eq!(shop.stand(&found).await?, as_it_is);

    // The next scan finds everything in its place, and writes nothing.
    let written = shop.written().await?;
    assert!(shop.scan(&[]).await?.is_empty());
    assert_eq!(shop.written().await?, written);

    // The exception is found again, and is no more than Medium by itself.
    shop.write(found[1], r#""severity" = 'Medium'"#).await?;
    assert!(shop.scan(&[]).await?.is_empty());
    assert_eq!(shop.stand(&found).await?, as_it_is);
    Ok(())
}

#[tokio::test]
async fn what_asks_steps_back_for_what_names_its_cause_better() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let orders = shop.service("orders", A_MONTH).await?;
    let spike = json!({ "logSpike": { "recentErrorCount": 90 } });
    let logs = shop
        .file("ErrorLogSpike", "High", orders, 120, spike.clone())
        .await?;
    assert_eq!(shop.scan(&[]).await?, [logs]);

    // The exception is found later, and says since when it is raised. What is wrong lasts long
    // enough already.
    let exception = shop
        .file("NewException", "Medium", orders, 20, raised(110))
        .await?;
    assert_eq!(shop.scan(&[]).await?, [exception]);
    assert_eq!(
        shop.stand(&[exception, logs]).await?,
        [
            stands("ActionRequired", "High", None),
            stands("Detected", "High", Some(0)),
        ]
    );

    // Without the exception the logs ask again, as they were filed.
    shop.write(exception, r#""deletedAt" = NOW()"#).await?;
    assert_eq!(shop.scan(&[]).await?, [logs]);
    let evidence: Value =
        sqlx::query_scalar(r#"SELECT "evidence" FROM "AIInsight" WHERE "_id" = $1"#)
            .bind(logs)
            .fetch_one(&shop.pool)
            .await?;
    assert_eq!(evidence, spike);
    Ok(())
}

#[tokio::test]
async fn what_belongs_together_waits_together_until_the_oldest_has_lasted() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let orders = shop.service("orders", A_MONTH).await?;
    let found = [
        shop.file("NewException", "Medium", orders, 30, json!({}))
            .await?,
        shop.file("ErrorLogSpike", "Medium", orders, 74, json!({}))
            .await?,
    ];
    assert!(shop.scan(&[]).await?.is_empty());
    assert_eq!(
        shop.stand(&found).await?,
        [
            stands("Detected", "Medium", None),
            stands("Detected", "Medium", Some(0)),
        ]
    );
    shop.write(
        found[1],
        r#""firstSeenAt" = "firstSeenAt" - INTERVAL '1 minute'"#,
    )
    .await?;
    assert_eq!(shop.scan(&[]).await?, [found[0]]);
    Ok(())
}

#[tokio::test]
async fn what_waits_ends_with_the_one_in_front_and_without_a_verdict() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    for (name, closing, ends) in [
        (
            "resolved by a person",
            r#""status" = 'Resolved', "humanVerdict" = 'Confirmed', "humanVerdictAt" = NOW()"#,
            true,
        ),
        (
            "dismissed",
            r#""status" = 'Dismissed', "humanVerdict" = 'Dismissed', "humanVerdictAt" = NOW()"#,
            true,
        ),
        ("over by itself", r#""status" = 'Resolved'"#, true),
        // Closed, and brought back before the next scan.
        ("asks still", r#""humanVerdictAt" = NOW()"#, false),
    ] {
        let service = shop.service(name, A_MONTH).await?;
        let found = [
            shop.file("NewException", "Medium", service, 100, json!({}))
                .await?,
            shop.file("TraceFailingOperation", "Medium", service, 90, json!({}))
                .await?,
            shop.file("ErrorLogSpike", "Medium", service, 95, json!({}))
                .await?,
        ];
        assert_eq!(shop.scan(&[]).await?, [found[0]], "{name}");
        // Somebody has the error logs ask as well.
        shop.write(
            found[2],
            r#""status" = 'ActionRequired', "humanVerdictAt" = NOW()"#,
        )
        .await?;
        shop.write(found[0], closing).await?;
        assert!(shop.scan(&[]).await?.is_empty(), "{name}");

        let stand = shop.stand(&found).await?;
        let waits = if ends { "Resolved" } else { "Detected" };
        assert_eq!(stand[1], stands(waits, "Medium", Some(0)), "{name}");
        assert_eq!(stand[2], stands("ActionRequired", "Medium", None), "{name}");
        let says_nothing: bool = sqlx::query_scalar(
            r#"SELECT "humanVerdict" IS NULL AND "humanVerdictAt" IS NULL FROM "AIInsight"
                WHERE "_id" = $1"#,
        )
        .bind(found[1])
        .fetch_one(&shop.pool)
        .await?;
        assert!(says_nothing, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn what_only_is_noted_has_nothing_behind_it() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    for (name, change) in [
        (
            "judged to be expected",
            r#""classification" = 'expected-denial'"#,
        ),
        ("not worth asking any more", r#""severity" = 'Low'"#),
    ] {
        let service = shop.service(name, A_MONTH).await?;
        let found = [
            shop.file("NewException", "Medium", service, 100, json!({}))
                .await?,
            shop.file("TraceFailingOperation", "Medium", service, 90, json!({}))
                .await?,
            shop.file("ErrorLogSpike", "Medium", service, 95, json!({}))
                .await?,
        ];
        assert_eq!(shop.scan(&[]).await?, [found[0]], "{name}");

        // The one in front is: the next one asks.
        shop.write(found[0], change).await?;
        assert_eq!(shop.scan(&[]).await?, [found[1]], "{name}");
        let severity = if change.contains("Low") {
            "Low"
        } else {
            "Medium"
        };
        let of_the_first = stands("Detected", severity, None);
        assert_eq!(
            shop.stand(&found).await?,
            [
                of_the_first.clone(),
                stands("ActionRequired", "Medium", None),
                stands("Detected", "Medium", Some(1)),
            ],
            "{name}"
        );

        // The one behind it is: it waits behind nobody.
        shop.write(found[2], change).await?;
        assert!(shop.scan(&[]).await?.is_empty(), "{name}");
        assert_eq!(
            shop.stand(&found).await?,
            [
                of_the_first.clone(),
                stands("ActionRequired", "Medium", None),
                of_the_first,
            ],
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn what_a_person_answered_and_a_fix_on_its_way_stay_in_front() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let orders = shop.service("orders", A_MONTH).await?;
    let found = [
        shop.file("NewException", "Medium", orders, 100, json!({}))
            .await?,
        shop.file("TraceFailingOperation", "Medium", orders, 80, json!({}))
            .await?,
        shop.file("LogErrorPattern", "High", orders, 99, json!({}))
            .await?,
    ];
    let confirmed = r#""status" = 'ActionRequired', "humanVerdict" = 'Confirmed',
                       "humanVerdictAt" = NOW()"#;
    shop.write(found[1], confirmed).await?;
    shop.write(found[0], r#""status" = 'FixOpened'"#).await?;
    assert!(shop.scan(&[]).await?.is_empty());
    assert_eq!(
        shop.stand(&found).await?,
        [
            stands("FixOpened", "High", None),
            stands("ActionRequired", "Medium", None),
            stands("Detected", "High", Some(0)),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_callers_of_a_service_wait_behind_it_where_everybody_may_read_it() -> Result<(), Failure>
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let web = shop.service("web", A_MONTH).await?;
    let orders = shop.service("orders", A_MONTH).await?;
    let mail = shop.service("mail", A_MONTH).await?;
    shop.calls(web, orders).await?;
    let refused = json!({ "trace": { "error": { "statusMessage": "HTTP 500" } } });
    let found = [
        shop.file("NewException", "Medium", orders, 80, raised(80))
            .await?,
        shop.file("TraceFailingOperation", "High", web, 90, refused.clone())
            .await?,
        shop.file("TraceFailingOperation", "Medium", mail, 85, refused)
            .await?,
    ];
    assert_eq!(shop.scan(&[]).await?, [found[0], found[2]]);
    assert_eq!(
        shop.stand(&found).await?,
        [
            stands("ActionRequired", "High", None),
            stands("Detected", "High", Some(0)),
            stands("ActionRequired", "Medium", None),
        ]
    );
    // Somebody who reads the web's insights may not read those of the orders any more.
    assert_eq!(shop.scan(&[orders]).await?, [found[1]]);
    assert_eq!(
        shop.stand(&found[1..2]).await?,
        [stands("ActionRequired", "High", None)]
    );
    Ok(())
}

#[tokio::test]
async fn what_was_wrong_before_its_service_was_known_belongs_together_by_its_error_alone(
) -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let orders = shop.service("orders", 100).await?;
    let failed = json!({ "trace": { "error": error() } });
    let found = [
        shop.file("NewException", "Medium", orders, 95, raised(95))
            .await?,
        shop.file("TraceFailingOperation", "Medium", orders, 90, failed)
            .await?,
        shop.file("TraceLatencyRegression", "Medium", orders, 85, json!({}))
            .await?,
    ];
    assert_eq!(shop.scan(&[]).await?, [found[0], found[2]]);
    assert_eq!(
        shop.stand(&found[..2]).await?[1],
        stands("Detected", "Medium", Some(0))
    );
    Ok(())
}

/// A deploy is found when its telemetry is in, and says when it was.
#[tokio::test]
async fn what_a_deploy_broke_waits_behind_it_and_what_was_there_before_does_not(
) -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(pool).await?;
    let orders = shop.service("orders", A_MONTH).await?;
    let deployed = json!({ "deployRegression": {
        "changeTime": minutes_ago(100),
        "commitSha": "4bf92f3",
    } });
    let old = json!({ "exception": {
        "exceptionType": "RangeError",
        "exceptionMessage": "Invalid array length",
        "firstSeenAt": minutes_ago(105),
    } });
    let found = [
        shop.file("NewException", "Medium", orders, 90, raised(95))
            .await?,
        shop.file("ExceptionSpike", "Medium", orders, 5, old.clone())
            .await?,
        shop.file("DeployRegression", "Medium", orders, 30, deployed)
            .await?,
        shop.file("NewException", "Medium", orders, 85, old).await?,
    ];
    assert_eq!(shop.scan(&[]).await?, [found[2], found[3]]);
    assert_eq!(
        shop.stand(&found).await?,
        [
            stands("Detected", "Medium", Some(2)),
            stands("Detected", "Medium", Some(3)),
            stands("ActionRequired", "Medium", None),
            stands("ActionRequired", "Medium", None),
        ]
    );
    Ok(())
}
