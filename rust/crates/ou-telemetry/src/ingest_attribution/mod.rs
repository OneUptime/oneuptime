//! Whose a batch of telemetry was, once it is decoded and each of its
//! resources is filed under a service, a host, a cluster or another resource
//! (Node's `TelemetryIngestAttribution`).
//!
//! The ingest gate counts a batch against its project's and its ingestion
//! key's budgets as it arrives, undecoded ([`crate::budget_gate`]), so it
//! cannot tell whose telemetry the batch carries. Once that is known:
//!
//! - the budgets of the teams that own its resources, and of the labels on
//!   them, are checked and charged. A resource whose team's or label's budget
//!   is used up is dropped, so one team's runaway service cannot use up the
//!   budget of every other team;
//! - each resource's share is added to the five-minute counters behind the
//!   `oneuptime.telemetry.usage.bytes` metric, when the project publishes it.
//!
//! What a resource counts is the size of the rows it stored
//! ([`crate::billable`]), as the project's budget is settled and the usage
//! rows are metered, so they agree. What is dropped stores nothing: it counts
//! its share of the size the batch arrived at, by its records.
//!
//! A budget is checked against the counts this server last read or charged,
//! at most a few seconds old, so batches on several servers at the moment a
//! budget is used up can take it a little past its line.

pub mod counter;
pub mod settings;

use crate::auth::BudgetSignal;
use crate::budget_gate::BudgetDay;
use crate::service_resolution::{NonServiceResourceKind, ResolvedPrimaryEntity};
use chrono::{DateTime, Utc};
use counter::{usage_field, ScopeCharge, Settlement};
use settings::{OwnerScope, ProjectTeamLabelBudgets};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// A day's counters outlive the day by this long, as the gate keeps them
/// (`DAY_COUNTERS_KEPT_AFTER_RESET_SECONDS`).
const DAY_COUNTERS_KEPT_AFTER_RESET_SECONDS: i64 = 24 * 60 * 60;

/// A team's or a label's budget of the batch's signal, held to the project's
/// own, and what it had used when the batch arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchBudget {
    /// Its place among the project's budgets.
    pub project_index: usize,
    /// Whose it is.
    pub scope: OwnerScope,
    /// The team's or the label's id.
    pub scope_id: Uuid,
    /// Its daily budget.
    pub daily_budget_bytes: u64,
    /// Its warning line.
    pub warning_bytes: u64,
    /// What it has used today.
    pub used_bytes: u64,
}

/// A resource as its usage is kept: its id, its type and its name. A service
/// renamed within a batch is two.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ResourceKey {
    id: String,
    kind: String,
    name: String,
}

/// What a resource of the batch sent, and stored.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AttributedResource {
    records: u64,
    stored_bytes: u64,
    // The batch's budgets it counts in, as indexes into `budgets`.
    budgets: Vec<usize>,
    is_admitted: bool,
}

/// A resource whose records may be stored: what its rows are counted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmittedResource(usize);

/// A batch's attribution: its resources, offered one by one, and what each
/// stored.
#[derive(Debug, Clone)]
pub struct BatchAttribution {
    project_id: String,
    signal: BudgetSignal,
    bytes: u64,
    day: BudgetDay,
    publishes_usage_metrics: bool,
    budgets: Vec<BatchBudget>,
    team_label: Arc<ProjectTeamLabelBudgets>,
    // The resources in the order they were first offered, and where each is.
    resources: Vec<AttributedResource>,
    places: HashMap<ResourceKey, usize>,
}

impl BatchAttribution {
    /// The attribution of a batch of `project_id`'s `signal` that arrived at
    /// `bytes`, in budget day `day`, checked against `budgets` - the ones of
    /// its signal among `team_label`'s.
    pub fn new(
        project_id: &str,
        signal: BudgetSignal,
        bytes: u64,
        day: BudgetDay,
        publishes_usage_metrics: bool,
        budgets: Vec<BatchBudget>,
        team_label: Arc<ProjectTeamLabelBudgets>,
    ) -> Self {
        Self {
            project_id: project_id.to_string(),
            signal,
            bytes,
            day,
            publishes_usage_metrics,
            budgets,
            team_label,
            resources: Vec::new(),
            places: HashMap::new(),
        }
    }

