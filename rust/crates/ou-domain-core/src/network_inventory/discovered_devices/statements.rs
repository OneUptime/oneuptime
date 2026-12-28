//! The statements of the Discovered Devices list (`DiscoveredDeviceQuery`): the devices a
//! project's switches, routers and network controllers have seen, each told apart as the network
//! map tells them apart:
//!
//! - monitored by its MAC: a network device of the project that is not archived has it, compared
//!   by its twelve digits, so that one typed with dashes is the one a switch reports;
//! - monitored by its address: while the sighting is current, such a device is polled at the
//!   address at the same site. Every branch has a `10.0.0.5`, and what is at no site is at one of
//!   its own;
//! - hidden: its node is taken off the map.
//!
//! The network devices are joined as a whole: a site may have thousands of devices seen, and no
//! index finds a network device by its MAC.

use super::request::{Filter, ListRequest, Show, Sort, TextField, TextIs};
use crate::infra_jobs::discovered_inventory::{controller_sighting_window, walk_sighting_window};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_model_hooks::js;
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{Postgres, QueryBuilder, Row};
use uuid::Uuid;

/// The most words of a search, each of which must match (`MAX_DISCOVERED_DEVICE_SEARCH_WORDS`).
const MAX_SEARCH_WORDS: usize = 6;

/// The network devices of the project, `$1`.
const DEVICES: &str = r#"WITH devices AS (
  SELECT d."_id", d."createdAt",
    regexp_replace(lower(COALESCE(d."macAddress", '')), '[^0-9a-f]', '', 'g') AS "macKey",
    btrim(d."hostname") AS "address",
    COALESCE(d."siteId"::text, '') AS "siteKey"
  FROM "NetworkDevice" d
  WHERE d."deletedAt" IS NULL AND NOT d."isArchived" AND d."projectId" = "#;

/// Which of them has a MAC and which is polled at an address, the oldest where several are; the
/// nodes hidden from the map; and the devices seen, as far as how old a current sighting may be.
const SEEN: &str = r#"
),
by_mac AS (
  SELECT DISTINCT ON (d."macKey") d."macKey", d."_id"
  FROM devices d
  WHERE length(d."macKey") = 12
  ORDER BY d."macKey", d."createdAt", d."_id"
),
by_address AS (
  SELECT DISTINCT ON (d."siteKey", d."address") d."siteKey", d."address", d."_id"
  FROM devices d
  WHERE d."address" <> ''
  ORDER BY d."siteKey", d."address", d."createdAt", d."_id"
),
hidden AS (
  SELECT DISTINCT s."nodeKey"
  FROM "NetworkTopologySuppression" s
  WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
),
seen AS (
  SELECT e."_id" AS "id", e."macAddress", e."ipAddress", e."hostname", e."vendor",
    e."classification", e."attachedNetworkDeviceId", e."attachedPortName", e."vlanId",
    e."siteId", e."firstSeenAt", e."lastSeenAt",
    COALESCE(e."attachmentSource", '') <> '' AS "isFromController",
    regexp_replace(lower(e."macAddress"), '[^0-9a-f]', '', 'g') AS "macKey",
    btrim(COALESCE(e."ipAddress", '')) AS "address",
    COALESCE(e."siteId"::text, '') AS "siteKey",
    COALESCE(e."lastSeenAt" >= CASE COALESCE(e."attachmentSource", '') WHEN '' THEN "#;

/// The rest of `seen`, before what narrows it down.
const OF_THE_PROJECT: &str = r#" END, false) AS "isSeenRecently"
  FROM "NetworkEndpoint" e
  WHERE e."projectId" = $1 AND e."deletedAt" IS NULL"#;

const CLASSIFIED: &str = r#"
),
classified AS (
  SELECT s.*,
    COALESCE(m."_id", CASE WHEN s."isSeenRecently" THEN a."_id" END) AS "monitoredDeviceId",
    m."_id" IS NOT NULL AS "isMonitoredByMac",
    h."nodeKey" IS NOT NULL AS "isHidden",
    COALESCE(NULLIF(btrim(s."classification"), ''), NULLIF(btrim(s."hostname"), ''),
      NULLIF(s."address", ''), s."macAddress") AS "name"
  FROM seen s
  LEFT JOIN by_mac m ON m."macKey" = s."macKey"
  LEFT JOIN by_address a ON a."address" = s."address" AND a."siteKey" = s."siteKey"
  LEFT JOIN hidden h ON h."nodeKey" = 'endpoint:' || s."id"::text
)"#;

/// How many of the devices each choice of what to show has.
const COUNTS: &str = r#"
SELECT COUNT(*) AS "all",
  COUNT(*) FILTER (WHERE c."monitoredDeviceId" IS NULL) AS "notMonitored",
  COUNT(c."monitoredDeviceId") AS "monitored",
  COUNT(*) FILTER (WHERE c."monitoredDeviceId" IS NULL AND c."isHidden") AS "hidden"
FROM classified c
WHERE TRUE"#;

/// What a word of a search is looked for in: a word has no line break, so what it is found in is
/// one of them.
const SEARCHED: &str = r#"concat_ws(E'\n', c."classification", c."hostname", c."ipAddress", c."vendor", c."macAddress")"#;

/// An IPv4 address as a number, so that `10.0.0.9` comes before `10.0.0.10`. Any other address
/// comes after them.
const ADDRESS_AS_NUMBER: &str = r#"(CASE WHEN c."address" ~ '^(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])([.](25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])){3}$' THEN c."address"::inet END)"#;

/// Which of a project's discovered devices a statement reads.
#[derive(Debug, Clone, Copy)]
pub(super) struct Scope<'a> {
    pub(super) project: Uuid,
    /// When it is asked: how old a sighting is.
    pub(super) now: DateTime<Utc>,
    /// Those of one site.
    pub(super) site: Option<Uuid>,
    /// These.
    pub(super) ids: Option<&'a [Uuid]>,
}

