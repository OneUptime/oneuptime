//! The tree of network sites: where a site may be, what goes along when it moves, and what
//! another rule for its status does.

use super::{with, Network};
use crate::support::{on_a_stack_of_its_own, TestResult};
use serde_json::{json, Value};
use uuid::Uuid;

impl Network {
    /// The sites from the top of the tree down to `site`, as its path and its depth say.
    async fn path_of(&self, site: Uuid) -> TestResult<Vec<Uuid>> {
        let (path, depth): (String, i32) = sqlx::query_as(
            r#"SELECT "materializedPath", "depth" FROM "NetworkSite" WHERE "_id" = $1"#,
        )
        .bind(site)
        .fetch_one(self.pool())
        .await?;
        let ids = path.split('/').filter(|id| !id.is_empty());
        let ids = ids.map(Uuid::parse_str).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(usize::try_from(depth)? + 1, ids.len(), "{path}");
        Ok(ids)
    }
}

/// The words in which the server refused a save.
fn why_not<T: std::fmt::Debug>(saved: TestResult<T>) -> TestResult<String> {
    match saved {
        Ok(saved) => Err(format!("this was saved: {saved:?}").into()),
        Err(refusal) => Ok(refusal.to_string()),
    }
}

/// Issue #17605: the site types of a project say which are above which. A site may be at the top
/// whatever its type, and may leave levels out. Only what turns the types around is refused.
#[test]
fn a_site_may_be_wherever_its_type_allows() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let first = network.site_of_type("Unit", "Store 1", json!({})).await?;
        let holding = network.site_of_type("Account Type", "Holding", json!({}));
        let holding = json!({ "parentSiteId": holding.await? });
        let region = network.site_of_type("Region", "North", holding).await?;
        let in_region = json!({ "parentSiteId": region });
        let store = network.site_of_type("Unit", "Store 2", in_region.clone());
        let store = store.await?;
        let market = network.site_of_type("Market", "Hamburg", in_region.clone());
        let market = market.await?;

        // The settings of a site name its type and its parent whenever they are saved.
        let unit = json!({ "networkSiteTypeId": network.site_type("Unit").await? });
        let settings = with(unit.clone(), in_region.clone());
        let settings = with(settings, json!({ "description": "At the harbour" }));
        network.update("NetworkSite", &[store], settings).await?;

        let without_type = with(json!({ "name": "Kiosk" }), in_region.clone());
        let without_type = network.create("NetworkSite", without_type).await;
        assert_eq!(
            why_not(without_type)?,
            "A network site with a parent must have a network site type."
        );
        let below_market = json!({ "parentSiteId": market });
        let south = network.site_of_type("Region", "South", below_market);
        assert_eq!(
            why_not(south.await)?,
            "A site of network site type \"Region\" cannot be placed under a site of network site type \"Market\", because \"Market\" sits below \"Region\" in the site type hierarchy."
        );
        let above_region = json!({ "networkSiteTypeId": network.site_type("Market").await? });
        let holding = network.path_of(region).await?[0];
        let units_have_no_sites =
            "Sites of network site type \"Unit\" are unit level, so they cannot have child sites.";
        for (sites, write, words) in [
            (vec![first], json!({ "parentSiteId": store }), units_have_no_sites),
            (vec![region], unit, units_have_no_sites),
            (
                vec![region],
                json!({ "networkSiteTypeId": null }),
                "A network site with a parent must have a network site type.",
            ),
            (
                vec![holding],
                json!({ "networkSiteTypeId": null }),
                "A network site with child sites must have a network site type.",
            ),
            (
                vec![holding],
                above_region,
                "A site of network site type \"Region\" cannot be placed under a site of network site type \"Market\", because \"Market\" sits below \"Region\" in the site type hierarchy.",
            ),
            // Of several, each has to fit.
            (
                vec![first, holding],
                in_region,
                "Cannot move a site under itself or one of its own descendants.",
            ),
        ] {
            let written = network.update("NetworkSite", &sites, write.clone()).await;
            assert_eq!(why_not(written)?, words, "{write}");
        }
        assert_eq!(network.path_of(first).await?, [first]);
        Ok(())
    })
}

