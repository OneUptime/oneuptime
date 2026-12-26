//! Product analytics are kept by whole months: a month goes on the first day of the month that
//! ends its time, for the sessions, the events and the people alike.

use super::*;
use crate::execution::CronRunReport;
use chrono::{Datelike, Months, NaiveTime};
use ou_db_ch::testing::fresh_clickhouse_tables;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The tables, and what dates a row of each.
const TABLES: [(&str, &str); 3] = [
    ("RumProductAnalyticsEventV1", "time"),
    ("RumProductAnalyticsSessionV1", "startTime"),
    ("RumProductAnalyticsUserV1", "month"),
];

/// How many months before the running one have something to remove.
const MONTHS: u32 = 16;

fn written(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Waits until ClickHouse has removed what the job told it to.
async fn removed(ch: &ClickHouseClient) -> TestResult {
    #[derive(serde::Deserialize)]
    struct Mutations {
        waiting: u64,
    }
    let sql = format!(
        "SELECT count() AS waiting FROM system.mutations WHERE database = '{}' AND NOT is_done",
        ch.database()
    );
    for _ in 0..600 {
        let mutations = ch.query_json_rows::<Mutations>(&sql).await?;
        if mutations.iter().all(|mutations| mutations.waiting == 0) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("the rows were not removed in a minute".into())
}

/// The moments that are left of an application in a table, the oldest first.
async fn left(
    ch: &ClickHouseClient,
    of: (&str, &str),
    application: Uuid,
) -> TestResult<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Row {
        moment: String,
    }
    let (table, dated) = of;
    let sql = format!(
        "SELECT formatDateTime({dated}, '%Y-%m-%d %H:%i:%S', 'UTC') AS moment FROM {}.{table} \
         WHERE rumApplicationId = '{application}' ORDER BY moment",
        ch.database()
    );
    let rows = ch.query_json_rows::<Row>(&sql).await?;
    Ok(rows.into_iter().map(|row| row.moment).collect())
}

#[tokio::test]
async fn a_month_goes_whole_on_the_first_day_of_the_month_that_ends_its_time() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let names = TABLES.map(|(table, _)| table);
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&names).await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let row = json!({ "_id": project, "name": "Shop", "slug": "shop" });
    seed_row(&pool, &project.to_string(), "Project", row).await?;
    // What was deleted since keeps what an application keeps that chose nothing.
    let mut applications = vec![("deleted", Uuid::new_v4(), 13)];
    for (name, chosen, kept) in [
        ("three", Some(3), 3),
        ("six", Some(6), 6),
        ("thirteen", Some(13), 13),
        ("chose nothing", None, 13),
        ("the longest", Some(25), MONTHS),
    ] {
        let id = Uuid::new_v4();
        let mut row = json!({ "_id": id, "name": name, "slug": name, "appIdentifier": name });
        if let Some(months) = chosen {
            row["productAnalyticsRetentionInMonths"] = json!(months);
        }
        seed_row(&pool, &project.to_string(), "RumApplication", row).await?;
        applications.push((name, id, kept));
    }

    let this_month = Utc::now().date_naive().with_day(1).ok_or("no first day")?;
    let first_of = |before: u32| {
        let month = this_month - Months::new(before);
        month.and_time(NaiveTime::MIN).and_utc()
    };
    // The first and the last second of a month.
    let ends_of = |before: u32| {
        [
            first_of(before),
            first_of(before - 1) - ChronoDuration::seconds(1),
        ]
    };
    for (table, dated) in TABLES {
        let (moments_of_month, named) = match dated {
            "month" => (1, "personKey"),
            _ => (2, "sessionId"),
        };
        let mut rows = String::new();
        for (_, application, _) in &applications {
            for before in 1..=MONTHS {
                for moment in ends_of(before).into_iter().take(moments_of_month) {
                    let row = json!({
                        "projectId": project, "rumApplicationId": application,
                        named: "a visitor", dated: written(moment),
                    });
                    rows += &format!("{row}\n");
                }
            }
        }
        ch.insert_json_each_row_bytes(table, rows.as_bytes())
            .await?;
    }

    let deps = test_deps(pool).with_clickhouse(ch.clone());
    let last_day = first_of(0) - ChronoDuration::seconds(1);
    // (when the job runs, how many deletions it starts, one for a choice and a table, and how
    // many months of what an application keeps are to come: that of the first day has no rows)
    for (now, deletions, to_come) in [
        (last_day, 9, 0),
        (last_day, 0, 0),
        (first_of(0), 9, 1),
        (first_of(0) + ChronoDuration::days(20), 0, 1),
    ] {
        let report = CronRunReport::new();
        let time = JobDeadline::none();
        let deleted = enforce_product_analytics_retention(&deps, now, &time, &report).await?;
        assert!(!report.has_failed(), "{now}");
        assert_eq!(deleted, deletions, "{now}");
        removed(&ch).await?;
        for (name, application, kept) in &applications {
            let kept = if *kept == MONTHS {
                MONTHS
            } else {
                kept - to_come
            };
            for (table, dated) in TABLES {
                let of_month = |before: u32| {
                    let moments = ends_of(before).map(written).into_iter();
                    moments.take(if dated == "month" { 1 } else { 2 })
                };
                let expected: Vec<String> = (1..=kept).rev().flat_map(of_month).collect();
                let left = left(&ch, (table, dated), *application).await?;
                assert_eq!(left, expected, "{table} of {name} on {now}");
            }
        }
    }
    Ok(())
}