    /// Offers the `records` a resource sent: what to count its rows on, or
    /// none when they may not be stored, as a budget of its team or label is
    /// used up. A resource offered again adds to its first offer and is
    /// answered the same (`admitResource`).
    pub fn admit_resource(
        &mut self,
        id: &str,
        kind: &str,
        name: &str,
        records: u64,
    ) -> Option<AdmittedResource> {
        let key = ResourceKey {
            id: id.to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
        };
        let place = match self.places.get(&key) {
            Some(place) => *place,
            None => {
                let budgets = self.budgets_of(id);
                let is_used_up = budgets.iter().any(|index| {
                    self.budgets
                        .get(*index)
                        .is_some_and(|budget| budget.used_bytes >= budget.daily_budget_bytes)
                });
                self.resources.push(AttributedResource {
                    records: 0,
                    stored_bytes: 0,
                    budgets,
                    is_admitted: !is_used_up,
                });
                let place = self.resources.len() - 1;
                self.places.insert(key, place);
                place
            }
        };
        let resource = self.resources.get_mut(place)?;
        resource.records = resource.records.saturating_add(records);
        resource.is_admitted.then_some(AdmittedResource(place))
    }

    /// The batch's budgets a resource counts in: its team's and its labels'.
    fn budgets_of(&self, id: &str) -> Vec<usize> {
        if self.budgets.is_empty() {
            return Vec::new();
        }
        let Some(counted_in) = Uuid::parse_str(id.trim())
            .ok()
            .and_then(|id| self.team_label.by_resource.get(&id))
        else {
            return Vec::new();
        };
        self.budgets
            .iter()
            .enumerate()
            .filter(|(_, budget)| counted_in.contains(&budget.project_index))
            .map(|(index, _)| index)
            .collect()
    }

    /// Adds the bytes of a row a resource stored (`recordStoredBytes`).
    pub fn record_stored_bytes(&mut self, resource: AdmittedResource, bytes: u64) {
        if let Some(resource) = self.resources.get_mut(resource.0) {
            resource.stored_bytes = resource.stored_bytes.saturating_add(bytes);
        }
    }

    /// How many resources a used-up budget dropped
    /// (`getDroppedResourceCount`).
    pub fn dropped_resources(&self) -> usize {
        self.resources
            .iter()
            .filter(|resource| !resource.is_admitted)
            .count()
    }

    /// What the batch counts, once its rows are stored (`settle`): a resource
    /// what it stored, and a dropped one, which stored nothing, its share of
    /// the batch as it arrived.
    pub fn counts(&self) -> BatchCounts {
        let records: Vec<u64> = self.resources.iter().map(|r| r.records).collect();
        let counted: Vec<u64> = self
            .resources
            .iter()
            .zip(share_bytes(self.bytes, &records))
            .map(|(resource, arrived)| {
                if resource.is_admitted {
                    resource.stored_bytes
                } else {
                    arrived
                }
            })
            .collect();

        let mut scopes = Vec::new();
        for (index, budget) in self.budgets.iter().enumerate() {
            let mut charge = ScopeCharge {
                scope: budget.scope.slug(),
                scope_id: budget.scope_id.to_string(),
                admitted_bytes: 0,
                dropped_bytes: 0,
                dropped_any: false,
                daily_budget_bytes: budget.daily_budget_bytes,
                warning_bytes: budget.warning_bytes,
            };
            for (resource, bytes) in self.resources.iter().zip(&counted) {
                if !resource.budgets.contains(&index) {
                    continue;
                }
                if resource.is_admitted {
                    charge.admitted_bytes = charge.admitted_bytes.saturating_add(*bytes);
                } else {
                    charge.dropped_bytes = charge.dropped_bytes.saturating_add(*bytes);
                    charge.dropped_any = true;
                }
            }
            if charge.admitted_bytes > 0 || charge.dropped_any {
                scopes.push(charge);
            }
        }

        let mut usage = Vec::new();
        if self.publishes_usage_metrics {
            for (key, place) in &self.places {
                let stored = self
                    .resources
                    .get(*place)
                    .map_or(0, |resource| resource.stored_bytes);
                if stored > 0 {
                    usage.push((
                        usage_field(self.signal.slug(), &key.kind, &key.id, &key.name),
                        stored,
                    ));
                }
            }
            usage.sort();
        }
        BatchCounts { scopes, usage }
    }

    /// The settlement of `counts` at `now`.
    pub fn settlement<'a>(&'a self, counts: &'a BatchCounts, now: DateTime<Utc>) -> Settlement<'a> {
        Settlement {
            project_id: &self.project_id,
            signal: self.signal,
            day_id: &self.day.id,
            day_ttl_seconds: (self.day.resets_at - now).num_seconds().max(0)
                + DAY_COUNTERS_KEPT_AFTER_RESET_SECONDS,
            now,
            scopes: &counts.scopes,
            usage: &counts.usage,
        }
    }

