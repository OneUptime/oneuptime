//! What a page's addresses are called (`NetworkAddressName.ts`, `NetworkAddressNames.ts`,
//! #5340), for one page of results at a time: the few dozen addresses a Traffic page lists,
//! never every address in the window.
//!
//! An address the project knows something about is shown by its name first, with the address
//! beside it. Where a name comes from, the first source that has one wins:
//!
//! 1. A name someone gave this exact address (Network > Settings > Address Names).
//! 2. The project's own inventory, a record that holds the address: a network device (the
//!    address it is polled at, or one of its Other Addresses), a host (the addresses its agent
//!    reports), a cloud resource (the addresses its cloud lists), a Kubernetes node or pod. A
//!    record names traffic of a time it was there.
//! 3. DNS: the name the address had when its flows arrived, as the probe that received them
//!    looked it up.
//!
//! A name someone gave a subnet is not the address's name: it is shown beside the address,
//! never in place of a name.
//!
//! Every read is the caller's own: a record the caller may not read names nothing. A source
//! that fails is left out, and says so in the log: the page still answers, with fewer names.

use chrono::{DateTime, TimeDelta, Utc};
use ou_db_ch::{escape_ilike_pattern, parse_datetime_value};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

/// The longest name a page shows.
const MAX_NAME_LENGTH: usize = 100;
/// The most addresses one page asks names for. Anything past it is shown by address.
const MAX_NAMED_ADDRESSES_PER_PAGE: usize = 200;
/// How far a record's first and last sighting may sit outside the window.
const SIGHTING_SLACK: TimeDelta = TimeDelta::minutes(15);
/// Records each source reads at most for one page.
const MAX_HOLDERS_READ: usize = 500;
/// Subnets a project's Address Names are read for, at most.
const MAX_NAMED_SUBNETS_READ: usize = 1000;
/// Records each source reads by name for "find an address", at most.
const MAX_RECORDS_FOUND_BY_NAME: usize = 20;
/// Addresses one found record answers with, at most: a host can list dozens.
const MAX_ADDRESSES_PER_FOUND_RECORD: usize = 10;

/// Where a name comes from, in the order names are picked in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Source {
    AddressName,
    NetworkDevice,
    Host,
    CloudResource,
    KubernetesNode,
    KubernetesPod,
    Dns,
}

impl Source {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::AddressName => "address-name",
            Self::NetworkDevice => "network-device",
            Self::Host => "host",
            Self::CloudResource => "cloud-resource",
            Self::KubernetesNode => "kubernetes-node",
            Self::KubernetesPod => "kubernetes-pod",
            Self::Dns => "dns",
        }
    }
}

/// One thing that could name an address.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    source: Source,
    name: String,
    /// The record the name is, for a link.
    resource_id: Option<String>,
}

/// What a page knows about one address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AddressName {
    /// What to call it. Absent when only a subnet it is in has a name.
    named: Option<Candidate>,
    /// The most specific subnet someone named that holds it, and that name.
    subnet: Option<(String, String)>,
}

impl AddressName {
    pub(super) fn name(&self) -> Option<&str> {
        self.named.as_ref().map(|named| named.name.as_str())
    }

    pub(super) fn source(&self) -> Option<Source> {
        self.named.as_ref().map(|named| named.source)
    }

    pub(super) fn to_json(&self) -> Value {
        let mut said = Map::new();
        if let Some(named) = &self.named {
            said.insert("name".to_string(), json!(named.name));
            said.insert("source".to_string(), json!(named.source.as_str()));
            if let Some(id) = &named.resource_id {
                said.insert("resourceId".to_string(), json!(id));
            }
        }
        if let Some((subnet, name)) = &self.subnet {
            said.insert("subnetName".to_string(), json!(name));
            said.insert("subnet".to_string(), json!(subnet));
        }
        Value::Object(said)
    }
}

