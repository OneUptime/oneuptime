//! The metrics of a collection, and a collection larger than one upload as several (Node's
//! `OpenStackReportParts.ts`).
//!
//! A datapoint is kept as the JSON it is sent as: a large cloud has hundreds of thousands, and
//! as values each would take some twenty times that.
//!
//! Each upload is an ordinary report of the same cloud with the same outcome. Only the first has
//! the summary, which is of the whole collection, and the events. A metric that fits one upload
//! is never cut: the server takes all that one says of a flavor, or of a month, for all there is.
//! One that fits none has a datapoint for each instance or volume, and each of those stands
//! alone.

use super::{OpenStackCollectionReport, OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::io::{self, Write};

/// What one service of a region said: an entry of `resourceMetrics`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackResourceMetrics {
    pub resource: Value,
    pub scope_metrics: [OpenStackScopeMetrics; 1],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenStackScopeMetrics {
    pub scope: Value,
    pub metrics: Vec<OpenStackMetric>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenStackMetric {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub gauge: OpenStackGauge,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackGauge {
    pub data_points: Vec<Box<RawValue>>,
}

/// Counts what is written to it.
#[derive(Default)]
struct ByteCount(usize);

impl Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How long something is as JSON, without holding that.
fn json_len(value: &(impl Serialize + ?Sized)) -> usize {
    let mut count = ByteCount::default();
    serde_json::to_writer(&mut count, value).map_or(0, |()| count.0)
}

/// How long these metrics are as JSON (`getOpenStackMetricsSizeInBytes`).
pub fn get_openstack_metrics_size_in_bytes(resource_metrics: &[OpenStackResourceMetrics]) -> usize {
    json_len(resource_metrics)
}

/// An entry without its metrics: each upload with some of them has it.
struct Entry {
    empty: OpenStackResourceMetrics,
    bytes: usize,
    is_in_last: bool,
}

/// The uploads of a collection.
struct Uploads {
    max_bytes: usize,
    full: Vec<Vec<OpenStackResourceMetrics>>,
    /// The one being filled, and how long it is.
    last: Vec<OpenStackResourceMetrics>,
    last_bytes: usize,
}

impl Uploads {
    /// How long an upload without an entry is: `[]`.
    const EMPTY: usize = 2;

    fn add(&mut self, entry: &mut Entry, metric: OpenStackMetric) {
        let bytes = json_len(&metric) + 1;
        if Self::EMPTY + entry.bytes + bytes > self.max_bytes {
            self.cut(entry, metric);
            return;
        }
        if !self.has_room_for(entry, bytes) {
            self.start_next(entry);
        }
        self.put(entry, metric, bytes);
    }

    /// Fills the uploads with the datapoints of a metric that has too many for one.
    fn cut(&mut self, entry: &mut Entry, mut metric: OpenStackMetric) {
        let points = std::mem::take(&mut metric.gauge.data_points);
        let bytes_without = json_len(&metric) + 1;
        let with = |data_points| OpenStackMetric {
            gauge: OpenStackGauge { data_points },
            ..metric.clone()
        };
        let (mut piece, mut bytes) = (Vec::new(), bytes_without);
        for point in points {
            let point_bytes = point.get().len() + 1;
            if !self.has_room_for(entry, bytes + point_bytes) {
                if !piece.is_empty() {
                    self.put(entry, with(std::mem::take(&mut piece)), bytes);
                    bytes = bytes_without;
                }
                self.start_next(entry);
            }
            piece.push(point);
            bytes += point_bytes;
        }
        self.put(entry, with(piece), bytes);
    }

    fn has_room_for(&self, entry: &Entry, bytes: usize) -> bool {
        let entry_bytes = if entry.is_in_last { 0 } else { entry.bytes };
        self.last_bytes + entry_bytes + bytes <= self.max_bytes
    }

    fn start_next(&mut self, entry: &mut Entry) {
        if !self.last.is_empty() {
            self.full.push(std::mem::take(&mut self.last));
            self.last_bytes = Self::EMPTY;
            entry.is_in_last = false;
        }
    }

    fn put(&mut self, entry: &mut Entry, metric: OpenStackMetric, bytes: usize) {
        if !entry.is_in_last {
            self.last.push(entry.empty.clone());
            self.last_bytes += entry.bytes;
            entry.is_in_last = true;
        }
        if let Some(entry) = self.last.last_mut() {
            let [scope] = &mut entry.scope_metrics;
            scope.metrics.push(metric);
            self.last_bytes += bytes;
        }
    }
}

/// The metrics of each upload (`splitOpenStackResourceMetrics`).
fn split_metrics(
    resource_metrics: Vec<OpenStackResourceMetrics>,
    max_bytes: usize,
) -> Vec<Vec<OpenStackResourceMetrics>> {
    let mut uploads = Uploads {
        max_bytes,
        full: Vec::new(),
        last: Vec::new(),
        last_bytes: Uploads::EMPTY,
    };
    for mut empty in resource_metrics {
        let [scope] = &mut empty.scope_metrics;
        let metrics = std::mem::take(&mut scope.metrics);
        let mut entry = Entry {
            bytes: json_len(&empty) + 1,
            empty,
            is_in_last: false,
        };
        for metric in metrics {
            uploads.add(&mut entry, metric);
        }
    }
    uploads.full.push(uploads.last);
    uploads.full
}

fn split_report(
    mut report: OpenStackCollectionReport,
    max_bytes: usize,
) -> Vec<OpenStackCollectionReport> {
    let is_too_large = |metrics: &mut Vec<_>| json_len(metrics) > max_bytes;
    let Some(metrics) = report.resource_metrics.take_if(is_too_large) else {
        return vec![report];
    };
    let (mut summary, mut events) = (report.summary.take(), report.resource_logs.take());
    split_metrics(metrics, max_bytes)
        .into_iter()
        .map(|metrics| OpenStackCollectionReport {
            summary: summary.take(),
            resource_logs: events.take(),
            resource_metrics: Some(metrics),
            ..report.clone()
        })
        .collect()
}

/// The uploads that a collection goes in, each with at most
/// [`OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES`] of metrics (`splitOpenStackReport`).
pub fn split_openstack_collection_report(
    report: OpenStackCollectionReport,
) -> Vec<OpenStackCollectionReport> {
    split_report(report, OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openstack::types::{
        OpenStackCollectionErrorCode, OpenStackCollectionSummary, OpenStackPresentedCertificate,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What a region says: metrics by their name and how many datapoints each has.
    fn said_by(
        region: &str,
        metrics: &[(&str, usize)],
    ) -> serde_json::Result<OpenStackResourceMetrics> {
        let point = |at: usize| {
            json!({
                "attributes": [{ "key": "id", "value": { "stringValue": format!("id-{at}") } }],
                "timeUnixNano": "1796126400000000000",
                "asDouble": 1.0,
            })
        };
        let metric = |(name, points): &(&str, usize)| {
            let points: Vec<Value> = (0..*points).map(point).collect();
            json!({
                "name": name,
                "description": name,
                "gauge": { "dataPoints": points },
                "metadata": [],
            })
        };
        let metrics: Vec<Value> = metrics.iter().map(metric).collect();
        serde_json::from_value(json!({
            "resource": { "attributes": [region] },
            "scopeMetrics": [{ "scope": { "name": "s", "version": "v" }, "metrics": metrics }],
        }))
    }

    fn report(metrics: Option<Vec<OpenStackResourceMetrics>>) -> OpenStackCollectionReport {
        OpenStackCollectionReport {
            open_stack_cloud_id: "cloud".to_string(),
            settings_version: 3,
            collected_at: "2026-11-04T00:00:00.000Z".to_string(),
            status: "PartiallySucceeded".to_string(),
            error_code: Some(OpenStackCollectionErrorCode::UntrustedCertificate),
            error_message: Some("The rating API's certificate is not trusted.".to_string()),
            presented_certificate: Some(OpenStackPresentedCertificate {
                fingerprint256: "ab".repeat(32),
                subject: "CN=rating.example.com".to_string(),
                issuer: "CN=rating.example.com".to_string(),
                valid_from: None,
                valid_to: None,
                subject_alt_name: None,
                is_self_signed: true,
                verification_error: None,
                host: None,
                port: None,
            }),
            summary: Some(OpenStackCollectionSummary {
                credential_kind: "applicationCredential".to_string(),
                project_name: None,
                role_names: Vec::new(),
                compute_microversions: BTreeMap::new(),
                instance_read_modes: BTreeMap::new(),
                region_names: vec!["north".to_string()],
                services: Vec::new(),
                hypervisor_count: 1,
                instance_count: 40,
                network_count: 0,
                volume_count: 0,
                project_count: 1,
                resource_count: 1,
                datapoint_count: 40,
                request_count: 5,
                is_summary_mode: None,
                refresh_cycle_in_minutes: None,
                first_cycle_ends_at: None,
                warnings: Vec::new(),
            }),
            resource_metrics: metrics,
            resource_logs: Some(vec![json!({ "logs": true })]),
            duration_in_ms: 120,
        }
    }

    /// How many datapoints of this metric each upload has.
    fn counts(uploads: &[Vec<OpenStackResourceMetrics>], name: &str) -> Vec<usize> {
        let count = |upload: &Vec<OpenStackResourceMetrics>| {
            let metrics = upload
                .iter()
                .flat_map(|entry| &entry.scope_metrics[0].metrics);
            let of_that_name = metrics.filter(|metric| metric.name == name);
            of_that_name
                .map(|metric| metric.gauge.data_points.len())
                .sum()
        };
        uploads.iter().map(count).collect()
    }

    #[test]
    fn a_collection_that_fits_one_upload_stays_one_report() -> TestResult {
        for metrics in [
            None,
            Some(Vec::new()),
            Some(vec![said_by("north", &[("small", 3)])?]),
        ] {
            let sent = report(metrics);
            let expected = json!([sent]);
            assert_eq!(json!(split_openstack_collection_report(sent)), expected);
        }
        Ok(())
    }

    #[test]
    fn a_larger_one_loses_nothing_and_fills_each_upload_but_the_last() -> TestResult {
        let max = 40 * 1024;
        let metrics = vec![
            said_by("north", &[("small", 3), ("large", 5_000)])?,
            said_by("south", &[("large", 5_000), ("last", 2)])?,
        ];
        let uploads = split_metrics(metrics, max);
        let sizes: Vec<usize> = uploads.iter().map(json_len).collect();
        assert!(sizes.iter().all(|size| *size <= max), "{sizes:?}");
        let (_, full) = sizes.split_last().ok_or("no upload")?;
        assert!(full.len() > 10, "{sizes:?}");
        assert!(full.iter().all(|size| max - size < 1_024), "{sizes:?}");
        for (name, count) in [("small", 3), ("large", 10_000), ("last", 2)] {
            assert_eq!(counts(&uploads, name).iter().sum::<usize>(), count);
        }
        // Each says whose metrics it has.
        for (entry, region) in [
            (uploads.first().and_then(|upload| upload.first()), "north"),
            (uploads.last().and_then(|upload| upload.last()), "south"),
        ] {
            let entry = json!(entry);
            assert_eq!(entry["resource"], json!({ "attributes": [region] }));
            assert_eq!(
                entry["scopeMetrics"][0]["scope"],
                json!({ "name": "s", "version": "v" })
            );
        }
        Ok(())
    }

    #[test]
    fn a_metric_that_fits_one_upload_is_never_cut() -> TestResult {
        let metrics = vec![
            said_by("north", &[("workers", 200), ("hosts", 200)])?,
            said_by("south", &[("rated", 200), ("hosts", 60)])?,
        ];
        let max = get_openstack_metrics_size_in_bytes(&metrics[..1]) - 1;
        let uploads = split_metrics(metrics, max);
        assert_eq!(counts(&uploads, "workers"), [200, 0, 0]);
        assert_eq!(counts(&uploads, "hosts"), [0, 200, 60]);
        assert_eq!(counts(&uploads, "rated"), [0, 0, 200]);
        Ok(())
    }

    /// Whatever upload comes last, the cloud's card has the whole of the collection.
    #[test]
    fn only_the_first_says_what_was_found_and_each_says_how_it_went() -> TestResult {
        let sent = report(Some(vec![said_by("north", &[("large", 2_000)])?]));
        let mut outcome = json!(sent);
        if let Value::Object(fields) = &mut outcome {
            fields.retain(|name, _| {
                !["summary", "resourceLogs", "resourceMetrics"].contains(&name.as_str())
            });
        }
        let uploads = split_report(sent, 40 * 1024);
        assert!(uploads.len() > 1);
        for (at, upload) in uploads.iter().enumerate() {
            assert_eq!(upload.summary.is_some(), at == 0);
            assert_eq!(upload.resource_logs.is_some(), at == 0);
            let mut upload = json!(upload);
            for (name, value) in outcome.as_object().into_iter().flatten() {
                assert_eq!(upload[name].take(), *value, "{name}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_datapoint_larger_than_an_upload_goes_alone() -> TestResult {
        let uploads = split_metrics(vec![said_by("north", &[("a", 2), ("b", 1)])?], 10);
        assert_eq!(counts(&uploads, "a"), [1, 1, 0]);
        assert_eq!(counts(&uploads, "b"), [0, 0, 1]);
        Ok(())
    }
}
