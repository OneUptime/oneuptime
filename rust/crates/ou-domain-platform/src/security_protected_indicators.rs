//! Whether a block would touch one of the project's own domains, or a file it ships (Node's
//! `SecurityProtectedIndicators`, #10346): the domains, URLs and files beside the addresses of
//! [`crate::security_protected_addresses`], read the same way - as OneUptime (a value is protected
//! whoever asks), each source in one bounded query, and a source that cannot be read, or holds
//! more than one read takes, leaving the answer open, so the block is refused rather than risked.
//!
//! A domain is protected - and so is every name above it, since a block of a domain blocks the
//! names under it (Microsoft Defender's indicators do), and every URL on it - when it is:
//!
//! - on the project's Protected Entities list (a name, or `*.` and a name for every name under
//!   it);
//! - OneUptime's own host (`HOST`), where the Dashboard, its API and every agent report to, or the
//!   host the project's status pages point their DNS at (`STATUS_PAGE_CNAME_RECORD`);
//! - an endpoint product's own service (Microsoft Defender's, CrowdStrike Falcon's): blocking it
//!   cuts every machine off from the product that does the blocking;
//! - the host one of the project's monitors checks;
//! - the domain of one of its status pages;
//! - a domain it verified it owns, with every name under it;
//! - a DNS name its cloud inventory lists for a resource, or a DNS zone it holds there, with every
//!   name under it.
//!
//! A URL whose host is an address is an address's block. A file is protected when its hash is on
//! the Protected Entities list, or when it is the hash of an empty file, which every machine holds
//! many of.

use crate::security_data_hooks::network_address_block::{canonical_address, parse};
use crate::security_data_hooks::security_block_indicator::read_domain;
use crate::security_data_hooks::security_block_rules::{is_file_type, IndicatorValue};
use crate::security_protected_addresses::{
    read_cloud_endpoints, resource_type_label, AddressProtection, ProtectedAddressSource,
    ProtectedAddresses, ProtectionCheck,
};
use crate::security_protected_entities::{matches_domain, normalize_domain, normalize_file_hash};
use ou_security::log_parsers::client_address_trust::{
    get_security_address_scope, SecurityAddressScope,
};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

/// The most rows one source is read for in one check (`PROTECTED_INDICATOR_ROWS_PER_SOURCE`).
pub const PROTECTED_INDICATOR_ROWS_PER_SOURCE: usize = 2000;

/// The endpoint products' own services, which blocking cuts every machine off from: their
/// sensors' and consoles' hosts, their sign-in, and the update and storage hosts they reach
/// (`ENDPOINT_PRODUCT_DOMAINS`). Each protects the names above it as well, so microsoft.com,
/// windows.net and crowdstrike.com are never blocked whole, while a name under one can be.
pub const ENDPOINT_PRODUCT_DOMAINS: [(&str, &[&str]); 2] = [
    (
        "Microsoft Defender",
        &[
            "security.microsoft.com",
            "securitycenter.microsoft.com",
            "securitycenter.windows.com",
            "smartscreen.microsoft.com",
            "events.data.microsoft.com",
            "login.microsoftonline.com",
            "blob.core.windows.net",
            "update.microsoft.com",
            "windowsupdate.com",
        ],
    ),
    (
        "CrowdStrike Falcon",
        &[
            "falcon.crowdstrike.com",
            "api.crowdstrike.com",
            "ts01-b.cloudsink.net",
            "lfodown01-b.cloudsink.net",
        ],
    ),
];

/// The cloud resource types that are a DNS zone: the zone's own name, and every name under it,
/// is the project's (`DNS_ZONE_RESOURCE_TYPES`).
pub const DNS_ZONE_RESOURCE_TYPES: [&str; 5] = [
    "Microsoft.Network/dnszones",
    "Microsoft.Network/dnsZones",
    "Microsoft.Network/privateDnsZones",
    "AWS::Route53::HostedZone",
    "dns.googleapis.com/ManagedZone",
];

/// The hash of a file of no bytes, in each form: blocking one blocks every empty file
/// (`EMPTY_FILE_HASHES`).
pub const EMPTY_FILE_HASHES: [&str; 3] = [
    "d41d8cd98f00b204e9800998ecf8427e",
    "da39a3ee5e6b4b0d3255bfef95601890afd80709",
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
];

/// The most hosts read of one monitor (`MONITOR_TARGET_MAX_HOSTS`).
const MONITOR_TARGET_MAX_HOSTS: usize = 10;

