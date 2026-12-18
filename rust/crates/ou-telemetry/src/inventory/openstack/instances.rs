//! What an OpenStack cloud's instances use (`OpenStackInstanceMetricsIngest` and
//! `OpenStackInstanceMetricsScan`): the series of the libvirt exporter on each hypervisor
//! and of Ceilometer, worked out into the same few series for every instance
//! (`openstack.instance.*`) and every hypervisor (`openstack.hypervisor.instances.*`).
//!
//! Both sources send counters, and a counter says nothing on its own: what each one held
//! last is kept in Valkey for an hour, by exporter. Ceilometer is polled more often than it
//! measures, so a value that has not changed says nothing until it has not for as long as
//! Ceilometer takes to measure again.

use super::control_plane::EXPORTER_HOST_LABEL;
use super::large_clouds::{self, CloudChoice};
use super::{kind, regional, REGION_ATTRIBUTE};
use crate::inventory::container_host::{parse_id, InventoryWriteError};
use crate::inventory::heartbeat;
use crate::inventory::snapshot::text_label;
use crate::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpMetric,
    OtlpMetricData, ResourceMetrics, ScopeMetrics,
};
use crate::ttl_cache::TtlCache;
use ou_cache::{CacheBackend, CacheError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// `OPENSTACK_INSTANCE_METRICS_SCOPE_NAME`: the scope the series made here come under.
pub const INSTANCE_METRICS_SCOPE_NAME: &str = "oneuptime.openstack.instance-metrics";

/// `OPENSTACK_LIBVIRT_LONGEST_GAP_MS`: past this, two readings of a counter are not a rate.
const LIBVIRT_LONGEST_GAP_MS: i64 = 15 * 60 * 1000;
/// `OPENSTACK_CEILOMETER_QUIET_MS`: how long a value that has not changed is taken for one
/// that was not measured again.
const CEILOMETER_QUIET_MS: i64 = 11 * 60 * 1000;
/// `OPENSTACK_CEILOMETER_LONGEST_GAP_MS`.
const CEILOMETER_LONGEST_GAP_MS: i64 = 31 * 60 * 1000;
/// `HYPERVISOR_TOTAL_FRESH_MS`: an instance read longer ago is not in its hypervisor's total.
const HYPERVISOR_TOTAL_FRESH_MS: i64 = 3 * 60 * 1000;

const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;
const NANOSECONDS_PER_SECOND: f64 = 1e9;

/// `STATE_NAMESPACE` and how long a counter's last reading is kept.
const STATE_NAMESPACE: &str = "openstack-instance-metrics";
const STATE_TTL: Duration = Duration::from_secs(2 * 31 * 60);

const PLACEMENT_TTL: Duration = Duration::from_secs(5 * 60);
const UNKNOWN_PLACEMENT_TTL: Duration = Duration::from_secs(60);
const MAX_PLACEMENTS: usize = 200_000;

/// `OPENSTACK_INSTANCE_METRICS_AUTOMATIC_LIMIT`: the instances a cloud may hold for every
/// one's series to be kept without anybody having chosen so.
const AUTOMATIC_LIMIT: i64 = 500;
/// `MAX_OPENSTACK_INSTANCE_METRICS_SELECTIONS`.
const MAX_SELECTIONS: usize = 200;

/// Where an instance is, remembered by `<cloud>:<instance>`; `None` for one no row knows.
static PLACEMENTS: LazyLock<Mutex<TtlCache<Option<Placement>>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MAX_PLACEMENTS)));

/// `OpenStackInstanceMetricsMode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Automatic,
    All,
    Selected,
    Off,
}

/// `OpenStackInstanceMetricsOptions`: which instances' series a cloud keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstanceMetricsOptions {
    mode: Mode,
    /// The projects whose instances' series are kept.
    pub project_ids: Vec<String>,
    aggregates: Vec<String>,
}

impl InstanceMetricsOptions {
    /// `normalizeOpenStackInstanceMetricsOptions`: what the cloud's row holds; the default
    /// for one that holds nothing, or nothing that can be read.
    pub fn of(value: Option<&Value>) -> Self {
        Self::read(value).unwrap_or_default()
    }

    fn read(value: Option<&Value>) -> Option<Self> {
        let raw = value?.as_object()?;
        let mode = match raw.get("mode") {
            None | Some(Value::Null) => Mode::Automatic,
            Some(mode) => match mode.as_str()? {
                "" | "automatic" => Mode::Automatic,
                "all" => Mode::All,
                "selected" => Mode::Selected,
                "off" => Mode::Off,
                _ => return None,
            },
        };
        let project_ids = clean_names(raw.get("projectIds"))?;
        let aggregates = clean_names(raw.get("aggregates"))?;
        (project_ids.len() + aggregates.len() <= MAX_SELECTIONS).then_some(Self {
            mode,
            project_ids,
            aggregates,
        })
    }

    /// Whether every instance's series are kept, however many there are.
    pub fn keeps_all(&self) -> bool {
        self.mode == Mode::All
    }

    /// `isOpenStackInstanceMetricsKept`.
    fn keeps(&self, instance_count: i64, project_id: Option<&str>, aggregates: &[String]) -> bool {
        match self.mode {
            Mode::Off => false,
            Mode::Automatic => instance_count <= AUTOMATIC_LIMIT,
            Mode::All => true,
            Mode::Selected => {
                project_id.is_some_and(|id| self.project_ids.iter().any(|kept| kept == id))
                    || aggregates
                        .iter()
                        .any(|aggregate| self.aggregates.contains(aggregate))
            }
        }
    }
}

/// `cleanNames`: the names of a list, each once; none when it is not a list of names.
fn clean_names(value: Option<&Value>) -> Option<Vec<String>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Some(Vec::new());
    };
    let mut names: Vec<String> = Vec::new();
    for item in value.as_array()? {
        let name = crate::pipelines::trim_js(item.as_str()?);
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    Some(names)
}

/// `OpenStackInstanceMetricSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Source {
    Libvirt,
    Ceilometer,
}

impl Source {
    /// `sourceOfMetric`.
    fn of(metric: &str) -> Option<Self> {
        if metric.starts_with("libvirt_") {
            return Some(Self::Libvirt);
        }
        metric
            .starts_with("ceilometer_")
            .then_some(Self::Ceilometer)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Libvirt => "libvirt",
            Self::Ceilometer => "ceilometer",
        }
    }

    /// Whether it is polled more often than it measures.
    fn is_polled(self) -> bool {
        self == Self::Ceilometer
    }

    fn longest_gap_ms(self) -> i64 {
        match self {
            Self::Libvirt => LIBVIRT_LONGEST_GAP_MS,
            Self::Ceilometer => CEILOMETER_LONGEST_GAP_MS,
        }
    }
}

/// What a series says of an instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Identity,
    Vcpus,
    CpuTime,
    CpuDelay,
    MemoryAvailable,
    MemoryUsable,
    MemoryUnused,
    MemoryUsage,
    MemoryResident,
    DiskReadBytes,
    DiskWriteBytes,
    DiskReadRequests,
    DiskWriteRequests,
    DiskReadTime,
    DiskWriteTime,
    NetworkReceiveBytes,
    NetworkTransmitBytes,
}

