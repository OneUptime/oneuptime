//! What is kept of the checks that a probe runs on an OpenStack cloud, and what is stored of them.

use super::check_report::{CheckReport, Found};
use super::collection_tests::{merged, Site, TestResult};
use super::ProbeIngestQueueConsumer;
use super::ProbeIngestQueueKind::{OpenStackChecks, OpenStackCollection};
use chrono::{TimeDelta, Utc};
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

/// The version of the settings that each check has.
const SETTINGS: i64 = 2;

/// A check of a cloud that the project's probe collects.
struct Check<'a> {
    site: &'a Site,
    cloud: Uuid,
    id: Uuid,
}

impl<'a> Check<'a> {
    /// One that is on, but for what `with` says.
    async fn new(site: &'a Site, with: Value) -> Result<Self, Box<dyn Error>> {
        Self::of(site, json!({}), with).await
    }

    /// The same, of a cloud with these columns.
    async fn of(site: &'a Site, cloud: Value, with: Value) -> Result<Self, Box<dyn Error>> {
        let name = json!({ "name": format!("Berlin {}", Uuid::new_v4().simple()) });
        let cloud = merged(vec![name, cloud]);
        let cloud = site.record(OpenStackCollection, cloud).await?;
        let check = json!({
            "openStackCloudId": cloud, "settingsVersion": SETTINGS,
            "isApiCheckEnabled": true, "isLifecycleCheckEnabled": true,
        });
        let check = merged(vec![check, with]);
        let id = site.seed("OpenStackCloudCheck", check).await?;
        Ok(Self { site, cloud, id })
    }

    /// Has the worker take what `probe` found, with the settings the check has but for what
    /// `found` says.
    async fn report_of(&self, probe: Uuid, found: Value) -> TestResult {
        let report = json!({ "openStackCloudCheckId": self.id, "settingsVersion": SETTINGS });
        let report = merged(vec![report, found]);
        ProbeIngestQueueConsumer::new(self.site.deps.clone(), OpenStackChecks)
            .process_payload(&json!({ "probeId": probe, "report": report }))
            .await?;
        Ok(())
    }

    async fn report(&self, found: Value) -> TestResult {
        self.report_of(self.site.probe, found).await
    }

    async fn row(&self) -> Result<Value, Box<dyn Error>> {
        self.site.row_of("OpenStackCloudCheck", self.id).await
    }

    /// The readings stored since this was asked last, a line for each: `metric{label=text} value`.
    fn readings(&self) -> Vec<String> {
        let text = |value: &Value| value.as_str().unwrap_or("?").to_string();
        let exports = self.site.metrics();
        let resources = exports
            .iter()
            .map(|(.., export)| &export["resourceMetrics"][0]);
        let metrics = resources.filter_map(|of| of["scopeMetrics"][0]["metrics"].as_array());
        let mut lines = Vec::new();
        for metric in metrics.flatten() {
            let name = text(&metric["name"]);
            let points = metric["gauge"]["dataPoints"].as_array();
            for point in points.into_iter().flatten() {
                let labels = point["attributes"].as_array().into_iter().flatten();
                let labels = labels.map(|label| {
                    let value = text(&label["value"]["stringValue"]);
                    format!("{}={value}", text(&label["key"]))
                });
                let labels = Vec::from_iter(labels).join(",");
                lines.push(format!("{name}{{{labels}}} {}", point["asDouble"]));
            }
        }
        lines
    }
}

/// API checks that found nothing but a token.
fn token_only(regions: &[&str]) -> Value {
    json!({ "kind": "api", "api": {
        "startedAt": Utc::now(), "durationInMs": 500, "regionNames": regions,
        "token": { "status": "Passed", "durationInMs": 500 },
        "services": [], "certificates": [], "warnings": [],
    } })
}

/// API checks of every region while Keystone issues no token, but for what `with` says. The
/// catalog, which names the regions, comes with one.
fn no_token(status: &str, with: Value) -> Value {
    let mut found = token_only(&[]);
    let token = json!({ "status": status, "durationInMs": 500, "message": "HTTP 503" });
    let api = found["api"].take();
    found["api"] = merged(vec![api, json!({ "token": token }), with]);
    found
}

/// A run of a minute and a half that finished so many minutes ago, but for what `with` says.
fn run(id: &str, region: &str, status: &str, minutes_ago: i64, with: Value) -> Value {
    let finished = Utc::now() - TimeDelta::minutes(minutes_ago);
    let run = json!({
        "runId": id, "regionName": region, "status": status,
        "startedAt": finished - TimeDelta::seconds(90), "finishedAt": finished,
        "steps": [{ "step": "token", "status": "Passed", "durationInMs": 300 }],
        "phases": { "credential": "Passed" },
        "leftoverCount": 0, "requestCount": 40, "writeCount": 6, "warnings": [],
    });
    merged(vec![run, with])
}

fn lifecycle(runs: Vec<Value>) -> Value {
    json!({ "kind": "lifecycle", "lifecycle": runs })
}

