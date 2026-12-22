//! The MACs of the project's devices, learned from who has which address (Node's
//! `DeviceMacLearningUtil` and `NetworkDeviceMacLearningUtil`): a router's ARP table or a
//! controller's client list says which MAC is at a device's address, and that is what puts a
//! device a switch only knows by MAC - a ping-only register, a handset - on the map.
//!
//! An address is trusted only when one device of the same site has it and it has one MAC. A
//! MAC a person typed is never changed, one that was learned is corrected, and what the table
//! said is recorded on the device either way, with who said it and when.

use crate::infra_jobs::discovered_inventory::{
    clean_discovered_text, merge_discovered_details, DiscoveredDetailsPatch, WhenHeld,
};
use crate::network_controller::meraki::normalize_mac;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// Addresses looked up at a time (`HOSTNAME_LOOKUP_CHUNK_SIZE`).
const LOOKUP_CHUNK: usize = 500;
/// The longest a reader's id or name is.
const READER_TEXT: usize = 100;

/// A MAC that is still the same is recorded again after this
/// (`MAC_OBSERVATION_REFRESH_INTERVAL_IN_MS`).
fn observation_refresh() -> Duration {
    Duration::hours(1)
}

/// Whose table it is (`NetworkDeviceDiscoveryReader`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reader {
    /// A network device's ARP table.
    NetworkDevice {
        /// The device.
        id: Uuid,
        /// Its name.
        name: String,
    },
    /// A network controller's client list.
    NetworkController {
        /// The connection.
        id: Uuid,
        /// Its name.
        name: String,
    },
}

impl Reader {
    /// A discovered value as this reader gives it (`buildDiscoveredValue`).
    fn entry(&self, mac: &str, read_at: DateTime<Utc>) -> Value {
        let (kind, method, id, name) = match self {
            Self::NetworkDevice { id, name } => ("networkDevice", "arpTable", id, name),
            Self::NetworkController { id, name } => {
                ("networkController", "controllerClientList", id, name)
            }
        };
        let mut read_by = Map::new();
        read_by.insert("type".to_string(), json!(kind));
        read_by.insert("id".to_string(), json!(id.to_string()));
        if let Some(name) = clean_discovered_text(Some(name), READER_TEXT) {
            read_by.insert("name".to_string(), json!(name));
        }
        json!({
            "value": mac,
            "method": method,
            "readBy": read_by,
            "readAt": read_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        })
    }
}

/// A device at one of the addresses (`MacObservationCandidateDevice`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Candidate {
    id: Uuid,
    hostname: String,
    site_id: Option<Uuid>,
    /// Its MAC column, as it is.
    mac: Option<String>,
    is_learned: bool,
    observed_mac: Option<String>,
    observed_at: Option<DateTime<Utc>>,
}

impl Candidate {
    fn has_mac(&self) -> bool {
        self.mac
            .as_deref()
            .is_some_and(|mac| !mac.trim().is_empty())
    }

    fn stored_mac(&self) -> Option<String> {
        self.mac.as_deref().and_then(normalize_mac)
    }

    /// `isReadAfter`: the device was read later than this table was.
    fn is_read_after(&self, now: DateTime<Utc>) -> bool {
        self.observed_at.is_some_and(|at| at > now)
    }
}

/// What one table teaches: the MACs to learn, each with the one it replaces, and those to
/// record as seen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Lessons {
    learn: Vec<(Uuid, String, Option<String>)>,
    observe: Vec<(Uuid, String)>,
}