/// A record a device names.
#[derive(Debug, Serialize)]
pub(super) struct Named {
    pub(super) id: Uuid,
    /// Left out where the person may not read the record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
}

/// A discovered device, as the page reads it (`DiscoveredDeviceRow`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Device {
    pub(super) id: Uuid,
    /// What a person classified it as, what its controller calls it, its address or its MAC: the
    /// first it has.
    pub(super) name: String,
    pub(super) mac_address: String,
    /// Whether the map still draws it.
    pub(super) is_seen_recently: bool,
    /// Whether a network controller saw it, and not a switch or a router that is walked.
    pub(super) is_from_controller: bool,
    pub(super) is_hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) ip_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) classification: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) port_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) vlan_id: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) first_seen_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) last_seen_at: Option<String>,
    /// The network device that saw it.
    pub(super) seen_on: Named,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) site: Option<Named>,
    /// The network device it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) monitored_device: Option<Named>,
    /// What it is recognised as that device by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) monitored_by: Option<&'static str>,
}

impl Device {
    /// A row of [`devices`] or of [`page`].
    pub(super) fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
            let text: Option<String> = row.try_get(column)?;
            let text = text.map(|text| js::trim(&text).to_string());
            Ok(text.filter(|text| !text.is_empty()))
        };
        let time = |column: &str| -> Result<Option<String>, sqlx::Error> {
            let time: Option<DateTime<Utc>> = row.try_get(column)?;
            Ok(time.map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true)))
        };
        let record = |column: &str| -> Result<Option<Named>, sqlx::Error> {
            let id: Option<Uuid> = row.try_get(column)?;
            Ok(id.map(|id| Named { id, name: None }))
        };
        let mac_address = text("macAddress")?.unwrap_or_default();
        let (classification, hostname) = (text("classification")?, text("hostname")?);
        let ip_address = text("ipAddress")?;
        let name = [&classification, &hostname, &ip_address]
            .into_iter()
            .find_map(Clone::clone);
        let monitored_device = record("monitoredDeviceId")?;
        let is_monitored_by_mac: bool = row.try_get("isMonitoredByMac")?;
        let by = if is_monitored_by_mac {
            "macAddress"
        } else {
            "ipAddress"
        };
        let is_hidden: bool = row.try_get("isHidden")?;
        Ok(Self {
            id: row.try_get("id")?,
            name: name.unwrap_or_else(|| mac_address.clone()),
            mac_address,
            is_seen_recently: row.try_get("isSeenRecently")?,
            is_from_controller: row.try_get("isFromController")?,
            // The map draws a monitored device as the device it is.
            is_hidden: is_hidden && monitored_device.is_none(),
            ip_address,
            hostname,
            classification,
            vendor: text("vendor")?,
            port_name: text("attachedPortName")?,
            vlan_id: row.try_get("vlanId")?,
            first_seen_at: time("firstSeenAt")?,
            last_seen_at: time("lastSeenAt")?,
            seen_on: Named {
                id: row.try_get("attachedNetworkDeviceId")?,
                name: None,
            },
            site: record("siteId")?,
            monitored_by: monitored_device.is_some().then_some(by),
            monitored_device,
        })
    }
}