#[tokio::test]
async fn what_the_api_checks_found_is_kept_and_stored_as_readings_of_the_cloud() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let refused = json!({ "checkError": "Give these checks a credential." });
    let check = Check::new(&site, refused).await?;
    let result = json!({
        "startedAt": Utc::now(), "durationInMs": 1840, "regionNames": ["north", "south"],
        "token": { "status": "Passed", "durationInMs": 412 },
        "services": [
            {
                "regionName": "north", "serviceType": "compute", "serviceName": "nova",
                "read": "GET /servers?limit=1", "outcome": "Answered", "status": 200,
                "durationInMs": 95,
            },
            {
                "regionName": "north", "serviceType": "image", "serviceName": "glance",
                "read": "GET /v2/images?limit=1", "outcome": "Refused", "status": 403,
                "durationInMs": 20, "message": "This credential may not read that.",
            },
            {
                "regionName": "south", "serviceType": "volumev3", "serviceName": "cinderv3",
                "read": "GET /volumes?limit=1", "outcome": "Failing", "durationInMs": 10000,
                "message": "It did not answer in 10 seconds.",
            },
            {
                "regionName": "south", "serviceType": "dns", "serviceName": "designate",
                "read": "GET /v2/zones?limit=1", "outcome": "NotChecked", "durationInMs": 0,
            },
        ],
        "certificates": [
            {
                "host": "north.example.com", "port": 5000, "subject": "CN=north.example.com",
                "validTo": Utc::now() + TimeDelta::days(10), "regionNames": ["north"],
                "serviceTypes": ["compute", "image"],
            },
            {
                "host": "cloud.example.com", "port": 443, "regionNames": [], "serviceTypes": [],
                "validTo": Utc::now() - TimeDelta::hours(36),
            },
        ],
        "warnings": ["The catalog names no image service for south."],
    });
    let mut sent = result.clone();
    let unknown = json!({ "serviceType": "key-manager", "outcome": "Paused", "durationInMs": 5 });
    if let Some(services) = sent["services"].as_array_mut() {
        services.insert(1, unknown);
    }
    check.report(json!({ "kind": "api", "api": sent })).await?;

    let row = check.row().await?;
    assert_eq!(row["apiCheckResult"], result);
    assert!(row["lastApiCheckAt"].is_string());
    assert_eq!(row["checkError"], Value::Null);
    assert_eq!(row["version"], 2);
    assert_eq!(row["lastLifecycleCheckAt"], Value::Null);
    let imports = site.metrics();
    let [(project, source, export)] = imports.as_slice() else {
        return Err(format!("{} exports", imports.len()).into());
    };
    assert_eq!(*project, site.project);
    assert_eq!(*source, format!("probe-openstack-checks:{}", check.id));
    let cloud = site.row_of("OpenStackCloud", check.cloud).await?;
    assert_eq!(
        export["resourceMetrics"][0]["resource"]["attributes"],
        json!([
            { "key": "openstack.check.source", "value": { "stringValue": "probe" } },
            { "key": "openstack.cloud.name", "value": { "stringValue": cloud["name"] } },
        ])
    );

    check
        .report(json!({ "kind": "api", "api": result }))
        .await?;
    let service = |region: &str, service_type: &str, name: &str| {
        format!("openstack.region.name={region},service_name={name},service_type={service_type}")
    };
    let answer = |region: &str, outcome: &str, service_type: &str, name: &str| {
        format!("openstack.region.name={region},outcome={outcome},service_name={name},service_type={service_type}")
    };
    let expected = [
        format!("api_duration_seconds{{{}}} 0.095", service("north", "compute", "nova")),
        format!("api_duration_seconds{{{}}} 0.02", service("north", "image", "glance")),
        format!("api_duration_seconds{{{}}} 10.0", service("south", "volumev3", "cinderv3")),
        format!("api_success{{{}}} 1.0", answer("north", "Answered", "compute", "nova")),
        format!("api_success{{{}}} 1.0", answer("north", "Refused", "image", "glance")),
        format!("api_success{{{}}} 0.0", answer("south", "Failing", "volumev3", "cinderv3")),
        "certificate_expiry_days{host=north.example.com,openstack.region.name=north,port=5000} 10.0".to_string(),
        "certificate_expiry_days{host=cloud.example.com,openstack.region.name=north,port=443} -1.5".to_string(),
        "certificate_expiry_days{host=cloud.example.com,openstack.region.name=south,port=443} -1.5".to_string(),
        "token_duration_seconds{openstack.region.name=north} 0.412".to_string(),
        "token_duration_seconds{openstack.region.name=south} 0.412".to_string(),
        "token_success{openstack.region.name=north} 1.0".to_string(),
        "token_success{openstack.region.name=south} 1.0".to_string(),
    ];
    assert_eq!(
        check.readings(),
        expected.map(|line| format!("openstack_check_{line}"))
    );
    Ok(())
}