/// The longest name a host has (`MAX_HOST_NAME_LENGTH`).
const MAX_HOST_NAME_LENGTH: usize = 253;

/// What protects every name under a domain (`PROTECTED_SUBDOMAINS_PREFIX`).
const SUBDOMAINS_PREFIX: &str = "*.";

/// Whether a hash is a file of no bytes's (`isEmptyFileHash`).
pub fn is_empty_file_hash(hash: &str) -> bool {
    EMPTY_FILE_HASHES.contains(&hash.trim().to_lowercase().as_str())
}

/// A domain a source protects, and whether it protects every name under it too.
#[derive(Debug, Clone)]
struct ProtectedDomain {
    protection: AddressProtection,
    covers_names_under: bool,
}

/// What one source read: the domains it protects, and whether it read them all.
#[derive(Debug, Default)]
struct DomainReading {
    domains: Vec<ProtectedDomain>,
    is_complete: bool,
}

/// A host name as blocks write it, from what a record says: a URL's host, a bare name, a name and
/// a port (`toDomain`).
fn to_domain(text: &str) -> Option<String> {
    let mut host = text.trim().to_string();
    if host.is_empty() || host.contains("{{") {
        return None;
    }
    if host.contains("://") {
        host = url::Url::parse(&host).ok()?.host_str()?.to_string();
    }
    // A name and a port: "oneuptime.example.com:3000".
    if let Some((name, port)) = host.rsplit_once(':') {
        if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) {
            host = name.to_string();
        }
    }
    read_domain(&host)
}

/// The domains a source protects, each once (`domainsOf`).
fn domains_of<I, S>(
    values: I,
    source: ProtectedAddressSource,
    name: &str,
    covers_names_under: bool,
    record: (Option<&str>, Option<&str>, Option<&str>),
) -> Vec<ProtectedDomain>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let (record_id, kind, location) = record;
    let mut seen: Vec<String> = Vec::new();
    let mut domains = Vec::new();
    for value in values {
        let Some(domain) = to_domain(value.as_ref()) else {
            continue;
        };
        if seen.contains(&domain) {
            continue;
        }
        seen.push(domain.clone());
        domains.push(ProtectedDomain {
            protection: AddressProtection::of_domain(
                source, &domain, name, record_id, kind, location,
            ),
            covers_names_under,
        });
    }
    domains
}

/// Whether a protected domain is one a block of `indicator` touches (`touches`).
fn touches(indicator: &IndicatorValue, domain: &ProtectedDomain) -> bool {
    let entry = if domain.covers_names_under {
        format!("{SUBDOMAINS_PREFIX}{}", domain.protection.protected_value)
    } else {
        domain.protection.protected_value.clone()
    };
    matches_domain(&entry, &indicator.value)
}