/// A name as a page may show it (`NetworkAddressNameUtil.cleanName`): one line, trimmed, runs
/// of white space as one space, nothing that is not text (control characters, and the marks
/// that turn text around or hide in it), at most 100 characters. `None` when nothing is left.
pub(super) fn clean_name(name: &str) -> Option<String> {
    let mut cleaned = String::new();
    let mut is_after_space = false;
    for character in name.chars() {
        match character {
            ' ' | '\t' | '\n' | '\r' | '\u{a0}' => is_after_space = !cleaned.is_empty(),
            '\0'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}' => {}
            _ => {
                if is_after_space {
                    cleaned.push(' ');
                    is_after_space = false;
                }
                cleaned.push(character);
            }
        }
    }
    if let Some((cut, _)) = cleaned.char_indices().nth(MAX_NAME_LENGTH) {
        cleaned.truncate(cut);
        cleaned.truncate(cleaned.trim_end().len());
    }
    (!cleaned.is_empty()).then_some(cleaned)
}

/// An address, whatever its spelling: an IPv4 address an IPv6 one maps is that IPv4 address
/// (`NetworkAddressBlockUtil.canonicalAddress`).
pub(super) fn canonical_address(text: &str) -> Option<IpAddr> {
    Some(text.trim().parse::<IpAddr>().ok()?.to_canonical())
}

/// What an Address Name names (`NetworkAddressBlock`): one address, or a subnet of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    first: IpAddr,
    prefix_length: u8,
}

impl Block {
    /// `10.0.0.5`, `10.18.167.0/24` or `2001:db8::/32`. A subnet is its first address,
    /// whichever of its addresses was written.
    fn parse(text: &str) -> Option<Self> {
        let Some((address, prefix_length)) = text.trim().split_once('/') else {
            let first = canonical_address(text)?;
            return Some(Self {
                first,
                prefix_length: bits(first),
            });
        };
        // A mapped address with a length is an IPv6 subnet.
        let address = address.trim().parse::<IpAddr>().ok()?;
        let prefix_length = prefix_length.trim();
        let prefix_length = prefix_length
            .bytes()
            .all(|digit| digit.is_ascii_digit())
            .then(|| prefix_length.parse::<u8>().ok())
            .flatten()
            .filter(|length| *length <= bits(address))?;
        Some(Self {
            first: masked(address, prefix_length),
            prefix_length,
        })
    }

    fn is_single_address(&self) -> bool {
        self.prefix_length == bits(self.first)
    }

    fn contains(&self, address: IpAddr) -> bool {
        address.is_ipv4() == self.first.is_ipv4()
            && masked(address, self.prefix_length) == self.first
    }
}

impl std::fmt::Display for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.first)?;
        if self.is_single_address() {
            return Ok(());
        }
        write!(f, "/{}", self.prefix_length)
    }
}

fn bits(address: IpAddr) -> u8 {
    if address.is_ipv4() {
        32
    } else {
        128
    }
}

/// The first address of the subnet of `prefix_length` that holds `address`.
fn masked(address: IpAddr, prefix_length: u8) -> IpAddr {
    let unused = u32::from(bits(address).saturating_sub(prefix_length));
    match address {
        IpAddr::V4(address) => {
            let mask = u32::MAX.checked_shl(unused).unwrap_or(0);
            Ipv4Addr::from(u32::from(address) & mask).into()
        }
        IpAddr::V6(address) => {
            let mask = u128::MAX.checked_shl(unused).unwrap_or(0);
            Ipv6Addr::from(u128::from(address) & mask).into()
        }
    }
}

/// The candidate that names an address: the first by source, and of two of one source the one
/// whose name sorts first, so the same page always says the same thing.
fn pick(candidates: Vec<Candidate>) -> Option<Candidate> {
    candidates
        .into_iter()
        .filter(|candidate| !candidate.name.is_empty())
        .min_by_key(|candidate| (candidate.source, candidate.name.to_lowercase()))
}

/// Whether a record seen first at `first` and last at `last` was there during the window; one
/// that is missing says nothing against.
fn was_there(
    first: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    window: (DateTime<Utc>, DateTime<Utc>),
) -> bool {
    first.is_none_or(|first| first <= window.1 + SIGHTING_SLACK)
        && last.is_none_or(|last| last >= window.0 - SIGHTING_SLACK)
}

/// Comma- or space-separated text as its entries.
fn entries(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', ' '])
        .map(str::trim)
        .filter(|it| !it.is_empty())
}

fn text_of<'a>(row: &'a Map<String, Value>, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

fn time_of(row: &Map<String, Value>, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .filter(|value| !value.is_null())
        .and_then(|value| parse_datetime_value(value).ok())
}