/// While a probe waits before it tries a refused credential again, nothing says how fast
/// Keystone is.
#[tokio::test]
async fn a_token_that_was_not_issued_reads_as_failing() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({})).await?;
    for (status, kept, lines) in [
        (
            "Failed",
            "Failed",
            vec!["duration_seconds{openstack.region.name=north} 0.5"],
        ),
        ("BackingOff", "BackingOff", vec![]),
        (
            "Postponed",
            "Failed",
            vec!["duration_seconds{openstack.region.name=north} 0.5"],
        ),
    ] {
        let mut found = token_only(&["north"]);
        found["api"]["token"]["status"] = json!(status);
        check.report(found).await?;
        let row = check.row().await?;
        assert_eq!(row["apiCheckResult"]["token"]["status"], kept, "{status}");
        let failing = "success{openstack.region.name=north} 0.0";
        let expected = lines.into_iter().chain([failing]);
        let expected = expected.map(|line| format!("openstack_check_token_{line}"));
        assert_eq!(check.readings(), Vec::from_iter(expected), "{status}");
    }
    Ok(())
}

/// "Token Issue Failing" opens an incident for each region, and a region's row on a status page
/// looks at that region alone. So each says that Keystone issues no token: those that the last
/// catalog named, or else those that the cloud's agent reads, or else the cloud as such.
#[tokio::test]
async fn every_region_that_is_known_reads_as_failing_without_a_token() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({ "isLifecycleCheckEnabled": false })).await?;
    let issued = || {
        let said = check.readings().into_iter();
        let said = said.filter_map(|line| {
            let of = line.strip_prefix("openstack_check_token_success")?;
            Some(of.replace("openstack.region.name=", ""))
        });
        Vec::from_iter(said)
    };
    check.report(no_token("Failed", json!({}))).await?;
    assert_eq!(issued(), ["{} 0.0"]);

    for (region, kind, deleted_at) in [
        ("south", "Api", Value::Null),
        ("north", "Api", Value::Null),
        ("north", "Service", Value::Null),
        ("former", "Api", json!(Utc::now())),
    ] {
        let part = json!({
            "openStackCloudId": check.cloud, "kind": kind, "regionName": region,
            "externalId": format!("{region}/{kind}"), "name": "compute",
            "lastSeenAt": Utc::now(), "deletedAt": deleted_at,
        });
        site.seed("OpenStackResource", part).await?;
    }
    check.report(no_token("BackingOff", json!({}))).await?;
    assert_eq!(issued(), ["{north} 0.0", "{south} 0.0"]);

    check.report(token_only(&["north", "west"])).await?;
    assert_eq!(issued(), ["{north} 1.0", "{west} 1.0"]);
    for status in ["Failed", "BackingOff", "Failed"] {
        check.report(no_token(status, json!({}))).await?;
        assert_eq!(issued(), ["{north} 0.0", "{west} 0.0"], "{status}");
        let kept = check.row().await?["apiCheckResult"].take();
        assert_eq!(kept["token"]["status"], status);
        assert_eq!(kept["regionNames"], json!(["north", "west"]));
    }
    // One that the catalog names since then is among them from the next token on.
    check.report(token_only(&["east", "north", "west"])).await?;
    assert_eq!(issued(), ["{east} 1.0", "{north} 1.0", "{west} 1.0"]);
    Ok(())
}

/// Without a token no service is asked and no endpoint shows its certificate. An incident that is
/// open for one that did not answer, or that has few days left, is not over for that.
#[tokio::test]
async fn what_cannot_be_looked_at_without_a_token_stays_as_it_last_was() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({ "isLifecycleCheckEnabled": false })).await?;
    let service = |service_type: &str, name: &str, outcome: &str| {
        json!({
            "regionName": "north", "serviceType": service_type, "serviceName": name,
            "read": "GET /", "outcome": outcome, "durationInMs": 1000,
        })
    };
    let certificate = |host: &str, days: i64, regions: &[&str]| {
        json!({
            "host": host, "port": 443, "validTo": Utc::now() + TimeDelta::days(days),
            "regionNames": regions, "serviceTypes": [],
        })
    };
    let with = |found: Value| {
        let mut passed = token_only(&["north"]);
        let api = passed["api"].take();
        passed["api"] = merged(vec![api, found]);
        passed
    };
    let nova = "openstack.region.name=north,outcome=Failing,service_name=nova,service_type=compute";
    let days_left = |host: &str, days: &str| {
        format!("certificate_expiry_days{{host={host}.example.com,openstack.region.name=north,port=443}} {days}")
    };
    let expect = |lines: Vec<String>| {
        let expected = lines.iter().map(|line| format!("openstack_check_{line}"));
        assert_eq!(check.readings(), Vec::from_iter(expected));
    };

    let found = with(json!({
        "services": [service("compute", "nova", "Failing"), service("image", "glance", "Answered")],
        "certificates": [
            certificate("keystone.example.com", 1, &[]),
            certificate("north.example.com", 6, &["north"]),
        ],
    }));
    check.report(found).await?;
    assert_eq!(check.readings().len(), 8);

    // Keystone's own has expired since, which is why nothing gets a token.
    let expired = json!({ "certificates": [certificate("keystone.example.com", -2, &[])] });
    check.report(no_token("Failed", expired)).await?;
    expect(vec![
        format!("api_success{{{nova}}} 0.0"),
        days_left("keystone", "-2.0"),
        days_left("north", "6.0"),
        "token_duration_seconds{openstack.region.name=north} 0.5".to_string(),
        "token_success{openstack.region.name=north} 0.0".to_string(),
    ]);
    check.report(no_token("BackingOff", json!({}))).await?;
    expect(vec![
        format!("api_success{{{nova}}} 0.0"),
        days_left("keystone", "-2.0"),
        days_left("north", "6.0"),
        "token_success{openstack.region.name=north} 0.0".to_string(),
    ]);

    // With a token all that counts is what the check finds.
    check.report(token_only(&["north"])).await?;
    let token = [
        "token_duration_seconds{openstack.region.name=north} 0.5".to_string(),
        "token_success{openstack.region.name=north} 1.0".to_string(),
    ];
    expect(token.to_vec());

    // What was found days ago, before the checks were off for a while, says nothing of today.
    let found = with(json!({
        "startedAt": Utc::now() - TimeDelta::hours(25),
        "services": [service("compute", "nova", "Failing")],
        "certificates": [certificate("north.example.com", 6, &["north"])],
    }));
    check.report(found).await?;
    check.readings();
    check.report(no_token("Failed", json!({}))).await?;
    expect(vec![
        "token_duration_seconds{openstack.region.name=north} 0.5".to_string(),
        "token_success{openstack.region.name=north} 0.0".to_string(),
    ]);
    Ok(())
}

