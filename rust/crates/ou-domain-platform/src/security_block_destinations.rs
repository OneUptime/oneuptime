//! Where a project's blocklist is enforced (Node's `Server/Utils/SecurityBlocklist/
//! SecurityBlockDestinations.ts` and each provider's source of destinations): every destination of
//! every kind the project has, found afresh on each read, each once by its key, and the kinds that
//! could not be listed - a source that cannot be read is not taken to have no destination, so the
//! page can say it cannot tell.
//!
//! - Cloudflare: each Cloudflare connection whose blocking is on;
//! - AWS WAF, Azure WAF, Cloud Armor: each web ACL or policy the project picked, through its cloud
//!   connection;
//! - the blocklist feeds the project made, which its firewalls read;
//! - every machine: each Microsoft Defender XDR and CrowdStrike Falcon connection whose blocking
//!   switch is on;
//! - CrowdSec: each CrowdSec connection whose blocking switch is on and that holds its Local API.
//!
//! Each says what it can hold ([`Destination::supports`]): the kinds of value it blocks, whether it
//! challenges, quarantines files, and enforces on every machine rather than at the edge.

use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block::BlockDestination;
use crate::security_data_hooks::security_block_cloud_waf::{waf_kind, WafKind, AWS, AZURE, GCP};
use crate::security_data_hooks::security_block_rules::{read_value, Action, IndicatorType};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The most rows of a project one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;
/// The most WAFs the project's list reads (`SecurityBlockCloudWafService.findForProject`).
const CLOUD_WAF_LIMIT: u32 = 500;
/// The most feeds the project's list reads (`SecurityBlocklistFeedService.findForProject`).
const FEED_LIMIT: u32 = 1_000;

/// The switch on a connection that lets OneUptime block through it (`BLOCK_INDICATORS_KEY`).
const BLOCK_INDICATORS_KEY: &str = "blockIndicators";
/// CrowdSec's "Challenge with a captcha" (`CROWDSEC_CHALLENGE_WITH_CAPTCHA_KEY`).
const CHALLENGE_WITH_CAPTCHA_KEY: &str = "challengeWithCaptcha";

/// A kind of destination (`SecurityBlockDestinationProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Provider {
    /// Cloudflare's IP lists and custom rules.
    Cloudflare,
    /// An AWS WAF web ACL.
    AwsWaf,
    /// An Application Gateway or Front Door WAF policy.
    AzureWaf,
    /// A Google Cloud Armor security policy.
    CloudArmor,
    /// A blocklist feed a firewall reads.
    Feed,
    /// Microsoft Defender for Endpoint's indicators, on every machine.
    MicrosoftDefender,
    /// CrowdStrike Falcon's custom IOCs, on every machine.
    CrowdStrike,
    /// CrowdSec's ban decisions.
    CrowdSec,
}

impl Provider {
    /// As Node names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloudflare => "Cloudflare",
            Self::AwsWaf => "AwsWaf",
            Self::AzureWaf => "AzureWaf",
            Self::CloudArmor => "CloudArmor",
            Self::Feed => "Feed",
            Self::MicrosoftDefender => "MicrosoftDefender",
            Self::CrowdStrike => "CrowdStrike",
            Self::CrowdSec => "CrowdSec",
        }
    }
}

/// What a destination can hold, by its kind.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Holds {
    /// What OneUptime found in Cloudflare (`blockingStatus`): `None` before it read anything.
    Cloudflare { status: Option<Value> },
    /// Any address or range.
    AwsWaf,
    /// Any address or range, IPv4 only on an Application Gateway; never a challenge.
    AzureWaf { ipv4_only: bool },
    /// Any address or range; never a challenge.
    CloudArmor,
    /// Addresses and ranges of the feed's family; never a challenge.
    Feed { family: Option<String> },
    /// An address, a domain, a URL or a file; never a range or a challenge.
    MicrosoftDefender,
    /// A file by its SHA-256 or MD5 hash; never a challenge.
    CrowdStrike,
    /// Addresses, ranges and networks; a challenge when its bouncers show a captcha.
    CrowdSec,
}

