//! The site of a device on the metrics a poll writes (#22005), so that a chart can be grouped by
//! site: the one the device is at when it is polled.

use super::*;
use crate::promql_monitors::answer_of;
use std::collections::{BTreeMap, BTreeSet};

/// The page that says how to chart devices by site.
const GUIDE: &str = include_str!(
    "../../../../../../packages/App/FeatureSet/Docs/Content/en/monitor/network-device-monitor.md"
);

/// The names of a site that the metrics of a poll give it, `None` for one it does not say.
type Named = [Option<String>; 3];

impl Network {
    /// A site of the project, with the code that a person gave it.
    async fn site(&self, name: &str, code: Option<&str>) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "code")
               VALUES (gen_random_uuid(), 1, $1, $2, gen_random_uuid()::text, $3)
               RETURNING "_id""#,
        )
        .bind(self.seeded.project_id)
        .bind(name)
        .bind(code)
        .fetch_one(&self.pool)
        .await
    }

    async fn moved(&self, device: Uuid, site: Option<Uuid>) -> TestResult {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "siteId" = $2 WHERE "_id" = $1"#)
            .bind(device)
            .bind(site)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What the metrics of `device` call its site, poll by poll. The metrics of one poll all name
    /// the same site, and an attribute picker lists the names they say and no other.
    async fn sites_named(&self, device: Uuid) -> Result<Vec<Named>, TestError> {
        let sql = format!(
            "SELECT toString(time) AS poll,
                    groupUniqArray(mapFilter((key, name) -> startsWith(key, 'site'), attributes))
                      AS sites,
                    arrayFilter(key -> startsWith(key, 'site'), groupUniqArrayArray(attributeKeys))
                      AS keys
             FROM MetricItemV3 WHERE primaryEntityId = '{device}' GROUP BY poll ORDER BY poll"
        );
        let polls: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        let mut named = Vec::new();
        for poll in polls {
            let sites: Vec<BTreeMap<String, String>> =
                serde_json::from_value(poll["sites"].clone())?;
            let [site] = sites.as_slice() else {
                return Err(format!("one site in all of {poll}").into());
            };
            let keys: BTreeSet<String> = serde_json::from_value(poll["keys"].clone())?;
            assert!(site.keys().eq(keys.iter()), "{poll}");
            assert!(site.values().all(|name| !name.is_empty()), "{poll}");
            named.push(["siteId", "siteName", "siteCode"].map(|key| site.get(key).cloned()));
        }
        Ok(named)
    }
}

/// The metrics say where the device is, in full or as much as there is of it, and say nothing of a
/// device that is at no site. What was written before a device moves or a site is renamed stays.
#[tokio::test]
async fn the_metrics_of_a_poll_name_the_site_its_device_is_at() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let coded = network.site(" Store 12 ", Some("NY-12")).await?;
    let plain = network.site("Warehouse", None).await?;
    let gone = network.site("Old store", Some("NY-1")).await?;
    let change = |sql: &'static str, site: Uuid| sqlx::query(sql).bind(site).execute(&network.pool);
    change(
        r#"UPDATE "NetworkSite" SET "deletedAt" = now() WHERE "_id" = $1"#,
        gone,
    )
    .await?;

    let start = Utc::now() - ChronoDuration::hours(1);
    let poll = &network.node["polls"]["SNMP and ping answer"];
    let mut expected: Vec<Named> = Vec::new();
    for (minute, site, named) in [
        (0, None, None),
        (1, Some(coded), Some(("Store 12", Some("NY-12")))),
        (2, Some(plain), Some(("Warehouse", None))),
        (3, Some(gone), None),
        (4, Some(coded), Some(("Store 12", Some("NY-12")))),
    ] {
        network.moved(device, site).await?;
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, poll.clone(), at).await?;
        expected.push(match (site, named) {
            (Some(site), Some((name, code))) => [
                Some(site.to_string()),
                Some(name.into()),
                code.map(Into::into),
            ],
            _ => [None, None, None],
        });
    }
    change(
        r#"UPDATE "NetworkSite" SET "name" = 'Store 12 (new)' WHERE "_id" = $1"#,
        coded,
    )
    .await?;
    let at = start + ChronoDuration::minutes(5);
    network.reported(device, poll.clone(), at).await?;
    let renamed = Some("Store 12 (new)".into());
    expected.push([Some(coded.to_string()), renamed, Some("NY-12".into())]);

    assert_eq!(network.sites_named(device).await?, expected);
    Ok(())
}

/// The query the guide gives draws a line for each site, of all the devices at it, and one for the
/// devices that are at none.
#[tokio::test]
async fn the_query_of_the_guide_draws_a_line_for_each_site() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let store = network.site("Store 12", Some("NY-12")).await?;
    let warehouse = network.site("Warehouse", None).await?;
    let polled = Utc::now() - ChronoDuration::minutes(1);
    for (site, round_trip) in [
        (Some(store), 10.0),
        (Some(store), 30.0),
        (Some(warehouse), 5.0),
        (None, 90.0),
    ] {
        let device = network.device().await?;
        network.moved(device, site).await?;
        let ping = json!({ "isOnline": true, "avgRttMs": round_trip, "packetLossPercent": 0 });
        network.reported(device, pinged(&ping), polled).await?;
    }

    let section = GUIDE.split_once("\n### Charting devices by site\n");
    let example = section.and_then(|(_, section)| section.split_once("```text title=\"PromQL\"\n"));
    let (query, _) = example
        .and_then(|(_, code)| code.split_once("```"))
        .ok_or("the guide has no query")?;
    let now = Utc::now();
    let stores = (&network.pool, &network.clickhouse);
    let answer = answer_of(stores, network.seeded.project_id, query, (now, now)).await?;
    let mut lines: Vec<(Option<&str>, Vec<f64>)> = answer
        .iter()
        .map(|line| {
            let site = line.labels.get("siteName").map(String::as_str);
            (site, line.samples.iter().map(|point| point.value).collect())
        })
        .collect();
    lines.sort_by_key(|(site, _)| *site);
    assert_eq!(
        lines,
        [
            (None, vec![90.0]),
            (Some("Store 12"), vec![20.0]),
            (Some("Warehouse"), vec![5.0]),
        ]
    );
    Ok(())
}