/// The devices of `scope`, each told apart, as `classified c` for what follows.
fn classified(scope: &Scope<'_>) -> QueryBuilder<Postgres> {
    let mut sql = QueryBuilder::new(DEVICES);
    sql.push_bind(scope.project).push(SEEN);
    sql.push_bind(scope.now - walk_sighting_window())
        .push(" ELSE ");
    sql.push_bind(scope.now - controller_sighting_window())
        .push(OF_THE_PROJECT);
    if let Some(site) = scope.site {
        sql.push(r#" AND e."siteId" = "#).push_bind(site);
    }
    if let Some(ids) = scope.ids {
        sql.push(r#" AND e."_id" = ANY("#).push_bind(ids).push(")");
    }
    sql.push(CLASSIFIED);
    sql
}

/// Every device of `scope`.
pub(super) fn devices(scope: &Scope<'_>) -> QueryBuilder<Postgres> {
    let mut sql = classified(scope);
    sql.push("\nSELECT c.*\nFROM classified c\nWHERE TRUE");
    sql
}

/// The devices of `scope` that are asked for, `limit` of them after the first `skip`.
pub(super) fn page(
    scope: &Scope<'_>,
    asked: &ListRequest,
    limit: i64,
    skip: i64,
) -> QueryBuilder<Postgres> {
    let mut sql = devices(scope);
    push_search_and_filters(&mut sql, asked);
    sql.push(match asked.show {
        Show::NotMonitored => r#" AND c."monitoredDeviceId" IS NULL"#,
        Show::Monitored => r#" AND c."monitoredDeviceId" IS NOT NULL"#,
        Show::Hidden => r#" AND c."monitoredDeviceId" IS NULL AND c."isHidden""#,
        Show::All => "",
    });
    sql.push("\nORDER BY ");
    let columns: &[&str] = match asked.sort {
        Sort::LastSeen => &[r#"c."lastSeenAt""#],
        Sort::FirstSeen => &[r#"c."firstSeenAt""#],
        Sort::Name => &[r#"lower(c."name")"#],
        Sort::Vendor => &[r#"lower(NULLIF(btrim(c."vendor"), ''))"#],
        Sort::IpAddress => &[ADDRESS_AS_NUMBER, r#"NULLIF(c."address", '')"#],
    };
    let way = if asked.is_descending { "DESC" } else { "ASC" };
    for column in columns {
        sql.push(format_args!("{column} {way} NULLS LAST, "));
    }
    // Two alike keep their order, so that no page has a device of another.
    sql.push(r#"c."id" LIMIT "#).push_bind(limit);
    sql.push(" OFFSET ").push_bind(skip);
    sql
}

/// How many devices of `scope` each choice of what to show has: see [`COUNTS`].
pub(super) fn counts(scope: &Scope<'_>, asked: &ListRequest) -> QueryBuilder<Postgres> {
    let mut sql = classified(scope);
    sql.push(COUNTS);
    push_search_and_filters(&mut sql, asked);
    sql
}

/// `text` for a `LIKE ... ESCAPE '!'` that takes it as it is written: `10_0` finds no `10.0`.
fn as_written(text: &str) -> String {
    let mut written = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '!' | '%' | '_') {
            written.push('!');
        }
        written.push(c);
    }
    written
}

/// The digits of a MAC, or of a part of one, that a text spells, in any of the ways MACs are
/// written (`getMacSearchHex`): `AA-BB-CC`, `aa:bb:cc`, `aabb.cc`, `aabbcc`. What reads as an
/// address is none: `10.0.0` and `1000` are the start of an IP far more often, so digits alone
/// count only between a MAC's own separators.
fn mac_digits(text: &str) -> Option<String> {
    let text = js::trim(text).to_lowercase();
    let is_digits = |part: &str| part.chars().all(|c| c.is_ascii_hexdigit());
    let digits: String = text
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.') && !js::is_space(*c))
        .collect();
    if text.len() > 64 || !(2..=12).contains(&digits.len()) || !is_digits(&digits) {
        return None;
    }
    let pairs: Vec<&str> = text.split([':', '-']).collect();
    let is_in_pairs = matches!(pairs.as_slice(), [first, _, ..] if !first.is_empty())
        && pairs.iter().all(|pair| pair.len() <= 2 && is_digits(pair));
    let has_letter = digits.contains(|c: char| c.is_ascii_lowercase());
    (is_in_pairs || (digits.len() >= 4 && has_letter)).then_some(digits)
}

fn push_search_and_filters(sql: &mut QueryBuilder<Postgres>, asked: &ListRequest) {
    let words = asked.search.split(js::is_space);
    for word in words.filter(|word| !word.is_empty()).take(MAX_SEARCH_WORDS) {
        sql.push(format_args!(" AND ({SEARCHED} ILIKE "));
        sql.push_bind(format!("%{}%", as_written(word)))
            .push(" ESCAPE '!'");
        if let Some(digits) = mac_digits(word) {
            sql.push(r#" OR c."macKey" LIKE "#)
                .push_bind(format!("%{digits}%"));
        }
        sql.push(")");
    }
    for filter in &asked.filters {
        sql.push(" AND ");
        push_filter(sql, filter);
    }
}

fn push_filter(sql: &mut QueryBuilder<Postgres>, filter: &Filter) {
    match filter {
        Filter::Text(field, is, value) => push_text_filter(sql, *field, *is, value),
        Filter::AtSites(sites) => {
            sql.push(r#"c."siteId" = ANY("#).push_bind(sites).push(")");
        }
        Filter::NotAtSites(sites) => {
            sql.push(r#"(c."siteId" = ANY("#)
                .push_bind(sites)
                .push(")) IS NOT TRUE");
        }
        Filter::HasSite(true) => {
            sql.push(r#"c."siteId" IS NOT NULL"#);
        }
        Filter::HasSite(false) => {
            sql.push(r#"c."siteId" IS NULL"#);
        }
        Filter::FromController(true) => {
            sql.push(r#"c."isFromController""#);
        }
        Filter::FromController(false) => {
            sql.push(r#"NOT c."isFromController""#);
        }
        Filter::SeenBefore(at) => {
            sql.push(r#"c."lastSeenAt" < "#).push_bind(at);
        }
        Filter::SeenAfter(at) => {
            sql.push(r#"c."lastSeenAt" > "#).push_bind(at);
        }
        Filter::SeenBetween(from, to) => {
            sql.push(r#"c."lastSeenAt" BETWEEN "#).push_bind(from);
            sql.push(" AND ").push_bind(to);
        }
    }
}

/// A text without the spaces around it, whatever its case; none is an empty one. A MAC is
/// compared by its digits, however either is written.
fn push_text_filter(sql: &mut QueryBuilder<Postgres>, field: TextField, is: TextIs, value: &str) {
    let digits = match field {
        TextField::MacAddress => mac_digits(value),
        _ => None,
    };
    let column = match field {
        TextField::Name => "name",
        TextField::IpAddress => "address",
        TextField::MacAddress if digits.is_some() => "macKey",
        TextField::MacAddress => "macAddress",
        TextField::Vendor => "vendor",
        TextField::Hostname => "hostname",
    };
    let value = digits.as_deref().unwrap_or(value);
    let written = as_written(value);
    sql.push(format_args!(r#"btrim(COALESCE(c."{column}", ''))"#));
    match is {
        TextIs::Empty => sql.push(" = ''"),
        TextIs::NotEmpty => sql.push(" <> ''"),
        TextIs::Equal => push_like(sql, "ILIKE", written),
        TextIs::NotEqual => push_like(sql, "NOT ILIKE", written),
        TextIs::Containing => push_like(sql, "ILIKE", format!("%{written}%")),
        TextIs::NotContaining => push_like(sql, "NOT ILIKE", format!("%{written}%")),
        TextIs::StartingWith => push_like(sql, "ILIKE", format!("{written}%")),
        TextIs::EndingWith => push_like(sql, "ILIKE", format!("%{written}")),
    };
}

fn push_like<'a>(
    sql: &'a mut QueryBuilder<Postgres>,
    like: &str,
    pattern: String,
) -> &'a mut QueryBuilder<Postgres> {
    sql.push(format_args!(" {like} "))
        .push_bind(pattern)
        .push(" ESCAPE '!'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_that_reads_as_a_part_of_a_mac_is_its_digits() {
        for (text, digits) in [
            ("aa:bb:cc:dd:ee:ff", "aabbccddeeff"),
            ("AA-BB-CC", "aabbcc"),
            ("00-1a-2b-", "001a2b"),
            ("aabb.cc", "aabbcc"),
            ("aabbcc", "aabbcc"),
            (" 00:11 ", "0011"),
            ("0:1", "01"),
        ] {
            assert_eq!(mac_digits(text).as_deref(), Some(digits), "{text}");
        }
        for text in [
            "",
            "a",
            "10.0.0",
            "1000",
            "abc",
            "printer",
            ":aa",
            "111:22",
            "aa:bb:cc:dd:ee:ff:00",
        ] {
            assert_eq!(mac_digits(text), None, "{text}");
        }
    }

    #[test]
    fn what_a_pattern_reads_as_a_wildcard_is_taken_as_it_is_written() {
        assert_eq!(as_written("10_0%!"), "10!_0!%!!");
    }
}