/// A place that enforces the blocklist (`SecurityBlockDestination`), as it is listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// Which it is, stable across runs: its kind and its row (`Cloudflare:<connectionId>`).
    pub key: String,
    /// Its kind.
    pub provider: Provider,
    /// As people read it: "Cloudflare", "AWS WAF (prod-alb)".
    pub name: String,
    /// The connection it is enforced through, when there is one.
    pub connection_id: Option<Uuid>,
    /// Whether it can challenge.
    pub can_challenge: bool,
    /// Whether it enforces on every machine rather than at the edge.
    pub enforces_on_every_machine: bool,
    /// Whether it quarantines the copies of a file it blocks.
    pub quarantines_files: bool,
    holds: Holds,
}

/// Whether `value` reads as an address or a range wider than nothing, of `family` when given.
fn is_address_or_range(value: &str, family: Option<AddressFamily>) -> bool {
    read_value(value)
        .and_then(|read| read.block)
        .is_some_and(|block| {
            block.prefix_length > 0 && family.is_none_or(|family| block.family == family)
        })
}

/// Why Cloudflare's IP lists cannot hold a value (`getCloudflareListValueProblem`).
fn cloudflare_list_holds(value: &str) -> bool {
    read_value(value)
        .and_then(|read| read.block)
        .is_some_and(|block| match block.family {
            AddressFamily::V4 => block.prefix_length >= 8,
            AddressFamily::V6 => block.prefix_length >= 12,
        })
}

/// Whether an IP Access Rule can hold a value (`getCloudflareAccessRuleValueProblem`).
fn cloudflare_access_rule_holds(value: &str) -> bool {
    read_value(value)
        .and_then(|read| read.block)
        .is_some_and(|block| match block.family {
            AddressFamily::V4 => [16, 24, 32].contains(&block.prefix_length),
            AddressFamily::V6 => [32, 48, 64, 128].contains(&block.prefix_length),
        })
}

/// The status of `action` in what OneUptime found in Cloudflare (`getCloudflareActionStatus`):
/// whether its list or mechanism is in place, and whether it uses IP Access Rules.
fn cloudflare_action_status(status: Option<&Value>, action: Action) -> Option<(bool, bool)> {
    let status = status?.as_object()?;
    let checked = status
        .get("checkedAt")
        .and_then(Value::as_str)
        .is_some_and(|checked| !checked.trim().is_empty());
    if !checked {
        return None;
    }
    let entry = status
        .get("actions")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("action").and_then(Value::as_str) == Some(action.as_str()))?;
    let is_in_place = entry.get("isInPlace") == Some(&Value::Bool(true));
    let uses_access_rules = entry
        .get("choice")
        .and_then(|choice| choice.get("mechanism"))
        .and_then(Value::as_str)
        == Some("AccessRules");
    Some((is_in_place, uses_access_rules))
}

/// Whether CrowdSec can hold a network by its ASN (`toCrowdSecAsValue`): "AS" and up to ten digits.
fn is_crowdsec_as_value(value: &str) -> bool {
    let text = value.trim();
    let digits = match text.get(..2) {
        Some(prefix) if prefix.eq_ignore_ascii_case("AS") => text[2..].trim_start(),
        _ => text,
    };
    (1..=10).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
}