/// The addresses a Kubernetes node or pod holds: a node its InternalIP and ExternalIP
/// addresses, a pod its podIP unless it is on its node's own network (podIP is hostIP).
fn kubernetes_addresses(row: &Map<String, Value>) -> Vec<String> {
    let status = row.get("status").unwrap_or(&Value::Null);
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    match text_of(row, "kind") {
        "Pod" => {
            let (pod, host) = (text(&status["podIP"]), text(&status["hostIP"]));
            if pod.is_empty() || pod == host {
                Vec::new()
            } else {
                vec![pod]
            }
        }
        "Node" => status["addresses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| matches!(entry["type"].as_str(), Some("InternalIP" | "ExternalIP")))
            .map(|entry| text(&entry["address"]))
            .filter(|address| !address.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// The host names and addresses a cloud resource answers on (`readCloudEndpoints`).
fn cloud_endpoints(row: &Map<String, Value>) -> Vec<String> {
    row.get("cloudEndpoints")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect()
}

/// A record that can hold addresses.
struct Inventory {
    /// What the log calls it when it cannot be read.
    what: &'static str,
    table: &'static str,
    select: &'static [&'static str],
    /// Live records of project `$1` that hold one of the addresses `$2`, in SQL.
    holds_address: &'static str,
    /// Which records may name an address at all, in SQL.
    is_live: &'static str,
    /// What a record's addresses, name and sightings are.
    read: fn(&Map<String, Value>) -> Option<Record>,
}

/// What a record of the inventory says of itself.
struct Record {
    source: Source,
    name: String,
    /// Absent for a record the page does not link to.
    resource_id: Option<String>,
    addresses: Vec<String>,
    first_seen: Option<DateTime<Utc>>,
    last_seen: Option<DateTime<Utc>>,
}

/// SQL for a column of comma-separated text that lists one of `$2` (`QueryHelper.listsAnyOf`).
macro_rules! lists_any_of {
    ($column:literal) => {
        concat!(
            "string_to_array(regexp_replace(LOWER(CAST(\"",
            $column,
            "\" AS TEXT)), '\\s+', '', 'g'), ',') && $2::text[]"
        )
    };
}

const INVENTORY: [Inventory; 4] = [
    Inventory {
        what: "network devices",
        table: "NetworkDevice",
        select: &["name", "hostname", "otherAddresses"],
        holds_address: concat!(
            "(LOWER(\"hostname\") = ANY($2::text[]) OR ",
            lists_any_of!("otherAddresses"),
            ")"
        ),
        is_live: "\"isArchived\" = false",
        read: |row| {
            let addresses = std::iter::once(text_of(row, "hostname"))
                .chain(entries(text_of(row, "otherAddresses")))
                .map(ToString::to_string)
                .collect();
            Some(Record {
                source: Source::NetworkDevice,
                name: clean_name(text_of(row, "name"))?,
                resource_id: Some(text_of(row, "_id").to_string()),
                addresses,
                // Its addresses are its configuration, and name any window.
                first_seen: None,
                last_seen: None,
            })
        },
    },
    Inventory {
        what: "hosts",
        table: "Host",
        select: &[
            "name",
            "hostIdentifier",
            "hostIpAddresses",
            "createdAt",
            "lastSeenAt",
        ],
        holds_address: lists_any_of!("hostIpAddresses"),
        is_live: "\"isArchived\" = false",
        read: |row| {
            let name = Some(text_of(row, "name"))
                .filter(|name| !name.is_empty())
                .unwrap_or(text_of(row, "hostIdentifier"));
            Some(Record {
                source: Source::Host,
                name: clean_name(name)?,
                resource_id: Some(text_of(row, "_id").to_string()),
                addresses: entries(text_of(row, "hostIpAddresses"))
                    .map(ToString::to_string)
                    .collect(),
                first_seen: time_of(row, "createdAt"),
                last_seen: time_of(row, "lastSeenAt"),
            })
        },
    },
    Inventory {
        what: "cloud resources",
        table: "CloudResource",
        select: &[
            "name",
            "cloudEndpoints",
            "createdAt",
            "lastSeenAt",
            "inventoriedAt",
        ],
        holds_address: "jsonb_typeof(\"cloudEndpoints\") = 'array' \
                        AND \"cloudEndpoints\" ?| $2::text[]",
        is_live: "\"isArchived\" = false",
        read: |row| {
            Some(Record {
                source: Source::CloudResource,
                name: clean_name(text_of(row, "name"))?,
                resource_id: Some(text_of(row, "_id").to_string()),
                addresses: cloud_endpoints(row),
                first_seen: time_of(row, "createdAt"),
                last_seen: time_of(row, "lastSeenAt").max(time_of(row, "inventoriedAt")),
            })
        },
    },
    Inventory {
        what: "Kubernetes nodes and pods",
        table: "KubernetesResource",
        select: &[
            "kind",
            "name",
            "status",
            "lastSeenAt",
            "resourceCreationTimestamp",
        ],
        holds_address: "jsonb_typeof(\"status\") = 'object' AND ((\"kind\" = 'Pod' \
            AND LOWER(\"status\" ->> 'podIP') = ANY($2::text[]) \
            AND COALESCE(\"status\" ->> 'hostIP', '') <> COALESCE(\"status\" ->> 'podIP', '')) \
            OR (\"kind\" = 'Node' AND jsonb_typeof(\"status\" -> 'addresses') = 'array' \
            AND EXISTS (SELECT 1 \
            FROM jsonb_array_elements(\"status\" -> 'addresses') AS node_address(item) \
            WHERE jsonb_typeof(node_address.item) = 'object' \
            AND node_address.item ->> 'type' IN ('InternalIP', 'ExternalIP') \
            AND LOWER(node_address.item ->> 'address') = ANY($2::text[]))))",
        is_live: "\"kind\" IN ('Pod', 'Node')",
        read: |row| {
            Some(Record {
                source: match text_of(row, "kind") {
                    "Pod" => Source::KubernetesPod,
                    "Node" => Source::KubernetesNode,
                    _ => return None,
                },
                name: clean_name(text_of(row, "name"))?,
                resource_id: None,
                addresses: kubernetes_addresses(row),
                first_seen: time_of(row, "resourceCreationTimestamp"),
                last_seen: time_of(row, "lastSeenAt"),
            })
        },
    },
];

/// Reads what a project's addresses are called, as the caller may read it.
pub(super) struct NameReader<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) project_id: &'a str,
    pub(super) props: &'a InteractionProps,
    /// The window the traffic is of.
    pub(super) window: (DateTime<Utc>, DateTime<Utc>),
}

type ReadError = Box<dyn std::error::Error + Send + Sync>;

/// A source's answer, or none, and a line in the log, when it fails.
async fn safely<T>(what: &str, read: impl Future<Output = Result<Vec<T>, ReadError>>) -> Vec<T> {
    read.await.unwrap_or_else(|error| {
        tracing::warn!(
            "Traffic page names: could not read {what}; their addresses are shown without their \
             names. {error}"
        );
        Vec::new()
    })
}

impl NameReader<'_> {
    /// What each of `addresses` is called, as the page writes them. `dns_names` are the newest
    /// DNS names their flows carried in the window. An address the project knows nothing about
    /// is not in the answer.
    pub(super) async fn resolve(
        &self,
        addresses: &[String],
        dns_names: &BTreeMap<String, String>,
    ) -> BTreeMap<String, AddressName> {
        // Each address once, written one way, with the spellings the page used.
        let mut spellings: BTreeMap<IpAddr, BTreeSet<&str>> = BTreeMap::new();
        for written in addresses {
            if spellings.len() >= MAX_NAMED_ADDRESSES_PER_PAGE {
                break;
            }
            if let Some(address) = canonical_address(written) {
                spellings.entry(address).or_default().insert(written);
            }
        }
        if spellings.is_empty() {
            return BTreeMap::new();
        }
        let wanted: Vec<String> = spellings.keys().map(ToString::to_string).collect();
        let [devices, hosts, cloud_resources, kubernetes] = &INVENTORY;
        let (names, devices, hosts, cloud_resources, kubernetes) = tokio::join!(
            safely("address names", self.read_address_names(&wanted)),
            safely(devices.what, self.read_holders(devices, &wanted)),
            safely(hosts.what, self.read_holders(hosts, &wanted)),
            safely(
                cloud_resources.what,
                self.read_holders(cloud_resources, &wanted)
            ),
            safely(kubernetes.what, self.read_holders(kubernetes, &wanted)),
        );

        let mut candidates: HashMap<IpAddr, Vec<Candidate>> = HashMap::new();
        let mut subnets: Vec<(Block, String)> = Vec::new();
        for (block, name, id) in names {
            if block.is_single_address() {
                candidates.entry(block.first).or_default().push(Candidate {
                    source: Source::AddressName,
                    name,
                    resource_id: Some(id),
                });
            } else {
                subnets.push((block, name));
            }
        }
        for record in [devices, hosts, cloud_resources, kubernetes]
            .into_iter()
            .flatten()
        {
            let held: BTreeSet<IpAddr> = record
                .addresses
                .iter()
                .filter_map(|address| canonical_address(address))
                .filter(|address| spellings.contains_key(address))
                .collect();
            for address in held {
                candidates.entry(address).or_default().push(Candidate {
                    source: record.source,
                    name: record.name.clone(),
                    resource_id: record.resource_id.clone(),
                });
            }
        }
        for (written, name) in dns_names {
            let address = canonical_address(written).filter(|it| spellings.contains_key(it));
            if let Some((address, name)) = address.zip(clean_name(name)) {
                candidates.entry(address).or_default().push(Candidate {
                    source: Source::Dns,
                    name,
                    resource_id: None,
                });
            }
        }

        let mut named = BTreeMap::new();
        for (address, written) in spellings {
            let name = AddressName {
                named: candidates.remove(&address).and_then(pick),
                // Of the subnets that hold it, the narrowest; the first of two of one length.
                subnet: subnets
                    .iter()
                    .rev()
                    .filter(|(block, _)| block.contains(address))
                    .max_by_key(|(block, _)| block.prefix_length)
                    .map(|(block, name)| (block.to_string(), name.clone())),
            };
            if name != AddressName::default() {
                for spelling in written {
                    named.insert(spelling.to_string(), name.clone());
                }
            }
        }
        named
    }

    /// The addresses whose name in the project holds every word of `text`: a name someone gave
    /// the address, a device's, a host's, a cloud resource's, a Kubernetes node's or pod's. The
    /// words are matched literally.
    pub(super) async fn find(&self, text: &str) -> Vec<String> {
        let words: Vec<String> = text
            .split_whitespace()
            .map(|word| format!("%{}%", escape_ilike_pattern(word)))
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let [devices, hosts, cloud_resources, kubernetes] = &INVENTORY;
        let (names, devices, hosts, cloud_resources, kubernetes) = tokio::join!(
            safely("address names", self.find_address_names(&words)),
            safely(devices.what, self.find_records(devices, &words)),
            safely(hosts.what, self.find_records(hosts, &words)),
            safely(
                cloud_resources.what,
                self.find_records(cloud_resources, &words)
            ),
            safely(kubernetes.what, self.find_records(kubernetes, &words)),
        );
        let mut found: Vec<String> = Vec::new();
        let records = [devices, hosts, cloud_resources, kubernetes]
            .into_iter()
            .flatten();
        for address in names.into_iter().chain(records) {
            if !found.contains(&address) {
                found.push(address);
            }
        }
        found
    }

    /// The project's Address Names for these addresses, and all of its subnets' names.
    async fn read_address_names(
        &self,
        addresses: &[String],
    ) -> Result<Vec<(Block, String, String)>, ReadError> {
        let select = &["name", "address"];
        let exact = json!({
            "projectId": self.project_id,
            "address": { "_type": "Includes", "value": addresses },
        });
        let subnets = json!({
            "projectId": self.project_id,
            "address": { "_type": "Search", "value": "/" },
        });
        let (exact, subnets) = tokio::try_join!(
            self.read("NetworkAddressName", exact, select, addresses.len()),
            self.read(
                "NetworkAddressName",
                subnets,
                select,
                MAX_NAMED_SUBNETS_READ
            ),
        )?;
        Ok(exact
            .iter()
            .chain(&subnets)
            .filter_map(|row| {
                Some((
                    Block::parse(text_of(row, "address"))?,
                    clean_name(text_of(row, "name"))?,
                    text_of(row, "_id").to_string(),
                ))
            })
            .collect())
    }

    /// The records of `inventory` that hold one of `addresses` and were there in the window.
    async fn read_holders(
        &self,
        inventory: &Inventory,
        addresses: &[String],
    ) -> Result<Vec<Record>, ReadError> {
        let ids = self
            .ids(
                inventory.table,
                inventory.is_live,
                inventory.holds_address,
                addresses,
            )
            .await?;
        let mut records = self.read_records(inventory, ids, MAX_HOLDERS_READ).await?;
        records.retain(|record| was_there(record.first_seen, record.last_seen, self.window));
        Ok(records)
    }

    async fn find_address_names(&self, words: &[String]) -> Result<Vec<String>, ReadError> {
        let ids = self
            .ids("NetworkAddressName", "TRUE", NAME_HOLDS_EVERY_WORD, words)
            .await?;
        let query = json!({ "_id": { "_type": "Includes", "value": ids } });
        Ok(self
            .read(
                "NetworkAddressName",
                query,
                &["address"],
                MAX_RECORDS_FOUND_BY_NAME,
            )
            .await?
            .iter()
            .filter_map(|row| Block::parse(text_of(row, "address")))
            .filter(Block::is_single_address)
            .map(|block| block.to_string())
            .collect())
    }

    /// The addresses of the records of `inventory` whose name holds every word, the first few
    /// of each, of those that were there in the window.
    async fn find_records(
        &self,
        inventory: &Inventory,
        words: &[String],
    ) -> Result<Vec<String>, ReadError> {
        let ids = self
            .ids(
                inventory.table,
                inventory.is_live,
                NAME_HOLDS_EVERY_WORD,
                words,
            )
            .await?;
        // A cloud resource is found whenever it was seen last, as in Node.
        let is_any_window = inventory.table == "CloudResource";
        let records = self
            .read_records(inventory, ids, MAX_RECORDS_FOUND_BY_NAME)
            .await?;
        Ok(records
            .iter()
            .filter(|record| {
                is_any_window || was_there(record.first_seen, record.last_seen, self.window)
            })
            .flat_map(|record| {
                let mut addresses: Vec<String> = Vec::new();
                for address in record
                    .addresses
                    .iter()
                    .filter_map(|it| canonical_address(it))
                {
                    let address = address.to_string();
                    if !addresses.contains(&address) {
                        addresses.push(address);
                    }
                }
                addresses.truncate(MAX_ADDRESSES_PER_FOUND_RECORD);
                addresses
            })
            .collect())
    }

    /// The live records of `table` the condition picks, by ID, whoever may read them: pinned to
    /// the project, and read afterwards with the caller's own rights.
    async fn ids(
        &self,
        table: &str,
        is_live: &str,
        condition: &str,
        values: &[String],
    ) -> Result<Vec<String>, ReadError> {
        // Every part of it is a constant of this file; the values are bound.
        let sql = format!(
            "SELECT \"_id\"::text FROM \"{table}\" WHERE \"projectId\" = $1::uuid \
             AND \"deletedAt\" IS NULL AND {is_live} AND {condition} \
             ORDER BY \"_id\" LIMIT {MAX_HOLDERS_READ}"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(values)
            .fetch_all(self.pool)
            .await?)
    }

    async fn read_records(
        &self,
        inventory: &Inventory,
        ids: Vec<String>,
        limit: usize,
    ) -> Result<Vec<Record>, ReadError> {
        let query = json!({ "_id": { "_type": "Includes", "value": ids } });
        let rows = self
            .read(inventory.table, query, inventory.select, limit)
            .await?;
        Ok(rows.iter().filter_map(inventory.read).collect())
    }

    /// The rows of `table` the caller may read, of those `query` asks for.
    async fn read(
        &self,
        table: &str,
        query: Value,
        select: &[&str],
        limit: usize,
    ) -> Result<Vec<Map<String, Value>>, ReadError> {
        // An empty list would be read as no condition at all.
        let is_nobody = query["_id"]["value"].as_array().is_some_and(Vec::is_empty);
        if is_nobody || limit == 0 {
            return Ok(Vec::new());
        }
        let table = find_pg_table(table).ok_or_else(|| format!("{table} has no table"))?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let mut query = query.as_object().cloned().unwrap_or_default();
        query.insert("projectId".to_string(), json!(self.project_id));
        let select: Map<String, Value> = ["_id"]
            .iter()
            .chain(select)
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let rows = service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                u32::try_from(limit).unwrap_or(u32::MAX),
                self.props,
                false,
            )
            .await?
            .rows;
        Ok(rows)
    }
}

/// SQL for a record whose name holds every one of the patterns `$2`
/// (`QueryHelper.searchAllWords`).
const NAME_HOLDS_EVERY_WORD: &str = "\"name\" ILIKE ALL($2::text[])";