/// The `ILIKE` pattern a column's text is held to: `domain` anywhere in it.
fn contains_pattern(domain: &str) -> String {
    let escaped = domain
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// One past what a source keeps, to tell a reading that is not whole.
fn read_limit() -> i64 {
    i64::try_from(PROTECTED_INDICATOR_ROWS_PER_SOURCE + 1).unwrap_or(i64::MAX)
}

/// A row's text column, empty for none.
fn text(row: &PgRow, column: &str) -> String {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// A row's id as text.
fn id(row: &PgRow) -> Option<String> {
    row.try_get::<Uuid, _>("_id").ok().map(|id| id.to_string())
}

/// A row's JSON column, `Null` for none.
fn json(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<Value>, _>(column)
        .ok()
        .flatten()
        .unwrap_or(Value::Null)
}

/// Whether a value can be a machine's name: letters, digits, hyphens, underscores and dots,
/// starting and ending with a letter or a digit, with no two dots together (`isHostNameLike`).
pub fn is_host_name_like(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.len() > MAX_HOST_NAME_LENGTH {
        return false;
    }
    let bytes = text.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        || !bytes.last().is_some_and(u8::is_ascii_alphanumeric)
    {
        return false;
    }
    let mut previous_was_dot = false;
    for &byte in bytes {
        if byte == b'.' {
            if previous_was_dot {
                return false;
            }
            previous_was_dot = true;
            continue;
        }
        previous_was_dot = false;
        if !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') {
            return false;
        }
    }
    true
}

/// What a JSON or typed object holds under `data` (the class) or `value` (its JSON)
/// (`monitorHolder`).
fn monitor_holder(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    let record = value.as_object()?;
    record
        .get("data")
        .filter(|holder| holder.is_object())
        .or_else(|| record.get("value").filter(|holder| holder.is_object()))
        .and_then(Value::as_object)
}

/// A step's destination as text: a string, or the JSON form `{ _type: "URL", value }`
/// (`monitorStepText`).
fn monitor_step_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(record)) => record
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// A field of a nested monitor setting (`dnsMonitor.queryName`) (`monitorSettingText`).
fn monitor_setting_text(setting: Option<&Value>, key: &str) -> String {
    setting
        .and_then(Value::as_object)
        .and_then(|setting| setting.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The hosts a monitor checks, from its steps: a website's or an API's URL by its host; a ping's,
/// a port's, an SSL certificate's or an NTP server's host; the name a DNS monitor looks up and the
/// domain a domain or DNSSEC monitor checks; the host a device's SNMP is polled at. Host names
/// folded, addresses in their one spelling, each once, at most ten (`getMonitorTargetHosts`).
pub fn monitor_target_hosts(monitor_steps: &Value) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    let Some(steps) = monitor_holder(monitor_steps)
        .and_then(|holder| holder.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return hosts;
    };
    for step in steps {
        let Some(data) = monitor_holder(step) else {
            continue;
        };
        let candidates = [
            monitor_step_text(data.get("monitorDestination")),
            monitor_setting_text(data.get("dnsMonitor"), "queryName"),
            monitor_setting_text(data.get("dnssecMonitor"), "domainName"),
            monitor_setting_text(data.get("domainMonitor"), "domainName"),
            monitor_setting_text(data.get("snmpMonitor"), "hostname"),
        ];
        for candidate in candidates {
            if hosts.len() >= MONITOR_TARGET_MAX_HOSTS {
                return hosts;
            }
            let host = crate::security_protected_addresses::normalize_cloud_host(&candidate);
            let target = match canonical_address(&host) {
                Some(address) => (get_security_address_scope(&address)
                    != Some(SecurityAddressScope::Local))
                .then_some(address),
                None => is_host_name_like(&host).then_some(host),
            };
            if let Some(target) = target {
                if !hosts.contains(&target) {
                    hosts.push(target);
                }
            }
        }
    }
    hosts
}

impl ProtectedAddresses {
    /// What protects a block of a domain, a URL or a file, if anything: the first protection
    /// found, the project's own list first (`SecurityProtectedIndicators.findProtection`). Never
    /// fails: a source that cannot be read is named in `unread_sources`.
    pub async fn find_indicator_protection(
        &self,
        project_id: Uuid,
        indicator: &IndicatorValue,
    ) -> ProtectionCheck {
        // A URL on an address is that address's block.
        if let Some(address) = indicator.address.as_deref() {
            return match parse(address) {
                Some(block) => self.find_protection(project_id, &block).await,
                None => ProtectionCheck::default(),
            };
        }
        if is_file_type(Some(indicator.indicator_type.as_str())) {
            return self.find_file_protection(project_id, indicator).await;
        }
        let Some(domain) = indicator.domain.as_deref() else {
            return ProtectionCheck::default();
        };
        let domain = domain.to_lowercase();
        let mut unread_sources: Vec<ProtectedAddressSource> = Vec::new();
        for source in [
            ProtectedAddressSource::ProtectedEntity,
            ProtectedAddressSource::OneUptime,
            ProtectedAddressSource::EndpointProduct,
            ProtectedAddressSource::Monitor,
            ProtectedAddressSource::StatusPage,
            ProtectedAddressSource::ProjectDomain,
            ProtectedAddressSource::CloudResource,
        ] {
            let reading = match source {
                ProtectedAddressSource::ProtectedEntity => {
                    self.read_protected_domains(project_id).await
                }
                ProtectedAddressSource::OneUptime => Ok(DomainReading {
                    domains: self.oneuptime_domains(),
                    is_complete: true,
                }),
                ProtectedAddressSource::EndpointProduct => Ok(DomainReading {
                    domains: endpoint_product_domains(),
                    is_complete: true,
                }),
                ProtectedAddressSource::Monitor => self.read_monitors(project_id, &domain).await,
                ProtectedAddressSource::StatusPage => {
                    self.read_status_pages(project_id, &domain).await
                }
                ProtectedAddressSource::ProjectDomain => {
                    self.read_project_domains(project_id).await
                }
                _ => self.read_cloud_domains(project_id, &domain).await,
            };
            match reading {
                Ok(reading) => {
                    if let Some(found) = reading
                        .domains
                        .iter()
                        .find(|protected| touches(indicator, protected))
                    {
                        return ProtectionCheck {
                            protection: Some(found.protection.clone()),
                            unread_sources: Vec::new(),
                        };
                    }
                    if !reading.is_complete && !unread_sources.contains(&source) {
                        unread_sources.push(source);
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %project_id,
                        source = source.as_str(),
                        value = %indicator.value,
                        error = %error,
                        "SecurityProtectedIndicators: could not read the project's domains of a source; the block is not made"
                    );
                    if !unread_sources.contains(&source) {
                        unread_sources.push(source);
                    }
                }
            }
        }
        ProtectionCheck {
            protection: None,
            unread_sources,
        }
    }

    /// A file's: the hash of an empty file, or a hash on the project's list
    /// (`findFileProtection`).
    async fn find_file_protection(
        &self,
        project_id: Uuid,
        indicator: &IndicatorValue,
    ) -> ProtectionCheck {
        if is_empty_file_hash(&indicator.value) {
            return ProtectionCheck {
                protection: Some(AddressProtection::of_domain(
                    ProtectedAddressSource::EmptyFile,
                    &indicator.value,
                    "",
                    None,
                    None,
                    None,
                )),
                unread_sources: Vec::new(),
            };
        }
        let rows = match sqlx::query(
            r#"SELECT "_id", "value", "description" FROM "SecurityProtectedEntity"
               WHERE "projectId" = $1 AND "entityType" = 'File Hash' AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(read_limit())
        .fetch_all(self.pool())
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%project_id, error = %error, "SecurityProtectedIndicators: could not read the project's protected files; the block is not made");
                return ProtectionCheck {
                    protection: None,
                    unread_sources: vec![ProtectedAddressSource::ProtectedEntity],
                };
            }
        };
        let wanted = normalize_file_hash(&indicator.value);
        let entry = rows
            .iter()
            .find(|row| wanted.is_some() && normalize_file_hash(&text(row, "value")) == wanted);
        if let Some(entry) = entry {
            let description = text(entry, "description");
            return ProtectionCheck {
                protection: Some(AddressProtection::of_domain(
                    ProtectedAddressSource::ProtectedEntity,
                    &text(entry, "value").trim().to_lowercase(),
                    description.trim(),
                    id(entry).as_deref(),
                    None,
                    None,
                )),
                unread_sources: Vec::new(),
            };
        }
        ProtectionCheck {
            protection: None,
            unread_sources: if rows.len() > PROTECTED_INDICATOR_ROWS_PER_SOURCE {
                vec![ProtectedAddressSource::ProtectedEntity]
            } else {
                Vec::new()
            },
        }
    }

    /// The domain entries of the project's Protected Entities list, by their descriptions, kept
    /// as written: `*.example.com` is matched as one, so it is never widened here
    /// (`readProtectedDomains`).
    async fn read_protected_domains(&self, project_id: Uuid) -> Result<DomainReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "value", "description" FROM "SecurityProtectedEntity"
               WHERE "projectId" = $1 AND "entityType" = 'Domain' AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(read_limit())
        .fetch_all(self.pool())
        .await?;
        let is_complete = rows.len() <= PROTECTED_INDICATOR_ROWS_PER_SOURCE;
        let domains = rows
            .iter()
            .take(PROTECTED_INDICATOR_ROWS_PER_SOURCE)
            .filter_map(|row| {
                let entry = normalize_domain(&text(row, "value"))?;
                let description = text(row, "description");
                Some(ProtectedDomain {
                    protection: AddressProtection::of_domain(
                        ProtectedAddressSource::ProtectedEntity,
                        &entry,
                        description.trim(),
                        id(row).as_deref(),
                        None,
                        None,
                    ),
                    covers_names_under: false,
                })
            })
            .collect();
        Ok(DomainReading {
            domains,
            is_complete,
        })
    }

    /// OneUptime's own host - `HOST`, where the Dashboard, its API and every agent report to -
    /// and the host status pages point their DNS at (`STATUS_PAGE_CNAME_RECORD`)
    /// (`getOneUptimeDomains`).
    fn oneuptime_domains(&self) -> Vec<ProtectedDomain> {
        let (host, status_page_cname) = self.oneuptime_hosts();
        domains_of(
            [host, status_page_cname],
            ProtectedAddressSource::OneUptime,
            "OneUptime",
            false,
            (None, None, None),
        )
    }

    /// The hosts the project's monitors check, narrowed to the monitors whose steps name the
    /// domain: a monitor of the same name, or of a name under it, writes it whole
    /// (`readMonitors`).
    async fn read_monitors(
        &self,
        project_id: Uuid,
        domain: &str,
    ) -> Result<DomainReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "monitorSteps" FROM "Monitor"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "monitorSteps"::text ILIKE $2
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(contains_pattern(domain))
        .bind(read_limit())
        .fetch_all(self.pool())
        .await?;
        let is_complete = rows.len() <= PROTECTED_INDICATOR_ROWS_PER_SOURCE;
        let domains = rows
            .iter()
            .take(PROTECTED_INDICATOR_ROWS_PER_SOURCE)
            .flat_map(|row| {
                domains_of(
                    monitor_target_hosts(&json(row, "monitorSteps")),
                    ProtectedAddressSource::Monitor,
                    &text(row, "name"),
                    false,
                    (id(row).as_deref(), None, None),
                )
            })
            .collect();
        Ok(DomainReading {
            domains,
            is_complete,
        })
    }

    /// The project's status pages' own domains, narrowed as the monitors are
    /// (`readStatusPages`).
    async fn read_status_pages(
        &self,
        project_id: Uuid,
        domain: &str,
    ) -> Result<DomainReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT page_domain."_id", page_domain."fullDomain",
                      page."name" AS "statusPageName"
               FROM "StatusPageDomain" page_domain
               LEFT JOIN "StatusPage" page
                 ON page."_id" = page_domain."statusPageId" AND page."deletedAt" IS NULL
               WHERE page_domain."projectId" = $1 AND page_domain."deletedAt" IS NULL
                 AND page_domain."fullDomain" ILIKE $2
               ORDER BY page_domain."createdAt", page_domain."_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(contains_pattern(domain))
        .bind(read_limit())
        .fetch_all(self.pool())
        .await?;
        let is_complete = rows.len() <= PROTECTED_INDICATOR_ROWS_PER_SOURCE;
        let domains = rows
            .iter()
            .take(PROTECTED_INDICATOR_ROWS_PER_SOURCE)
            .flat_map(|row| {
                let full_domain = text(row, "fullDomain");
                let name = Some(text(row, "statusPageName"))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| full_domain.clone());
                domains_of(
                    [full_domain.as_str()],
                    ProtectedAddressSource::StatusPage,
                    &name,
                    false,
                    (id(row).as_deref(), None, None),
                )
            })
            .collect();
        Ok(DomainReading {
            domains,
            is_complete,
        })
    }

    /// The domains the project verified it owns, each with every name under it; read whole, as a
    /// name under one shares no text with the block above it (`readProjectDomains`).
    async fn read_project_domains(&self, project_id: Uuid) -> Result<DomainReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "domain" FROM "Domain"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isVerified" = true
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(read_limit())
        .fetch_all(self.pool())
        .await?;
        let is_complete = rows.len() <= PROTECTED_INDICATOR_ROWS_PER_SOURCE;
        let domains = rows
            .iter()
            .take(PROTECTED_INDICATOR_ROWS_PER_SOURCE)
            .flat_map(|row| {
                let name = text(row, "domain");
                domains_of(
                    [name.as_str()],
                    ProtectedAddressSource::ProjectDomain,
                    &name,
                    true,
                    (id(row).as_deref(), None, None),
                )
            })
            .collect();
        Ok(DomainReading {
            domains,
            is_complete,
        })
    }

    /// The DNS names the project's cloud inventory lists for its resources, narrowed as the
    /// monitors are, and its DNS zones, each with every name under it, read whole
    /// (`readCloudResources`).
    async fn read_cloud_domains(
        &self,
        project_id: Uuid,
        domain: &str,
    ) -> Result<DomainReading, sqlx::Error> {
        const SELECT: &str = r#"SELECT resource."_id", resource."name", resource."cloudProvider",
                   resource."cloudResourceType", resource."cloudEndpoints",
                   connection."name" AS "connectionName"
            FROM "CloudResource" resource
            LEFT JOIN "CloudConnection" connection
              ON connection."_id" = resource."cloudConnectionId" AND connection."deletedAt" IS NULL
            WHERE resource."projectId" = $1 AND resource."deletedAt" IS NULL
              AND resource."isArchived" = false"#;
        let by_endpoint = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT}
              AND resource."cloudEndpoints"::text ILIKE $2
            ORDER BY resource."createdAt", resource."_id"
            LIMIT $3"#
        )))
        .bind(project_id)
        .bind(contains_pattern(domain))
        .bind(read_limit())
        .fetch_all(self.pool())
        .await?;
        let zones = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT}
              AND resource."cloudResourceType" = ANY($2)
            ORDER BY resource."createdAt", resource."_id"
            LIMIT $3"#
        )))
        .bind(project_id)
        .bind(DNS_ZONE_RESOURCE_TYPES.map(str::to_string).to_vec())
        .bind(read_limit())
        .fetch_all(self.pool())
        .await?;
        let is_complete = by_endpoint.len() <= PROTECTED_INDICATOR_ROWS_PER_SOURCE
            && zones.len() <= PROTECTED_INDICATOR_ROWS_PER_SOURCE;
        let mut domains: Vec<ProtectedDomain> = Vec::new();
        for (rows, is_zone) in [(&by_endpoint, false), (&zones, true)] {
            for row in rows.iter().take(PROTECTED_INDICATOR_ROWS_PER_SOURCE) {
                let name = text(row, "name");
                let kind = resource_type_label(
                    &text(row, "cloudProvider"),
                    &text(row, "cloudResourceType"),
                );
                let location = text(row, "connectionName");
                let values = if is_zone {
                    vec![name.clone()]
                } else {
                    read_cloud_endpoints(&json(row, "cloudEndpoints"))
                };
                domains.extend(domains_of(
                    values,
                    ProtectedAddressSource::CloudResource,
                    &name,
                    is_zone,
                    (
                        id(row).as_deref(),
                        Some(kind.as_str()),
                        Some(location.as_str()),
                    ),
                ));
            }
        }
        Ok(DomainReading {
            domains,
            is_complete,
        })
    }
}