impl Destination {
    /// Whether it can hold a block of `value`, of this kind, with this action
    /// (`supports(...).isSupported`).
    pub fn supports(&self, indicator_type: IndicatorType, action: Action, value: &str) -> bool {
        let is_address = matches!(
            indicator_type,
            IndicatorType::IpAddress | IndicatorType::IpRange
        );
        match &self.holds {
            Holds::Cloudflare { status } => {
                if !is_address && indicator_type != IndicatorType::Asn {
                    return false;
                }
                let Some((is_in_place, uses_access_rules)) =
                    cloudflare_action_status(status.as_ref(), action)
                else {
                    return false;
                };
                // A whole network by its ASN is an IP Access Rule, which every plan has.
                if indicator_type == IndicatorType::Asn {
                    return true;
                }
                is_in_place
                    && if uses_access_rules {
                        cloudflare_access_rule_holds(value)
                    } else {
                        cloudflare_list_holds(value)
                    }
            }
            Holds::AwsWaf => is_address_or_range(value, None),
            Holds::AzureWaf { ipv4_only } => {
                action != Action::Challenge
                    && is_address_or_range(value, ipv4_only.then_some(AddressFamily::V4))
            }
            Holds::CloudArmor => action != Action::Challenge && is_address_or_range(value, None),
            Holds::Feed { family } => {
                if action == Action::Challenge || !is_address {
                    return false;
                }
                let Some(block) = read_value(value).and_then(|read| read.block) else {
                    return false;
                };
                match family.as_deref() {
                    Some("IPv4") => block.family == AddressFamily::V4,
                    Some("IPv6") => block.family == AddressFamily::V6,
                    _ => true,
                }
            }
            Holds::MicrosoftDefender => {
                action != Action::Challenge
                    && matches!(
                        indicator_type,
                        IndicatorType::IpAddress
                            | IndicatorType::Domain
                            | IndicatorType::Url
                            | IndicatorType::FileSha256
                            | IndicatorType::FileSha1
                            | IndicatorType::FileMd5
                    )
            }
            Holds::CrowdStrike => {
                action != Action::Challenge
                    && matches!(
                        indicator_type,
                        IndicatorType::FileSha256 | IndicatorType::FileMd5
                    )
            }
            Holds::CrowdSec => {
                let is_network = indicator_type == IndicatorType::Asn;
                if !is_network && !is_address {
                    return false;
                }
                let action_held = match action {
                    Action::Challenge => self.can_challenge,
                    Action::Block => true,
                    _ => false,
                };
                if !action_held {
                    return false;
                }
                if is_network {
                    is_crowdsec_as_value(value)
                } else {
                    read_value(value).and_then(|read| read.block).is_some()
                }
            }
        }
    }

    /// What it can hold (`SecurityBlockDestinations.getHolders`): the kinds of value it blocks,
    /// asked with a value of each kind, and whether it quarantines files.
    pub fn holder(&self) -> Holder {
        Holder {
            name: self.name.clone(),
            provider: self.provider,
            enforces_on_every_machine: self.enforces_on_every_machine,
            blocks: IndicatorType::ALL
                .into_iter()
                .filter(|kind| self.supports(*kind, Action::Block, sample_value(*kind)))
                .collect(),
            quarantines_files: self.quarantines_files
                && self.supports(
                    IndicatorType::FileSha256,
                    Action::BlockAndQuarantine,
                    sample_value(IndicatorType::FileSha256),
                ),
            connection_id: self.connection_id,
        }
    }
}

impl BlockDestination for Destination {
    fn enforces_on_every_machine(&self) -> bool {
        self.enforces_on_every_machine
    }

    fn supports(&self, indicator_type: IndicatorType, action: Action, value: &str) -> bool {
        Destination::supports(self, indicator_type, action, value)
    }
}

/// A value of each kind, for asking a destination whether it holds that kind at all
/// (`SECURITY_BLOCK_SAMPLE_VALUES`).
pub fn sample_value(kind: IndicatorType) -> &'static str {
    match kind {
        IndicatorType::IpAddress => "198.51.100.7",
        IndicatorType::IpRange => "198.51.100.0/24",
        IndicatorType::Domain => "evil.example",
        IndicatorType::Url => "https://evil.example/",
        IndicatorType::FileSha256 => {
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        }
        IndicatorType::FileSha1 => "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        IndicatorType::FileMd5 => "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        // A documentation ASN (RFC 5398).
        IndicatorType::Asn => "AS64500",
    }
}

/// What a destination can hold, as a case's plan and the blocklist's page read it
/// (`SecurityBlockHolder`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// As people read it.
    pub name: String,
    /// Its kind.
    pub provider: Provider,
    /// An endpoint product: it holds an address only when it is blocked everywhere.
    pub enforces_on_every_machine: bool,
    /// The kinds of value it blocks.
    pub blocks: Vec<IndicatorType>,
    /// Whether it can also quarantine the copies of a file it blocks.
    pub quarantines_files: bool,
    /// The connection it is enforced through.
    pub connection_id: Option<Uuid>,
}

impl Holder {
    /// The kinds of value it blocks, as the answer names them.
    pub fn blocks_json(&self) -> Value {
        json!(self
            .blocks
            .iter()
            .map(|kind| kind.as_str())
            .collect::<Vec<_>>())
    }
}