    /// Whose batch it is, its signal and its budget day.
    pub(crate) fn subject(&self) -> (&str, BudgetSignal, &BudgetDay) {
        (&self.project_id, self.signal, &self.day)
    }
}

/// What a batch counts: the budgets it counts in, and its resources' usage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchCounts {
    /// Each team or label budget it counts in.
    pub scopes: Vec<ScopeCharge>,
    /// Each resource's usage: its counter's field, and its bytes.
    pub usage: Vec<(String, u64)>,
}

/// Shares of `total` by weight that add up to it exactly, the remainder
/// going to the largest fractions first (`shareTelemetryIngestBytes`).
pub fn share_bytes(total: u64, weights: &[u64]) -> Vec<u64> {
    let sum: u128 = weights.iter().map(|weight| u128::from(*weight)).sum();
    if total == 0 || sum == 0 {
        return vec![0; weights.len()];
    }
    let mut shares = Vec::with_capacity(weights.len());
    let mut remainders = Vec::with_capacity(weights.len());
    let mut left = total;
    for (index, weight) in weights.iter().enumerate() {
        let exact = u128::from(total) * u128::from(*weight);
        let share = u64::try_from(exact / sum).unwrap_or(u64::MAX);
        shares.push(share);
        left = left.saturating_sub(share);
        if *weight > 0 {
            remainders.push((exact % sum, index));
        }
    }
    remainders.sort_by(|(a, at_a), (b, at_b)| b.cmp(a).then(at_a.cmp(at_b)));
    for (_, index) in remainders {
        if left == 0 {
            break;
        }
        if let Some(share) = shares.get_mut(index) {
            *share += 1;
            left -= 1;
        }
    }
    shares
}