/// A run of the lifecycle check that could not log in names no region either.
#[tokio::test]
async fn a_run_without_a_login_is_told_of_each_region_that_is_known() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({})).await?;
    let succeeded = || {
        let said = check.readings().into_iter();
        let said = said.filter_map(|line| {
            let of = line.strip_prefix("openstack_check_lifecycle_success")?;
            Some(of.replace("openstack.region.name=", ""))
        });
        Vec::from_iter(said)
    };
    let locked_out = |id: &str| {
        let credential = json!({ "phases": { "credential": "Failed" }, "failedStep": "token" });
        lifecycle(vec![run(id, "", "Failed", 0, credential)])
    };
    check.report(locked_out("1")).await?;
    assert_eq!(succeeded(), ["{} 0.0"]);
    check.report(token_only(&["north", "south"])).await?;
    check.readings();
    check.report(locked_out("2")).await?;
    assert_eq!(succeeded(), ["{north} 0.0", "{south} 0.0"]);
    let records = check.row().await?["lifecycleRecords"].take();
    let regions = records.as_object().into_iter().flatten();
    let regions = Vec::from_iter(regions.map(|(region, _)| region));
    assert_eq!(regions, ["north", "south"]);
    Ok(())
}

#[tokio::test]
async fn the_page_shows_what_each_region_last_came_to() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({})).await?;
    let fault = json!({ "source": "nova", "code": 500, "message": "No valid host was found." });
    let failed = run(
        "north-1",
        "north",
        "Failed",
        90,
        json!({
            "failedStep": "server_active", "fault": fault, "traceId": "4bf92f3577b34da6",
            "steps": [
                { "step": "server_create", "status": "Passed", "durationInMs": 900 },
                { "step": "server_active", "status": "Failed", "durationInMs": 60000, "fault": fault },
            ],
            "phases": { "credential": "Passed", "boot": "Failed", "volume": "NotReached", "cleanup": "Passed" },
            "janitor": {
                "removed": [{ "kind": "server", "id": "a1", "name": "oneuptime-check-1", "ageInMinutes": 70 }],
                "remainingCount": 0, "errors": [],
            },
        }),
    );
    let booted = json!([{ "step": "server_active", "status": "Passed", "durationInMs": 41500 }]);
    let south = run(
        "south-1",
        "south",
        "Succeeded",
        90,
        json!({ "steps": booted }),
    );
    check
        .report(lifecycle(vec![failed.clone(), south.clone()]))
        .await?;
    let row = check.row().await?;
    assert!(row["lastLifecycleCheckAt"].is_string());
    assert_eq!(row["lastApiCheckAt"], Value::Null);
    let boot_failed = json!({ "credential": "Passed", "boot": "Failed", "cleanup": "Passed" });
    let brief = json!({
        "runId": "north-1", "finishedAt": failed["finishedAt"], "status": "Failed",
        "durationInMs": 90000, "failedStep": "server_active", "fault": fault,
        "traceId": "4bf92f3577b34da6",
    });
    let started = json!({
        "runId": "south-1", "finishedAt": south["finishedAt"], "status": "Succeeded",
        "durationInMs": 90000, "bootInMs": 41500,
    });
    assert_eq!(
        row["lifecycleRecords"],
        json!({
            "north": {
                "regionName": "north", "lastVerdict": failed, "phaseVerdicts": boot_failed,
                "recent": [brief],
            },
            "south": {
                "regionName": "south", "lastVerdict": south,
                "phaseVerdicts": { "credential": "Passed" }, "recent": [started],
            },
        })
    );

    // A run that says nothing of the cloud stands beside the last one that did. South is no
    // longer one of the check's regions.
    let message = json!({ "message": "Another run is still going." });
    let skipped = run("north-2", "north", "Skipped", 60, message);
    check.report(lifecycle(vec![skipped.clone()])).await?;
    let records = check.row().await?["lifecycleRecords"].take();
    let regions = records.as_object().into_iter().flatten();
    assert_eq!(Vec::from_iter(regions.map(|(region, _)| region)), ["north"]);
    let north = &records["north"];
    assert_eq!(north["lastVerdict"], failed);
    assert_eq!(north["lastAttempt"], skipped);
    assert_eq!(north["phaseVerdicts"], boot_failed);
    assert_eq!(north["recent"][0]["runId"], "north-2");
    assert_eq!(north["recent"][1], brief);

    // One that could not log in knows no region, and speaks for each that is known.
    let credential = json!({ "phases": { "credential": "Failed" }, "failedStep": "token" });
    let locked_out = run("any-3", "", "Failed", 30, credential);
    check.report(lifecycle(vec![locked_out])).await?;
    let records = check.row().await?["lifecycleRecords"].take();
    assert_eq!(records.as_object().map(serde_json::Map::len), Some(1));
    let north = &records["north"];
    assert_eq!(north["lastVerdict"]["runId"], "any-3");
    assert_eq!(north["lastVerdict"]["regionName"], "north");
    assert_eq!(north.get("lastAttempt"), None);
    let nothing_else = json!({ "credential": "Failed", "boot": "Failed", "cleanup": "Passed" });
    assert_eq!(north["phaseVerdicts"], nothing_else);

    // What is switched off is said no more. A job that runs twice counts once.
    let phases =
        json!({ "credential": "Passed", "boot": "Passed", "cleanup": "Off", "sleep": "Passed" });
    let fine = run(
        "north-4",
        "north",
        "Succeeded",
        0,
        json!({ "phases": phases }),
    );
    for _ in 0..2 {
        check.report(lifecycle(vec![fine.clone()])).await?;
        let north = check.row().await?["lifecycleRecords"]["north"].take();
        let verdicts = json!({ "credential": "Passed", "boot": "Passed" });
        assert_eq!(north["phaseVerdicts"], verdicts);
        assert_eq!(north["recent"].as_array().map(Vec::len), Some(4));
    }
    let more = (5..30).map(|n| run(&format!("north-{n}"), "north", "Succeeded", 0, json!({})));
    for run in more {
        check.report(lifecycle(vec![run])).await?;
    }
    let north = check.row().await?["lifecycleRecords"]["north"].take();
    let recent = north["recent"].as_array().into_iter().flatten();
    let recent = Vec::from_iter(recent.map(|run| run["runId"].as_str().unwrap_or("?")));
    let newest_first = (10..30).rev().map(|n| format!("north-{n}"));
    assert_eq!(recent, Vec::from_iter(newest_first));
    Ok(())
}