/// Every destination the project has, of every kind, each once by its key, and the kinds that
/// could not be listed (`SecurityBlockDestinationsFound`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DestinationsFound {
    /// The destinations, in the order of their kinds.
    pub destinations: Vec<Destination>,
    /// The kinds whose destinations could not be listed, and why.
    pub failed_providers: Vec<(Provider, String)>,
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn id(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id.trim()).ok())
}

/// A setting of a connection's `config` (or, decrypted, its `secrets`), as text.
fn setting(record: Option<&Value>, key: &str) -> String {
    record
        .and_then(|record| record.get(key))
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// Whether a connection's settings let OneUptime block through it (`isBlockingTurnedOn`).
fn is_blocking_turned_on(config: Option<&Value>) -> bool {
    config.and_then(|config| config.get(BLOCK_INDICATORS_KEY)) == Some(&Value::Bool(true))
}

/// The secrets a connection keeps, decrypted, as a JSON object.
fn secrets_of(row: &PgRow) -> Option<Value> {
    match row.get("secrets")? {
        Value::String(text) => serde_json::from_str::<Value>(text).ok(),
        Value::Object(map) => Some(Value::Object(map.clone())),
        _ => None,
    }
}

/// "Product", or "Product (connection)" when the project blocks through more than one
/// (`nameOf`).
fn product_name(product: &str, connection: &PgRow, count: usize) -> String {
    match text(connection, "name").filter(|_| count > 1) {
        Some(name) => format!("{product} ({name})"),
        None => product.to_string(),
    }
}

async fn read_rows(
    service: &PgService,
    table: &str,
    query: Map<String, Value>,
    select: &[&str],
    limit: u32,
) -> Result<Vec<PgRow>, String> {
    let table = find_table(table).ok_or_else(|| format!("Unknown table: {table}"))?;
    let select: Map<String, Value> = select
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            limit,
            &InteractionProps::root(),
            false,
        )
        .await
        .map(|found| found.rows)
        .map_err(|error| error.to_string())
}