impl What {
    /// What its readings are kept under, as Node kept them.
    fn key(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Vcpus => "vcpus",
            Self::CpuTime => "cpu",
            Self::CpuDelay => "delay",
            Self::MemoryAvailable => "memoryAvailable",
            Self::MemoryUsable => "memoryUsable",
            Self::MemoryUnused => "memoryUnused",
            Self::MemoryUsage => "memoryUsage",
            Self::MemoryResident => "memoryResident",
            Self::DiskReadBytes => "rb",
            Self::DiskWriteBytes => "wb",
            Self::DiskReadRequests => "rr",
            Self::DiskWriteRequests => "wr",
            Self::DiskReadTime => "rt",
            Self::DiskWriteTime => "wt",
            Self::NetworkReceiveBytes => "rx",
            Self::NetworkTransmitBytes => "tx",
        }
    }

    /// `keyOfSample`.
    fn key_of(self, device: Option<&str>) -> String {
        match device {
            Some(device) => format!("{}:{device}", self.key()),
            None => self.key().to_string(),
        }
    }

    /// `DISK_RATE_SERIES`: the series a counter's rate is.
    fn rate_series(self) -> Option<Output> {
        Some(match self {
            Self::DiskReadBytes => Output::DiskReadRate,
            Self::DiskWriteBytes => Output::DiskWriteRate,
            Self::DiskReadRequests => Output::DiskReadOperations,
            Self::DiskWriteRequests => Output::DiskWriteOperations,
            Self::NetworkReceiveBytes => Output::NetworkReceiveRate,
            Self::NetworkTransmitBytes => Output::NetworkTransmitRate,
            _ => return None,
        })
    }

    /// `LATENCY_PAIRS`: the time spent and the requests served that make a latency.
    fn latency_pair(self) -> Option<(Self, Self, Output)> {
        Some(match self {
            Self::DiskReadTime | Self::DiskReadRequests => (
                Self::DiskReadTime,
                Self::DiskReadRequests,
                Output::DiskReadLatency,
            ),
            Self::DiskWriteTime | Self::DiskWriteRequests => (
                Self::DiskWriteTime,
                Self::DiskWriteRequests,
                Output::DiskWriteLatency,
            ),
            _ => return None,
        })
    }
}

/// Where a series says which of an instance's devices it is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Device {
    None,
    Label(&'static str),
    /// What follows the instance's id in the `resource` label.
    AfterInstanceId,
}

/// `OPENSTACK_LIBVIRT_SERIES` and `OPENSTACK_CEILOMETER_SERIES`: what a series says, what
/// makes its unit the stored one, and of which device.
fn series_named(metric: &str) -> Option<(What, f64, Device)> {
    const DISK: Device = Device::Label("target_device");
    const AFTER: Device = Device::AfterInstanceId;
    const FROM_NANOSECONDS: f64 = 1.0 / NANOSECONDS_PER_SECOND;
    Some(match metric {
        "libvirt_domain_openstack_info" => (What::Identity, 1.0, Device::None),
        "libvirt_domain_info_virtual_cpus" => (What::Vcpus, 1.0, Device::None),
        "libvirt_domain_info_cpu_time_seconds_total" => (What::CpuTime, 1.0, Device::None),
        "libvirt_domain_vcpu_delay_seconds_total" => (What::CpuDelay, 1.0, Device::Label("vcpu")),
        "libvirt_domain_memory_stats_available_bytes" => (What::MemoryAvailable, 1.0, Device::None),
        "libvirt_domain_memory_stats_usable_bytes" => (What::MemoryUsable, 1.0, Device::None),
        "libvirt_domain_memory_stats_unused_bytes" => (What::MemoryUnused, 1.0, Device::None),
        "libvirt_domain_memory_stats_rss_bytes" => (What::MemoryResident, 1.0, Device::None),
        "libvirt_domain_block_stats_read_bytes_total" => (What::DiskReadBytes, 1.0, DISK),
        "libvirt_domain_block_stats_write_bytes_total" => (What::DiskWriteBytes, 1.0, DISK),
        "libvirt_domain_block_stats_read_requests_total" => (What::DiskReadRequests, 1.0, DISK),
        "libvirt_domain_block_stats_write_requests_total" => (What::DiskWriteRequests, 1.0, DISK),
        "libvirt_domain_block_stats_read_time_seconds_total" => (What::DiskReadTime, 1.0, DISK),
        "libvirt_domain_block_stats_write_time_seconds_total" => (What::DiskWriteTime, 1.0, DISK),
        "libvirt_domain_interface_stats_receive_bytes_total" => {
            (What::NetworkReceiveBytes, 1.0, DISK)
        }
        "libvirt_domain_interface_stats_transmit_bytes_total" => {
            (What::NetworkTransmitBytes, 1.0, DISK)
        }
        "ceilometer_vcpus" => (What::Vcpus, 1.0, Device::None),
        "ceilometer_cpu" => (What::CpuTime, FROM_NANOSECONDS, Device::None),
        "ceilometer_cpu_delay" => (What::CpuDelay, FROM_NANOSECONDS, Device::None),
        "ceilometer_memory_usage" => (What::MemoryUsage, BYTES_PER_MIB, Device::None),
        "ceilometer_memory_resident" => (What::MemoryResident, BYTES_PER_MIB, Device::None),
        "ceilometer_disk_device_read_bytes" => (What::DiskReadBytes, 1.0, AFTER),
        "ceilometer_disk_device_write_bytes" => (What::DiskWriteBytes, 1.0, AFTER),
        "ceilometer_disk_device_read_requests" => (What::DiskReadRequests, 1.0, AFTER),
        "ceilometer_disk_device_write_requests" => (What::DiskWriteRequests, 1.0, AFTER),
        "ceilometer_disk_device_read_latency" => (What::DiskReadTime, FROM_NANOSECONDS, AFTER),
        "ceilometer_disk_device_write_latency" => (What::DiskWriteTime, FROM_NANOSECONDS, AFTER),
        "ceilometer_network_incoming_bytes" => (What::NetworkReceiveBytes, 1.0, AFTER),
        "ceilometer_network_outgoing_bytes" => (What::NetworkTransmitBytes, 1.0, AFTER),
        _ => return None,
    })
}

/// `seriesOf`: a counter may have lost the `_total` of its name on its way.
fn series_of(metric: &str) -> Option<(What, f64, Device)> {
    Source::of(metric)?;
    series_named(metric).or_else(|| series_named(&format!("{metric}_total")))
}

/// The series made here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Output {
    CpuUsage,
    CpuUtilization,
    CpuContention,
    MemoryUsage,
    MemoryResident,
    DiskReadRate,
    DiskWriteRate,
    DiskReadOperations,
    DiskWriteOperations,
    DiskReadLatency,
    DiskWriteLatency,
    NetworkReceiveRate,
    NetworkTransmitRate,
    HostCpuUsage,
    HostCpuUtilization,
    HostMemoryResident,
    HostMemoryUtilization,
    HostReporting,
}

impl Output {
    /// Its name and its unit (`OPENSTACK_INSTANCE_METRIC_UNITS`).
    fn name_and_unit(self) -> (&'static str, &'static str) {
        match self {
            Self::CpuUsage => ("openstack.instance.cpu.usage", "{cpu}"),
            Self::CpuUtilization => ("openstack.instance.cpu.utilization", "%"),
            Self::CpuContention => ("openstack.instance.cpu.contention", "%"),
            Self::MemoryUsage => ("openstack.instance.memory.usage", "By"),
            Self::MemoryResident => ("openstack.instance.memory.resident", "By"),
            Self::DiskReadRate => ("openstack.instance.disk.read.rate", "By/s"),
            Self::DiskWriteRate => ("openstack.instance.disk.write.rate", "By/s"),
            Self::DiskReadOperations => {
                ("openstack.instance.disk.read.operations", "{operation}/s")
            }
            Self::DiskWriteOperations => {
                ("openstack.instance.disk.write.operations", "{operation}/s")
            }
            Self::DiskReadLatency => ("openstack.instance.disk.read.latency", "ms"),
            Self::DiskWriteLatency => ("openstack.instance.disk.write.latency", "ms"),
            Self::NetworkReceiveRate => ("openstack.instance.network.receive.rate", "By/s"),
            Self::NetworkTransmitRate => ("openstack.instance.network.transmit.rate", "By/s"),
            Self::HostCpuUsage => ("openstack.hypervisor.instances.cpu.usage", "{cpu}"),
            Self::HostCpuUtilization => ("openstack.hypervisor.instances.cpu.utilization", "%"),
            Self::HostMemoryResident => ("openstack.hypervisor.instances.memory.resident", "By"),
            Self::HostMemoryUtilization => {
                ("openstack.hypervisor.instances.memory.utilization", "%")
            }
            Self::HostReporting => ("openstack.hypervisor.instances.reporting", "{instance}"),
        }
    }
}