/// The lifecycle check runs every half hour, and an alert looks at the last minutes.
#[tokio::test]
async fn what_the_last_run_found_is_said_with_each_report_while_it_is_of_now() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({ "lifecycleCheckIntervalInMinutes": 30 })).await?;
    let removed = json!({ "kind": "volume", "id": "v1", "name": "oneuptime-check-0" });
    let north = json!({
        "steps": [
            { "step": "token", "status": "Passed", "durationInMs": 300 },
            { "step": "server_active", "status": "Failed", "durationInMs": 60000 },
        ],
        "phases": { "credential": "Passed", "boot": "Failed", "volume": "NotReached" },
        "leftoverCount": 2, "janitor": { "removed": [removed], "remainingCount": 1, "errors": [] },
    });
    let runs = vec![
        run("1", "north", "Failed", 10, north),
        run(
            "2",
            "south",
            "Succeeded",
            74,
            json!({ "steps": [], "phases": {} }),
        ),
        // Two and a half intervals ago: nothing is known of it any more.
        run("3", "east", "Failed", 76, json!({})),
        run(
            "4",
            "west",
            "Refused",
            0,
            json!({ "message": "This credential is an admin's." }),
        ),
    ];
    check.report(lifecycle(runs)).await?;
    // The reading of a run's age is another each time.
    let lines = |readings: Vec<String>| {
        let lines = readings
            .iter()
            .filter_map(|line| line.strip_prefix("openstack_check_lifecycle_"))
            .filter(|line| !line.starts_with("run_age_"));
        Vec::from_iter(lines.map(str::to_string))
    };
    let expected = [
        "janitor_removed{openstack.region.name=north} 1.0",
        "janitor_removed{openstack.region.name=south} 0.0",
        "leftovers{openstack.region.name=north} 2.0",
        "leftovers{openstack.region.name=south} 0.0",
        "phase_success{openstack.region.name=north,phase=credential} 1.0",
        "phase_success{openstack.region.name=north,phase=boot} 0.0",
        "refused{openstack.region.name=east} 0.0",
        "refused{openstack.region.name=north} 0.0",
        "refused{openstack.region.name=south} 0.0",
        "refused{openstack.region.name=west} 1.0",
        "run_duration_seconds{openstack.region.name=north} 90.0",
        "run_duration_seconds{openstack.region.name=south} 90.0",
        "step_duration_seconds{openstack.region.name=north,step=token} 0.3",
        "step_success{openstack.region.name=north,step=token} 1.0",
        "step_success{openstack.region.name=north,step=server_active} 0.0",
        "success{openstack.region.name=north} 0.0",
        "success{openstack.region.name=south} 1.0",
    ];
    assert_eq!(lines(check.readings()), expected);
    check.report(token_only(&[])).await?;
    let readings = check.readings();
    let age = readings.iter().find_map(|line| {
        line.strip_prefix("openstack_check_lifecycle_run_age_seconds{openstack.region.name=north} ")
    });
    let age: f64 = age.ok_or("no age")?.parse()?;
    assert!((600.0..660.0).contains(&age), "{age}");
    assert_eq!(lines(readings), expected);

    // Of a check that no longer runs instances, only what the API checks find is said.
    let records = check.row().await?["lifecycleRecords"].take();
    let off = json!({ "isLifecycleCheckEnabled": false, "lifecycleRecords": records });
    let check = Check::new(&site, off).await?;
    check.report(token_only(&["north"])).await?;
    let said = check.readings();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().all(|line| line.contains("_token_")), "{said:?}");
    Ok(())
}