fn query(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

const CONNECTION_SELECT: [&str; 6] = [
    "_id",
    "name",
    "provider",
    "config",
    "secrets",
    "blockingSettings",
];

async fn connections(
    service: &PgService,
    project_id: Uuid,
    provider: &str,
) -> Result<Vec<PgRow>, String> {
    let mut select: Vec<&str> = CONNECTION_SELECT.to_vec();
    select.push("blockingStatus");
    read_rows(
        service,
        "SecurityEventConnection",
        query(&[
            ("projectId", json!(project_id.to_string())),
            ("provider", json!(provider)),
        ]),
        &select,
        LIMIT_PER_PROJECT,
    )
    .await
}

/// Cloudflare: each connection whose blocking is on (`CloudflareBlockDestinations.findForProject`).
async fn cloudflare(service: &PgService, project_id: Uuid) -> Result<Vec<Destination>, String> {
    let on: Vec<PgRow> = connections(service, project_id, "cloudflare")
        .await?
        .into_iter()
        .filter(|row| {
            row.get("blockingSettings")
                .and_then(|settings| settings.get("isEnabled"))
                == Some(&Value::Bool(true))
        })
        .collect();
    let count = on.len();
    Ok(on
        .iter()
        .filter_map(|row| {
            let connection_id = id(row, "_id")?;
            Some(Destination {
                key: format!("Cloudflare:{connection_id}"),
                provider: Provider::Cloudflare,
                name: if count == 1 {
                    "Cloudflare".to_string()
                } else {
                    format!(
                        "Cloudflare ({})",
                        text(row, "name")
                            .unwrap_or_default()
                            .chars()
                            .take(60)
                            .collect::<String>()
                    )
                },
                connection_id: Some(connection_id),
                can_challenge: true,
                enforces_on_every_machine: false,
                quarantines_files: false,
                holds: Holds::Cloudflare {
                    status: row
                        .get("blockingStatus")
                        .cloned()
                        .filter(|status| !status.is_null()),
                },
            })
        })
        .collect())
}

/// The name a web ACL's ARN gives it: `arn:aws:wafv2:<region>:<account>:<scope>/webacl/<name>/<id>`.
fn web_acl_name(arn: &str) -> Option<String> {
    let resource = arn.trim().split(':').nth(5)?;
    let path: Vec<&str> = resource.split('/').collect();
    match path.as_slice() {
        [_, kind, name, _] if *kind == "webacl" && !name.is_empty() => Some((*name).to_string()),
        _ => None,
    }
}

/// The name an Azure WAF policy's or a Cloud Armor policy's id gives it: its last segment.
fn last_segment(id: &str) -> Option<String> {
    id.trim()
        .split('/')
        .rfind(|segment| !segment.is_empty())
        .map(str::to_string)
}

/// The cloud WAFs: each web ACL or policy the project picked whose connection is there and whose
/// id OneUptime reads (`AwsWafBlockDestinationSource`, `AzureWafBlockDestinationSource`,
/// `CloudArmorBlockDestinationSource`).
async fn cloud_wafs(
    service: &PgService,
    project_id: Uuid,
    cloud_provider: &str,
) -> Result<Vec<Destination>, String> {
    let rows: Vec<PgRow> = read_rows(
        service,
        "SecurityBlockCloudWaf",
        query(&[("projectId", json!(project_id.to_string()))]),
        &["_id", "cloudConnectionId", "cloudProvider", "wafId", "name"],
        CLOUD_WAF_LIMIT,
    )
    .await?
    .into_iter()
    .filter(|row| text(row, "cloudProvider").as_deref() == Some(cloud_provider))
    .collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let connection_ids: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| id(row, "cloudConnectionId"))
        .map(|id| id.to_string())
        .collect();
    let connections: BTreeSet<Uuid> = if connection_ids.is_empty() {
        BTreeSet::new()
    } else {
        read_rows(
            service,
            "CloudConnection",
            query(&[
                ("projectId", json!(project_id.to_string())),
                (
                    "_id",
                    json!({ "_type": "Includes", "value": connection_ids.iter().collect::<Vec<_>>() }),
                ),
            ]),
            &["_id"],
            u32::try_from(connection_ids.len()).unwrap_or(u32::MAX),
        )
        .await?
        .iter()
        .filter_map(|row| id(row, "_id"))
        .collect()
    };
    let mut destinations = Vec::new();
    for row in &rows {
        let Some(row_id) = id(row, "_id") else {
            continue;
        };
        let has_connection =
            id(row, "cloudConnectionId").is_some_and(|id| connections.contains(&id));
        let waf_id = text(row, "wafId").unwrap_or_default();
        let kind = waf_kind(Some(cloud_provider), Some(&waf_id));
        let (provider, name, holds, can_challenge) = match (kind, cloud_provider) {
            (Some(WafKind::AwsWebAcl), AWS) => {
                let name = text(row, "name").or_else(|| web_acl_name(&waf_id));
                (
                    Provider::AwsWaf,
                    format!("AWS WAF ({})", name.unwrap_or_default()),
                    Holds::AwsWaf,
                    true,
                )
            }
            (Some(kind @ (WafKind::AzureApplicationGateway | WafKind::AzureFrontDoor)), AZURE) => {
                let name = text(row, "name").or_else(|| last_segment(&waf_id));
                (
                    Provider::AzureWaf,
                    format!("Azure WAF ({})", name.unwrap_or_default()),
                    Holds::AzureWaf {
                        ipv4_only: kind == WafKind::AzureApplicationGateway,
                    },
                    false,
                )
            }
            (Some(WafKind::CloudArmor), GCP) => {
                let name = text(row, "name").or_else(|| last_segment(&waf_id));
                (
                    Provider::CloudArmor,
                    format!("Cloud Armor ({})", name.unwrap_or_default()),
                    Holds::CloudArmor,
                    false,
                )
            }
            _ => {
                tracing::warn!(%project_id, waf = %row_id, "SecurityBlockDestinations: a WAF has no id OneUptime reads; it enforces nothing until it is picked again");
                continue;
            }
        };
        if !has_connection {
            tracing::warn!(%project_id, waf = %row_id, "SecurityBlockDestinations: a WAF has no connection; it enforces nothing until it is picked again");
            continue;
        }
        destinations.push(Destination {
            key: format!("{}:{row_id}", provider.as_str()),
            provider,
            name,
            connection_id: None,
            can_challenge,
            enforces_on_every_machine: false,
            quarantines_files: false,
            holds,
        });
    }
    Ok(destinations)
}