/// Where an instance's id (a UUID) is in `value`.
fn instance_id_at(value: &str) -> Option<usize> {
    value.as_bytes().windows(36).position(|window| {
        window.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    })
}

/// `findOpenStackInstanceId`.
fn find_instance_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    let at = instance_id_at(value)?;
    value.get(at..at + 36).map(str::to_ascii_lowercase)
}

/// `findOpenStackDeviceAfterInstanceId`.
fn device_after_instance_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    let rest = value.get(instance_id_at(value)? + 36..)?;
    rest.strip_prefix('-')
        .filter(|device| !device.is_empty())
        .map(str::to_string)
}

/// One reading of one instance (`OpenStackInstanceMetricSample`).
#[derive(Debug, Clone, PartialEq)]
struct Sample {
    source: Source,
    exporter_host: String,
    /// libvirt's own name of the instance, which is all its counters carry.
    domain: Option<String>,
    instance_id: Option<String>,
    project_id: Option<String>,
    what: What,
    device: Option<String>,
    time_ms: i64,
    time_unix_nano: u64,
    value: f64,
}

impl Sample {
    /// `getOpenStackInstanceMetricsStateKey`.
    fn state_key(&self) -> StateKey {
        (self.source, self.exporter_host.clone())
    }
}

type StateKey = (Source, String);

/// `readOpenStackInstanceMetricSamples`.
fn read_samples(resource_metrics: &ResourceMetrics) -> Vec<Sample> {
    let mut samples = Vec::new();
    for metric in resource_metrics
        .scope_metrics
        .iter()
        .flat_map(|scope| &scope.metrics)
    {
        let Some((source, (what, scale, device))) =
            Source::of(&metric.name).zip(series_of(&metric.name))
        else {
            continue;
        };
        for point in metric.data.number_points() {
            let value = point
                .value
                .map(|value| value.as_f64())
                .filter(|value| value.is_finite());
            let time_ms = i64::try_from(point.time_unix_nano / 1_000_000)
                .ok()
                .filter(|_| point.time_unix_nano > 0);
            let (Some(value), Some(time_ms)) = (value, time_ms) else {
                continue;
            };
            let label = |key: &str| text_label(&point.attributes, key);
            let resource = label("resource");
            let (instance_id, domain, project_id) = match source {
                Source::Libvirt => (
                    find_instance_id(label("instance_id")),
                    label("domain"),
                    label("project_id"),
                ),
                Source::Ceilometer => (find_instance_id(resource), None, label("project")),
            };
            if instance_id.is_none() && domain.is_none() {
                continue;
            }
            samples.push(Sample {
                source,
                exporter_host: label(EXPORTER_HOST_LABEL).unwrap_or("").to_string(),
                domain: domain.map(str::to_string),
                instance_id,
                project_id: project_id.map(str::to_string),
                what,
                device: match device {
                    Device::None => None,
                    Device::Label(key) => label(key).map(str::to_string),
                    Device::AfterInstanceId => device_after_instance_id(resource),
                },
                time_ms,
                time_unix_nano: point.time_unix_nano,
                value: value * scale,
            });
        }
    }
    samples
}

/// What a counter held when it was last read (`CounterState`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Option<f64>>", into = "Vec<Option<f64>>")]
struct Counter {
    changed_at: i64,
    value: f64,
    seen_at: i64,
    rate: Option<f64>,
    /// It was seen and not measured yet: when it changed is not known.
    is_only_seen: bool,
}

impl From<Counter> for Vec<Option<f64>> {
    #[allow(clippy::cast_precision_loss)]
    fn from(counter: Counter) -> Self {
        let mut stored = vec![
            Some(counter.changed_at as f64),
            Some(counter.value),
            Some(counter.seen_at as f64),
            counter.rate,
        ];
        if counter.is_only_seen {
            stored.push(Some(1.0));
        }
        stored
    }
}

impl TryFrom<Vec<Option<f64>>> for Counter {
    type Error = &'static str;

    #[allow(clippy::cast_possible_truncation)]
    fn try_from(stored: Vec<Option<f64>>) -> Result<Self, Self::Error> {
        let at = |index: usize| stored.get(index).copied().flatten();
        match (at(0), at(1), at(2)) {
            (Some(changed_at), Some(value), Some(seen_at)) => Ok(Self {
                changed_at: changed_at as i64,
                value,
                seen_at: seen_at as i64,
                rate: at(3),
                is_only_seen: at(4) == Some(1.0),
            }),
            _ => Err("a counter holds when it changed, its value and when it was seen"),
        }
    }
}

impl Counter {
    fn read_at(at: i64, value: f64, rate: Option<f64>) -> Self {
        Self {
            changed_at: at,
            value,
            seen_at: at,
            rate,
            is_only_seen: false,
        }
    }
}

/// `advanceOpenStackCounter`: what the counter holds now, and its rate a second since it
/// was last read.
fn advance_counter(
    previous: Option<Counter>,
    source: Source,
    at: i64,
    value: f64,
    last_poll_at: Option<i64>,
) -> (Counter, Option<f64>) {
    let first_seen = Counter {
        is_only_seen: source.is_polled(),
        ..Counter::read_at(at, value, None)
    };
    let Some(previous) = previous else {
        return (first_seen, None);
    };
    if at <= previous.seen_at {
        return (previous, None);
    }
    if at - previous.seen_at > source.longest_gap_ms() {
        return (first_seen, None);
    }
    if source.is_polled() && value == previous.value {
        // It was measured again, as other counters were, and nothing was added.
        if let Some(poll_at) = last_poll_at.filter(|poll_at| *poll_at > previous.changed_at) {
            return (
                Counter {
                    changed_at: poll_at,
                    ..Counter::read_at(at, value, Some(0.0))
                },
                Some(0.0),
            );
        }
        if at - previous.changed_at >= CEILOMETER_QUIET_MS {
            return (Counter::read_at(at, value, Some(0.0)), Some(0.0));
        }
        return (
            Counter {
                seen_at: at,
                ..previous
            },
            None,
        );
    }
    if previous.is_only_seen {
        return (Counter::read_at(at, value, None), None);
    }
    // A counter that went back started again.
    let added = if value < previous.value {
        value
    } else {
        value - previous.value
    };
    #[allow(clippy::cast_precision_loss)]
    let rate = added / ((at - previous.changed_at) as f64 / 1000.0);
    (Counter::read_at(at, value, Some(rate)), Some(rate))
}

/// `advanceOpenStackLevel`: what the level holds now, and whether it was measured again.
fn advance_level(
    previous: Option<Counter>,
    source: Source,
    at: i64,
    value: f64,
    last_poll_at: Option<i64>,
) -> (Counter, bool) {
    let Some(previous) = previous else {
        return (Counter::read_at(at, value, None), true);
    };
    if at <= previous.seen_at {
        return (previous, false);
    }
    if source.is_polled() && value == previous.value {
        if let Some(poll_at) = last_poll_at.filter(|poll_at| *poll_at > previous.changed_at) {
            return (
                Counter {
                    changed_at: poll_at,
                    ..Counter::read_at(at, value, None)
                },
                true,
            );
        }
        if at - previous.changed_at < CEILOMETER_QUIET_MS {
            return (
                Counter {
                    changed_at: previous.changed_at,
                    ..Counter::read_at(at, value, None)
                },
                false,
            );
        }
    }
    (Counter::read_at(at, value, None), true)
}

/// What is kept of one instance (`OpenStackInstanceMetricsInstanceState`), under Node's
/// names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct InstanceState {
    /// Its project.
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    /// Its vCPUs.
    #[serde(rename = "v", default, skip_serializing_if = "Option::is_none")]
    vcpus: Option<f64>,
    /// What each of its counters and levels held last.
    #[serde(rename = "s", default)]
    series: BTreeMap<String, Counter>,
    /// When it was last read, the cores it uses and the memory it holds of its host.
    #[serde(rename = "u", default, skip_serializing_if = "Option::is_none")]
    usage: Option<(i64, Option<f64>, Option<f64>)>,
    /// The reading its memory was last worked out from.
    #[serde(rename = "m", default, skip_serializing_if = "Option::is_none")]
    memory_read_at: Option<i64>,
    /// When it was last measured, and the time before that.
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    polls: Option<(Option<i64>, i64)>,
}