/// A verdict counts for two and a half intervals. One of the time when the check ran once a day
/// counts until the run that is next now that it runs more often, and no longer.
#[tokio::test]
async fn a_new_interval_does_not_silence_what_the_last_run_found() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let daily = json!({ "lifecycleCheckIntervalInMinutes": 24 * 60 });
    let check = Check::new(&site, daily).await?;
    let runs = ["east", "north", "south"].map(|region| run("1", region, "Failed", 120, json!({})));
    check.report(lifecycle(runs.to_vec())).await?;
    let mut records = check.row().await?["lifecycleRecords"].take();
    // As a save of the new interval leaves them, just now and some time ago.
    let ago = |minutes| json!(Utc::now() - TimeDelta::minutes(minutes));
    records["north"]["countsFrom"] = ago(15);
    records["south"]["countsFrom"] = ago(38);
    let more_often = json!({ "lifecycleCheckIntervalInMinutes": 15, "lifecycleRecords": records });
    let check = Check::new(&site, more_often).await?;
    let said = |readings: Vec<String>| {
        let of_runs = |line: &String| line.starts_with("openstack_check_lifecycle_success");
        Vec::from_iter(readings.into_iter().filter(of_runs))
    };
    check.readings();
    let north_fails = "openstack_check_lifecycle_success{openstack.region.name=north} 0.0";
    check.report(token_only(&[])).await?;
    assert_eq!(said(check.readings()), [north_fails]);

    // A run that found out nothing leaves that as it is, and the next verdict is of its own time.
    let skipped = run("2", "north", "Skipped", 0, json!({}));
    check.report(lifecycle(vec![skipped])).await?;
    assert_eq!(said(check.readings()), [north_fails]);
    let known = check.row().await?["lifecycleRecords"]["north"].take();
    assert!(known["countsFrom"].is_string(), "{known}");
    let passed = run("3", "north", "Succeeded", 0, json!({}));
    check.report(lifecycle(vec![passed])).await?;
    let north_passes = "openstack_check_lifecycle_success{openstack.region.name=north} 1.0";
    assert_eq!(said(check.readings()), [north_passes]);
    let known = check.row().await?["lifecycleRecords"]["north"].take();
    assert_eq!(known["countsFrom"], Value::Null, "{known}");
    Ok(())
}

/// What a run found with former settings can be of another project, or of another credential.
#[tokio::test]
async fn a_report_changes_nothing_unless_its_probe_runs_the_check_and_with_these_settings(
) -> TestResult {
    let Some(mut site) = Site::new().await? else {
        return Ok(());
    };
    let other_project = Uuid::new_v4();
    let project = json!({ "_id": other_project, "name": "Bakery" });
    site.seed("Project", project).await?;
    let (probe, colleague) = (site.probe, site.probe_of(Some(site.project)).await?);
    let strangers = site.probe_of(Some(other_project)).await?;
    let shared = site.probe_of(None).await?;
    // Nobody pays for a shared probe that checks a customer's own cloud.
    site.deps = site.deps.clone().with_billing_enabled(true);
    let deleted = json!({ "deletedAt": "2026-12-01T00:00:00Z" });
    let current = json!({ "settingsVersion": SETTINGS });
    let former = json!({ "settingsVersion": SETTINGS - 1 });
    let cases = [
        ("another probe's", json!({}), colleague, &current, false),
        (
            "another project's probe",
            json!({ "probeId": strangers }),
            strangers,
            &current,
            false,
        ),
        (
            "a shared probe",
            json!({ "probeId": shared }),
            shared,
            &current,
            false,
        ),
        ("former settings", json!({}), probe, &former, false),
        ("deleted", deleted, probe, &current, false),
        // One with a probe of its own is not run by the probe that collects the cloud.
        (
            "the cloud's probe",
            json!({ "probeId": colleague }),
            probe,
            &current,
            false,
        ),
        (
            "its own probe",
            json!({ "probeId": colleague }),
            colleague,
            &current,
            true,
        ),
        (
            "the cloud's probe, with none of its own",
            json!({}),
            probe,
            &current,
            true,
        ),
    ];
    for (case, with, probe, settings, is_kept) in cases {
        let check = Check::new(&site, with).await?;
        let before = check.row().await?;
        let runs = lifecycle(vec![run("1", "north", "Failed", 0, json!({}))]);
        for found in [token_only(&["north"]), runs] {
            let found = merged(vec![found, settings.clone()]);
            check.report_of(probe, found).await?;
        }
        assert_eq!(check.row().await? != before, is_kept, "{case}");
        assert_eq!(site.metrics().len(), if is_kept { 2 } else { 0 }, "{case}");
    }
    // On an installation of one's own, it is one's own probe.
    site.deps = site.deps.clone().with_billing_enabled(false);
    let check = Check::new(&site, json!({ "probeId": shared })).await?;
    check.report_of(shared, token_only(&["north"])).await?;
    assert_eq!(site.metrics().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_report_that_holds_nothing_a_check_found_changes_nothing() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({})).await?;
    let before = check.row().await?;
    let without_a_time = json!({ "kind": "api", "api": { "regionNames": ["north"] } });
    let unknown = run("1", "north", "Paused", 0, json!({}));
    let nameless = run("", "north", "Failed", 0, json!({}));
    for found in [
        json!({}),
        json!({ "kind": "api" }),
        json!({ "kind": "usage", "api": token_only(&["north"])["api"] }),
        without_a_time,
        lifecycle(vec![]),
        lifecycle(vec![unknown, nameless]),
        merged(vec![
            token_only(&["north"]),
            json!({ "openStackCloudCheckId": "north" }),
        ]),
        merged(vec![
            token_only(&["north"]),
            json!({ "settingsVersion": null }),
        ]),
    ] {
        check.report(found.clone()).await?;
        assert_eq!(check.row().await?, before, "{found}");
        assert_eq!(site.metrics(), [], "{found}");
    }
    Ok(())
}

