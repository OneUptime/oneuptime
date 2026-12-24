//! What an insight is about is written on its row by the scan that files it (#18911): the
//! resource of whatever kind, the data store of a table, or the project itself. An insight says
//! the resource's name (#20532).

use std::collections::BTreeMap;

use ou_ai::insight_scan::set_apart::SetApart;
use ou_ai::insight_scan::store::upsert_candidates;
use ou_ai::insight_scan::{InsightCandidate, RUM_FRUSTRATION_SPIKE, SEVERITY_HIGH};
use ou_db_pg::find_table;
use ou_db_pg::owned_scope::{owned_through, ABOUT_THE_PROJECT};
use ou_db_pg::testing::{any_record, store_record};

use super::*;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A record of `kind` with only what the database asks for, and with `more`.
async fn stored(pool: &PgPool, kind: &str, project_id: Uuid, more: Value) -> Outcome<Uuid> {
    let id = Uuid::new_v4();
    let table = find_table(kind).ok_or_else(|| format!("no table {kind}"))?;
    let mut row = any_record(table, id, project_id, |column| !column.nullable);
    row.extend(more.as_object().cloned().unwrap_or_default());
    store_record(pool, kind, &row)
        .await
        .map_err(|error| format!("{kind}: {error}"))?;
    Ok(id)
}

/// A table and the data store it is in.
pub(super) async fn seed_table(pool: &PgPool, project_id: Uuid) -> Outcome<(Uuid, Uuid)> {
    let store = stored(pool, "DataStore", project_id, json!({})).await?;
    let more = json!({ "dataStoreId": store });
    let table = stored(pool, "DataAsset", project_id, more).await?;
    Ok((store, table))
}

