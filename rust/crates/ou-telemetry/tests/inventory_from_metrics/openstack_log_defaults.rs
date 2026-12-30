//! A project's first OpenStack logs give it OpenStack's default drop filters and scrub rules,
//! as Node's `OpenStackLogDefaults.ensureForProject` gave them (#15394): three drop filters and
//! four scrub rules, after the project's own, each kind only to a project holding none of it,
//! and never again once the cache says the project was given them.

use crate::harness::{harness, on_each_server, Harness, TestResult};
use ou_telemetry::openstack_log_defaults::{
    remembered_key, OPENSTACK_DEFAULT_DROP_FILTERS, OPENSTACK_DEFAULT_SCRUB_RULES,
};
use serde_json::{json, Value};

const CLOUD: [(&str, &str); 2] = [
    ("openstack.cloud.name", "lab"),
    ("service.name", "nova-compute"),
];

impl Harness {
    /// The project's rows of `table`: name, query or pattern, and place in the list.
    async fn defaults_of(&self, table: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let what = if table == "LogDropFilter" {
            r#""filterQuery" AS "what", "action" AS "how", NULL AS "fields""#
        } else {
            r#""customRegex" AS "what", "scrubAction" AS "how", "patternType" || '/' || "fieldsToScrub" AS "fields""#
        };
        Ok(self
            .rows(&format!(
                r#"SELECT "name", {what}, "isEnabled", "sortOrder" FROM "{table}"
                   WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "sortOrder""#
            ))
            .await?)
    }

    /// A row of the project's own in `table`, called `name`, first in its list.
    async fn own_row(&self, table: &str, name: &str) -> TestResult {
        let column = if table == "LogDropFilter" {
            "filterQuery"
        } else {
            "patternType"
        };
        let value = if table == "LogDropFilter" {
            "severityText = 'DEBUG'"
        } else {
            "email"
        };
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "{column}", "sortOrder")
               VALUES (gen_random_uuid(), 1, $1::uuid, $2, $3, 1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&self.project_id)
            .bind(name)
            .bind(value)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_projects_first_openstack_logs_give_it_openstacks_default_filters_and_rules() -> TestResult
{
    on_each_server(a_project_s_first_openstack_logs).await
}

async fn a_project_s_first_openstack_logs(h: Harness) -> TestResult {
    // A filter of the project's own, first in its list.
    h.own_row("LogDropFilter", "Mine").await?;
    // Logs that are no cloud's give nothing.
    h.log(&[("service.name", "checkout")], "a line").await?;
    assert_eq!(h.count("LogScrubRule").await?, 0);

    h.log(
        &CLOUD,
        "2026-12-19 08:00:00.123 1234 INFO nova.compute.manager [-] Started",
    )
    .await?;
    let filters = h.defaults_of("LogDropFilter").await?;
    let expected: Vec<Value> = std::iter::once(json!({
        "name": "Mine", "what": "severityText = 'DEBUG'", "how": "drop", "fields": null,
        "isEnabled": true, "sortOrder": 1,
    }))
    .chain(
        OPENSTACK_DEFAULT_DROP_FILTERS
            .iter()
            .zip(2..)
            .map(|(filter, at)| {
                json!({
                    "name": filter.name, "what": filter.filter_query, "how": "drop", "fields": null,
                    "isEnabled": true, "sortOrder": at,
                })
            }),
    )
    .collect();
    assert_eq!(filters, expected);
    let rules = h.defaults_of("LogScrubRule").await?;
    let expected: Vec<Value> = OPENSTACK_DEFAULT_SCRUB_RULES
        .iter()
        .zip(1..)
        .map(|(rule, at)| {
            json!({
                "name": rule.name, "what": rule.custom_regex, "how": "redact",
                "fields": "custom/both", "isEnabled": true, "sortOrder": at,
            })
        })
        .collect();
    assert_eq!(rules, expected);

    // Taken away, a default stays away: the project was given them once.
    sqlx::query(
        r#"UPDATE "LogDropFilter" SET "deletedAt" = NOW()
           WHERE "projectId" = $1::uuid AND "name" = 'OpenStack: DEBUG lines'"#,
    )
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    h.log(
        &CLOUD,
        "2026-12-19 08:01:00.123 1234 INFO nova.compute.manager [-] Again",
    )
    .await?;
    assert_eq!(h.defaults_of("LogDropFilter").await?.len(), 3);
    assert_eq!(h.defaults_of("LogScrubRule").await?.len(), 4);
    h.forget_keys(&[remembered_key(&h.project_id)]).await;
    Ok(())
}

#[tokio::test]
async fn a_project_holding_defaults_of_a_kind_keeps_its_own() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // Its own OpenStack filter, of the defaults' name; no scrub rule.
    h.own_row("LogDropFilter", "OpenStack: mine").await?;
    h.log(
        &CLOUD,
        "2026-12-19 08:00:00.123 1234 INFO nova.compute.manager [-] Started",
    )
    .await?;
    let filters = h.defaults_of("LogDropFilter").await?;
    assert_eq!(filters.len(), 1, "{filters:?}");
    assert_eq!(filters[0]["name"], "OpenStack: mine");
    assert_eq!(
        h.defaults_of("LogScrubRule").await?.len(),
        OPENSTACK_DEFAULT_SCRUB_RULES.len()
    );

    // Without what says it was given them, a project that holds them is given none again.
    h.forget_keys(&[remembered_key(&h.project_id)]).await;
    h.log(
        &CLOUD,
        "2026-12-19 08:01:00.123 1234 INFO nova.compute.manager [-] Again",
    )
    .await?;
    assert_eq!(h.defaults_of("LogDropFilter").await?.len(), 1);
    assert_eq!(
        h.defaults_of("LogScrubRule").await?.len(),
        OPENSTACK_DEFAULT_SCRUB_RULES.len()
    );
    h.forget_keys(&[remembered_key(&h.project_id)]).await;
    Ok(())
}
