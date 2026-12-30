//! Project protected-address lookup, DNS resolution, and PostgreSQL row extractors.

use super::*;
use crate::security_data_hooks::network_address_block::{canonical_address, NetworkAddressBlock};
use crate::security_trusted_proxies::{cloudflare_ranges, is_behind_cloudflare, read_sources};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::log_parsers::client_address_trust::{to_trusted_proxies, TrustedProxies};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use uuid::Uuid;

/// A source's reader, run by [`ProtectedAddresses::read_source`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reader {
    ProtectedEntities,
    Probes,
    AddressNames,
    Hosts,
    KubernetesNodes,
    CloudResources,
    NetworkDevices,
    NetworkEndpoints,
    LoadBalancers,
    Edges,
    TrustedProxies,
}

impl Reader {
    /// Every source, the project's own list first, in the order a check reads them.
    const ALL: [Self; 11] = [
        Self::ProtectedEntities,
        Self::Probes,
        Self::AddressNames,
        Self::Hosts,
        Self::KubernetesNodes,
        Self::CloudResources,
        Self::NetworkDevices,
        Self::NetworkEndpoints,
        Self::LoadBalancers,
        Self::Edges,
        Self::TrustedProxies,
    ];

    pub(super) const fn source(self) -> ProtectedAddressSource {
        match self {
            Self::ProtectedEntities => ProtectedAddressSource::ProtectedEntity,
            Self::Probes => ProtectedAddressSource::Probe,
            Self::AddressNames => ProtectedAddressSource::AddressName,
            Self::Hosts => ProtectedAddressSource::Host,
            Self::KubernetesNodes => ProtectedAddressSource::KubernetesNode,
            Self::CloudResources | Self::LoadBalancers => ProtectedAddressSource::CloudResource,
            Self::NetworkDevices => ProtectedAddressSource::NetworkDevice,
            Self::NetworkEndpoints => ProtectedAddressSource::NetworkEndpoint,
            Self::Edges => ProtectedAddressSource::Edge,
            Self::TrustedProxies => ProtectedAddressSource::TrustedProxy,
        }
    }
}

impl ProtectedAddresses {
    /// Reads `pool`'s projects; OneUptime Cloud's probes check from `ip_whitelist`
    /// (`IP_WHITELIST`), and an edge's published ranges are fetched under `policy`.
    pub fn new(pool: PgPool, ip_whitelist: impl Into<String>, policy: SsrfPolicy) -> Self {
        Self {
            pool,
            ip_whitelist: ip_whitelist.into(),
            oneuptime_hosts: (String::new(), String::new()),
            policy,
            dns: DnsCache::default(),
            feeds: Mutex::new(HashMap::new()),
        }
    }

    /// The proxies the project trusts, as the addresses of its events are read with.
    pub async fn trusted_proxies(&self, project_id: Uuid) -> TrustedProxies {
        let (sources, _) = read_sources(&self.pool, &self.policy, project_id).await;
        sources.proxies()
    }

    /// The same, knowing OneUptime's own host `host` (`HOST`) and the host status pages point
    /// their DNS at, `status_page_cname` (`STATUS_PAGE_CNAME_RECORD`).
    #[must_use]
    pub fn with_oneuptime_hosts(
        mut self,
        host: impl Into<String>,
        status_page_cname: impl Into<String>,
    ) -> Self {
        self.oneuptime_hosts = (host.into(), status_page_cname.into());
        self
    }

    /// OneUptime's own host and the host status pages point their DNS at.
    pub(crate) fn oneuptime_hosts(&self) -> (&str, &str) {
        (&self.oneuptime_hosts.0, &self.oneuptime_hosts.1)
    }

