//! A CloudKitty that the catalog lists for several regions rates their projects once: the run of
//! one region asks it, always the same one, and what it reports says which regions it is for.

use super::*;
use crate::openstack::transport::{OpenStackHttpRequest, OpenStackHttpResponse};
use crate::openstack::types::OpenStackCollectionOptions;
use async_trait::async_trait;
use serde_json::json;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The address of a CloudKitty, and what it rated the project "shop" in each month.
type CloudKitty = (&'static str, f64);

const SHARED: CloudKitty = ("https://rating.cloud.test:8889", 100.0);
const SOUTH: CloudKitty = ("https://rating-south.cloud.test:8889", 40.0);

/// A cloud whose catalog lists a CloudKitty for each of these regions, in this order.
#[derive(Debug)]
struct Cloud {
    regions: Vec<(&'static str, CloudKitty)>,
    /// The CloudKittys that were asked what they rated, once for each question.
    asked: Mutex<Vec<&'static str>>,
    /// How many runs asked a CloudKitty for its versions, and the one that got no answer.
    runs: AtomicUsize,
    unanswered: Option<usize>,
}

impl Cloud {
    fn new(regions: &[(&'static str, CloudKitty)], unanswered: Option<usize>) -> Arc<Self> {
        Arc::new(Self {
            regions: regions.to_vec(),
            asked: Mutex::default(),
            runs: AtomicUsize::default(),
            unanswered,
        })
    }
}

pub(super) fn answer(status: u16, body: &Value) -> OpenStackHttpResponse {
    let header = |name: &str, value: &str| (name.to_string(), vec![value.to_string()]);
    OpenStackHttpResponse {
        status,
        headers: BTreeMap::from([
            header("content-type", "application/json"),
            header("x-subject-token", "a-token"),
        ]),
        body: body.to_string(),
    }
}

#[async_trait]
impl OpenStackTransport for Cloud {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        if request.url.ends_with("/v3/auth/tokens") {
            let endpoints = self.regions.iter().map(|(region, (url, _))| {
                json!({ "interface": "public", "region_id": region, "url": url })
            });
            let endpoints: Vec<Value> = endpoints.collect();
            let token = json!({ "token": {
                "expires_at": "2099-01-01T00:00:00.000000Z",
                "project": { "id": "monitoring", "name": "monitoring" },
                "catalog": [{ "type": "rating", "name": "cloudkitty", "endpoints": endpoints }],
            } });
            return Ok(answer(201, &token));
        }
        let cloudkitty = self
            .regions
            .iter()
            .map(|(_, cloudkitty)| *cloudkitty)
            .find(|(url, _)| request.url.starts_with(url));
        let Some((url, rate)) = cloudkitty else {
            return Ok(answer(404, &json!({ "error": { "message": "not found" } })));
        };
        if !request.url.contains("/v2/summary") {
            let run = self.runs.fetch_add(1, Ordering::SeqCst);
            if self.unanswered == Some(run) {
                let why = "connection refused".to_string();
                return Err(OpenStackTransportError::ConnectionRefused(why));
            }
            return Ok(answer(200, &json!({ "versions": { "values": [] } })));
        }
        self.asked.lock().push(url);
        let summary = json!({
            "total": 1, "columns": ["project_id", "rate"], "results": [["shop", rate]],
        });
        Ok(answer(200, &summary))
    }
}

/// What a probe that was just started collects `cloud` with.
pub(super) fn deps_of<T: OpenStackTransport + 'static>(cloud: &Arc<T>) -> OpenStackCollectorDeps {
    let transport = Arc::clone(cloud);
    let memory = Arc::new(OpenStackCollectorMemory::new());
    OpenStackCollectorDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([10, 0, 0, 1])]) })),
        create_transport: Arc::new(move |_, _| transport.clone()),
        ..OpenStackCollectorDeps::live(memory, TrustedCas::default(), "18.8.0".to_string())
    }
}

/// The job to collect `regions` of a cloud, or every region where none are named.
pub(super) fn job_of(regions: &[&str]) -> OpenStackCollectionJob {
    OpenStackCollectionJob {
        open_stack_cloud_id: "cloud-1".to_string(),
        cloud_name: "Berlin".to_string(),
        auth_url: "https://keystone.cloud.test:5000/v3".to_string(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac-1".to_string(),
            secret: "sec-1".to_string(),
        },
        regions: regions.iter().map(|region| (*region).to_string()).collect(),
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: Vec::new(),
        collection_interval_in_minutes: 1,
        settings_version: 1,
        options: OpenStackCollectionOptions::default(),
    }
}