/// Whoever swaps the credential for one of another project of the same name is told so.
#[tokio::test]
async fn the_project_that_the_first_run_was_in_is_kept() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let check = Check::new(&site, json!({})).await?;
    for (status, project, kept) in [
        ("Refused", Some("p-admin"), Value::Null),
        ("Failed", None, Value::Null),
        ("Failed", Some("p-1"), json!("p-1")),
        ("Succeeded", Some("p-2"), json!("p-1")),
    ] {
        let id = Uuid::new_v4().to_string();
        let run = run(
            &id,
            "north",
            status,
            0,
            json!({ "verifiedProjectId": project }),
        );
        check.report(lifecycle(vec![run])).await?;
        let row = check.row().await?;
        assert_eq!(
            row["pinnedLifecycleProjectId"], kept,
            "{status} in {project:?}"
        );
    }
    Ok(())
}

/// A lifecycle check that is switched off keeps its key and its credential to delete what it had
/// made. After that the credential is kept for one thing: API checks that have no other (#18754).
#[tokio::test]
async fn a_check_that_is_off_forgets_its_credential_once_nothing_of_it_is_left() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let another = site.probe_of(Some(site.project)).await?;
    let kept = json!({
        "credentialSecret": "encrypted", "osProfilerKey": "encrypted", "isCredentialSet": true,
        "isOsProfilerKeySet": true, "credentialBinding": { "probeId": site.probe },
        "pinnedLifecycleProjectId": "p-1", "isSweepPending": true,
    });
    let without_key = json!({
        "osProfilerKey": null, "isOsProfilerKeySet": false, "isSweepPending": false,
    });
    let without_key = merged(vec![kept.clone(), without_key]);
    let forgotten = json!({
        "credentialSecret": null, "osProfilerKey": null, "isCredentialSet": false,
        "isOsProfilerKeySet": false, "credentialBinding": null,
        "pinnedLifecycleProjectId": null, "isSweepPending": false,
        // A report of API checks that still logged in with it is left out.
        "settingsVersion": SETTINGS + 1,
    });
    let swept = |left: &[u32]| {
        let runs = left.iter().map(|left| {
            let janitor = json!({ "removed": [], "remainingCount": left, "errors": [] });
            let id = Uuid::new_v4().to_string();
            let region = format!("region-{left}");
            run(&id, &region, "Swept", 0, json!({ "janitor": janitor }))
        });
        lifecycle(runs.collect())
    };
    let without_a_word = lifecycle(vec![run("1", "north", "Swept", 0, json!({}))]);
    let collected = json!({
        "authUrl": "https://keystone.example.com:5000", "isCredentialSet": true,
    });
    let no_credential = json!({ "authUrl": "https://keystone.example.com:5000" });
    let api = |is_on: bool, with: Value| {
        let of = json!({ "isApiCheckEnabled": is_on, "isLifecycleCheckEnabled": false });
        merged(vec![kept.clone(), of, with])
    };
    let own_address = json!({ "authUrl": "https://outside.example.com" });
    let own_probe = json!({ "probeId": another });
    for (case, cloud, check, found, left) in [
        (
            "two servers are left",
            &collected,
            api(true, json!({})),
            swept(&[0, 2]),
            &kept,
        ),
        (
            "it does not say what is left",
            &collected,
            api(true, json!({})),
            without_a_word,
            &kept,
        ),
        (
            "nothing is left",
            &collected,
            api(false, json!({})),
            swept(&[0, 0]),
            &forgotten,
        ),
        (
            "the API checks go on with the cloud's",
            &collected,
            api(true, json!({})),
            swept(&[0, 0]),
            &forgotten,
        ),
        (
            "the cloud has none",
            &no_credential,
            api(true, json!({})),
            swept(&[0, 0]),
            &without_key,
        ),
        (
            "the API checks go to another address",
            &collected,
            api(true, own_address),
            swept(&[0, 0]),
            &without_key,
        ),
        (
            "the API checks go through another probe",
            &collected,
            api(true, own_probe),
            swept(&[0, 0]),
            &without_key,
        ),
    ] {
        let probe = if check["probeId"].is_null() {
            site.probe
        } else {
            another
        };
        let check = Check::of(&site, cloud.clone(), check).await?;
        check.report_of(probe, found).await?;
        let row = check.row().await?;
        for (column, value) in left.as_object().into_iter().flatten() {
            assert_eq!(&row[column], value, "{case}: {column}");
        }
        assert!(row["lastLifecycleCheckAt"].is_string(), "{case}");
        // It is no run of the cloud, and nothing is said of one.
        assert_eq!(row["lifecycleRecords"], Value::Null, "{case}");
        assert_eq!(site.metrics(), [], "{case}");
    }

    // An earlier version kept both while the API checks were on. A credential that was entered
    // for the API checks since then is theirs.
    for (project, left) in [(json!("p-1"), &forgotten), (Value::Null, &kept)] {
        let with = json!({ "pinnedLifecycleProjectId": project, "isSweepPending": false });
        let check = Check::of(&site, collected.clone(), api(true, with)).await?;
        check.report(token_only(&["north"])).await?;
        let row = check.row().await?;
        for column in ["credentialSecret", "isCredentialSet", "osProfilerKey"] {
            assert_eq!(row[column], left[column], "{project}: {column}");
        }
        assert!(row["lastApiCheckAt"].is_string(), "{project}");
    }
    Ok(())
}