impl InstanceState {
    /// `notePollSeen`: a value that changed says the instance was measured again.
    fn note_poll_seen(&mut self, sample: &Sample) {
        let previous = self
            .series
            .get(&sample.what.key_of(sample.device.as_deref()));
        let is_measured_again = previous.is_some_and(|previous| {
            previous.value != sample.value && sample.time_ms > previous.seen_at
        });
        if sample.what == What::Vcpus || !is_measured_again {
            return;
        }
        match self.polls {
            None => self.polls = Some((None, sample.time_ms)),
            Some((_, latest)) if sample.time_ms > latest => {
                self.polls = Some((Some(latest), sample.time_ms));
            }
            Some(_) => {}
        }
    }

    /// `lastPollBefore`.
    fn last_poll_before(&self, at: i64) -> Option<i64> {
        let (before, latest) = self.polls?;
        if latest < at {
            Some(latest)
        } else {
            before
        }
    }

    /// `advanceCounterOf`.
    fn advance_counter(&mut self, sample: &Sample) -> Option<f64> {
        let key = sample.what.key_of(sample.device.as_deref());
        let (next, rate) = advance_counter(
            self.series.get(&key).copied(),
            sample.source,
            sample.time_ms,
            sample.value,
            self.last_poll_before(sample.time_ms),
        );
        self.series.insert(key, next);
        rate
    }

    /// `advanceLevelOf`.
    fn advance_level(&mut self, sample: &Sample) -> bool {
        let key = sample.what.key_of(sample.device.as_deref());
        let (next, is_new) = advance_level(
            self.series.get(&key).copied(),
            sample.source,
            sample.time_ms,
            sample.value,
            self.last_poll_before(sample.time_ms),
        );
        self.series.insert(key, next);
        is_new
    }

    /// `noteUsage`.
    fn note_usage(&mut self, at: i64, cores: Option<f64>, resident: Option<f64>) {
        let (known_at, known_cores, known_resident) = self.usage.unwrap_or((at, None, None));
        self.usage = Some((
            known_at.max(at),
            cores.or(known_cores),
            resident.or(known_resident),
        ));
    }

    /// `getContention`: the time its vCPUs waited for a core, of the time they had.
    fn contention(&self, flavor_vcpus: Option<f64>, at: i64) -> Option<f64> {
        let vcpus = self.vcpus.or(flavor_vcpus)?;
        let delay = What::CpuDelay.key();
        let mut total = None;
        for (key, counter) in &self.series {
            let is_delay = key
                .strip_prefix(delay)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'));
            if let Some(rate) = counter
                .rate
                .filter(|_| is_delay && at - counter.seen_at <= LIBVIRT_LONGEST_GAP_MS)
            {
                total = Some(total.unwrap_or(0.0) + rate);
            }
        }
        total.map(|total| total / vcpus * 100.0)
    }

    /// `takeGuestMemory`: what the guest uses of its memory, once for each reading.
    fn take_guest_memory(&mut self) -> Option<f64> {
        let read = |what: What| self.series.get(what.key()).copied();
        let available = read(What::MemoryAvailable)?;
        if available.value <= 0.0 || self.memory_read_at == Some(available.changed_at) {
            return None;
        }
        // Of one reading with it. `usable` counts what the guest would let go of; a guest
        // that does not say it says what it leaves unused.
        let left = read(What::MemoryUsable)
            .or_else(|| read(What::MemoryUnused))
            .filter(|left| left.changed_at == available.changed_at)?;
        self.memory_read_at = Some(available.changed_at);
        Some((available.value - left.value).max(0.0))
    }

    /// When it was last heard of.
    fn last_seen_at(&self) -> Option<i64> {
        self.series
            .values()
            .map(|counter| counter.seen_at)
            .chain(self.usage.map(|(at, _, _)| at))
            .max()
    }
}

/// What is kept of one exporter (`OpenStackInstanceMetricsHostState`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct HostState {
    /// The instance each of libvirt's domains is.
    #[serde(rename = "d")]
    domains: BTreeMap<String, String>,
    /// Its instances.
    #[serde(rename = "i")]
    instances: BTreeMap<String, InstanceState>,
}

/// What a hypervisor has, whatever it gives away of it (`OpenStackHypervisorCapacity`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct HostCapacity {
    cores: Option<f64>,
    memory_bytes: Option<f64>,
}

/// Where an instance is, as the inventory says (`OpenStackInstancePlacement`).
#[derive(Debug, Clone, Default, PartialEq)]
struct Placement {
    hypervisor_name: Option<String>,
    region_name: Option<String>,
    project_id: Option<String>,
    aggregates: Vec<String>,
    capacity: HostCapacity,
    vcpus: Option<f64>,
}

fn attribute(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    }
}

/// The points of the series made here (`OutputSeries`).
#[derive(Debug, Default)]
struct OutputSeries {
    points: BTreeMap<Output, Vec<NumberDataPoint>>,
}

impl OutputSeries {
    fn add(&mut self, series: Output, value: f64, time_unix_nano: u64, attributes: Vec<KeyValue>) {
        if value.is_finite() {
            self.points
                .entry(series)
                .or_default()
                .push(NumberDataPoint {
                    attributes,
                    time_unix_nano,
                    value: Some(NumberValue::Double(value)),
                    ..NumberDataPoint::default()
                });
        }
    }

    fn into_metrics(self) -> Vec<OtlpMetric> {
        self.points
            .into_iter()
            .map(|(series, points)| {
                let (name, unit) = series.name_and_unit();
                OtlpMetric {
                    name: name.to_string(),
                    unit: unit.to_string(),
                    data: OtlpMetricData::Gauge(points),
                    ..OtlpMetric::default()
                }
            })
            .collect()
    }
}

/// What a batch's readings come to (`OpenStackInstanceMetricsDecision`).
#[derive(Debug, Default)]
struct Decision {
    metrics: Vec<OtlpMetric>,
    /// The instances whose own series are not kept, by libvirt's name and by id.
    dropped_domains: BTreeSet<String>,
    dropped_instance_ids: BTreeSet<String>,
}

/// An instance a batch read.
#[derive(Debug)]
struct Touched {
    state_key: StateKey,
    instance_id: String,
    latest_ms: i64,
    latest_time_unix_nano: u64,
    attributes: Vec<KeyValue>,
    is_kept: bool,
    delay_moved: bool,
    vcpus: Option<f64>,
}

/// A hypervisor an exporter's instances are on, and how many of its readings say so.
#[derive(Debug)]
struct HypervisorSeen {
    name: String,
    count: usize,
    region: Option<String>,
    capacity: HostCapacity,
}

type States = BTreeMap<StateKey, HostState>;

