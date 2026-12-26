//! What a network site gives its devices: a probe, once, when they come to it, and its SNMP
//! credential profile, which counts at every poll for as long as the site has it.

use super::{with, Network};
use crate::support::{on_a_stack_of_its_own, TestResult};
use serde_json::{json, Value};
use uuid::Uuid;

impl Network {
    /// A probe of the project, or of another.
    async fn another_probe(&self, project: Uuid) -> TestResult<Uuid> {
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe"
                 ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, $2, $1::text, 'Another', $1::text, '18.8.0', FALSE)"#,
        )
        .bind(probe)
        .bind(project)
        .execute(self.pool())
        .await?;
        Ok(probe)
    }

    /// A device that is saved without a word about its probe.
    async fn without_probe(&self, address: &str, more: Value) -> TestResult<Uuid> {
        let device = with(json!({ "name": address, "hostname": address }), more);
        self.create("NetworkDevice", device).await
    }

    async fn probe_of(&self, device: Uuid) -> TestResult<Option<Uuid>> {
        let probe = sqlx::query_scalar(r#"SELECT "probeId" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device)
            .fetch_one(self.pool())
            .await?;
        Ok(probe)
    }
}

/// Issue #17607: a device that comes to a site without a probe is polled by the site's default
/// probe, or by that of the nearest site above that names one.
#[test]
fn a_device_that_comes_to_a_site_without_a_probe_takes_the_sites() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let of_the_region: Uuid = serde_json::from_value(network.probe["probeId"].clone())?;
        let region = json!({ "probeId": of_the_region });
        let region = network.site_of_type("Region", "North", region).await?;
        let below_region = json!({ "parentSiteId": region });
        let market = network.site_of_type("Market", "Hamburg", below_region.clone());
        let market = market.await?;
        let store = json!({ "parentSiteId": market });
        let store = network.site_of_type("Unit", "Store 1", store).await?;
        let of_the_market = network.another_probe(network.project).await?;
        let own_market = with(below_region, json!({ "probeId": of_the_market }));
        let own_market = network.site_of_type("Market", "Bremen", own_market).await?;
        let own_store = json!({ "parentSiteId": own_market });
        let own_store = network.site_of_type("Unit", "Store 2", own_store).await?;
        let nowhere = network.site("Warehouse", json!({})).await?;

        // Added to a site.
        for (address, site, probe) in [
            ("10.80.0.1", store, Some(of_the_region)),
            ("10.80.0.2", own_store, Some(of_the_market)),
            ("10.80.0.3", nowhere, None),
        ] {
            let device = network.without_probe(address, json!({ "siteId": site }));
            assert_eq!(network.probe_of(device.await?).await?, probe, "{address}");
        }

        // Moved into one, alone and together, and put there by a rule.
        let mut devices = Vec::new();
        for address in ["10.80.1.1", "10.80.1.2", "10.80.1.3"] {
            devices.push(network.without_probe(address, json!({})).await?);
        }
        let into_the_store = json!({ "siteId": store });
        network.handed_out().await?;
        for moved in [&devices[..1], &devices[1..]] {
            network
                .update("NetworkDevice", moved, into_the_store.clone())
                .await?;
            for device in moved {
                assert_eq!(network.probe_of(*device).await?, Some(of_the_region));
            }
            // It is polled at once.
            assert_eq!(network.handed_out().await?.len(), moved.len());
        }
        let rule = json!({ "siteId": store, "subnetCidr": "10.80.2.0/24", "priority": 1 });
        network.create("NetworkSiteAssignmentRule", rule).await?;
        let filed = network.without_probe("10.80.2.1", json!({})).await?;
        assert_eq!(network.probe_of(filed).await?, Some(of_the_region));

        // Not one that has a probe, nor one that a monitor watches, nor against what the write
        // says itself.
        let own = network.another_probe(network.project).await?;
        let monitor = json!({ "name": "Printer", "monitorType": "Manual" });
        let monitor = network.create("Monitor", monitor).await?;
        let watched = json!({ "monitoringMethod": "Monitor", "monitorId": monitor });
        for (address, device, write, probe) in [
            ("10.80.3.1", json!({ "probeId": own }), json!({}), Some(own)),
            ("10.80.3.2", watched, json!({}), None),
            ("10.80.3.3", json!({}), json!({ "probeId": null }), None),
        ] {
            let device = network.without_probe(address, device).await?;
            let write = with(into_the_store.clone(), write);
            network.update("NetworkDevice", &[device], write).await?;
            assert_eq!(network.probe_of(device).await?, probe, "{address}");
        }

        // A site saved before that was checked can name a probe of another project.
        let strangers = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Strangers', $1::text)"#,
        )
        .bind(strangers)
        .execute(network.pool())
        .await?;
        let of_strangers = network.another_probe(strangers).await?;
        sqlx::query(r#"UPDATE "NetworkSite" SET "probeId" = $2 WHERE "_id" = $1"#)
            .bind(nowhere)
            .bind(of_strangers)
            .execute(network.pool())
            .await?;
        let device = network.without_probe("10.80.4.1", json!({ "siteId": nowhere }));
        assert_eq!(network.probe_of(device.await?).await?, None);

        // Another default is for the devices that come after it.
        let other = json!({ "probeId": of_the_market });
        network.update("NetworkSite", &[region], other).await?;
        assert_eq!(network.probe_of(filed).await?, Some(of_the_region));
        let later = network.without_probe("10.80.0.4", json!({ "siteId": store }));
        assert_eq!(network.probe_of(later.await?).await?, Some(of_the_market));
        Ok(())
    })
}

/// Issue #17607: the SNMP profile of a site is read at every poll of its devices, so another one
/// counts for the devices that it has, and none leaves them to be pinged.
#[test]
fn a_sites_snmp_profile_counts_at_every_poll_of_its_devices() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let mut profiles = Vec::new();
        for community in ["first", "second"] {
            let profile = json!({ "name": community, "snmpVersion": "V2c",
                                  "snmpCommunityString": community });
            let profile = network.create("NetworkSnmpCredentialProfile", profile);
            profiles.push((community, profile.await?));
        }
        let site = json!({ "snmpCredentialProfileId": profiles[0].1 });
        let site = network.site("Hanover", site).await?;
        network
            .device("10.81.0.1", json!({ "siteId": site }))
            .await?;
        for profile in [Some(profiles[0]), Some(profiles[1]), None] {
            let id = profile.map(|(_, id)| id);
            let of_the_site = json!({ "snmpCredentialProfileId": id });
            network.update("NetworkSite", &[site], of_the_site).await?;
            sqlx::query(r#"UPDATE "NetworkDevice" SET "nextPollAt" = now()"#)
                .execute(network.pool())
                .await?;
            let devices = network.handed_out().await?;
            let read_with: Vec<&Value> = devices
                .iter()
                .map(|device| &device["snmpMonitor"]["communityString"])
                .collect();
            let community = json!(profile.map(|(community, _)| community));
            assert_eq!(read_with, [&community]);
        }
        Ok(())
    })
}