/// The blocklist feeds the project made (`SecurityBlocklistFeedDestination.findForProject`).
async fn feeds(service: &PgService, project_id: Uuid) -> Result<Vec<Destination>, String> {
    Ok(read_rows(
        service,
        "SecurityBlocklistFeed",
        query(&[("projectId", json!(project_id.to_string()))]),
        &["_id", "name", "family"],
        FEED_LIMIT,
    )
    .await?
    .iter()
    .filter_map(|row| {
        let feed_id = id(row, "_id")?;
        Some(Destination {
            key: format!("Feed:{feed_id}"),
            provider: Provider::Feed,
            name: text(row, "name")
                .unwrap_or_else(|| "Blocklist feed".to_string())
                .chars()
                .take(100)
                .collect(),
            connection_id: None,
            can_challenge: false,
            enforces_on_every_machine: false,
            quarantines_files: false,
            holds: Holds::Feed {
                family: text(row, "family"),
            },
        })
    })
    .collect())
}

/// Every machine: the connections to an endpoint product whose blocking switch is on
/// (`EndpointBlockDestinationSources`).
async fn endpoints(
    service: &PgService,
    project_id: Uuid,
    provider: Provider,
) -> Result<Vec<Destination>, String> {
    let (connector, product, quarantines_files, holds) = match provider {
        Provider::MicrosoftDefender => (
            "microsoft-defender-xdr",
            "Microsoft Defender",
            true,
            Holds::MicrosoftDefender,
        ),
        _ => (
            "crowdstrike-falcon",
            "CrowdStrike Falcon",
            false,
            Holds::CrowdStrike,
        ),
    };
    let on: Vec<PgRow> = connections(service, project_id, connector)
        .await?
        .into_iter()
        .filter(|row| is_blocking_turned_on(row.get("config")))
        .collect();
    let count = on.len();
    Ok(on
        .iter()
        .filter_map(|row| {
            let connection_id = id(row, "_id")?;
            Some(Destination {
                key: format!("{}:{connection_id}", provider.as_str()),
                provider,
                name: product_name(product, row, count),
                connection_id: Some(connection_id),
                can_challenge: false,
                enforces_on_every_machine: true,
                quarantines_files,
                holds: holds.clone(),
            })
        })
        .collect())
}

/// Whether a CrowdSec connection holds its Local API and a machine to sign in as
/// (`CrowdSecConnector.readLapiSettings`): `Ok(false)` for one that holds nothing of it, and why
/// not for one that holds part of it while its blocking is on.
fn crowdsec_lapi(row: &PgRow) -> Result<bool, String> {
    let config = row.get("config");
    let secrets = secrets_of(row);
    let lapi_url = setting(config, "lapiUrl");
    let machine_id = setting(config, "machineId");
    let password = setting(secrets.as_ref(), "password");
    let ca = setting(secrets.as_ref(), "caCertificate");
    let certificate = setting(secrets.as_ref(), "clientCertificate");
    let key = setting(secrets.as_ref(), "clientKey");
    let has_certificate = !certificate.is_empty() || !key.is_empty();
    if lapi_url.is_empty()
        && machine_id.is_empty()
        && password.is_empty()
        && !has_certificate
        && ca.is_empty()
    {
        if is_blocking_turned_on(config) {
            return Err("To block addresses with CrowdSec, give its Local API URL, and a machine with its password or a client certificate with its key.".to_string());
        }
        return Ok(false);
    }
    if lapi_url.is_empty() {
        return Err(
            "CrowdSec's Local API needs its URL beside the machine OneUptime signs in as."
                .to_string(),
        );
    }
    if !password.is_empty() && has_certificate {
        return Err(
            "A machine signs in with its password or with a client certificate, not both."
                .to_string(),
        );
    }
    // A TLS machine is named by its certificate.
    if !certificate.is_empty() && !key.is_empty() {
        return Ok(true);
    }
    if machine_id.is_empty() || password.is_empty() {
        return Err("CrowdSec's Local API needs a machine to sign in as: a machine ID with its password, or a client certificate with its key.".to_string());
    }
    Ok(true)
}