    /// The database what a project protects is read from.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// What protects a block of `block` in `project_id`, if anything: the first protection
    /// found, the project's own list first (`findProtection`). Never fails: a source that cannot
    /// be read is named in `unread_sources`.
    pub async fn find_protection(
        &self,
        project_id: Uuid,
        block: &NetworkAddressBlock,
    ) -> ProtectionCheck {
        if let Some(local) = find_local_range_protection(block) {
            return ProtectionCheck {
                protection: Some(local),
                unread_sources: Vec::new(),
            };
        }
        for statics in [
            oneuptime_cloud_protections(&self.ip_whitelist),
            google_front_end_protections(),
        ] {
            if let Some(found) = find_protection_among(block, &statics) {
                return ProtectionCheck {
                    protection: Some(found.clone()),
                    unread_sources: Vec::new(),
                };
            }
        }
        let scan = SourceScan {
            contains: protected_address_prefilter(block),
            limit: PROTECTED_ADDRESS_ROWS_PER_SOURCE,
        };
        let mut unread_sources: Vec<ProtectedAddressSource> = Vec::new();
        for reader in Reader::ALL {
            let source = reader.source();
            match self.read_source(reader, project_id, &scan).await {
                Ok(reading) => {
                    if let Some(found) = find_protection_among(block, &reading.protections) {
                        return ProtectionCheck {
                            protection: Some(found.clone()),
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
                        block = %block.text,
                        error = %error,
                        "SecurityProtectedAddresses: could not read the project's addresses of a source; the block is not made"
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

    /// Every address and range OneUptime protects in `project_id`, read whole, from the very
    /// sources [`Self::find_protection`] reads, up to `limit_per_source` rows each
    /// (`readAllProtections`). Never fails.
    pub async fn read_all_protections(
        &self,
        project_id: Uuid,
        limit_per_source: usize,
    ) -> ProtectionSnapshot {
        let scan = SourceScan {
            contains: None,
            limit: limit_per_source,
        };
        let mut snapshot = ProtectionSnapshot {
            protections: local_range_protections()
                .into_iter()
                .chain(oneuptime_cloud_protections(&self.ip_whitelist))
                .chain(google_front_end_protections())
                .collect(),
            ..ProtectionSnapshot::default()
        };
        for reader in Reader::ALL {
            let source = reader.source();
            match self.read_source(reader, project_id, &scan).await {
                Ok(reading) => {
                    snapshot.protections.extend(reading.protections);
                    if !reading.is_complete && !snapshot.incomplete_sources.contains(&source) {
                        snapshot.incomplete_sources.push(source);
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %project_id,
                        source = source.as_str(),
                        error = %error,
                        "SecurityProtectedAddresses: could not read the project's addresses of a source for its blocklist feeds"
                    );
                    if !snapshot.unread_sources.contains(&source) {
                        snapshot.unread_sources.push(source);
                    }
                }
            }
        }
        snapshot
    }

    /// What a project's blocklist feeds hold their entries to as they serve them
    /// (`SecurityBlocklistFeedProtection.check`): the Protected Entities list read afresh, and
    /// everything OneUptime protects by itself, kept a minute per project on this server. A
    /// source that cannot be read makes the check unreadable, and is read again on the next
    /// fetch.
    pub async fn feed_protection(&self, project_id: Uuid) -> FeedProtectionCheck {
        let listed = match self.read_protected_entities(project_id).await {
            Ok(reading) => reading.protections,
            Err(error) => {
                tracing::warn!(%project_id, error = %error, "SecurityBlocklistFeedProtection: could not read the project's Protected Entities; its feeds serve nothing new until they can be read");
                return FeedProtectionCheck::default();
            }
        };
        let snapshot = self.feed_snapshot(project_id).await;
        if !snapshot.unread_sources.is_empty() {
            self.feeds.lock().remove(&project_id);
            return FeedProtectionCheck::default();
        }
        if !snapshot.incomplete_sources.is_empty() {
            tracing::debug!(%project_id, "SecurityBlocklistFeedProtection: the project holds more rows of a source than one read takes; its feeds hold their entries to the rows read, and every block was checked against all of them when it was made");
        }
        FeedProtectionCheck {
            is_readable: true,
            protections: listed
                .into_iter()
                .chain(snapshot.protections.into_iter().filter(|protection| {
                    protection.source != ProtectedAddressSource::ProtectedEntity
                }))
                .collect(),
        }
    }

    /// Everything OneUptime protects of the project, kept [`FEED_PROTECTION_CACHE`].
    pub(super) async fn feed_snapshot(&self, project_id: Uuid) -> ProtectionSnapshot {
        if let Some(cached) = self.feeds.lock().get(&project_id) {
            if cached.read_at.elapsed() < FEED_PROTECTION_CACHE {
                return cached.snapshot.clone();
            }
        }
        let snapshot = self
            .read_all_protections(project_id, FEED_PROTECTION_ROWS_PER_SOURCE)
            .await;
        if snapshot.unread_sources.is_empty() {
            let mut feeds = self.feeds.lock();
            if feeds.len() >= CACHED_PROJECTS && !feeds.contains_key(&project_id) {
                if let Some(oldest) = feeds
                    .iter()
                    .min_by_key(|(_, cached)| cached.read_at)
                    .map(|(id, _)| *id)
                {
                    feeds.remove(&oldest);
                }
            }
            feeds.insert(
                project_id,
                CachedSnapshot {
                    snapshot: snapshot.clone(),
                    read_at: Instant::now(),
                },
            );
        }
        snapshot
    }

    pub(super) async fn read_source(
        &self,
        reader: Reader,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        match reader {
            Reader::ProtectedEntities => self.read_protected_entities(project_id).await,
            Reader::Probes => self.read_probes(project_id, scan).await,
            Reader::AddressNames => self.read_address_names(project_id, scan).await,
            Reader::Hosts => self.read_hosts(project_id, scan).await,
            Reader::KubernetesNodes => self.read_kubernetes_nodes(project_id, scan).await,
            Reader::CloudResources => self.read_cloud_resources(project_id, scan).await,
            Reader::NetworkDevices => self.read_network_devices(project_id, scan).await,
            Reader::NetworkEndpoints => self.read_network_endpoints(project_id, scan).await,
            Reader::LoadBalancers => self.read_load_balancers(project_id).await,
            Reader::Edges => self.read_edges(project_id).await,
            Reader::TrustedProxies => self.read_trusted_proxies(project_id).await,
        }
    }

    /// The project's Protected Entities list: its address entries (`readProtectedEntities`).
    pub(super) async fn read_protected_entities(
        &self,
        project_id: Uuid,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "value", "description" FROM "SecurityProtectedEntity"
               WHERE "projectId" = $1 AND "entityType" = 'IP Address' AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(i64::try_from(LIMIT_PER_PROJECT).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let is_complete = rows.len() < LIMIT_PER_PROJECT;
        let mut protections = Vec::new();
        for row in &rows {
            let value = text(row, "value");
            let description = text(row, "description");
            let name = if description.trim().is_empty() {
                value.clone()
            } else {
                description.trim().to_string()
            };
            protections.extend(protections_of(
                [value.as_str()],
                ProtectedAddressSource::ProtectedEntity,
                &name,
                id(row).as_deref(),
                None,
                None,
            ));
        }
        Ok(SourceReading {
            protections,
            is_complete,
        })
    }

    /// The addresses the project's probes check in from and those on their own network
    /// interfaces, and the addresses OneUptime's own probes check in from (`readProbes`).
    pub(super) async fn read_probes(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let own = self.read_project_probes(project_id, scan).await?;
        let global = self.read_global_probes(scan).await?;
        Ok(SourceReading {
            protections: own
                .protections
                .into_iter()
                .chain(global.protections)
                .collect(),
            is_complete: own.is_complete && global.is_complete,
        })
    }

    /// The project's own probes, as OneUptime reads them (`readProjectProbes`).
    pub(super) async fn read_project_probes(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let own = sqlx::query(
            r#"SELECT "_id", "name", "egressIpAddress", "interfaceIpAddresses" FROM "Probe"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2::text IS NULL AND ("egressIpAddress" IS NOT NULL OR "interfaceIpAddresses" IS NOT NULL))
                   OR "egressIpAddress" ILIKE $2 OR "interfaceIpAddresses" ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (own, is_complete) = scan.keep(own);
        Ok(SourceReading {
            protections: own
                .iter()
                .flat_map(|row| probe_protections(row, ProtectedAddressSource::Probe))
                .collect(),
            is_complete,
        })
    }

    /// OneUptime's own probes, which belong to no project: read as OneUptime, whoever asks
    /// (`readGlobalProbes`).
    pub(super) async fn read_global_probes(
        &self,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let global = sqlx::query(
            r#"SELECT "_id", "name", "egressIpAddress", NULL::text AS "interfaceIpAddresses"
               FROM "Probe"
               WHERE "isGlobalProbe" = true AND "deletedAt" IS NULL
                 AND (($1::text IS NULL AND "egressIpAddress" IS NOT NULL) OR "egressIpAddress" ILIKE $1)
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (global, is_complete) = scan.keep(global);
        Ok(SourceReading {
            protections: global
                .iter()
                .flat_map(|row| probe_protections(row, ProtectedAddressSource::GlobalProbe))
                .collect(),
            is_complete,
        })
    }

    /// The addresses and ranges people named (Network > Address Names): the addresses the scan's
    /// text finds, and every range, since a range that holds the block shares no text with it
    /// (`readAddressNames`).
    pub(super) async fn read_address_names(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let pattern = scan.pattern();
        let addresses = sqlx::query(
            r#"SELECT "_id", "name", "address" FROM "NetworkAddressName"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2::text IS NULL AND "address" IS NOT NULL) OR "address" ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(pattern.as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let ranges = if scan.contains.is_some() {
            sqlx::query(
                r#"SELECT "_id", "name", "address" FROM "NetworkAddressName"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "address" LIKE '%/%'
                   ORDER BY "createdAt", "_id"
                   LIMIT $2"#,
            )
            .bind(project_id)
            .bind(i64::try_from(LIMIT_PER_PROJECT + 1).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?
        } else {
            Vec::new()
        };
        let (addresses, addresses_complete) = scan.keep(addresses);
        let ranges_complete = ranges.len() <= LIMIT_PER_PROJECT;
        Ok(SourceReading {
            protections: addresses
                .iter()
                .chain(ranges.iter().take(LIMIT_PER_PROJECT))
                .flat_map(address_name_protections)
                .collect(),
            is_complete: addresses_complete && ranges_complete,
        })
    }

    /// Its hosts' addresses; archived hosts protect nothing (`readHosts`).
    pub(super) async fn read_hosts(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "hostIdentifier", "hostIpAddresses"::text AS "hostIpAddresses"
               FROM "Host"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
                 AND (($2::text IS NULL AND "hostIpAddresses" IS NOT NULL)
                   OR "hostIpAddresses"::text ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (rows, is_complete) = scan.keep(rows);
        Ok(SourceReading {
            protections: rows.iter().flat_map(host_protections).collect(),
            is_complete,
        })
    }

    /// Its Kubernetes nodes' InternalIP and ExternalIP (`readKubernetesNodes`).
    pub(super) async fn read_kubernetes_nodes(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "status" FROM "KubernetesResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "kind" = 'Node'
                 AND (($2::text IS NULL AND "status" IS NOT NULL) OR "status"::text ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (rows, is_complete) = scan.keep(rows);
        Ok(SourceReading {
            protections: rows.iter().flat_map(kubernetes_node_protections).collect(),
            is_complete,
        })
    }

    /// Cloud resources whose cloud lists an address among their endpoints or their properties,
    /// read once by each (`readCloudResources`).
    pub(super) async fn read_cloud_resources(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        const SELECT: &str = r#"SELECT resource."_id", resource."name", resource."cloudProvider",
                   resource."cloudResourceType", resource."cloudEndpoints", resource."cloudProperties",
                   connection."name" AS "connectionName"
            FROM "CloudResource" resource
            LEFT JOIN "CloudConnection" connection
              ON connection."_id" = resource."cloudConnectionId" AND connection."deletedAt" IS NULL
            WHERE resource."projectId" = $1 AND resource."deletedAt" IS NULL
              AND resource."isArchived" = false"#;
        let pattern = scan.pattern();
        let by_endpoint = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT}
              AND (($2::text IS NULL AND resource."cloudEndpoints" IS NOT NULL)
                OR resource."cloudEndpoints"::text ILIKE $2)
            ORDER BY resource."createdAt", resource."_id"
            LIMIT $3"#
        )))
        .bind(project_id)
        .bind(pattern.as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let by_property = match pattern.as_deref() {
            Some(pattern) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT}
                      AND resource."cloudProperties"::text ILIKE $2
                    ORDER BY resource."createdAt", resource."_id"
                    LIMIT $3"#
                )))
                .bind(project_id)
                .bind(pattern)
                .bind(scan.read_limit())
                .fetch_all(&self.pool)
                .await?
            }
            None => Vec::new(),
        };
        let (by_endpoint, endpoint_complete) = scan.keep(by_endpoint);
        let (by_property, property_complete) = scan.keep(by_property);
        let mut seen: HashSet<String> = HashSet::new();
        let mut protections = Vec::new();
        for row in by_endpoint.iter().chain(by_property.iter()) {
            if !seen.insert(id(row).unwrap_or_default()) {
                continue;
            }
            protections.extend(cloud_resource_protections(row));
        }
        Ok(SourceReading {
            protections,
            is_complete: endpoint_complete && property_complete,
        })
    }

    /// Load balancers, which AWS lists by a DNS name: the addresses each name resolves to now. A
    /// name that exists nowhere protects nothing; one whose lookup failed leaves the reading
    /// incomplete (`readLoadBalancers`).
    pub(super) async fn read_load_balancers(
        &self,
        project_id: Uuid,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT resource."_id", resource."name", resource."cloudProvider",
                      resource."cloudResourceType", resource."cloudEndpoints",
                      connection."name" AS "connectionName"
               FROM "CloudResource" resource
               LEFT JOIN "CloudConnection" connection
                 ON connection."_id" = resource."cloudConnectionId" AND connection."deletedAt" IS NULL
               WHERE resource."projectId" = $1 AND resource."deletedAt" IS NULL
                 AND resource."isArchived" = false AND resource."cloudResourceType" = ANY($2)
               ORDER BY resource."createdAt", resource."_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(LOAD_BALANCER_TYPES.map(str::to_string).to_vec())
        .bind(i64::try_from(LOAD_BALANCERS_RESOLVED_PER_CHECK + 1).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let is_whole = rows.len() <= LOAD_BALANCERS_RESOLVED_PER_CHECK;
        let mut protections = Vec::new();
        let mut is_every_name_resolved = true;
        for batch in rows
            .iter()
            .take(LOAD_BALANCERS_RESOLVED_PER_CHECK)
            .collect::<Vec<_>>()
            .chunks(DNS_NAMES_RESOLVED_AT_ONCE)
        {
            let resolved =
                futures::future::join_all(batch.iter().map(|row| self.resolve_load_balancer(row)))
                    .await;
            for reading in resolved {
                is_every_name_resolved &= reading.is_complete;
                protections.extend(reading.protections);
            }
        }
        Ok(SourceReading {
            protections,
            is_complete: is_every_name_resolved && is_whole,
        })
    }

    /// One load balancer's addresses, from the DNS names it is listed by (an endpoint that is an
    /// address is read as one elsewhere): whole only when every name was looked up.
    pub(super) async fn resolve_load_balancer(&self, row: &PgRow) -> SourceReading {
        let endpoints: Value = row
            .try_get::<Option<Value>, _>("cloudEndpoints")
            .ok()
            .flatten()
            .unwrap_or(Value::Null);
        let mut addresses: Vec<String> = Vec::new();
        let mut is_complete = true;
        for name in read_cloud_endpoints(&endpoints)
            .into_iter()
            .filter(|endpoint| canonical_address(endpoint).is_none())
        {
            let (found, is_resolved) = self.dns.lookup(&name).await;
            is_complete &= is_resolved;
            addresses.extend(found);
        }
        SourceReading {
            protections: protections_of(
                addresses,
                ProtectedAddressSource::CloudResource,
                &text(row, "name"),
                id(row).as_deref(),
                Some(&resource_type_label(
                    &text(row, "cloudProvider"),
                    &text(row, "cloudResourceType"),
                )),
                Some(&text(row, "connectionName")),
            ),
            is_complete,
        }
    }

    /// Network devices, by the address they are polled at and their Other Addresses; archived
    /// devices protect nothing (`readNetworkDevices`).
    pub(super) async fn read_network_devices(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        const SELECT: &str = r#"SELECT "_id", "name", "hostname", "otherAddresses"::text AS "otherAddresses"
            FROM "NetworkDevice"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false"#;
        let pattern = scan.pattern();
        let polled = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT}
              AND (($2::text IS NULL AND "hostname" IS NOT NULL) OR "hostname" ILIKE $2)
            ORDER BY "createdAt", "_id"
            LIMIT $3"#
        )))
        .bind(project_id)
        .bind(pattern.as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let other = match pattern.as_deref() {
            Some(pattern) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT}
                      AND "otherAddresses"::text ILIKE $2
                    ORDER BY "createdAt", "_id"
                    LIMIT $3"#
                )))
                .bind(project_id)
                .bind(pattern)
                .bind(scan.read_limit())
                .fetch_all(&self.pool)
                .await?
            }
            None => Vec::new(),
        };
        let (polled, polled_complete) = scan.keep(polled);
        let (other, other_complete) = scan.keep(other);
        let mut seen: HashSet<String> = HashSet::new();
        let mut protections = Vec::new();
        for row in polled.iter().chain(other.iter()) {
            if !seen.insert(id(row).unwrap_or_default()) {
                continue;
            }
            protections.extend(network_device_protections(row));
        }
        Ok(SourceReading {
            protections,
            is_complete: polled_complete && other_complete,
        })
    }

    /// Its network endpoints' addresses (`readNetworkEndpoints`).
    pub(super) async fn read_network_endpoints(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "ipAddress", "hostname" FROM "NetworkEndpoint"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2::text IS NULL AND "ipAddress" IS NOT NULL) OR "ipAddress" ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (rows, is_complete) = scan.keep(rows);
        Ok(SourceReading {
            protections: rows.iter().flat_map(network_endpoint_protections).collect(),
            is_complete,
        })
    }

    /// The published ranges of the edge in front of the app, when the project connected one
    /// (`readEdges`).
    pub(super) async fn read_edges(&self, project_id: Uuid) -> Result<SourceReading, sqlx::Error> {
        let mut protections = Vec::new();
        if is_behind_cloudflare(&self.pool, project_id).await? {
            let ranges: Vec<String> = cloudflare_ranges(&self.policy)
                .await
                .into_iter()
                .map(|block| block.text)
                .collect();
            protections.extend(protections_of(
                ranges,
                ProtectedAddressSource::Edge,
                "Cloudflare",
                None,
                None,
                None,
            ));
        }
        Ok(SourceReading {
            protections,
            is_complete: true,
        })
    }

    /// The project's Trusted Proxies, read whole (`readTrustedProxies`).
    pub(super) async fn read_trusted_proxies(
        &self,
        project_id: Uuid,
    ) -> Result<SourceReading, sqlx::Error> {
        let listed: Option<String> = sqlx::query_scalar(
            r#"SELECT "securityTrustedProxies" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        let blocks: Vec<String> = to_trusted_proxies(listed.as_deref().unwrap_or_default())
            .blocks
            .into_iter()
            .map(|block| block.text)
            .collect();
        Ok(SourceReading {
            protections: protections_of(
                blocks,
                ProtectedAddressSource::TrustedProxy,
                "",
                None,
                None,
                None,
            ),
            is_complete: true,
        })
    }
}