/// The endpoint products' own services (`getEndpointProductDomains`).
fn endpoint_product_domains() -> Vec<ProtectedDomain> {
    ENDPOINT_PRODUCT_DOMAINS
        .iter()
        .flat_map(|(name, domains)| {
            domains_of(
                domains.iter().copied(),
                ProtectedAddressSource::EndpointProduct,
                name,
                false,
                (None, None, None),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_monitor_checks_the_hosts_its_steps_name_and_no_local_address() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": {
                    "monitorDestination": { "_type": "URL", "value": "https://Shop.Example.com:8443/health?x=1" }
                } },
                { "_type": "MonitorStep", "value": { "monitorDestination": "127.0.0.1" } },
                { "_type": "MonitorStep", "value": { "monitorDestination": "198.51.100.7" } },
                { "_type": "MonitorStep", "value": { "dnsMonitor": { "queryName": "mail.example.com" } } },
                { "_type": "MonitorStep", "value": { "domainMonitor": { "domainName": "example.org" } } },
                { "_type": "MonitorStep", "value": { "monitorDestination": "not a host!" } },
            ] }
        });
        assert_eq!(
            monitor_target_hosts(&steps),
            [
                "shop.example.com",
                "198.51.100.7",
                "mail.example.com",
                "example.org"
            ]
        );
        assert!(monitor_target_hosts(&json!({})).is_empty());
    }

    #[test]
    fn a_record_writes_a_domain_as_a_block_does() {
        assert_eq!(
            to_domain("https://OneUptime.Example.com/dashboard").as_deref(),
            Some("oneuptime.example.com")
        );
        assert_eq!(
            to_domain("oneuptime.example.com:3000").as_deref(),
            Some("oneuptime.example.com")
        );
        assert_eq!(to_domain("{{host}}"), None);
        assert_eq!(to_domain("localhost"), None);
        assert_eq!(to_domain(""), None);
    }

    #[test]
    fn an_empty_file_is_known_by_each_of_its_hashes() {
        for hash in EMPTY_FILE_HASHES {
            assert!(is_empty_file_hash(&hash.to_uppercase()));
        }
        assert!(!is_empty_file_hash("0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn a_host_name_is_letters_digits_hyphens_underscores_and_single_dots() {
        assert!(is_host_name_like("web-3.internal_lan"));
        assert!(!is_host_name_like("-web"));
        assert!(!is_host_name_like("web..lan"));
        assert!(!is_host_name_like("web lan"));
        assert!(!is_host_name_like("*.example.com"));
    }
}