/// What a resource is called in its usage: a service by its name, any other
/// kind by its own name behind the kind's word, and telemetry filed under the
/// project itself `Unknown Service` (the `serviceName`s of Node's
/// `resolveTelemetryResource`).
pub fn usage_resource_name(resolved: &ResolvedPrimaryEntity) -> String {
    let (prefix, unnamed) = match resolved.entity.entity_type {
        crate::service_resolution::SERVICE_ENTITY_TYPE => {
            return resolved.entity_name.clone().unwrap_or_default();
        }
        kind if kind == NonServiceResourceKind::Host.entity_type() => ("host", "Host"),
        kind if kind == NonServiceResourceKind::DockerHost.entity_type() => {
            ("docker-host", "Docker Host")
        }
        kind if kind == NonServiceResourceKind::PodmanHost.entity_type() => {
            ("podman-host", "Podman Host")
        }
        kind if kind == NonServiceResourceKind::KubernetesCluster.entity_type() => {
            ("k8s", "Kubernetes Cluster")
        }
        kind if kind == NonServiceResourceKind::ProxmoxCluster.entity_type() => {
            ("proxmox", "Proxmox Cluster")
        }
        kind if kind == NonServiceResourceKind::OpenStackCloud.entity_type() => {
            ("openstack", "OpenStack Cloud")
        }
        kind if kind == NonServiceResourceKind::CephCluster.entity_type() => {
            ("ceph", "Ceph Cluster")
        }
        kind if kind == NonServiceResourceKind::StorageArray.entity_type() => {
            ("storage-array", "Storage Array")
        }
        kind if kind == NonServiceResourceKind::DockerSwarmCluster.entity_type() => {
            ("docker-swarm", "Docker Swarm Cluster")
        }
        kind if kind == NonServiceResourceKind::VMwareVCenter.entity_type() => {
            ("vmware", "vCenter")
        }
        kind if kind == NonServiceResourceKind::XcpNgPool.entity_type() => {
            ("xcp-ng", "XCP-ng Pool")
        }
        kind if kind == NonServiceResourceKind::ServerlessFunction.entity_type() => {
            ("serverless", "Serverless Function")
        }
        kind if kind == NonServiceResourceKind::CloudResource.entity_type() => {
            ("cloud", "Cloud Resource")
        }
        kind if kind == NonServiceResourceKind::RumApplication.entity_type() => {
            ("rum", "RUM Application")
        }
        kind if kind == NonServiceResourceKind::IoTFleet.entity_type() => ("iot", "IoT Fleet"),
        kind if kind == NonServiceResourceKind::DatabaseServer.entity_type() => {
            ("database", "Database")
        }
        _ => return "Unknown Service".to_string(),
    };
    resolved
        .entity_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| unnamed.to_string(), |name| format!("{prefix}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_resolution::PrimaryEntity;
    use settings::TeamLabelBudget;

    const CHECKOUT: &str = "c0c0c0c0-0000-4000-8000-000000000001";
    const PAYMENTS: &str = "c0c0c0c0-0000-4000-8000-000000000002";
    const SEARCH: &str = "c0c0c0c0-0000-4000-8000-000000000003";
    const TEAM: Uuid = Uuid::from_u128(0x7ea3);
    const LABEL: Uuid = Uuid::from_u128(0x1abe1);

    fn day() -> BudgetDay {
        crate::budget_gate::compute_budget_day(Utc::now(), None, None)
    }

    fn budget(project_index: usize, scope: OwnerScope, used_bytes: u64) -> BatchBudget {
        BatchBudget {
            project_index,
            scope,
            scope_id: match scope {
                OwnerScope::Team => TEAM,
                OwnerScope::Label => LABEL,
            },
            daily_budget_bytes: 1_000,
            warning_bytes: 800,
            used_bytes,
        }
    }

    /// A batch of 1,000 bytes: the team owns checkout, the label is on
    /// checkout and payments.
    fn batch(budgets: Vec<BatchBudget>, publishes_usage_metrics: bool) -> BatchAttribution {
        let stored = |scope, scope_id| TeamLabelBudget {
            scope,
            scope_id,
            daily_gb: HashMap::from([(BudgetSignal::Logs, 1.0)]),
        };
        let resource = |id: &str| Uuid::parse_str(id).unwrap_or_default();
        BatchAttribution::new(
            "p1",
            BudgetSignal::Logs,
            1_000,
            day(),
            publishes_usage_metrics,
            budgets,
            Arc::new(ProjectTeamLabelBudgets {
                budgets: vec![
                    stored(OwnerScope::Team, TEAM),
                    stored(OwnerScope::Label, LABEL),
                ],
                by_resource: HashMap::from([
                    (resource(CHECKOUT), vec![0, 1]),
                    (resource(PAYMENTS), vec![1]),
                ]),
            }),
        )
    }

    fn charge(scope: OwnerScope, admitted: u64, dropped: Option<u64>) -> ScopeCharge {
        let counted = budget(0, scope, 0);
        ScopeCharge {
            scope: scope.slug(),
            scope_id: counted.scope_id.to_string(),
            admitted_bytes: admitted,
            dropped_bytes: dropped.unwrap_or(0),
            dropped_any: dropped.is_some(),
            daily_budget_bytes: counted.daily_budget_bytes,
            warning_bytes: counted.warning_bytes,
        }
    }

    #[test]
    fn shares_add_up_to_the_whole_exactly() {
        assert_eq!(share_bytes(1_000, &[1, 1, 2]), [250, 250, 500]);
        assert_eq!(share_bytes(10, &[0, 3, 1]), [0, 8, 2]);
        assert_eq!(share_bytes(0, &[1, 2]), [0, 0]);
        assert_eq!(share_bytes(100, &[0, 0]), [0, 0]);
        assert_eq!(share_bytes(100, &[]), Vec::<u64>::new());
        for total in [1, 7, 99, 1_000_003] {
            for weights in [vec![1, 1, 1], vec![3, 5, 7, 11], vec![1, 1_000_000]] {
                let shares = share_bytes(total, &weights);
                assert_eq!(shares.iter().sum::<u64>(), total, "{total} {weights:?}");
            }
        }
    }

    /// Offers a resource a budget has room for.
    fn admitted(
        batch: &mut BatchAttribution,
        id: &str,
        kind: &str,
        name: &str,
        records: u64,
    ) -> Result<AdmittedResource, String> {
        batch
            .admit_resource(id, kind, name, records)
            .ok_or_else(|| format!("{name} was dropped"))
    }

    #[test]
    fn a_budget_with_room_admits_its_resources_and_counts_what_they_stored() -> Result<(), String> {
        let mut batch = batch(
            vec![
                budget(0, OwnerScope::Team, 999),
                budget(1, OwnerScope::Label, 0),
            ],
            false,
        );
        let checkout = admitted(&mut batch, CHECKOUT, "OpenTelemetry", "checkout", 3)?;
        let payments = admitted(&mut batch, PAYMENTS, "OpenTelemetry", "payments", 1)?;
        let search = admitted(&mut batch, SEARCH, "OpenTelemetry", "search", 1)?;
        batch.record_stored_bytes(checkout, 4_000);
        batch.record_stored_bytes(checkout, 500);
        batch.record_stored_bytes(payments, 70);
        batch.record_stored_bytes(search, 9_000);

        // Search is in no budget, so it counts in none, and usage is not published.
        assert_eq!(
            batch.counts(),
            BatchCounts {
                scopes: vec![
                    charge(OwnerScope::Team, 4_500, None),
                    charge(OwnerScope::Label, 4_570, None),
                ],
                usage: Vec::new(),
            }
        );
        assert_eq!(batch.dropped_resources(), 0);
        Ok(())
    }

    #[test]
    fn a_used_up_budget_drops_its_resources_and_counts_them_as_they_arrived() -> Result<(), String>
    {
        // The label has room; the team has used all of its budget.
        let mut batch = batch(
            vec![
                budget(0, OwnerScope::Team, 1_000),
                budget(1, OwnerScope::Label, 0),
            ],
            true,
        );
        assert_eq!(
            batch.admit_resource(CHECKOUT, "OpenTelemetry", "checkout", 3),
            None
        );
        let payments = admitted(&mut batch, PAYMENTS, "OpenTelemetry", "payments", 1)?;
        batch.record_stored_bytes(payments, 400);

        let counts = batch.counts();
        assert_eq!(batch.dropped_resources(), 1);
        // Checkout sent three of the batch's four records: 750 of its 1,000 bytes.
        assert_eq!(
            counts.scopes,
            [
                charge(OwnerScope::Team, 0, Some(750)),
                charge(OwnerScope::Label, 400, Some(750)),
            ]
        );
        // The usage is what was stored.
        assert_eq!(
            counts.usage,
            [(
                usage_field("logs", "OpenTelemetry", PAYMENTS, "payments"),
                400
            )]
        );
        Ok(())
    }

    #[test]
    fn a_resource_offered_again_is_the_same_resource() -> Result<(), String> {
        let mut batch = batch(Vec::new(), true);
        let first = admitted(&mut batch, CHECKOUT, "Host", "host/web-1", 1)?;
        assert_eq!(
            batch.admit_resource(CHECKOUT, "Host", "host/web-1", 1),
            Some(first)
        );
        // Renamed within the batch: a series a name.
        let renamed = admitted(&mut batch, CHECKOUT, "Host", "host/web-2", 2)?;
        assert_ne!(first, renamed);
        batch.record_stored_bytes(first, 501);
        batch.record_stored_bytes(renamed, 500);
        assert_eq!(
            batch.counts().usage,
            [
                (usage_field("logs", "Host", CHECKOUT, "host/web-1"), 501),
                (usage_field("logs", "Host", CHECKOUT, "host/web-2"), 500),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_resource_is_found_whatever_the_case_of_its_id_and_one_with_no_id_counts_in_none() {
        let mut batch = batch(vec![budget(0, OwnerScope::Team, 1_000)], false);
        let mut is_admitted = |id: &str| batch.admit_resource(id, "Host", "host/a", 1).is_some();
        assert!(!is_admitted(&CHECKOUT.to_uppercase()));
        assert!(is_admitted(""));
        assert!(is_admitted("not an id"));
    }

    #[test]
    fn a_batch_that_stored_nothing_counts_nothing() {
        let mut batch = batch(vec![budget(0, OwnerScope::Team, 0)], true);
        assert!(batch
            .admit_resource(CHECKOUT, "OpenTelemetry", "checkout", 3)
            .is_some());
        assert_eq!(batch.counts(), BatchCounts::default());
    }

    #[test]
    fn resources_are_called_what_node_called_them() {
        let named = |entity_type: &'static str, name: Option<&str>| {
            usage_resource_name(&ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: CHECKOUT.to_string(),
                    entity_type,
                },
                entity_name: name.map(str::to_string),
                retain_telemetry_data_for_days: None,
                telemetry_retention_config: None,
                infra_ids: std::collections::BTreeMap::new(),
                database: None,
                service_name_from_fallback: false,
            })
        };
        assert_eq!(named("OpenTelemetry", Some("checkout")), "checkout");
        assert_eq!(named("Host", Some("web-1")), "host/web-1");
        assert_eq!(named("Host", None), "Host");
        assert_eq!(named("KubernetesCluster", Some("prod")), "k8s/prod");
        assert_eq!(named("RealUserMonitor", Some("shop")), "rum/shop");
        // Node files an IoT fleet's telemetry as `ServiceType.IoTDevice`.
        assert_eq!(named("IoTDevice", Some("meters")), "iot/meters");
        assert_eq!(named("DatabaseServer", Some("pg-1")), "database/pg-1");
        assert_eq!(named("VMwareVCenter", Some(" ")), "vCenter");
        assert_eq!(named("Unknown", None), "Unknown Service");
    }
}