fn finding(fingerprint: &str, resource_id: Option<Uuid>) -> InsightCandidate {
    InsightCandidate {
        insight_type: RUM_FRUSTRATION_SPIKE,
        fingerprint: fingerprint.to_string(),
        title: format!("Found {fingerprint}"),
        detail_markdown: "Something changed.".to_string(),
        severity: SEVERITY_HIGH,
        evidence: json!({}),
        service_name: Some("shop".to_string()),
        resource_id,
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// What the project's insights say they are about, by fingerprint.
async fn told(pool: &PgPool, project_id: Uuid) -> Outcome<BTreeMap<String, About>> {
    let rows = insights(pool, project_id).await?;
    let told = rows
        .iter()
        .map(|row| Ok((row.try_get("fingerprint")?, about_of(row)?)));
    Ok(told.collect::<Result<_, sqlx::Error>>()?)
}

/// One finding of each kind of resource, named by its id alone, and what no id tells.
#[tokio::test]
async fn an_insight_says_what_it_is_about() -> Outcome {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let other_project = seed_project(&pool, true, false).await?;
    let (store, table) = seed_table(&pool, project_id).await?;
    let kinds = owned_through("AIInsight").ok_or("no rule")?.kinds();
    let mut expected = BTreeMap::new();
    let mut found = Vec::new();
    let mut find = |fingerprint: &str, named: Option<Uuid>, about: About| {
        found.push(finding(fingerprint, named));
        expected.insert(fingerprint.to_string(), about);
    };
    for kind in kinds.filter(|kind| ![ABOUT_THE_PROJECT, "DataAsset"].contains(kind)) {
        let resource = stored(&pool, kind, project_id, json!({})).await?;
        find(
            kind,
            Some(resource),
            (Some(kind.to_string()), Some(resource), None),
        );
    }
    let of_table = (Some("DataAsset".to_string()), Some(table), Some(store));
    find("a table", Some(table), of_table.clone());
    let check = stored(
        &pool,
        "DataCheck",
        project_id,
        json!({ "dataAssetId": table }),
    )
    .await?;
    find("a check of the table", Some(check), of_table);
    let whole = (Some("Project".to_string()), Some(project_id), None);
    find("the project", Some(project_id), whole);

    // A resource of another project, one that nobody knows, and none at all.
    let elsewhere = stored(&pool, "Host", other_project, json!({})).await?;
    let unknown: About = (None, None, None);
    find("elsewhere", Some(elsewhere), unknown.clone());
    find("the other project", Some(other_project), unknown.clone());
    find("unknown", Some(Uuid::new_v4()), unknown.clone());
    find("nothing", None, unknown);

    let nothing_set_apart = SetApart::default();
    for some in found.chunks(8) {
        let filed =
            upsert_candidates(&pool, project_id, some, Utc::now(), &nothing_set_apart).await;
        assert_eq!(filed.created.len(), some.len(), "{filed:?}");
    }
    assert_eq!(told(&pool, project_id).await?, expected);
    Ok(())
}

/// A finding that comes again writes what it is about on an insight that did not say it, and one
/// that can no longer tell leaves what was written.
#[tokio::test]
async fn an_insight_found_again_says_what_it_is_about() -> Outcome {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let app = stored(&pool, "RumApplication", project_id, json!({})).await?;
    let nothing_set_apart = SetApart::default();
    let of_app = (Some("RumApplication".to_string()), Some(app), None);
    for (named, about) in [
        (None, (None, None, None)),
        (Some(app), of_app.clone()),
        (Some(Uuid::new_v4()), of_app.clone()),
        (None, of_app),
    ] {
        let found = [finding("slow page", named)];
        upsert_candidates(&pool, project_id, &found, Utc::now(), &nothing_set_apart).await;
        let expected = BTreeMap::from([("slow page".to_string(), about)]);
        assert_eq!(told(&pool, project_id).await?, expected);
    }
    Ok(())
}

/// A service and a Proxmox cluster are both called checkout, and each has a new exception and more
/// error logs than usual.
#[tokio::test]
async fn an_insight_names_a_cluster_and_takes_it_for_no_service() -> Outcome {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service = seed_service(&pool, project_id, "checkout").await?;
    let now = Utc::now();
    let known_since = (now - Duration::days(30)).to_rfc3339();
    let called = json!({ "name": "checkout", "createdAt": known_since });
    let cluster = stored(&pool, "ProxmoxCluster", project_id, called).await?;
    let mut logs = Vec::new();
    for (entity_id, fingerprint) in [(service, "fp-service"), (cluster, "fp-cluster")] {
        seed_exception(
            &pool,
            ExceptionSeed {
                project_id,
                entity_id,
                message: "card declined",
                fingerprint,
                count: 5,
                first_seen_at: now - Duration::hours(1),
                error_class: "unknown",
                merged_into: None,
            },
        )
        .await?;
        let ago = (0..150).map(|index| Duration::seconds(10 + index * 10));
        for ago in ago.chain([Duration::days(2)]) {
            let (body, nothing, at) = ("the payment failed", json!({}), now - ago);
            logs.push(log_row(
                project_id, entity_id, "Error", body, "", nothing, at,
            ));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    for (created, refreshed) in [(4, 0), (0, 4)] {
        let summary = scanner.scan_all_projects(&never_out_of_time).await;
        assert_eq!(
            (summary.created, summary.refreshed),
            (created, refreshed),
            "{summary:?}"
        );
        for row in insights(&pool, project_id).await? {
            let title: String = row.try_get("title")?;
            assert!(title.ends_with(" in checkout"), "{title}");
            assert_eq!(row.try_get::<String, _>("serviceName")?, "checkout");
            let (kind, id, _) = about_of(&row)?;
            let service_id: Option<Uuid> = row.try_get("telemetryServiceId")?;
            // The findings it is grouped with, itself among them.
            let evidence: Value = row.try_get("evidence")?;
            let grouped = evidence["correlation"]["correlatedSummaries"].as_array();
            let told = (kind.as_deref(), service_id, grouped.map(Vec::len));
            let expected = if id == Some(cluster) {
                (Some("ProxmoxCluster"), None, None)
            } else {
                (Some("Service"), Some(service), Some(2))
            };
            assert_eq!(told, expected, "{title}");
        }
        // The insights that said the cluster's id say its name when they are found again.
        sqlx::query(
            r#"UPDATE "AIInsight" SET "title" = 'Errors in ' || "resourceId"::text,
                      "serviceName" = "resourceId"::text WHERE "resourceId" = $1"#,
        )
        .bind(cluster)
        .execute(&pool)
        .await?;
    }
    Ok(())
}

/// Three findings of one shop, about its web application, a host and a table: each tells of the
/// others that its readers may read.
#[tokio::test]
async fn an_insight_tells_of_the_findings_that_nothing_sets_apart() -> Outcome {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let app = stored(&pool, "RumApplication", project_id, json!({})).await?;
    let host = stored(&pool, "Host", project_id, json!({})).await?;
    let (store, table) = seed_table(&pool, project_id).await?;
    let found = [
        finding("of the app", Some(app)),
        finding("of the host", Some(host)),
        finding("of the table", Some(table)),
    ];
    let everything = vec!["of the app", "of the host", "of the table"];
    let tells_of = async |set_apart: &[Uuid],
                          found: &[InsightCandidate]|
           -> Outcome<BTreeMap<String, Vec<String>>> {
        let set_apart = SetApart::of(set_apart.iter().map(Uuid::to_string));
        upsert_candidates(&pool, project_id, found, Utc::now(), &set_apart).await;
        let mut tells_of = BTreeMap::new();
        for row in insights(&pool, project_id).await? {
            let evidence: Value = row.try_get("evidence")?;
            let summaries = evidence["correlation"]["correlatedSummaries"].as_array();
            let mut others: Vec<String> = summaries
                .into_iter()
                .flatten()
                .filter_map(|other| Some(other["fingerprint"].as_str()?.to_string()))
                .collect();
            others.sort_unstable();
            tells_of.insert(row.try_get("fingerprint")?, others);
        }
        Ok(tells_of)
    };

    let open = tells_of(&[], &found).await?;
    for finding in &everything {
        assert_eq!(open[*finding], everything);
    }
    // The host is found again, and the others are read from their rows.
    let narrowed = tells_of(&[app, store], &found[1..2]).await?;
    assert_eq!(narrowed["of the host"], ["of the host"]);
    let narrowed = tells_of(&[app], &found[1..2]).await?;
    assert_eq!(narrowed["of the host"], ["of the host", "of the table"]);
    Ok(())
}