/// CrowdSec: each connection whose blocking switch is on and that holds its Local API
/// (`CrowdSecBlockDestinationSource`).
async fn crowdsec(service: &PgService, project_id: Uuid) -> Result<Vec<Destination>, String> {
    let on: Vec<PgRow> = connections(service, project_id, "crowdsec")
        .await?
        .into_iter()
        .filter(|row| is_blocking_turned_on(row.get("config")))
        .collect();
    let count = on.len();
    let mut destinations = Vec::new();
    for row in &on {
        if !crowdsec_lapi(row)? {
            continue;
        }
        let Some(connection_id) = id(row, "_id") else {
            continue;
        };
        let can_challenge = row
            .get("config")
            .and_then(|config| config.get(CHALLENGE_WITH_CAPTCHA_KEY))
            == Some(&Value::Bool(true));
        destinations.push(Destination {
            key: format!("CrowdSec:{connection_id}"),
            provider: Provider::CrowdSec,
            name: product_name("CrowdSec", row, count),
            connection_id: Some(connection_id),
            can_challenge,
            enforces_on_every_machine: false,
            quarantines_files: false,
            holds: Holds::CrowdSec,
        });
    }
    Ok(destinations)
}

/// Every destination the project has, of every kind, each once by its key (the first to name a
/// key keeps it), and the kinds that could not be listed (`SecurityBlockDestinations.findForProject`).
/// Never fails.
pub async fn find_for_project(service: &PgService, project_id: Uuid) -> DestinationsFound {
    let mut found = DestinationsFound::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for provider in [
        Provider::Cloudflare,
        Provider::AwsWaf,
        Provider::AzureWaf,
        Provider::CloudArmor,
        Provider::Feed,
        Provider::MicrosoftDefender,
        Provider::CrowdStrike,
        Provider::CrowdSec,
    ] {
        let listed = match provider {
            Provider::Cloudflare => cloudflare(service, project_id).await,
            Provider::AwsWaf => cloud_wafs(service, project_id, AWS).await,
            Provider::AzureWaf => cloud_wafs(service, project_id, AZURE).await,
            Provider::CloudArmor => cloud_wafs(service, project_id, GCP).await,
            Provider::Feed => feeds(service, project_id).await,
            Provider::MicrosoftDefender | Provider::CrowdStrike => {
                endpoints(service, project_id, provider).await
            }
            Provider::CrowdSec => crowdsec(service, project_id).await,
        };
        match listed {
            Ok(destinations) => {
                for destination in destinations {
                    if !destination.key.is_empty() && seen.insert(destination.key.clone()) {
                        found.destinations.push(destination);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%project_id, provider = provider.as_str(), %error, "SecurityBlockDestinations: could not list the project's destinations of a kind");
                found.failed_providers.push((provider, error));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(provider: Provider, holds: Holds, can_challenge: bool) -> Destination {
        Destination {
            key: format!("{}:x", provider.as_str()),
            provider,
            name: provider.as_str().to_string(),
            connection_id: None,
            can_challenge,
            enforces_on_every_machine: matches!(
                provider,
                Provider::MicrosoftDefender | Provider::CrowdStrike
            ),
            quarantines_files: provider == Provider::MicrosoftDefender,
            holds,
        }
    }

    fn blocks(destination: &Destination) -> Vec<&'static str> {
        destination
            .holder()
            .blocks
            .iter()
            .map(|kind| kind.as_str())
            .collect()
    }

    #[test]
    fn each_kind_of_destination_holds_what_its_product_holds() {
        assert_eq!(
            blocks(&destination(Provider::AwsWaf, Holds::AwsWaf, true)),
            ["IpAddress", "IpRange"]
        );
        assert_eq!(
            blocks(&destination(
                Provider::MicrosoftDefender,
                Holds::MicrosoftDefender,
                false
            )),
            [
                "IpAddress",
                "Domain",
                "Url",
                "FileSha256",
                "FileSha1",
                "FileMd5"
            ]
        );
        assert!(
            destination(Provider::MicrosoftDefender, Holds::MicrosoftDefender, false)
                .holder()
                .quarantines_files
        );
        assert_eq!(
            blocks(&destination(
                Provider::CrowdStrike,
                Holds::CrowdStrike,
                false
            )),
            ["FileSha256", "FileMd5"]
        );
        assert_eq!(
            blocks(&destination(Provider::CrowdSec, Holds::CrowdSec, false)),
            ["IpAddress", "IpRange", "Asn"]
        );
        // A feed of IPv6 holds none of the IPv4 samples.
        let v6 = destination(
            Provider::Feed,
            Holds::Feed {
                family: Some("IPv6".to_string()),
            },
            false,
        );
        assert!(blocks(&v6).is_empty());
        assert!(v6.supports(IndicatorType::IpAddress, Action::Block, "2001:db8::1"));
        assert!(!v6.supports(IndicatorType::IpAddress, Action::Challenge, "2001:db8::1"));
        // An Application Gateway matches IPv4 only.
        let gateway = destination(
            Provider::AzureWaf,
            Holds::AzureWaf { ipv4_only: true },
            false,
        );
        assert!(gateway.supports(IndicatorType::IpAddress, Action::Block, "198.51.100.7"));
        assert!(!gateway.supports(IndicatorType::IpAddress, Action::Block, "2001:db8::1"));
        assert!(!gateway.supports(IndicatorType::IpAddress, Action::Challenge, "198.51.100.7"));
        // CrowdSec challenges only when its bouncers show a captcha.
        assert!(
            !destination(Provider::CrowdSec, Holds::CrowdSec, false).supports(
                IndicatorType::IpAddress,
                Action::Challenge,
                "198.51.100.7"
            )
        );
        assert!(
            destination(Provider::CrowdSec, Holds::CrowdSec, true).supports(
                IndicatorType::IpAddress,
                Action::Challenge,
                "198.51.100.7"
            )
        );
    }

    #[test]
    fn cloudflare_holds_what_its_set_up_mechanism_holds() {
        let unset = destination(
            Provider::Cloudflare,
            Holds::Cloudflare { status: None },
            true,
        );
        assert!(blocks(&unset).is_empty());
        let lists = destination(
            Provider::Cloudflare,
            Holds::Cloudflare {
                status: Some(json!({
                    "checkedAt": "2026-12-19T08:00:00.000Z",
                    "actions": [{ "action": "Block", "choice": { "mechanism": "Lists" }, "isInPlace": true }],
                })),
            },
            true,
        );
        assert_eq!(blocks(&lists), ["IpAddress", "IpRange", "Asn"]);
        assert!(lists.supports(IndicatorType::IpRange, Action::Block, "10.0.0.0/8"));
        assert!(!lists.supports(IndicatorType::IpRange, Action::Block, "10.0.0.0/7"));
        let rules = destination(
            Provider::Cloudflare,
            Holds::Cloudflare {
                status: Some(json!({
                    "checkedAt": "2026-12-19T08:00:00.000Z",
                    "actions": [{ "action": "Block", "choice": { "mechanism": "AccessRules" }, "isInPlace": true }],
                })),
            },
            true,
        );
        assert!(!rules.supports(IndicatorType::IpRange, Action::Block, "198.51.100.0/25"));
        let deleted = destination(
            Provider::Cloudflare,
            Holds::Cloudflare {
                status: Some(json!({
                    "checkedAt": "2026-12-19T08:00:00.000Z",
                    "actions": [{ "action": "Block", "choice": { "mechanism": "Lists" }, "isInPlace": false }],
                })),
            },
            true,
        );
        assert_eq!(blocks(&deleted), ["Asn"]);
    }

    #[test]
    fn a_waf_is_named_by_its_row_else_by_its_id() {
        assert_eq!(
            web_acl_name("arn:aws:wafv2:us-east-1:123456789012:regional/webacl/prod-alb/a1b2"),
            Some("prod-alb".to_string())
        );
        assert_eq!(
            web_acl_name("arn:aws:wafv2:us-east-1:123456789012:regional/ipset/x/y"),
            None
        );
        assert_eq!(
            last_segment("projects/acme-prod/global/securityPolicies/edge"),
            Some("edge".to_string())
        );
        assert!(is_crowdsec_as_value("AS64500"));
        assert!(is_crowdsec_as_value("as 64500"));
        assert!(!is_crowdsec_as_value("AS"));
    }
}