/// The page lists what is kept, and every region of a certificate is a reading of its own.
#[test]
fn a_report_is_cut_to_what_a_page_can_show() -> TestResult {
    let long = "x".repeat(5_000);
    let texts = |count: usize| Vec::from_iter((0..count).map(|n| format!("region-{n}")));
    let service = json!({
        "regionName": "north", "serviceType": "compute", "outcome": "Failing", "message": long,
    });
    let certificate = json!({
        "host": "cloud.example.com", "port": 443, "validTo": Utc::now(),
        "regionNames": texts(100), "serviceTypes": ["compute"],
    });
    let api = json!({
        "openStackCloudCheckId": Uuid::new_v4(), "settingsVersion": SETTINGS, "kind": "api",
        "api": {
            "startedAt": Utc::now(), "durationInMs": -5, "regionNames": texts(100),
            "services": vec![service; 2_000], "certificates": vec![certificate; 300],
            "warnings": vec![format!("  {long}"); 30],
        },
    });
    let Some(Found::Api { api }) = CheckReport::read(&api).map(|report| report.found) else {
        return Err("the report of the API checks cannot be read".into());
    };
    let kept = json!(api);
    let length = |list: &Value| list.as_array().map(Vec::len);
    assert_eq!(kept["durationInMs"], 0);
    assert_eq!(length(&kept["regionNames"]), Some(64));
    assert_eq!(length(&kept["services"]), Some(1_024));
    assert_eq!(kept["services"][0]["message"], long[..1_000]);
    assert_eq!(length(&kept["certificates"]), Some(256));
    assert_eq!(length(&kept["certificates"][0]["regionNames"]), Some(64));
    assert_eq!(length(&kept["warnings"]), Some(20));
    assert_eq!(kept["warnings"][0], long[..1_000]);

    let step = json!({ "step": "ping", "status": "Passed", "durationInMs": 1.5 });
    let removed = json!({ "kind": "server", "id": "a", "name": "b", "ageInMinutes": 1 });
    let janitor = json!({ "removed": vec![removed; 100], "remainingCount": 0, "errors": [] });
    let with = json!({ "steps": vec![step; 50], "janitor": janitor, "fault": { "code": 5 } });
    let runs = vec![run("1", "north", "Failed", 0, with); 80];
    let report = merged(vec![
        json!({ "openStackCloudCheckId": Uuid::new_v4(), "settingsVersion": SETTINGS }),
        lifecycle(runs),
    ]);
    let Some(Found::Lifecycle { lifecycle }) = CheckReport::read(&report).map(|read| read.found)
    else {
        return Err("the report of the lifecycle check cannot be read".into());
    };
    let kept = json!(lifecycle);
    assert_eq!(length(&kept), Some(64));
    assert_eq!(length(&kept[0]["steps"]), Some(32));
    assert_eq!(kept[0]["steps"][0]["durationInMs"], 1);
    assert_eq!(length(&kept[0]["janitor"]["removed"]), Some(64));
    // A fault without a word of what it was says nothing.
    assert_eq!(kept[0].get("fault"), None);
    Ok(())
}