/// `applyOpenStackInstanceMetricSamples`.
fn apply(
    mut samples: Vec<Sample>,
    states: &mut States,
    placements: &HashMap<String, Placement>,
    choice: &CloudChoice,
) -> Decision {
    let mut output = OutputSeries::default();
    let mut decision = Decision::default();
    samples.sort_by_key(|sample| sample.time_ms);
    // Which instance each domain is comes first, whatever its place in the batch.
    for sample in &samples {
        let Some(instance_id) = &sample.instance_id else {
            continue;
        };
        let state = states.entry(sample.state_key()).or_default();
        if sample.what == What::Identity {
            if let Some(domain) = &sample.domain {
                state.domains.insert(domain.clone(), instance_id.clone());
            }
            let instance = state.instances.entry(instance_id.clone()).or_default();
            if sample.project_id.is_some() {
                instance.project_id.clone_from(&sample.project_id);
            }
            instance.series.insert(
                What::Identity.key().to_string(),
                Counter::read_at(sample.time_ms, 1.0, None),
            );
        }
    }
    for sample in samples.iter().filter(|sample| sample.source.is_polled()) {
        if let Some(instance_id) = &sample.instance_id {
            states
                .entry(sample.state_key())
                .or_default()
                .instances
                .entry(instance_id.clone())
                .or_default()
                .note_poll_seen(sample);
        }
    }

    let mut touched: Vec<Touched> = Vec::new();
    let mut touched_at: HashMap<(StateKey, String), usize> = HashMap::new();
    let mut hypervisors: BTreeMap<StateKey, Vec<HypervisorSeen>> = BTreeMap::new();
    for sample in &samples {
        let state_key = sample.state_key();
        let state = states.entry(state_key.clone()).or_default();
        let instance_id = sample.instance_id.clone().or_else(|| {
            state
                .domains
                .get(sample.domain.as_ref()?)
                .filter(|id| !id.is_empty())
                .cloned()
        });
        let placement = instance_id.as_ref().and_then(|id| placements.get(id));
        let mut instance = instance_id
            .as_ref()
            .map(|id| state.instances.entry(id.clone()).or_default());
        if let Some(instance) = instance.as_mut() {
            if sample.project_id.is_some() {
                instance.project_id.clone_from(&sample.project_id);
            }
        }
        let project_id = instance
            .as_ref()
            .and_then(|instance| instance.project_id.clone())
            .or_else(|| placement?.project_id.clone());
        let is_kept = choice.options.keeps(
            choice.instance_count,
            project_id.as_deref(),
            placement.map_or(&[], |placement| placement.aggregates.as_slice()),
        );
        if !is_kept {
            decision.dropped_domains.extend(sample.domain.clone());
            decision.dropped_instance_ids.extend(instance_id.clone());
        }
        let (Some(instance_id), Some(instance)) = (instance_id, instance) else {
            continue;
        };
        if sample.what == What::Identity {
            continue;
        }
        let index = *touched_at
            .entry((state_key.clone(), instance_id.clone()))
            .or_insert_with(|| {
                touched.push(Touched {
                    state_key: state_key.clone(),
                    instance_id: instance_id.clone(),
                    latest_ms: sample.time_ms,
                    latest_time_unix_nano: sample.time_unix_nano,
                    attributes: if is_kept {
                        series_attributes(sample, &instance_id, project_id.as_deref(), placement)
                    } else {
                        Vec::new()
                    },
                    is_kept,
                    delay_moved: false,
                    vcpus: placement
                        .and_then(|placement| placement.vcpus)
                        .filter(|vcpus| *vcpus != 0.0),
                });
                touched.len() - 1
            });
        let Some(current) = touched.get_mut(index) else {
            continue;
        };
        if sample.time_ms >= current.latest_ms {
            current.latest_ms = sample.time_ms;
            current.latest_time_unix_nano = sample.time_unix_nano;
        }
        if let Some((placement, name)) =
            placement.and_then(|placement| Some((placement, placement.hypervisor_name.as_ref()?)))
        {
            let named = hypervisors.entry(state_key).or_default();
            match named.iter_mut().find(|known| known.name == *name) {
                Some(known) => known.count += 1,
                None => named.push(HypervisorSeen {
                    name: name.clone(),
                    count: 1,
                    region: placement.region_name.clone(),
                    capacity: placement.capacity,
                }),
            }
        }
        let mut emit = |series: Output, value: f64, device: Option<&str>| {
            if current.is_kept {
                let mut attributes = current.attributes.clone();
                if let Some(device) = device {
                    attributes.push(attribute("device", device));
                }
                output.add(series, value, sample.time_unix_nano, attributes);
            }
        };
        if apply_sample(sample, instance, current.vcpus, &mut emit) {
            current.delay_moved = true;
        }
        if let Some((at, _, _)) = instance.usage.as_mut() {
            *at = (*at).max(sample.time_ms);
        }
    }

    for entry in &touched {
        let Some(instance) = states
            .get_mut(&entry.state_key)
            .and_then(|state| state.instances.get_mut(&entry.instance_id))
        else {
            continue;
        };
        let contention = entry
            .delay_moved
            .then(|| instance.contention(entry.vcpus, entry.latest_ms))
            .flatten();
        let memory = instance.take_guest_memory();
        if !entry.is_kept {
            continue;
        }
        for (series, value) in [
            (Output::CpuContention, contention),
            (Output::MemoryUsage, memory),
        ] {
            if let Some(value) = value {
                output.add(
                    series,
                    value,
                    entry.latest_time_unix_nano,
                    entry.attributes.clone(),
                );
            }
        }
    }
    write_hypervisor_totals(&mut output, states, &hypervisors, &touched);
    prune(states, &samples);
    decision.metrics = output.into_metrics();
    decision
}

/// `seriesAttributes`: what every series of an instance is found by.
fn series_attributes(
    sample: &Sample,
    instance_id: &str,
    project_id: Option<&str>,
    placement: Option<&Placement>,
) -> Vec<KeyValue> {
    let mut attributes = vec![
        attribute("openstack.instance.id", instance_id),
        attribute("openstack.instance.source", sample.source.name()),
    ];
    let said = |text: Option<&str>| text.filter(|text| !text.is_empty()).map(str::to_string);
    for (key, value) in [
        ("openstack.project.id", said(project_id)),
        (
            "hostname",
            placement.and_then(|placement| said(placement.hypervisor_name.as_deref())),
        ),
        (
            REGION_ATTRIBUTE,
            placement.and_then(|placement| said(placement.region_name.as_deref())),
        ),
    ] {
        if let Some(value) = value {
            attributes.push(attribute(key, &value));
        }
    }
    attributes
}

/// `applySample`: whether the time its vCPUs waited moved on.
fn apply_sample(
    sample: &Sample,
    instance: &mut InstanceState,
    flavor_vcpus: Option<f64>,
    emit: &mut impl FnMut(Output, f64, Option<&str>),
) -> bool {
    match sample.what {
        What::Identity => {}
        What::Vcpus => {
            if sample.value > 0.0 {
                instance.vcpus = Some(sample.value);
            }
        }
        What::CpuTime => {
            // An instance that is shut off has used no time at all.
            if sample.value == 0.0 {
                instance.usage = None;
                return false;
            }
            let Some(cores) = instance.advance_counter(sample) else {
                return false;
            };
            instance.note_usage(sample.time_ms, Some(cores), None);
            emit(Output::CpuUsage, cores, None);
            if let Some(vcpus) = instance.vcpus.or(flavor_vcpus) {
                emit(Output::CpuUtilization, cores / vcpus * 100.0, None);
            }
        }
        What::CpuDelay => return instance.advance_counter(sample).is_some(),
        What::MemoryAvailable | What::MemoryUsable | What::MemoryUnused => {
            instance.series.insert(
                sample.what.key().to_string(),
                Counter::read_at(sample.time_ms, sample.value, None),
            );
        }
        What::MemoryUsage => {
            if instance.advance_level(sample) {
                emit(Output::MemoryUsage, sample.value, None);
            }
        }
        What::MemoryResident => {
            if instance.advance_level(sample) {
                instance.note_usage(sample.time_ms, None, Some(sample.value));
                emit(Output::MemoryResident, sample.value, None);
            }
        }
        _ => {
            let Some(rate) = instance.advance_counter(sample) else {
                return false;
            };
            let device = sample.device.as_deref();
            if let Some(series) = sample.what.rate_series() {
                emit(series, rate, device);
            }
            if let Some((time, requests, series)) = sample.what.latency_pair() {
                let read = |what: What| instance.series.get(&what.key_of(device)).copied();
                // `emitLatency`: both of one reading.
                if let (Some(time), Some(requests)) = (read(time), read(requests)) {
                    if let (Some(spent), Some(served)) = (time.rate, requests.rate) {
                        if time.changed_at == requests.changed_at && served > 0.0 {
                            emit(series, spent / served * 1000.0, device);
                        }
                    }
                }
            }
        }
    }
    false
}

