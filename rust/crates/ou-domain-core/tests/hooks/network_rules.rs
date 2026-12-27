//! Network rules, hidden map nodes and a site's status history, written through the generic
//! CRUD API with the server's hooks: what Node's services refused is refused with their words,
//! and what they tidied is saved tidied.

use crate::api::{id_of, message_of, Api, Res};
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::network_rules::register_network_rule_hooks;
use ou_domain_core::network_site_assignment::{load_site_rules, pick_site, SiteTarget};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

async fn label(api: &Api) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES ($1, $2, 'Core', $3, '#000000', 1)"#)
        .bind(id)
        .bind(api.project)
        .bind(format!("core-{id}"))
        .execute(&api.pool)
        .await?;
    Ok(id)
}

#[tokio::test]
async fn label_and_owner_rules_refuse_patterns_that_can_never_match() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let label = label(&api).await?;

    let (status, body) = api
        .create(
            "network-device-label-rule",
            json!({ "name": "Switches", "labelsToAdd": [label], "networkDeviceNamePattern": "switch-(01" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "Network Device Name Pattern \"switch-(01\" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match a network device. Use a regex such as core-switch-.* or a wildcard such as *0664*."
    );

    let (status, body) = api
        .create(
            "network-device-label-rule",
            json!({ "name": "Back-reference", "labelsToAdd": [label], "networkDeviceDescriptionPattern": "(a)\\1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        message_of(&body).starts_with(
            "Network Device Description Pattern \"(a)\\1\" cannot run: it refers back to what an earlier group matched"
        ),
        "{body}"
    );

    // A regex and a wildcard are saved as written.
    let (status, created) = api
        .create(
            "network-device-label-rule",
            json!({ "name": "Switches", "labelsToAdd": [label], "networkDeviceNamePattern": "core-switch-.*", "networkDeviceDescriptionPattern": "*0664*" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let rule = id_of(&created);

    let (status, body) = api
        .update(
            "network-device-label-rule",
            &rule,
            json!({ "networkDeviceDescriptionPattern": "[unclosed" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(message_of(&body).starts_with("Network Device Description Pattern \"[unclosed\""));
    let saved: String = sqlx::query_scalar(
        r#"SELECT "networkDeviceDescriptionPattern" FROM "NetworkDeviceLabelRule" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&rule)?)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(saved, "*0664*", "the refused update wrote nothing");

    // The owner rules' patterns are held to the same contract.
    let team = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Network', $3, 1)"#)
        .bind(team)
        .bind(api.project)
        .bind(format!("network-{team}"))
        .execute(&api.pool)
        .await?;
    let (status, body) = api
        .create(
            "network-device-owner-rule",
            json!({ "name": "Owners", "ownerTeams": [team], "networkDeviceNamePattern": "switch-(01" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        message_of(&body).starts_with(
            "Network Device Name Pattern \"switch-(01\" is not a valid regular expression"
        ),
        "{body}"
    );
    let (status, created) = api
        .create(
            "network-device-owner-rule",
            json!({ "name": "Owners", "ownerTeams": [team], "networkDeviceNamePattern": "^ap-[0-9]+$" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(())
}

#[tokio::test]
async fn naming_rules_are_checked_and_their_lookup_tables_trimmed() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);

    let refusals = [
        (
            json!({ "name": "Players", "namePattern": "UN{site.code" }),
            "Close the \"{\" of \"{site.code\" with \"}\". To put a brace in the name itself, write it twice.",
        ),
        (
            json!({ "name": "Players", "namePattern": "UN{site.code}{lookup}" }),
            "The name pattern uses {lookup}: add a row to the lookup table, or take {lookup} out of the pattern.",
        ),
        (
            json!({ "name": "Players", "namePattern": "x", "ipMatchTarget": "10.48.145" }),
            "\"10.48.145\" is not an IP address range a naming rule can match. Use a CIDR such as 10.48.145.0/24, or octet ranges such as 10.0-255.0-255.150-159, where * is any number (10.*.*.51).",
        ),
        (
            json!({ "name": "Players", "namePattern": "x", "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": [{ "field": "vendorPattern", "operator": "MatchesPattern", "value": "sam(" }] } }),
            "Rule criteria filter 1: A pattern rule criteria operator requires a valid regular expression or wildcard pattern.",
        ),
        (
            json!({ "name": "Players", "namePattern": "{lookup}", "lookupKey": "lastIpOctet", "lookupEntries": [{ "key": "51", "value": "A" }, { "key": "051", "value": "B" }] }),
            "Rows 1 and 2 both have the key \"051\". Keep one of them.",
        ),
    ];
    for (data, message) in refusals {
        let (status, body) = api
            .create("network-device-naming-rule", data.clone())
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    let (status, created) = api
        .create(
            "network-device-naming-rule",
            json!({
                "name": "Players",
                "namePattern": "UN{site.code}{lookup}",
                "ipMatchTarget": "10.*.*.51",
                "lookupKey": "lastIpOctet",
                "lookupEntries": [{ "key": " .51 ", "value": " MNUPLR01 " }, { "key": 151, "value": "MNUSCR01" }]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let rule = Uuid::parse_str(&id_of(&created))?;
    let entries: Value = sqlx::query_scalar(
        r#"SELECT "lookupEntries" FROM "NetworkDeviceNamingRule" WHERE "_id" = $1"#,
    )
    .bind(rule)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        entries,
        json!([{ "key": ".51", "value": "MNUPLR01" }, { "key": "151", "value": "MNUSCR01" }])
    );

    // An update is checked as the rule will be after it: taking {lookup} out of the pattern
    // leaves a table nothing reads.
    let (status, body) = api
        .update(
            "network-device-naming-rule",
            &rule.to_string(),
            json!({ "namePattern": "UN{site.code}" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "Put {lookup} in the name pattern where the table's value goes, or clear the table."
    );
    let (status, body) = api
        .update(
            "network-device-naming-rule",
            &rule.to_string(),
            json!({ "namePattern": "UN{site.code}", "lookupEntries": [] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = sqlx::query(
        r#"SELECT "namePattern", "lookupEntries" FROM "NetworkDeviceNamingRule" WHERE "_id" = $1"#,
    )
    .bind(rule)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("namePattern")?, "UN{site.code}");
    assert_eq!(row.try_get::<Value, _>("lookupEntries")?, json!([]));
    Ok(())
}

#[tokio::test]
async fn a_map_node_is_hidden_once_by_its_trimmed_key() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);

    let (status, body) = api
        .create("network-topology-suppression", json!({ "nodeKey": "   " }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(message_of(&body), "Node key is required.");

    let (status, created) = api
        .create(
            "network-topology-suppression",
            json!({ "nodeKey": "  device:abc ", "nodeName": "Core" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let key: String = sqlx::query_scalar(
        r#"SELECT "nodeKey" FROM "NetworkTopologySuppression" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id_of(&created))?)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(key, "device:abc");

    let (status, body) = api
        .create(
            "network-topology-suppression",
            json!({ "nodeKey": "device:abc" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This node is already hidden from the map."
    );
    let hidden: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "NetworkTopologySuppression" WHERE "projectId" = $1"#,
    )
    .bind(api.project)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(hidden, 1);
    Ok(())
}

/// A site's status event, `starts_days_ago` days ago, ending `ends_days_ago` days ago or open.
async fn status_event(
    api: &Api,
    site: Uuid,
    status: Uuid,
    starts_days_ago: i64,
    ends_days_ago: Option<i64>,
) -> Res<Uuid> {
    let id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteStatusTimeline" ("_id", "projectId", "siteId", "monitorStatusId", "startsAt", "endsAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
    )
    .bind(id)
    .bind(api.project)
    .bind(site)
    .bind(status)
    .bind(now - Duration::days(starts_days_ago))
    .bind(ends_days_ago.map(|days| now - Duration::days(days)))
    .execute(&api.pool)
    .await?;
    Ok(id)
}

async fn live_events(api: &Api, site: Uuid) -> Res<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "NetworkSiteStatusTimeline" WHERE "siteId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(site)
    .fetch_one(&api.pool)
    .await?)
}

#[tokio::test]
async fn a_sites_status_history_keeps_its_current_status_and_last_90_days() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let site = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Store 12', $3, 1)"#)
        .bind(site)
        .bind(api.project)
        .bind(format!("store-{site}"))
        .execute(&api.pool)
        .await?;
    let status = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version") VALUES ($1, $2, 'Operational', $3, '#00ff00', 1, 1)"#)
        .bind(status)
        .bind(api.project)
        .bind(format!("operational-{status}"))
        .execute(&api.pool)
        .await?;
    let ancient = status_event(&api, site, status, 400, Some(300)).await?;
    let old = status_event(&api, site, status, 300, Some(120)).await?;
    let recent = status_event(&api, site, status, 120, Some(10)).await?;
    let current = status_event(&api, site, status, 10, None).await?;
    let path = "network-site-status-timeline";

    for kept in [current, recent] {
        let (status, body) = api.delete(path, &kept.to_string()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            message_of(&body),
            "A site's current status, and every status event that covers part of its last 90 days, can't be deleted: the site's uptime is worked out from them. Status events that ended more than 90 days ago can be deleted."
        );
    }
    assert_eq!(live_events(&api, site).await?, 4);

    // An event that ended more than 90 days ago can go.
    let (status, body) = api.delete(path, &old.to_string()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(live_events(&api, site).await?, 3);

    // A delete by query - a workflow's, say - only trims the old end.
    let table = find_table("NetworkSiteStatusTimeline").ok_or("no NetworkSiteStatusTimeline")?;
    let mut hooks = ou_db_pg::PgHookRegistry::new();
    register_network_rule_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let mut query = serde_json::Map::new();
    query.insert("siteId".to_string(), Value::String(site.to_string()));
    service
        .delete_by(table, DeleteBy::new(query, InteractionProps::root()))
        .await?;
    let left: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkSiteStatusTimeline" WHERE "siteId" = $1 AND "deletedAt" IS NULL ORDER BY "startsAt""#,
    )
    .bind(site)
    .fetch_all(&api.pool)
    .await?;
    assert_eq!(left, vec![recent, current], "only {ancient} went");
    Ok(())
}

async fn site(api: &Api) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'HQ', $3, 1)"#)
        .bind(id)
        .bind(api.project)
        .bind(format!("hq-{id}"))
        .execute(&api.pool)
        .await?;
    Ok(id)
}

fn criteria(filters: Value) -> Value {
    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": filters })
}

/// The site the project's rules put a device named `store-12` at `address` in.
async fn site_of(api: &Api, address: &str) -> Res<Option<Uuid>> {
    let rules = load_site_rules(&api.pool, api.project).await?;
    let device = SiteTarget {
        hostname: Some(address),
        sys_name: Some("store-12"),
        name: None,
        dns_name: None,
    };
    Ok(pick_site(&rules, &device))
}

/// A subnet written through the API to a rule that the Dashboard gave conditions is the one that
/// its devices are found by, and the name they are asked for stays.
#[tokio::test]
async fn a_subnet_written_to_a_site_rule_with_conditions_counts() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let site = site(&api).await?;
    let path = "network-site-assignment-rule";
    let is_in =
        json!({ "field": "subnetCidr", "operator": "MatchesPattern", "value": "10.1.0.0/16" });
    let named = |compared: &str, name: &str| json!({ "field": "hostnamePattern", "operator": compared, "value": name });
    let subnet = json!({ "subnetCidr": "10.2.0.0/16" });

    let stores = criteria(json!([is_in, named("MatchesPattern", "store-*")]));
    let (status, created) = api
        .create(path, json!({ "siteId": site, "criteria": stores }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(site_of(&api, "10.1.2.3").await?, Some(site));
    assert_eq!(site_of(&api, "10.2.2.3").await?, None);
    let (status, body) = api.update(path, &id_of(&created), subnet.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(site_of(&api, "10.1.2.3").await?, None);
    assert_eq!(site_of(&api, "10.2.2.3").await?, Some(site));
    let labs = json!({ "hostnamePattern": "lab-*" });
    let (status, body) = api.update(path, &id_of(&created), labs).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(site_of(&api, "10.2.2.3").await?, None);

    // No setting says that a name is another one.
    let no_labs = criteria(json!([is_in, named("DoesNotMatchPattern", "lab-*")]));
    let (status, created) = api
        .create(path, json!({ "siteId": site, "criteria": no_labs }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, body) = api.update(path, &id_of(&created), subnet).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let says = "This rule goes by its criteria, which its settings cannot say: with subnetCidr alone it would lose the rest of what it applies to.";
    assert!(message_of(&body).starts_with(says), "{body}");
    assert_eq!(site_of(&api, "10.1.2.3").await?, Some(site));
    assert_eq!(site_of(&api, "10.2.2.3").await?, None);
    Ok(())
}

#[tokio::test]
async fn site_assignment_rules_need_a_condition_the_engine_can_evaluate() -> TestResult {
    let api = or_skip!(Api::start(register_network_rule_hooks).await?);
    let site = site(&api).await?;
    let path = "network-site-assignment-rule";
    for (data, message) in [
        (
            json!({ "siteId": site }),
            "At least one of Subnet CIDR or Hostname Pattern is required.",
        ),
        (
            json!({ "siteId": site, "subnetCidr": "10.0.0.0/33" }),
            "10.0.0.0/33 is not a valid IPv4 CIDR (expected e.g. 10.0.0.0/24).",
        ),
        (
            json!({ "siteId": site, "criteria": criteria(json!([])) }),
            "At least one network site assignment condition is required.",
        ),
        (
            json!({ "siteId": site, "criteria": criteria(json!([{ "field": "subnetCidr", "operator": "Equals", "value": "10.0.0.0/8" }])) }),
            "Subnet CIDR conditions must use a CIDR match operator.",
        ),
        (
            json!({ "siteId": site, "criteria": criteria(json!([{ "field": "vendor", "operator": "Equals", "value": "x" }])) }),
            "vendor is not a supported network site assignment condition.",
        ),
        (
            json!({ "siteId": site, "criteria": criteria(json!([{ "field": "hostnamePattern", "operator": "MatchesPattern", "value": "a".repeat(254) }])) }),
            "Hostname Pattern cannot exceed 253 characters.",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    let (status, created) = api
        .create(path, json!({ "siteId": site, "subnetCidr": "10.0.0.0/24" }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let rule = id_of(&created);
    // Clearing the only condition the stored row has leaves the rule matching nothing.
    let (status, body) = api.update(path, &rule, json!({ "subnetCidr": "" })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "At least one of Subnet CIDR or Hostname Pattern is required."
    );
    let (status, body) = api
        .update(
            path,
            &rule,
            json!({ "subnetCidr": "", "hostnamePattern": "*.corp.example.com" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = sqlx::query(r#"SELECT "subnetCidr", "hostnamePattern" FROM "NetworkSiteAssignmentRule" WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&rule)?)
        .fetch_one(&api.pool)
        .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("hostnamePattern")?
            .as_deref(),
        Some("*.corp.example.com")
    );
    Ok(())
}