/// `getTrustedBindings`, `planMacLearning` and `planMacObservations`.
fn plan(
    bindings: &[(String, String)],
    candidates: &[Candidate],
    site_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Lessons {
    let mut macs_by_address: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (mac, address) in bindings {
        if let (Some(mac), false) = (normalize_mac(mac), address.trim().is_empty()) {
            macs_by_address
                .entry(address.trim())
                .or_default()
                .insert(mac);
        }
    }
    let mut at_address: BTreeMap<&str, Vec<&Candidate>> = BTreeMap::new();
    for candidate in candidates.iter().filter(|device| device.site_id == site_id) {
        let address = candidate.hostname.trim();
        if macs_by_address.contains_key(address) {
            at_address.entry(address).or_default().push(candidate);
        }
    }
    let mut lessons = Lessons::default();
    for (address, devices) in at_address {
        let macs = macs_by_address.get(address);
        let ([device], Some(macs)) = (devices.as_slice(), macs) else {
            continue;
        };
        let (Some(mac), 1) = (macs.first(), macs.len()) else {
            continue;
        };
        let is_late = device.is_read_after(now);
        if !device.has_mac() {
            lessons.learn.push((device.id, mac.clone(), None));
        } else if device.is_learned && device.stored_mac().as_ref() != Some(mac) && !is_late {
            lessons
                .learn
                .push((device.id, mac.clone(), device.mac.clone()));
        }
        if is_late {
            continue;
        }
        let recorded = device.observed_mac.as_deref().and_then(normalize_mac);
        let is_typed = device.has_mac() && !device.is_learned;
        let is_to_record = if is_typed && device.stored_mac().as_ref() == Some(mac) {
            // The person is right: only what was recorded otherwise is put straight.
            recorded.is_some_and(|recorded| recorded != *mac)
        } else if recorded.as_ref() != Some(mac) {
            true
        } else {
            device
                .observed_at
                .is_none_or(|at| now - at >= observation_refresh())
        };
        if is_to_record {
            lessons.observe.push((device.id, mac.clone()));
        }
    }
    lessons.learn.sort_by_key(|(device, _, _)| *device);
    lessons.observe.sort_by_key(|(device, _)| *device);
    lessons
}

async fn devices_at(
    pool: &PgPool,
    project_id: Uuid,
    addresses: &[String],
) -> Result<Vec<Candidate>, sqlx::Error> {
    let mut devices = Vec::new();
    for chunk in addresses.chunks(LOOKUP_CHUNK) {
        let rows = sqlx::query(
            r#"SELECT "_id", "hostname", "siteId", "macAddress",
                 COALESCE("isMacAddressLearned", false) AS "isLearned",
                 "discoveredDetails" -> 'macAddress' ->> 'value' AS "observedMac",
                 "discoveredDetails" -> 'macAddress' ->> 'readAt' AS "observedAt"
               FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
                 AND "hostname" = ANY($2::text[])"#,
        )
        .bind(project_id)
        .bind(chunk)
        .fetch_all(pool)
        .await?;
        for row in &rows {
            let observed_at: Option<String> = row.try_get("observedAt")?;
            devices.push(Candidate {
                id: row.try_get("_id")?,
                hostname: row
                    .try_get::<Option<String>, _>("hostname")?
                    .unwrap_or_default(),
                site_id: row.try_get("siteId")?,
                mac: row.try_get("macAddress")?,
                is_learned: row.try_get("isLearned")?,
                observed_mac: row.try_get("observedMac")?,
                observed_at: observed_at
                    .and_then(|at| DateTime::parse_from_rfc3339(at.trim()).ok())
                    .map(|at| at.with_timezone(&Utc)),
            });
        }
    }
    Ok(devices)
}

/// `learnFromArpBindings`: the MACs learned from who has which address - `(mac, address)` - in
/// a site, as `reader` read it at `now`. Returns how many devices learned theirs.
pub async fn learn_from_bindings(
    pool: &PgPool,
    project_id: Uuid,
    site_id: Option<Uuid>,
    bindings: &[(String, String)],
    reader: &Reader,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let addresses: Vec<String> = bindings
        .iter()
        .map(|(_, address)| address.trim().to_string())
        .filter(|address| !address.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let candidates = devices_at(pool, project_id, &addresses).await?;
    let lessons = plan(bindings, &candidates, site_id, now);
    let mut learned = 0;
    for (device_id, mac, previous) in &lessons.learn {
        // A device another writer holds, or whose MAC changed meanwhile, is planned again by
        // the next table.
        learned += sqlx::query(
            r#"UPDATE "NetworkDevice" SET "macAddress" = $3, "isMacAddressLearned" = true,
                 "updatedAt" = now()
               WHERE "_id" IN (
                 SELECT "_id" FROM "NetworkDevice"
                 WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   AND "macAddress" IS NOT DISTINCT FROM $4
                 FOR NO KEY UPDATE SKIP LOCKED
               )"#,
        )
        .bind(device_id)
        .bind(project_id)
        .bind(mac)
        .bind(previous)
        .execute(pool)
        .await?
        .rows_affected();
    }
    let patches: Vec<DiscoveredDetailsPatch> = lessons
        .observe
        .iter()
        .map(|(device_id, mac)| DiscoveredDetailsPatch {
            device_id: *device_id,
            set: Map::from_iter([("macAddress".to_string(), reader.entry(mac, now))]),
            unset: Vec::new(),
        })
        .collect();
    if let Err(error) = merge_discovered_details(pool, project_id, &patches, WhenHeld::Leave).await
    {
        tracing::error!(
            "The MAC addresses {} gives its neighbours could not be recorded: {error}",
            match reader {
                Reader::NetworkDevice { id, .. } => format!("the ARP table of network device {id}"),
                Reader::NetworkController { id, .. } =>
                    format!("network controller connection {id}"),
            }
        );
    }
    Ok(learned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "00:11:22:33:44:55";
    const OTHER: &str = "00:11:22:33:44:66";

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    fn device(id: u128, address: &str) -> Candidate {
        Candidate {
            id: Uuid::from_u128(id),
            hostname: address.to_string(),
            ..Candidate::default()
        }
    }

    fn table(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(mac, address)| (mac.to_string(), address.to_string()))
            .collect()
    }

    #[test]
    fn a_device_without_a_mac_learns_it_and_it_is_recorded() {
        let lessons = plan(
            &table(&[(MAC, "10.0.0.9")]),
            &[device(1, "10.0.0.9")],
            None,
            now(),
        );
        assert_eq!(
            lessons,
            Lessons {
                learn: vec![(Uuid::from_u128(1), MAC.to_string(), None)],
                observe: vec![(Uuid::from_u128(1), MAC.to_string())],
            }
        );
    }

    #[test]
    fn a_typed_mac_stays_and_a_learned_one_is_corrected() {
        let typed = Candidate {
            mac: Some(OTHER.to_string()),
            ..device(1, "10.0.0.9")
        };
        let learned = Candidate {
            mac: Some(OTHER.to_string()),
            is_learned: true,
            ..device(2, "10.0.0.10")
        };
        let lessons = plan(
            &table(&[(MAC, "10.0.0.9"), (MAC, "10.0.0.10")]),
            &[typed, learned],
            None,
            now(),
        );
        assert_eq!(
            lessons.learn,
            vec![(Uuid::from_u128(2), MAC.to_string(), Some(OTHER.to_string()))]
        );
        assert_eq!(lessons.observe.len(), 2);
    }

    #[test]
    fn an_address_that_is_not_one_device_with_one_mac_teaches_nothing() {
        let site = Some(Uuid::from_u128(77));
        let elsewhere = Candidate {
            site_id: site,
            ..device(1, "10.0.0.9")
        };
        let nothing = |rows: &[(&str, &str)], devices: &[Candidate]| {
            plan(&table(rows), devices, None, now()) == Lessons::default()
        };
        // Two devices at the address, two MACs at it, a device of another site.
        assert!(nothing(
            &[(MAC, "10.0.0.9")],
            &[device(1, "10.0.0.9"), device(2, "10.0.0.9")]
        ));
        assert!(nothing(
            &[(MAC, "10.0.0.9"), (OTHER, "10.0.0.9")],
            &[device(1, "10.0.0.9")]
        ));
        assert!(nothing(&[(MAC, "10.0.0.9")], &[elsewhere]));
    }

    #[test]
    fn what_was_read_later_is_not_undone_and_the_same_is_recorded_hourly() {
        let seen = |mac: &str, minutes_ago: i64| Candidate {
            mac: Some(mac.to_string()),
            is_learned: true,
            observed_mac: Some(mac.to_string()),
            observed_at: Some(now() - Duration::minutes(minutes_ago)),
            ..device(1, "10.0.0.9")
        };
        let rows = table(&[(MAC, "10.0.0.9")]);
        let lessons = |device: Candidate| plan(&rows, &[device], None, now());
        assert_eq!(lessons(seen(OTHER, -5)), Lessons::default());
        assert_eq!(lessons(seen(MAC, 30)), Lessons::default());
        assert_eq!(lessons(seen(MAC, 61)).observe.len(), 1);
        assert_eq!(lessons(seen(OTHER, 5)).learn.len(), 1);
    }

    #[test]
    fn what_is_recorded_names_its_reader() {
        let id = Uuid::from_u128(5);
        let entry = Reader::NetworkController {
            id,
            name: "HQ".to_string(),
        }
        .entry(MAC, now());
        assert_eq!(
            entry,
            json!({
                "value": MAC,
                "method": "controllerClientList",
                "readBy": { "type": "networkController", "id": id.to_string(), "name": "HQ" },
                "readAt": "2025-12-17T10:00:00.000Z",
            })
        );
        let entry = Reader::NetworkDevice {
            id,
            name: String::new(),
        }
        .entry(MAC, now());
        assert_eq!(entry["method"], "arpTable");
        assert_eq!(entry["readBy"].get("name"), None);
    }

    #[tokio::test]
    async fn network_mac_learning_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'MacLearn', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("ml-{pid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "isArchived", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'dev-1', $3, '10.1.2.3', FALSE, 1, NOW(), NOW())"#,
        )
        .bind(dev_id)
        .bind(pid)
        .bind(format!("ml-d-{dev_id}"))
        .execute(&pool)
        .await?;

        let reader = Reader::NetworkDevice {
            id: Uuid::new_v4(),
            name: "Core Router".to_string(),
        };
        let learned = learn_from_bindings(
            &pool,
            pid,
            None,
            &[(MAC.to_string(), "10.1.2.3".to_string())],
            &reader,
            now(),
        )
        .await?;
        assert_eq!(learned, 1);

        // Second call with updated MAC corrects learned MAC
        let corrected = learn_from_bindings(
            &pool,
            pid,
            None,
            &[(OTHER.to_string(), "10.1.2.3".to_string())],
            &Reader::NetworkController {
                id: Uuid::new_v4(),
                name: "Meraki".to_string(),
            },
            now() + Duration::hours(2),
        )
        .await?;
        assert_eq!(corrected, 1);
        Ok(())
    }
}