/// `writeHypervisorTotals`: what the instances of each exporter's host use together.
fn write_hypervisor_totals(
    output: &mut OutputSeries,
    states: &States,
    hypervisors: &BTreeMap<StateKey, Vec<HypervisorSeen>>,
    touched: &[Touched],
) {
    for (state_key, named) in hypervisors {
        let (source, exporter_host) = state_key;
        let Some(state) = states.get(state_key).filter(|_| !exporter_host.is_empty()) else {
            continue;
        };
        let Some(latest) = touched
            .iter()
            .filter(|entry| entry.state_key == *state_key)
            .max_by_key(|entry| entry.latest_ms)
        else {
            continue;
        };
        // The host most of its readings name; the first of those that tie.
        let Some(hypervisor) = named.iter().rev().max_by_key(|hypervisor| hypervisor.count) else {
            continue;
        };
        let mut reporting = 0_usize;
        let mut cores: Option<f64> = None;
        let mut resident: Option<f64> = None;
        for (at, used_cores, held) in state
            .instances
            .values()
            .filter_map(|instance| instance.usage)
        {
            if latest.latest_ms - at > HYPERVISOR_TOTAL_FRESH_MS {
                continue;
            }
            reporting += 1;
            if let Some(used) = used_cores {
                cores = Some(cores.unwrap_or(0.0) + used);
            }
            if let Some(held) = held {
                resident = Some(resident.unwrap_or(0.0) + held);
            }
        }
        if reporting == 0 {
            continue;
        }
        let mut attributes = vec![
            attribute("hostname", &hypervisor.name),
            attribute("openstack.instance.source", source.name()),
        ];
        if let Some(region) = hypervisor.region.as_deref().filter(|name| !name.is_empty()) {
            attributes.push(attribute(REGION_ATTRIBUTE, region));
        }
        let of = |used: Option<f64>, whole: Option<f64>| {
            Some(used? / whole.filter(|whole| *whole != 0.0)? * 100.0)
        };
        #[allow(clippy::cast_precision_loss)]
        for (series, value) in [
            (Output::HostCpuUsage, cores),
            (
                Output::HostCpuUtilization,
                of(cores, hypervisor.capacity.cores),
            ),
            (Output::HostMemoryResident, resident),
            (
                Output::HostMemoryUtilization,
                of(resident, hypervisor.capacity.memory_bytes),
            ),
            (Output::HostReporting, Some(reporting as f64)),
        ] {
            if let Some(value) = value {
                output.add(
                    series,
                    value,
                    latest.latest_time_unix_nano,
                    attributes.clone(),
                );
            }
        }
    }
}

/// `pruneStates`: an instance its exporter no longer reads is forgotten, and its domain.
fn prune(states: &mut States, samples: &[Sample]) {
    let mut newest: BTreeMap<StateKey, i64> = BTreeMap::new();
    for sample in samples {
        let at = newest.entry(sample.state_key()).or_insert(0);
        *at = (*at).max(sample.time_ms);
    }
    for (key, newest) in newest {
        let Some(state) = states.get_mut(&key) else {
            continue;
        };
        state.instances.retain(|_, instance| {
            instance
                .last_seen_at()
                .is_none_or(|seen_at| newest - seen_at <= CEILOMETER_LONGEST_GAP_MS)
        });
        let HostState { domains, instances } = state;
        domains.retain(|_, id| instances.contains_key(id));
    }
}

/// `removeOpenStackInstanceOriginals`: the series of the instances that are not kept, as
/// their exporter sent them.
fn remove_originals(resource_metrics: &mut ResourceMetrics, decision: &Decision) {
    if decision.dropped_domains.is_empty() && decision.dropped_instance_ids.is_empty() {
        return;
    }
    let is_kept = |point: &NumberDataPoint| {
        let label = |key: &str| text_label(&point.attributes, key);
        let is_dropped_domain =
            label("domain").is_some_and(|domain| decision.dropped_domains.contains(domain));
        let instance_id =
            find_instance_id(label("instance_id")).or_else(|| find_instance_id(label("resource")));
        !(is_dropped_domain
            || instance_id.is_some_and(|id| decision.dropped_instance_ids.contains(&id)))
    };
    for scope in &mut resource_metrics.scope_metrics {
        scope.metrics.retain_mut(|metric| {
            if series_of(&metric.name).is_none() {
                return true;
            }
            let points = match &mut metric.data {
                OtlpMetricData::Gauge(points) => points,
                OtlpMetricData::Sum { data_points, .. } => data_points,
                _ => return true,
            };
            points.retain(is_kept);
            !points.is_empty()
        });
    }
}

/// `hasOpenStackInstanceMetrics`.
fn has_instance_metrics(resource_metrics: &ResourceMetrics) -> bool {
    resource_metrics
        .resource
        .as_ref()
        .is_some_and(|resource| text_label(&resource.attributes, "openstack.cloud.name").is_some())
        && resource_metrics
            .scope_metrics
            .iter()
            .flat_map(|scope| &scope.metrics)
            .any(|metric| Source::of(&metric.name).is_some())
}