async fn collected(cloud: &Arc<Cloud>, regions: &[&str]) -> OpenStackCollectionReport {
    collect_openstack(&job_of(regions), &deps_of(cloud)).await
}

/// The points of `metric` in `report`: their region, the regions their CloudKitty is for, and
/// their value. Of what was rated, those of this month.
fn points(report: &OpenStackCollectionReport, metric: &str) -> Vec<(String, String, f64)> {
    let this_month = Utc::now().format("%Y-%m").to_string();
    let sent = serde_json::to_value(&report.resource_metrics).unwrap_or_default();
    let resources = sent.as_array().into_iter().flatten();
    let metrics = resources
        .flat_map(|resource| resource["scopeMetrics"].as_array().into_iter().flatten())
        .flat_map(|scope| scope["metrics"].as_array().into_iter().flatten())
        .filter(|said| said["name"] == metric);
    let points =
        metrics.flat_map(|said| said["gauge"]["dataPoints"].as_array().into_iter().flatten());
    let mut points: Vec<(String, String, f64)> = points
        .filter_map(|point| {
            let label = |key: &str| {
                let labels = point["attributes"].as_array().into_iter().flatten();
                let mut labels = labels.filter(|label| label["key"] == key);
                let value = labels
                    .next()
                    .and_then(|label| label["value"]["stringValue"].as_str());
                value.unwrap_or_default().to_string()
            };
            let period = label("period");
            let value = point["asDouble"].as_f64().unwrap_or(f64::NAN);
            (period.is_empty() || period == this_month)
                .then(|| (label("openstack.region.name"), label("regions"), value))
        })
        .collect();
    points.sort_by(|a, b| a.0.cmp(&b.0));
    points
}

fn point(region: &str, regions: &str, value: f64) -> (String, String, f64) {
    (region.to_string(), regions.to_string(), value)
}

#[tokio::test]
async fn a_cloudkitty_of_several_regions_is_read_for_the_first_of_them() {
    let rated = "openstack_cloudkitty_rated";
    let of_both = "RegionOne,RegionTwo";
    let listed = [
        ("RegionOne", SHARED),
        ("RegionTwo", SHARED),
        ("South", SOUTH),
    ];
    let otherwise = [
        ("South", SOUTH),
        ("RegionTwo", SHARED),
        ("RegionOne", SHARED),
    ];
    for (catalog, regions) in [
        (listed, [].as_slice()),
        (otherwise, &[]),
        (listed, &["RegionTwo", "South", "RegionOne"]),
    ] {
        let cloud = Cloud::new(&catalog, None);
        let report = collected(&cloud, regions).await;
        let expected = [
            point("RegionOne", of_both, SHARED.1),
            point("South", "", SOUTH.1),
        ];
        assert_eq!(points(&report, rated), expected, "{catalog:?} {regions:?}");

        // This month and last, of each CloudKitty; and each region's says that it answers.
        let mut asked = std::mem::take(&mut *cloud.asked.lock());
        asked.sort_unstable();
        assert_eq!(asked, [SOUTH.0, SOUTH.0, SHARED.0, SHARED.0]);
        let up = ["RegionOne", "RegionTwo", "South"].map(|region| point(region, "", 1.0));
        assert_eq!(points(&report, "openstack_cloudkitty_up"), up);
    }

    // Where one of its regions alone is collected, it is read for that one.
    let report = collected(&Cloud::new(&listed, None), &["RegionTwo"]).await;
    let expected = [point("RegionTwo", of_both, SHARED.1)];
    assert_eq!(points(&report, rated), expected);
}

/// While the run of one region gets no answer, what the CloudKitty rated is not reported for
/// another region that shares it.
#[tokio::test]
async fn a_shared_cloudkitty_is_never_reported_for_another_region() {
    let mut reported = 0;
    for unanswered in [0, 1] {
        let catalog = [("RegionOne", SHARED), ("RegionTwo", SHARED)];
        let cloud = Cloud::new(&catalog, Some(unanswered));
        let report = collected(&cloud, &[]).await;
        for (region, _, _) in points(&report, "openstack_cloudkitty_rated") {
            assert_eq!(region, "RegionOne");
            reported += 1;
        }
        let up = points(&report, "openstack_cloudkitty_up");
        let up: f64 = up.iter().map(|(_, _, up)| up).sum();
        assert_eq!(up, 1.0, "one of the two regions got an answer");
    }
    assert_eq!(reported, 1);
}