/// A row's text column, empty for none.
pub(super) fn text(row: &PgRow, column: &str) -> String {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// A row's id as text.
pub(super) fn id(row: &PgRow) -> Option<String> {
    row.try_get::<Uuid, _>("_id").ok().map(|id| id.to_string())
}

/// What a source reads of a record's row, whether OneUptime read it in SQL or a reader through
/// the record's permissions (`findBy` with the reader's props).
pub(super) trait Fields {
    /// A text column, empty for none.
    fn text(&self, column: &str) -> String;
    /// A JSON column, `Null` for none.
    fn json(&self, column: &str) -> Value;
    /// The row's id.
    fn record_id(&self) -> Option<String>;
    /// The name of the cloud account a cloud resource is in.
    fn connection_name(&self) -> String;
}

impl Fields for PgRow {
    fn text(&self, column: &str) -> String {
        text(self, column)
    }

    fn json(&self, column: &str) -> Value {
        self.try_get::<Option<Value>, _>(column)
            .ok()
            .flatten()
            .unwrap_or(Value::Null)
    }

    fn record_id(&self) -> Option<String> {
        id(self)
    }

    fn connection_name(&self) -> String {
        text(self, "connectionName")
    }
}

impl Fields for ou_db_pg::PgRow {
    fn text(&self, column: &str) -> String {
        match self.get(column) {
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        }
    }

    fn json(&self, column: &str) -> Value {
        match self.get(column) {
            Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
            Some(value) => value.clone(),
            None => Value::Null,
        }
    }

    fn record_id(&self) -> Option<String> {
        self.get("_id").and_then(ou_db_pg::relation_id::read)
    }

    fn connection_name(&self) -> String {
        self.get("cloudConnection")
            .and_then(|connection| connection.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }
}

/// A probe's addresses: the one it checks in from and those on its own network interfaces, once
/// each (`toOneUptimeProbe`).
pub(super) fn probe_protections<R: Fields>(
    row: &R,
    source: ProtectedAddressSource,
) -> Vec<AddressProtection> {
    let mut addresses: Vec<String> = Vec::new();
    for address in canonical_address(&row.text("egressIpAddress"))
        .into_iter()
        .chain(crate::security_telemetry_scan::probes::interface_addresses(
            &row.text("interfaceIpAddresses"),
        ))
    {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    protections_of(
        addresses,
        source,
        &row.text("name"),
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// An Address Name's address or range, by its name or else the address (`readAddressNames`).
pub(super) fn address_name_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let address = row.text("address");
    let named = row.text("name");
    let name = if named.trim().is_empty() {
        address.clone()
    } else {
        named.trim().to_string()
    };
    protections_of(
        [address.as_str()],
        ProtectedAddressSource::AddressName,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A host's addresses, by its name or else its identifier (`readHosts`).
pub(super) fn host_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let name = Some(row.text("name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| row.text("hostIdentifier"));
    let addresses = row.text("hostIpAddresses");
    protections_of(
        list_entries(&addresses),
        ProtectedAddressSource::Host,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A Kubernetes node's InternalIP and ExternalIP (`readKubernetesNodes`).
pub(super) fn kubernetes_node_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    protections_of(
        kubernetes_node_addresses(&row.json("status")),
        ProtectedAddressSource::KubernetesNode,
        &row.text("name"),
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A cloud resource's addresses among its endpoints and its properties, with its kind and the
/// account it is in (`readCloudResources`).
pub(super) fn cloud_resource_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let mut values = read_cloud_endpoints(&row.json("cloudEndpoints"));
    values.extend(flatten_cloud_properties(&row.json("cloudProperties")));
    protections_of(
        values,
        ProtectedAddressSource::CloudResource,
        &row.text("name"),
        row.record_id().as_deref(),
        Some(&resource_type_label(
            &row.text("cloudProvider"),
            &row.text("cloudResourceType"),
        )),
        Some(&row.connection_name()),
    )
}

/// A network device's address it is polled at and its Other Addresses, by its name or else that
/// address (`readNetworkDevices`).
pub(super) fn network_device_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let hostname = row.text("hostname");
    let others = row.text("otherAddresses");
    let name = Some(row.text("name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| hostname.clone());
    protections_of(
        std::iter::once(hostname.as_str()).chain(list_entries(&others)),
        ProtectedAddressSource::NetworkDevice,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A network endpoint's address, by its host name or else the address (`readNetworkEndpoints`).
pub(super) fn network_endpoint_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let address = row.text("ipAddress");
    let name = Some(row.text("hostname"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| address.clone());
    protections_of(
        [address.as_str()],
        ProtectedAddressSource::NetworkEndpoint,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A Kubernetes node's InternalIP and ExternalIP addresses (`kubernetesAddresses`).
pub(super) fn kubernetes_node_addresses(status: &Value) -> Vec<String> {
    status
        .get("addresses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| {
            matches!(
                entry.get("type").and_then(Value::as_str),
                Some("InternalIP" | "ExternalIP")
            )
        })
        .filter_map(|entry| entry.get("address").and_then(Value::as_str))
        .filter(|address| !address.is_empty())
        .map(str::to_string)
        .collect()
}

/// A cloud endpoint's host, as Node's `normalizeCloudHost` reads it: without a scheme, a path, a
/// user or a port, and without brackets around an IPv6 address.
pub(crate) fn normalize_cloud_host(value: &str) -> String {
    let mut text = value.trim().to_lowercase();
    if let Some(index) = text.find("://") {
        text = text[index + 3..].to_string();
    }
    for separator in ['/', '?', '#'] {
        if let Some(index) = text.find(separator) {
            text.truncate(index);
        }
    }
    if let Some(index) = text.rfind('@') {
        text = text[index + 1..].to_string();
    }
    if let Some(rest) = text.strip_prefix('[') {
        return match rest.find(']') {
            Some(close) if close > 0 => rest[..close].to_string(),
            _ => String::new(),
        };
    }
    if let Some(colon) = text.find(':') {
        if !text[colon + 1..].contains(':') {
            text.truncate(colon);
        }
    }
    text.trim_end_matches('.').to_string()
}

/// A cloud resource's endpoints (`readCloudEndpoints`): each host once, at most
/// [`CLOUD_ENDPOINTS_MAX`].
pub(crate) fn read_cloud_endpoints(value: &Value) -> Vec<String> {
    let mut endpoints: Vec<String> = Vec::new();
    for entry in value.as_array().into_iter().flatten() {
        if endpoints.len() >= CLOUD_ENDPOINTS_MAX {
            break;
        }
        let text = match entry {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => continue,
        };
        let host = normalize_cloud_host(&text);
        if !host.is_empty() && !endpoints.contains(&host) {
            endpoints.push(host);
        }
    }
    endpoints
}

/// A cloud resource's properties flattened to their values (`flattenCloudProperties`): a list's
/// items joined with ", ", an object's items by their path.
pub(super) fn flatten_cloud_properties(properties: &Value) -> Vec<String> {
    fn visit(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Null => {}
            Value::String(text) if text.is_empty() => {}
            Value::Object(map) => {
                for child in map.values() {
                    visit(child, into);
                }
            }
            Value::Array(items) => into.push(
                items
                    .iter()
                    .map(|item| match item {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Value::String(text) => into.push(text.clone()),
            other => into.push(other.to_string()),
        }
    }
    let mut values = Vec::new();
    if properties.is_object() {
        visit(properties, &mut values);
    }
    values
}

/// A cloud resource type's label (`getCloudResourceTypeLabel`): the catalog's, else the type as
/// its cloud spells it.
pub(crate) fn resource_type_label(provider: &str, resource_type: &str) -> String {
    ou_domain_core::cloud_tags::catalog::type_label(provider, resource_type)
}