/// Why the instances' readings were not worked out.
#[derive(Debug, thiserror::Error)]
enum InstanceReadingsError {
    #[error("Valkey, which keeps what each counter last held, is not there")]
    NoValkey,
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Inventory(#[from] InventoryWriteError),
    #[error(transparent)]
    State(#[from] serde_json::Error),
}

/// `OpenStackInstanceMetricsIngest.normalizeEnvelope`: adds the series worked out of the
/// instances' readings, and takes out those of the instances the cloud does not keep. Never
/// fails: what could not be worked out is logged, and the readings are stored as they came.
pub async fn normalize(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    resource_metrics: &mut std::borrow::Cow<'_, ResourceMetrics>,
) {
    if !has_instance_metrics(resource_metrics) {
        return;
    }
    let samples = read_samples(resource_metrics);
    if samples.is_empty() {
        return;
    }
    if let Err(err) = work_out(pool, project_id, cloud_id, samples, resource_metrics).await {
        tracing::warn!(
            "OpenStack instance metrics were not worked out for cloud {cloud_id}: {err}"
        );
    }
}

async fn work_out(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    samples: Vec<Sample>,
    resource_metrics: &mut std::borrow::Cow<'_, ResourceMetrics>,
) -> Result<(), InstanceReadingsError> {
    let valkey = heartbeat::valkey().ok_or(InstanceReadingsError::NoValkey)?;
    let cache_key = |(source, exporter_host): &StateKey| {
        format!(
            "{STATE_NAMESPACE}-{cloud_id}:{}|{exporter_host}",
            source.name()
        )
    };
    let mut states = States::new();
    for key in samples
        .iter()
        .map(Sample::state_key)
        .collect::<BTreeSet<_>>()
    {
        let stored = valkey.get(&cache_key(&key)).await?;
        // What cannot be read is begun again.
        let state = stored
            .and_then(|stored| serde_json::from_str::<HostState>(&stored).ok())
            .unwrap_or_default();
        states.insert(key, state);
    }
    let instance_ids: BTreeSet<String> = samples
        .iter()
        .filter_map(|sample| {
            sample.instance_id.clone().or_else(|| {
                states
                    .get(&sample.state_key())?
                    .domains
                    .get(sample.domain.as_ref()?)
                    .filter(|id| !id.is_empty())
                    .cloned()
            })
        })
        .collect();
    let placements = read_placements(pool, project_id, cloud_id, instance_ids).await?;
    let choice = large_clouds::read_choice(pool, cloud_id).await;
    let decision = apply(samples, &mut states, &placements, &choice);
    let envelope = resource_metrics.to_mut();
    remove_originals(envelope, &decision);
    if !decision.metrics.is_empty() {
        envelope.scope_metrics.push(ScopeMetrics {
            scope: Some(InstrumentationScope {
                name: INSTANCE_METRICS_SCOPE_NAME.to_string(),
                version: "1".to_string(),
                ..InstrumentationScope::default()
            }),
            metrics: decision.metrics,
            ..ScopeMetrics::default()
        });
    }
    for (key, state) in &states {
        valkey
            .set(&cache_key(key), serde_json::to_string(state)?, STATE_TTL)
            .await?;
    }
    Ok(())
}

/// `readPlacements`: where each instance is, as the inventory's rows say, read every five
/// minutes.
async fn read_placements(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    instance_ids: BTreeSet<String>,
) -> Result<HashMap<String, Placement>, InventoryWriteError> {
    let cache_key = |instance_id: &str| format!("{cloud_id}:{instance_id}");
    let mut known = HashMap::new();
    let mut to_read = Vec::new();
    {
        let now = Instant::now();
        let mut placements = PLACEMENTS.lock();
        for instance_id in instance_ids {
            match placements.get(&cache_key(&instance_id), now) {
                Some(Some(placement)) => {
                    known.insert(instance_id, placement);
                }
                Some(None) => {}
                None => to_read.push(instance_id),
            }
        }
    }
    if to_read.is_empty() {
        return Ok(known);
    }
    let read =
        read_placement_rows(pool, parse_id(project_id)?, parse_id(cloud_id)?, &to_read).await?;
    let now = Instant::now();
    let mut placements = PLACEMENTS.lock();
    for instance_id in to_read {
        let placement = read.get(&instance_id).cloned();
        let ttl = if placement.is_some() {
            PLACEMENT_TTL
        } else {
            UNKNOWN_PLACEMENT_TTL
        };
        placements.set(&cache_key(&instance_id), placement.clone(), ttl, now);
        if let Some(placement) = placement {
            known.insert(instance_id, placement);
        }
    }
    Ok(known)
}

/// What the inventory's rows say of `instance_ids`, of their hypervisors and their flavors.
async fn read_placement_rows(
    pool: &PgPool,
    project: Uuid,
    cloud: Uuid,
    instance_ids: &[String],
) -> Result<HashMap<String, Placement>, sqlx::Error> {
    let of_kind = |columns: &str, kind: &str, key: &str| {
        AssertSqlSafe(format!(
            r#"SELECT {columns} FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = '{kind}'
                 AND "{key}" = ANY($3::text[]) AND "deletedAt" IS NULL"#
        ))
    };
    let instances = sqlx::query(of_kind(
        r#""externalId", "hypervisorName", "regionName", "openStackProjectId", "facts""#,
        kind::INSTANCE,
        "externalId",
    ))
    .bind(project)
    .bind(cloud)
    .bind(instance_ids)
    .fetch_all(pool)
    .await?;
    let mut placements: HashMap<String, (Placement, Option<String>)> = HashMap::new();
    let mut hypervisor_names = BTreeSet::new();
    let mut flavor_ids = BTreeSet::new();
    for row in instances {
        let said = |column: &str| -> Result<Option<String>, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .filter(|text| !text.is_empty()))
        };
        let placement = Placement {
            hypervisor_name: said("hypervisorName")?,
            region_name: said("regionName")?,
            project_id: said("openStackProjectId")?,
            ..Placement::default()
        };
        // `getFlavorExternalIdOf`.
        let flavor = row
            .try_get::<Option<Value>, _>("facts")?
            .as_ref()
            .and_then(|facts| facts.get("flavorId"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(|id| regional(placement.region_name.as_deref(), id));
        hypervisor_names.extend(placement.hypervisor_name.clone());
        flavor_ids.extend(flavor.clone());
        placements.insert(row.try_get("externalId")?, (placement, flavor));
    }
    let hypervisors = read_hypervisors(
        pool,
        project,
        cloud,
        of_kind(
            r#""hypervisorName", "facts", "vcpuCapacity", "memoryCapacityBytes""#,
            kind::HYPERVISOR,
            "hypervisorName",
        ),
        hypervisor_names.into_iter().collect(),
    )
    .await?;
    let mut flavor_vcpus: HashMap<String, f64> = HashMap::new();
    if !flavor_ids.is_empty() {
        let rows = sqlx::query(of_kind(
            r#""externalId", "vcpuCapacity""#,
            kind::FLAVOR,
            "externalId",
        ))
        .bind(project)
        .bind(cloud)
        .bind(flavor_ids.into_iter().collect::<Vec<_>>())
        .fetch_all(pool)
        .await?;
        for row in rows {
            if let Some(vcpus) = row
                .try_get::<Option<i32>, _>("vcpuCapacity")?
                .filter(|vcpus| *vcpus != 0)
            {
                flavor_vcpus.insert(row.try_get("externalId")?, f64::from(vcpus));
            }
        }
    }
    Ok(placements
        .into_iter()
        .map(|(id, (mut placement, flavor))| {
            if let Some((aggregates, capacity)) = placement
                .hypervisor_name
                .as_ref()
                .and_then(|name| hypervisors.get(name))
            {
                placement.aggregates.clone_from(aggregates);
                placement.capacity = *capacity;
            }
            placement.vcpus = flavor.and_then(|flavor| flavor_vcpus.get(&flavor).copied());
            (id, placement)
        })
        .collect())
}

/// `readHypervisors`: the aggregates and the size of each.
async fn read_hypervisors(
    pool: &PgPool,
    project: Uuid,
    cloud: Uuid,
    sql: AssertSqlSafe<String>,
    names: Vec<String>,
) -> Result<HashMap<String, (Vec<String>, HostCapacity)>, sqlx::Error> {
    let mut hypervisors = HashMap::new();
    if names.is_empty() {
        return Ok(hypervisors);
    }
    let rows = sqlx::query(sql)
        .bind(project)
        .bind(cloud)
        .bind(names)
        .fetch_all(pool)
        .await?;
    for row in rows {
        let facts = row
            .try_get::<Option<Value>, _>("facts")?
            .unwrap_or(Value::Null);
        let aggregates = facts
            .get("aggregates")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split(',')
            .map(crate::pipelines::trim_js)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let capacity = host_capacity(
            &facts,
            row.try_get::<Option<i32>, _>("vcpuCapacity")?
                .map(f64::from),
            row.try_get::<Option<i64>, _>("memoryCapacityBytes")?
                .map(|bytes| bytes as f64),
        );
        hypervisors.insert(row.try_get("hypervisorName")?, (aggregates, capacity));
    }
    Ok(hypervisors)
}

/// `getOpenStackHypervisorCapacity`: what a hypervisor has, before any allocation ratio.
fn host_capacity(
    facts: &Value,
    vcpu_capacity: Option<f64>,
    memory_capacity_bytes: Option<f64>,
) -> HostCapacity {
    let number = |of: &str, resource_class: &str| facts.get(of)?.get(resource_class)?.as_f64();
    let before_ratio = |capacity: Option<f64>, resource_class: &str| {
        let capacity = capacity?;
        match number("allocationRatios", resource_class) {
            Some(ratio) if ratio > 0.0 => Some(capacity / ratio),
            _ => Some(capacity),
        }
    };
    HostCapacity {
        cores: number("resourceTotals", "VCPU").or_else(|| before_ratio(vcpu_capacity, "VCPU")),
        memory_bytes: number("resourceTotals", "MEMORY_MB")
            .map(|mib| mib * BYTES_PER_MIB)
            .or_else(|| before_ratio(memory_capacity_bytes, "MEMORY_MB")),
    }
}

/// Forgets where this process read the instances to be, for tests.
pub fn clear_memory() {
    PLACEMENTS.lock().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn placement_of(node: &Value) -> Placement {
        let text = |key: &str| node[key].as_str().map(str::to_string);
        Placement {
            hypervisor_name: text("hypervisorName"),
            region_name: text("regionName"),
            project_id: text("projectId"),
            aggregates: clean_names(node.get("aggregates")).unwrap_or_default(),
            capacity: HostCapacity {
                cores: node["hypervisorCapacity"]["cores"].as_f64(),
                memory_bytes: node["hypervisorCapacity"]["memoryBytes"].as_f64(),
            },
            vcpus: node["vcpus"].as_f64(),
        }
    }

    fn envelope_of(readings: &Value, time_ms: u64) -> ResourceMetrics {
        let metrics = readings
            .as_array()
            .into_iter()
            .flatten()
            .map(|reading| OtlpMetric {
                name: reading["metric"].as_str().unwrap_or_default().to_string(),
                data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                    attributes: reading["labels"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(key, value)| attribute(key, value.as_str().unwrap_or_default()))
                        .collect(),
                    time_unix_nano: time_ms * 1_000_000,
                    value: reading["value"].as_f64().map(NumberValue::Double),
                    ..NumberDataPoint::default()
                }]),
                ..OtlpMetric::default()
            })
            .collect();
        ResourceMetrics {
            resource: Some(crate::otlp_codec::OtlpResource {
                attributes: vec![attribute("openstack.cloud.name", "lab")],
                ..Default::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics,
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }
    }

    /// A point as the fixture lists it: its metric's name and unit, its value, its time in
    /// milliseconds and its labels.
    type FixturePoint = (String, String, f64, u64, BTreeMap<String, String>);

    /// The points of `metrics`, as the fixture lists them: by name, value, time and labels.
    fn points(metrics: &[OtlpMetric]) -> Vec<FixturePoint> {
        let mut points: Vec<_> = metrics
            .iter()
            .flat_map(|metric| {
                metric.data.number_points().iter().map(|point| {
                    (
                        metric.name.clone(),
                        metric.unit.clone(),
                        point.value.map_or(f64::NAN, |value| value.as_f64()),
                        point.time_unix_nano / 1_000_000,
                        point
                            .attributes
                            .iter()
                            .map(|label| {
                                let AnyValue::String(text) = &label.value else {
                                    return (label.key.clone(), String::new());
                                };
                                (label.key.clone(), text.clone())
                            })
                            .collect(),
                    )
                })
            })
            .collect();
        points.sort_by(|a: &FixturePoint, b| (&a.0, &a.4).cmp(&(&b.0, &b.4)));
        points
    }

    /// The same batches, in the same order, as Node's own scan read
    /// (`tests/fixtures/node_openstack_instances.json`, written by Node's code at
    /// `9d77202ce4e`).
    #[test]
    fn works_out_what_node_s_own_scan_did() -> TestResult {
        let node: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/node_openstack_instances.json"
        ))?;
        let placements: HashMap<String, Placement> = node["placements"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(id, placement)| (id.clone(), placement_of(placement)))
            .collect();
        let mut states = States::new();
        for batch in node["batches"].as_array().into_iter().flatten() {
            let time = batch["time"].as_u64().unwrap_or_default();
            let mut envelope = envelope_of(&batch["readings"], time);
            assert!(has_instance_metrics(&envelope));
            let choice = CloudChoice {
                options: InstanceMetricsOptions::of(batch.get("options")),
                instance_count: batch["instanceCount"].as_i64().unwrap_or_default(),
                name: "lab".to_string(),
            };
            let decision = apply(read_samples(&envelope), &mut states, &placements, &choice);
            remove_originals(&mut envelope, &decision);
            let kept: Vec<&str> = envelope
                .scope_metrics
                .iter()
                .flat_map(|scope| &scope.metrics)
                .map(|metric| metric.name.as_str())
                .collect();
            assert_eq!(json!(kept), batch["kept"], "kept at {time}");

            let made = points(&decision.metrics);
            let expected = batch["made"].as_array().cloned().unwrap_or_default();
            assert_eq!(made.len(), expected.len(), "{made:?} at {time}");
            for (made, expected) in made.iter().zip(&expected) {
                let (name, unit, value, at, labels) = made;
                assert_eq!(json!(name), expected["name"], "at {time}");
                assert_eq!(json!(unit), expected["unit"], "{name} at {time}");
                assert_eq!(json!(at), expected["at"], "{name} at {time}");
                assert_eq!(json!(labels), expected["labels"], "{name} at {time}");
                let expected = expected["value"].as_f64().unwrap_or(f64::NAN);
                assert!(
                    (value - expected).abs() <= expected.abs() * 1e-12,
                    "{name} at {time}: {value} and not {expected}"
                );
            }
            // What is kept between two batches reads back as it was.
            for state in states.values_mut() {
                let stored = serde_json::to_string(state)?;
                let read: HostState = serde_json::from_str(&stored)?;
                assert_eq!(*state, read);
            }
        }
        // What Node kept in Valkey is read by this server, and says the same.
        for (key, state) in node["states"].as_object().into_iter().flatten() {
            let (source, exporter_host) = key.split_once('|').unwrap_or_default();
            let source = if source == "libvirt" {
                Source::Libvirt
            } else {
                Source::Ceilometer
            };
            let nodes: HostState = serde_json::from_value(state.clone())?;
            assert_eq!(
                states.get(&(source, exporter_host.to_string())),
                Some(&nodes)
            );
        }
        Ok(())
    }

    #[test]
    fn reads_which_instances_a_cloud_keeps() {
        let of = |value: Value| InstanceMetricsOptions::of(Some(&value));
        assert_eq!(
            InstanceMetricsOptions::of(None),
            InstanceMetricsOptions::default()
        );
        assert_eq!(of(Value::Null), InstanceMetricsOptions::default());
        assert_eq!(of(json!([])), InstanceMetricsOptions::default());
        assert_eq!(
            of(json!({ "mode": "everything" })),
            InstanceMetricsOptions::default()
        );
        assert_eq!(
            of(json!({ "mode": "all", "projectIds": [1] })),
            InstanceMetricsOptions::default()
        );
        let many: Vec<String> = (0..=MAX_SELECTIONS).map(|n| n.to_string()).collect();
        assert_eq!(
            of(json!({ "mode": "selected", "projectIds": many })),
            InstanceMetricsOptions::default()
        );
        let all = of(json!({ "mode": "all" }));
        assert!(all.keeps_all() && all.keeps(100_000, None, &[]));
        assert!(!of(json!({ "mode": "off" })).keeps(1, None, &[]));
        let automatic = InstanceMetricsOptions::default();
        assert!(automatic.keeps(AUTOMATIC_LIMIT, None, &[]));
        assert!(!automatic.keeps(AUTOMATIC_LIMIT + 1, None, &[]));
        let selected = of(json!({ "mode": "selected", "projectIds": [" p1 ", "p1", ""] }));
        assert_eq!(selected.project_ids, ["p1"]);
        assert!(selected.keeps(100_000, Some("p1"), &[]));
        assert!(!selected.keeps(1, Some("p2"), &["ssd".to_string()]));
    }

    #[test]
    fn finds_an_instance_and_its_device_in_a_resource() {
        let id = "0A1B2C3D-0000-4000-8000-000000000001";
        assert_eq!(find_instance_id(Some(id)), Some(id.to_lowercase()));
        let resource = format!("instance-00000001-{id}-tap1a2b-3c");
        assert_eq!(find_instance_id(Some(&resource)), Some(id.to_lowercase()));
        assert_eq!(
            device_after_instance_id(Some(&resource)).as_deref(),
            Some("tap1a2b-3c")
        );
        assert_eq!(device_after_instance_id(Some(&format!("{id}-"))), None);
        assert_eq!(device_after_instance_id(Some(id)), None);
        assert_eq!(find_instance_id(Some("instance-00000001")), None);
        assert_eq!(find_instance_id(None), None);
    }

    #[test]
    fn a_hypervisor_s_size_is_read_before_its_allocation_ratio() {
        let facts = json!({
            "resourceTotals": { "VCPU": 16 },
            "allocationRatios": { "VCPU": 4, "MEMORY_MB": 1.5 },
        });
        assert_eq!(
            host_capacity(&facts, Some(64.0), Some(96.0)),
            HostCapacity {
                cores: Some(16.0),
                memory_bytes: Some(64.0),
            }
        );
        assert_eq!(
            host_capacity(&Value::Null, Some(8.0), None),
            HostCapacity {
                cores: Some(8.0),
                memory_bytes: None,
            }
        );
    }
}