/// Issue #17605: what is below a site goes along when it moves, alone or with others, and the
/// lowest of it may not come to lie deeper than a tree may be.
#[test]
fn a_site_moves_with_all_that_is_below_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        // Two lines of sites, each below the one before it.
        let mut lines: Vec<Vec<Uuid>> = Vec::new();
        for (name, levels) in [("A", 8), ("B", 6)] {
            let mut line: Vec<Uuid> = Vec::new();
            for level in 1..=levels {
                let above = json!({ "parentSiteId": line.last() });
                let name = format!("{name}{level}");
                line.push(network.site_of_type("Other", &name, above).await?);
            }
            lines.push(line);
        }
        let [a, b] = lines.as_slice() else {
            return Err("two lines".into());
        };

        let below_the_lowest = json!({ "parentSiteId": a[7] });
        let moved = network.update("NetworkSite", &b[..1], below_the_lowest);
        assert_eq!(
            why_not(moved.await)?,
            "A network site hierarchy can be at most 13 levels deep, and this placement would make it deeper. Move the sites below it first, or attach this one higher up."
        );
        assert_eq!(network.path_of(b[5]).await?, *b);

        let above_the_lowest = json!({ "parentSiteId": a[6] });
        network
            .update("NetworkSite", &[b[0]], above_the_lowest)
            .await?;
        let of_both = [&a[..7], b].concat();
        assert_eq!(network.path_of(b[5]).await?, of_both);

        // Both sites below that one to the top, in one write.
        let to_the_top = json!({ "parentSiteId": null });
        let below = [a[7], b[0]];
        network.update("NetworkSite", &below, to_the_top).await?;
        assert_eq!(network.path_of(a[7]).await?, [a[7]]);
        assert_eq!(network.path_of(b[5]).await?, *b);

        // And below the other's top, where each has its own place.
        let below_a = json!({ "parentSiteId": a[0] });
        network.update("NetworkSite", &below, below_a).await?;
        assert_eq!(network.path_of(a[7]).await?, [a[0], a[7]]);
        assert_eq!(network.path_of(b[5]).await?, [&a[..1], b].concat());
        Ok(())
    })
}

/// Issue #17608: another rule for the status of a site counts within seconds, for one site and
/// for several in one write.
#[test]
fn a_site_is_judged_by_its_new_rule_at_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let mut sites = Vec::new();
        for (name, subnet) in [("Hamburg", "10.90.1"), ("Bremen", "10.90.2")] {
            let site = network.site(name, json!({})).await?;
            let mut devices = Vec::new();
            for host in 1..=4 {
                let address = format!("{subnet}.{host}");
                let device = network.device(&address, json!({ "siteId": site }));
                devices.push(device.await?);
            }
            network
                .poll(&devices[..3], "a device that is only pinged answers")
                .await?;
            network
                .poll(
                    &devices[3..],
                    "a device that is only pinged does not answer",
                )
                .await?;
            sites.push(site);
        }
        let share = json!({ "healthRollupPolicy": "PercentThreshold",
                            "offlineThresholdPercent": 50 });
        let mut history = vec!["Operational", "Offline"];
        for (rule, status) in [
            (share, "Degraded"),
            (json!({ "offlineThresholdPercent": 20 }), "Offline"),
        ] {
            network.update("NetworkSite", &sites, rule).await?;
            network.settled().await?;
            history.push(status);
            for site in &sites {
                assert_eq!(network.history(*site).await?, history);
            }
        }
        let back: Value = json!({ "offlineThresholdPercent": 26 });
        network.update("NetworkSite", &sites[..1], back).await?;
        network.settled().await?;
        assert_eq!(network.history(sites[1]).await?, history);
        history.push("Degraded");
        assert_eq!(network.history(sites[0]).await?, history);
        Ok(())
    })
}
